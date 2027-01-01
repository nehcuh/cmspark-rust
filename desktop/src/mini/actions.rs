//! A transient GPUI palette positioned beside the cat on the current display.
use super::*;
use gpui_kit::{
    FocusHandle, FontWeight, Hsla, KeyDownEvent, StatefulInteractiveElement, WindowHandle,
    component::{ActiveTheme, Icon, h_flex, v_flex},
    prelude::FluentBuilder,
    rgb, white,
};
use std::time::Duration;

const WIDTH: f32 = 256.;
const HEIGHT: f32 = 284.;
const PAD: f32 = 7.;

#[derive(Clone, Copy, Default)]
enum Presence {
    #[default]
    Closed,
    Open,
    Blurred(std::time::Instant),
}
type PresenceCell = std::rc::Rc<std::cell::Cell<Presence>>;
#[derive(Default)]
pub(super) struct State {
    pub(super) handle: Option<AnyWindowHandle>,
    generation: u64,
    toast: bool,
    presence: PresenceCell,
}
impl State {
    pub(super) fn dismiss_on_press(&mut self, cx: &mut App) -> bool {
        // Some window managers deliver the palette blur just before the
        // matching mouse-down. Others deliver it between down and up.
        if self.toast {
            return false;
        }
        let dismiss = match self.presence.get() {
            Presence::Open => true,
            Presence::Blurred(at) => at.elapsed() < Duration::from_millis(140),
            Presence::Closed => false,
        };
        self.close(cx);
        dismiss
    }
    pub(super) fn close(&mut self, cx: &mut App) {
        self.presence.set(Presence::Closed);
        self.generation = self.generation.wrapping_add(1);
        if let Some(h) = self.handle.take() {
            let _ = h.update(cx, |_, w, _| w.remove_window());
        }
    }
}

fn place(cat: Bounds<Pixels>, screen: Bounds<Pixels>, height: f32) -> Bounds<Pixels> {
    let gap = px(PAD);
    let x = if cat.left() - screen.left() >= px(WIDTH) + gap {
        cat.left() - px(WIDTH) - gap
    } else {
        cat.right() + gap
    };
    let y = cat.center().y - px(height / 2.);
    Bounds::new(
        point(
            x.min(screen.right() - px(WIDTH)).max(screen.left()),
            y.min(screen.bottom() - px(height)).max(screen.top()),
        ),
        size(px(WIDTH), px(height)),
    )
}

impl Mini {
    pub(super) fn toggle_palette(&mut self, w: &Window, cx: &mut Context<Self>) {
        let toast = self.palette.toast;
        let active = matches!(self.palette.presence.get(), Presence::Open);
        self.palette.close(cx);
        if !active || toast {
            self.show_palette(w, None, cx);
        }
    }

    pub(super) fn note(&mut self, text: &str, cx: &mut Context<Self>) {
        let owner = self.window.downcast::<Self>().unwrap();
        let text = text.to_owned();
        cx.defer(move |cx| {
            let _ = owner.update(cx, |s, w, cx| {
                if s.closing
                    || (!s.palette.toast && matches!(s.palette.presence.get(), Presence::Open))
                {
                    return;
                }
                // A newer result supersedes a notification, never the action menu.
                s.palette.close(cx);
                s.show_palette(w, Some(text), cx);
            });
        });
    }

    fn show_palette(&mut self, w: &Window, message: Option<String>, cx: &mut Context<Self>) {
        let Some(display) = w.display(cx).or_else(|| cx.primary_display()) else {
            return;
        };
        let owner = self.window.downcast::<Self>().unwrap();
        let generation = self.palette.generation;
        let toast = message.is_some();
        let bounds = place(
            w.bounds(),
            display.visible_bounds(),
            if toast { 92. } else { HEIGHT },
        );
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: Some(display.id()),
            titlebar: None,
            kind: WindowKind::PopUp,
            window_background: WindowBackgroundAppearance::Transparent,
            focus: !toast,
            show: true,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        self.palette.toast = toast;
        // The palette and owner share this one generation's dismissal marker.
        // Reading it never depends on deferred window cleanup or re-enters Mini.
        let presence = std::rc::Rc::new(std::cell::Cell::new(Presence::Open));
        self.palette.presence = presence.clone();
        // Only expose readiness here. The preview independently verifies the
        // selected destination again before each explicit send.
        let has_local_model = !toast
            && self
                .workspace
                .as_ref()
                .and_then(|app| app.upgrade())
                .is_some_and(|app| app.read(cx).local_mini_model("read-image").is_ok());
        let opened = cx.open_window(opts, move |w, cx| {
            cx.new(|cx| {
                let mut palette = Palette::new(owner, generation, presence, message, w, cx);
                palette.has_local_model = has_local_model;
                palette
            })
        });
        cx.spawn(async move |this, cx| {
            let result = opened.await;
            let accepted = this
                .update(cx, |s, _| {
                    if s.closing || s.palette.generation != generation {
                        return false;
                    }
                    if !matches!(s.palette.presence.get(), Presence::Open) {
                        return false;
                    }
                    if result.is_err() {
                        s.palette.presence.set(Presence::Closed);
                    }
                    s.palette.handle = result.as_ref().ok().map(|h| (*h).into());
                    true
                })
                .unwrap_or(false);
            let Ok(handle) = result else { return };
            if accepted && !toast {
                return;
            }
            if accepted {
                cx.background_executor().timer(Duration::from_secs(4)).await;
            }
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        })
        .detach();
    }

    fn choose(&mut self, choice: Choice, seconds: u8, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        let action = match choice {
            Choice::Main => Action::Workspace,
            Choice::Chat => Action::Chat,
            Choice::Meeting => Action::Meetings,
            Choice::Tasks => Action::Tasks,
            Choice::Search => Action::Search,
            Choice::Translate => Action::Translate,
            Choice::Shot(purpose) => {
                #[cfg(target_os = "macos")]
                let result = capture::start(seconds, purpose, window, cx);
                #[cfg(not(target_os = "macos"))]
                let result = region::start(seconds, purpose, window, cx);
                if let Err(reason) = result {
                    self.note(&reason, cx);
                }
                return;
            }
        };
        self.send(action, cx);
    }
}

#[derive(Clone, Copy)]
enum Choice {
    Main,
    Chat,
    Meeting,
    Tasks,
    Search,
    Translate,
    Shot(Shot),
}
pub(super) struct Palette {
    has_local_model: bool,
    owner: WindowHandle<Mini>,
    generation: u64,
    focus: FocusHandle,
    screen: bool,
    seconds: u8,
    message: Option<String>,
    chosen: bool,
    activated: bool,
    interacted: bool,
    presence: PresenceCell,
}
impl Palette {
    fn new(
        owner: WindowHandle<Mini>,
        generation: u64,
        presence: PresenceCell,
        message: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        w.set_window_title("CMspark Actions");
        #[cfg(windows)]
        if message.is_none() {
            crate::menu::interactive_panel(w);
        }
        #[cfg(target_os = "macos")]
        if !cfg!(any(test, feature = "snapshot"))
            && let Some(panel) = super::native_panel(w)
        {
            panel.setHidesOnDeactivate(false);
            panel.setCanHide(false);
            panel.setExcludedFromWindowsMenu(true);
            if message.is_some() {
                panel.setBecomesKeyOnlyIfNeeded(true);
                panel.setIgnoresMouseEvents(true);
                panel.orderFrontRegardless();
            }
        }
        let focus = cx.focus_handle();
        if message.is_none() {
            focus.focus(w, cx);
            // A WM can refuse keyboard focus to an otherwise visible popup.
            // In that case no blur event is guaranteed to come.
            if !cfg!(feature = "snapshot") {
                cx.spawn_in(w, async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_secs(12))
                            .await;
                        let again = cx.update(|w, cx| {
                            this.update(cx, |s, _| {
                                if s.activated || w.is_window_active() || s.chosen {
                                    return false;
                                }
                                // An inactive popup still receives pointer events. Never
                                // interrupt a choice the user is currently making.
                                if std::mem::take(&mut s.interacted) {
                                    return true;
                                }
                                s.dismiss(w);
                                false
                            })
                        });
                        if !matches!(again, Ok(Ok(true))) {
                            break;
                        }
                    }
                })
                .detach();
            }
            cx.observe_window_activation(w, |s, w, _| {
                if w.is_window_active() {
                    s.activated = true;
                } else if s.activated {
                    s.blur(w);
                }
            })
            .detach();
        }
        let id = Window::window_handle(w);
        cx.on_release(move |s, cx| {
            if matches!(s.presence.get(), Presence::Open) {
                s.presence.set(Presence::Closed);
            }
            cx.defer(move |cx| {
                let _ = owner.update(cx, |s, _, _| {
                    if s.palette.generation == generation && s.palette.handle == Some(id) {
                        s.palette.handle = None;
                    }
                });
            })
        })
        .detach();
        Self {
            has_local_model: false,
            owner,
            generation,
            focus,
            screen: false,
            seconds: 0,
            message,
            chosen: false,
            presence,
            activated: w.is_window_active(),
            interacted: false,
        }
    }

    fn normal_head(&self, head: gpui_kit::Div, cx: &Context<Self>) -> gpui_kit::Div {
        let t = cx.theme();
        head.child(div().flex_1().child(if self.screen {
            if cfg!(target_os = "macos") {
                "截图工具"
            } else if self.has_local_model {
                "识字 · 已选本机模型"
            } else {
                "识字 · 缺本机模型"
            }
        } else {
            "CMspark"
        }))
        .child(
            div()
                .id("mini-tasks")
                .test_support()
                .cursor_pointer()
                .rounded_md()
                .px_2()
                .py_1()
                .text_size(px(12.))
                .text_color(t.primary)
                .hover(|s| s.bg(t.accent))
                .child("我的待办")
                .on_click(cx.listener(|s, _, w, cx| s.choose(Choice::Tasks, w, cx))),
        )
    }
    pub(super) fn blur(&mut self, w: &mut Window) {
        if !self.chosen && matches!(self.presence.get(), Presence::Open) {
            self.presence
                .set(Presence::Blurred(std::time::Instant::now()));
        }
        w.remove_window();
    }
    fn dismiss(&mut self, w: &mut Window) {
        self.chosen = true;
        self.presence.set(Presence::Closed);
        w.remove_window();
    }
    fn choose(&mut self, choice: Choice, w: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.chosen, true) {
            return;
        }
        self.presence.set(Presence::Closed);
        let (owner, generation, seconds) = (self.owner, self.generation, self.seconds);
        w.remove_window();
        cx.defer(move |cx| {
            let _ = owner.update(cx, |s, w, cx| {
                if s.palette.generation != generation {
                    return;
                }
                s.palette.generation = s.palette.generation.wrapping_add(1);
                s.palette.handle = None;
                s.choose(choice, seconds, w, cx);
            });
        });
    }
}
fn icon(name: &'static str) -> Icon {
    Icon::default()
        .path(format!("icons/{name}.svg"))
        .size(px(17.))
}
fn tile(
    id: &'static str,
    label: &'static str,
    name: &'static str,
    color: u32,
    choice: Choice,
    cx: &Context<Palette>,
) -> impl IntoElement {
    let t = cx.theme();
    let tint = Hsla::from(rgb(color));
    v_flex()
        .id(id)
        .test_support()
        .cursor_pointer()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .flex_1()
        .h(px(62.))
        .rounded(px(12.))
        .bg(t.muted)
        .hover(|s| s.bg(t.accent))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .child(icon(name).size(px(19.)).text_color(if t.is_dark() {
            tint.blend(white().opacity(0.38))
        } else {
            tint
        }))
        .child(label)
        .on_click(cx.listener(move |s, _, w, cx| s.choose(choice, w, cx)))
}
impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let base = v_flex()
            .size_full()
            .p(px(12.))
            .rounded(px(18.))
            .border_1()
            .border_color(t.border)
            .bg(t.background)
            .text_color(t.foreground)
            .gap(px(8.))
            .text_size(px(13.))
            .font_family("system-ui")
            .track_focus(&self.focus)
            .on_mouse_down_out(cx.listener(|s, _, w, _| s.blur(w)))
            .on_mouse_move(cx.listener(|s, _, _, _| s.interacted = true))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.interacted = true),
            )
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                s.interacted = true;
                if s.message.is_none() && e.keystroke.modifiers == Default::default() {
                    match e.keystroke.key.as_str() {
                        "s" if !s.screen => {
                            s.screen = true;
                            cx.notify();
                        }
                        "o" if s.screen => s.choose(Choice::Shot(Shot::Ocr), w, cx),
                        _ => {}
                    }
                }
                if e.keystroke.key == "escape" {
                    if s.screen {
                        s.screen = false;
                        s.seconds = 0;
                        cx.notify();
                    } else {
                        s.dismiss(w);
                    }
                }
            }));
        if let Some(note) = &self.message {
            return base.justify_center().child(
                h_flex()
                    .gap_2()
                    .child(icon("scan").text_color(t.primary))
                    .child(gpui_kit::div().flex_1().child(note.clone())),
            );
        }
        let head = h_flex()
            .h(px(26.))
            .px(px(3.))
            .gap(px(7.))
            .font_weight(FontWeight::SEMIBOLD)
            .when_else(
                self.screen,
                |r| {
                    r.child(
                        div()
                            .id("mini-back")
                            .test_support()
                            .cursor_pointer()
                            .child(icon("arrow-left"))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.screen = false;
                                s.seconds = 0;
                                cx.notify();
                            })),
                    )
                },
                |r| r.child(icon("paw-print").text_color(t.primary)),
            );
        #[cfg(target_os = "macos")]
        let head = if let Some((ticket, name)) = crate::studio::active_app(cx) {
            head.child(div().flex_1().min_w_0().truncate().child(name))
                .child(
                    div()
                        .id("mini-stop-app")
                        .test_support()
                        .cursor_pointer()
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .text_size(px(12.))
                        .text_color(t.danger)
                        .hover(|s| s.bg(t.accent))
                        .child("立即停止")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            crate::studio::stop_app(ticket, cx);
                            s.dismiss(w)
                        })),
                )
        } else {
            self.normal_head(head, cx)
        };
        #[cfg(not(target_os = "macos"))]
        let head = self.normal_head(head, cx);
        let head = head.child(
            div()
                .id("mini-close")
                .test_support()
                .p(px(4.))
                .cursor_pointer()
                .rounded_md()
                .hover(|s| s.bg(t.muted))
                .child(icon("x").size(px(15.)).text_color(t.muted_foreground))
                .on_click(cx.listener(|s, _, w, _| s.dismiss(w))),
        );
        let base = base.child(head);
        let row = || h_flex().gap(px(8.)).w_full();
        let (a, b) = if self.screen {
            (
                row()
                    .child(tile(
                        "mini-ocr",
                        if cfg!(target_os = "macos") {
                            "系统识字"
                        } else {
                            "识字需图片模型"
                        },
                        "scan-text",
                        0x287c9d,
                        Choice::Shot(Shot::Ocr),
                        cx,
                    ))
                    .child(tile(
                        "mini-image-translate",
                        "截图翻译",
                        "languages",
                        0x0e8871,
                        Choice::Shot(Shot::Translate),
                        cx,
                    )),
                row()
                    .child(tile(
                        "mini-ask",
                        "询问图片",
                        "scan-search",
                        0x6554d7,
                        Choice::Shot(Shot::Ask),
                        cx,
                    ))
                    .child(tile(
                        "mini-todo",
                        "提取待办",
                        "list-checks",
                        0xb26723,
                        Choice::Shot(Shot::Todo),
                        cx,
                    )),
            )
        } else {
            (
                row()
                    .child(tile(
                        "mini-chat",
                        "快速对话",
                        "message-circle",
                        0x6554d7,
                        Choice::Chat,
                        cx,
                    ))
                    .child(tile(
                        "mini-meetings",
                        "会议记录",
                        "audio-lines",
                        0xdb5061,
                        Choice::Meeting,
                        cx,
                    )),
                row()
                    .child(tile(
                        "mini-search",
                        "资料搜索",
                        "search",
                        0x287c9d,
                        Choice::Search,
                        cx,
                    ))
                    .child(tile(
                        "mini-translate",
                        "快速翻译",
                        "languages",
                        0x0e8871,
                        Choice::Translate,
                        cx,
                    )),
            )
        };
        let base = base.child(a).child(b);
        let primary = h_flex()
            .id("mini-copy")
            .test_support()
            .cursor_pointer()
            .justify_center()
            .flex_1()
            .h(px(36.))
            .gap_2()
            .rounded(px(10.))
            .bg(t.button_primary)
            .text_color(t.button_primary_foreground)
            .hover(|s| s.bg(t.button_primary_hover))
            .child(icon("scan"))
            .child(if self.screen {
                "仅截图并复制"
            } else {
                "快速截图"
            })
            .on_click(cx.listener(|s, _, w, cx| s.choose(Choice::Shot(Shot::Copy), w, cx)));
        if self.screen {
            let base = base.child(
                row()
                    .h(px(32.))
                    .child(icon("timer").text_color(t.muted_foreground))
                    .children([0u8, 3, 5, 10].into_iter().map(|n| {
                        let selected = self.seconds == n;
                        div()
                            .id(("mini-delay", n as usize))
                            .test_support()
                            .flex_1()
                            .cursor_pointer()
                            .rounded(px(7.))
                            .py(px(5.))
                            .text_center()
                            .when(selected, |s| s.bg(t.accent).text_color(t.primary))
                            .hover(|s| s.bg(t.accent))
                            .child(if n == 0 {
                                "即时".into()
                            } else {
                                format!("{n} 秒")
                            })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.interacted = true;
                                s.seconds = n;
                                cx.notify()
                            }))
                    })),
            );
            base.child(row().child(primary))
        } else {
            base.child(
                row().child(primary).child(
                    h_flex()
                        .id("mini-screen")
                        .test_support()
                        .cursor_pointer()
                        .h(px(36.))
                        .rounded(px(10.))
                        .px_2()
                        .gap_1()
                        .hover(|s| s.bg(t.accent))
                        .child("截图工具")
                        .child(icon("chevron-right").size(px(14.)))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.interacted = true;
                            s.screen = true;
                            cx.notify();
                        })),
                ),
            )
            .child(
                h_flex()
                    .id("mini-workspace")
                    .test_support()
                    .cursor_pointer()
                    .h(px(31.))
                    .rounded(px(8.))
                    .hover(|s| s.bg(t.muted))
                    .px_2()
                    .gap_2()
                    .child(icon("app-window").text_color(t.primary))
                    .child(div().flex_1().child("打开主窗口"))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.muted_foreground)
                            .child("长按小猫"),
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.choose(Choice::Main, w, cx))),
            )
        }
    }
}

#[cfg(feature = "snapshot")]
pub fn preview(mini: AnyWindowHandle, screen: bool, cx: &mut App) -> Task<AnyWindowHandle> {
    let owner = mini.downcast::<Mini>().unwrap();
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(WIDTH), px(HEIGHT)),
            cx,
        ))),
        titlebar: None,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        show: false,
        focus: false,
        ..Default::default()
    };
    let task = cx.open_window(opts, move |w, cx| {
        cx.new(|cx| {
            let mut s = Palette::new(owner, 0, Default::default(), None, w, cx);
            s.screen = screen;
            s
        })
    });
    cx.spawn(async move |_| task.await.unwrap().into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[gpui_kit::test]
    fn unactivated_popup_expires_without_leaving_a_blocking_handle(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt;
        let (tx, rx) = async_channel::bounded(2);
        cx.update(gpui_kit::init);
        let mini = cx.open_window(size(px(EDGE), px(EDGE)), |w, cx| {
            Mini::new(crate::ui::mascot(cx), tx, w, cx)
        });
        let id: AnyWindowHandle = mini.into();
        id.update(cx, |_, w, cx| {
            w.render_frame(cx);
            w.click("mini", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let h = mini
            .read_with(cx, |s, _| s.palette.handle.unwrap())
            .unwrap();
        let palette = h.downcast::<Palette>().unwrap();
        palette.update(cx, |s, _, _| s.activated = false).unwrap();
        let mut visual = gpui_kit::VisualTestContext::from_window(h, cx);
        visual.deactivate_window();
        cx.run_until_parked();
        assert!(cx.windows().contains(&h));
        cx.executor().advance_clock(Duration::from_secs(10));
        h.update(cx, |_, w, cx| {
            w.render_frame(cx);
            w.click("mini-screen", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        assert!(
            palette.read_with(cx, |s, _| s.screen).unwrap(),
            "recent activity keeps capture options visible"
        );
        cx.executor().advance_clock(Duration::from_secs(13));
        cx.run_until_parked();
        assert_eq!(cx.windows(), vec![id]);
        assert!(
            mini.read_with(cx, |s, _| s.palette.handle.is_none())
                .unwrap()
        );
        assert!(rx.is_empty());
    }
    #[test]
    fn palette_flips_and_stays_inside_work_area() {
        let screen = Bounds::new(point(px(18.), px(31.)), size(px(760.), px(530.)));
        for x in [18., 680.] {
            for y in [31., 501.] {
                let cat = Bounds::new(point(px(x), px(y)), size(px(58.), px(58.)));
                let menu = place(cat, screen, HEIGHT);
                assert!(
                    menu.left() >= screen.left()
                        && menu.right() <= screen.right()
                        && menu.top() >= screen.top()
                        && menu.bottom() <= screen.bottom()
                );
                assert!(menu.left() > cat.right() || menu.right() < cat.left());
            }
        }
    }
}

#[cfg(all(target_os = "macos", test))]
#[gpui_kit::test]
fn mini_stop_cancels_only_the_displayed_app(cx: &mut gpui_kit::TestAppContext) {
    use crate::host::apps::control::{Active, Mode};
    use gpui_kit::test::TestWindowExt;
    use std::sync::atomic::Ordering;
    let (win, app) = crate::tests::fixture(cx, false);
    let (tx, _) = async_channel::bounded(1);
    let mini = cx.open_window(size(px(EDGE), px(EDGE)), |w, cx| {
        Mini::new(crate::ui::mascot(cx), tx, w, cx)
    });
    let request = win
        .update(cx, |_, _, cx| {
            app.update(cx, |s, cx| {
                s.studio.mini = Some(mini.into());
                let req = s.local.as_mut().unwrap().begin_app("查看按钮").unwrap();
                s.studio.mac.active_app = Some(Active {
                    ticket: req.ticket,
                    name: "演示应用".into(),
                    mode: Mode::Background,
                    cancel: req.cancel.clone(),
                });
                s.stop_app(req.ticket + 1, cx);
                assert!(!req.cancel.load(Ordering::Acquire));
                assert!(s.live_app().is_some());
                req
            })
        })
        .unwrap();
    cx.run_until_parked();
    let h: AnyWindowHandle = mini.into();
    h.update(cx, |_, w, cx| {
        w.render_frame(cx);
        w.click("mini", cx)
    })
    .unwrap();
    cx.run_until_parked();
    let menu = mini
        .read_with(cx, |m, _| m.palette.handle.unwrap())
        .unwrap();
    menu.update(cx, |_, w, cx| {
        w.render_frame(cx);
        w.click("mini-stop-app", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(request.cancel.load(Ordering::Acquire));
    assert!(app.read_with(cx, |s, _| !s.sending() && s.live_app().is_none()));
}
