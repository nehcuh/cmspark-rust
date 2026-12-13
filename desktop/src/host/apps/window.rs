//! Window proposals use the same foreground process inspection and verification
//! as the local Resources page. Only a desktop click can inspect or dispatch.
use super::{Apps, Context, Scope, Target, Uuid, Value, Workspace, json};
use crate::desktop::{Intent, REVIEW_DELAY, State, TTL};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Windows {
    pending: Option<Request>,
    receipt: Option<Receipt>,
}
struct Request {
    task: Uuid,
    peer: u64,
    target: Target,
    intent: Intent,
    scope: Scope,
    since: Instant,
    ready: bool,
    preview: Option<Uuid>,
    window: State,
}
struct Receipt {
    peer: u64,
    task: Uuid,
    note: String,
    at: Instant,
    count: u8,
}
const STALE: &str = "SCOPE_CHANGED";
const CLOSED: &str = "CANCELLED";
const UNKNOWN: &str = "RESULT_UNVERIFIED";
const DENIED: &str = "请先在桌面设置中启用本机扩展工具并核对允许的应用。";
const KEEP: Duration = Duration::from_secs(5 * 60);
fn denied() -> Value {
    json!({"type":"error","family":"apps","error":DENIED})
}

impl Request {
    fn valid(&self, s: &Workspace) -> bool {
        s.host.active(self.peer)
            && s.host.peers.contains(&self.peer)
            && !s.studio.quitting
            && !s.studio.migration.busy()
            && self.scope == s.app_scope()
            && s.host.apps.selected(self.target)
            && s.host.apps.catalog.enabled(self.target)
    }
    fn key(&self) -> Uuid {
        self.preview.unwrap_or(self.task)
    }
    fn ready(&self) -> bool {
        if self.preview.is_some() {
            self.window.review().is_some_and(|p| p.2)
        } else {
            (REVIEW_DELAY..TTL).contains(&self.since.elapsed())
        }
    }
}
impl Windows {
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        self.pending.take_if(|p| p.peer == peer);
        self.receipt.take_if(|r| r.peer == peer);
    }
    pub(super) fn review(&self) -> Option<(Uuid, String)> {
        let p = self.pending.as_ref()?;
        if p.window.busy() {
            return None;
        }
        let text = match p.window.review() {
            Some((_, summary, _)) => {
                format!("Chrome 请求单次窗口操作\n{summary}\n可能显示私人内容。核对后仅执行一次。")
            }
            None => format!(
                "Chrome 请求 · {} · {}\n点击预览后在本机核对窗口。预览不执行操作，也不向浏览器发送窗口内容。",
                p.target.label(),
                p.intent.label()
            ),
        };
        Some((p.key(), text))
    }
    fn evidence(&mut self, peer: u64, id: &Value) -> Option<String> {
        let r = self.receipt.as_mut()?;
        if r.peer != peer || *id != r.task.to_string() || r.at.elapsed() >= KEEP || r.count >= 5 {
            return None;
        }
        r.count += 1;
        Some(r.note.clone())
    }
    fn finish(&mut self, reason: &str) -> Option<(u64, Value)> {
        let p = self.pending.take()?;
        let ok = reason.is_empty();
        let status = if ok {
            "已核实完成"
        } else if p.window.busy() || reason == UNKNOWN {
            "结果未核实，请在本机查看"
        } else {
            "未执行"
        };
        let note = format!(
            "{} · {} · {status}\n{}",
            p.target.label(),
            p.intent.label(),
            chrono::Local::now().format("%H:%M:%S")
        );
        self.receipt = Some(Receipt {
            peer: p.peer,
            task: p.task,
            note,
            at: Instant::now(),
            count: 0,
        });
        let mut msg = json!({"type":"computer.task.event","event":"finished","taskId":p.task,"ok":ok,"completed":usize::from(ok)});
        if !ok {
            msg["errorCode"] = json!(reason);
        }
        Some((p.peer, msg))
    }
}
impl Apps {
    pub(crate) fn review_label(&self) -> &'static str {
        if let Some(p) = &self.windows.pending {
            return if p.preview.is_none() {
                "预览窗口操作"
            } else {
                "确认本次窗口操作"
            };
        }
        if self.catalog.busy() {
            "批准清单变更"
        } else {
            "批准本次启动范围"
        }
    }
    pub(super) fn window_ready(&self) -> bool {
        self.windows
            .pending
            .as_ref()
            .is_none_or(|p| p.ready && p.ready())
    }
    fn request(&mut self, peer: u64, m: &Value, scope: Scope) -> Value {
        if self.windows.busy()
            || self.catalog.busy()
            || self.grants.pending().is_some()
            || self.running.is_some()
            || scope.model.is_empty()
            || m["user_gesture"] != true
            || m.as_object().is_none_or(|o| {
                o.keys().any(|k| {
                    !matches!(
                        k.as_str(),
                        "id" | "type" | "token" | "intent" | "user_gesture"
                    )
                })
            })
        {
            return denied();
        }
        let Some(target) = Target::ALL
            .into_iter()
            .find(|&t| m["token"] == t.token() && self.selected(t) && self.catalog.enabled(t))
        else {
            return denied();
        };
        let intent = match m["intent"].as_str() {
            Some("open") => Intent::Open,
            Some("visibility") => Intent::Visibility,
            Some("front") => Intent::AllWindows,
            _ => return denied(),
        };
        let task = Uuid::new_v4();
        self.windows.pending = Some(Request {
            task,
            peer,
            target,
            intent,
            scope,
            since: Instant::now(),
            ready: false,
            preview: None,
            window: State::default(),
        });
        json!({"type":"computer.task.event","event":"started","taskId":task,"app":target.label(),"task":format!("等待桌面预览 · {}",intent.label()),"total":1,"budget":1})
    }
}
impl Workspace {
    pub(super) fn window_request(&mut self, peer: u64, m: &Value, cx: &mut Context<Self>) -> Value {
        match m["type"].as_str() {
            Some("apps.window") => {
                let scope = self.app_scope();
                let reply = self.host.apps.request(peer, m, scope);
                if reply["event"] == "started" {
                    self.host.status = "请核对下方的单次窗口操作。".into();
                    cx.notify();
                }
                reply
            }
            Some("computer.task.abort") => {
                // No OS-level undo once dispatched. Never acknowledge it as stopped.
                let matched = self.host.apps.windows.pending.as_ref().is_some_and(|p| {
                    p.peer == peer && m["task_id"] == p.task.to_string() && !p.window.busy()
                });
                if matched {
                    self.end_window(CLOSED);
                    cx.notify();
                }
                json!({"type":"computer.task.abort.ack","task_id":m["task_id"].as_str().filter(|id|id.len()<=128).unwrap_or(""),"matched":usize::from(matched)})
            }
            Some("computer.evidence.open") => {
                let note = self.host.apps.windows.evidence(peer, &m["task_id"]);
                if let Some(note) = note {
                    self.host.status = format!("本机窗口回执 · {note}");
                    cx.notify();
                    json!({"type":"computer.evidence.open.result","ok":true,"scope":"desktop_receipt"})
                } else {
                    json!({"type":"computer.evidence.open.result","ok":false,"error":"not_found"})
                }
            }
            _ => denied(),
        }
    }
    fn end_window(&mut self, reason: &str) {
        if let Some((peer, msg)) = self.host.apps.windows.finish(reason) {
            if self.host.active(peer) {
                self.host.send(peer, msg);
            }
            if let Some(r) = &self.host.apps.windows.receipt {
                self.host.status = r.note.clone();
            }
        }
    }
    pub(super) fn cancel_window(&mut self) {
        self.end_window(STALE);
    }
    pub(super) fn answer_window(
        &mut self,
        id: Uuid,
        approve: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(p) = self
            .host
            .apps
            .windows
            .pending
            .as_ref()
            .filter(|p| p.key() == id && !p.window.busy())
        else {
            return false;
        };
        if !approve || !p.ready || !p.ready() || !p.valid(self) {
            self.end_window(CLOSED);
            cx.notify();
            return true;
        }
        let p = self.host.apps.windows.pending.as_mut().unwrap();
        if let Some(preview) = p.preview {
            if p.window.confirm(preview) {
                self.host.status = "窗口请求已发出，正在核对。".into();
                let peer = p.peer;
                let reply = json!({"type":"computer.task.event","taskId":p.task,"event":"step","seq":1,"action":"window","caption":p.intent.label(),"budgetLeft":0});
                self.host.send(peer, reply);
            } else {
                self.end_window(UNKNOWN);
            }
        } else {
            p.window.select(p.target);
            if let Some(preview) = p.window.prepare(p.target, p.intent) {
                p.preview = Some(preview);
                p.since = Instant::now();
                p.ready = false;
            } else {
                self.end_window("PREVIEW_UNAVAILABLE");
            }
        }
        cx.notify();
        true
    }
    pub(super) fn window_tick(&mut self, cx: &mut Context<Self>) {
        self.host
            .apps
            .windows
            .receipt
            .take_if(|r| r.at.elapsed() >= KEEP);
        let Some(p) = self.host.apps.windows.pending.as_ref() else {
            return;
        };
        if !p.valid(self) || p.since.elapsed() >= TTL {
            self.end_window(STALE);
            cx.notify();
            return;
        }
        let p = self.host.apps.windows.pending.as_mut().unwrap();
        if let Some(id) = p.preview
            && p.window.busy()
        {
            if let Some(ok) = p.window.verified(id) {
                self.end_window(if ok { "" } else { UNKNOWN });
                cx.notify();
            }
        } else if !p.ready && p.ready() {
            p.ready = true;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Apps, CLOSED, Scope, Target, json};
    #[test]
    fn proposals_cannot_execute_or_disclose_receipts_to_other_peers() {
        let app = Target::Calculator;
        let mut apps = Apps::default();
        apps.chosen.push((app, String::new()));
        let scope = Scope {
            model: "test".into(),
            apps: vec![],
        };
        let request =
            json!({"type":"apps.window","token":app.token(),"intent":"open","user_gesture":true});
        for key in [
            "command",
            "path",
            "argv",
            "x",
            "y",
            "user_gesture",
            "intent",
            "token",
        ] {
            let mut bad = request.clone();
            bad[key] = json!("other");
            assert_eq!(apps.request(7, &bad, scope.clone())["family"], "apps");
        }
        let started = apps.request(7, &request, scope);
        assert_eq!(started["event"], "started");
        let p = apps.windows.pending.as_ref().unwrap();
        assert!(p.preview.is_none() && !p.window.busy() && !p.ready);
        let (owner, result) = apps.windows.finish(CLOSED).unwrap();
        assert_eq!(owner, 7);
        assert_eq!(result["ok"], false);
        let id = &started["taskId"];
        assert!(apps.windows.evidence(8, id).is_none());
        for _ in 0..5 {
            assert!(apps.windows.evidence(7, id).is_some());
        }
        assert!(apps.windows.evidence(7, id).is_none());
        apps.disconnect(7);
        assert!(apps.windows.receipt.is_none());
    }
}
