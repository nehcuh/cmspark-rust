//! Offline GPUI Kit acceptance fixture for #1086 and #1087. No Companion or network client.
use gpui_kit::{
    component::{
        self, ActiveTheme, Disableable, Icon, IconName, Sizable, Theme, ThemeMode,
        button::{Button, ButtonVariants},
        clipboard::Clipboard,
        h_flex,
        input::{InputEvent, Textarea, TextareaState},
        message_scroller::{MessageScroller, MessageScrollerState},
        text::TextView,
        v_flex,
    },
    *,
};
use std::{sync::Arc, time::Duration};

const HISTORY: usize = 10_000;
const TICK: Duration = Duration::from_millis(85);
const REPLY: &[&str] = &[
    "收到。",
    "这是",
    "一段",
    "**离线",
    "模拟回复**，",
    "没有",
    "调用模型。",
    "\n\n",
    "你可以",
    "滚动",
    "查看",
    "历史消息，",
    "或者",
    "按下",
    " `停止` ",
    "中断",
    "输出。",
    "回到",
    "列表底部",
    "后，",
    "新内容",
    "会继续",
    "跟随显示。",
];

enum Message {
    User(SharedString),
    Assistant(SharedString),
}

struct Preview {
    brand: Arc<RenderImage>,
    input: Entity<TextareaState>,
    scroller: Entity<MessageScrollerState>,
    messages: Vec<Message>,
    stream: Option<Task<()>>,
    _subscription: Subscription,
}

impl Preview {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 5)
                .submit_on_enter(true)
                .placeholder("继续讨论这场评审…")
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter {
                    shift: false,
                    secondary: false,
                } => this.send(window, cx),
                InputEvent::Change | InputEvent::Focus | InputEvent::Blur => cx.notify(),
                _ => {}
            });
        input.update(cx, |input, cx| input.focus(window, cx));
        let messages = (0..HISTORY).map(|index| match index % 6 {
            0 => Message::User("这次评审对工作台配色有什么结论？".into()),
            1 => Message::Assistant("保留白色阅读面，**靛蓝**只强调主要操作。深色模式下，正文和辅助文字都要看得清。".into()),
            2 => Message::User("把今天的讨论整理成行动清单，按团队分一下。".into()),
            3 => Message::Assistant("周三复盘前，各组需完成以下工作。\n\n- **设计组**　标注宽窄两版输入区的差异。\n- **开发组**　记录长对话滚动时的帧间隔。".into()),
            4 => Message::User("用户往上翻的时候，新回复会把页面拉回底部吗？".into()),
            _ => Message::Assistant("不会。向上滚动后，阅读位置会保持不变。点击 **最新**，就能继续跟随回复。".into()),
        }).collect();
        Self {
            input,
            brand: Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../../companion/assets/cmspark.png").to_vec(),
            )
            .to_image_data(cx.svg_renderer())
            .expect("无法解码 CMspark 品牌图标"),
            scroller: cx
                .new(|cx| MessageScrollerState::new(HISTORY, cx).with_uniform_item_height(px(96.))),
            messages,
            stream: None,
            _subscription: subscription,
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value();
        if self.stream.is_some() || value.trim().is_empty() {
            return;
        }
        self.input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.messages.push(Message::User(value));
        self.messages.push(Message::Assistant(REPLY[0].into()));
        self.scroller.update(cx, |list, cx| {
            list.append(2, cx);
            list.scroll_to_end(cx);
        });
        // Owning the task here cancels the timer on Stop or window close.
        self.stream = Some(cx.spawn(async move |this, cx| {
            let mut reply = String::from(REPLY[0]);
            for chunk in &REPLY[1..] {
                cx.background_executor().timer(TICK).await;
                reply.push_str(chunk);
                if this
                    .update(cx, |this, cx| this.replace_tail(&reply, cx))
                    .is_err()
                {
                    return;
                }
            }
            _ = this.update(cx, |this, cx| {
                this.stream = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn replace_tail(&mut self, text: &str, cx: &mut Context<Self>) {
        let end = self.messages.len();
        self.messages[end - 1] = Message::Assistant(text.to_owned().into());
        self.scroller.update(cx, |list, cx| {
            list.remeasure_items(end - 1..end, cx);
        });
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.stream.take().is_some()
            && let Some(Message::Assistant(text)) = self.messages.last()
        {
            self.replace_tail(&format!("{text}\n\n*已停止生成*"), cx);
        }
    }

    fn row(&self, index: usize, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let row = h_flex()
            .id(("message", index))
            .test_support()
            .w_full()
            .px_3()
            .py_1()
            .text_size(px(16.))
            .line_height(px(27.));
        match &self.messages[index] {
            // Only the fixed offline replies are trusted Markdown.
            Message::User(text) => row.justify_end().child(
                div()
                    .max_w(relative(0.87))
                    .rounded(px(18.))
                    .rounded_br_md()
                    .bg(theme.accent)
                    .px_4()
                    .py_2p5()
                    .child(text.clone()),
            ),
            Message::Assistant(text) => row
                .items_start()
                .gap_3()
                .child(
                    div()
                        .size_8()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(theme.muted)
                        .text_color(theme.primary)
                        .rounded_full()
                        .child(Icon::new(IconName::Bot).size_5()),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_sm()
                                        .child("CMspark"),
                                )
                                .child(
                                    Clipboard::new(("copy", index))
                                        .with_size(component::Size::Medium)
                                        .value(text.clone())
                                        .tooltip("复制回复")
                                        .accessibility_label("复制回复"),
                                ),
                        )
                        .child(
                            TextView::markdown(("reply", index), text.clone())
                                .scrollable(false)
                                .selectable(true),
                        ),
                ),
        }
    }

    fn header(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let dark = theme.is_dark();
        h_flex()
            .flex_none()
            .px_5()
            .py_3()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(img(self.brand.clone()).size_10().flex_none())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("工作台设计评审"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("离线预览  ·  {} 条消息", self.messages.len())),
                    ),
            )
            .child(
                h_flex()
                    .p_0p5()
                    .rounded_full()
                    .bg(theme.muted)
                    .child(
                        Button::new("first")
                            .ghost()
                            .rounded(px(18.))
                            .icon(IconName::ArrowUp)
                            .label("最早")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.scroller
                                    .update(cx, |list, cx| list.scroll_to_item(0, cx));
                            })),
                    )
                    .child(div().w_px().h_4().bg(theme.border))
                    .child(
                        Button::new("last")
                            .ghost()
                            .rounded(px(18.))
                            .icon(IconName::ArrowDown)
                            .label("最新")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.scroller.update(cx, |list, cx| list.scroll_to_end(cx));
                            })),
                    ),
            )
            .child(
                Button::new("theme")
                    .ghost()
                    .rounded(px(16.))
                    .icon(if dark { IconName::Sun } else { IconName::Moon })
                    .accessibility_label("切换外观")
                    .tooltip(if dark { "切换浅色" } else { "切换深色" })
                    .on_click(move |_, _, cx| apply_theme(!dark, cx)),
            )
    }

    fn composer(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let streaming = self.stream.is_some();
        let focused = self.input.focus_handle(cx).is_focused(window);
        let button = Button::new("submit")
            .primary()
            .rounded(px(18.))
            .h_9()
            .px_4()
            .label(if streaming { "停止" } else { "发送" })
            .icon(if streaming {
                IconName::Square
            } else {
                IconName::ArrowUp
            })
            .disabled(!streaming && self.input.read(cx).value().trim().is_empty())
            .on_click(cx.listener(|this, _, window, cx| {
                if this.stream.is_some() {
                    this.stop(cx);
                } else {
                    this.send(window, cx);
                }
            }));
        v_flex()
            .flex_none()
            .px_5()
            .py_3()
            .gap_2()
            .child(
                v_flex()
                    .border_1()
                    .border_color(if focused { theme.ring } else { theme.border })
                    .rounded(px(20.))
                    .bg(theme.muted)
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .id("composer")
                            .test_support()
                            .w_full()
                            .min_w_0()
                            .child(
                                Textarea::new(&self.input)
                                    .appearance(false)
                                    .aria_label("离线消息"),
                            ),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .pl_2()
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                if streaming {
                                    "正在生成，可继续起草"
                                } else {
                                    "Enter 发送　Shift + Enter 换行"
                                },
                            ))
                            .child(button),
                    ),
            )
            .child(
                div()
                    .text_center()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("本地模拟回复，关闭窗口后清空本轮消息"),
            )
    }
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let transcript =
            MessageScroller::new("transcript", self.scroller.clone(), move |index, _, cx| {
                this.read(cx).row(index, cx)
            })
            .with_row_style(StyleRefinement::default().pb_4())
            .with_jump_button_label("回到最新")
            .flex_1()
            .min_h_0()
            .w_full();
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.header(cx))
            .child(
                v_flex()
                    .mx_auto()
                    .w_full()
                    .max_w(px(780.))
                    .flex_1()
                    .min_h_0()
                    .child(transcript)
                    .child(self.composer(window, cx)),
            )
    }
}

fn apply_theme(dark: bool, cx: &mut App) {
    Theme::change(
        if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
    Theme::update(cx, |theme| {
        let tone = |light, night| Hsla::from(rgb(if dark { night } else { light }));
        theme.background = tone(0xffffff, 0x131622);
        theme.foreground = tone(0x202238, 0xf2f3fc);
        theme.muted = tone(0xf7f7fd, 0x1c2030);
        theme.muted_foreground = tone(0x60647d, 0xb6bdd7);
        theme.secondary_foreground = tone(0x4b506d, 0xc9ceea);
        theme.border = tone(0xe0e2ee, 0x39405b);
        theme.accent = tone(0xeeedff, 0x303358);
        theme.primary = tone(0x5146d6, 0xbcb6ff);
        theme.ring = theme.primary;
        theme.button_primary = theme.primary;
        theme.button_primary_foreground = tone(0xffffff, 0x201862);
        theme.button_primary_hover = tone(0x453abe, 0xd1cdff);
        theme.button_primary_active = tone(0x362d9d, 0xaaa2ff);
    });
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            component::set_locale("zh-CN");
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let snapshot = cfg!(feature = "snapshot");
            let narrow = snapshot && std::env::args_os().any(|arg| arg == "--narrow-dark");
            let bounds = if narrow {
                size(px(460.), px(420.))
            } else {
                size(px(800.), px(740.))
            };
            apply_theme(
                if snapshot {
                    narrow
                } else {
                    cx.theme().is_dark()
                },
                cx,
            );
            let options = WindowOptions {
                focus: !snapshot,
                show: !snapshot,
                titlebar: Some(TitlebarOptions {
                    title: Some("CMspark · 离线工作台".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, bounds, cx))),
                window_min_size: Some(size(px(460.), px(420.))),
                ..Default::default()
            };
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Preview::new(window, cx))
            });
            cx.spawn(async move |cx| {
                let (_window, _view) = opened.await.expect("无法打开离线工作台");
                #[cfg(not(feature = "snapshot"))]
                cx.update(|cx| cx.activate(true));
                #[cfg(feature = "snapshot")]
                {
                    use gpui_kit::test::TestWindowExt;
                    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
                    std::fs::create_dir_all(&path).expect("无法创建图像目录");
                    let path = path.join(if narrow { "dark.png" } else { "visual.png" });
                    cx.update_window(_window, |_, window, cx| {
                        window.render_frame(cx);
                        window
                            .render_to_image()
                            .expect("无法读取本窗口画面")
                            .save(&path)
                            .expect("无法保存窗口画面");
                        println!("{}", path.display());
                        cx.quit();
                    })
                    .expect("导出时窗口已关闭");
                }
            })
            .detach();
        });
}

#[cfg(test)]
mod tests {
    use super::{ActiveTheme, Duration, HISTORY, Message, Preview, REPLY};
    use gpui_kit::{AppContext, ScrollDelta, TestAppContext, point, px, size};
    use gpui_kit::{
        base::Root,
        test::{TestAppContextExt, TestWindowExt},
    };

    #[gpui_kit::test]
    fn narrow_dark_layout(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::apply_theme(true, cx);
        });
        let viewport = size(px(460.), px(420.));
        let window = cx.open_window(viewport, |window, cx| {
            let view = cx.new(|cx| Preview::new(window, cx));
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("submit").disabled().unwrap());
            window.click("composer", cx);
            window.input("窄窗口草稿", cx);
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            for id in ["first", "last", "theme", "composer", "submit"] {
                let target = window.find(id);
                let bounds = target.bounds();
                assert!(target.visible(), "{id}");
                assert!(
                    bounds.top() >= px(0.) && bounds.bottom() <= viewport.height,
                    "{id} {bounds:?}"
                );
                assert!(
                    bounds.left() >= px(0.) && bounds.right() <= viewport.width,
                    "{id} {bounds:?}"
                );
                let min = if id == "submit" { px(36.) } else { px(32.) };
                assert!(
                    bounds.size.width >= min && bounds.size.height >= min,
                    "{id} {bounds:?}"
                );
            }
            window.click("submit", cx);
            assert!(window.find(("message", HISTORY + 1)).visible());
            assert!(
                window.find("submit").bounds().top() >= window.find("composer").bounds().bottom()
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn conversation(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::apply_theme(false, cx);
        });
        let mut view = None;
        let window = cx.open_window(size(px(800.), px(740.)), |window, cx| {
            let preview = cx.new(|cx| Preview::new(window, cx));
            view = Some(preview.clone());
            Root::new(preview, window, cx)
        });
        let preview = view.unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(("copy", HISTORY - 1), cx);
            assert!(
                cx.read_from_clipboard()
                    .unwrap()
                    .text()
                    .unwrap()
                    .contains("设计组")
            );
            window.click("theme", cx);
            assert!(cx.theme().is_dark());
            window.click("theme", cx);
            assert!(!cx.theme().is_dark());
            window.click("first", cx);
            let list = preview.read(cx).scroller.read(cx);
            assert_eq!(list.item_count(), HISTORY);
            assert!(!list.is_following_tail());
            assert_eq!(list.logical_scroll_top().item_ix, 0);
            window.click("last", cx);
            assert!(preview.read(cx).scroller.read(cx).is_following_tail());
            window.click("composer", cx);
            window.input("  ", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            assert_eq!(preview.read(cx).messages.len(), HISTORY);
            window.input("中文输入", cx);
            window.press("shift-enter", cx);
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-enter"
                } else {
                    "ctrl-enter"
                },
                cx,
            );
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            assert_eq!(preview.read(cx).messages.len(), HISTORY);
            assert_eq!(
                preview.read(cx).input.read(cx).value().as_ref(),
                "  中文输入\n"
            );
            window.press("enter", cx);
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            assert_eq!(preview.read(cx).messages.len(), HISTORY + 2);
            window.input("下一条", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            assert_eq!(preview.read(cx).messages.len(), HISTORY + 2);
            window.click("submit", cx);
            let preview = preview.read(cx);
            assert!(preview.stream.is_none());
            assert_eq!(preview.input.read(cx).value().as_ref(), "下一条");
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| window.click("submit", cx))
            .unwrap();
        cx.wait_for(window.into(), Duration::from_secs(1), |_, cx| {
            matches!(preview.read(cx).messages.last(),Some(Message::Assistant(text)) if text.len() > REPLY[0].len())
        }).await;
        let before = cx
            .update_window(window.into(), |_, window, cx| {
                window.scroll(
                    ("message", HISTORY + 3),
                    ScrollDelta::Pixels(point(px(0.), px(700.))),
                    cx,
                );
                let list = preview.read(cx).scroller.read(cx);
                assert!(list.is_scrolled_up());
                list.logical_scroll_top()
            })
            .unwrap();
        cx.wait_for(window.into(), Duration::from_secs(4), |_, cx| {
            preview.read(cx).stream.is_none()
        })
        .await;
        cx.read(|cx| {
            let view = preview.read(cx);
            let list = view.scroller.read(cx);
            assert!(list.is_scrolled_up());
            assert_eq!(list.logical_scroll_top(), before);
            assert_eq!(view.messages.len(), HISTORY + 4);
            assert_eq!(view.scroller.read(cx).item_count(), view.messages.len());
            assert!(matches!(&view.messages[HISTORY + 1], Message::Assistant(text) if text.ends_with("*已停止生成*")));
            assert!(matches!(&view.messages[HISTORY + 3], Message::Assistant(text) if text.as_ref() == REPLY.concat()));
        });
    }
}
