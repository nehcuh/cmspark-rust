//! Open an existing extension view from a local desktop click. No executable
//! string or URL is accepted from the model, the RPC channel or a project.
use super::*;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Destination {
    Panel,
    Capture,
    Meeting,
    Translation,
    Search,
    Confirm,
    // Only reachable from a pending image card, never the generic launcher.
    ImageReview,
    Browser,
    #[cfg(not(target_os = "macos"))]
    Window(&'static str, &'static str),
    #[cfg(target_os = "macos")]
    Image(&'static str, &'static str, &'static str),
}
impl Destination {
    pub(crate) const ALL: &[Self] = &[
        Self::Panel,
        Self::Capture,
        Self::Meeting,
        Self::Translation,
        Self::Search,
        Self::Confirm,
        Self::Browser,
        #[cfg(not(target_os = "macos"))]
        Self::Window("mini_capture", "窗口截图"),
        #[cfg(not(target_os = "macos"))]
        Self::Window("mini_ask", "截图问答"),
        #[cfg(not(target_os = "macos"))]
        Self::Window("mini_ocr", "模型识字"),
        #[cfg(not(target_os = "macos"))]
        Self::Window("mini_translate_image", "截图翻译"),
    ];
    #[cfg(target_os = "macos")]
    pub(crate) const IMAGES: [Self; 5] = [
        Self::Image("todo", "mini_todo", "选窗建待办"),
        Self::Image("capture", "mini_capture", "窗口截图"),
        Self::Image("ocr", "mini_ocr", "图片转文字"),
        Self::Image("ask", "mini_ask", "截图问答"),
        Self::Image("translate_image", "mini_translate_image", "截图翻译"),
    ];
    #[cfg(target_os = "macos")]
    pub(crate) fn image_action(self) -> Option<&'static str> {
        if let Self::Image(action, _, _) = self {
            Some(action)
        } else {
            None
        }
    }
    pub(crate) fn label(self) -> &'static str {
        match self {
            #[cfg(target_os = "macos")]
            Self::Image(_, _, label) => label,
            #[cfg(not(target_os = "macos"))]
            Self::Window(_, label) => label,
            Self::Panel => "对话侧栏",
            Self::Capture => "截图待办",
            Self::Meeting => "会议记录",
            Self::Translation => "翻译",
            Self::Search => "资料搜索",
            Self::Confirm => "确认中心",
            Self::ImageReview => "核对截图",
            Self::Browser => "切换到 Chrome",
        }
    }
    fn target(self) -> &'static str {
        match self {
            #[cfg(target_os = "macos")]
            Self::Image(_, target, _) => target,
            #[cfg(not(target_os = "macos"))]
            Self::Window(target, _) => target,
            Self::Panel => "panel",
            Self::Capture => "screenshot_todo",
            Self::Meeting => "mini_meeting",
            Self::Translation => "mini_translate",
            Self::Search => "mini_search",
            Self::Confirm => "open_confirm_center",
            Self::ImageReview => "open_image_review",
            Self::Browser => "open_browser",
        }
    }
    fn window_picker(self) -> bool {
        #[cfg(target_os = "macos")]
        {
            false
        }
        #[cfg(not(target_os = "macos"))]
        {
            matches!(self, Self::Window(..))
        }
    }
    fn command(self) -> bool {
        matches!(self, Self::Confirm | Self::ImageReview | Self::Browser)
    }
}
pub(super) struct Pending {
    peer: u64,
    id: String,
    until: Instant,
    view: Destination,
    ticket: Option<String>,
}
impl Pending {
    fn frame(&self) -> Value {
        if self.view.command() {
            json!({"type":"ui.command","id":self.id,"native_handoff":true,"action":self.view.target()})
        } else {
            let mut frame = json!({"type":"ui.open_sidepanel","id":self.id,"native_handoff":true,"destination":self.view.target()});
            if self.view.window_picker() {
                // The panel opens an empty picker. Its user must still choose
                // a window, inspect the frame and authorize each model call.
                frame["window_picker"] = json!(true);
            } else if let Some(ticket) = &self.ticket {
                frame["ticket"] = json!(ticket);
            }
            frame
        }
    }
    fn accepts(&self, peer: u64, m: &Value, now: Instant) -> bool {
        self.peer == peer
            && self.id == m["id"]
            && now < self.until
            && m["ok"].is_boolean()
            && if self.view.command() {
                m["type"] == "ui.command.result" && m["action"] == self.view.target()
            } else {
                m["type"] == "ui.open_sidepanel.result"
                    && m["destination"] == self.view.target()
                    && (!self.view.window_picker()
                        || m["ok"] == false
                        || m["window_picker"] == true)
                    && (self.view != Destination::Meeting
                        || m["ok"] == false
                        || m["meeting_opened"] == true)
            }
    }
}
impl Host {
    pub(super) fn single_panel(&self) -> Option<u64> {
        self.peers
            .iter()
            .copied()
            .find(|&p| self.browser.unique_panel(p) && self.active(p))
    }
    pub(crate) fn request_view(&mut self, view: Destination) {
        self.open_view(view, None);
    }
    pub(super) fn request_image_review(&mut self, peer: u64, id: &str) -> Result<()> {
        self.expire_handoff();
        if self.handoff.is_some() {
            return Err("正在切换 Chrome 窗口，请稍后重试。".into());
        }
        if self.single_panel() != Some(peer) {
            return Err("截图所属的 Chrome 已断开或连接已变化，请重新核对。".into());
        }
        self.post_scoped_view(peer, Destination::ImageReview, None, Some(id));
        Ok(())
    }
    pub(crate) fn request_visual_retry(&mut self, meeting: &str) {
        self.open_view(Destination::Meeting, Some(meeting));
    }
    fn open_view(&mut self, view: Destination, retry: Option<&str>) {
        #[cfg(target_os = "macos")]
        if view.image_action().is_some() || self.mini.transfer.busy() {
            return;
        }
        self.expire_handoff();
        if self.handoff.is_some() {
            return;
        }
        let Some(peer) = self.single_panel() else {
            self.handoff_status =
                "请在设置中连接一个 Chrome 扩展。若同时连接多个浏览器，请先断开其他连接。".into();
            return;
        };
        if let Some(id) = retry {
            if !self
                .meetings
                .visual_retry()
                .is_some_and(|(owner, current, _)| owner == peer && id == current)
            {
                self.handoff_status = "画面任务或连接已变化，请重新核对。".into();
                return;
            }
            self.post_scoped_view(peer, view, None, Some(id));
        } else {
            self.post_view(peer, view, None)
        }
    }
    pub(super) fn post_view(&mut self, peer: u64, view: Destination, ticket: Option<String>) {
        self.post_scoped_view(peer, view, ticket, None)
    }
    fn post_scoped_view(
        &mut self,
        peer: u64,
        view: Destination,
        ticket: Option<String>,
        target_id: Option<&str>,
    ) {
        let pending = Pending {
            peer,
            ticket,
            id: uuid::Uuid::new_v4().to_string(),
            until: Instant::now() + Duration::from_secs(8),
            view,
        };
        let mut frame = pending.frame();
        if let Some(id) = target_id {
            if view == Destination::ImageReview {
                frame["confirmation_id"] = json!(id);
            } else {
                frame["meeting_id"] = json!(id);
            }
        }
        self.send(peer, frame);
        self.handoff = Some(pending);
        self.handoff_status = format!("正在打开「{}」…", view.label());
    }
    pub(crate) fn opening_view(&self) -> bool {
        self.handoff.is_some()
    }
    pub(super) fn view_reply(&mut self, peer: u64, m: &Value) -> Option<Destination> {
        if let Some(request) = self.handoff.take_if(|p| p.accepts(peer, m, Instant::now())) {
            #[cfg(target_os = "macos")]
            if request.ticket.is_some() && m["ok"] != true {
                self.mini.transfer.clear();
            }
            self.handoff_status = if m["ok"] == true {
                format!("已在 Chrome 打开「{}」。", request.view.label())
            } else if request.view == Destination::ImageReview {
                "未打开这张截图。请核对请求是否仍有效，并确认 Chrome 扩展已更新。".into()
            } else if request.view == Destination::Panel {
                "Chrome 没有打开侧栏。请点浏览器工具栏中的 CMspark 图标。".into()
            } else {
                format!(
                    "未打开「{}」。请检查扩展连接或从浏览器进入。",
                    request.view.label()
                )
            };
            return Some(request.view);
        }
        None
    }
    pub(super) fn expire_handoff(&mut self) -> bool {
        #[cfg(target_os = "macos")]
        self.mini.transfer.expire();
        if self.handoff.as_ref().is_some_and(|p| {
            Instant::now() >= p.until || !self.active(p.peer) || !self.peers.contains(&p.peer)
        }) {
            #[cfg(target_os = "macos")]
            if self.handoff.as_ref().is_some_and(|p| p.ticket.is_some()) {
                self.mini.transfer.clear();
            }
            self.handoff = None;
            self.handoff_status = "未收到 Chrome 确认，请核对浏览器。不会自动重试。".into();
            true
        } else {
            false
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{Destination, Duration, Instant, Pending, json};
    #[test]
    fn acknowledgments_are_scoped_to_one_peer_one_destination_and_one_deadline() {
        let now = Instant::now();
        for &view in Destination::ALL {
            let req = Pending {
                peer: 3,
                ticket: None,
                id: "local".into(),
                view,
                until: now + Duration::from_secs(5),
            };
            let mut reply = req.frame();
            reply["type"] = json!(format!("{}.result", reply["type"].as_str().unwrap()));
            reply["ok"] = json!(true);
            if view.window_picker() {
                assert_eq!(reply["window_picker"], true);
                assert!(reply.get("ticket").is_none());
                reply["window_picker"] = json!(false);
                assert!(!req.accepts(3, &reply, now));
                reply["window_picker"] = json!(true);
            }
            if view == Destination::Meeting {
                assert!(!req.accepts(3, &reply, now));
                reply["meeting_opened"] = json!(true);
            }
            assert!(req.accepts(3, &reply, now));
            assert!(!req.accepts(4, &reply, now));
            assert!(!req.accepts(3, &reply, req.until));
            reply[if view.command() {
                "action"
            } else {
                "destination"
            }] = json!("other");
            assert!(!req.accepts(3, &reply, now));
        }
    }
}
