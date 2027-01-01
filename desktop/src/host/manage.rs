//! Only the optional local digest call leaves the authenticated event loop.
//! Recheck the session, model and source before persisting its output.
use super::*;
mod drafts;
pub(super) mod obsidian;
use crate::store::host_threads::manage::DigestSource;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

impl Host {
    fn browser_busy_for(&self, id: &str) -> bool {
        self.browser.busy_for(id)
            || self.live.values().any(|run| {
                run.worker.as_ref().is_some_and(|owner| owner.parent == id)
                    && self.browser.busy_for(&run.turn.thread)
            })
    }
    pub(crate) fn template_idle(&self, id: &str) -> bool {
        self.ensure_removable(id).is_ok()
            && !self.loops.contains_key(id)
            && !self.queued.contains_key(id)
            && !self.browser_busy_for(id)
            && !self.digests.busy_for(id)
    }
    fn manageable(&self, peer: u64, id: &str) -> bool {
        if self.ensure_removable(id).is_err() {
            return false;
        }
        !self.loops.contains_key(id)
            && !self.queued.contains_key(id)
            && !self.browser_busy_for(id)
            && self.browser.gate(peer, id).is_ok()
    }
}

impl Workspace {
    pub(super) fn pending_chat_editor(&self, row: i64, public: &str, cx: &Context<Self>) -> bool {
        self.studio.edits.files.contains_key(&row)
            || self.studio.edits.missing.contains_key(&row)
            || self.studio.tools.has_agent_draft(row, cx)
            || self
                .local
                .as_ref()
                .is_some_and(|db| db.has_acp_draft(row).unwrap_or(true))
            || self.studio.quick.parked(public)
            || self.studio.quick.thread == public
    }

    pub(super) fn handle_pack(&self, peer: u64, m: &Value) -> Result<()> {
        let db = self.local.as_ref().ok_or("offline")?;
        let kind = m["type"].as_str().ok_or("invalid_request")?;
        let active = self.host.browser.project_surface(peer) && self.host.active(peer);
        let result = if active {
            db.pack_request(m, |id| {
                self.studio.quitting
                    || !self.host.manageable(peer, id)
                    || self.host.digests.busy_for(id)
                    || self.studio.runtime.busy(crate::store::jobs::Service::Tools)
            })
        } else {
            Err("请在配对侧栏操作模板。".into())
        };
        let mut reply = match result {
            Ok(result) => {
                for thread in result.changed {
                    self.host
                        .broadcast(json!({"type":"thread.updated","thread":thread}));
                }
                if result.refresh {
                    self.host
                        .broadcast(json!({"type":"pack.list","packs":result.response["packs"]}));
                }
                result.response
            }
            Err(e) => json!({"type":"error","family":"pack","request_type":kind,
                "error":if e.starts_with("无法读写"){"保存模板失败，请检查存储。"}else{&e}}),
        };
        if kind == "pack.save_user" {
            if let Some(id) = m["request_id"].as_str().filter(|s| {
                s.len() <= 100
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_'))
            }) {
                reply["request_id"] = json!(id);
            }
            self.host.send(peer, reply);
        } else {
            self.host.response(peer, m, reply);
        }
        Ok(())
    }

    pub(super) fn handle_projects(&self, peer: u64, m: &Value) -> Result<Value> {
        let db = self.local.as_ref().ok_or("standalone_required")?;
        if !self.host.browser.project_surface(peer) {
            return Ok(
                json!({"type":"project.error","error":"该入口不支持项目整理。","error_code":"PROJECT_METHOD_DENIED"}),
            );
        }
        let response = db.project_request(m, |id| {
            self.studio.quitting
                || !self.host.active(peer)
                || !self.host.manageable(peer, id)
                || self.host.digests.busy_for(id)
                || self.studio.runtime.busy(crate::store::jobs::Service::Tools)
                || self.host.env.busy()
                || db.host_id(id, true).map_or(true, |row| {
                    db.ticket_for(row).is_some() || db.ensure_parent_removable(row).is_err()
                })
        });
        if response["type"] == "project.changed" && response["unchanged"] != true {
            // Management ACKs are private. Other panels get fresh projections,
            // never a second operation receipt for a request they didn't make.
            if let Some(thread) = response.get("thread") {
                self.host
                    .broadcast(json!({"type":"thread.updated","thread":thread}));
            }
            if self.host.peers.len() > 1 {
                let state = db.project_request(&json!({"type":"project.list"}), |_| true);
                if state["type"] == "project.state" {
                    for &other in &self.host.peers {
                        if other != peer && self.host.browser.project_surface(other) {
                            self.host.send(other, state.clone());
                        }
                    }
                }
            }
        }
        Ok(response)
    }

    pub(super) fn handle_thread_management(
        &mut self,
        peer: u64,
        m: &Value,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        if m["type"] == "thread.extract_digest" {
            return self.extract_threads(peer, m, cx);
        }
        let db = self.local.as_ref().ok_or("standalone_required")?;
        let (response, events) = db.host_management(
            m,
            |id| {
                self.host.manageable(peer, id)
                    && !self.host.digests.busy_for(id)
                    && (m["type"] != "thread.cleanup_empty"
                        || db
                            .host_id(id, false)
                            .is_ok_and(|row| !self.pending_chat_editor(row, id, cx)))
            },
            || !self.studio.quitting && self.host.peers.contains(&peer) && self.host.active(peer),
        )?;
        if !events.is_empty() {
            for event in events {
                if let Some(id) = event["thread_id"]
                    .as_str()
                    .filter(|_| event["type"] == "thread.deleted")
                {
                    self.host.forget_thread(id);
                }
                self.host.broadcast(event);
            }
            self.refresh(cx);
        }
        Ok(Some(response))
    }
}

struct Batch {
    draft_id: Option<String>,
    peer: u64,
    ids: Vec<String>,
    stop: Arc<AtomicBool>,
}
impl Drop for Batch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(crate) struct Digests {
    permit: Option<(inference::Endpoint, String)>,
    peers: HashSet<u64>,
    running: Option<Batch>,
    draft_counts: HashMap<u64, drafts::Review>,
}
impl Digests {
    pub(crate) fn busy(&self) -> bool {
        self.running.is_some()
    }
    #[cfg(test)]
    pub(crate) fn insert_running_for_test(
        &mut self,
        peer: u64,
        thread_id: &str,
        stop: Arc<AtomicBool>,
    ) {
        self.running = Some(Batch {
            draft_id: None,
            peer,
            ids: vec![thread_id.to_owned()],
            stop,
        });
    }
    fn busy_for(&self, id: &str) -> bool {
        self.running
            .as_ref()
            .is_some_and(|run| run.ids.iter().any(|s| s == id))
    }
    pub(crate) fn enabled(&self) -> bool {
        self.permit.is_some() && !self.peers.is_empty()
    }
    pub(crate) fn revoke(&mut self) {
        self.permit = None;
        self.draft_counts.clear();
        self.peers.clear();
        self.stop(None);
    }
    pub(super) fn stop(&mut self, peer: Option<u64>) {
        if let Some(p) = peer {
            self.draft_counts.remove(&p);
            self.peers.remove(&p);
            if self.peers.is_empty() {
                self.permit = None;
            }
            self.running.take_if(|run| run.peer == p);
        } else if let Some(run) = &self.running {
            run.stop.store(true, Ordering::Release);
        }
    }
    pub(super) fn stop_thread(&mut self, id: &str) {
        if let Some(run) = &self.running
            && run.ids.iter().any(|key| key == id)
        {
            run.stop.store(true, Ordering::Release);
        }
    }
}

impl Workspace {
    pub(crate) fn enable_local_digests(&mut self) {
        if self.host.digests.enabled() {
            self.host.digests.revoke();
            self.host.status = "已撤销本机摘要、技能和专家归纳授权，正在生成的任务已停止。".into();
            return;
        }
        let peers = self
            .host
            .peers
            .iter()
            .copied()
            .filter(|&p| self.host.active(p))
            .collect::<HashSet<_>>();
        if !self.studio.quitting
            && !peers.is_empty()
            && !self.chosen.is_empty()
            && let Some(db) = &self.local
            && db.get("base").ok().flatten().as_ref() == Some(&self.endpoint)
            && db.get("model").ok().flatten().as_ref() == Some(&self.chosen)
            && let Ok(endpoint) = self.auxiliary_endpoint()
            && endpoint.provider() == inference::Provider::Local
        {
            self.host.digests.permit = Some((endpoint, self.chosen.clone()));
            self.host.digests.peers = peers;
            self.host.status =
                "本次连接可用本机模型生成摘要、专家与技能草稿。技能使用手动选择范围的脱敏摘录，每条最多 400 字符，共不超过 80 条。".into();
        } else {
            self.host.status = "请先启用并保存本机模型，再连接 Chrome 侧栏。".into();
        }
    }
}

fn digest_ids(m: &Value) -> Result<Vec<String>> {
    if m.as_object().is_none_or(|obj| {
        obj.keys().any(|key| {
            !matches!(
                key.as_str(),
                "type" | "id" | "batch_id" | "thread_id" | "thread_ids" | "force"
            )
        })
    }) || m.get("batch_id").is_some_and(|v| {
        v.as_str()
            .is_none_or(|s| s.len() > 128 || s.contains(char::is_control))
    }) || m.get("force").is_some_and(|v| !v.is_boolean())
    {
        return Err("invalid_digest_request".into());
    }
    let targets = match (m.get("thread_id"), m.get("thread_ids")) {
        (Some(one), None) => std::slice::from_ref(one),
        (None, Some(Value::Array(ids))) if (1..=20).contains(&ids.len()) => ids.as_slice(),
        _ => return Err("invalid_thread_ids".into()),
    };
    let mut ids = vec![];
    for target in targets {
        let id = target
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            })
            .ok_or("invalid_thread_id")?;
        if !ids.iter().any(|s| s == id) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

#[derive(Default)]
struct Extracted {
    ok: Vec<String>,
    failed: Vec<Value>,
}

impl Extracted {
    fn fail(&mut self, id: &str, reason: &str) {
        self.failed.push(json!({"id":id,"reason":reason}));
    }
    fn response(self, m: &Value) -> Value {
        let mut result = json!({"type":"thread.extract_digest.completed","ok":self.ok,"failed":self.failed,
            "extracted_count":self.ok.len()});
        if let Some(key) = m.get("batch_id") {
            result["batch_id"] = key.clone();
        }
        result
    }
}

struct DigestJob {
    source: DigestSource,
    lease: u64,
}

struct Approval {
    peer: u64,
    endpoint: inference::Endpoint,
    model: String,
    stop: Arc<AtomicBool>,
}

impl Approval {
    fn authorized(&self, s: &Workspace) -> bool {
        if s.studio.migration.busy() {
            return false;
        }
        !self.stop.load(Ordering::Acquire)
            && !s.studio.quitting
            && s.host.active(self.peer)
            && s.host.peers.contains(&self.peer)
            && s.host.digests.peers.contains(&self.peer)
            && self.endpoint.provider() == inference::Provider::Local
            && s.chosen == self.model
            && s.auxiliary_endpoint()
                .is_ok_and(|e| self.endpoint.same_generation(&e))
    }
    fn valid(&self, s: &Workspace, job: &DigestJob) -> bool {
        self.authorized(s)
            && s.host.manageable(self.peer, &job.source.public)
            && s.host.browser.revision(&job.source.public) == Some(job.lease)
    }
    pub(super) fn check_sources(&self, db: &Store, public_threads: &[&str]) -> Result<()> {
        let mut taints = crate::store::taints::TaintSet::singleton(
            crate::store::taints::TaintClass::PrivateLocal,
        );
        for &public in public_threads {
            let thread_id = db.host_id(public, false)?;
            taints.union_with(&db.thread_taint_union(thread_id)?);
        }
        let receiver = crate::store::taints::Receiver::from_endpoint(&self.endpoint, &self.model);
        db.check_receiver_disclosure(&receiver, &taints, false)
            .map_err(str::to_owned)
    }
    fn start(
        &self,
        s: &Workspace,
        job: &DigestJob,
    ) -> Result<async_channel::Receiver<Result<String>>> {
        let db = s.local.as_ref().ok_or("offline")?;
        if !self.valid(s, job) || db.digest_source(&job.source.public)? != job.source {
            return Err("digest_expired".into());
        }
        self.generate_for_sources(db, &[job.source.public.as_str()], job.source.prompt())
    }
    pub(super) fn generate_for_sources(
        &self,
        db: &Store,
        public_threads: &[&str],
        messages: Vec<Value>,
    ) -> Result<async_channel::Receiver<Result<String>>> {
        self.check_sources(db, public_threads)?;
        let stop = self.stop.clone();
        let endpoint = self.endpoint.clone();
        let model = self.model.clone();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("local-digest".into())
            .spawn(move || {
                let mut text = String::new();
                let result = endpoint
                    .stream_with_text_limit(
                        &model,
                        messages,
                        stop,
                        false,
                        Some((8192, "digest_too_long")),
                        |chunk| text.push_str(&chunk),
                    )
                    .map(|_| text);
                let _ = tx.try_send(result);
            })
            .map_err(|_| "digest_worker_unavailable")?;
        Ok(rx)
    }
}

impl Workspace {
    fn extract_threads(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        let ids = digest_ids(m)?;
        let db = self.local.as_ref().ok_or("offline")?;
        let mut result = Extracted::default();
        let approved = self
            .host
            .digests
            .permit
            .as_ref()
            .map(|(endpoint, model)| Approval {
                peer,
                endpoint: endpoint.clone(),
                model: model.clone(),
                stop: Arc::default(),
            });
        let Some(approval) = approved.filter(|p| p.authorized(self)) else {
            for id in ids {
                result.fail(&id, "请先在桌面为当前连接允许本机模型生成摘要。");
            }
            return Ok(Some(result.response(m)));
        };
        let mut jobs = vec![];
        for id in ids {
            if self.host.digests.running.is_some() || !self.host.manageable(peer, &id) {
                result.fail(&id, "thread_busy");
                continue;
            }
            let Some(lease) = self.host.browser.revision(&id) else {
                result.fail(&id, "lease_expired");
                continue;
            };
            let source = match db.digest_source(&id) {
                Ok(source) => source,
                Err(reason) => {
                    result.fail(
                        &id,
                        match reason.as_str() {
                            "no_content" | "thread_busy_or_overridden" | "thread_not_found" => {
                                &reason
                            }
                            _ => "history_unavailable",
                        },
                    );
                    continue;
                }
            };
            if m["force"] != true
                && let Some(frame) = source.cached(&approval.model)
            {
                self.host.send(peer, frame);
                result.ok.push(id);
            } else {
                jobs.push(DigestJob { source, lease });
            }
        }
        if jobs.is_empty() {
            return Ok(Some(result.response(m)));
        }
        self.host.digests.running = Some(Batch {
            draft_id: None,
            peer,
            ids: jobs.iter().map(|j| j.source.public.clone()).collect(),
            stop: approval.stop.clone(),
        });
        let request = m.clone();
        cx.spawn(async move |this, cx| {
            for job in jobs {
                let id = &job.source.public;
                let Ok(Ok(rx)) = this.update(cx, |s, _| approval.start(s, &job)) else {
                    result.fail(id, "digest_expired");
                    continue;
                };
                let began = Instant::now();
                let raw = loop {
                    if began.elapsed() >= Duration::from_secs(45)
                        || !this
                            .update(cx, |s, _| approval.valid(s, &job))
                            .unwrap_or(false)
                    {
                        approval.stop.store(true, Ordering::Release);
                        break None;
                    }
                    match rx.try_recv() {
                        Ok(value) => break value.ok(),
                        Err(async_channel::TryRecvError::Closed) => break None,
                        Err(async_channel::TryRecvError::Empty) => {
                            cx.background_executor()
                                .timer(Duration::from_millis(60))
                                .await
                        }
                    };
                };
                let Some(raw) = raw else {
                    result.fail(id, "digest_stopped_or_failed");
                    continue;
                };
                let saved = this.update(cx, |s, _| {
                    let db = s.local.as_ref().ok_or("offline")?;
                    let event = db.commit_digest(&job.source, &approval.model, &raw, || {
                        approval.valid(s, &job)
                    })?;
                    s.host.broadcast(event);
                    Ok::<(), String>(())
                });
                match saved {
                    Ok(Ok(())) => result.ok.push(id.clone()),
                    _ => result.fail(id, "digest_invalid_or_expired"),
                }
            }
            let _ = this.update(cx, |s, cx| {
                if s.host
                    .digests
                    .running
                    .take_if(|r| Arc::ptr_eq(&r.stop, &approval.stop))
                    .is_some()
                    && !s.studio.quitting
                    && s.host.active(peer)
                    && s.host.peers.contains(&peer)
                {
                    s.host.response(peer, &request, result.response(&request));
                    cx.notify();
                }
            });
        })
        .detach();
        Ok(None)
    }
}
