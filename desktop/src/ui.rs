use super::*;
pub(crate) mod clipboard;
#[cfg(feature = "native-runtime")]
mod editor_files;
pub(super) mod history;
pub(super) mod history_view;
#[cfg(feature = "native-runtime")]
mod message_actions;
use clipboard::Clipboard;
#[cfg(all(target_os = "macos", feature = "native-runtime"))]
pub(crate) mod app_turn;
#[cfg(feature = "native-runtime")]
pub(crate) mod composer_projects;
#[cfg(feature = "native-runtime")]
pub(crate) mod delivery;
#[cfg(all(target_os = "macos", feature = "native-runtime"))]
mod desktop;
#[cfg(feature = "native-runtime")]
pub(crate) mod evidence_drawer;
#[cfg(feature = "native-runtime")]
mod general;
#[cfg(feature = "native-runtime")]
pub(crate) mod goals;
#[cfg(feature = "native-runtime")]
pub(crate) mod host;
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
#[cfg(all(test, feature = "native-runtime"))]
mod phase3a_tests;
#[cfg(feature = "native-runtime")]
pub(crate) mod recycle;
mod retry;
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
#[cfg(feature = "native-runtime")]
pub(crate) use web_turn::COMPOSER_MODES;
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
    h_flex,
    input::{Input, Textarea},
    message_scroller::MessageScroller,
    switch::Switch,
    text::TextView,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;

/// WCAG 2.2 AA interactive control border (`DESIGN.md` SC 1.4.11 >= 3.0:1).
pub(crate) fn border_control(dark: bool) -> Hsla {
    Hsla::from(rgb(if dark { 0x6b7085 } else { 0x8b8980 }))
}

/// WCAG 2.2 AA elevated surface (`DESIGN.md` popovers / drawers / cards).
#[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
pub(crate) fn surface_elevated(dark: bool) -> Hsla {
    Hsla::from(rgb(if dark { 0x222530 } else { 0xffffff }))
}

/// WCAG 2.2 AA semantic status colors (`DESIGN.md`, always paired with icons + labels).
#[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
pub(crate) fn semantic_success(dark: bool) -> Hsla {
    Hsla::from(rgb(if dark { 0x4ade80 } else { 0x157347 }))
}

#[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
pub(crate) fn semantic_warning(dark: bool) -> Hsla {
    Hsla::from(rgb(if dark { 0xfbbf24 } else { 0x9a5b00 }))
}

#[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
pub(crate) fn semantic_danger(dark: bool) -> Hsla {
    Hsla::from(rgb(if dark { 0xfb7185 } else { 0xc81e3a }))
}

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
        t.background = tone(0xffffff, 0x131418);
        t.foreground = tone(0x181920, 0xf2f3f7);
        t.muted = tone(0xf4f3ee, 0x1a1c23);
        t.muted_foreground = tone(0x565968, 0x9fa4b6);
        t.secondary = tone(0xffffff, 0x222530);
        t.secondary_foreground = tone(0x4e5160, 0xa8acbd);
        t.popover = tone(0xffffff, 0x222530);
        t.border = tone(0xe6e4dd, 0x2b2e3a);
        t.accent = tone(0xeef0ff, 0x282a45);
        t.primary = tone(0x4338ca, 0x8c95ff);
        t.ring = tone(0x4f46e5, 0x8c95ff);
        t.button_primary = tone(0x4f46e5, 0x98a0ff);
        t.button_primary_foreground = tone(0xffffff, 0x111226);
        t.button_primary_hover = tone(0x4338ca, 0xa8afff);
        t.button_primary_active = tone(0x3730a3, 0x8c95ff);
        t.danger = tone(0xc81e3a, 0xfb7185);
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
#[cfg(feature = "native-runtime")]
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
/// Map a local pointer click `(local_x, local_y)` inside a rendered `ObjectFit::Contain`
/// takeover viewport box `(box_w, box_h)` into exact isolated Chrome CSS viewport coordinates
/// `(x, y)` (`R6-P1-01`). Returns `None` when the pointer lands inside the letterbox margin
/// or when dimensions are non-positive, ensuring letterbox clicks dispatch ZERO CDP inputs!
#[cfg(feature = "native-runtime")]
pub(crate) fn map_takeover_viewport_click(
    local_x: f32,
    local_y: f32,
    box_w: f32,
    box_h: f32,
    vp_w: u32,
    vp_h: u32,
) -> Option<(f64, f64)> {
    if !local_x.is_finite()
        || !local_y.is_finite()
        || !box_w.is_finite()
        || !box_h.is_finite()
        || box_w <= 0.0
        || box_h <= 0.0
        || vp_w == 0
        || vp_h == 0
    {
        return None;
    }
    let vw = vp_w as f64;
    let vh = vp_h as f64;
    let bw = f64::from(box_w);
    let bh = f64::from(box_h);
    let scale = (bw / vw).min(bh / vh);
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let disp_w = vw * scale;
    let disp_h = vh * scale;
    let offset_x = (bw - disp_w) * 0.5;
    let offset_y = (bh - disp_h) * 0.5;
    let lx = f64::from(local_x);
    let ly = f64::from(local_y);
    if lx < offset_x || lx >= offset_x + disp_w || ly < offset_y || ly >= offset_y + disp_h {
        return None;
    }
    let x = ((lx - offset_x) / scale).clamp(0.0, vw - 1.0);
    let y = ((ly - offset_y) / scale).clamp(0.0, vh - 1.0);
    Some((x, y))
}

const STARTERS: [(&str, &str, &str, u32); 6] = [
    (
        "clipboard-list",
        "整理会议",
        "请把以下会议记录整理成结论、待办、负责人和截止日期。没有明确的信息请标为待确认。\n\n",
        0x4f46e5,
    ),
    (
        "globe",
        "查公开资料",
        "请帮我检索今天最新的公开资料，提炼核心要点并附上可核验的脱敏来源链接与时间依据：\n\n",
        0x157347,
    ),
    (
        "layers",
        "总结已登录页面",
        "请总结我当前已打开页面的核心信息、关键数字与待确认事项。\n\n",
        0x9a5b00,
    ),
    (
        "pen-line",
        "润色文案",
        "请将下面的文字改得简洁、自然，保留原意和事实。先给出改写稿，再列出关键改动。\n\n",
        0x168577,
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
        #[cfg(feature = "native-runtime")]
        if self.panel == Panel::Trash {
            return "回收站".into();
        }
        match self.page {
            Page::Meetings => return "会议".into(),
            Page::Tasks => return "运行中任务与交付".into(),
            Page::Settings => return "设置".into(),
            #[cfg(feature = "native-runtime")]
            Page::Resources if self.studio.tool_settings => return "设置".into(),
            #[cfg(feature = "native-runtime")]
            Page::Resources if self.dedicated_agent() => return self.agent_title(),
            Page::Resources => return "能力".into(),
            Page::Library => return format!("能力 · {}", self.library_title()),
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
    fn medium_drawer_auto_collapsed(&self, w: &Window) -> bool {
        let width = w.viewport_size().width;
        if width < px(820.) || width >= px(1120.) {
            return false;
        }
        #[cfg(feature = "native-runtime")]
        {
            self.page == Page::Chat
                && self.panel != Panel::Models
                && self
                    .evidence_drawer_task_view()
                    .is_some_and(|v| self.should_show_evidence_drawer(Some(&v)))
        }
        #[cfg(not(feature = "native-runtime"))]
        {
            false
        }
    }
    fn toggle(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let hiding = if w.viewport_size().width < px(820.)
            || self.medium_drawer_auto_collapsed(w)
            || (self.collapsed && self.drawer)
        {
            self.drawer = !self.drawer;
            !self.drawer
        } else {
            self.collapsed = !self.collapsed;
            self.drawer = false;
            self.collapsed
        };
        // Restore focus to a mounted control whenever Ctrl/Cmd+B hides the sidebar (`P2-04`).
        if hiding && self.search.focus_handle(cx).is_focused(w) {
            if self.page == Page::Chat && !self.archived {
                self.input.update(cx, |i, cx| i.focus(w, cx));
            } else {
                w.focus(&self.focus_handle, cx);
            }
        }
        cx.notify()
    }
    fn find(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.collapsed = false;
        self.drawer = w.viewport_size().width < px(820.) || self.medium_drawer_auto_collapsed(w);
        self.search.update(cx, |i, cx| i.focus(w, cx));
        cx.notify()
    }
    #[cfg(feature = "native-runtime")]
    fn current_cruise_review(&self) -> Option<(uuid::Uuid, crate::host::cruise::Tier)> {
        self.host
            .cruise
            .review()
            .filter(|(id, _)| self.cruise_review_is_current(*id))
    }
    pub(crate) fn live_status_counts(&self) -> (usize, usize) {
        #[cfg(feature = "native-runtime")]
        {
            // Chrome and tool requests can coexist with per-turn confirmations.
            let pending = self.host.pending_confirmations(None).len()
                + usize::from(self.current_cruise_review().is_some())
                + usize::from(self.tool_approval_pending());
            // Exact ticket-to-task deduplication (`P2-07`, `P2-C`): count every active
            // coordinator task once, plus any independent SQLite turn NOT already backed
            // by an active coordinator task, plus running studio jobs.
            let coord_active = self.host.coordinator.active_task_count();
            let independent_runs = self.local.as_ref().map_or_else(
                || usize::from(self.busy()),
                |db| {
                    db.active_ticket_threads()
                        .into_iter()
                        .filter(|(ticket, _)| {
                            self.host
                                .coordinator_task_id_for_ticket(*ticket)
                                .and_then(|tid| self.host.coordinator.task_view(tid))
                                .is_none_or(|v| !v.status.is_active())
                        })
                        .count()
                },
            );
            let running = coord_active + independent_runs + self.studio.runtime.running().len();
            (pending, running)
        }
        #[cfg(not(feature = "native-runtime"))]
        {
            (0, usize::from(self.busy()))
        }
    }
    fn activate_live_status(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "native-runtime")]
        {
            let pending = self.host.pending_confirmations(None);
            if let Some(first) = pending.first() {
                let target = pending
                    .iter()
                    .find(|item| self.desktop_confirmation_thread() == Some(item.thread.as_str()))
                    .unwrap_or(first);
                self.open_confirmation_origin(&target.confirmation_id, w, cx);
                return;
            }
            if self.current_cruise_review().is_some() {
                // The card is pinned above the current page, even over a draft editor.
                // Uncover it without switching threads or navigating to the task list.
                self.drawer = false;
                w.focus(&self.focus_handle, cx);
                cx.notify();
                return;
            }
            if self.tool_approval_pending() {
                // Re-entering Resources from the ACP settings tab would revoke
                // its own review ticket and close a retained conversation.
                if self.page != Page::Resources {
                    self.page(Page::Resources, w, cx);
                }
                if self.page == Page::Resources {
                    self.drawer = false;
                    self.studio.tools.hub = None;
                    self.studio.tools.show = true;
                    w.focus(&self.focus_handle, cx);
                    cx.notify();
                }
                return;
            }
            // Prioritize genuinely active, uncertain, or takeover tasks over historical
            // evidence (`P2-A`): check the selected thread ONLY if it has a live/uncertain
            // task, otherwise jump to `latest_active_task()` FIRST.
            if let Some(view) = self
                .selected_thread_task_view()
                .filter(|v| v.status.is_active() || v.outcome_unknown || v.takeover_view_open)
            {
                if self.archived {
                    self.archived = false;
                    self.refresh(cx);
                }
                self.close_panel();
                self.page(Page::Chat, w, cx);
                self.open_evidence_drawer_for(&view, cx);
                return;
            }
            if let Some(active) = self.host.coordinator.latest_active_task() {
                if self.archived {
                    self.archived = false;
                    self.refresh(cx);
                }
                self.close_panel();
                if let Some(row_id) = self
                    .rows
                    .iter()
                    .find(|r| r.public_id == active.thread_id)
                    .map(|r| r.id.to_string())
                {
                    self.choose(&row_id, w, cx);
                    if self
                        .local
                        .as_ref()
                        .and_then(|db| db.selected_public_id_cached())
                        != Some(active.thread_id.as_str())
                    {
                        cx.notify();
                        return;
                    }
                    self.page(Page::Chat, w, cx);
                    self.open_evidence_drawer_for(&active, cx);
                    return;
                }
                if self.local.is_some() {
                    self.page(Page::Tasks, w, cx);
                    return;
                }
            }
            // Prioritize independent running SQLite turns or running Studio jobs BEFORE
            // falling back to historical evidence (`P2-02`)!
            // A browser task with live evidence has its own destination above.
            // For concurrent desktop work, selecting the first chat can silently
            // focus the very same chat and hide all the other runs.
            if self.local.is_some() && self.live_status_counts().1 > 1 {
                self.page(Page::Tasks, w, cx);
                return;
            }
            if let Some(active_row_id) = self.local.as_ref().and_then(|db| {
                db.active_ticket_threads()
                    .into_iter()
                    .next()
                    .map(|(_, row)| row)
            }) {
                if self.page == Page::Chat
                    && self
                        .local
                        .as_ref()
                        .is_some_and(|db| db.selected == active_row_id)
                {
                    self.page(Page::Tasks, w, cx);
                    return;
                }
                if self.archived {
                    self.archived = false;
                    self.refresh(cx);
                }
                self.close_panel();
                let row_str = active_row_id.to_string();
                self.choose(&row_str, w, cx);
                if self
                    .local
                    .as_ref()
                    .is_some_and(|db| db.selected == active_row_id)
                {
                    self.page(Page::Chat, w, cx);
                }
                cx.notify();
                return;
            }
            if !self.studio.runtime.running().is_empty() && self.local.is_some() {
                self.page(Page::Tasks, w, cx);
                return;
            }
            let (first, more) = {
                let mut paused = self.studio.schedules.paused();
                (paused.next().map(|r| r.plan), paused.next().is_some())
            };
            if let Some(plan) = first {
                self.close_panel();
                self.page(Page::Tasks, w, cx);
                if !more && self.page == Page::Tasks {
                    self.open_plan(plan, w, cx);
                }
                return;
            }
            if let Some(view) = self.evidence_drawer_task_view() {
                if self.archived {
                    self.archived = false;
                    self.refresh(cx);
                }
                self.close_panel();
                self.page(Page::Chat, w, cx);
                self.open_evidence_drawer_for(&view, cx);
                return;
            }
            if self.local.is_some() {
                self.page(Page::Tasks, w, cx);
                return;
            }
        }
        self.page(Page::Chat, w, cx);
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
        let selected = match p {
            #[cfg(feature = "native-runtime")]
            Page::Resources | Page::Chat if self.dedicated_agent() => p == Page::Chat,
            Page::Resources => {
                #[cfg(feature = "native-runtime")]
                let is_tool_settings = self.page == Page::Resources && self.studio.tool_settings;
                #[cfg(not(feature = "native-runtime"))]
                let is_tool_settings = false;
                matches!(self.page, Page::Resources | Page::Library) && !is_tool_settings
            }
            Page::Settings => {
                #[cfg(feature = "native-runtime")]
                let is_tool_settings = self.page == Page::Resources && self.studio.tool_settings;
                #[cfg(not(feature = "native-runtime"))]
                let is_tool_settings = false;
                self.page == Page::Settings || is_tool_settings
            }
            _ => self.page == p,
        };
        Button::new(id)
            .ghost()
            .w_full()
            .justify_start()
            .h(px(34.))
            .px_3()
            .gap_2p5()
            .rounded(px(10.))
            .accessibility_label(label)
            .text_color(if selected {
                t.primary
            } else {
                t.secondary_foreground
            })
            .when(selected, |d| d.bg(t.accent).font_weight(FontWeight::MEDIUM))
            .child(icon(name))
            .child(label)
            .on_click(cx.listener(move |s, _, w, cx| {
                s.page(p, w, cx);
                // Saved ACP chats share Page::Resources with the tools list.
                // The sidebar's 能力 action must return to the list, including
                // when the user came back via the main chat.
                #[cfg(feature = "native-runtime")]
                if p == Page::Resources && s.dedicated_agent() {
                    s.open_tool_mode(crate::execution::Mode::Agent, w, cx);
                }
            }))
    }
    fn history_row(
        &self,
        item: &history_view::Item,
        selection: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (id, i) = match item {
            history_view::Item::Heading(heading) => return heading.render(cx),
            history_view::Item::More => {
                return muted("更多结果请用搜索查找", cx).p_3().into_any_element();
            }
            history_view::Item::Chat(id, i) => (id.clone(), *i),
        };
        let (title, pinned, interrupted, hit) = if self.linked() {
            let Some(r) = self.client.threads.get(i).filter(|r| r.id == id) else {
                return div().into_any_element();
            };
            (r.title.clone(), false, false, None)
        } else {
            let Some(r) = self.rows.get(i).filter(|r| r.id.to_string() == id) else {
                return div().into_any_element();
            };
            let title = r.title.clone();
            #[cfg(feature = "native-runtime")]
            let title = match r.acp_name.as_deref() {
                Some(name) => format!("{name} · {title}"),
                None => title,
            };
            (title, r.pinned, r.interrupted, r.hit.as_ref())
        };
        let in_conversation = self.page == Page::Chat;
        #[cfg(feature = "native-runtime")]
        let in_conversation = in_conversation || self.dedicated_agent();
        let selected = in_conversation && id == selection;
        let label = if interrupted {
            format!("{title} · 上次生成意外中断，打开查看或重试")
        } else {
            title.clone()
        };
        let label = if let Some(hit) = hit {
            format!("{label}\n{}", hit.excerpt)
        } else {
            label
        };
        let hit_line = hit.map(|m| m.line);
        let query = self.history_query(cx);
        Button::new(SharedString::from(format!("thread-{id}")))
            .ghost()
            .w_full()
            .justify_start()
            .h(px(if hit.is_some() { 54. } else { 34. }))
            .flex_none()
            .px_3()
            .gap_1p5()
            .rounded(px(10.))
            .tooltip(label.clone())
            .accessibility_label(label)
            .text_color(if selected {
                t.primary
            } else {
                t.secondary_foreground
            })
            .when(selected, |d| d.bg(t.accent).font_weight(FontWeight::MEDIUM))
            .when(pinned, |v| {
                v.child(icon("pin").size(px(13.)).text_color(t.muted_foreground))
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id(SharedString::from(format!("thread-title-{id}")))
                            .w_full()
                            .truncate()
                            .child(title),
                    )
                    .when_some(hit, |col, hit| {
                        col.child(
                            div()
                                .id(SharedString::from(format!("thread-hit-{id}")))
                                .test_support()
                                .w_full()
                                .truncate()
                                .text_color(t.muted_foreground)
                                .text_size(px(12.))
                                .child(history::marked_excerpt(hit, cx)),
                        )
                    }),
            )
            .when(interrupted, |v| {
                v.child(muted("已中断", cx).flex_none().text_size(px(11.5)))
            })
            .on_click(cx.listener(move |s, _, w, cx| {
                if s.history_query(cx) != query {
                    return;
                }
                s.choose(&id, w, cx);
                #[cfg(feature = "native-runtime")]
                if hit_line.is_none() && s.id() == id {
                    s.open_saved_agent_thread(w, cx);
                }
                if let Some(line) = hit_line
                    && s.id() == id
                    && s.page == Page::Chat
                    && s.notice.is_empty()
                {
                    s.start_history_find(line, cx);
                }
            }))
            .into_any_element()
    }

    fn sidebar(&self, narrow: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let pending = self.history_query_pending(cx);
        let selection = self.id();
        let rows = if pending {
            vec![]
        } else {
            let rows = self.history_items(cx);
            self.scroll_history_to_selection(&rows, &selection);
            rows
        };
        let entries = if pending {
            v_flex()
                .flex_1()
                .px_3()
                .pt_5()
                .child(muted(
                    if self.debounce.is_some() {
                        "正在查找对话…"
                    } else {
                        "未能读取对话，请重试"
                    },
                    cx,
                ))
                .into_any_element()
        } else if rows.len() > history_view::VIRTUALIZE_AFTER {
            // UniformList measures the first row. Give headings and chats the
            // same outer height and leave space for body hits during search.
            let height = if self.rows.iter().any(|r| r.hit.is_some()) {
                56.
            } else {
                36.
            };
            uniform_list(
                "history-virtual",
                rows.len(),
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|i| {
                            div()
                                .w_full()
                                .h(px(height))
                                .child(s.history_row(&rows[i], &selection, cx))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.history_view.long_scroll)
            .w_full()
            .flex_1()
            .min_h_0()
            .into_any_element()
        } else {
            let mut entries = v_flex()
                .id("history")
                .overflow_y_scroll()
                .track_scroll(&self.history_view.scroll)
                .flex_1()
                .min_h_0()
                .gap_0p5();
            if rows.is_empty() {
                entries = entries.child(
                    v_flex()
                        .px_3()
                        .pt_5()
                        .gap_2()
                        .child(muted(
                            history::empty_message(self.archived, &self.history_query(cx)),
                            cx,
                        ))
                        .when(
                            !self.archived
                                && store::ThreadLookup::list_query(&self.history_query(cx))
                                    .is_empty(),
                            |v| v.child(muted("发送第一条消息后在这里查看", cx).text_size(px(12.))),
                        ),
                );
            }

            for item in &rows {
                entries = entries.child(self.history_row(item, &selection, cx));
            }
            entries.into_any_element()
        };
        let dark = t.is_dark();
        let (pending_approvals, running_tasks) = self.live_status_counts();
        #[cfg(feature = "native-runtime")]
        let chrome_connected = !self.host.peers.is_empty();
        #[cfg(not(feature = "native-runtime"))]
        let chrome_connected = self.linked();
        let live_total = pending_approvals + running_tasks;
        #[cfg(feature = "native-runtime")]
        let paused = self.studio.schedules.paused().count();
        #[cfg(not(feature = "native-runtime"))]
        let paused = 0usize;
        let live_label = if pending_approvals > 0 {
            format!("待审批 {pending_approvals}")
        } else if running_tasks > 0 {
            format!("运行中任务 {running_tasks}")
        } else if paused > 0 {
            format!("预约已暂停 {paused}")
        } else {
            "运行中/待审批  0".into()
        };
        let live_color = if pending_approvals > 0 {
            semantic_warning(dark)
        } else if running_tasks > 0 {
            t.primary
        } else {
            t.secondary_foreground
        };
        let capability_target =
            if self.linked() || (self.local.is_some() && cfg!(feature = "native-runtime")) {
                Page::Resources
            } else {
                Page::Library
            };
        v_flex()
            .id("workspace-sidebar")
            .test_support()
            .flex_none()
            .h_full()
            .w(if narrow { px(264.) } else { px(248.) })
            .bg(t.muted)
            .border_r_1()
            .border_color(t.border)
            .px_3()
            .pb_2p5()
            .text_size(px(13.5))
            .child(
                h_flex()
                    .h(px(44.))
                    .flex_none()
                    .justify_between()
                    .items_center()
                    .when(!cfg!(windows), |v| {
                        v.window_control_area(WindowControlArea::Drag)
                    })
                    .child(
                        h_flex()
                            .pl_1()
                            .gap_2()
                            .items_center()
                            .child(img(self.cat.clone()).size(px(24.)))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::BOLD)
                                    .child("CMspark"),
                            ),
                    )
                    .map(|row| {
                        #[cfg(feature = "native-runtime")]
                        let row = row.when(self.local.is_some(), |row| {
                            row.child(
                                Button::new("sidebar-quick-chat")
                                    .small()
                                    .ghost()
                                    .label("快速对话")
                                    .tooltip("打开或聚焦 Mini，保留当前对话")
                                    .disabled(self.studio.quitting || self.studio.migration.busy())
                                    .on_click(
                                        cx.listener(|s, _, _, cx| crate::mini::chat::open(s, cx)),
                                    ),
                            )
                        });
                        row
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
                Button::new("new")
                    .primary()
                    .w_full()
                    .justify_start()
                    .h(px(36.))
                    .px_3()
                    .gap_2()
                    .rounded(px(10.))
                    .accessibility_label(HOME)
                    .child(icon("square-pen").size(px(15.)))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(HOME))
                    .child(
                        div()
                            .text_size(px(11.5))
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
                    .mx_0p5()
                    .my_2()
                    .px_2()
                    .gap_1()
                    .bg(t.background)
                    .border_1()
                    .border_color(border_control(dark))
                    .h(px(34.))
                    .rounded(px(10.))
                    .child(icon("search").size(px(14.)).text_color(t.muted_foreground))
                    .child(
                        div().min_w_0().flex_1().child(
                            Input::new(&self.search)
                                .appearance(false)
                                .cleanable(true)
                                .small(),
                        ),
                    ),
            )
            .child(self.side_action("nav-chat", "message-square", "对话", Page::Chat, cx))
            .when(
                self.local.is_some()
                    && cfg!(feature = "native-runtime")
                    && !self.hide_meetings_sidebar,
                |v| v.child(self.side_action("meetings", "mic", "会议", Page::Meetings, cx)),
            )
            .child(self.side_action("resources", "layers", "能力", capability_target, cx))
            .child(div().mx_1().mt_2().h_px().bg(t.border))
            .when(self.local.is_some() && !self.archived, |v| {
                v.child(self.history_modes(cx))
            })
            .child(entries)
            .child(div().mx_1().my_1p5().h_px().bg(t.border))
            .child(
                Button::new("sidebar-live-status")
                    .ghost()
                    .w_full()
                    .justify_start()
                    .h(px(34.))
                    .px_2p5()
                    .gap_2()
                    .rounded(px(10.))
                    .accessibility_label(live_label.clone())
                    .when(live_total > 0, |row| {
                        row.border_1()
                            .border_color(if pending_approvals > 0 {
                                semantic_warning(dark)
                            } else {
                                t.primary
                            })
                            .bg(t.background)
                    })
                    .text_color(live_color)
                    .child(
                        icon(if pending_approvals > 0 {
                            "shield"
                        } else {
                            "activity"
                        })
                        .size(px(15.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(if live_total > 0 {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .child(live_label),
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.activate_live_status(w, cx))),
            )
            .child(
                Button::new("sidebar-connection-pill")
                    .ghost()
                    .w_full()
                    .justify_start()
                    .h(px(32.))
                    .px_2p5()
                    .gap_2()
                    .rounded(px(10.))
                    .accessibility_label(if chrome_connected {
                        "Chrome 已连接"
                    } else {
                        "独立模式"
                    })
                    .text_color(t.secondary_foreground)
                    .child(div().size(px(7.)).rounded_full().bg(if chrome_connected {
                        semantic_success(dark)
                    } else {
                        t.muted_foreground
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .child(if chrome_connected {
                                "Chrome 已连接"
                            } else {
                                "独立模式"
                            }),
                    )
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.page(Page::Settings, w, cx);
                        #[cfg(feature = "native-runtime")]
                        {
                            s.host.pair_settings = true;
                        }
                        cx.notify();
                    })),
            )
            .child(
                h_flex()
                    .gap_1()
                    .pt_1()
                    .child(
                        Button::new("archives")
                            .ghost()
                            .flex_1()
                            .justify_start()
                            .h(px(34.))
                            .gap_1p5()
                            .px_2()
                            .rounded(px(10.))
                            .accessibility_label(if self.archived {
                                "返回最近对话"
                            } else {
                                "归档对话"
                            })
                            .text_color(if self.archived {
                                t.primary
                            } else {
                                t.secondary_foreground
                            })
                            .child(
                                icon(if self.archived { "inbox" } else { "archive" }).size(px(15.)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .child(if self.archived { "返回" } else { "归档" }),
                            )
                            .on_click(cx.listener(|s, _, w, cx| s.archive_list(w, cx))),
                    )
                    .when(
                        self.local.is_some() && cfg!(feature = "native-runtime"),
                        |row| {
                            #[cfg(feature = "native-runtime")]
                            let row = row.child(
                                Button::new("recycle-bin")
                                    .ghost()
                                    .px_1()
                                    .h(px(34.))
                                    .text_color(t.secondary_foreground)
                                    .child(div().text_size(px(12.5)).child("回收站"))
                                    .on_click(cx.listener(|s, _, w, cx| s.open_recycle(w, cx))),
                            );
                            row
                        },
                    )
                    .child(
                        Button::new("preferences")
                            .ghost()
                            .flex_1()
                            .justify_start()
                            .h(px(34.))
                            .gap_1p5()
                            .px_2()
                            .rounded(px(10.))
                            .accessibility_label("设置")
                            .when(self.page == Page::Settings, |d| {
                                d.bg(t.accent).text_color(t.primary)
                            })
                            .when(self.page != Page::Settings, |d| {
                                d.text_color(t.secondary_foreground)
                            })
                            .child(icon("settings").size(px(15.)))
                            .child(div().truncate().text_size(px(12.5)).child("设置"))
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Settings, w, cx))),
                    ),
            )
    }
    fn header(&self, side: bool, narrow: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let current = self.active() && self.page == Page::Chat;
        #[cfg(feature = "native-runtime")]
        let current = current && self.panel != Panel::Trash;
        let dark = t.is_dark();
        let (pending_approvals, running_tasks) = self.live_status_counts();
        let live_total = pending_approvals + running_tasks;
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
                    .when(live_total > 0, |r| {
                        r.child(
                            Button::new("header-live-status")
                                .small()
                                .ghost()
                                .rounded(px(9.))
                                .border_1()
                                .border_color(if pending_approvals > 0 {
                                    semantic_warning(dark)
                                } else {
                                    t.primary
                                })
                                .bg(t.background)
                                .text_color(if pending_approvals > 0 {
                                    semantic_warning(dark)
                                } else {
                                    t.primary
                                })
                                .icon(icon(if pending_approvals > 0 {
                                    "shield"
                                } else {
                                    "activity"
                                }))
                                .label(if pending_approvals > 0 {
                                    format!("待审批 {pending_approvals}")
                                } else {
                                    format!("运行中 {running_tasks}")
                                })
                                .on_click(cx.listener(|s, _, w, cx| s.activate_live_status(w, cx))),
                        )
                    })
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
                                .label(if !self.host.peers.is_empty() {
                                    "扩展已连接"
                                } else if self.has_extension_binding() {
                                    "重连扩展"
                                } else if self.host.server.is_some() {
                                    "重新复制配对码"
                                } else {
                                    "配对"
                                })
                                .on_click(cx.listener(|s, _, w, cx| {
                                    if s.host.peers.is_empty() {
                                        s.connect_extension(cx)
                                    } else {
                                        s.page(Page::Settings, w, cx);
                                        s.host.pair_settings = true;
                                    }
                                })),
                        )
                        .when(
                            self.has_extension_binding() && (self.host.peers.is_empty() || !narrow),
                            |row| {
                                row.child(
                                    Button::new("quick-change-extension")
                                        .small()
                                        .label(if narrow {
                                            "新配对"
                                        } else {
                                            "配对新扩展"
                                        })
                                        .on_click(cx.listener(|s, _, w, cx| {
                                            s.begin_extension_change(w, cx)
                                        })),
                                )
                            },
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
                // Pure in-memory selected-thread identity (`R10-P1-04`): zero blocking SQLite
                // reads during GPUI render even while an external connection holds BEGIN EXCLUSIVE.
                #[cfg(feature = "native-runtime")]
                let public = self
                    .local
                    .as_ref()
                    .and_then(|db| db.selected_public_id_cached().map(str::to_owned))
                    .filter(|id| store::valid_thread_id(id));
                #[cfg(not(feature = "native-runtime"))]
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
                            .disabled(self.sending() || self.linked() && self.busy())
                            .label(if self.archived { "恢复" } else { "归档" })
                            .on_click(cx.listener(|s, _, w, cx| s.remove(false, w, cx))),
                    )
                    .when(self.local.is_some(), |b| {
                        b.child(
                            Button::new("delete")
                                .ghost()
                                .label("删除")
                                .disabled(self.sending())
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
                                if clipboard::copy_text(&text, cx) {
                                    s.panel = Panel::None;
                                    s.notice = "已复制对话全文。".into();
                                } else if text.is_empty() {
                                    s.notice = "这段对话还没有可复制的内容。".into();
                                } else {
                                    s.notice = clipboard::RETRY.into();
                                }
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
                #[cfg(feature = "native-runtime")]
                let (question, action) = (
                    if self.archived {
                        "移入回收站？恢复后对话和草稿会回到最近对话。"
                    } else {
                        "移入回收站？对话和草稿可以一起恢复。"
                    },
                    "移入回收站",
                );
                #[cfg(not(feature = "native-runtime"))]
                let (question, action) = ("永久删除这段对话？", "删除");
                bar = bar.flex_wrap().child(question).child(
                    Button::new("confirm")
                        .danger()
                        .disabled(self.sending())
                        .label(action)
                        .on_click(cx.listener(|s, _, w, cx| s.remove(true, w, cx))),
                );
            }
            #[cfg(feature = "native-runtime")]
            Panel::UndoTrash => {
                if let Some(entry) = self.trash.undo.clone() {
                    bar = bar
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("已移入回收站 · {}", entry.title)),
                        )
                        .child(
                            Button::new("undo-trash")
                                .small()
                                .label("撤销删除")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.apply_recycle(&entry, false, w, cx)
                                })),
                        );
                }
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
            .children((0..STARTERS.len()).map(|i| self.starter(i, true, false, cx)))
    }
    fn starter(
        &self,
        i: usize,
        detail: bool,
        compact: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = cx.theme();
        let dark = t.is_dark();
        let (name, title, prompt, color) = STARTERS[i];
        #[cfg(feature = "native-runtime")]
        let title = if !detail && self.local.is_some() && !self.linked() {
            match i {
                0 => "会议记录",
                2 if self.input.read(cx).value().trim().is_empty() => "总结当前页",
                2 => "引用当前页",
                _ => title,
            }
        } else {
            title
        };
        let btn = Button::new(("prompt", i))
            .ghost()
            .when_else(
                compact,
                |b| b.min_h(px(32.)).px_2p5().py_1().gap_1p5().rounded(px(10.)),
                |b| {
                    b.flex_1()
                        .min_w(px(130.))
                        .h_auto()
                        .gap_2p5()
                        .p_3()
                        .rounded(px(14.))
                },
            )
            .justify_start()
            .border_1()
            .border_color(border_control(dark))
            .bg(t.background)
            .accessibility_label(title);
        let btn = if compact {
            btn.child(icon(name).size(px(13.)).text_color(rgb(color)))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
        } else {
            btn.child(badge(name, color, cx))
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
        };
        btn.on_click(cx.listener(move |s, _, w, cx| {
            #[cfg(feature = "native-runtime")]
            if !detail && s.local.is_some() && !s.linked() && !s.archived {
                if s.unread_draft || s.sending() {
                    return;
                }
                match i {
                    0 => s.page(Page::Meetings, w, cx),
                    1 => {
                        s.set_task_mode(crate::host::coordinator::TaskMode::PublicBrowse);
                        s.notice = if !s.host.research_enabled && !s.host.direct_browse_main {
                            "已选择查公开资料。请先开启下方的联网开关，原问题会保留。"
                        } else {
                            "只查询公开资料，不使用你的 Chrome 登录状态。"
                        }
                        .into();
                        s.input.update(cx, |input, cx| input.focus(w, cx));
                    }
                    2 => {
                        if s.input.read(cx).value().is_empty() {
                            s.set_input("请总结当前页。".into(), w, cx);
                            s.draft_later(cx);
                        }
                        s.open_page_review();
                        s.input.update(cx, |input, cx| input.focus(w, cx));
                    }
                    _ => return,
                }
                cx.notify();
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
                        .label(format!("待核对（{}）", self.studio.inbox.total))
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
                    .text_size(px(if narrow { 22. } else { 24. }))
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
                        "把网页上的事交给 CMspark。先选择模型，写好的草稿会为你保留。"
                    } else {
                        "把网页上的事交给 CMspark。查公开资料，处理已登录页面，每一步有据可查，重要操作由你确认。"
                    },
                    cx,
                )
                .id("welcome-promise")
                .test_support()
                .mt_2()
                .max_w(px(560.))
                .text_center()
                .line_height(px(23.))
                .text_size(px(14.5)),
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
            .when(!self.archived, |v| {
                v.child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .when_else(
                            short,
                            |r| r.justify_center().gap_1p5().mt_2p5(),
                            |r| r.gap_3().mt(px(32.)),
                        )
                        .children((0..3).map(|i| self.starter(i, false, short, cx))),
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
    fn row(&self, this: Entity<Workspace>, index: usize, cx: &App) -> impl IntoElement + use<> {
        #[cfg(feature = "native-runtime")]
        let receipt = self.local.as_ref().and_then(|db| {
            let line = db.lines.get(index).filter(|line| !line.user)?;
            self.host
                .public_receipt(db.selected_public_id_cached()?, Some(line.id), None)
        });
        #[cfg(not(feature = "native-runtime"))]
        let receipt: Option<String> = None;
        #[cfg(feature = "native-runtime")]
        let timeline = self.local.as_ref().and_then(|db| {
            let line = db.lines.get(index)?;
            if line.user {
                return None;
            }
            let thread_id = db.selected_public_id_cached()?;
            // Strict per-message task provenance (`P1-02`): only attach evidence explicitly
            // bound to THIS assistant line (or an active ticket currently streaming into THIS
            // exact line ID), never falling back to an earlier turn's task on a newer reply!
            let task_id = self
                .host
                .task_id_for_message(thread_id, line.id)
                .or_else(|| {
                    let active_ticket = db.ticket_for(db.selected)?;
                    (db.run_row_for_ticket(active_ticket) == Some(line.id))
                        .then(|| self.host.coordinator_task_id_for_ticket(active_ticket))
                        .flatten()
                })?;
            let view = self.host.coordinator.task_view(task_id)?;
            if view.thread_id != thread_id
                || view.domain == crate::host::coordinator::TrustDomain::ChatOnly
            {
                return None;
            }
            if !(view.status.is_active()
                || view.outcome_unknown
                || !view.steps.is_empty()
                || !view.evidence.is_empty())
            {
                return None;
            }
            Some(self.inline_tool_timeline(this.clone(), &view, cx))
        });
        #[cfg(not(feature = "native-runtime"))]
        let timeline: Option<AnyElement> = {
            let _ = (this, index);
            None
        };
        v_flex()
            .w_full()
            .gap_1p5()
            .when_some(timeline, |col, strip| col.child(div().px_2().child(strip)))
            .when_some(receipt, |col, status| {
                col.child(muted(status, cx).px_2().text_size(px(12.)))
            })
            .child(self.conversation_line(index, self.line(index), false, cx))
            .map(|column| {
                #[cfg(feature = "native-runtime")]
                if let Some(message) = self.local.as_ref().and_then(|db| db.lines.get(index))
                    && !message.body.is_empty()
                    && message.state != "live"
                {
                    return column.child(
                        h_flex()
                            .gap_1()
                            .px_2()
                            .when_else(message.user, |r| r.justify_end(), |r| r.pl(px(57.)))
                            .child(
                                Clipboard::new(("copy", index))
                                    .with_size(component::Size::Small)
                                    .value(message.body.clone())
                                    .tooltip("复制原文")
                                    .accessibility_label("复制原文"),
                            )
                            .child(self.message_actions(this, index, cx)),
                    );
                }
                column
            })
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
            _ => 15.,
        };
        let inline_copy =
            compact || !cfg!(feature = "native-runtime") || self.local.is_none() || state == "live";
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
            .line_height(px(size * 1.68));
        if user {
            line.justify_end()
                .when(inline_copy, |v| v.child(copy))
                .child(
                    div()
                        .max_w(relative(0.84))
                        .bg(t.accent)
                        .rounded(px(18.))
                        .rounded_br(px(6.))
                        .when_else(compact, |v| v.px_3().py_2(), |v| v.px_4().py_3())
                        .child(history::marked_message(
                            self.history_hit_at(index, compact, cx),
                            body,
                            cx,
                        )),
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
                                .when(inline_copy && !body.is_empty(), |r| r.child(copy)),
                        )
                        .when(!body.is_empty(), |v| {
                            v.child(
                                self.history_hit_at(index, compact, cx)
                                    .and_then(|hit| hit.markdown_view(body, cx))
                                    .unwrap_or_else(|| {
                                        TextView::markdown(("answer", index), body.to_owned())
                                    })
                                    .image_source(move |_| fallback.clone().into())
                                    .link(|_, _| None)
                                    .selectable(true)
                                    .scrollable(false),
                            )
                        })
                        .when(!state.is_empty(), |v| {
                            v.child(muted(
                                if state == "live" {
                                    self.live_progress_label(compact)
                                        .unwrap_or("正在生成…")
                                        .to_string()
                                } else {
                                    state.to_string()
                                },
                                cx,
                            ))
                        }),
                )
        }
    }
    pub(crate) fn live_progress_label(&self, compact: bool) -> Option<&'static str> {
        #[cfg(feature = "native-runtime")]
        {
            self.local
                .as_ref()
                .and_then(|db| {
                    if compact {
                        db.run_ticket_for_public_id(&self.studio.quick.thread)
                            .map(|(tk, _)| tk)
                    } else {
                        db.ticket_for(db.selected)
                    }
                })
                .and_then(|ticket| self.host.research_status.get(&ticket).copied())
        }
        #[cfg(not(feature = "native-runtime"))]
        {
            let _ = compact;
            None
        }
    }
    fn composer(&self, narrow: bool, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let running = self.sending();
        let owner = self.id();
        #[cfg(feature = "native-runtime")]
        let turn = self.local.as_ref().and_then(|db| {
            db.ticket_for(db.selected)
                .map(|ticket| (ticket, db.selected))
        });
        #[cfg(not(feature = "native-runtime"))]
        let turn: Option<(u64, i64)> = None;
        // A new turn can replace the one under a held pointer before mouse-up.
        #[cfg(feature = "native-runtime")]
        let file_version = self
            .local
            .as_ref()
            .and_then(|db| self.studio.edits.files.get(&db.selected))
            .map(|f| f.selection);
        #[cfg(not(feature = "native-runtime"))]
        let file_version: Option<uuid::Uuid> = None;
        let action_key = gpui_kit::hash(&(&owner, running, turn, file_version));
        let focused = self.input.focus_handle(cx).is_focused(w);
        let text = self.input.read(cx).value();
        let unavailable = self.local.is_none() && !self.linked();
        // Derive Send availability, label, and review state strictly from the effective
        // 4-mode route (`R4-P2-03`, `R5-P2-08`): ChatOnly and PublicBrowse never honor a
        // stale Chrome review, and Auto offline veto overrides stale Chrome review.
        #[cfg(feature = "native-runtime")]
        let web = self.web_open()
            && !running
            && matches!(
                self.host.task_mode,
                crate::host::coordinator::TaskMode::Auto
                    | crate::host::coordinator::TaskMode::MyChrome
            )
            && !(self.host.task_mode == crate::host::coordinator::TaskMode::Auto
                && crate::host::research::offline(&text));
        #[cfg(not(feature = "native-runtime"))]
        let web = false;
        #[cfg(feature = "native-runtime")]
        let blocked = web
            && (!self.web_ready().ready()
                || self.dedicated_web_target(&text)
                    && self.web_ready() == crate::host::desktop_web::Ready::Read);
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
            || (!running
                && (blocked
                    || self.unread_draft
                    || self.input.read(cx).is_composing()
                    || self.linked() && self.busy()
                    || (text.trim().is_empty() && file_version.is_none())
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
        let composer = composer.when(web || (self.web_open() && running), |c| {
            c.children(self.web_strip(cx))
        });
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
        let dark = t.is_dark();
        let composer_shell = v_flex()
            .id("composer-shell")
            .test_support()
            .map(|card| {
                #[cfg(feature = "native-runtime")]
                let card = card.when(local_controls, |v| v.children(self.file_tray(cx)));
                card
            })
            .border_1()
            .border_color(border_control(dark))
            .rounded(px(20.))
            .bg(t.background)
            .shadow_sm()
            .p(px(10.))
            .gap_2()
            .child(
                div().id("composer").test_support().px_1().min_w_0().child(
                    Textarea::new(&self.input)
                        .disabled(self.unread_draft || unavailable)
                        .appearance(false)
                        .aria_label("消息"),
                ),
            )
            .map(|card| {
                #[cfg(feature = "native-runtime")]
                let card = card.when(local_controls, |card| {
                    let current_mode = self.host.task_mode;
                    let mut mode_row = h_flex().gap_1().flex_wrap().w_full().items_center();
                    for (id, _, mode, tip) in COMPOSER_MODES {
                        let selected = !web && current_mode == mode;
                        mode_row = mode_row.child(
                            Button::new(id)
                                .xsmall()
                                .rounded(px(10.))
                                .label(mode.label())
                                .tooltip(tip)
                                .when_else(selected, |b| b.primary(), |b| b.ghost())
                                .disabled(running || self.unread_draft)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.set_task_mode(mode);
                                    s.draft_later(cx);
                                    s.notice.clear();
                                    cx.notify();
                                })),
                        );
                    }
                    let background = self.background_web_selected();
                    let explicit = web && self.input.read(cx).value().trim_start().starts_with("在任务窗口");
                    let draft_owner = self.id();
                    mode_row = mode_row.child(
                        Button::new("web-task-window")
                            .xsmall()
                            .rounded(px(10.))
                            .label("后台窗口")
                            .tooltip("仅本次在单独的 Chrome 窗口工作，共享登录状态。切入该窗口会停止操作")
                            .when_else(background || explicit, |b| b.primary(), |b| b.ghost())
                            .disabled(running || self.unread_draft || self.input.read(cx).is_composing())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.id() != draft_owner || s.sending() || s.unread_draft
                                    || s.input.read(cx).is_composing() || s.background_web_selected() != background {
                                    return;
                                }
                                if background || explicit {
                                    s.clear_page_review();
                                } else {
                                    s.select_background_window();
                                }
                                s.draft_later(cx);
                                s.notice.clear();
                                s.input.update(cx, |i,cx| i.focus(w,cx));
                                cx.notify();
                            })),
                    );
                    let offer_query = self
                        .local
                        .as_ref()
                        .and_then(|db| db.selected_public_id_cached())
                        .is_some_and(|thread| self.host.offer_public_query(thread));
                    if !running
                        && (current_mode == crate::host::coordinator::TaskMode::PublicBrowse
                            || offer_query)
                    {
                        mode_row = mode_row.child(
                            Button::new("new-public-query")
                                .xsmall()
                                .ghost()
                                .label("新建公开查询")
                                .tooltip("打开空白对话，不带入原文、历史和附件")
                                .on_click(cx.listener(|s, _, w, cx| s.new_public_query(w, cx))),
                        );
                    }
                    if let Some(view) = self.evidence_drawer_task_view() {
                        let drawer_shown = self.should_show_evidence_drawer(Some(&view));
                        let dismiss_key = (view.task_id.clone(), view.task_generation);
                        let view_for_open = view.clone();
                        mode_row = mode_row.child(div().flex_1()).child(
                            Button::new("open-evidence-drawer")
                                .xsmall()
                                .rounded(px(10.))
                                .ghost()
                                .icon(icon("globe").size(px(13.)))
                                .label(if drawer_shown {
                                    "收起证据"
                                } else {
                                    "网页证据"
                                })
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if drawer_shown && !view.takeover_view_open {
                                        s.close_evidence_drawer(Some(dismiss_key.clone()), w, cx);
                                    } else {
                                        s.open_evidence_drawer_for(&view_for_open, cx);
                                    }
                                })),
                        );
                    }
                    card.child(self.composer_shortcuts(mode_row, compact, cx))
                });
                card
            });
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
            .when(!web && !app, |v| v.children(self.retry_actions(cx)))
            .child(
                div()
                    .id("composer-focus-ring")
                    .test_support()
                    .p(px(2.))
                    .rounded(px(22.))
                    .border_2()
                    .border_color(if focused {
                        t.ring
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .child(
                        composer_shell.child(
                            controls
                                .child(
                                    Button::new("choose")
                                        .small()
                                        .accessibility_label(if self.linked() {
                                            "Companion 连接".to_owned()
                                        } else {
                                            format!("选择对话模型，当前为{name}")
                                        })
                                        .tooltip(if self.linked() || self.chosen.is_empty() {
                                            name.clone()
                                        } else {
                                            format!("切换对话模型 · {name}")
                                        })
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
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(13.))
                                                .child(name),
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
                                        Button::new("main-attach").small().ghost().rounded(px(10.)).h(px(33.))
                                            .icon(icon("paperclip").size(px(16.))).accessibility_label("选择附件")
                                            .tooltip(if self.has_main_files(){"重新选择本轮附件"}else{"添加本轮附件，可多选"})
                                            .disabled(running||self.unread_draft||self.studio.edits.picking.is_some())
                                            .on_click(cx.listener(|s,_,_,cx|s.choose_main_files(cx))),
                                    ).child(
                                        Button::new("web-turn")
                                            .small()
                                            .rounded(px(10.))
                                            .h(px(33.))
                                            .icon(icon("globe").size(px(16.)))
                                            .accessibility_label(if web && self.dedicated_web_target(&text) {"改用 Chrome 当前页"} else {"使用 Chrome 当前页"})
                                            .tooltip(
                                                "本轮使用 Chrome 读取或操作网页，需连接浏览器扩展",
                                            )
                                            .when(!compact, |b| b.label(if web && self.dedicated_web_target(&text) {"改用当前页"} else {"当前页"}))
                                            .when_else(web && !self.background_web_selected() && !self.input.read(cx).value().trim_start().starts_with("在任务窗口"), |b| b.primary(), |b| b.ghost())
                                            .disabled(running || self.unread_draft)
                                            .on_click(cx.listener(|s, _, _, cx| {
                                                if s.web_open() && s.input.read(cx).value().trim_start().starts_with("在任务窗口") {
                                                    s.notice = "请先移除开头的「在任务窗口」，再切到当前页。".into();
                                                    cx.notify();
                                                    return;
                                                }
                                                if !s.web_open() || s.background_web_selected() {
                                                    s.open_page_review();
                                                } else {
                                                    s.clear_page_review();
                                                }
                                                s.draft_later(cx);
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
                                    tool("use-prompt", "wand-sparkles", self.library_title())
                                        .on_click(
                                            cx.listener(|s, _, w, cx| s.page(Page::Library, w, cx)),
                                        ),
                                )
                                .child(div().flex_1())
                                .map(|row| {
                                    #[cfg(feature = "native-runtime")]
                                    let row = row.when(local_controls, |row| {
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
                                    div().id(("composer-action", action_key as usize)).child(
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
                                                    #[cfg(feature = "native-runtime")]
                                                    if let Some((ticket, row)) = turn {
                                                        return s.stop_generation(ticket, row, cx);
                                                    }
                                                    s.stop_selected(cx)
                                                } else {
                                                    s.submit(false, w, cx)
                                                }
                                            })),
                                    ),
                                ),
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
    fn chat(
        &self,
        narrow: bool,
        available_width: Pixels,
        w: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.entity();
        let short = w.viewport_size().height < px(640.);
        #[cfg(feature = "native-runtime")]
        let narrow_evidence = if narrow {
            self.evidence_drawer_task_view()
                .filter(|v| self.should_show_evidence_drawer(Some(v)))
                .map(|v| self.evidence_drawer(&v, true, cx))
        } else {
            None
        };
        #[cfg(not(feature = "native-runtime"))]
        let narrow_evidence: Option<AnyElement> = None;
        // Adapt horizontal padding to available width (`P1-04`, `DESIGN.md:128`):
        // at 820px medium with 320px right drawer, available=500px and px(16.) leaves 468px >= 460px!
        let pad_x = if narrow {
            px(14.)
        } else if available_width < px(540.) {
            px(16.)
        } else {
            px(28.)
        };
        let column = v_flex()
            .id("chat-column")
            .relative()
            .test_support()
            .w_full()
            .max_w(px(740.))
            .mx_auto()
            .px(pad_x)
            .flex_1()
            .min_h_0()
            .child(
                v_flex()
                    .id("chat-reading-surface")
                    .test_support()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .when_some(self.history_navigation(cx), |v, nav| v.child(nav))
                    .when_else(
                        self.count() == 0,
                        |v| v.child(self.home(narrow, short, cx)),
                        |v| {
                            v.child(
                                MessageScroller::new(
                                    "transcript",
                                    self.list.clone(),
                                    move |i, _, cx| this.read(cx).row(this.clone(), i, cx),
                                )
                                .with_row_style(StyleRefinement::default().pb_4())
                                .with_jump_button_label("回到最新")
                                .w_full()
                                .flex_1()
                                .min_h_0()
                                .mb_3(),
                            )
                        },
                    ),
            )
            .when_some(narrow_evidence, |v, panel| {
                v.child(div().mb_2().child(panel))
            })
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
            );
        #[cfg(feature = "native-runtime")]
        let column = column.when(self.panel == Panel::Agents, |v| {
            v.child(
                div()
                    .absolute()
                    .inset_0()
                    .id("dismiss-agents")
                    .occlude()
                    .on_click(cx.listener(|s, _, w, cx| s.dismiss_agents(w, cx))),
            )
            .child(
                v_flex()
                    .absolute()
                    .top_0()
                    .bottom(if w.viewport_size().height < px(540.) {
                        px(12.)
                    } else if short {
                        px(130.)
                    } else {
                        px(222.)
                    })
                    .left(pad_x)
                    .right(pad_x)
                    .justify_end()
                    .items_end()
                    .child(self.agent_menu(cx)),
            )
        });
        column.when(self.panel == Panel::Models, |v| {
            v.child(
                div()
                    .absolute()
                    .inset_0()
                    .id("dismiss-models")
                    .occlude()
                    .on_click(cx.listener(|s, _, w, cx| s.page(Page::Chat, w, cx))),
            )
            .child(
                v_flex()
                    .absolute()
                    .top_0()
                    .bottom(if w.viewport_size().height < px(540.) {
                        px(12.)
                    } else if short {
                        px(130.)
                    } else {
                        px(222.)
                    })
                    .left(pad_x)
                    .right(pad_x)
                    .justify_end()
                    .child(self.model_picker(short, cx)),
            )
        })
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
                if self.host.review_legacy_grants {
                    return form
                        .child(muted("核对下方接收方和两项数据授权。旧版未标明消息来源，可能包含文件或网页。授权会持续生效。也可返回新建对话，不带入旧记录。完成后回原窗口手动重发。", cx))
                        .child(self.research_and_disclosure_panel(cx))
                        .child(self.host_view(cx));
                }
                return form
                    .child(self.host_view(cx))
                    .child(self.research_and_disclosure_panel(cx));
            }
            if self.studio.general_settings {
                let form = self.general_preferences(form, cx);
                return form
                    .child(self.migration_view(cx))
                    .child(self.updates_view(cx));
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
            let provider = self.form_provider();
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
                                        || (remote && !self.form_approved(cx)),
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
                                .label("取消并返回")
                                .on_click(cx.listener(|s, _, w, cx| s.page(Page::Chat, w, cx))),
                        )
                        .child(
                            Button::new("save")
                                .primary()
                                .label(if !remote {
                                    "保存并返回对话"
                                } else {
                                    "仅本次应用此服务"
                                })
                                .disabled(remote && !self.form_approved(cx))
                                .on_click(
                                    cx.listener(|s, _, w, cx| s.apply_connection_draft(w, cx)),
                                ),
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
        let hide_meetings = self.hide_meetings_sidebar;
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
            .when(
                self.local.is_some() && cfg!(feature = "native-runtime"),
                |f| {
                    f.child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                v_flex().gap_0p5().child("侧栏导航").child(
                                    muted("可隐藏「会议」入口，随时可重新显示。", cx)
                                        .text_size(px(12.)),
                                ),
                            )
                            .child(
                                Switch::new("toggle-hide-meetings")
                                    .small()
                                    .label("隐藏会议")
                                    .checked(hide_meetings)
                                    .on_change(cx.listener(|s, hidden: &bool, _, cx| {
                                        s.hide_meetings_sidebar = *hidden;
                                        if let Some(db) = &s.local
                                            && let Err(e) = db.set(
                                                "hide_meetings_sidebar",
                                                if *hidden { "on" } else { "off" },
                                            )
                                        {
                                            s.notice = e;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                },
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
    /// Unified Capabilities Hub top switcher consolidating Assistants/Templates,
    /// Skills/MCP/Workspace Resources, Tasks, and Chrome Extension Pairing (`DESIGN.md:62`).
    fn capability_hub_bar(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.theme();
        let active_resources = self.page == Page::Resources;
        let active_library = self.page == Page::Library;
        let active_tasks = self.page == Page::Tasks;
        h_flex()
            .id("capability-hub-bar")
            .test_support()
            .w_full()
            .max_w(px(732.))
            .mx_auto()
            .px_5()
            .pt_3()
            .gap_1p5()
            .flex_wrap()
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .flex_wrap()
                    .rounded(px(12.))
                    .bg(t.muted)
                    .p_1()
                    .child(
                        Button::new("hub-tab-resources")
                            .small()
                            .rounded(px(9.))
                            .label("工具与资料")
                            .when_else(active_resources, |b| b.primary(), |b| b.ghost())
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Resources, w, cx))),
                    )
                    .child(
                        Button::new("hub-tab-library")
                            .small()
                            .rounded(px(9.))
                            .label(self.library_title())
                            .when_else(active_library, |b| b.primary(), |b| b.ghost())
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Library, w, cx))),
                    )
                    .when(
                        self.local.is_some() && cfg!(feature = "native-runtime"),
                        |row| {
                            row.child(
                                Button::new("hub-tab-tasks")
                                    .small()
                                    .rounded(px(9.))
                                    .label("任务与交付")
                                    .when_else(active_tasks, |b| b.primary(), |b| b.ghost())
                                    .on_click(
                                        cx.listener(|s, _, w, cx| s.page(Page::Tasks, w, cx)),
                                    ),
                            )
                            .child(
                                Button::new("hub-tab-extension")
                                    .small()
                                    .rounded(px(9.))
                                    .ghost()
                                    .label("扩展配对")
                                    .on_click(cx.listener(|s, _, w, cx| {
                                        s.page(Page::Settings, w, cx);
                                        #[cfg(feature = "native-runtime")]
                                        {
                                            s.host.pair_settings = true;
                                        }
                                        cx.notify();
                                    })),
                            )
                        },
                    ),
            )
            .into_any_element()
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
        #[cfg(feature = "native-runtime")]
        self.reconcile_takeover_input_owner(w, cx);
        let t = cx.theme();
        #[cfg(feature = "native-runtime")]
        if self.studio.edits.quit_prompt {
            return self.editor_quit_view(cx);
        }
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
        let width = w.viewport_size().width;
        let narrow = width < px(820.);
        let medium = !narrow && width < px(1120.);
        #[cfg(feature = "native-runtime")]
        let right_evidence = if !narrow && self.page == Page::Chat && self.panel != Panel::Models {
            self.evidence_drawer_task_view()
                .filter(|v| self.should_show_evidence_drawer(Some(v)))
        } else {
            None
        };
        #[cfg(not(feature = "native-runtime"))]
        let right_evidence: Option<()> = None;
        // Responsive rule (`DESIGN.md:128`): on medium viewports (820-1119px), opening the
        // 320px right Evidence Drawer auto-collapses the persistent left sidebar so reading
        // width stays >= 500px (>= 460px minimum).
        let side = !narrow && !self.collapsed && !(medium && right_evidence.is_some());
        let main_available_width = width
            - if side { px(248.) } else { px(0.) }
            - if right_evidence.is_some() {
                px(320.)
            } else {
                px(0.)
            };
        #[cfg(feature = "native-runtime")]
        let pending_approval = self.approval_card(cx);
        #[cfg(not(feature = "native-runtime"))]
        let pending_approval: Option<AnyElement> = None;
        let status = if self.notice.is_empty() {
            self.client.status.clone()
        } else {
            self.notice.clone()
        };
        let main = v_flex()
            .id("workspace-main")
            .test_support()
            .h_full()
            .min_w_0()
            .flex_1()
            .child(self.header(side, narrow, cx));
        #[cfg(feature = "native-runtime")]
        let main = main.children(self.cruise_review_card(cx));
        #[cfg(feature = "native-runtime")]
        let main = main.children(self.manual_pairing(cx));
        #[cfg(feature = "native-runtime")]
        let main = main.when(
            status == crate::store::taints::LEGACY_HISTORY_NOTICE
                && self.local.is_some()
                && !self.linked()
                && self.page == Page::Chat,
            |v| {
                v.child(
                    h_flex().mx_5().child(
                        Button::new("legacy-history-review")
                            .small()
                            .label("核对旧对话的模型授权…")
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.page(Page::Settings, w, cx);
                                s.host.pair_settings = true;
                                s.host.review_legacy_grants = true;
                            })),
                    ),
                )
            },
        );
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
        let manage_open = !matches!(self.panel, Panel::None | Panel::Models);
        #[cfg(feature = "native-runtime")]
        let manage_open =
            manage_open && !matches!(self.panel, Panel::Trash | Panel::Projects | Panel::Agents);
        let main = main
            .when(manage_open, |v| v.child(self.manage(w, cx)))
            .when(
                self.busy() && !self.sending() && self.page != Page::Tasks,
                |v| {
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
                            .when(
                                self.local.is_some() && cfg!(feature = "native-runtime"),
                                |r| {
                                    r.child(
                                        Button::new("review-running-chats")
                                            .small()
                                            .label("查看并选择停止")
                                            .on_click(cx.listener(|s, _, w, cx| {
                                                s.page(Page::Tasks, w, cx)
                                            })),
                                    )
                                },
                            ),
                    )
                },
            )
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
            .when_some(pending_approval, |v, card| {
                // Pending approvals yield all secondary views & archives cleanly (`P1-03`, `DESIGN.md:71,134`).
                v.child(
                    div()
                        .w_full()
                        .max_w(px(740.))
                        .mx_auto()
                        .px(if narrow { px(14.) } else { px(24.) })
                        .pb_2()
                        .child(card),
                )
            })
            .when_else(
                self.page == Page::Chat,
                |v| {
                    #[cfg(feature = "native-runtime")]
                    if self.panel == Panel::Trash {
                        return v.child(self.recycle_view(cx));
                    }
                    #[cfg(feature = "native-runtime")]
                    if self.panel == Panel::Projects
                        && let Some(picker) = &self.project_picker
                    {
                        return v.child(self.chat_project_picker(picker, cx));
                    }
                    v.child(self.chat(narrow, main_available_width, w, cx))
                },
                |v| {
                    #[cfg(feature = "native-runtime")]
                    if self.page == Page::Resources
                        && self.panel == Panel::Projects
                        && let Some(picker) = &self.project_picker
                    {
                        return v.child(self.chat_project_picker(picker, cx));
                    }
                    #[cfg(feature = "native-runtime")]
                    if self.dedicated_agent() {
                        return v.child(self.agent_chat(narrow, cx));
                    }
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
                                    Page::Tasks => "tasks-scroll",
                                    #[cfg(feature = "native-runtime")]
                                    Page::Resources
                                        if self
                                            .studio
                                            .tools
                                            .hub
                                            .as_ref()
                                            .is_some_and(|h| h.saved.is_some()) =>
                                    {
                                        "saved-document-scroll"
                                    }
                                    #[cfg(feature = "native-runtime")]
                                    Page::Resources
                                        if self
                                            .studio
                                            .tools
                                            .hub
                                            .as_ref()
                                            .is_some_and(|h| h.knowledge) =>
                                    {
                                        "knowledge-scroll"
                                    }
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
                                    Page::Settings
                                        if self.host.review_legacy_grants
                                            && self.host.pair_settings =>
                                    {
                                        "review-history-settings-scroll"
                                    }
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
                            .when(self.page == Page::Tasks, |d| {
                                d.track_scroll(&self.tasks_scroll)
                            })
                            .when(self.page == Page::Meetings, |d| {
                                #[cfg(feature = "native-runtime")]
                                let d = d.track_scroll(&self.studio.meeting_scroll);
                                d
                            })
                            .flex_1()
                            .min_h_0()
                            .when(
                                matches!(self.page, Page::Library | Page::Tasks)
                                    || (self.page == Page::Resources && {
                                        #[cfg(feature = "native-runtime")]
                                        {
                                            !self.studio.tool_settings
                                                && self.plugin_review().is_none()
                                        }
                                        #[cfg(not(feature = "native-runtime"))]
                                        {
                                            true
                                        }
                                    }),
                                |d| d.child(self.capability_hub_bar(cx)),
                            )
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
                                matches!(self.page, Page::Meetings | Page::Tasks)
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
            .tab_group()
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .bg(t.background)
            .text_color(t.foreground)
            .on_key_down(cx.listener(|s, ev: &gpui_kit::KeyDownEvent, w, cx| {
                if ev.keystroke.key == "tab"
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                {
                    if ev.keystroke.modifiers.shift {
                        w.focus_prev(cx);
                    } else {
                        w.focus_next(cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                if ev.keystroke.key == "escape" {
                    if s.panel != Panel::None {
                        s.close_panel();
                        if s.page == Page::Chat && !s.archived {
                            s.input.update(cx, |i, cx| i.focus(w, cx));
                        } else {
                            w.focus(&s.focus_handle, cx);
                        }
                        cx.notify();
                    } else if s.drawer {
                        s.drawer = false;
                        if s.page == Page::Chat && !s.archived {
                            s.input.update(cx, |i, cx| i.focus(w, cx));
                        } else {
                            w.focus(&s.focus_handle, cx);
                        }
                        cx.notify();
                    } else {
                        #[cfg(feature = "native-runtime")]
                        if let Some(view) = s.evidence_drawer_task_view().filter(|v| {
                            s.should_show_evidence_drawer(Some(v)) && !v.takeover_view_open
                        }) {
                            s.close_evidence_drawer(
                                Some((view.task_id, view.task_generation)),
                                w,
                                cx,
                            );
                        }
                    }
                }
            }))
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
        let frame = frame
            .when(side, |r| r.child(self.sidebar(false, cx)))
            .child(main);
        #[cfg(feature = "native-runtime")]
        let frame = frame.when_some(right_evidence, |r, view| {
            r.child(self.evidence_drawer(&view, false, cx))
        });
        frame.when(self.drawer && !side, |r| {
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
        let switch = requested != self.form_provider();
        let remote = requested != inference::Provider::Local;
        let hint = if switch {
            "切换只改变草稿。应用前，对话继续使用原连接。"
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
                    .when(!switch && self.editing_active_approval(cx), |row| {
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
        let current = self.form_provider();
        v_flex().gap_2().child(h_flex().gap_1().flex_wrap().children(inference::Provider::ALL.into_iter().enumerate().map(|(i,provider)|{
            Button::new(("provider",i)).small().label(provider.label()).when_else(current==provider,|b|b.primary(),|b|b.ghost())
                .on_click(cx.listener(move|s,_,w,cx|s.select_provider(provider,w,cx)))
        }))).child(muted(match current {
            inference::Provider::Local=>"oMLX、Ollama 等本机服务，仅允许回环地址。保存前不会切换连接。",
            inference::Provider::OpenAi=>"OpenAI Chat Completions、DeepSeek 等兼容接口。仅限 HTTPS 公网域名，应用前不会切换连接。",
            _=>"原生协议，仅限 HTTPS 公网域名。联网授权仅本次运行有效，应用前不会切换连接。"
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
                "密钥默认仅本次使用。加密保存后，可在对话的模型选择器中直接选用，也可在这里填入并编辑。",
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
        let approved = self.form_approved(cx);
        v_flex().bg(cx.theme().muted).p_3().gap_2().rounded(px(10.))
          .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{}   {}",self.form_provider().label(),self.base.read(cx).value())))
          .child(muted("此服务将收到 API 密钥。发送对话会附带历史上下文。生成纪要、分析页面或拆解目标会提交所选内容。请核对域名和信息范围。",cx))
          .child(h_flex().child(Button::new("authorize-model").small().label(if self.editing_active_approval(cx) {"撤销当前授权并停止请求"}else if approved{"取消草稿联网授权"}else{"确认本次运行可连接此地址"})
            .on_click(cx.listener(|s,_,w,cx|s.toggle_approval(w,cx))))
            .when(approved, |row| row.child(
                Button::new("model-proxy-compat").small().ghost()
                  .label(if self.form_model_proxy() {"关闭模型代理兼容"} else {"开启模型代理兼容"})
                  .tooltip("仅在信任本机代理时开启。允许此连接使用 198.18/15 合成地址，仍校验 HTTPS 域名和证书。仅本次运行有效。")
                  .on_click(cx.listener(|s,_,w,cx|s.toggle_model_proxy(w,cx)))
            )))
          .when(approved && self.form_model_proxy(), |v| v.child(muted("本次运行允许当前地址经可信代理连接（198.18/15），仍校验 HTTPS 证书。",cx)))
    }
}
