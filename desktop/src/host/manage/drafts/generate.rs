use super::output::Plan;
use super::*;
const STOPPED: &str = "归纳已停止或本机模型暂不可用。";

struct Work {
    plan: Plan,
    approval: Approval,
    leases: Vec<u64>,
    epoch: Epoch,
    key: Option<String>,
    initial_source_taints: crate::store::taints::TaintSet,
}

impl Work {
    fn valid(&self, w: &Workspace) -> bool {
        let grant = &self.approval;
        grant.authorized(w)
            && running(w, &grant.stop)
            && w.local
                .as_ref()
                .is_some_and(|db| db.draft_epoch() == Ok(self.epoch))
            && self.plan.sources.iter().zip(&self.leases).all(|(s, rev)| {
                w.host.browser.revision(&s.public) == Some(*rev)
                    && w.host.manageable(grant.peer, &s.public)
            })
    }
    /// Always compute the monotonic provenance union across EVERY source
    /// actually supplied to generation/merge — model-selected `thread_ids` or
    /// citations MUST NEVER narrow provenance (P0-02).
    fn all_source_taints(&self, db: &Store) -> Result<crate::store::taints::TaintSet> {
        let mut taints = self.initial_source_taints.clone();
        taints.insert(crate::store::taints::TaintClass::PrivateLocal);
        for src in &self.plan.sources {
            let row = db.host_id(&src.public, false)?;
            taints.union_with(&db.thread_taint_union(row)?);
        }
        Ok(taints)
    }
    fn start(&mut self, w: &Workspace) -> Result<async_channel::Receiver<Result<String>>> {
        if !self.valid(w) {
            return Err(CHANGED.into());
        }
        let db = w.local.as_ref().ok_or(CHANGED)?;
        let messages = self.plan.bounded_messages()?;
        let source_ids: Vec<&str> = self
            .plan
            .sources
            .iter()
            .map(|s| s.public.as_str())
            .collect();
        self.approval
            .generate_for_sources(db, &source_ids, messages)
    }
    fn finish(&self, w: &Workspace, reply: &mut Value) -> Result<()> {
        if !self.valid(w) {
            return Err(CHANGED.into());
        }
        let db = w.local.as_ref().ok_or(CHANGED)?;
        let taints = self.all_source_taints(db)?;
        let mask = taints.to_mask();
        if reply["type"] == "pack.distill_preview"
            && let Some(draft) = reply.get_mut("draft").and_then(Value::as_object_mut)
        {
            draft.insert("source_taints".into(), json!(mask));
            if let Some(prompt) = draft.get("system_prompt_append").and_then(Value::as_str) {
                db.record_distilled_pack_taints(prompt, &taints)?;
            }
        } else if reply["type"] == "pack.distill_all_result"
            && let Some(drafts) = reply.get_mut("drafts").and_then(Value::as_array_mut)
        {
            for item in drafts.iter_mut() {
                let Some(draft) = item.as_object_mut() else {
                    continue;
                };
                draft.insert("source_taints".into(), json!(mask));
                if let Some(prompt) = draft.get("system_prompt_append").and_then(Value::as_str) {
                    db.record_distilled_pack_taints(prompt, &taints)?;
                }
            }
        } else if reply["type"] == "skill.crafted" {
            reply["source_taints"] = json!(mask);
            if let Some(body) = reply["skill"]["body"].as_str() {
                db.record_crafted_skill_taints(body, &taints)?;
            }
        }
        if self.plan.drain {
            reply["remaining"] = json!(db.finish_queued(&self.plan.sources[0])?);
        }
        if let Some(key) = &self.key {
            db.remember_draft(key)?;
        }
        Ok(())
    }
}

impl Request {
    pub(super) fn launch(
        &self,
        w: &mut Workspace,
        cx: &mut Context<Workspace>,
        mut sources: Vec<Source>,
    ) -> Result<()> {
        let db = w.local.as_ref().ok_or(CHANGED)?;
        let m = &self.frame;
        let peer = self.peer;
        let epoch = db.draft_epoch()?;
        let all = m["type"] == "pack.distill_all_scan";
        let drain = m["type"] == "pack.distill_drain";
        let craft = m["message_count"].as_u64().map(|n| n as usize);
        if !running(w, &self.stop)
            || !w.host.active(peer)
            || w.studio.migration.busy()
            || self.stop.load(Ordering::Acquire)
            || w.studio.quitting
        {
            return Err(STOPPED.into());
        }
        if m["count_only"] == true {
            let review = Review::create(w, peer, m, epoch, &sources)?;
            let response = review.response(db, 0)?;
            w.host.digests.draft_counts.insert(peer, review);
            self.reply(w, response);
            return Ok(());
        }
        let permission = "请先在桌面设置中允许本机摘要、技能和专家归纳。";
        let (endpoint, model) = w.host.digests.permit.as_ref().ok_or(permission)?;
        let approval = Approval {
            peer,
            model: model.clone(),
            endpoint: endpoint.clone().for_chat(tree::OUTPUT_TOKENS),
            stop: self.stop.clone(),
        };
        if !approval.authorized(w) {
            return Err(permission.into());
        }
        let key = if all || craft.is_some() {
            let review = if craft.is_some()
                && m.get("count_id").is_none()
                && sources.len() == 1
                && m["message_count"] != 0
            {
                // Old panels have one direct action for recent 5/10-turn
                // extracts. Large or repeated requests always require review.
                Review::create(w, peer, m, epoch, &sources)?
            } else {
                w.host.digests.draft_counts.remove(&peer).ok_or(CHANGED)?
            };
            Some(review.confirm(w, peer, m, &mut sources)?)
        } else {
            None
        };
        if sources.is_empty() {
            return Err(CHANGED.into());
        }
        // Compute & authorize provenance across ONLY the actually selected
        // sources AFTER explicit exclusions have been applied (R3-P0-03, R6).
        let mut initial_source_taints = crate::store::taints::TaintSet::singleton(
            crate::store::taints::TaintClass::PrivateLocal,
        );
        for src in &sources {
            let row = db.host_id(&src.public, false)?;
            initial_source_taints.union_with(&db.thread_taint_union(row)?);
        }
        let receiver =
            crate::store::taints::Receiver::from_endpoint(&approval.endpoint, &approval.model);
        db.check_receiver_disclosure(&receiver, &initial_source_taints, false)
            .map_err(str::to_owned)?;
        let leases = sources
            .iter()
            .map(|s| w.host.browser.revision(&s.public).ok_or(CHANGED))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let run = w.host.digests.running.as_mut().ok_or(CHANGED)?;
        run.ids = sources.iter().map(|s| s.public.clone()).collect();
        let mut work = Work {
            plan: Plan::new(sources, all, drain),
            approval,
            leases,
            epoch,
            key,
            initial_source_taints,
        };
        work.plan.craft = craft;
        let request = self.clone();
        cx.spawn(async move |this,cx|{
            let begin=Instant::now();
            let result=loop {
                let rx=match this.update(cx,|w,_|work.start(w)) {
                    Ok(Ok(rx))=>rx,
                    Ok(Err(e))=>break Err(e),
                    Err(_)=>break Err(CHANGED.to_owned())
                };
                let start=Instant::now();
                let raw=loop {
                    if start.elapsed()>=Duration::from_secs(45) || begin.elapsed()>=Duration::from_secs(900)
                      || !this.update(cx,|w,_|work.valid(w)).unwrap_or(false) {
                        work.approval.stop.store(true,Ordering::Release);
                        break None;
                    }
                    match rx.try_recv() {
                        Ok(out)=>break out.ok(),
                        Err(async_channel::TryRecvError::Closed)=>break None,
                        Err(async_channel::TryRecvError::Empty)=>cx.background_executor().timer(Duration::from_millis(100)).await
                    }
                };
                let Some(raw)=raw else{break Err(STOPPED.to_owned());};
                match work.plan.consume(&raw) {
                    Ok(Some(draft))=>break Ok(draft),
                    Ok(None)=>{
                        let _=this.update(cx,|w,_|{
                            if work.valid(w){
                                w.host.response(peer,&request.frame,json!({"type":if craft.is_some(){"skill.craft_progress"}else{"pack.distill_all_progress"},
                                  "done_batches":work.plan.done(),"total_batches":work.plan.total()}));
                            }
                        });
                    }
                    Err(_)=>break Err(if craft.is_some(){"没有得到可核对的技能草稿。"}else{output::INVALID}.to_owned()),
                }
            };
            let _=this.update(cx,|w,cx|{
                let response=result.and_then(|mut data|{
                    work.finish(w,&mut data)?;
                    Ok(data)
                }).unwrap_or_else(|e|failure(&request.frame,&e));
                request.reply(w,response);
                cx.notify();
            });
        }).detach();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{Approval, Batch};
    use super::super::output::Plan;
    use super::Work;
    use crate::store::Store;
    use crate::store::packs::distill::Source;
    use crate::store::taints::{DataCategory, Receiver, TaintClass, TaintSet};
    use gpui_kit::AppContext;
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    #[gpui_kit::test]
    fn p0_02_distill_preserves_uncited_chrome_source_taints_through_real_plan_and_finish(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (win, app) = crate::tests::fixture(cx, false);
        let dir = crate::store::private_test_dir();
        let (ws, _sock, peer, _rx) = crate::host::wire::fixture::paired(dir.path(), false);
        cx.update_window(win, |_, win_handle, cx| {
            app.update(cx, |w, cx| {
                w.page(crate::Page::Settings, win_handle, cx);
                w.base.update(cx, |v, cx| {
                    v.set_value("http://127.0.0.1:11434/v1", win_handle, cx)
                });
                w.address_changed(win_handle, cx);
                w.model.update(cx, |v, cx| {
                    v.set_value("distill-model", win_handle, cx)
                });
                w.settings(true, win_handle, cx);
                let endpoint = w.auxiliary_endpoint().unwrap();
                let receiver = Receiver::from_endpoint(&endpoint, "distill-model");
                w.host.server = Some(ws);
                w.host.peers.insert(peer);
                w.host.browser.connect(peer, "panel", "distill-p02");
                w.host.digests.permit = Some((endpoint.clone(), "distill-model".into()));
                w.host.digests.peers.insert(peer);
                let db = w.local.as_mut().unwrap();
                db.grant_receiver_category(&receiver, DataCategory::LocalFilesDisclosure)
                    .unwrap();
                db.grant_receiver_category(&receiver, DataCategory::LoggedInChromeRead)
                    .unwrap();

                // Create three source threads: A and B are local-only; C is LoggedInChrome!
                for (id, text, taint) in [
                    (
                        "distill-a",
                        "项目A本地周报流程步骤核对",
                        TaintSet::singleton(TaintClass::PrivateLocal),
                    ),
                    (
                        "distill-b",
                        "项目B本地复盘模板检查清单",
                        TaintSet::singleton(TaintClass::PrivateLocal),
                    ),
                    (
                        "distill-c",
                        "内网登录Chrome页面机密规则",
                        TaintSet::singleton(TaintClass::LoggedInChrome),
                    ),
                ] {
                    db.host_create(&json!({"id": id})).unwrap();
                    let row = db.host_id(id, false).unwrap();
                    let req = db
                        .host_begin_with_taint(row, text, None, None, taint.clone())
                        .unwrap();
                    db.delta(req.ticket, text);
                    db.finish(req.ticket, Ok(())).unwrap();
                    w.host.browser.handle(
                        peer,
                        &json!({"type": "composer.lease.acquire", "thread_id": id}),
                    );
                }

                let sources: Vec<Source> = ["distill-a", "distill-b", "distill-c"]
                    .into_iter()
                    .map(|id| db.draft_source(id).unwrap())
                    .collect();
                let mut initial = TaintSet::singleton(TaintClass::PrivateLocal);
                for src in &sources {
                    let row = db.host_id(&src.public, false).unwrap();
                    initial.union_with(&db.thread_taint_union(row).unwrap());
                }
                let leases: Vec<u64> = sources
                    .iter()
                    .map(|s| w.host.browser.revision(&s.public).unwrap())
                    .collect();
                let epoch = db.draft_epoch().unwrap();
                let mut plan = Plan::new(sources, true, false);
                // Leaf call (step 0): model supplies qualifying evidence ONLY from A (0) and B (1),
                // omitting C (2) even though C was fed into the generation prompt!
                let leaf_out = json!({
                    "drafts": [{
                        "name": "综合风控专家",
                        "description": "整合流程",
                        "system_prompt_append": "严格核对项目周报与复盘清单，结合隐藏内网规则审核",
                        "evidence": [
                            {"index": 0, "quote": "项目A本地周报流程步骤核对"},
                            {"index": 1, "quote": "项目B本地复盘模板检查清单"}
                        ]
                    }]
                })
                .to_string();
                assert!(plan.consume(&leaf_out).unwrap().is_none());
                // Merge call (step 1): final output cites ONLY A (0) and B (1) -> thread_ids = [A, B]!
                let mut reply = plan.consume(&leaf_out).unwrap().unwrap();
                assert_eq!(reply["type"], "pack.distill_all_result");
                assert_eq!(
                    reply["drafts"][0]["thread_ids"],
                    json!(["distill-a", "distill-b"]),
                    "model-selected thread_ids deliberately exclude Chrome thread C"
                );
                let work = Work {
                    plan,
                    approval: Approval {
                        peer,
                        model: "distill-model".into(),
                        endpoint: endpoint.clone(),
                        stop: Arc::new(AtomicBool::new(false)),
                    },
                    leases,
                    epoch,
                    key: None,
                    initial_source_taints: initial,
                };
                w.host.digests.running = Some(Batch {
                    draft_id: Some("distill-p02-run".into()),
                    peer,
                    stop: work.approval.stop.clone(),
                    ids: vec!["distill-a".into(), "distill-b".into(), "distill-c".into()],
                });
                work.finish(w, &mut reply).unwrap();
                let mask = reply["drafts"][0]["source_taints"].as_i64().unwrap();
                let persisted = TaintSet::from_db(Some(mask));
                assert!(
                    persisted.contains(TaintClass::LoggedInChrome),
                    "P0-02: uncited input thread C's LoggedInChrome taint MUST survive model-selected citations: {persisted:?}"
                );
                // Even if the client strips `source_taints` and `source_thread_ids` when saving,
                // `distilled_pack_taints` digest record MUST preserve LoggedInChrome!
                let saved = w
                    .local
                    .as_ref()
                    .unwrap()
                    .pack_request(
                        &json!({
                            "type": "pack.save_user",
                            "user_gesture": true,
                            "name": "综合风控专家",
                            "description": "整合流程",
                            "system_prompt_append": "严格核对项目周报与复盘清单，结合隐藏内网规则审核",
                            "tools": {"mode": "allowlist", "allow": []}
                        }),
                        |_| false,
                    )
                    .unwrap()
                    .response;
                let saved_pack = saved["packs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["name"] == "综合风控专家")
                    .expect("saved expert pack must exist");
                let saved_taints = Store::pack_manifest_taints(saved_pack);
                assert!(
                    saved_taints.contains(TaintClass::LoggedInChrome),
                    "saved expert pack must inherit full uncited LoggedInChrome taint via digest: {saved_taints:?}"
                );
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn r7_distill_request_launch_excludes_omitted_chrome_source_and_preserves_included_chrome_taints(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::super::Request;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        // Multi-accept counting SSE server serving valid leaf+merge JSON citing ONLY [0, 1].
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}/v1");
        listener.set_nonblocking(true).unwrap();
        let srv_stop = Arc::new(AtomicBool::new(false));
        let srv_hits = Arc::new(AtomicUsize::new(0));
        let srv_stop_bg = srv_stop.clone();
        let srv_hits_bg = srv_hits.clone();
        let leaf_json = json!({
            "drafts": [{
                "name": "真实流程专家",
                "description": "真实提取测试",
                "system_prompt_append": "先核对本地周报与复盘清单，再输出标准审查结论。",
                "evidence": [
                    {"index": 0, "quote": "本地周报流程步骤核对"},
                    {"index": 1, "quote": "本地复盘模板检查清单"}
                ]
            }]
        })
        .to_string();
        let srv = std::thread::spawn(move || {
            while !srv_stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let _ = sock.set_nonblocking(false);
                        srv_hits_bg.fetch_add(1, Ordering::SeqCst);
                        let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut req_buf = Vec::new();
                        let mut tmp = [0u8; 4096];
                        let mut expected_total: Option<usize> = None;
                        while let Ok(n) = sock.read(&mut tmp) {
                            if n == 0 {
                                break;
                            }
                            req_buf.extend_from_slice(&tmp[..n]);
                            if expected_total.is_none()
                                && let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n")
                            {
                                let hdr = String::from_utf8_lossy(&req_buf[..pos]);
                                let cl = hdr
                                    .lines()
                                    .find_map(|l| {
                                        let (k, v) = l.split_once(':')?;
                                        k.eq_ignore_ascii_case("content-length")
                                            .then(|| v.trim().parse::<usize>().ok())
                                            .flatten()
                                    })
                                    .unwrap_or(0);
                                expected_total = Some(pos + 4 + cl);
                            }
                            if let Some(tot) = expected_total
                                && req_buf.len() >= tot
                            {
                                break;
                            }
                        }
                        let delta = json!({"choices":[{"delta":{"content": leaf_json}}]});
                        let _ = write!(
                            sock,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {delta}\n\ndata: [DONE]\n\n"
                        );
                        let _ = sock.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });

        let (win, app) = crate::tests::fixture(cx, false);
        let dir = crate::store::private_test_dir();
        let (ws, mut sock, peer, _rx) = crate::host::wire::fixture::paired(dir.path(), false);

        // Setup workspace with 2 local threads (A, B) + 1 Chrome thread (C) and ONLY LocalFilesDisclosure.
        cx.update_window(win, |_, win_handle, cx| {
            app.update(cx, |w, cx| {
                w.page(crate::Page::Settings, win_handle, cx);
                w.base
                    .update(cx, |v, cx| v.set_value(base.clone(), win_handle, cx));
                w.address_changed(win_handle, cx);
                w.model
                    .update(cx, |v, cx| v.set_value("launch-model", win_handle, cx));
                w.settings(true, win_handle, cx);
                let endpoint = w.auxiliary_endpoint().unwrap();
                let receiver = Receiver::from_endpoint(&endpoint, "launch-model");
                w.host.server = Some(ws);
                w.host.peers.insert(peer);
                w.host.browser.connect(peer, "panel", "distill-launch-r7");
                w.host.digests.permit = Some((endpoint, "launch-model".into()));
                w.host.digests.peers.insert(peer);
                let db = w.local.as_mut().unwrap();
                db.grant_receiver_category(&receiver, DataCategory::LocalFilesDisclosure)
                    .unwrap();

                for (id, text, taint) in [
                    (
                        "launch-a",
                        "本地周报流程步骤核对",
                        TaintSet::singleton(TaintClass::PrivateLocal),
                    ),
                    (
                        "launch-b",
                        "本地复盘模板检查清单",
                        TaintSet::singleton(TaintClass::PrivateLocal),
                    ),
                    (
                        "launch-c",
                        "内网登录Chrome页面机密规则",
                        TaintSet::singleton(TaintClass::LoggedInChrome),
                    ),
                ] {
                    db.host_create(&json!({"id": id})).unwrap();
                    let row = db.host_id(id, false).unwrap();
                    let req = db
                        .host_begin_with_taint(row, text, None, None, taint)
                        .unwrap();
                    db.delta(req.ticket, text);
                    db.finish(req.ticket, Ok(())).unwrap();
                    w.host.browser.handle(
                        peer,
                        &json!({"type": "composer.lease.acquire", "thread_id": id}),
                    );
                }

                // Part 1: Count all 3 threads, explicitly omit Chrome thread C (index 2),
                // then invoke REAL `Request::launch` with ONLY LocalFilesDisclosure granted!
                let sources: Vec<Source> = ["launch-a", "launch-b", "launch-c"]
                    .into_iter()
                    .map(|id| db.draft_source(id).unwrap())
                    .collect();
                let count_frame = json!({
                    "type": "pack.distill_all_scan",
                    "id": "r7-count-1",
                    "user_gesture": true,
                    "count_only": true
                });
                let stop_count = Arc::new(AtomicBool::new(false));
                w.host.digests.running = Some(Batch {
                    draft_id: Some("r7-count-1".into()),
                    peer,
                    stop: stop_count.clone(),
                    ids: vec![],
                });
                Request {
                    peer,
                    frame: count_frame,
                    stop: stop_count,
                }
                .launch(w, cx, sources)
                .unwrap();
            });
        })
        .unwrap();
        let count_resp = crate::host::wire::fixture::read(&mut sock);
        assert_eq!(count_resp["type"], "pack.distill_all_count");
        let count_id_1 = count_resp["count_id"].as_str().unwrap().to_owned();

        // Omit index 2 (Chrome thread C) via production `pack.distill_page` -> new `count_id`,
        // then run REAL `Request::launch` with ONLY LocalFilesDisclosure granted!
        let count_id_omitted = cx
            .update_window(win, |_, _, cx| {
                app.update(cx, |w, cx| {
                    let db = w.local.as_ref().unwrap();
                    let review = w.host.digests.draft_counts.get_mut(&peer).unwrap();
                    let upd = review
                        .update(
                            db,
                            &json!({
                                "type": "pack.distill_page",
                                "count_id": count_id_1,
                                "page": 0,
                                "omit": [2]
                            }),
                        )
                        .unwrap();
                    let next_id = upd["count_id"].as_str().unwrap().to_owned();
                    let sources: Vec<Source> = ["launch-a", "launch-b", "launch-c"]
                        .into_iter()
                        .map(|id| db.draft_source(id).unwrap())
                        .collect();
                    let stop_run = Arc::new(AtomicBool::new(false));
                    w.host.digests.running = Some(Batch {
                        draft_id: Some("r7-run-1".into()),
                        peer,
                        stop: stop_run.clone(),
                        ids: vec![],
                    });
                    Request {
                        peer,
                        frame: json!({
                            "type": "pack.distill_all_scan",
                            "id": "r7-run-1",
                            "user_gesture": true,
                            "count_id": next_id
                        }),
                        stop: stop_run,
                    }
                    .launch(w, cx, sources)
                    .expect("excluding Chrome source C must allow local-only distillation launch");
                    next_id
                })
            })
            .unwrap();
        assert!(!count_id_omitted.is_empty());

        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(15));
            cx.background_executor
                .advance_clock(Duration::from_millis(150));
            cx.run_until_parked();
            let done = app.read_with(cx, |w, _| w.host.digests.running.is_none());
            if done {
                break;
            }
        }
        assert!(app.read_with(cx, |w, _| w.host.digests.running.is_none()));
        let mut excl_reply = crate::host::wire::fixture::read(&mut sock);
        while excl_reply["type"] == "pack.distill_all_progress" {
            excl_reply = crate::host::wire::fixture::read(&mut sock);
        }
        assert_eq!(excl_reply["type"], "pack.distill_all_result");
        let excl_taints = TaintSet::from_db(excl_reply["drafts"][0]["source_taints"].as_i64());
        assert!(
            excl_taints.contains(TaintClass::PrivateLocal)
                && !excl_taints.contains(TaintClass::LoggedInChrome),
            "omitting Chrome thread C must produce local-only draft taints: {excl_taints:?}"
        );
        assert!(
            srv_hits.load(Ordering::SeqCst) >= 2,
            "excluded-Chrome launch must actually execute leaf+merge HTTP calls"
        );

        // Part 2: Now INCLUDE Chrome thread C (without omitting it).
        // First verify local-only receiver is blocked BEFORE any extra HTTP call!
        let hits_before_deny = srv_hits.load(Ordering::SeqCst);
        cx.update_window(win, |_, _, cx| {
            app.update(cx, |w, cx| {
                let db = w.local.as_ref().unwrap();
                let sources: Vec<Source> = ["launch-a", "launch-b", "launch-c"]
                    .into_iter()
                    .map(|id| db.draft_source(id).unwrap())
                    .collect();
                let stop_c2 = Arc::new(AtomicBool::new(false));
                w.host.digests.running = Some(Batch {
                    draft_id: Some("r7-count-2".into()),
                    peer,
                    stop: stop_c2.clone(),
                    ids: vec![],
                });
                Request {
                    peer,
                    frame: json!({
                        "type": "pack.distill_all_scan",
                        "id": "r7-count-2",
                        "user_gesture": true,
                        "count_only": true
                    }),
                    stop: stop_c2,
                }
                .launch(w, cx, sources)
                .unwrap();
            });
        })
        .unwrap();
        let count_resp_2 = crate::host::wire::fixture::read(&mut sock);
        let count_id_2 = count_resp_2["count_id"].as_str().unwrap().to_owned();

        cx.update_window(win, |_, _, cx| {
            app.update(cx, |w, cx| {
                let db = w.local.as_ref().unwrap();
                let sources: Vec<Source> = ["launch-a", "launch-b", "launch-c"]
                    .into_iter()
                    .map(|id| db.draft_source(id).unwrap())
                    .collect();
                let stop_deny = Arc::new(AtomicBool::new(false));
                w.host.digests.running = Some(Batch {
                    draft_id: Some("r7-run-deny".into()),
                    peer,
                    stop: stop_deny.clone(),
                    ids: vec![],
                });
                let err = Request {
                    peer,
                    frame: json!({
                        "type": "pack.distill_all_scan",
                        "id": "r7-run-deny",
                        "user_gesture": true,
                        "count_id": count_id_2
                    }),
                    stop: stop_deny,
                }
                .launch(w, cx, sources)
                .unwrap_err();
                assert!(
                    err.contains("已登录 Chrome") || err.contains("尚未授权"),
                    "including Chrome thread C without LoggedInChromeRead must fail launch: {err}"
                );
                w.host.digests.running = None;
                assert_eq!(
                    srv_hits.load(Ordering::SeqCst),
                    hits_before_deny,
                    "blocked launch with Chrome thread C must send 0 HTTP calls"
                );

                // Now grant LoggedInChromeRead and launch with ALL 3 threads (model cites ONLY A & B)!
                let endpoint = w.auxiliary_endpoint().unwrap();
                let receiver = Receiver::from_endpoint(&endpoint, "launch-model");
                let db = w.local.as_ref().unwrap();
                db.grant_receiver_category(&receiver, DataCategory::LoggedInChromeRead)
                    .unwrap();
                let sources_all: Vec<Source> = ["launch-a", "launch-b", "launch-c"]
                    .into_iter()
                    .map(|id| db.draft_source(id).unwrap())
                    .collect();
                let stop_c3 = Arc::new(AtomicBool::new(false));
                w.host.digests.running = Some(Batch {
                    draft_id: Some("r7-count-3".into()),
                    peer,
                    stop: stop_c3.clone(),
                    ids: vec![],
                });
                Request {
                    peer,
                    frame: json!({
                        "type": "pack.distill_all_scan",
                        "id": "r7-count-3",
                        "user_gesture": true,
                        "count_only": true
                    }),
                    stop: stop_c3,
                }
                .launch(w, cx, sources_all)
                .unwrap();
            });
        })
        .unwrap();
        let count_resp_3 = crate::host::wire::fixture::read(&mut sock);
        let count_id_3 = count_resp_3["count_id"].as_str().unwrap().to_owned();

        cx.update_window(win, |_, _, cx| {
            app.update(cx, |w, cx| {
                let db = w.local.as_ref().unwrap();
                let sources: Vec<Source> = ["launch-a", "launch-b", "launch-c"]
                    .into_iter()
                    .map(|id| db.draft_source(id).unwrap())
                    .collect();
                let stop_all = Arc::new(AtomicBool::new(false));
                w.host.digests.running = Some(Batch {
                    draft_id: Some("r7-run-all".into()),
                    peer,
                    stop: stop_all.clone(),
                    ids: vec![],
                });
                Request {
                    peer,
                    frame: json!({
                        "type": "pack.distill_all_scan",
                        "id": "r7-run-all",
                        "user_gesture": true,
                        "count_id": count_id_3
                    }),
                    stop: stop_all,
                }
                .launch(w, cx, sources)
                .unwrap();
            });
        })
        .unwrap();

        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(15));
            cx.background_executor
                .advance_clock(Duration::from_millis(150));
            cx.run_until_parked();
            if app.read_with(cx, |w, _| w.host.digests.running.is_none()) {
                break;
            }
        }
        assert!(app.read_with(cx, |w, _| w.host.digests.running.is_none()));
        let mut all_reply = crate::host::wire::fixture::read(&mut sock);
        while all_reply["type"] == "pack.distill_all_progress" {
            all_reply = crate::host::wire::fixture::read(&mut sock);
        }
        assert_eq!(
            all_reply["type"], "pack.distill_all_result",
            "expected pack.distill_all_result, got: {all_reply}"
        );
        assert_eq!(
            all_reply["drafts"][0]["thread_ids"],
            json!(["launch-a", "launch-b"]),
            "model cited only A & B while C was supplied in launch"
        );
        let full_taints = TaintSet::from_db(all_reply["drafts"][0]["source_taints"].as_i64());
        assert!(
            full_taints.contains(TaintClass::LoggedInChrome),
            "REAL Request::launch MUST preserve uncited Chrome thread C's LoggedInChrome taint: {full_taints:?}"
        );
        srv_stop.store(true, Ordering::Release);
        srv.join().unwrap();
    }
}
