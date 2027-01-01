//! File bytes are transient. A worker can submit only while the original
//! connection, lease, conversation and approved model are still current.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Pending {
    pub(super) peer: u64,
    // Bounded correlation metadata only. Never retain the file or its name here.
    pub(super) request: Value,
    stop: Arc<AtomicBool>,
}
#[cfg(test)]
impl Pending {
    pub(in crate::host) fn new_for_test(peer: u64, request: Value) -> Self {
        Self {
            peer,
            request,
            stop: Arc::new(AtomicBool::new(false)),
        }
    }
}
pub(super) fn correlation(m: &Value) -> Value {
    let mut request = json!({});
    for key in [
        "id",
        "thread_id",
        "client_message_id",
        "clientMessageId",
        "upload_id",
        "uploadId",
    ] {
        if let Some(id) = m[key].as_str().filter(|s| s.len() <= 256) {
            request[key] = json!(id);
        }
    }
    if let Some(upload) = m["upload_id"].as_str().filter(|s| s.len() == 36) {
        request["upload_id"] = json!(upload);
    }
    request
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Host {
    pub(super) fn expire_upload(&mut self) {
        self.expire_uploads_on(None);
    }

    // The first observer (periodic tick or incoming frame) reports a transfer
    // once. A later RPC with a different request id still needs its own reply.
    fn expire_uploads_on(&mut self, frame: Option<(u64, &Value)>) -> bool {
        let mut consumed = false;
        if let Some((peer, m)) = frame
            && let Some(reply) = self.uploads.late_reply(peer, m)
        {
            if reply {
                self.upload_error(peer, m, uploads::TIMEOUT);
            }
            consumed = true;
        }
        for transfer in self.uploads.expire() {
            let matching = frame.filter(|(peer, m)| transfer.matches(*peer, m));
            if let Some((peer, m)) = matching {
                self.uploads.late_reply(peer, m);
                consumed = true;
            }
            let request = matching
                .and_then(|(_, m)| m["id"].as_str())
                .filter(|s| s.len() <= 256)
                .or(transfer.request.as_deref());
            self.response(
                transfer.peer,
                &json!({"id":request}),
                json!({"type":"file.upload_error","thread_id":transfer.thread,
                    "upload_id":transfer.upload,"error":uploads::TIMEOUT}),
            );
        }
        consumed
    }

    pub(crate) fn parsing_for(&self, public: &str) -> bool {
        self.uploads.staging_for(public) || self.parsing.contains_key(public)
    }
    pub(super) fn cancel_upload_for(&mut self, thread: &str) {
        self.cancel_matching_uploads(Some(thread));
    }
    pub(super) fn cancel_upload(&mut self) {
        self.cancel_matching_uploads(None);
    }
    fn cancel_matching_uploads(&mut self, thread: Option<&str>) {
        for transfer in self.uploads.cancel_stage(thread) {
            self.response(
                transfer.peer,
                &json!({"id": transfer.request}),
                json!({"type":"file.upload_error","thread_id":transfer.thread,
                    "upload_id":transfer.upload,"error":"已取消附件传输。"}),
            );
        }
        let cancelled: Vec<_> = self
            .parsing
            .extract_if(|key, _| thread.is_none_or(|t| t == key))
            .collect();
        for (_, pending) in cancelled {
            self.upload_error(pending.peer, &pending.request, "已取消附件解析。");
        }
    }
    pub(super) fn upload_status(&self, peer: u64, m: &Value, thread_id: &str, phase: &str) {
        let mut reply = json!({"type":"file.upload_status","phase":phase,"thread_id":thread_id});
        if let Some(upload) = m["upload_id"].as_str().filter(|s| s.len() == 36) {
            reply["upload_id"] = json!(upload);
        }
        if let Some(cid) = m["client_message_id"]
            .as_str()
            .or_else(|| m["clientMessageId"].as_str())
            .filter(|s| s.len() <= 256)
        {
            reply["client_message_id"] = json!(cid);
        }
        self.response(peer, m, reply);
    }
    pub(super) fn upload_error(&self, peer: u64, m: &Value, e: &str) {
        let error = if e.starts_with("无法读写") {
            "storage_error"
        } else {
            e
        };
        let id = m["thread_id"]
            .as_str()
            .filter(|s| s.len() <= 256)
            .unwrap_or("");
        let mut reply = json!({"type":"file.upload_error","thread_id":id,"error":error});
        if let Some(upload) = m["upload_id"].as_str().filter(|s| s.len() == 36) {
            reply["upload_id"] = json!(upload);
        }
        if let Some(cid) = m["client_message_id"]
            .as_str()
            .or_else(|| m["clientMessageId"].as_str())
            .filter(|s| s.len() <= 256)
        {
            reply["client_message_id"] = json!(cid);
        }
        self.response(peer, m, reply);
    }
}
impl Workspace {
    pub(super) fn receive_upload(
        &mut self,
        peer: u64,
        m: &mut Value,
        request: &Value,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if self.host.expire_uploads_on(Some((peer, m))) {
            return Ok(());
        }
        if self.studio.migration.busy() {
            return Err("migration_busy".into());
        }
        let db = self.local.as_ref().ok_or("offline")?;
        let thread = m["thread_id"].as_str().ok_or("missing_thread")?.to_owned();
        self.host
            .browser
            .gate(peer, &thread)
            .map_err(|_| "请先切换回侧栏对话。")?;
        let id = db.host_id(&thread, false)?;
        super::routes::check_fleet_scope(db, id, m)?;
        if db.worker_parent(id)?.is_some() {
            return Err("WORKER_READ_ONLY".into());
        }
        if !self.host.browser.panel_surface(peer) || !self.host.board_editor(&thread, peer) {
            return Err("BOARD_NOT_OWNED".into());
        }
        if !self.host.turn_writer(&thread, peer)
            || self.host.parsing.contains_key(&thread)
            || db.ticket_for(id).is_some_and(|ticket| {
                m["type"] == "file.upload.part"
                    || self
                        .host
                        .live
                        .get(&ticket)
                        .is_none_or(|r| r.peer != Some(peer))
            })
        {
            return Err("thread_busy".into());
        }
        let Some(work) = self.host.uploads.prepare(peer, m)? else {
            return Ok(());
        };
        let limits = db.upload_limits()?;
        // Completed workers can still have their results queued for the UI.
        if self.host.parsing.len() >= uploads::MAX_PARSERS
            || self.host.parsing.values().any(|p| p.peer == peer)
        {
            return Err("thread_busy".into());
        }
        if m.get("enqueue").is_some_and(|v| v != false)
            || m.get("message")
                .is_some_and(|v| v.as_str().is_none_or(|s| s.len() > 128 * 1024))
            || m.get("native_expected_context").is_some()
        {
            return Err("invalid_upload".into());
        }
        let replay = match m["clientMessageId"].as_str() {
            Some(key) if !key.is_empty() && key.len() <= 256 => db.has_upload_receipt(id, key)?,
            _ => false,
        };
        if !replay && db.ticket_for(id).is_some() {
            return Err("thread_busy".into());
        }
        let before = if replay {
            None
        } else {
            Some(self.host_scope(id, m)?)
        };
        let last = db.last_message_id(id)?;
        let revision = self.host.browser.revision(&thread).ok_or("invalid_lease")?;
        let stop = Arc::new(AtomicBool::new(false));
        self.host.parsing.insert(
            thread.clone(),
            Pending {
                peer,
                request: request.clone(),
                stop: stop.clone(),
            },
        );
        self.host.upload_status(peer, request, &thread, "parse");
        let msg = m.take();
        cx.spawn(async move |this, cx| {
            let worker = stop.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        work.parse_with_limits(&worker, limits)
                    }))
                    .unwrap_or_else(|_| Err("附件解析失败".into()))
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.host
                    .parsing
                    .get(&thread)
                    .is_none_or(|p| !Arc::ptr_eq(&p.stop, &stop))
                {
                    return;
                }
                let Some(pending) = s.host.parsing.remove(&thread) else {
                    return;
                };
                if s.studio.quitting || !s.host.active(peer) || !s.host.peers.contains(&peer) {
                    return;
                }

                let submit = (|| {
                    let parsed = result?;

                    if s.studio.migration.busy() {
                        return Err("migration_busy".into());
                    }
                    let db = s.local.as_ref().ok_or("offline")?;
                    if db.upload_limits()? != limits
                        || db.host_id(&thread, false)? != id
                        || s.host.browser.revision(&thread) != Some(revision)
                        || s.host.browser.gate(peer, &thread).is_err()
                    {
                        return Err("对话或授权已变化，请重新上传。".into());
                    }
                    if let Some(before) = before {
                        let current = s.host_scope(id, &msg)?;
                        if current.row != before.row
                            || current.fingerprint != before.fingerprint
                            || !before.endpoint.same_connection(&current.endpoint)
                            || db.last_message_id(id)? != last
                        {
                            return Err("对话或授权已变化，请重新上传。".into());
                        }
                    } else if !db.has_upload_receipt(
                        id,
                        msg["clientMessageId"].as_str().ok_or("missing_receipt")?,
                    )? {
                        // A replay that lost its receipt cannot become a new turn.
                        return Err("missing_receipt".into());
                    }
                    s.host_submit(peer, &msg, cx, Some(parsed))
                })();
                match submit {
                    Err(e) => s.host.upload_error(peer, &pending.request, &e),
                    Ok(Some(reply)) => s.host.response(peer, &msg, reply),
                    Ok(None) => {}
                }
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Pending;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[test]
    fn parser_cancel_keeps_only_rpc_identity() {
        for chunked in [true, false] {
            let mut m = serde_json::json!({"thread_id":"thread","id":"finish","message":"secret"});
            let mut expected = serde_json::json!({"thread_id":"thread","id":"finish"});
            if chunked {
                m["upload_id"] = serde_json::json!("00112233-4455-4677-8899-aabbccddeeff");
                m["part_count"] = serde_json::json!(2);
                expected["upload_id"] = m["upload_id"].clone();
            }
            assert_eq!(super::correlation(&m), expected);
            m["id"] = serde_json::json!("x".repeat(257));
            m["thread_id"] = serde_json::json!([{"nested":true}]);
            m["upload_id"] = serde_json::json!(["malformed"]);
            assert_eq!(super::correlation(&m), serde_json::json!({}));
        }
    }

    #[gpui_kit::test]
    fn cancellation_and_disconnect_stop_only_their_own_parser(cx: &mut gpui_kit::TestAppContext) {
        let (_window, app) = crate::tests::fixture(cx, false);
        app.update(cx, |s, _| {
            s.host.peers.extend([12, 13]);
            let pending = |peer| Pending {
                peer,
                request: serde_json::json!({"thread_id":"test"}),
                stop: Arc::new(AtomicBool::new(false)),
            };
            let a = pending(12);
            let b = pending(13);
            let stopped_a = a.stop.clone();
            let stopped_b = b.stop.clone();
            s.host.parsing.insert("one".into(), a);
            s.host.parsing.insert("two".into(), b);
            s.host.cancel_upload_for("one");
            assert!(stopped_a.load(Ordering::Acquire));
            assert!(!stopped_b.load(Ordering::Acquire));
            let next = pending(12);
            let stopped_next = next.stop.clone();
            s.host.parsing.insert("one".into(), next);
            s.host_disconnected(12);
            assert!(stopped_next.load(Ordering::Acquire));
            assert!(!stopped_b.load(Ordering::Acquire));
            assert!(s.host.parsing_for("two") && !s.host.parsing_for("one"));
            s.host.cancel_upload();
            assert!(stopped_b.load(Ordering::Acquire));
            assert!(s.host.parsing.is_empty());
        })
    }
}
