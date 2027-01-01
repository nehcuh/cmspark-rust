//! Search belongs to the compact window. Only the explicit workspace button
//! can change the main selection. No leases or approvals move between them.
use super::*;
use chrono::{DateTime, Local};
use component::{Icon, Sizable, input::Input};
use store::host_threads::{QuickTarget, Recent};
#[cfg(test)]
mod tests;

impl Workspace {
    pub(crate) fn quick_tail(&self, thread: &str, cx: &App) -> Result<String> {
        self.quick_target(thread, cx)?.reply()
    }

    fn quick_target(&self, thread: &str, cx: &App) -> Result<QuickTarget> {
        if self.studio.quitting || self.studio.migration.busy() {
            return Err("工作区忙碌".into());
        }
        let db = self.local.as_ref().ok_or("工作区已关闭")?;
        if self.host.ensure_removable(thread).is_err()
            || !self.host.turn_writer(thread, 0)
            || !self.host.board_editor(thread, 0)
            || self.host.loops.contains_key(thread)
        {
            return Err("其他窗口使用中".into());
        }
        if db.selected != 0
            && db.public_id(db.selected)? == thread
            && (self.unread_draft || !self.input.read(cx).value().is_empty())
        {
            return Err("主窗口有草稿".into());
        }
        if db.host_id(thread, false).is_ok_and(|id| {
            self.studio.edits.files.contains_key(&id) || self.studio.edits.missing.contains_key(&id)
        }) {
            return Err("主窗口有待发附件".into());
        }
        db.quick_target(thread)
    }
}

struct Choice {
    page: usize,
    query: String,
    index: usize,
    row: Recent,
    target: QuickTarget,
}

impl Choice {
    fn current(&self, app: &Workspace, cx: &App) -> bool {
        app.quick_target(&self.row.thread, cx).as_ref().ok() == Some(&self.target)
            && app
                .local
                .as_ref()
                .and_then(|db| db.quick_recent(&self.query, self.page).ok())
                .is_some_and(|(rows, _)| rows.get(self.index) == Some(&self.row))
    }
}

fn timestamp(ms: i64) -> String {
    let Some(stamp) = DateTime::from_timestamp_millis(ms) else {
        return String::new();
    };
    let local = stamp.with_timezone(&Local);
    let days = Local::now()
        .date_naive()
        .signed_duration_since(local.date_naive())
        .num_days();
    local
        .format(match days {
            0 => "今天 %H:%M",
            1 => "昨天 %H:%M",
            _ => "%Y-%m-%d",
        })
        .to_string()
}

pub(super) fn icon(name: &'static str) -> Icon {
    Icon::default()
        .path(format!("icons/{name}.svg"))
        .size(px(16.))
}

impl Overlay {
    pub(super) fn show_recent(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.quick
            || self.waiting
            || self.input_busy()
            || self.projects.is_some()
            || !self.owns(cx)
        {
            return;
        }
        if self.recent {
            self.back(w, cx);
            return;
        }
        let previous = w.viewport_size();
        if previous.width < px(SPLIT_WIDTH)
            && !w.is_fullscreen()
            && let Some(display) = w.display(cx).or_else(|| cx.primary_display())
        {
            let bounds = display.visible_bounds().size;
            let width = px(816.).min(bounds.width - px(24.));
            if width >= px(SPLIT_WIDTH) {
                self.compact_size = Some(previous);
                w.resize(size(
                    width,
                    previous.height.max(px(586.).min(bounds.height - px(64.))),
                ));
            }
        }
        self.recent = true;
        self.recent_page = 0;
        self.error.clear();
        self.recent_filter
            .update(cx, |i, cx| i.set_value("", w, cx));
        w.focus(&self.recent_filter.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.error.clear();
        self.recent = false;
        if let Some(previous) = self.compact_size.take()
            && !w.is_fullscreen()
        {
            w.resize(previous);
        }
        self.input.update(cx, |i, cx| i.focus(w, cx));
        cx.notify();
    }

    fn select_recent(&mut self, choice: &Choice, w: &mut Window, cx: &mut Context<Self>) {
        if !self.quick
            || !self.recent
            || self.waiting
            || self.input_busy()
            || self.projects.is_some()
            || self.running(cx)
            || !self.owns(cx)
            || self.input.read(cx).is_composing()
            || self.recent_page != choice.page
            || self.recent_filter.read(cx).value().as_str() != choice.query
        {
            return;
        }
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        let app = owner.read(cx);
        if app.studio.quick.thread != self.thread || !choice.current(app, cx) {
            self.error = "对话已变化，请重新选择。".into();
            cx.notify();
            return;
        }
        match &choice.target {
            QuickTarget::Chat(expected) => {
                if self.thread == choice.row.thread {
                    self.back(w, cx);
                    return;
                }
                let current = self.input.read(cx).value().to_string();
                let result = owner.update(cx, |s, _| {
                    // Change events may still be queued behind a click. Snapshot
                    // the actual committed editor text before changing owners.
                    if s.studio.quick.draft != current {
                        s.studio.quick.edit_draft(current);
                    }
                    s.switch_quick(&choice.row.thread, Some(expected.clone()))
                });
                let draft = match result {
                    Ok(draft) => draft,
                    Err(error) => {
                        self.error = error;
                        cx.notify();
                        return;
                    }
                };
                self.input.update(cx, |i, cx| i.set_value(draft, w, cx));
                self.reset_agent();
                self.thread.clone_from(&choice.row.thread);
                self.last_size = 0;
                self.history_limit = HISTORY_LIMIT;
                if w.viewport_size().width < px(SPLIT_WIDTH) {
                    self.back(w, cx);
                } else {
                    self.error.clear();
                    self.input.update(cx, |i, cx| i.focus(w, cx));
                    cx.notify();
                }
            }
            QuickTarget::Workspace(_) => {
                let main = app.studio.main_handle;
                let opened = main
                    .update(cx, |_, window, cx| {
                        owner.update(cx, |s, cx| {
                            if s.page != Page::Chat
                                || s.archived
                                || s.panel != Panel::None
                                || s.unread_draft
                                || s.disconnected
                                || s.sending()
                                || !s.panel_owns_input()
                            {
                                menu::raise(window, cx);
                                return false;
                            }
                            // The ordinary selection path saves the previous draft,
                            // preserves bindings and loads this thread's own draft.
                            s.choose(&choice.row.row.to_string(), window, cx);
                            menu::raise(window, cx);
                            s.local
                                .as_ref()
                                .is_some_and(|db| db.selected == choice.row.row)
                                && s.notice.is_empty()
                        })
                    })
                    .unwrap_or(false);
                if opened {
                    w.remove_window();
                } else {
                    self.error = "请先在主窗口处理当前内容，回到对话页后重试。".into();
                    cx.notify();
                }
            }
        }
    }

    fn page_recent(&mut self, page: usize, cx: &mut Context<Self>) {
        if self.quick && self.recent && self.owns(cx) && !self.waiting {
            self.recent_page = page;
            self.error.clear();
            cx.notify();
        }
    }

    pub(super) fn recent_view(&self, split: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let draft = !self.input.read(cx).value().is_empty() || self.has_files(cx);
        let busy = self.waiting || self.input_busy() || self.projects.is_some() || self.running(cx);
        let owner = self.workspace.upgrade();
        let app = owner.as_ref().map(|o| o.read(cx));
        let page = self.recent_page;
        let query = self.recent_filter.read(cx).value();
        // Keep expanded Mini History repaints strictly nonblocking (`R12-P1-10`):
        // cover `quick_recent`, `quick_idle`, and per-row `quick_target` under
        // `busy_timeout = 0` and preserve the last usable presentation during lock contention!
        let is_busy_msg =
            |msg: &str| msg.contains("database is locked") || msg.contains("database is busy");
        let (found, idle, row_targets) = match app.and_then(|s| s.local.as_ref()) {
            None => (Err("工作区已关闭".to_owned()), None, Vec::new()),
            Some(db) => db.with_nonblocking_busy_timeout_ref(|db| {
                let raw = db.quick_recent(&query, page);
                let found = match raw {
                    Ok((rows, more)) => {
                        *self.last_recent.borrow_mut() =
                            Some((query.to_string(), page, rows.clone(), more));
                        Ok((rows, more))
                    }
                    Err(ref e) if is_busy_msg(e) => {
                        if let Some((cached_q, cached_p, rows, more)) =
                            self.last_recent.borrow().clone()
                            && cached_q == query.as_str()
                            && cached_p == page
                        {
                            Ok((rows, more))
                        } else {
                            raw
                        }
                    }
                    Err(e) => Err(e),
                };
                let idle_val = match db.get(crate::store::host_config::restore::QUICK_IDLE) {
                    Ok(_) => {
                        let v = db.quick_idle();
                        self.last_recent_idle.set(Some(v));
                        v
                    }
                    Err(_) => self.last_recent_idle.get().unwrap_or(10),
                };
                let targets = if let Ok((ref rows, _)) = found {
                    rows.iter()
                        .map(|row| {
                            app.ok_or_else(|| "工作区已关闭".to_string())
                                .and_then(|s| s.quick_target(&row.thread, cx))
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                (found, Some(idle_val), targets)
            }),
        };
        let more = found.as_ref().is_ok_and(|(_, more)| *more);
        let mut list = v_flex()
            .id("quick-recent-list")
            .test_support()
            .gap_1()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if !found.as_ref().is_ok_and(|(rows, _)| !rows.is_empty()) {
            list = list.child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .text_color(t.muted_foreground)
                    .child(icon("message-square").size(px(22.)))
                    .child(if query.trim().len() > 512 || query.contains('\0') {
                        "请缩短搜索词"
                    } else if found.is_err() {
                        "暂时无法读取对话"
                    } else if page > 0 {
                        "本页已没有对话，请返回上一页"
                    } else if !query.trim().is_empty() {
                        "没有匹配的对话"
                    } else {
                        "还没有最近对话"
                    }),
            );
        }
        for (i, (row, tail)) in found
            .unwrap_or_default()
            .0
            .into_iter()
            .zip(row_targets)
            .enumerate()
        {
            let current = row.thread == self.thread;
            let enabled = !busy && !self.input.read(cx).is_composing() && tail.is_ok();
            let reason = match &tail {
                Err(e) => e.as_str(),
                Ok(QuickTarget::Workspace(reason)) => *reason,
                Ok(_) => "",
            };
            let title = row.title.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut subtitle = timestamp(row.updated);
            if app.is_some_and(|s| s.studio.quick.parked(&row.thread)) {
                subtitle = format!("有草稿 · {subtitle}");
            }
            if !reason.is_empty() {
                subtitle = format!("{reason}  ·  {subtitle}");
            }
            for label in [&row.project, &row.folder, &row.tag].into_iter().flatten() {
                subtitle.push_str("  ·  ");
                subtitle.push_str(label.trim());
            }
            let main = matches!(tail, Ok(QuickTarget::Workspace(_)));
            // GPUI retains press state by element ID. A new result at the
            // same position must never inherit the previous mouse-down.
            let key = gpui_kit::hash(&(query.as_str(), page, i, &row, &tail));
            let badge = crate::ui::thread_id_badge(&row.thread);
            let choice = tail.ok().map(|target| Choice {
                page,
                query: query.to_string(),
                index: i,
                row,
                target,
            });
            let item = h_flex()
                .id(("quick-entry", key as usize))
                .w_full()
                .h(px(58.))
                .flex_none()
                .rounded(px(11.))
                .px_3()
                .gap_2()
                .when(current, |v| v.bg(t.accent).text_color(t.primary))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(if title.is_empty() {
                                    "未命名对话".into()
                                } else {
                                    title
                                }),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .text_size(px(12.))
                                        .text_color(t.muted_foreground)
                                        .truncate()
                                        .child(subtitle),
                                )
                                .child(badge),
                        ),
                )
                .when(current, |v| {
                    v.child(div().size(px(6.)).rounded_full().bg(t.primary))
                })
                .when(enabled, |v| {
                    let Some(choice) = choice else { return v };
                    if main {
                        return v.child(
                            Button::new(SharedString::from(format!("quick-open-{i}")))
                                .small()
                                .ghost()
                                .icon(icon("external-link"))
                                .tooltip("在主窗口查看")
                                .accessibility_label("在主窗口查看")
                                .on_click(
                                    cx.listener(move |s, _, w, cx| s.select_recent(&choice, w, cx)),
                                ),
                        );
                    }
                    v.cursor_pointer()
                        .hover(|d| d.bg(t.border.opacity(0.55)))
                        .on_click(cx.listener(move |s, _, w, cx| s.select_recent(&choice, w, cx)))
                });
            list = list.child(
                div()
                    .id(SharedString::from(format!("quick-history-{i}")))
                    .test_support()
                    .w_full()
                    .flex_none()
                    .child(item),
            );
        }
        let note = if !split && !self.error.is_empty() {
            self.error.clone()
        } else if draft {
            "切换时按对话保留草稿和附件，不会发送。".into()
        } else if busy {
            "当前操作结束后可切换对话。".into()
        } else {
            match idle {
                Some(-1) => "下次打开时继续上次对话。".into(),
                Some(0) => "下次打开时默认新建对话。".into(),
                Some(n) => format!("收起超过 {n} 分钟后，默认新建对话。"),
                None => "暂时无法读取续聊设置。".into(),
            }
        };
        let frame = v_flex()
            .size_full()
            .p_3()
            .gap_3()
            .bg(if split { t.muted } else { t.background })
            .when(split, |v| v.border_r_1().border_color(t.border))
            .text_color(t.foreground)
            .track_focus(&self.recent_focus)
            .capture_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" {
                    s.back(w, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(icon("clock-3").text_color(t.primary).size(px(17.)))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("最近对话"),
                            ),
                    )
                    .child(
                        Button::new("quick-back")
                            .small()
                            .ghost()
                            .icon(icon(if split {
                                "panel-left-close"
                            } else {
                                "arrow-left"
                            }))
                            .tooltip("收起历史会话")
                            .accessibility_label("收起历史会话")
                            .when(!split, |b| b.label("返回"))
                            .on_click(cx.listener(|s, _, w, cx| s.back(w, cx))),
                    ),
            )
            .child(
                h_flex().gap_2().w_full().flex_none().child(
                    div()
                        .id("quick-filter")
                        .test_support()
                        .min_w_0()
                        .flex_1()
                        .child(Input::new(&self.recent_filter).small().cleanable(true)),
                ),
            )
            .child(list)
            .child(
                h_flex()
                    .justify_center()
                    .flex_none()
                    .gap_2()
                    .child(
                        Button::new("quick-prev")
                            .small()
                            .ghost()
                            .icon(icon("chevron-left"))
                            .disabled(page == 0)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.page_recent(page.saturating_sub(1), cx)
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.muted_foreground)
                            .child((page + 1).to_string()),
                    )
                    .child(
                        Button::new("quick-next")
                            .small()
                            .ghost()
                            .icon(icon("chevron-right"))
                            .disabled(!more)
                            .on_click(cx.listener(move |s, _, _, cx| s.page_recent(page + 1, cx))),
                    ),
            )
            .child(
                v_flex()
                    .border_t_1()
                    .border_color(t.border)
                    .pt_3()
                    .flex_none()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.muted_foreground)
                            .child("收起后保留上下文"),
                    )
                    .child(
                        h_flex().justify_between().flex_wrap().children(
                            crate::store::host_config::restore::IDLE_OPTIONS
                                .into_iter()
                                .map(|(minutes, label)| {
                                    Button::new(SharedString::from(format!("quick-idle-{minutes}")))
                                        .xsmall()
                                        .label(match minutes {
                                            0 => "新建",
                                            -1 => "不限",
                                            _ => label,
                                        })
                                        .when_else(
                                            idle == Some(minutes),
                                            |b| b.primary(),
                                            |b| b.ghost(),
                                        )
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            if !s.owns(cx) {
                                                return;
                                            }
                                            let saved =
                                                s.workspace.upgrade().is_some_and(|owner| {
                                                    let app = owner.read(cx);
                                                    !app.studio.migration.busy()
                                                        && app.local.as_ref().is_some_and(|db| {
                                                            db.set_quick_idle(minutes)
                                                        })
                                                });
                                            s.error = if saved {
                                                String::new()
                                            } else {
                                                "设置未保存，请重试。".into()
                                            };
                                            cx.notify();
                                        }))
                                }),
                        ),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(t.muted_foreground)
                    .child(note),
            );
        #[cfg(target_os = "macos")]
        let frame = frame.on_action(cx.listener(|_, _: &CloseWorkspace, w, _| w.remove_window()));
        frame
    }
}
