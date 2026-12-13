//! Read-only projection of an explicitly opened desktop PTY. The transport
//! can request a review or focus. It has no route to Shell::key or ioctl.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
#[cfg(test)]
mod tests;

const UNAVAILABLE: &str = "终端未共享或授权已失效。请在编程面板重新选择工作目录。";
const ONLY_LOCAL: &str = "请在桌面继续输入。网页和模型无法控制本机终端。";
const HEARTBEAT: Duration = Duration::from_secs(15);
const STALE: Duration = Duration::from_secs(48);
const OPEN_WINDOW: Duration = Duration::from_secs(55);

#[derive(Clone)]
pub(super) struct Route {
    peer: u64,
    channel: Uuid,
    id: String,
}
impl Route {
    fn accepts(&self, peer: u64, m: &Value) -> bool {
        peer == self.peer && m["id"] == self.id && m["channel"] == self.channel.to_string()
    }
    fn frame(&self, mut value: Value) -> Value {
        value["id"] = json!(self.id);
        value["channel"] = json!(self.channel);
        value
    }
}

pub(super) struct Link {
    pub(super) route: Route,
    grant: Uuid,
    thread: String,
    born: Instant,
    pub(super) shared: bool,
    sent: Instant,
    ping: Instant,
    reply: Instant,
    viewport: (u16, u16),
    paused: bool,
    dirty: bool,
    seq: u64,
    pending: Option<Instant>,
}

fn viewport(m: &Value) -> Option<(u16, u16)> {
    let dim = |v: &Value| {
        u16::try_from(v.as_u64()?)
            .ok()
            .filter(|n| (1..=4096).contains(n))
    };
    Some((dim(&m["cols"])?, dim(&m["rows"])?))
}
fn shape(m: &Value, extra: &[&str]) -> bool {
    m.as_object().is_some_and(|map| {
        map.keys()
            .all(|k| matches!(k.as_str(), "type" | "id" | "channel") || extra.contains(&k.as_str()))
    })
}
fn error(code: &str, msg: &str) -> Value {
    json!({"type":"terminal.error","code":code,"error":msg})
}

// Project only visible, sanitized text. No OSC, control replies, title,
// clipboard, scrollback, or model-visible terminal bytes leave the desktop.
fn visible(screen: &vt100::Screen, (cols, rows): (u16, u16), max: usize) -> (String, bool) {
    let (height, width) = screen.size();
    let from = height.saturating_sub(rows) as usize;
    let mut text = String::new();
    let mut cropped = from > 0 || cols < width;
    for (i, row) in screen.rows(0, cols.min(width)).skip(from).enumerate() {
        if i > 0 {
            text.push_str("\r\n");
        }
        for c in row.chars() {
            if c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
                cropped = true;
            } else {
                text.push(c);
            }
        }
    }
    if text.len() > max {
        text.drain(..text.ceil_char_boundary(text.len() - max));
        cropped = true;
    }
    (text, cropped)
}

impl Link {
    fn request(peer: u64, m: &Value) -> Option<Self> {
        if !shape(
            m,
            &["cols", "rows", "thread_id", "user_gesture", "read_only"],
        ) || m["type"] != "terminal.open"
            || m["user_gesture"] != true
            || m["read_only"] != true
        {
            return None;
        }
        let id = m["id"].as_str()?.strip_prefix("term.")?;
        if !(1..=100).contains(&id.len())
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
        {
            return None;
        }
        let channel = m["channel"].as_str()?;
        let uuid = Uuid::parse_str(channel).ok()?;
        if uuid.is_nil() || channel != uuid.to_string() {
            return None;
        }
        let thread = m["thread_id"].as_str()?;
        if thread.is_empty() || thread.len() > 256 || thread.contains(char::is_control) {
            return None;
        }
        let now = Instant::now();
        Some(Self {
            route: Route {
                peer,
                channel: uuid,
                id: format!("term.{id}"),
            },
            thread: thread.into(),
            grant: Uuid::nil(),
            born: now,
            shared: false,
            sent: now,
            ping: now,
            reply: now,
            viewport: viewport(m)?,
            paused: false,
            dirty: true,
            seq: 0,
            pending: None,
        })
    }

    pub(super) fn current(&self, s: &Workspace) -> bool {
        if !self.shared && self.born.elapsed() >= OPEN_WINDOW {
            return false;
        }
        if self.shared
            && (self.reply.elapsed() >= STALE || self.pending.is_some_and(|t| t.elapsed() >= STALE))
        {
            return false;
        }
        s.panel_grant(self.route.peer, &self.thread) == Some(self.grant)
    }

    fn authorized(&self, s: &Workspace) -> bool {
        s.panel_directory(self.route.peer, &self.thread)
            .is_some_and(|(id, _)| id == self.grant)
    }

    pub(super) fn update(&mut self, screen: &vt100::Screen, changed: bool) -> Option<Value> {
        if !self.shared {
            return None;
        }
        self.dirty |= changed;
        if self.ping.elapsed() >= HEARTBEAT {
            self.ping = Instant::now();
            return Some(self.route.frame(json!({"type":"terminal.heartbeat"})));
        }
        // One bounded in-flight screen at most. Coalesce newer screens, never
        // enqueue unbounded deltas behind a slow or suspended browser tab.
        if !self.dirty
            || self.paused
            || self.pending.is_some()
            || self.sent.elapsed() < Duration::from_millis(90)
        {
            return None;
        }
        let (text, truncated) = visible(screen, self.viewport, 16 * 1024 - 16);
        let bytes = STANDARD.encode(format!("\x1b[2J\x1b[H{text}"));
        self.sent = Instant::now();
        self.pending = Some(self.sent);
        self.seq += 1;
        self.dirty = false;
        Some(self.route.frame(
            json!({"type":"terminal.data","seq":self.seq,"b64":bytes,"truncated":truncated}),
        ))
    }

    fn event(&mut self, kind: &str, m: &Value, screen: &vt100::Screen) -> Option<Value> {
        let invalid = || Some(error("invalid_frame", "终端消息无效。"));
        match kind {
            "terminal.ping" if shape(m, &[]) => self.reply = Instant::now(),
            "terminal.pause" | "terminal.resume" if shape(m, &[]) => {
                self.paused = kind == "terminal.pause";
                self.dirty = true;
            }
            "terminal.resize" if shape(m, &["cols", "rows"]) => {
                let Some(size) = viewport(m) else {
                    return invalid();
                };
                self.viewport = size;
                self.dirty = true;
            }
            "terminal.ack" if shape(m, &["seq"]) => {
                if self.pending.is_none() || m["seq"].as_u64() != Some(self.seq) {
                    return invalid();
                }
                self.pending = None;
            }
            "terminal.tail.read" if shape(m, &[]) && !self.paused => {
                let (text, truncated) = visible(screen, self.viewport, 3600);
                return Some(
                    json!({"type":"terminal.tail","result":{"success":true,"data":{
                        "bytes":text.len(),"text":text,"truncated":truncated,"tainted":true
                    }}}),
                );
            }
            "terminal.tail.read" => {
                return Some(json!({"type":"terminal.tail","result":{"success":false,
                "error":"TERMINAL_TAIL_UNAVAILABLE","error_code":"TERMINAL_TAIL_UNAVAILABLE"}}));
            }
            _ => return Some(error("native_only", ONLY_LOCAL)),
        }
        None
    }
}

impl Workspace {
    pub(crate) fn terminal_thread_changed(
        &mut self,
        peer: u64,
        thread: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.studio.tools.terminal.as_ref()
            && state
                .panel
                .as_ref()
                .is_some_and(|p| p.route.peer == peer && p.thread != thread)
        {
            self.close_terminal(state.ticket, "已切换对话，终端共享已结束。", cx)
        }
    }

    pub(super) fn terminal_authorized(&self) -> bool {
        self.studio
            .tools
            .terminal
            .as_ref()
            .is_some_and(|s| s.panel.as_ref().is_none_or(|p| p.authorized(self)))
    }

    pub(crate) fn panel_terminal(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        let kind = m["type"].as_str()?;
        if kind == "terminal.open" {
            let Some(mut link) = Link::request(peer, m) else {
                return Some(error("native_only", ONLY_LOCAL));
            };
            let fail = |code, msg| Some(link.route.frame(error(code, msg)));
            let Some((grant, path)) = self.panel_directory(peer, &link.thread) else {
                return fail("permission", UNAVAILABLE);
            };
            if self.disconnected
                || self.studio.quitting
                || self.studio.migration.busy()
                || !self.studio.tools.plugin_idle()
                || self.studio.runtime.busy(Service::Tools)
                || self.plugin_review().is_some()
                || self.held_agent().is_some()
            {
                return fail("busy", "请先在桌面结束当前工具或终端会话。");
            }
            let Ok(dir) = pty::Directory::inspect(&path) else {
                return fail("permission", UNAVAILABLE);
            };
            let Some(db) = self.local.as_ref() else {
                return fail("permission", UNAVAILABLE);
            };
            let selected = db.selected;
            link.grant = grant;
            let ticket = Uuid::new_v4();
            let route = link.route.clone();
            cx.activate(true);
            w.activate_window();
            self.page(Page::Resources, w, cx);
            self.studio.tools.show = true;
            self.studio.mac.desktop.clear();
            self.studio.tools.terminal = Some(State {
                ticket,
                thread: selected,
                since: Instant::now(),
                ready: false,
                stage: Stage::Review(dir),
                panel: Some(link),
            });
            self.watch_terminal(ticket, Some(route), cx);
            cx.notify();
            return None;
        }
        // Check peer, connection, tab channel and session even before close.
        let Some(state) = self.studio.tools.terminal.as_ref() else {
            return Some(error("native_only", ONLY_LOCAL));
        };
        let Some(link) = state.panel.as_ref().filter(|p| p.route.accepts(peer, m)) else {
            return Some(error("native_only", ONLY_LOCAL));
        };
        let ticket = state.ticket;
        if (kind == "terminal.close" && shape(m, &[]))
            || !self.terminal_current(ticket)
            || (matches!(kind, "terminal.focus" | "terminal.tail.read")
                && !self.terminal_authorized())
        {
            self.close_terminal(ticket, "终端共享已结束。", cx);
            return None;
        }
        if !link.shared {
            return Some(link.route.frame(error("permission", UNAVAILABLE)));
        }
        let session = self.studio.tools.terminal.as_mut()?;
        let link = session.panel.as_mut()?;
        let Stage::Running(shell, focus) = &session.stage else {
            return None;
        };
        if kind == "terminal.focus" && shape(m, &["user_gesture"]) && m["user_gesture"] == true {
            cx.activate(true);
            w.activate_window();
            focus.focus(w, cx);
            cx.notify();
            return None;
        }
        link.event(kind, m, shell.screen())
            .map(|frame| link.route.frame(frame))
    }

    pub(super) fn watch_terminal(
        &self,
        ticket: Uuid,
        route: Option<Route>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            while let Ok(Some(delay)) = this.update(cx, |s, cx| s.terminal_tick(ticket, cx)) {
                cx.background_executor().timer(delay).await;
            }
            // Also covers page changes and approvals cancelled through Tools.
            if let Some(route) = route {
                let _ = this.update(cx, |s, _| {
                    s.terminal_reply(route.peer, route.frame(json!({"type":"terminal.closed"})))
                });
            }
        })
        .detach();
    }

    pub(super) fn share_terminal(
        &mut self,
        ticket: Uuid,
        clicks: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if clicks != 1 || !w.is_window_active() || !self.terminal_current(ticket) {
            return;
        }
        if !self.terminal_authorized() {
            self.close_terminal(ticket, UNAVAILABLE, cx);
            return;
        }
        let Some(state) = self.studio.tools.terminal.as_mut() else {
            return;
        };
        if !matches!(state.stage, Stage::Running(..))
            || !state.ready
            || state.since.elapsed() < WAIT
        {
            return;
        }
        let Some(link) = state.panel.as_mut().filter(|p| !p.shared) else {
            return;
        };
        link.shared = true;
        link.reply = Instant::now();
        link.ping = link.reply;
        let peer = link.route.peer;
        let frame=link.route.frame(json!({"type":"terminal.opened","platform":"darwin","launch_kind":"local_shell","read_only":true}));
        self.terminal_reply(peer, frame);
        cx.notify();
    }
}

impl Route {
    pub(super) fn peer(&self) -> u64 {
        self.peer
    }
}
