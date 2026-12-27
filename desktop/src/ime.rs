//! Keep a marked IME preedit local to the focused editor. GPUI resolves
//! shortcuts before key-down listeners and exposes preedit text via value().
use crate::{App, Context, Entity, Subscription, TextareaState};
use gpui_kit::Focusable;

pub(crate) const FINISH: &str = "请先选词或取消输入法组词，草稿仍在原窗口。";

// A preedit does not emit Change. Refresh the controls on both transitions,
// including cancellation, without re-rendering the chat for every candidate.
pub(crate) fn observe<V: 'static>(
    input: &Entity<TextareaState>,
    cx: &mut Context<V>,
) -> Subscription {
    let mut composing = input.read(cx).is_composing();
    cx.observe(input, move |_, input, cx| {
        let current = input.read(cx).is_composing();
        if current != composing {
            composing = current;
            cx.notify();
        }
    })
}

pub(crate) fn protect(input: &Entity<TextareaState>, cx: &mut App) -> Subscription {
    let input = input.downgrade();
    cx.intercept_keystrokes(move |event, window, cx| {
        let key = &event.keystroke;
        let navigation = (key.modifiers.control || key.modifiers.platform)
            && matches!(key.key.as_str(), "n" | "k" | "," | "b");
        if (navigation || matches!(key.key.as_str(), "enter" | "tab" | "escape"))
            && let Some(input) = input.upgrade()
            && input.focus_handle(cx).is_focused(window)
            && input.read(cx).is_composing()
        {
            cx.stop_propagation();
        }
    })
}

#[cfg(test)]
mod tests {
    use crate::{FindChat, NewChat, Page, Preferences, ToggleSidebar};
    use gpui_kit::{
        AppContext, ElementInputHandler, Focusable, KeyBinding, TestAppContext,
        test::{TestInput, TestWindowExt},
    };
    use std::time::Duration;

    #[gpui_kit::test]
    fn marked_chinese_does_not_send_replace_or_persist_until_committed(cx: &mut TestAppContext) {
        let (main, app) = crate::tests::fixture(cx, false);
        cx.update_window(main, |_, w, cx| {
            cx.bind_keys([
                KeyBinding::new("ctrl-n", NewChat, None),
                KeyBinding::new("ctrl-k", FindChat, None),
                KeyBinding::new("ctrl-,", Preferences, None),
                KeyBinding::new("ctrl-b", ToggleSidebar, None),
            ]);
            w.render_frame(cx);
            w.click("composer", cx);
            let field = app.read(cx).input.clone();
            let handler = ElementInputHandler::new(w.find("composer").bounds(), field.clone());
            TestInput::new(handler, w).commit_text("核对🧭", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(main, |_, w, cx| {
            let field = app.read(cx).input.clone();
            let handler = ElementInputHandler::new(w.find("composer").bounds(), field.clone());
            TestInput::new(handler, w).compose_text(Some(4..4), "cai liao", Some(8..8), cx);
            let collapsed = app.read(cx).collapsed;
            for key in [
                "enter",
                "shift-enter",
                "ctrl-enter",
                "tab",
                "escape",
                "ctrl-n",
                "ctrl-k",
                "ctrl-,",
                "ctrl-b",
            ] {
                w.press(key, cx);
                w.render_frame(cx);
                assert!(field.read(cx).is_composing(), "{key}");
                assert!(field.focus_handle(cx).is_focused(w), "{key}");
                assert!(app.read(cx).page == Page::Chat, "{key}");
                assert_eq!(app.read(cx).collapsed, collapsed, "{key}");
                assert_eq!(field.read(cx).value().as_str(), "核对🧭cai liao", "{key}");
            }
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        cx.update_window(main, |_, w, cx| {
            assert_eq!(
                app.read(cx).local.as_ref().unwrap().draft().unwrap(),
                "核对🧭"
            );
            assert_eq!(w.find("submit").disabled(), Some(true));
            w.click("submit", cx);
            w.render_frame(cx);
            assert!(app.read(cx).page == Page::Chat);
            assert_eq!(app.read(cx).count(), 0);
            let field = app.read(cx).input.clone();
            field.update(cx, |i, cx| i.focus(w, cx));
            let handler = ElementInputHandler::new(w.find("composer").bounds(), field.clone());
            TestInput::new(handler, w).commit_text("材料", cx);
            assert_eq!(field.read(cx).value().as_str(), "核对🧭材料");
            assert!(!field.read(cx).is_composing());
            w.render_frame(cx);
            // GPUI only exposes a disabled flag when it is set.
            assert_eq!(w.find("submit").disabled(), None);
            w.press("shift-enter", cx);
        })
        .unwrap();
        cx.update_window(main, |_, w, cx| {
            assert_eq!(app.read(cx).input.read(cx).value().as_str(), "核对🧭材料\n");
            w.press("enter", cx);
        })
        .unwrap();
        cx.update_window(main, |_, _, cx| {
            // No model in this fixture. Only the explicit post-commit Enter
            // may initiate a send and take the user to model configuration.
            assert!(app.read(cx).page == Page::Settings);
        })
        .unwrap();
    }
}
