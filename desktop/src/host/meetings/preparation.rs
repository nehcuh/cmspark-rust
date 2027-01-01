//! The panel may open this view and read readiness. Only desktop actions
//! create grants. No transcript, model path or grouping token in the snapshot.
use super::*;
use crate::{Page, Panel, menu};
use gpui_kit::Window;

impl Workspace {
    pub(in crate::host) fn open_meeting_preparation(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> crate::Result<Value> {
        if m["v"] != 1
            || m["user_gesture"] != true
            || !m.as_object().is_some_and(|o| {
                o.keys()
                    .all(|k| matches!(k.as_str(), "type" | "v" | "user_gesture" | "id"))
            })
            || !self.host.active(peer)
            || !self.host.peers.contains(&peer)
            || self.linked()
            || self.disconnected
            || self.studio.quitting
        {
            return Err("请从已配对的 Chrome 会议页打开。".into());
        }
        if !matches!(self.page, Page::Chat | Page::Meetings)
            || self.panel != Panel::None
            || self.task_models.is_some()
            || self.host.book.busy
            || self.studio.text_review.is_some()
            || self.studio.minutes_setup.editing()
            || self.studio.migration.busy()
            || self.review_busy()
            || self.studio.runtime.busy(Service::Meeting)
        {
            return Err("请先在桌面完成当前操作，再打开「会议」。".into());
        }
        if self.page != Page::Meetings {
            self.page(Page::Meetings, w, cx);
        }
        self.host.meetings.preparing = Some(peer);
        self.studio.meeting_scroll.set_offset(Default::default());
        menu::raise(w, cx);
        cx.notify();
        Ok(json!({"type":"meeting.preparation.opened","v":1}))
    }

    pub(super) fn meeting_preparation(&self, peer: u64) -> Value {
        let host = &self.host.meetings;
        if self.meeting_peer() != Some(peer) || host.exiting || host.sharing() {
            return json!({"stage":"busy"});
        }
        let Some(p) = host.grant.as_ref() else {
            return json!({"stage":if host.busy() || self.review_busy() {"busy"} else if self.studio.speech_model().is_some() {"authorize"} else {"missing"},
                "system":cfg!(target_os="macos")});
        };
        if p.peer != peer || p.dictation.is_some() || p.expired() {
            return json!({"stage":"busy"});
        }
        let stage = if p.model.is_none() {
            "text"
        } else if !p.ready {
            "loading"
        } else if p.done() {
            "done"
        } else if p.active().is_some() || p.upload.as_ref().is_some_and(|u| !u.unstarted()) {
            "capturing"
        } else if p.upload.is_some() {
            "file"
        } else {
            "live"
        };
        let grouping = if p.grouping.is_none() {
            "off"
        } else if !p.done() {
            "enabled"
        } else if let Some(info) = p.grouping_offer() {
            if info["failed"] == true {
                "failed"
            } else if info["usable"].as_u64().unwrap_or(0)
                < if info["method"] == "embedding" { 2 } else { 4 }
            {
                "short"
            } else {
                "ready"
            }
        } else {
            "unavailable"
        };
        let editable = p.local_edits || host.assistant_enabled();
        let source = p.meeting.as_ref().is_some_and(|s| s.source().is_some());
        json!({"stage":stage,"meeting_id":p.meeting.as_ref().map(|s|&s.id),
            "media":if host.wave_allowed(){"wave"}else if host.video_allowed(){"video"}else{"none"},
            "grouping":grouping,
            "edits":if editable{"ready"}else if p.done() && source{"authorize"}else if p.done() {"unavailable"}else{"after"}})
    }
}
