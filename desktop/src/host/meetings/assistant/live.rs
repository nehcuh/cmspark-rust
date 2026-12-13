//! The panel's live draft is temporary. Forward only complete, bounded
//! items with quotes verified against this batch's transcript. Never
//! forward raw model fragments or persist a partial response.
use super::*;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{self, Receiver, SyncSender};

pub(super) struct Preview {
    run: String,
    cursor: usize,
    rx: Receiver<String>,
}
pub(super) struct Writer {
    tx: SyncSender<String>,
    sent: usize,
    attempts: usize,
    prior: String,
    size: usize,
}
pub(super) fn channel(run: &str, cursor: usize, prior: &str) -> (Preview, Writer) {
    let (tx, rx) = mpsc::sync_channel(12);
    (
        Preview {
            run: run.into(),
            cursor,
            rx,
        },
        Writer {
            tx,
            sent: 0,
            attempts: 0,
            prior: prior.into(),
            size: prior.len(),
        },
    )
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Point {
    point: String,
    line: usize,
    quote: String,
}

impl Writer {
    pub(super) fn observe(&mut self, body: &str, chunk: &str, rows: &[&str]) {
        // Reparse from the fixed top-level prefix. This also handles split
        // escaped strings and separators. Bound adversarial one-byte SSEs.
        if self.sent >= 12 || self.attempts >= 64 || !chunk.contains(['}', ']', ',']) {
            return;
        }
        self.attempts += 1;
        let mut tail = body;
        for start in ["{", "\"items\"", ":", "["] {
            let Some(next) = tail.trim_start().strip_prefix(start) else {
                return;
            };
            tail = next;
        }
        for index in 0..12 {
            let content = tail.trim_start();
            if !content.starts_with('{') {
                return;
            }
            let mut iter = serde_json::Deserializer::from_str(content).into_iter::<Point>();
            let Some(Ok(point)) = iter.next() else {
                return;
            };
            tail = content[iter.byte_offset()..].trim_start();
            if !tail.starts_with([',', ']']) {
                return;
            }
            if index == self.sent {
                let encoded = json!({"items":[point]}).to_string();
                if clean(&encoded, 12_000).is_err() {
                    return;
                }
                let Ok(verified) = crate::runtime::verified_notes(&encoded, rows) else {
                    return;
                };
                if clean(&verified, 12_000).is_err() || self.size + verified.len() > 128 * 1024 {
                    return;
                }
                self.size += verified.len();
                let text = if self.sent == 0 {
                    format!("{}{verified}", self.prior)
                } else {
                    verified
                };
                if self.tx.try_send(text).is_err() {
                    return;
                }
                self.sent += 1;
            }
            let Some(next) = tail.strip_prefix(',') else {
                return;
            };
            tail = next;
        }
    }
}

impl Assistant {
    pub(super) fn live_preview(&self, s: &Meeting) -> Option<Value> {
        let job = self.pending.iter().find(|p| p.lane == LIVE)?;
        if job.task.is_finished()
            || job.stop.load(Ordering::Acquire)
            || job.deadline <= Instant::now()
            || self.model.is_none()
            || job.owner != s.id
            || !s.recording()
        {
            return None;
        }
        let progress = job.preview.as_ref()?;
        let text = progress.rx.try_iter().collect::<String>();
        if text.is_empty() {
            return None;
        }
        let token = self.tickets.get(LIVE)?;
        if token.until <= Instant::now()
            || token.cursor != progress.cursor
            || token.scope != service::scope(s)
            || job.token.as_deref() != Some(&token.id)
        {
            return None;
        }
        Some(
            json!({"type":"meeting.live.delta","v":1,"meeting_id":s.id,"run":progress.run,"text":text}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn buffered_items_are_never_sent_after_cancel_expiry_peer_or_scope_change() {
        use crate::host::meetings::capture::Capture;
        for action in [
            "active", "stop", "token", "edited", "switched", "expired", "ended", "revoked",
        ] {
            let mut s = Meeting {
                id: uid(),
                title: "fixture".into(),
                started: "now".into(),
                ended: None,
                retained: false,
                notes: Notes::default(),
                capture: Some(Capture::new(uid(), None)),
            };
            let model = Model {
                name: "fixture".into(),
                endpoint: crate::inference::Endpoint::local("http://127.0.0.1:32109/v1", "")
                    .unwrap(),
                usage: false,
            };
            let mut a = Assistant::default();
            a.model = Some(Arc::new(model));
            let token = a.prepare(LIVE, service::scope(&s), 60).unwrap();
            let (progress, writer) = channel("fixture", 0, "");
            let (release, held) = mpsc::sync_channel::<()>(1);
            let task = std::thread::spawn(move || {
                let _ = held.recv();
                Err("aborted")
            });
            a.pending.push(Pending {
                preview: Some(progress),
                lane: LIVE,
                generation: None,
                owner: s.id.clone(),
                request: uid(),
                token: Some(token.clone()),
                deadline: Instant::now() + Duration::from_secs(60),
                stop: Arc::default(),
                task,
            });
            writer.tx.try_send("verified".into()).unwrap();
            match action {
                "stop" => a.cancel(LIVE, &json!(token)),
                "token" => a.pending[0].token = Some(uid()),
                "edited" => s.notes.reference = "different".into(),
                "switched" => s.id = uid(),
                "expired" => a.pending[0].deadline = Instant::now(),
                "ended" => s.capture = None,
                "revoked" => a.revoke(),
                _ => {}
            }
            let result = a.live_preview(&s);
            assert_eq!(result.is_some(), action == "active");
            assert!(s.notes.draft.is_empty());
            assert!(a.live_preview(&s).is_none());
            drop(release);
            assert!(a.pending.pop().unwrap().task.join().unwrap().is_err());
        }
    }
    #[test]
    fn only_new_complete_items_with_verified_quotes_reach_the_draft() {
        let (preview, mut writer) = channel("fixture", 0, "prior");
        let lines = ["[原文第 1 行] 周五交付", "[原文第 2 行] 周一复核"];
        let prefix = r#"{"items":[{"line":1,"point":"交付 }","quote":"周"#;
        writer.observe(prefix, prefix, &lines);
        assert!(preview.rx.try_recv().is_err());
        let body = format!("{prefix}五交付\"}},");
        writer.observe(&body, "},", &lines);
        let first = preview.rx.try_recv().unwrap();
        assert!(first.starts_with("prior") && first.contains("周五交付"));
        writer.observe(&body, "},", &lines);
        assert!(preview.rx.try_recv().is_err());
        let next = format!(r#"{body}{{"line":2,"point":"复核","quote":"周一"}}]"#);
        writer.observe(&next, "]", &lines);
        let second = preview.rx.try_recv().unwrap();
        assert!(!second.contains("prior") && second.contains("周一"));
        for point in [
            json!({"line":2,"point":"wrong","quote":"周五"}),
            json!({"line":1,"point":"password=private-credential","quote":"周五"}),
            json!({"line":1,"point":"unknown","quote":"周五","raw":"secret"}),
        ] {
            let (draft, mut writer) = channel("fixture", 0, "");
            let body = json!({"items":[point]}).to_string();
            writer.observe(&body, &body, &lines);
            assert!(draft.rx.try_recv().is_err());
        }
    }
}
