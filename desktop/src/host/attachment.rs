//! File bytes are transient. A worker can submit only while the original
//! connection, lease, conversation and approved model are still current.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Pending {
    pub(super) peer: u64,
    stop: Arc<AtomicBool>,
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
    // exactly once. Correlate an arriving frame before any parsing/gating errors.
    fn expire_uploads_on(&mut self, frame: Option<(u64, &Value)>) -> bool {
        let mut consumed = frame.is_some_and(|(peer, m)| self.uploads.expired_for(peer, m));
        for transfer in self.uploads.expire() {
            let matching = frame.filter(|(peer, m)| transfer.matches(*peer, m));
            consumed |= matching.is_some();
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
        for (thread, pending) in cancelled {
            self.send(
                pending.peer,
                json!({"type":"file.upload_error","thread_id":thread,"error":"已取消附件解析。"}),
            );
        }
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
        self.response(peer, m, reply);
    }
}
impl Workspace {
    pub(super) fn receive_upload(
        &mut self,
        peer: u64,
        m: &mut Value,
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
        if db.worker_parent(id)?.is_some() {
            return Err("WORKER_READ_ONLY".into());
        }
        if self.host.parsing.contains_key(&thread)
            || (m["type"] == "file.upload.part" && db.ticket_for(id).is_some())
        {
            return Err("thread_busy".into());
        }
        let Some(work) = self.host.uploads.prepare(peer, m)? else {
            return Ok(());
        };
        // Completed workers can still have their results queued for the UI.
        if self.host.parsing.len() >= uploads::MAX_PARSERS {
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
                stop: stop.clone(),
            },
        );
        self.host.send(
            peer,
            json!({"type":"file.upload_status","phase":"parse","thread_id":thread}),
        );
        let msg = m.take();
        cx.spawn(async move |this, cx| {
            let worker = stop.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work.parse(&worker)))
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
                let _pending = s.host.parsing.remove(&thread);
                if s.studio.quitting || !s.host.active(peer) || !s.host.peers.contains(&peer) {
                    return;
                }

                let submit = (|| {
                    let parsed = result?;

                    if s.studio.migration.busy() {
                        return Err("migration_busy".into());
                    }
                    let db = s.local.as_ref().ok_or("offline")?;
                    if db.host_id(&thread, false)? != id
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
                    Err(e) => s.host.upload_error(peer, &msg, &e),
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

    #[gpui_kit::test]
    fn cancellation_and_disconnect_stop_only_their_own_parser(cx: &mut gpui_kit::TestAppContext) {
        let (_window, app) = crate::tests::fixture(cx, false);
        app.update(cx, |s, _| {
            s.host.peers.extend([12, 13]);
            let pending = |peer| Pending {
                peer,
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
