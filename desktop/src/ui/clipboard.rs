//! GPUI's writer has no result. Only acknowledge the requested content after
//! it can be read back, and never schedule a later write over a newer copy.
use super::*;

pub(crate) const RETRY: &str = "无法确认已复制到剪贴板，请稍后再试。";

#[cfg(test)]
pub(crate) struct DenyCopy;
#[cfg(test)]
impl Global for DenyCopy {}

pub(crate) fn copy_text(text: &str, cx: &App) -> bool {
    #[cfg(test)]
    if cx.has_global::<DenyCopy>() {
        return false;
    }
    if text.is_empty() || text.contains('\0') {
        return false;
    }
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .is_some_and(|actual| {
            // GPUI's Windows reader converts CRLF to LF. Preserve the original on write.
            actual == text || (cfg!(windows) && actual == text.replace("\r\n", "\n"))
        })
}

// The stock button always shows a check mark, even when Windows refuses
// OpenClipboard. Keep the original button size, identity and accessibility.
#[derive(IntoElement)]
pub(crate) struct Clipboard {
    id: ElementId,
    button: Button,
    value: SharedString,
}

impl Clipboard {
    pub(crate) fn new(id: impl Into<ElementId>) -> Self {
        let id = id.into();
        Self {
            button: Button::new(id.clone())
                .ghost()
                .xsmall()
                .accessibility_label("复制"),
            id,
            value: SharedString::default(),
        }
    }

    pub(crate) fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = value.into();
        self
    }

    pub(crate) fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.button = self.button.label(label);
        self
    }

    pub(crate) fn tooltip(mut self, label: impl Into<SharedString>) -> Self {
        self.button = self.button.tooltip(label);
        self
    }

    pub(crate) fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.button = self.button.accessibility_label(label);
        self
    }
}

impl Sizable for Clipboard {
    fn with_size(mut self, size: impl Into<component::Size>) -> Self {
        self.button = self.button.with_size(size);
        self
    }
}

impl RenderOnce for Clipboard {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = w.use_keyed_state(self.id, cx, |_, _| None::<(bool, std::time::Instant)>);
        let button = match *state.read(cx) {
            Some((true, _)) => self.button.icon(icon("check")).tooltip("已复制"),
            Some((false, _)) => self
                .button
                .icon(icon("triangle-alert").text_color(cx.theme().danger))
                .tooltip(RETRY)
                .accessibility_label("剪贴板不可用，重试复制"),
            None => self.button.icon(icon("copy")),
        };
        button.on_click(move |_, _, cx| {
            cx.stop_propagation();
            let receipt = (copy_text(&self.value, cx), std::time::Instant::now());
            state.update(cx, |s, cx| {
                *s = Some(receipt);
                cx.notify()
            });
            let state = state.downgrade();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let _ = state.update(cx, |s, cx| {
                    if *s == Some(receipt) {
                        *s = None;
                        cx.notify()
                    }
                });
            })
            .detach();
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{DenyCopy, copy_text};
    #[cfg(feature = "native-runtime")]
    use crate::Store;
    #[cfg(feature = "native-runtime")]
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, TestAppContext};

    #[gpui_kit::test]
    fn verified_clipboard_preserves_user_content_on_denial_and_accepts_chinese_lines(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            assert!(copy_text("原有内容", cx));
            cx.set_global(DenyCopy);
            assert!(!copy_text("测试", cx));
            cx.remove_global::<DenyCopy>();
            assert!(!copy_text("无法完整复制\0", cx));
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("原有内容")
            );
            assert!(copy_text("复核通过\r\n保留全文", cx));
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("复核通过\r\n保留全文")
            );
        });
    }

    #[gpui_kit::test]
    #[cfg(feature = "native-runtime")]
    fn denied_single_page_copy_can_retry_without_granting_workspace_access(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("preferences", cx);
            w.render_frame(cx);
            w.click("pair-settings", cx);
            w.render_frame(cx);
            assert!(copy_text("保留内容", cx));
            cx.set_global(DenyCopy);
            w.click("tab-pair", cx);
            w.render_frame(cx);
            let original = app.read(cx).tabs.code().unwrap().to_owned();
            assert!(app.read(cx).tabs.notice.contains("先不要粘贴"));
            assert!(w.try_find("pair-manual").is_none());
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("保留内容")
            );
            cx.remove_global::<DenyCopy>();
            w.click("tab-copy", cx);
            assert!(cx.read_from_clipboard().unwrap().text().as_deref() == Some(original.as_str()));
            assert!(app.read(cx).host.server.is_none() && !app.read(cx).host.tools);
            w.click("tab-cancel", cx);
            assert!(app.read(cx).tabs.owner().is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    #[cfg(feature = "native-runtime")]
    fn denied_pair_copy_retries_the_same_invitation_from_the_header(cx: &mut TestAppContext) {
        let (window, app) = crate::tests::fixture(cx, true);
        let root = crate::store::private_test_dir();
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(Store::open(root.path()).unwrap());
                s.set_input("我的原始问题".into(), w, cx);
                assert!(copy_text("其他软件的内容", cx));
                cx.set_global(DenyCopy);
            });
            w.render_frame(cx);
            w.click("quick-pair", cx);
            w.render_frame(cx);
            let s = app.read(cx);
            let server = s.host.server.as_ref().unwrap();
            let original = server.pairing_key().to_owned();
            assert!(s.host.pair_copy_pending && !s.host.tools && !s.host.resume);
            assert!(!s.notice.contains("已复制") && !s.notice.contains(&original));
            assert!(s.notice.contains("先不要粘贴") && s.notice.contains("重新复制配对码"));
            assert_eq!(w.find("quick-pair").label(), Some("重新复制配对码"));
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("其他软件的内容")
            );
            assert!(w.try_find("pair-manual-value").is_none());
            w.click("pair-manual", cx);
            w.render_frame(cx);
            assert!(w.find("pair-manual-value").visible());
            app.update(cx, |s, cx| {
                s.host.pair_visible_until = Some(std::time::Instant::now());
                s.run_host_tick_once(cx);
                assert!(s.host.pair_visible_until.is_none());
            });
            w.render_frame(cx);
            assert!(w.try_find("pair-manual-value").is_none());
            w.click("pair-manual", cx);
            app.update(cx, |s, cx| {
                assert!(s.host.pair_visible_until.is_some());
                s.page(crate::Page::Meetings, w, cx);
                assert!(s.host.pair_visible_until.is_none());
                s.page(crate::Page::Chat, w, cx);
            });
            w.render_frame(cx);
            assert!(w.try_find("pair-manual-value").is_none());
            cx.remove_global::<DenyCopy>();
            w.click("quick-pair", cx);
            w.render_frame(cx);
            assert!(w.try_find("pair-manual").is_none());
            let s = app.read(cx);
            assert!(cx.read_from_clipboard().unwrap().text().as_deref() == Some(original.as_str()));
            assert!(!s.host.pair_copy_pending && s.notice.starts_with("配对码已复制"));
            assert!(s.host.server.as_ref().unwrap().pairing_key() == original);
            assert_eq!(s.input.read(cx).value().as_str(), "我的原始问题");
            assert!(!s.host.tools && !s.host.resume && !s.sending());
            app.update(cx, |s, _| s.close_host(false).unwrap());
        })
        .unwrap();
    }
}
