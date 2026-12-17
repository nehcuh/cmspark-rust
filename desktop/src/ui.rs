use super::*;
#[cfg(all(target_os = "macos", feature = "native-runtime"))]
pub(crate) mod app_turn;
#[cfg(feature = "native-runtime")]
pub(crate) mod delivery;
#[cfg(all(target_os = "macos", feature = "native-runtime"))]
mod desktop;
#[cfg(feature = "native-runtime")]
pub(crate) mod goals;
#[cfg(feature = "native-runtime")]
mod host;
#[cfg(all(
    any(target_os = "macos", feature = "standalone"),
    feature = "native-runtime"
))]
mod login;
#[cfg(feature = "native-runtime")]
pub(crate) mod migrate;
#[cfg(feature = "native-runtime")]
pub(crate) mod minutes;
mod model_picker;
#[cfg(feature = "native-runtime")]
pub(crate) mod schedules;
#[cfg(feature = "native-runtime")]
mod settings_nav;
#[cfg(feature = "native-runtime")]
pub(crate) mod speakers;
#[cfg(feature = "native-runtime")]
mod studio;
#[cfg(feature = "native-runtime")]
mod tabs;
#[cfg(feature = "native-runtime")]
pub(crate) mod task_models;
#[cfg(feature = "native-runtime")]
pub(crate) mod templates;
#[cfg(feature = "native-runtime")]
pub(crate) mod tools;
mod updates;
#[cfg(feature = "native-runtime")]
pub(super) mod visual_preview;
#[cfg(feature = "native-runtime")]
mod web_turn;
#[cfg(any(windows, all(test, feature = "native-runtime")))]
mod windows_chrome;
#[cfg(not(feature = "native-runtime"))]
impl Workspace {
    fn studio_view(&self, _: bool, cx: &Context<Self>) -> Div {
        let area = v_flex().w_full().p_5();
        area.child(muted("此构建未启用该功能。", cx))
    }
    fn recording_indicator(&self, _: &Context<Self>) -> Div {
        div()
    }
}
use component::{
    Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    clipboard::Clipboard,
    h_flex,
    input::{Input, Textarea},
    message_scroller::MessageScroller,
    text::TextView,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;

pub(super) fn theme(dark: bool, cx: &mut App) {
    Theme::change(
        if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
    Theme::update(cx, |t| {
        let tone = |day, night| Hsla::from(rgb(if dark { night } else { day }));
        t.background = tone(0xffffff, 0x191a21);
        t.foreground = tone(0x222337, 0xeeeef5);
        t.muted = tone(0xf6f6fa, 0x20212b);
        t.muted_foreground = tone(0x717489, 0xa4a6bc);
        t.secondary_foreground = tone(0x4c5069, 0xc7c8db);
        t.border = tone(0xe6e6ef, 0x323440);
        t.accent = tone(0xeeeefe, 0x343359);
        t.primary = tone(0x594cce, 0xb4aaff);
        t.ring = tone(0xb8b1ee, 0x7369af);
        t.button_primary = tone(0x6051d6, 0x9588fc);
        t.button_primary_foreground = tone(0xffffff, 0x1d1749);
        t.button_primary_hover = tone(0x5242c8, 0xb0a7ff);
        t.button_primary_active = tone(0x4638b2, 0x8878fd);
    })
}

// Mini is the visual source of truth. Render at Retina resolution and keep SVG out of chat content.
pub(super) fn mascot(cx: &App) -> Arc<RenderImage> {
    Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../assets/mini.svg").to_vec(),
    )
    .to_image_data(cx.svg_renderer())
    .expect("Mini")
}
fn icon(name: &'static str) -> Icon {
    Icon::default()
        .path(format!("icons/{name}.svg"))
        .size(px(17.))
}
fn tool(id: &'static str, name: &'static str, hint: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .icon(icon(name))
        .rounded(px(9.))
        .tooltip(hint)
        .accessibility_label(hint)
}
fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_color(cx.theme().muted_foreground)
        .text_size(px(13.))
        .child(text.into())
}

fn copy_thread_id(id: &str, scope: &str) -> Clipboard {
    Clipboard::new(SharedString::from(format!("copy-{scope}-{id}")))
        .value(id.to_owned())
        .tooltip(format!("点击复制完整对话 ID  ·  {id}"))
        .accessibility_label(format!("复制对话 ID {id}"))
}

/// The badge is a locator, never a selection key. Clipboard briefly drops
/// its click handler after copying, so stop repeated taps at the wrapper.
pub(crate) fn thread_id_badge(id: &str) -> AnyElement {
    if !store::valid_thread_id(id) {
        return div().into_any_element();
    }
    let short = id.chars().take(8).collect::<String>();
    div()
        .id(SharedString::from(format!("thread-id-{id}")))
        .test_support()
        .flex_none()
        .opacity(0.78)
        .hover(|v| v.opacity(1.))
        .child(copy_thread_id(id, "thread-id").label(format!("#{short}")))
        .on_click(|_, _, cx| cx.stop_propagation())
        .into_any_element()
}

fn badge(name: &'static str, color: u32, cx: &App) -> Div {
    let tint = Hsla::from(rgb(color));
    let dark = cx.theme().is_dark();
    h_flex()
        .flex_none()
        .size(px(34.))
        .rounded(px(10.))
        .justify_center()
        .text_color(if dark {
            tint.blend(white().opacity(0.38))
        } else {
            tint
        })
        .bg(tint.opacity(if dark { 0.18 } else { 0.09 }))
        .child(icon(name).size(px(18.)))
}
const STARTERS: [(&str, &str, &str, u32); 6] = [
    (
        "clipboard-list",
        "整理会议",
        "请把以下会议记录整理成结论、待办、负责人和截止日期。没有明确的信息请标为待确认。\n\n",
        0x6554d7,
    ),
    (
        "pen-line",
        "润色文案",
        "请将下面的文字改得简洁、自然，保留原意和事实。先给出改写稿，再列出关键改动。\n\n",
        0x168577,
    ),
    (
        "layers",
        "对比方案",
        "请用表格对比以下方案的成本、收益和风险，列出需要补充的证据，并给出有条件的建议。\n\n",
        0xc17432,
    ),
    (
        "languages",
        "翻译内容",
        "请在中文和英文之间翻译以下内容，保留术语、人名和原文格式。\n\n",
        0x2975b8,
    ),
    (
        "list-checks",
        "拆解任务",
        "请把以下目标拆成一周可以完成的行动清单，注明每步的依赖、交付物和验收条件。\n\n",
        0xbb5277,
    ),
    (
        "lightbulb",
        "提炼观点",
        "从下面的材料中提炼三个关键观点。分别列出支持证据、假设和需要澄清的地方。\n\n",
        0x6e59c2,
    ),
];

impl Workspace {
    fn library_title(&self) -> &'static str {
        #[cfg(feature = "native-runtime")]
        if self.local.is_some() {
            return "我的助手";
        }
        "常用指令"
    }
    fn heading(&self) -> String {
        match self.page {
            Page::Meetings => return "会议记录".into(),
            Page::Web => return "浏览器".into(),
            Page::Tasks => return "任务".into(),
            Page::Settings => return "设置".into(),
            #[cfg(feature = "native-runtime")]
            Page::Resources if self.studio.tool_settings => return "设置".into(),
            Page::Resources => return "工作资源".into(),
            Page::Library => return self.library_title().into(),
            _ => {}
        }
        if !self.active() {
            return if self.archived { "归档对话" } else { HOME }.into();
        }
        let title = if let Some(db) = &self.local {
            self.rows
                .iter()
                .find(|r| r.id == db.selected)
                .map(|r| &r.title)
        } else {
            self.client
                .threads
                .iter()
                .find(|r| Some(&r.id) == self.client.selected.as_ref())
                .map(|r| &r.title)
        };
        title.cloned().unwrap_or_else(|| "当前对话".into())
    }
    fn swap_theme(&mut self, cx: &mut Context<Self>) {
        let dark = !cx.theme().is_dark();
        theme(dark, cx);
        if let Some(db) = &self.local
            && let Err(e) = db.set("theme", if dark { "night" } else { "day" })
        {
            self.notice = e;
        }
        cx.notify();
    }
    fn toggle(&mut self, w: &Window, cx: &mut Context<Self>) {
        if w.viewport_size().width < px(820.) || self.collapsed && self.drawer {
            self.drawer = !self.drawer;
        } else {
            self.collapsed = !self.collapsed;
            self.drawer = false;
        }
        cx.notify()
    }
    fn find(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.collapsed = false;
        self.drawer = w.viewport_size().width < px(820.);
        self.search.update(cx, |i, cx| i.focus(w, cx));
        cx.notify()
    }
    fn side_action(
        &self,
        id: &'static str,
        name: &'static str,
        label: &'static str,
        p: Page,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = cx.theme();
        let selected = self.page == p;
        #[cfg(feature = "native-runtime")]
        let selected = if self.page == Page::Resources && self.studio.tool_settings {
            p == Page::Settings
        } else {
            selected
        };
        h_flex()
            .id(id)
            .test_support()
            .cursor_pointer()
            .h(px(38.))
            .px_3()
            .gap_3()
            .rounded(px(10.))
            .text_color(if selected {
                t.primary
            } else {
                t.secondary_foreground
            })
            .when(selected, |d| d.bg(t.accent))
            .hover(|d| d.bg(t.accent))
            .child(icon(name))
            .child(label)
            .on_click(cx.listener(move |s, _, w, cx| s.page(p, w, cx)))
    }
    fn sidebar(&self, narrow: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let yesterday = (chrono::Local::now().date_naive() - chrono::Days::new(1)).to_string();
        let mut entries = v_flex()
            .id("history")
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .gap_0p5();
        let mut section = "";
        let rows: Vec<_> = if self.linked() {
            // The development-only Companion client searches a legacy
            // title projection. It does not use this store's public IDs.
            self.client
                .threads
                .iter()
                .map(|r| {
                    (
                        r.id.clone(),
                        None,
                        r.title.clone(),
                        r.updated_at.get(..10).unwrap_or_default(),
                        false,
                    )
                })
                .collect()
        } else {
            self.rows
                .iter()
                .map(|r| {
                    (
                        r.id.to_string(),
                        Some(r.public_id.as_str()),
                        r.title.clone(),
                        r.date.as_str(),
                        r.pinned,
                    )
                })
                .collect()
        };
        if rows.is_empty() {
            entries = entries.child(
                v_flex()
                    .px_3()
                    .pt_5()
                    .gap_2()
                    .child(muted(
                        if self.archived {
                            "暂无归档"
                        } else if !self.search.read(cx).value().is_empty() {
                            "没有匹配的对话"
                        } else {
                            "最近对话"
                        },
                        cx,
                    ))
                    .when(
                        !self.archived && self.search.read(cx).value().is_empty(),
                        |v| v.child(muted("发送第一条消息后在这里查看", cx).text_size(px(12.))),
                    ),
            );
        }
        let selection = self.id();
        for (id, public_id, title, date, pinned) in rows {
            let category = if self.archived {
                "已归档"
            } else if pinned {
                "置顶"
            } else if date == today {
                "今天"
            } else if date == yesterday {
                "昨天"
            } else if date.is_empty() {
                "最近"
            } else {
                "更早"
            };
            if section != category {
                section = category;
                entries = entries.child(
                    muted(category, cx)
                        .px_3()
                        .pt_4()
                        .pb_1p5()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM),
                );
            }
            let selected = self.page == Page::Chat && id == selection;
            entries = entries.child(
                h_flex()
                    .id(SharedString::from(format!("thread-{id}")))
                    .test_support()
                    .h(px(38.))
                    .flex_none()
                    .pl_3()
                    .pr_1()
                    .gap_1()
                    .rounded(px(9.))
                    .cursor_pointer()
                    .text_color(if selected {
                        t.primary
                    } else {
                        t.secondary_foreground
                    })
                    .hover(|d| d.bg(t.border.opacity(0.62)))
                    .when(selected, |d| d.bg(t.accent).font_weight(FontWeight::MEDIUM))
                    .when(pinned, |v| {
                        v.child(icon("pin").size(px(13.)).text_color(t.muted_foreground))
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("thread-title-{id}")))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(title.clone())
                            .tooltip(move |w, cx| {
                                component::tooltip::Tooltip::new(title.clone()).build(w, cx)
                            }),
                    )
                    .when_some(public_id, |row, id| row.child(thread_id_badge(id)))
                    .on_click(cx.listener(move |s, _, w, cx| s.choose(&id, w, cx))),
            );
        }
        if self.linked() && self.client.truncated {
            entries = entries.child(muted("更多结果请用搜索查找", cx).p_3());
        }
        v_flex()
            .flex_none()
            .h_full()
            .w(if narrow { px(284.) } else { px(248.) })
            .bg(t.muted)
            .border_r_1()
            .border_color(t.border)
            .px_3()
            .pb_3()
            .text_size(px(14.))
            .child(
                h_flex()
                    .h(px(55.))
                    .flex_none()
                    .justify_end()
                    .when(!cfg!(windows), |v| {
                        v.window_control_area(WindowControlArea::Drag)
                    })
                    .child(
                        tool(
                            "collapse",
                            "panel-left",
                            if cfg!(target_os = "macos") {
                                "收起侧栏  ⌘B"
                            } else {
                                "收起侧栏  Ctrl+B"
                            },
                        )
                        .on_click(cx.listener(|s, _, w, cx| s.toggle(w, cx))),
                    ),
            )
            .child(
                h_flex()
                    .h(px(48.))
                    .pl_2p5()
                    .gap_2p5()
                    .mb_3()
                    .child(img(self.cat.clone()).size(px(31.)))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::BOLD)
                            .child("CMspark"),
                    ),
            )
            .child(
                h_flex()
                    .id("new")
                    .test_support()
                    .cursor_pointer()
                    .mx_1()
                    .h(px(41.))
                    .px_3()
                    .gap_2p5()
                    .rounded(px(11.))
                    .bg(t.button_primary)
                    .text_color(t.button_primary_foreground)
                    .hover(|d| d.bg(t.button_primary_hover))
                    .child(icon("square-pen"))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(HOME))
                    .child(
                        div()
                            .text_size(px(12.))
                            .child(if cfg!(target_os = "macos") {
                                "⌘ N"
                            } else {
                                "Ctrl+N"
                            }),
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.fresh(w, cx))),
            )
            .child(
                h_flex()
                    .mx_1()
                    .my_2p5()
                    .px_2()
                    .gap_1()
                    .bg(t.background)
                    .border_1()
                    .border_color(t.border)
                    .h(px(36.))
                    .rounded(px(10.))
                    .child(icon("search").size(px(15.)).text_color(t.muted_foreground))
                    .child(
                        div().min_w_0().flex_1().child(
                            Input::new(&self.search)
                                .appearance(false)
                                .cleanable(true)
                                .small(),
                        ),
                    ),
            )
            .when(
                self.local.is_some() && cfg!(feature = "native-runtime"),
                |v| v.child(self.side_action("meetings", "mic", "会议记录", Page::Meetings, cx)),
            )
            .when(
                self.local.is_some() && cfg!(feature = "native-runtime"),
                |v| {
                    v.child(self.side_action("web", "globe", "浏览器", Page::Web, cx))
                        .child(self.side_action("tasks", "list-checks", "任务", Page::Tasks, cx))
                },
            )
            .child(self.side_action(
                "prompts",
                "panels-top-left",
                self.library_title(),
                Page::Library,
                cx,
            ))
            .when(
                self.linked() || self.local.is_some() && cfg!(feature = "native-runtime"),
                |v| {
                    v.child(self.side_action(
                        "resources",
                        "layers",
                        "工作资源",
                        Page::Resources,
                        cx,
                    ))
                },
            )
            .child(div().mx_2().mt_3().h_px().bg(t.border))
            .child(entries)
            .child(div().mx_2().my_2().h_px().bg(t.border))
            .child(
                h_flex()
                    .id("archives")
                    .test_support()
                    .h(px(38.))
                    .gap_3()
                    .px_3()
                    .rounded(px(10.))
                    .cursor_pointer()
                    .hover(|d| d.bg(t.accent))
                    .text_color(if self.archived {
                        t.primary
                    } else {
                        t.secondary_foreground
                    })
                    .child(icon(if self.archived { "inbox" } else { "archive" }))
                    .child(if self.archived {
                        "返回最近对话"
                    } else {
                        "归档对话"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.archive_list(w, cx))),
            )
            .child(self.side_action("preferences", "settings", "设置", Page::Settings, cx))
    }
    fn header(&self, side: bool, narrow: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let current = self.active() && self.page == Page::Chat;
        let dark = t.is_dark();
        h_flex()
            .h(px(56.))
            .px_5()
            .flex_none()
            .gap_2()
            .when(!cfg!(windows), |v| {
                v.window_control_area(WindowControlArea::Drag)
            })
            .when(!side, |r| {
                r.when(!cfg!(windows), |r| r.pl(px(86.)))
                    .child(
                        tool(
                            "expand",
                            "panel-left",
                            if cfg!(target_os = "macos") {
                                "展开侧栏  ⌘B"
                            } else {
                                "展开侧栏  Ctrl+B"
                            },
                        )
                        .on_click(cx.listener(|s, _, w, cx| s.toggle(w, cx))),
                    )
                    .child(
                        tool(
                            "plus",
                            "square-pen",
                            if cfg!(target_os = "macos") {
                                "新对话  ⌘N"
                            } else {
                                "新对话  Ctrl+N"
                            },
                        )
                        .on_click(cx.listener(|s, _, w, cx| s.fresh(w, cx))),
                    )
            })
            .when(self.page != Page::Chat, |r| {
                let back = (Page::Chat, "返回对话");
                #[cfg(feature = "native-runtime")]
                let back = if self.page == Page::Resources && self.studio.tool_settings {
                    (Page::Settings, "返回设置")
                } else {
                    back
                };
                r.child(
                    tool("back", "arrow-left", back.1)
                        .on_click(cx.listener(move |s, _, w, cx| s.page(back.0, w, cx))),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child(self.heading()),
            )
            .map(|row| {
                #[cfg(feature = "native-runtime")]
                let row = row.when(self.page == Page::Chat, |r| {
                    r.when(self.local.is_some(), |r| {
                        r.child(
                            Button::new("quick-pair")
                                .small()
                                .ghost()
                                .label(if self.host.peers.is_empty() {
                                    "配对"
                                } else {
                                    "扩展已连接"
                                })
                                .on_click(cx.listener(|s, _, w, cx| {
                                    if s.host.peers.is_empty() {
                                        s.quick_pair(cx)
                                    } else {
                                        s.page(Page::Settings, w, cx);
                                        s.host.pair_settings = true;
                                    }
                                })),
                        )
                    })
                    .child(self.template_badge(narrow, cx))
                });
                #[cfg(feature = "native-runtime")]
                let row = row.when(
                    self.page == Page::Meetings && self.local.is_some() && !self.linked(),
                    |r| r.child(self.minutes_button(narrow, cx)),
                );
                #[cfg(feature = "native-runtime")]
                let row = row.when(
                    self.page == Page::Settings
                        && self.local.is_some()
                        && !self.linked()
                        && !self.host.pair_settings
                        && !self.studio.general_settings
                        && self.host.chat_setup.is_none()
                        && self.task_models.is_none(),
                    |r| {
                        r.child(
                            Button::new("task-models")
                                .small()
                                .ghost()
                                .label("任务模型")
                                .icon(icon("settings"))
                                .on_click(cx.listener(|s, _, w, cx| s.open_task_models(w, cx))),
                        )
                    },
                );
                row
            })
            .child(self.recording_indicator(cx))
            .when(!narrow && !current, |r| {
                r.child(
                    h_flex()
                        .gap_2()
                        .mr_2()
                        .child(
                            icon(if self.linked() { "link" } else { "hard-drive" })
                                .size(px(15.))
                                .text_color(t.muted_foreground),
                        )
                        .child(muted(
                            if self.linked() {
                                "Companion"
                            } else {
                                "本机工作区"
                            },
                            cx,
                        )),
                )
            })
            .when(current, |r| {
                r.child(
                    tool("more", "ellipsis", "管理这段对话").on_click(cx.listener(
                        |s, _, _, cx| {
                            if s.panel == Panel::None {
                                s.panel = Panel::More;
                            } else {
                                s.close_panel();
                            }
                            cx.notify();
                        },
                    )),
                )
            })
            .child(
                tool("theme", if dark { "sun" } else { "moon" }, "切换外观")
                    .on_click(cx.listener(|s, _, _, cx| s.swap_theme(cx))),
            )
    }
    fn manage(&self, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let mut bar = h_flex()
            .mx_4()
            .gap_2()
            .px_2()
            .py_1()
            .bg(t.muted)
            .rounded(px(12.))
            .justify_end()
            .flex_none()
            .text_size(px(14.));
        match self.panel {
            Panel::More => {
                // The selected thread can be outside the filtered sidebar.
                let public = self
                    .local
                    .as_ref()
                    .and_then(|db| db.public_id(db.selected).ok())
                    .filter(|id| store::valid_thread_id(id));
                bar = bar
                    .flex_wrap()
                    .when(w.viewport_size().width < px(540.), |v| v.gap_1());
                if let Some(id) = public {
                    #[cfg(feature = "native-runtime")]
                    if !self.archived {
                        let source = store::delivery::Origin::Conversation(id.clone());
                        bar = bar.child(
                            Button::new("learn-conversation")
                                .small()
                                .label("从对话创建助手")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.add_material(source.clone(), w, cx)
                                })),
                        );
                    }
                    bar = bar.child(
                        div()
                            .id("current-thread-id")
                            .test_support()
                            .flex_none()
                            .child(copy_thread_id(&id, "current-id").small().label("复制 ID")),
                    );
                }
                bar = bar.child(
                    Button::new("rename")
                        .ghost()
                        .label("改名")
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.panel = Panel::Rename;
                            let text = s.heading();
                            s.title.update(cx, |i, cx| {
                                i.set_value(text, w, cx);
                                i.focus(w, cx)
                            });
                            cx.notify()
                        })),
                );
                if let Some(db) = &self.local {
                    let pinned = self.rows.iter().any(|r| r.id == db.selected && r.pinned);
                    bar = bar.child(
                        Button::new("pin")
                            .ghost()
                            .label(if pinned { "取消置顶" } else { "置顶" })
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(db) = &s.local
                                    && let Err(e) = db.pin()
                                {
                                    s.notice = e
                                }
                                s.refresh(cx);
                                s.panel = Panel::None;
                                cx.notify()
                            })),
                    );
                }
                bar = bar
                    .child(
                        Button::new("archive")
                            .ghost()
                            .disabled(self.busy())
                            .label(if self.archived { "恢复" } else { "归档" })
                            .on_click(cx.listener(|s, _, w, cx| s.remove(false, w, cx))),
                    )
                    .when(self.local.is_some(), |b| {
                        b.child(
                            Button::new("delete")
                                .ghost()
                                .label("删除")
                                .disabled(self.busy())
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.panel = Panel::Delete;
                                    cx.notify()
                                })),
                        )
                    })
                    .child(
                        Button::new("copy-all")
                            .ghost()
                            .label(if w.viewport_size().width < px(640.) {
                                "复制"
                            } else {
                                "复制全文"
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                let text = (0..s.count())
                                    .map(|i| {
                                        let (user, body, _) = s.line(i);
                                        format!(
                                            "## {}\n\n{body}",
                                            if user { "我" } else { "CMspark" }
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n\n");
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                                s.panel = Panel::None;
                                cx.notify()
                            })),
                    );
            }
            Panel::Rename => {
                bar = bar
                    .child(div().flex_1().child(Input::new(&self.title)))
                    .child(
                        Button::new("apply-name")
                            .primary()
                            .label("保存")
                            .on_click(cx.listener(|s, _, _, cx| s.rename(cx))),
                    );
            }
            Panel::Delete => {
                bar = bar.child("永久删除这段对话？").child(
                    Button::new("confirm")
                        .danger()
                        .label("删除")
                        .on_click(cx.listener(|s, _, w, cx| s.remove(true, w, cx))),
                );
            }
            _ => {}
        }
        bar.child(
            tool("dismiss", "x", "关闭").on_click(cx.listener(|s, _, _, cx| {
                s.panel = Panel::None;
                cx.notify()
            })),
        )
    }

    fn prompt_view(&self, area: Div, cx: &Context<Self>) -> Div {
        area.child(muted("选择一条指令，插入到草稿开头。", cx))
            .children((0..STARTERS.len()).map(|i| self.starter(i, true, cx)))
    }
    fn starter(&self, i: usize, detail: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let (name, title, prompt, color) = STARTERS[i];
        h_flex()
            .id(("prompt", i))
            .test_support()
            .flex_1()
            .min_w_0()
            .gap_2p5()
            .p_3()
            .rounded(px(14.))
            .cursor_pointer()
            .border_1()
            .border_color(t.border)
            .bg(t.background)
            .hover(|d| d.bg(t.muted).border_color(t.ring))
            .child(badge(name, color, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .when(detail, |d| {
                        d.child(muted(prompt.trim(), cx).line_height(px(21.)))
                    }),
            )
            .child(
                icon("arrow-up-right")
                    .size(px(15.))
                    .text_color(t.muted_foreground),
            )
            .on_click(cx.listener(move |s, _, w, cx| {
                #[cfg(feature = "native-runtime")]
                if !detail
                    && i == 0
                    && !s.archived
                    && s.studio.meetings.iter().any(|j| j.saved() && !j.archived())
                {
                    s.page(Page::Meetings, w, cx);
                    return;
                }
                if s.archived {
                    s.fresh(w, cx);
                }
                if s.archived || s.unread_draft {
                    return;
                }
                s.page(Page::Chat, w, cx);
                s.input.update(cx, |i, cx| {
                    i.set_cursor_position(component::input::Position::default(), w, cx);
                    i.insert(prompt, w, cx)
                });
                s.draft_later(cx);
                cx.notify();
            }))
    }
    fn home(&self, narrow: bool, short: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let notice = div();
        #[cfg(feature = "native-runtime")]
        let notice = notice.when(
            !short && !self.archived && !self.studio.inbox.is_empty(),
            |v| {
                v.mt_3().child(
                    Button::new("today-review")
                        .small()
                        .label("有新的交付待核对")
                        .icon(icon("inbox"))
                        .on_click(cx.listener(|s, _, w, cx| s.page(Page::Tasks, w, cx))),
                )
            },
        );
        v_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .pb(if short { px(0.) } else { px(26.) })
            .child(
                h_flex()
                    .gap_1()
                    .mb_2()
                    .justify_center()
                    .child(icon("sparkle").size(px(14.)).text_color(t.ring).mb_6())
                    .child(img(self.cat.clone()).size(if short { px(54.) } else { px(81.) }))
                    .child(icon("sparkles").size(px(20.)).text_color(t.primary).mt_4()),
            )
            .child(
                div()
                    .text_size(px(if narrow { 23. } else { 30. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if self.archived {
                        "查看归档对话"
                    } else {
                        "今天，想先做点什么？"
                    }),
            )
            .child(
                muted(
                    if self.archived {
                        "从侧栏选择一段对话，恢复后可以继续聊"
                    } else if self.linked() {
                        "问一个问题，或者从一份工作材料开始。"
                    } else if self.chosen.is_empty() {
                        "先选择模型，写好的草稿会为你保留。"
                    } else {
                        "写下问题，或选一个常用任务开始。"
                    },
                    cx,
                )
                .mt_2()
                .text_size(px(15.)),
            )
            .child(notice)
            .when(
                self.chosen.is_empty() && self.local.is_some() && !self.archived && !short,
                |v| {
                    v.child(
                        Button::new("connect")
                            .primary()
                            .rounded(px(12.))
                            .mt_4()
                            .label("连接模型")
                            .icon(icon("plug"))
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Settings, w, cx))),
                    )
                },
            )
            .when(!short && !self.archived, |v| {
                v.child(
                    h_flex().w_full().gap_3().mt(px(38.)).children(
                        (0..if narrow { 2 } else { 3 }).map(|i| self.starter(i, false, cx)),
                    ),
                )
            })
    }
    fn line(&self, index: usize) -> (bool, &str, &str) {
        if let Some(db) = &self.local {
            if let Some(l) = db.lines.get(index) {
                return (l.user, &l.body, &l.state);
            }
        } else if let Some(l) = self.client.messages.get(index) {
            return (
                l.role == "user",
                &l.content,
                if l.live { "live" } else { "" },
            );
        }
        (false, "", "")
    }
    fn row(&self, index: usize, cx: &App) -> impl IntoElement + use<> {
        self.conversation_line(index, self.line(index), false, cx)
    }

    pub(crate) fn conversation_line(
        &self,
        index: usize,
        (user, body, state): (bool, &str, &str),
        compact: bool,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let t = cx.theme();
        let size = match self.client.conversation_font_size.as_str() {
            "small" => 14.,
            "large" => 18.,
            _ if compact => 14.,
            _ => 16.,
        };
        let copy = Clipboard::new(("copy", index))
            .with_size(component::Size::Small)
            .value(body.to_owned())
            .tooltip("复制原文")
            .accessibility_label("复制原文");
        let line = h_flex()
            .id(("line", index))
            .test_support()
            .w_full()
            .when_else(compact, |v| v.flex_none().pt_1(), |v| v.px_2().pt_3())
            .gap_2()
            .text_size(px(size))
            .line_height(px(size * 1.72));
        if user {
            line.justify_end().child(copy).child(
                div()
                    .max_w(relative(0.84))
                    .bg(t.accent)
                    .rounded(px(18.))
                    .rounded_br(px(6.))
                    .when_else(compact, |v| v.px_3().py_2(), |v| v.px_4().py_3())
                    .child(body.to_owned()),
            )
        } else {
            let fallback = self.cat.clone();
            line.items_start()
                .gap(if compact { px(8.) } else { px(12.) })
                .child(
                    img(self.cat.clone())
                        .size(px(if compact { 30. } else { 37. }))
                        .flex_none(),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .h(px(32.))
                                .gap_1p5()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(15.))
                                        .child("CMspark"),
                                )
                                .when(!body.is_empty(), |r| r.child(copy)),
                        )
                        .when(!body.is_empty(), |v| {
                            v.child(
                                TextView::markdown(("answer", index), body.to_owned())
                                    .image_source(move |_| fallback.clone().into())
                                    .link(|_, _| None)
                                    .selectable(true)
                                    .scrollable(false),
                            )
                        })
                        .when(!state.is_empty(), |v| {
                            v.child(muted(
                                if state == "live" {
                                    #[cfg(feature = "native-runtime")]
                                    let progress = self
                                        .local
                                        .as_ref()
                                        .and_then(|db| {
                                            let row = if compact {
                                                db.host_id(&self.studio.quick.thread, false).ok()?
                                            } else {
                                                db.selected
                                            };
                                            db.ticket_for(row)
                                        })
                                        .and_then(|ticket| {
                                            self.host.research_status.get(&ticket).copied()
                                        });
                                    #[cfg(not(feature = "native-runtime"))]
                                    let progress: Option<&str> = None;
                                    progress.unwrap_or("正在生成…").to_string()
                                } else {
                                    state.to_string()
                                },
                                cx,
                            ))
                        }),
                )
        }
    }
    fn composer(&self, narrow: bool, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let running = self.sending();
        let owner = self.id();
        let focused = self.input.focus_handle(cx).is_focused(w);
        let text = self.input.read(cx).value();
        let retry = self.local.as_ref().is_some_and(|db| {
            db.lines
                .last()
                .is_some_and(|l| !l.state.is_empty() && l.state != "live")
        });
        let unavailable = self.local.is_none() && !self.linked();
        #[cfg(feature = "native-runtime")]
        let web = self.web_open() && !running;
        #[cfg(not(feature = "native-runtime"))]
        let web = false;
        #[cfg(feature = "native-runtime")]
        let blocked = web && !self.web_ready().ready();
        #[cfg(not(feature = "native-runtime"))]
        let blocked = false;
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        let app = self.app_open() && !running;
        #[cfg(not(all(target_os = "macos", feature = "native-runtime")))]
        let app = false;
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        let blocked =
            blocked || (app && (self.selected_app().is_none() || !self.app_model_ready()));
        let send_label = if running {
            "停止"
        } else if app {
            "发送应用任务"
        } else if web {
            "用 Chrome 发送"
        } else {
            "发送"
        };
        let disabled = unavailable
            || blocked
            || self.unread_draft
            || (!running
                && (self.linked() && self.busy()
                    || text.trim().is_empty()
                    || self.linked()
                        && (!self.client.online || self.active() && !self.client.can_send())));
        let name = if self.linked() {
            "Companion".to_owned()
        } else if self.chosen.is_empty() {
            "选择模型".into()
        } else {
            if self.connection_state.remote.is_some() {
                format!("远程 · {}", self.chosen)
            } else {
                self.destination()
            }
        };
        let composer = v_flex().flex_none().w_full().gap_2();
        #[cfg(feature = "native-runtime")]
        let composer = composer.children(self.web_strip(cx));
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        let composer = composer.children(self.app_strip(w, cx));
        let local_controls =
            cfg!(feature = "native-runtime") && self.local.is_some() && !self.linked();
        // Just above the sidebar breakpoint the composer is narrower again.
        let compact =
            narrow || (local_controls && !self.collapsed && w.viewport_size().width < px(960.));
        let controls = h_flex()
            .gap_2()
            .when(compact && local_controls, |row| row.gap_1());
        let send_hint = if app {
            "应用操作仅限本轮"
        } else if web {
            "用 Chrome 发送"
        } else if running {
            "正在生成"
        } else if self.plain_enter {
            "Enter 发送"
        } else if cfg!(target_os = "macos") {
            "⌘ Enter 发送"
        } else {
            "Ctrl Enter 发送"
        };
        let retry_app = self
            .local
            .as_ref()
            .and_then(|db| db.lines.last())
            .is_some_and(|l| l.desktop_app);
        let retry_web = self
            .local
            .as_ref()
            .and_then(|db| db.lines.last())
            .is_some_and(|l| l.desktop_web);
        composer
            .pb(if narrow { px(13.) } else { px(22.) })
            .when(self.connection_state.remote.is_some(), |v| {
                v.child(
                    muted(
                        format!("将发送本次输入及对话上下文至 {}", self.endpoint),
                        cx,
                    )
                    .truncate(),
                )
            })
            .when(retry && !web && !app, |v| {
                v.child(
                    h_flex().justify_center().gap_2().child(
                        Button::new("retry")
                            .ghost()
                            .small()
                            .label(if retry_app {
                                "重新编辑应用任务"
                            } else if retry_web {
                                "重新编辑网页任务"
                            } else {
                                "重试上一条"
                            })
                            .disabled(
                                (retry_web || retry_app) && (!text.is_empty() || self.unread_draft),
                            )
                            .icon(icon("rotate-cw"))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                #[cfg(feature = "native-runtime")]
                                if retry_web || retry_app {
                                    if s.input.read(cx).value().is_empty()
                                        && !s.unread_draft
                                        && let Some(line) = s
                                            .local
                                            .as_ref()
                                            .and_then(|db| db.lines.iter().rev().nth(1))
                                            .filter(|l| l.user)
                                    {
                                        s.set_input(line.body.clone(), w, cx);
                                        if retry_web {
                                            s.host.web_draft = Some(s.id());
                                        } else {
                                            #[cfg(target_os = "macos")]
                                            s.open_app_picker(w, cx);
                                            #[cfg(not(target_os = "macos"))]
                                            {
                                                s.notice =
                                                    "已恢复草稿。应用操作仅支持 macOS。".into();
                                            }
                                        }
                                        s.draft_later(cx);
                                        cx.notify();
                                    }
                                    return;
                                }
                                s.submit(true, w, cx)
                            })),
                    ),
                )
            })
            .child(
                v_flex()
                    .border_1()
                    .border_color(if focused { t.ring } else { t.border })
                    .rounded(px(21.))
                    .bg(t.background)
                    .shadow_sm()
                    .p(px(14.))
                    .gap_2()
                    .child(
                        div().id("composer").test_support().px_1().min_w_0().child(
                            Textarea::new(&self.input)
                                .disabled(self.unread_draft || unavailable)
                                .appearance(false)
                                .aria_label("消息"),
                        ),
                    )
                    .child(
                        controls
                            .child(
                                Button::new("choose")
                                    .small()
                                    .accessibility_label(if self.linked() {
                                        "Companion 连接"
                                    } else {
                                        "选择对话模型"
                                    })
                                    .tooltip(name.clone())
                                    .min_w_0()
                                    .max_w(relative(if compact && local_controls {
                                        0.34
                                    } else if narrow {
                                        0.37
                                    } else {
                                        0.41
                                    }))
                                    .h(px(33.))
                                    .rounded(px(10.))
                                    .disabled(unavailable)
                                    .icon(
                                        icon(if self.linked() { "link" } else { "cpu" })
                                            .size(px(16.)),
                                    )
                                    .child(
                                        div().min_w_0().truncate().text_size(px(13.)).child(name),
                                    )
                                    .child(icon("chevron-down").size(px(14.)))
                                    .on_click(
                                        cx.listener(|s, _, w, cx| s.open_model_picker(w, cx)),
                                    ),
                            )
                            .map(|row| {
                                #[cfg(feature = "native-runtime")]
                                let row = row.when(local_controls, |row| {
                                    row.child(
                                        Button::new("web-turn")
                                            .small()
                                            .rounded(px(10.))
                                            .h(px(33.))
                                            .icon(icon("globe").size(px(16.)))
                                            .accessibility_label("Computer Use · 网页任务")
                                            .tooltip(
                                                "本轮使用 Chrome 读取或操作网页，需连接浏览器扩展",
                                            )
                                            .when(!compact, |b| b.label("网页"))
                                            .when_else(web, |b| b.primary(), |b| b.ghost())
                                            .disabled(running || self.unread_draft)
                                            .on_click(cx.listener(|s, _, _, cx| {
                                                #[cfg(target_os = "macos")]
                                                {
                                                    s.studio.mac.app_picker = None;
                                                }
                                                s.host.web_draft = (!s.web_open()).then(|| s.id());
                                                s.notice.clear();
                                                cx.notify();
                                            })),
                                    )
                                });
                                #[cfg(all(target_os = "macos", feature = "native-runtime"))]
                                let row = row.when(local_controls, |row| {
                                    row.child(self.app_button(compact, cx))
                                });
                                row
                            })
                            .child(
                                tool("use-prompt", "wand-sparkles", self.library_title()).on_click(
                                    cx.listener(|s, _, w, cx| s.page(Page::Library, w, cx)),
                                ),
                            )
                            .child(div().flex_1())
                            .map(|row| {
                                #[cfg(feature = "native-runtime")]
                                let row =
                                    row.when(local_controls, |row| {
                                        row.child(self.research_toggle(
                                            w.viewport_size().width < px(540.),
                                            cx,
                                        ))
                                    });
                                row
                            })
                            .when(!narrow && !local_controls, |r| {
                                r.child(muted(send_hint, cx).text_size(px(12.)))
                            })
                            .child(
                                Button::new(if running { "stop" } else { "submit" })
                                    .primary()
                                    .rounded(px(19.))
                                    .size(px(38.))
                                    .icon(
                                        icon(if running { "square" } else { "arrow-up" })
                                            .size(px(20.)),
                                    )
                                    .accessibility_label(send_label)
                                    .tooltip(send_label)
                                    .disabled(disabled)
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        if s.id() != owner || running != s.sending() {
                                            return;
                                        }
                                        if running {
                                            s.stop_selected(cx)
                                        } else {
                                            s.submit(false, w, cx)
                                        }
                                    })),
                            ),
                    ),
            )
            .when(!narrow, |v| {
                v.child(
                    muted(
                        if local_controls {
                            format!("对话保存在本机，{send_hint}，Shift + Enter 换行")
                        } else if self.linked() {
                            "由 Companion 处理对话，Shift + Enter 换行".to_owned()
                        } else {
                            "对话保存在本机，Shift + Enter 换行".to_owned()
                        },
                        cx,
                    )
                    .text_size(px(12.))
                    .text_center()
                    .pt_1(),
                )
            })
    }
    fn chat(&self, narrow: bool, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let short = w.viewport_size().height < px(640.);
        v_flex()
            .w_full()
            .max_w(px(778.))
            .mx_auto()
            .px(if narrow { px(15.) } else { px(32.) })
            .flex_1()
            .min_h_0()
            .when_else(
                self.count() == 0,
                |v| v.child(self.home(narrow, short, cx)),
                |v| {
                    v.child(
                        MessageScroller::new("transcript", self.list.clone(), move |i, _, cx| {
                            this.read(cx).row(i, cx)
                        })
                        .with_row_style(StyleRefinement::default().pb_4())
                        .with_jump_button_label("回到最新")
                        .w_full()
                        .flex_1()
                        .min_h_0()
                        .mb_3(),
                    )
                },
            )
            .when_else(
                !self.archived,
                |v| v.child(self.composer(narrow, w, cx)),
                |v| {
                    v.child(
                        h_flex().justify_center().p_5().child(
                            Button::new("show-active")
                                .label("返回最近对话")
                                .on_click(cx.listener(|s, _, w, cx| s.archive_list(w, cx))),
                        ),
                    )
                },
            )
    }
    fn settings_view(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let field = |caption: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap_2()
                .child(div().font_weight(FontWeight::MEDIUM).child(caption))
                .child(Input::new(input).large())
        };
        let mut form = v_flex()
            .gap_3()
            .w_full()
            .max_w(px(638.))
            .mx_auto()
            .px_6()
            .py_5()
            .text_size(px(14.));
        #[cfg(feature = "native-runtime")]
        if self.local.is_some() && !self.linked() {
            if !self.host.pair_settings
                && let Some(editor) = &self.task_models
            {
                return self.task_model_settings(form, editor, cx);
            }
            form = form.child(self.settings_categories(cx));
            if self.host.pair_settings {
                return form.child(self.host_view(cx));
            }
            if self.studio.general_settings {
                let form = form.child(self.migration_view(cx));
                #[cfg(any(target_os = "macos", feature = "standalone"))]
                let form = form.child(login::Login);
                return self.appearance_settings(form.child(self.updates_view(cx)), cx);
            }
        }
        let header = h_flex()
            .gap_3()
            .child(badge(
                if self.linked() { "link" } else { "cpu" },
                0x6756df,
                cx,
            ))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(21.))
                    .child(if self.linked() {
                        "Companion 连接"
                    } else {
                        "模型连接"
                    }),
            );
        if self.local.is_none() || self.linked() || !cfg!(feature = "native-runtime") {
            form = form.child(header);
        }
        if self.linked() {
            form = form
                .child(muted(
                    if self.client.online {
                        "已认证。模型与执行权限由 CMspark 管理。"
                    } else {
                        "正在验证桌面连接…"
                    },
                    cx,
                ))
                .child(
                    Button::new("go-resources")
                        .label("查看工作资源")
                        .on_click(cx.listener(|s, _, w, cx| s.page(Page::Resources, w, cx))),
                );
        } else {
            let provider = self.connection_state.provider;
            let remote = provider != inference::Provider::Local;
            let usage_option = matches!(
                provider,
                inference::Provider::Local | inference::Provider::OpenAi
            );
            #[cfg(feature = "native-runtime")]
            if let Some((_, requested)) = self.host.chat_setup {
                form = form.child(self.extension_chat_setup(requested, cx));
            }
            form = form
                .child(self.provider_selector(cx))
                .child(field("服务地址", &self.base))
                .child(field(
                    if remote {
                        "API 密钥 · 必填"
                    } else {
                        "API 密钥 · 可选"
                    },
                    &self.key,
                ))
                .child(self.saved_connections(cx))
                .when(remote, |v| v.child(self.remote_confirmation(cx)))
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::MEDIUM)
                                .child("模型名称"),
                        )
                        .child(
                            Button::new("models")
                                .small()
                                .label("获取模型")
                                .icon(icon("refresh-cw"))
                                .disabled(
                                    self.connection_state.request.is_some()
                                        || (self.connection_state.provider
                                            != inference::Provider::Local
                                            && !self.approved(cx)),
                                )
                                .on_click(cx.listener(|s, _, w, cx| s.settings(false, w, cx))),
                        ),
                )
                .child(Input::new(&self.model).large())
                .when(!self.connection.is_empty(), |form| {
                    form.child(muted(self.connection.clone(), cx))
                })
                .child(
                    h_flex()
                        .justify_end()
                        .gap_3()
                        .child(
                            Button::new("cancel")
                                .ghost()
                                .label("返回")
                                .on_click(cx.listener(|s, _, w, cx| s.page(Page::Chat, w, cx))),
                        )
                        .child(
                            Button::new("save")
                                .primary()
                                .label(
                                    if self.connection_state.provider == inference::Provider::Local
                                    {
                                        "保存并返回对话"
                                    } else {
                                        "本次使用此服务"
                                    },
                                )
                                .disabled(
                                    self.connection_state.provider != inference::Provider::Local
                                        && !self.approved(cx),
                                )
                                .on_click(cx.listener(|s, _, w, cx| s.settings(true, w, cx))),
                        ),
                )
                .when(!self.models.is_empty(), |form| {
                    form.child(self.settings_model_list(cx))
                })
                .child(div().bg(t.border).h_px().my_1())
                .child(
                    v_flex()
                        .gap_2()
                        .child(h_flex().justify_between().child("输入缓存").when(
                            usage_option,
                            |row| {
                                row.child(
                                    Button::new("request-usage")
                                        .ghost()
                                        .label(if self.request_usage {
                                            "关闭用量请求"
                                        } else {
                                            "开启用量请求"
                                        })
                                        .on_click(cx.listener(|s, _, _, cx| {
                                            if let Some(db) = &s.local {
                                                match db.set(
                                                    "request_usage",
                                                    if s.request_usage { "off" } else { "on" },
                                                ) {
                                                    Ok(()) => s.request_usage = !s.request_usage,
                                                    Err(e) => s.notice = e,
                                                }
                                            }
                                            cx.notify();
                                        })),
                                )
                            },
                        ))
                        .child(muted(self.cache_summary(cx), cx))
                        .child(muted(
                            if usage_option {
                                "仅统计本次连接已保存的回复。若服务不支持流式用量，请关闭用量请求。"
                            } else {
                                "此协议自动读取服务返回的缓存用量。仅统计本次连接已保存的回复。"
                            },
                            cx,
                        )),
                );
            #[cfg(feature = "native-runtime")]
            if self.local.is_some() {
                return form.child(self.visual_preview_card(cx));
            }
            form = form.child(self.updates_view(cx));
        }
        self.appearance_settings(form, cx)
    }
    fn appearance_settings(&self, form: Div, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        form.child(div().bg(t.border).h_px().my_2())
            .child(
                h_flex().justify_between().child("外观").child(
                    Button::new("switch-theme")
                        .ghost()
                        .label(if t.is_dark() {
                            "切换到浅色"
                        } else {
                            "切换到深色"
                        })
                        .on_click(cx.listener(|s, _, _, cx| s.swap_theme(cx))),
                ),
            )
            .child(muted(
                if cfg!(target_os = "macos") {
                    "⌘ N 新对话　　 ⌘ K 搜索　　 ⌘ B 侧栏　　 ⌘ , 设置"
                } else {
                    "Ctrl+N 新对话　 Ctrl+K 搜索　 Ctrl+B 侧栏　 Ctrl+, 设置"
                },
                cx,
            ))
    }
    fn resource_view(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let c = &self.client;
        let t = cx.theme();
        let mut page = v_flex()
            .max_w(px(696.))
            .mx_auto()
            .w_full()
            .p_5()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .child(muted("查看当前桌面连接可用的资源", cx))
                    .child(
                        Button::new("reload")
                            .label("刷新")
                            .icon(icon("refresh-cw"))
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Resources, w, cx))),
                    ),
            );
        if let Some(reader) = &c.reader {
            return page
                .child(
                    h_flex()
                        .gap_2()
                        .child(tool("close-reader", "arrow-left", "返回资源").on_click(
                            cx.listener(|s, _, _, cx| {
                                s.client.close_reader();
                                cx.notify();
                            }),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(reader.title.clone()),
                        )
                        .when(!reader.text.is_empty(), |r| {
                            r.child(
                                Clipboard::new("copy-doc")
                                    .value(reader.text.clone())
                                    .accessibility_label("复制正文"),
                            )
                        }),
                )
                .child(muted(reader.status.clone(), cx))
                .child(
                    div()
                        .text_size(px(15.))
                        .line_height(px(26.))
                        .child(reader.text.clone()),
                );
        }
        for (kind, title, icon_name, rows, status) in [
            ("knowledge", "知识库", "book-open", &c.knowledge, ""),
            ("skill", "技能", "wand", &c.skills, ""),
            ("mcp", "MCP 服务", "blocks", &c.mcp, ""),
            (
                "browser",
                "浏览器",
                "globe",
                &c.tabs,
                c.browser_status.as_str(),
            ),
            (
                "file",
                "工作区",
                "folder",
                &c.files,
                c.workspace_status.as_str(),
            ),
        ] {
            page = page.child(
                h_flex()
                    .mt_3()
                    .gap_3()
                    .child(icon(icon_name).text_color(t.primary))
                    .child(title)
                    .child(muted(format!("{} 项", rows.len()), cx))
                    .when(kind == "file" && c.can_go_up(), |r| {
                        r.child(Button::new("parent").small().label("上级目录").on_click(
                            cx.listener(|s, _, _, cx| {
                                let out = s.client.workspace_up();
                                s.dispatch(out);
                                cx.notify();
                            }),
                        ))
                    }),
            );
            if !status.is_empty() {
                page = page.child(muted(status.to_string(), cx))
            }
            for row in rows {
                let entry = v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_size(px(14.)).child(row.title.clone()))
                    .when(!row.detail.is_empty(), |v| {
                        v.child(muted(row.detail.clone(), cx))
                    });
                let item = h_flex()
                    .gap_2()
                    .p_3()
                    .rounded(px(10.))
                    .bg(t.muted)
                    .when(row.directory, |r| r.child(icon("folder")))
                    .child(entry);
                if row.readable {
                    let id = row.id.clone();
                    page = page.child(
                        item.id(SharedString::from(format!("{kind}-{id}")))
                            .cursor_pointer()
                            .hover(|d| d.bg(t.accent))
                            .child(icon("chevron-right").text_color(t.muted_foreground))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                let out = s.client.read(kind, &id);
                                s.dispatch(out);
                                cx.notify();
                            })),
                    );
                } else {
                    page = page.child(item);
                }
            }
        }
        page
    }
}

impl Render for Workspace {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(windows)]
        {
            self.windows_frame(w, cx)
        }
        #[cfg(not(windows))]
        {
            self.workspace_content(w, cx)
        }
    }
}

impl Workspace {
    fn workspace_content(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        #[cfg(feature = "native-runtime")]
        if self.studio.quitting {
            return v_flex()
                .size_full()
                .bg(t.background)
                .text_color(t.foreground)
                .items_center()
                .justify_center()
                .p_5()
                .gap_3()
                .child("正在结束任务并保存文件，完成后自动退出…")
                .when(self.studio.exit_delayed, |v| {
                    let warning = "任务超过 30 秒仍未结束。建议继续等待，强制退出可能丢失未写完的录音或草稿。";
                    let quit = Button::new("quit-stalled").ghost().label("仍要退出…")
                        .on_click(cx.listener(|_, _, w, cx| {
                            let answer = w.prompt(
                                PromptLevel::Warning,
                                "确定停止等待并退出？",
                                Some("未保存的内容可能丢失。已经执行的外部操作不会撤销。"),
                                &[PromptButton::cancel("继续等待"), PromptButton::new("退出")],
                                cx,
                            );
                            cx.spawn(async move |this, cx| {
                                if answer.await == Ok(1) {
                                    let _ = this.update(cx, |s, cx| {
                                        if s.studio.quitting && s.studio.exit_delayed {
                                            #[cfg(target_os = "macos")]
                                            s.studio.allow_termination();
                                            cx.quit();
                                        }
                                    });
                                }
                            }).detach();
                        }));
                    v.child(muted(warning, cx)).child(quit)
                });
        }
        if self.disconnected {
            return v_flex()
                .size_full()
                .bg(t.background)
                .text_color(t.foreground)
                .p_8()
                .pt_12()
                .gap_4()
                .child("连接已中断，请复制未发送的草稿后重新打开工作台。")
                .child(
                    v_flex()
                        .id("recovery")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .gap_3()
                        .children(self.drafts.values().enumerate().map(|(i, d)| {
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().min_w_0().child(d.clone()))
                                .child(
                                    Clipboard::new(("recover", i))
                                        .value(d.clone())
                                        .accessibility_label("复制草稿"),
                                )
                        })),
                )
                .child(
                    Button::new("retire")
                        .label("关闭")
                        .on_click(|_, _, cx| cx.quit()),
                );
        }
        let narrow = w.viewport_size().width < px(820.);
        let side = !narrow && !self.collapsed;
        let status = if self.notice.is_empty() {
            self.client.status.clone()
        } else {
            self.notice.clone()
        };
        let main = v_flex()
            .h_full()
            .min_w_0()
            .flex_1()
            .child(self.header(side, narrow, cx));
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        let main = main.when(self.window_capture_active(), |v| {
            v.child(
                h_flex()
                    .px_5()
                    .gap_2()
                    .child(muted("固定窗口采集或授权中 · 最长 30 分钟", cx))
                    .child(
                        Button::new("stop-window-capture")
                            .small()
                            .label("停止采集")
                            .on_click(cx.listener(|this, _, _, cx| this.stop_window_capture(cx))),
                    ),
            )
        });
        let main = main
            .when(!matches!(self.panel, Panel::None | Panel::Models), |v| {
                v.child(self.manage(w, cx))
            })
            .when(self.busy() && !self.sending(), |v| {
                v.child(
                    h_flex()
                        .px_5()
                        .gap_2()
                        .child(muted(
                            if self.linked() {
                                "正在处理请求"
                            } else {
                                "其他对话正在生成"
                            },
                            cx,
                        ))
                        .when(self.local.is_some(), |r| {
                            r.child(
                                Button::new("stop-other")
                                    .small()
                                    .label("停止全部生成")
                                    .on_click(cx.listener(|s, _, _, cx| s.stop(cx))),
                            )
                        }),
                )
            })
            .when(!status.is_empty(), |v| {
                v.child(
                    muted(status, cx)
                        .mx_5()
                        .py_2()
                        .px_3()
                        .bg(t.accent)
                        .rounded(px(9.)),
                )
            })
            .when_else(
                self.page == Page::Chat,
                |v| {
                    v.when_else(
                        self.panel == Panel::Models,
                        |v| v.child(self.model_picker(narrow, cx)),
                        |v| v.child(self.chat(narrow, w, cx)),
                    )
                },
                |v| {
                    v.child(
                        div()
                            .id(if self.client.reader.is_some() {
                                "reader"
                            } else {
                                match self.page {
                                    #[cfg(feature = "native-runtime")]
                                    Page::Meetings if self.studio.minutes_setup.preparing() => {
                                        "minutes-preparation-scroll"
                                    }
                                    Page::Meetings => "meeting-scroll",
                                    Page::Web => "web-scroll",
                                    Page::Tasks => "tasks-scroll",
                                    #[cfg(feature = "native-runtime")]
                                    Page::Resources
                                        if self.studio.tool_settings
                                            && self.studio.tools.hub.is_some() =>
                                    {
                                        if self.studio.tools.hub.as_ref().is_some_and(|h| h.skill) {
                                            "settings-skills-scroll"
                                        } else {
                                            "settings-hub-scroll"
                                        }
                                    }
                                    #[cfg(feature = "native-runtime")]
                                    Page::Resources if self.studio.tool_settings => {
                                        "settings-tools-scroll"
                                    }
                                    Page::Resources => "resources-scroll",
                                    Page::Library => "library-scroll",
                                    #[cfg(feature = "native-runtime")]
                                    Page::Settings if self.host.pair_settings => {
                                        "extension-settings-scroll"
                                    }
                                    #[cfg(feature = "native-runtime")]
                                    Page::Settings if self.studio.general_settings => {
                                        "settings-general-scroll"
                                    }
                                    #[cfg(feature = "native-runtime")]
                                    Page::Settings if self.host.chat_setup.is_some() => {
                                        "extension-chat-scroll"
                                    }
                                    _ => "settings-scroll",
                                }
                            })
                            .test_support()
                            .overflow_y_scroll()
                            .flex_1()
                            .min_h_0()
                            .when(self.page == Page::Settings, |d| {
                                d.child(self.settings_view(cx))
                            })
                            .when(self.page == Page::Library, |d| {
                                let area = v_flex().max_w(px(672.)).mx_auto().p_5().gap_3();
                                #[cfg(feature = "native-runtime")]
                                if self.local.is_some() {
                                    return d.child(self.template_view(area, cx));
                                }
                                d.child(self.prompt_view(area, cx))
                            })
                            .when(
                                matches!(self.page, Page::Meetings | Page::Web | Page::Tasks)
                                    || (self.page == Page::Resources && self.local.is_some()),
                                |d| d.child(self.studio_view(narrow, cx)),
                            )
                            .when(self.page == Page::Resources && self.linked(), |d| {
                                d.child(self.resource_view(cx))
                            }),
                    )
                },
            );
        let frame = h_flex()
            .relative()
            .size_full()
            .bg(t.background)
            .text_color(t.foreground)
            .on_action(cx.listener(|s, _: &NewChat, w, cx| s.fresh(w, cx)))
            .on_action(cx.listener(|s, _: &FindChat, w, cx| s.find(w, cx)))
            .on_action(cx.listener(|s, _: &Preferences, w, cx| s.page(Page::Settings, w, cx)))
            .on_action(cx.listener(|s, _: &ToggleSidebar, w, cx| s.toggle(w, cx)));
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        let frame = frame.on_action(cx.listener(|s, _: &CloseWorkspace, w, cx| {
            if s.request_window_close(w, cx) {
                w.remove_window();
            }
        }));
        frame
            .when(side, |r| r.child(self.sidebar(false, cx)))
            .child(main)
            .when(self.drawer && !side, |r| {
                r.child(
                    div()
                        .id("shade")
                        .absolute()
                        .inset_0()
                        .bg(black().opacity(0.25))
                        .occlude()
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.drawer = false;
                            cx.notify()
                        })),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .h_full()
                        .occlude()
                        .child(self.sidebar(true, cx)),
                )
            })
    }
}

impl Workspace {
    #[cfg(feature = "native-runtime")]
    fn extension_chat_setup(&self, requested: inference::Provider, cx: &Context<Self>) -> Div {
        let switch = requested != self.connection_state.provider;
        let remote = requested != inference::Provider::Local;
        let hint = if switch {
            "切换会清空当前连接表单，停止使用原模型并撤销原授权。"
        } else if remote {
            "核对服务地址和密钥，确认联网后获取或填写模型。启用后再单独授权扩展。"
        } else {
            "填写本机地址，获取或填写模型并保存。扩展会使用此连接。"
        };
        studio::box_view(cx)
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Chrome 扩展 · {}", requested.label())),
                    )
                    .when(switch, |row| {
                        row.child(
                            Button::new("extension-select-provider")
                                .small()
                                .primary()
                                .label(format!("切换到 {}", requested.label()))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.select_provider(requested, w, cx)
                                })),
                        )
                    })
                    .when(!switch && self.connection_state.remote.is_some(), |row| {
                        row.child(
                            Button::new("extension-model-access")
                                .small()
                                .label("查看扩展授权")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.host.pair_settings = true;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("extension-close-setup")
                            .small()
                            .ghost()
                            .label("关闭提示")
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.host.chat_setup = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(muted(hint, cx))
    }

    fn provider_selector(&self, cx: &Context<Self>) -> Div {
        let current = self.connection_state.provider;
        v_flex().gap_2().child(h_flex().gap_1().flex_wrap().children(inference::Provider::ALL.into_iter().enumerate().map(|(i,provider)|{
            Button::new(("provider",i)).small().label(provider.label()).when_else(current==provider,|b|b.primary(),|b|b.ghost())
                .on_click(cx.listener(move|s,_,w,cx|s.select_provider(provider,w,cx)))
        }))).child(muted(match current {
            inference::Provider::Local=>"oMLX、Ollama 等本机服务。仅允许回环地址。",
            inference::Provider::OpenAi=>"适用于 OpenAI Chat Completions、DeepSeek 等兼容接口。请使用 HTTPS 公网域名。",
            _=>"使用服务的原生协议。请使用 HTTPS 公网域名，联网授权仅本次运行有效。"
        },cx))
    }
    #[cfg(not(feature = "native-runtime"))]
    fn saved_connections(&self, cx: &Context<Self>) -> Div {
        muted("密钥只在本次运行中使用，退出后需要重新填写。", cx)
    }
    #[cfg(feature = "native-runtime")]
    fn saved_connections(&self, cx: &Context<Self>) -> Div {
        let book = &self.host.book;
        let mut panel = v_flex()
            .gap_2()
            .child(muted(
                "密钥默认仅本次使用。加密保存在本机后，可手动载入。",
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("model-book")
                            .small()
                            .label(if book.busy {
                                "正在更新…"
                            } else if book.loaded {
                                "收起已存连接"
                            } else {
                                "载入本机连接"
                            })
                            .disabled(book.busy)
                            .on_click(cx.listener(|s, _, w, cx| s.model_book_list(w, cx))),
                    )
                    .child(
                        Button::new("model-save")
                            .small()
                            .label("加密保存此连接")
                            .disabled(book.busy || self.key.read(cx).value().is_empty())
                            .on_click(cx.listener(|s, _, w, cx| s.model_book_change(None, w, cx))),
                    ),
            );
        if book.loaded {
            for (idx, label) in book.labels.iter().enumerate() {
                let fill = label.clone();
                let remove = label.clone();
                panel = panel.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(muted(label.summary(), cx).flex_1().min_w_0())
                        .child(
                            Button::new(("model-fill", idx))
                                .small()
                                .disabled(book.busy)
                                .label("填入")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.model_book_fill(fill.clone(), w, cx)
                                })),
                        )
                        .child(
                            Button::new(("model-remove", idx))
                                .small()
                                .ghost()
                                .disabled(book.busy)
                                .label("删除")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.model_book_change(Some(remove.clone()), w, cx)
                                })),
                        ),
                );
            }
        }
        panel
    }
    fn remote_confirmation(&self, cx: &Context<Self>) -> Div {
        let approved = self.approved(cx);
        v_flex().bg(cx.theme().muted).p_3().gap_2().rounded(px(10.))
          .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{}   {}",self.connection_state.provider.label(),self.base.read(cx).value())))
          .child(muted("此服务将收到 API 密钥。发送对话会附带历史上下文。生成纪要、分析页面或拆解目标会提交所选内容。请核对域名和信息范围。",cx))
          .child(h_flex().child(Button::new("authorize-model").small().label(if approved{"撤销授权并停止请求"}else{"确认本次运行可连接此地址"})
            .on_click(cx.listener(|s,_,w,cx|s.toggle_approval(w,cx)))))
    }
}
