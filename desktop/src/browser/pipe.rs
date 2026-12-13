//! Private, sequential Chrome DevTools Protocol transport. No debugger socket,
//! URL discovery, profile reuse, or client-supplied program/flags.
use super::{CLOSED, Deadline, worker::Guard};
use serde_json::{Value, json};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
type SendPipe = UnixStream;
#[cfg(unix)]
type Receive = UnixStream;
#[cfg(windows)]
use super::worker::{Receive, SendPipe};
const INVALID: &str = "浏览器返回了无法识别的消息，请重新打开。";
const MAX_REPLY: usize = 2 * 1024 * 1024;
const MAX_COMMAND: usize = 128 * 1024;

// Follow the main frame only while observing the result of a user action.
// A history restore can stop loading *before* its frame commit arrives.
#[derive(Default)]
pub(super) struct Navigation {
    frame: String,
    scheduled: bool,
    started: bool,
    document_request: bool,
    rejected: bool,
    first_commit: Option<String>,
    committed: Option<String>,
    within_document: bool,
}

impl Navigation {
    pub(super) fn watch(&mut self, frame: &str) {
        *self = Self {
            frame: frame.into(),
            ..Self::default()
        };
    }

    fn observe(&mut self, event: &Value) {
        if self.frame.is_empty() {
            return;
        }
        let params = &event["params"];
        let method = event["method"].as_str();
        if method == Some("Page.frameNavigated") && params["frame"]["id"] == self.frame {
            self.committed = params["frame"]["loaderId"].as_str().map(str::to_owned);
            if self.first_commit.is_none() {
                self.first_commit.clone_from(&self.committed);
            }
            self.started = self.committed.is_none();
            self.document_request = false;
            self.rejected = false;
            self.scheduled = false;
        } else if params["frameId"] == self.frame {
            match method {
                Some("Page.frameScheduledNavigation") => self.scheduled = true,
                Some("Page.frameClearedScheduledNavigation") => self.scheduled = false,
                Some("Page.frameStartedNavigating") => {
                    self.started = true;
                    self.rejected = false;
                    self.document_request = params["navigationType"] == "differentDocument"
                        && params["loaderId"].is_string();
                }
                Some("Page.frameStartedLoading") => self.started = true,
                // 204 responses and denied attachments stop the provisional
                // navigation without committing a document. Never treat that
                // stop as a successful snapshot of the previous page. History
                // restores can stop before their commit and must still wait.
                Some("Page.frameStoppedLoading" | "Page.downloadWillBegin")
                    if self.started && self.document_request =>
                {
                    self.rejected = true
                }
                Some("Page.navigatedWithinDocument") => {
                    self.scheduled = false;
                    self.started = false;
                    self.document_request = false;
                    self.rejected = false;
                    self.within_document = true;
                }
                _ => {}
            }
        }
    }

    pub(super) fn changed(&self) -> bool {
        self.started || self.scheduled || self.within_document || self.committed.is_some()
    }

    // Only a witnessed commit of the requested loader can be superseded by
    // location.replace. waiting() still requires the latest top-level loader.
    pub(super) fn ready(&self, frame: &Value, expected: Option<&str>) -> Result<bool, String> {
        if self.rejected {
            return Err(super::OPEN_FAILED.into());
        }
        Ok(!self.waiting(frame)
            && expected.is_none_or(|loader| {
                frame["id"] == self.frame
                    && (frame["loaderId"] == loader || self.first_commit.as_deref() == Some(loader))
            }))
    }

    fn waiting(&self, frame: &Value) -> bool {
        self.started
            || self.scheduled
            || self
                .committed
                .as_ref()
                .is_some_and(|id| frame["id"] != self.frame || frame["loaderId"] != *id)
    }
}

#[test]
fn only_a_confirmed_main_frame_commit_can_supersede_the_requested_loader() {
    let mut nav = Navigation::default();
    nav.watch("top");
    let frame = |id: &str, loader: &str| json!({"id":id,"loaderId":loader});
    let commit = |id: &str, loader: &str| json!({"method":"Page.frameNavigated","params":{"frame":frame(id,loader)}});
    let expected = Some("requested");
    let next = frame("top", "next");
    assert!(!nav.ready(&next, expected).unwrap());
    nav.observe(&commit("child", "requested"));
    nav.observe(&commit("top", "next"));
    assert!(!nav.ready(&next, expected).unwrap());
    nav.watch("top");
    nav.observe(&commit("top", "requested"));
    nav.observe(&commit("top", "next"));
    assert!(!nav.ready(&frame("top", "requested"), expected).unwrap());
    assert!(!nav.ready(&frame("child", "next"), expected).unwrap());
    assert!(nav.ready(&next, expected).unwrap());
}

#[test]
fn a_stopped_provisional_document_never_authorizes_a_read_of_the_previous_page() {
    let mut nav = Navigation::default();
    let old = json!({"id":"top","loaderId":"previous"});
    let start = |kind: &str| {
        json!({"method":"Page.frameStartedNavigating","params":{
            "frameId":"top","loaderId":"pending","navigationType":kind
        }})
    };
    let stop = |id: &str| json!({"method":"Page.frameStoppedLoading","params":{"frameId":id}});
    nav.watch("top");
    nav.observe(&start("differentDocument"));
    nav.observe(&stop("child"));
    assert!(!nav.ready(&old, None).unwrap());
    nav.observe(&stop("top"));
    assert_eq!(nav.ready(&old, None).unwrap_err(), super::OPEN_FAILED);
    nav.watch("top");
    nav.observe(&start("historyDifferentDocument"));
    nav.observe(&stop("top"));
    assert!(!nav.ready(&old, None).unwrap());
}

#[test]
fn navigation_waits_for_the_main_frame_commit_and_its_loader() {
    let mut nav = Navigation::default();
    nav.watch("top");
    let event = |method: &str| json!({"method":method, "params":{"frameId":"top"}});
    let old = json!({"id":"top","loaderId":"old"});
    let new = json!({"id":"top","loaderId":"new"});
    nav.observe(&json!({"method":"Page.frameScheduledNavigation","params":{"frameId":"child"}}));
    assert!(!nav.changed());
    nav.observe(&event("Page.frameScheduledNavigation"));
    assert!(nav.waiting(&old));
    nav.observe(&event("Page.frameClearedScheduledNavigation"));
    assert!(!nav.changed());
    nav.observe(&event("Page.frameStartedLoading"));
    nav.observe(&event("Page.frameStoppedLoading"));
    nav.observe(
        &json!({"method":"Page.frameNavigated","params":{"frame":{"id":"child","loaderId":"new"}}}),
    );
    assert!(nav.waiting(&old));
    nav.observe(&json!({"method":"Page.frameNavigated","params":{"frame":new}}));
    assert!(nav.waiting(&old));
    assert!(!nav.waiting(&new));

    nav.watch("top");
    assert!(!nav.changed());
    nav.observe(&event("Page.frameStartedNavigating"));
    nav.observe(&event("Page.navigatedWithinDocument"));
    assert!(nav.changed());
    assert!(!nav.waiting(&old));
}

pub(super) struct Pipe {
    // Declared first so its Drop waits for Chrome before the sockets vanish.
    guard: Guard,
    send: SendPipe,
    receive: Receive,
    pending: Vec<u8>,
    pub(super) navigation: Navigation,
    id: u64,
    closed: bool,
    between_frames: bool,
}

impl Pipe {
    pub(super) fn launch() -> Result<Self, String> {
        Self::spawn().map_err(|e| match e.kind() {
            #[cfg(target_os="linux")]
            io::ErrorKind::NotFound => "请先安装系统版 Google Chrome 或 Chromium。仅允许系统所有、不可由普通用户改写的原生程序。".into(),
            #[cfg(target_os="linux")]
            io::ErrorKind::Unsupported => "请在本机 X11 或 Wayland 图形会话中打开临时浏览器。".into(),
            #[cfg(target_os="macos")]
            io::ErrorKind::NotFound => "请先在「应用程序」目录安装 Google Chrome。".into(),
            #[cfg(windows)]
            _ => {
                let _=e;
                "无法启动临时浏览器，请确认 Program Files 中已安装 Google Chrome，且允许创建私有会话。".into()
            },
            #[cfg(unix)]
            _ => "无法启动临时 Chrome 窗口，请检查本机环境。".into(),
        })
    }

    fn spawn() -> io::Result<Self> {
        #[cfg(windows)]
        let (guard, send, receive) = Guard::launch()?;
        #[cfg(unix)]
        let (guard, send, receive) = {
            let (send, input) = UnixStream::pair()?;
            let (receive, output) = UnixStream::pair()?;
            send.set_nonblocking(true)?;
            receive.set_nonblocking(true)?;
            let guard = Guard::launch(input, output)?;
            (guard, send, receive)
        };
        Ok(Self {
            guard,
            send,
            receive,
            pending: Vec::new(),
            navigation: Navigation::default(),
            id: 0,
            closed: false,
            between_frames: true,
        })
    }

    pub(super) fn alive(&mut self) -> bool {
        !self.closed && self.guard.alive()
    }

    pub(super) fn request(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        deadline: &Deadline<'_>,
    ) -> Result<Value, String> {
        deadline.check()?;
        if self.closed {
            return Err(CLOSED.into());
        }
        self.id += 1;
        let mut value = json!({"id":self.id,"method":method,"params":params});
        if let Some(s) = session {
            value["sessionId"] = s.into();
        }
        let mut payload = serde_json::to_vec(&value).map_err(|_| INVALID)?;
        if payload.len() > MAX_COMMAND {
            return Err("输入内容过长，请精简。".into());
        }
        payload.push(0);
        // After an incomplete write or lost response the state is unknown.
        // Retire the connection, never replay a click or fill.
        self.closed = true;
        self.between_frames = false;
        let mut bytes = payload.as_slice();
        while !bytes.is_empty() {
            deadline.check()?;
            match self.send.write(bytes) {
                Ok(0) => return Err(CLOSED.into()),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => deadline.pause()?,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(CLOSED.into()),
            }
        }
        self.between_frames = true;
        let response = self.reply(session, deadline)?;
        self.closed = false;
        if response.get("error").is_some() {
            return Err("浏览器未能完成该操作，请核对窗口并重新读取。".into());
        }
        response
            .get("result")
            .filter(|r| r.is_object())
            .cloned()
            .ok_or(INVALID.into())
    }

    fn reply(&mut self, session: Option<&str>, deadline: &Deadline<'_>) -> Result<Value, String> {
        let mut buf = [0u8; 16384];
        let mut scanned = 0;
        loop {
            deadline.check()?;
            if let Some(size) = self.pending[scanned..].iter().position(|c| *c == 0) {
                let end = scanned + size;
                if end > MAX_REPLY {
                    return Err(INVALID.into());
                }
                let frame: Value =
                    serde_json::from_slice(&self.pending[..end]).map_err(|_| INVALID)?;
                self.pending.drain(..=end);
                scanned = 0;
                if let Some(id) = frame.get("id") {
                    if id.as_u64() != Some(self.id) || frame["sessionId"].as_str() != session {
                        return Err(INVALID.into());
                    }
                    return Ok(frame);
                }
                if frame["sessionId"].as_str() == session {
                    self.navigation.observe(&frame);
                }
                match frame["method"].as_str() {
                    Some(
                        "Target.detachedFromTarget"
                        | "Inspector.detached"
                        | "Inspector.targetCrashed",
                    ) => return Err(CLOSED.into()),
                    Some(_) => continue,
                    None => return Err(INVALID.into()),
                }
            }
            scanned = self.pending.len();
            if scanned > MAX_REPLY {
                return Err(INVALID.into());
            }
            match self.receive.read(&mut buf) {
                Ok(0) => return Err(CLOSED.into()),
                Ok(n) => self.pending.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => deadline.pause()?,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(CLOSED.into()),
            }
        }
    }

    #[cfg(test)]
    pub(super) fn profile(&self) -> &std::path::Path {
        &self.guard.profile
    }

    #[cfg(test)]
    pub(super) fn pid(&self) -> u32 {
        self.guard.pid
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        // An interrupted read is still safe to close, but never append a
        // command to a partially written frame.
        if self.between_frames {
            let _ = self
                .send
                .write_all(b"{\"id\":0,\"method\":\"Browser.close\"}\0");
        }
    }
}
