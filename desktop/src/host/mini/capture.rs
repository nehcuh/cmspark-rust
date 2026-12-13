//! A one-use handoff of a user-picked window. Only a random ticket goes
//! into the popup URL. The private reply is scoped to a paired panel.
use super::*;
use crate::host::handoff::Destination;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::{PromptButton, PromptLevel};
use std::time::Instant;
use zeroize::Zeroizing;

struct Ticket {
    key: String,
    peer: u64,
    action: &'static str,
    until: Instant,
    png: Zeroizing<Vec<u8>>,
}
#[derive(Default)]
pub(in crate::host) struct Transfer {
    picking: Option<(u64, Arc<AtomicBool>)>,
    ticket: Option<Ticket>,
}
impl Drop for Transfer {
    fn drop(&mut self) {
        self.clear();
    }
}
impl Transfer {
    pub(in crate::host) fn clear(&mut self) {
        self.ticket = None;
        if let Some((_, flag)) = self.picking.take() {
            flag.store(true, Ordering::Release);
        }
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        if self.ticket.as_ref().is_some_and(|t| t.peer == peer)
            || self.picking.as_ref().is_some_and(|t| t.0 == peer)
        {
            self.clear();
        }
    }
    pub(in crate::host) fn expire(&mut self) {
        self.ticket.take_if(|t| Instant::now() >= t.until);
    }
    pub(in crate::host) fn busy(&self) -> bool {
        self.picking.is_some()
    }
    fn publish(&mut self, peer: u64, action: &'static str, png: Zeroizing<Vec<u8>>) -> String {
        let key = uuid::Uuid::new_v4().to_string();
        self.ticket = Some(Ticket {
            peer,
            action,
            key: key.clone(),
            png,
            until: Instant::now() + Duration::from_secs(45),
        });
        key
    }
    fn claim(&mut self, peer: u64, m: &Value) -> Result<Ticket> {
        self.expire();
        self.ticket
            .take_if(|t| t.peer == peer && m["action"] == t.action && m["ticket"] == t.key)
            .ok_or_else(|| "截图已失效，请从桌面重新选择。".into())
    }
}
impl Workspace {
    pub(super) fn claim_image(&mut self, peer: u64, document: &str, m: &Value) -> Result<Value> {
        if !shape(m, &["ticket", "action"]) || !self.host.browser.unique_panel(peer) {
            return Err(BAD.into());
        }
        let ticket = self.host.mini.transfer.claim(peer, m)?;
        let mut result = json!({"image_base64":STANDARD.encode(&*ticket.png)});
        if ticket.action == "ask" {
            result["target"] = self
                .mini_target(peer, document, "ask")
                .map(|(_, t)| t)
                .unwrap_or_else(|_| json!({"id":"","label":"未设置","unavailable":UNAVAILABLE}));
        }
        Ok(result)
    }
    pub(crate) fn pick_for_mini(
        &mut self,
        view: Destination,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(action) = view.image_action() else {
            return;
        };
        let Some(peer) = self.host.single_panel() else {
            self.host.handoff_status = "请先连接一个 Chrome 扩展。".into();
            cx.notify();
            return;
        };
        self.host.expire_handoff();
        if self.host.opening_view()
            || self.host.mini.transfer.busy()
            || !crate::meeting::snapshot::supported()
            || self.studio.quitting
            || self.studio.migration.busy()
        {
            return;
        }
        self.host.mini.transfer.clear();
        let flag = Arc::new(AtomicBool::new(false));
        self.host.mini.transfer.picking = Some((peer, flag.clone()));
        self.host.handoff_status = "请确认截图并在系统选择器中点选窗口。".into();
        let prompt=w.prompt(PromptLevel::Warning,&format!("允许发送一张窗口截图用于「{}」？",view.label()),
            Some("整张窗口画面将发到已配对的 Chrome 扩展，仅限本次打开的页面领取一次。请避开隐私内容。翻译和问答仍需在页面中确认模型并点击发送。"),
            &[PromptButton::cancel("取消"),PromptButton::new("选择一个窗口")],cx);
        let start = Instant::now();
        cx.spawn(async move |this, cx| {
            let picked = if desktop_approval!(prompt, cx, flag, start + Duration::from_secs(60))
                && !flag.load(Ordering::Acquire)
                && this
                    .update(cx, |s, _| s.host.single_panel() == Some(peer))
                    .unwrap_or(false)
            {
                let stop = flag.clone();
                cx.background_executor()
                    .spawn(async move { crate::meeting::snapshot::pick(&stop) })
                    .await
            } else {
                Err("已取消窗口截图。".into())
            };
            let _ = this.update(cx, |s, cx| {
                if s.host
                    .mini
                    .transfer
                    .picking
                    .take_if(|(_, f)| Arc::ptr_eq(f, &flag))
                    .is_none()
                {
                    return;
                }
                s.host.handoff_status = match picked {
                    Ok(shot)
                        if matches!(action, "ask" | "translate_image")
                            && shot.png.len() > MODEL_LIMIT =>
                    {
                        "请缩小窗口后重试，问答和翻译只接受 4 MiB 以内的图片。".into()
                    }
                    Ok(shot)
                        if !flag.load(Ordering::Acquire)
                            && s.host.single_panel() == Some(peer)
                            && !s.studio.quitting
                            && !s.studio.migration.busy()
                            && !s.host.opening_view() =>
                    {
                        let key = s.host.mini.transfer.publish(peer, action, shot.png);
                        s.host.post_view(peer, view, Some(key));
                        cx.notify();
                        return;
                    }
                    Ok(_) => "连接已变化，截图已丢弃。".into(),
                    Err(e) => e,
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
#[cfg(test)]
mod tests {
    use super::{Instant, Transfer, Zeroizing, json};
    #[test]
    fn image_claim_is_single_use_bound_and_revocable() {
        let mut t = Transfer::default();
        let key = t.publish(4, "ocr", Zeroizing::new(vec![7]));
        let correct = json!({"action":"ocr","ticket":key});
        assert!(t.claim(5, &correct).is_err());
        assert!(t.claim(4, &json!({"action":"ask","ticket":key})).is_err());
        assert!(
            t.claim(4, &json!({"action":"ocr","ticket":"other"}))
                .is_err()
        );
        assert_eq!(*t.claim(4, &correct).unwrap().png, vec![7]);
        assert!(t.claim(4, &correct).is_err());
        t.publish(4, "ocr", Zeroizing::new(vec![8]));
        t.ticket.as_mut().unwrap().until = Instant::now();
        t.expire();
        assert!(t.ticket.is_none());
        t.publish(4, "ocr", Zeroizing::new(vec![9]));
        t.disconnect(4);
        assert!(t.ticket.is_none());
    }
}
