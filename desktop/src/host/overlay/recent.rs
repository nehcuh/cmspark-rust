//! The recent list belongs only to desktop quick chat. It never changes the
//! foreground selection, borrows a panel lease or reuses a model approval.
use super::*;
use chrono::{DateTime, Local};
use component::{Icon, Sizable};
use store::host_threads::Recent;
#[cfg(test)]
mod tests;

impl Workspace {
    pub(crate) fn quick_tail(&self, thread: &str, cx: &App) -> Result<String> {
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
        db.quick_tail(thread)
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

fn icon(name: &'static str) -> Icon {
    Icon::default()
        .path(format!("icons/{name}.svg"))
        .size(px(16.))
}

impl Overlay {
    pub(super) fn show_recent(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.quick || self.waiting || self.running(cx) || !self.owns(cx) {
            return;
        }
        self.recent = true;
        self.error.clear();
        w.focus(&self.recent_focus, cx);
        cx.notify();
    }

    fn back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.error.clear();
        self.recent = false;
        self.input.update(cx, |i, cx| i.focus(w, cx));
        cx.notify();
    }

    fn resume_recent(
        &mut self,
        row: &Recent,
        expected: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.quick
            || !self.recent
            || self.waiting
            || self.running(cx)
            || !self.owns(cx)
            || !self.input.read(cx).value().is_empty()
        {
            return;
        }
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        let ok = owner.update(cx, |s, cx| {
            if s.studio.quick.token != Some(self.token)
                || s.studio.quick.thread != self.thread
                || !s.studio.quick.draft.is_empty()
                || s.quick_tail(&row.thread, cx).as_deref() != Ok(expected)
            {
                return false;
            }
            // Recheck the exact displayed entry, including a changed title or
            // priority. A queued click must never follow the new row at index i.
            let live = s.local.as_ref().and_then(|db| db.quick_recent().ok());
            if !live.is_some_and(|list| {
                list.iter().any(|v| {
                    v.thread == row.thread && v.title == row.title && v.updated == row.updated
                })
            }) {
                return false;
            }
            s.studio
                .quick
                .resume(row.thread.clone(), expected.to_owned());
            true
        });
        if !ok {
            self.error = "对话已变化，请重新选择。".into();
            cx.notify();
            return;
        }
        self.thread.clone_from(&row.thread);
        self.last_size = 0;
        self.back(w, cx);
    }

    pub(super) fn recent_view(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme();
        let draft = !self.input.read(cx).value().is_empty();
        let owner = self.workspace.upgrade();
        let app = owner.as_ref().map(|o| o.read(cx));
        let rows = app
            .and_then(|s| s.local.as_ref())
            .and_then(|db| db.quick_recent().ok());
        let idle = app.and_then(|s| s.local.as_ref()).map(Store::quick_idle);
        let mut list = v_flex()
            .id("quick-recent-list")
            .test_support()
            .gap_1()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if rows.as_ref().is_none_or(Vec::is_empty) {
            list = list.child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .text_color(t.muted_foreground)
                    .child(icon("message-square").size(px(22.)))
                    .child(if rows.is_none() {
                        "暂时无法读取对话"
                    } else {
                        "还没有最近对话"
                    }),
            );
        }
        for (i, row) in rows.unwrap_or_default().into_iter().enumerate() {
            let current = row.thread == self.thread;
            let tail = app
                .ok_or_else(|| "工作区已关闭".to_string())
                .and_then(|s| s.quick_tail(&row.thread, cx));
            let enabled = !draft && tail.is_ok();
            let status = match &tail {
                Err(e) => e.as_str(),
                Ok(_) if current => "当前",
                Ok(_) => "",
            }
            .to_owned();
            let title = row.title.split_whitespace().collect::<Vec<_>>().join(" ");
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("quick-history-{i}")))
                    .test_support()
                    .w_full()
                    .h(px(59.))
                    .flex_none()
                    .rounded(px(11.))
                    .px_3()
                    .gap_3()
                    .when(current, |v| v.bg(t.accent))
                    .child(
                        h_flex()
                            .size(px(32.))
                            .flex_none()
                            .justify_center()
                            .rounded(px(10.))
                            .bg(if current { t.background } else { t.muted })
                            .child(icon("message-square").text_color(if enabled {
                                t.primary
                            } else {
                                t.muted_foreground
                            })),
                    )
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
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.muted_foreground)
                                    .child(timestamp(row.updated)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(t.muted_foreground)
                            .child(status),
                    )
                    .when(enabled, |v| {
                        v.cursor_pointer()
                            .hover(|d| d.bg(t.border.opacity(0.55)))
                            .child(icon("chevron-right").text_color(t.muted_foreground))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if let Ok(last) = &tail {
                                    s.resume_recent(&row, last, w, cx)
                                }
                            }))
                    }),
            );
        }
        let note = if !self.error.is_empty() {
            self.error.clone()
        } else if draft {
            "请先返回处理草稿，再切换对话。".into()
        } else {
            "列出最近 5 条对话。有关联资料或任务的对话请在原窗口继续。".into()
        };
        let frame = v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(t.background)
            .text_color(t.foreground)
            .track_focus(&self.recent_focus)
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" {
                    s.back(w, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                h_flex()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("最近对话"))
                    .child(
                        Button::new("quick-back")
                            .small()
                            .ghost()
                            .icon(icon("arrow-left"))
                            .label("返回")
                            .on_click(cx.listener(|s, _, w, cx| s.back(w, cx))),
                    ),
            )
            .child(list)
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.muted_foreground)
                            .child("收起后保留"),
                    )
                    .children(
                        crate::store::host_config::restore::IDLE_OPTIONS
                            .into_iter()
                            .map(|(minutes, label)| {
                                Button::new(SharedString::from(format!("quick-idle-{minutes}")))
                                    .small()
                                    .label(label)
                                    .when_else(
                                        idle == Some(minutes),
                                        |b| b.primary(),
                                        |b| b.ghost(),
                                    )
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if !s.owns(cx) {
                                            return;
                                        }
                                        let saved = s.workspace.upgrade().is_some_and(|owner| {
                                            let app = owner.read(cx);
                                            !app.studio.migration.busy()
                                                && app
                                                    .local
                                                    .as_ref()
                                                    .is_some_and(|db| db.set_quick_idle(minutes))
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
