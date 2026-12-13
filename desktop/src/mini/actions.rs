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

#[derive(Default)]
pub(super) struct State {
    pub(super) handle: Option<AnyWindowHandle>,
    generation: u64,
    opening: bool,
    toast: bool,
}
impl State {
    pub(super) fn close(&mut self, cx: &mut App) -> bool {
        self.generation = self.generation.wrapping_add(1);
        let pending = std::mem::take(&mut self.opening);
        self.handle
            .take()
            .is_some_and(|h| h.update(cx, |_, w, _| w.remove_window()).is_ok())
            || pending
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
        if !self.palette.close(cx) || toast {
            self.show_palette(w, None, cx);
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn note(&mut self, text: &str, cx: &mut Context<Self>) {
        let owner = self.window.downcast::<Self>().unwrap();
        let text = text.to_owned();
        cx.defer(move |cx| {
            let _ = owner.update(cx, |s, w, cx| {
                if s.closing
                    || (!s.palette.toast && (s.palette.opening || s.palette.handle.is_some()))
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
        self.palette.opening = true;
        self.palette.toast = toast;
        let opened = cx.open_window(opts, move |w, cx| {
            cx.new(|cx| Palette::new(owner, generation, message, w, cx))
        });
        cx.spawn(async move |this, cx| {
            let result = opened.await;
            let accepted = this
                .update(cx, |s, _| {
                    if s.closing || s.palette.generation != generation {
                        return false;
                    }
                    s.palette.opening = false;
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

    fn choose(&mut self, choice: Choice, seconds: u8, _w: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        let action = match choice {
            Choice::Main => Action::Workspace,
            Choice::Chat => Action::Chat,
            Choice::Meeting => Action::Meetings,
            Choice::Search => Action::Search,
            Choice::Translate => Action::Translate,
            Choice::Shot(purpose) => {
                #[cfg(target_os = "macos")]
                {
                    if let Err(e) = capture::start(seconds, purpose, _w, cx) {
                        self.note(&e, cx);
                    }
                    return;
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = seconds;
                    Action::Capture(purpose)
                }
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
    Search,
    Translate,
    Shot(Shot),
}
struct Palette {
    owner: WindowHandle<Mini>,
    generation: u64,
    focus: FocusHandle,
    screen: bool,
    seconds: u8,
    message: Option<String>,
    chosen: bool,
}
impl Palette {
    fn new(
        owner: WindowHandle<Mini>,
        generation: u64,
        message: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        w.set_window_title("CMspark Actions");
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
            cx.observe_window_activation(w, |_, w, _| {
                if !w.is_window_active() {
                    w.remove_window();
                }
            })
            .detach();
        }
        let id = Window::window_handle(w);
        cx.on_release(move |_, cx| {
            cx.defer(move |cx| {
                let _ = owner.update(cx, |s, _, _| {
                    if s.palette.handle == Some(id) {
                        s.palette.handle = None;
                    }
                });
            })
        })
        .detach();
        Self {
            owner,
            generation,
            focus,
            screen: false,
            seconds: 0,
            message,
            chosen: false,
        }
    }

    fn choose(&mut self, choice: Choice, w: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.chosen, true) {
            return;
        }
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
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" {
                    if s.screen {
                        s.screen = false;
                        s.seconds = 0;
                        cx.notify();
                    } else {
                        w.remove_window();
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
            )
            .child(div().flex_1().child(if self.screen {
                "截图工具"
            } else {
                "CMspark"
            }))
            .child(
                div()
                    .id("mini-close")
                    .test_support()
                    .p(px(4.))
                    .cursor_pointer()
                    .rounded_md()
                    .hover(|s| s.bg(t.muted))
                    .child(icon("x").size(px(15.)).text_color(t.muted_foreground))
                    .on_click(|_, w, _| w.remove_window()),
            );
        let base = base.child(head);
        let row = || h_flex().gap(px(8.)).w_full();
        let (a, b) = if self.screen {
            (
                row()
                    .child(tile(
                        "mini-ocr",
                        "识别文字",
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
            .child(if !cfg!(target_os = "macos") {
                "窗口截图"
            } else if self.screen {
                "仅截图并复制"
            } else {
                "快速截图"
            })
            .on_click(cx.listener(|s, _, w, cx| s.choose(Choice::Shot(Shot::Copy), w, cx)));
        if self.screen {
            let base = base.when(cfg!(target_os = "macos"), |v| {
                v.child(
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
                                    s.seconds = n;
                                    cx.notify()
                                }))
                        })),
                )
            });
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
            let mut s = Palette::new(owner, 0, None, w, cx);
            s.screen = screen;
            s
        })
    });
    cx.spawn(async move |_| task.await.unwrap().into())
}
#[cfg(test)]
mod tests {
    use super::*;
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
