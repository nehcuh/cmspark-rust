//! Expert extraction uses the existing, revocable local digest permission.
//! A count never calls a model. Viewed results stay only in the owning editor.
use super::*;
use crate::store::packs::distill::{CHANGED, RESTART, Source, seal};
mod output;
use output::Plan;

struct Work {
    plan: Plan,
    approval: Approval,
    leases: Vec<u64>,
}
impl Work {
    fn valid(&self, w: &Workspace) -> bool {
        let grant = &self.approval;
        grant.authorized(w)
            && w.host
                .digests
                .running
                .as_ref()
                .is_some_and(|b| Arc::ptr_eq(&grant.stop, &b.stop))
            && self.plan.sources.iter().zip(&self.leases).all(|(s, rev)| {
                w.host.browser.revision(&s.public) == Some(*rev)
                    && w.host.manageable(grant.peer, &s.public)
            })
    }
    fn check(&self, w: &Workspace) -> Result<()> {
        if !self.valid(w) {
            return Err(CHANGED.into());
        }
        let db = w.local.as_ref().ok_or(CHANGED)?;
        for s in &self.plan.sources {
            if self
                .plan
                .craft
                .map_or_else(
                    || db.draft_source(&s.public),
                    |count| db.craft_source(&s.public, count),
                )
                .as_ref()
                != Ok(s)
            {
                return Err(CHANGED.into());
            }
        }
        if self.plan.drain && db.queued_source().as_ref() != Ok(&self.plan.sources[0]) {
            return Err(CHANGED.into());
        }
        Ok(())
    }
    fn start(&self, w: &Workspace) -> Result<async_channel::Receiver<Result<String>>> {
        self.check(w)?;
        self.approval.generate(self.plan.messages())
    }
}
fn failure(m: &Value, reason: &str) -> Value {
    if m["type"] == "skill.craft" {
        return json!({"type":"skill.crafted","thread_id":m["thread_id"],"error":if reason.starts_with("无法读写"){"无法读取本机对话。"}else{reason}});
    }
    json!({"type":"error","family":"pack","request_type":m["type"],"error":
        if reason.starts_with("无法读写"){"无法读取本机对话。"}else{reason}})
}

impl Workspace {
    pub(in crate::host) fn handle_draft(&mut self, peer: u64, m: &Value, cx: &mut Context<Self>) {
        match self.draft_action(peer, m, cx) {
            Ok(Some(data)) => self.host.response(peer, m, data),
            Ok(None) => {}
            Err(e) => self.host.response(peer, m, failure(m, &e)),
        }
    }
    fn draft_action(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        let db = self.local.as_ref().ok_or("offline")?;
        let kind = m["type"].as_str().ok_or(CHANGED)?;
        if !self.host.browser.panel_surface(peer)
            || !self.host.active(peer)
            || self.studio.quitting
            || self.studio.migration.busy()
        {
            return Err("请在配对侧栏打开专家归纳。".into());
        }
        if kind == "pack.distill_status" {
            return Ok(Some(db.draft_queue()?));
        }
        if m["user_gesture"] != true {
            return Err("请在侧栏手动选择要归纳的对话。".into());
        }
        let keys: &[&str] = match kind {
            "skill.craft" => &["thread_id", "message_count"],
            "pack.distill_all_scan" => &["count_only", "exclude"],
            "pack.distill_arm" | "pack.distill_expert" => &["thread_id"],
            "pack.distill_drain" | "pack.distill_disarm" => &[],
            _ => return Err(CHANGED.into()),
        };
        if m.as_object().is_none_or(|o| {
            o.keys().any(|k| {
                !matches!(k.as_str(), "type" | "id" | "user_gesture") && !keys.contains(&k.as_str())
            })
        }) || m.get("count_only").is_some_and(|c| !c.is_boolean())
        {
            return Err(CHANGED.into());
        }
        let thread = || m["thread_id"].as_str().ok_or(CHANGED);
        if kind == "pack.distill_arm" || kind == "pack.distill_disarm" {
            if kind == "pack.distill_disarm" {
                db.clear_queue()?;
            } else {
                let id = thread()?;
                if !self.host.manageable(peer, id) || self.host.digests.busy_for(id) {
                    return Err(CHANGED.into());
                }
                db.queue_source(id)?;
            }
            let mut status = db.draft_queue()?;
            status["type"] = json!("pack.distill_armed");
            return Ok(Some(status));
        }
        let all = kind == "pack.distill_all_scan";
        let drain = kind == "pack.distill_drain";
        let craft = if kind == "skill.craft" {
            Some(
                m["message_count"]
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or(CHANGED)?,
            )
        } else {
            None
        };
        let sources = if let Some(count) = craft {
            vec![db.craft_source(thread()?, count)?]
        } else if all {
            let (list, capped) = db.candidates(&m["exclude"])?;
            let snapshot = seal(&list);
            if m["count_only"] == true {
                self.host.digests.draft_counts.insert(peer, snapshot);
                return Ok(Some(
                    json!({"type":"pack.distill_all_count","eligible":list.len(),"capped":capped,
                    "with_digest":list.iter().filter(|s|s.indexed).count()}),
                ));
            }
            if list.is_empty()
                || self.host.digests.draft_counts.remove(&peer).as_ref() != Some(&snapshot)
            {
                return Err(CHANGED.into());
            }
            list
        } else if drain {
            vec![db.queued_source()?]
        } else {
            vec![db.draft_source(thread()?)?]
        };
        let permission = "请先在桌面设置中允许本机摘要、技能和专家归纳。";
        let state = &self.host.digests;
        if state.running.is_some() {
            return Err("本机正在处理另一项摘要或归纳任务。".into());
        }
        let (endpoint, model) = state.permit.as_ref().ok_or(permission)?;
        let approval = Approval {
            peer,
            model: model.clone(),
            endpoint: endpoint.clone(),
            stop: Arc::default(),
        };
        if !approval.authorized(self) {
            return Err(permission.into());
        }
        let leases = sources
            .iter()
            .map(|s| self.host.browser.revision(&s.public).ok_or(CHANGED))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        self.host.digests.running = Some(Batch {
            peer,
            stop: approval.stop.clone(),
            ids: sources.iter().map(|s| s.public.clone()).collect(),
        });
        let mut work = Work {
            plan: Plan::new(sources, all, drain),
            approval,
            leases,
        };
        work.plan.craft = craft;
        let request = m.clone();
        cx.spawn(async move |this, cx| {
            let result = loop {
                let Ok(Ok(rx)) = this.update(cx, |w, _| work.start(w)) else {
                    break Err(CHANGED);
                };
                let start = Instant::now();
                let raw = loop {
                    if start.elapsed() >= Duration::from_secs(45)
                        || !this.update(cx, |s, _| work.valid(s)).unwrap_or(false)
                    {
                        break None;
                    }
                    match rx.try_recv() {
                        Ok(out) => break out.ok(),
                        Err(async_channel::TryRecvError::Closed) => break None,
                        Err(async_channel::TryRecvError::Empty) => {
                            cx.background_executor()
                                .timer(Duration::from_millis(80))
                                .await
                        }
                    }
                };
                let Some(raw) = raw else {
                    break Err("已停止归纳或本机模型暂不可用。");
                };
                match work.plan.consume(&raw) {
                    Ok(Some(draft)) => break Ok(draft),
                    Ok(None) => {
                        let _ = this.update(cx, |w, _| {
                            if work.valid(w) {
                                w.host.response(
                                    peer,
                                    &request,
                                    json!({"type":"pack.distill_all_progress",
                                "done_batches":work.plan.done(),"total_batches":work.plan.total()}),
                                );
                            }
                        });
                    }
                    Err(_) => {
                        break Err(if craft.is_some() {
                            "没有得到可核对的技能草稿。"
                        } else {
                            output::INVALID
                        });
                    }
                }
            };
            let _ = this.update(cx, |w, cx| {
                let response = (|| -> Result<Value> {
                    let mut reply = result?;
                    work.check(w)?;
                    if work.plan.drain {
                        let db = w.local.as_ref().ok_or(CHANGED)?;
                        reply["remaining"] = json!(db.finish_queued(&work.plan.sources[0])?);
                    }
                    Ok(reply)
                })()
                .unwrap_or_else(|e| failure(&request, &e));
                if w.host
                    .digests
                    .running
                    .take_if(|r| Arc::ptr_eq(&r.stop, &work.approval.stop))
                    .is_some()
                    && !w.studio.quitting
                    && w.host.active(peer)
                {
                    w.host.response(peer, &request, response);
                }
                cx.notify();
            });
        })
        .detach();
        Ok(None)
    }
}
