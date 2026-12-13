//! A local view over the same revisioned personal tasks the extension uses.
use crate::{Workspace, store::host_activity::PersonalTask};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable,
        button::{Button, ButtonVariants},
        h_flex, v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use serde_json::json;

const PAGE: usize = 15;
struct List {
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    done: bool,
    page: usize,
    total: usize,
    rows: Vec<PersonalTask>,
    message: String,
}

pub(crate) fn open(app: &mut Workspace, cx: &mut Context<Workspace>) {
    show(app, cx, false)
}
pub(super) fn show_saved(app: &mut Workspace, cx: &mut Context<Workspace>) {
    show(app, cx, true)
}
fn show(app: &mut Workspace, cx: &mut Context<Workspace>, saved: bool) {
    // A saved screenshot may have been added while the list was already
    // showing another page. Read after the current Workspace update ends.
    if let Some(existing) = app.studio.mini_tasks {
        cx.defer(move |cx| {
            let _ = existing.update(cx, |_, w, cx| {
                if let Ok(list) = gpui_kit::base::Root::read(w, cx)
                    .view()
                    .clone()
                    .downcast::<List>()
                {
                    list.update(cx, |s, cx| {
                        if saved {
                            s.done = false;
                            s.page = 0;
                        }
                        s.read(None, cx);
                    });
                }
            });
        });
    }
    super::panel::open(
        app,
        cx,
        "CMspark · 我的待办",
        |s| &mut s.studio.mini_tasks,
        |workspace, focus, cx| {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |s: &mut List, cx| s.read(None, cx));
            });
            List {
                workspace,
                focus,
                done: false,
                page: 0,
                total: 0,
                rows: vec![],
                message: String::new(),
            }
        },
    );
}

impl List {
    fn read(&mut self, change: Option<(&PersonalTask, bool)>, cx: &mut Context<Self>) {
        self.rows.clear();
        self.total = 0;
        self.message.clear();
        let mut update = || -> crate::Result<()> {
            let owner = self.workspace.upgrade().ok_or("工作区已关闭。")?;
            let app = owner.read(cx);
            if app.studio.quitting || app.studio.migration.busy() {
                return Err("当前无法更改待办。".into());
            }
            let store = app.local.as_ref().ok_or("本机待办不可用。")?;
            if let Some((row, was_done)) = change {
                let msg = json!({"type":"todo.update","id":"desktop-todo",
                    "todo_id":row.id,"expected_revision":row.revision,
                    "patch":{"handling_status":if was_done {"open"} else {"done"}}});
                let answer = store.host_activity(&msg, || true);
                self.message = if answer["ok"] != true {
                    answer["error"].as_str().unwrap_or("未能保存，请重新核对。")
                } else if was_done {
                    "已移回待处理"
                } else if row.feedback_pending {
                    "已完成，仍需单独反馈"
                } else {
                    "已移到已完成"
                }
                .to_owned();
            }
            let (total, rows) = store.task_slice(self.done, self.page * PAGE, PAGE)?;
            self.total = total;
            self.rows = if rows.is_empty() && total != 0 {
                self.page = (total - 1) / PAGE;
                store.task_slice(self.done, self.page * PAGE, PAGE)?.1
            } else {
                if total == 0 {
                    self.page = 0;
                }
                rows
            };
            Ok(())
        };
        if let Err(error) = update() {
            self.message = error;
        }
        cx.notify();
    }
}

impl Render for List {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let muted = t.muted_foreground;
        let done = self.done;
        let mut root = v_flex()
            .track_focus(&self.focus)
            .size_full()
            .p_4()
            .gap_3()
            .bg(t.background)
            .text_color(t.foreground)
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, w, _| {
                if e.keystroke.key == "escape" {
                    w.remove_window();
                }
            }));
        #[cfg(target_os = "macos")]
        {
            root = root.on_action(|_: &crate::CloseWorkspace, w, _| w.remove_window());
        }
        let head = h_flex()
            .gap_2()
            .children(
                [
                    (false, "tasks-open", "待处理"),
                    (true, "tasks-completed", "已完成"),
                ]
                .into_iter()
                .map(|(finished, id, label)| {
                    Button::new(id)
                        .label(if done == finished {
                            format!("{}  {}", label, self.total)
                        } else {
                            label.into()
                        })
                        .when_else(done == finished, |b| b.primary(), |b| b.ghost())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.done = finished;
                            s.page = 0;
                            s.read(None, cx);
                        }))
                }),
            )
            .child(div().flex_1())
            .child(
                Button::new("tasks-refresh")
                    .ghost()
                    .label("刷新")
                    .on_click(cx.listener(|s, _, _, cx| s.read(None, cx))),
            );
        root = root.child(head);
        if !self.message.is_empty() {
            root = root.child(
                div()
                    .id("task-status")
                    .test_support()
                    .text_sm()
                    .text_color(t.primary)
                    .child(self.message.clone()),
            );
        }
        let mut body = v_flex()
            .id(("my-task-list", self.page * 2 + usize::from(done)))
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .gap_2();
        if self.rows.is_empty() && self.message.is_empty() {
            body = body
                .items_center()
                .justify_center()
                .child(div().text_color(muted).child(if done {
                    "还没有已完成的待办"
                } else {
                    "暂无待处理事项"
                }));
        }
        for (index, item) in self.rows.iter().enumerate() {
            let row = item.clone();
            let mut detail = item.owner.clone();
            if let Some(due) = item
                .deadline
                .as_ref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            {
                detail.push_str(&format!(
                    "  ·  {} 截止",
                    due.with_timezone(&chrono::Local)
                        .format("%m 月 %d 日 %H:%M")
                ));
            }
            if item.feedback_pending {
                detail.push_str("  ·  待反馈");
            }
            body = body.child(
                h_flex()
                    .gap_3()
                    .w_full()
                    .p_3()
                    .rounded_lg()
                    .flex_shrink_0()
                    .border_1()
                    .border_color(t.border)
                    .child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .gap_1()
                            .child(div().text_sm().child(item.title.clone()))
                            .child(div().text_xs().text_color(muted).child(detail)),
                    )
                    .child(
                        Button::new(("task-toggle", index))
                            .label(if done { "恢复" } else { "完成" })
                            .on_click(
                                cx.listener(move |s, _, _, cx| s.read(Some((&row, done)), cx)),
                            ),
                    ),
            );
        }
        let pages = self.total.div_ceil(PAGE).max(1);
        root.child(body).when(pages > 1, |root| {
            root.child(
                h_flex()
                    .justify_between()
                    .child(
                        Button::new("task-prev")
                            .ghost()
                            .label("上一页")
                            .disabled(self.page == 0)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.page = s.page.saturating_sub(1);
                                s.read(None, cx);
                            })),
                    )
                    .child(div().text_sm().text_color(muted).child(format!(
                        "{} / {}",
                        self.page + 1,
                        pages
                    )))
                    .child(
                        Button::new("task-next")
                            .ghost()
                            .label("下一页")
                            .disabled(self.page + 1 >= pages)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.page += 1;
                                s.read(None, cx);
                            })),
                    ),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{json, open};
    use crate::store::host_activity::MiniTodo;
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    #[gpui_kit::test]
    fn screenshot_task_uses_the_panel_revision_and_can_reopen(cx: &mut TestAppContext) {
        let (_, app) = crate::tests::fixture(cx, true);
        cx.update(|cx| {
            app.update(cx, |s, cx| {
                MiniTodo::fixture(0, "文字")
                    .save(s.local.as_ref().unwrap(), "提交初稿")
                    .unwrap();
                open(s, cx);
            })
        });
        cx.run_until_parked();
        let h = app.read_with(cx, |s, _| s.studio.mini_tasks.unwrap());
        let state = |cx: &TestAppContext| {
            app.read_with(cx,|s,_|s.local.as_ref().unwrap()
            .host_activity(&json!({"type":"activity.state","id":"preview"}),||true)["state"]["todos"][0].clone())
        };
        let first = state(cx);
        // Chrome changes the title after rendering. The stale button must
        // not complete a newly edited task that its user hasn't seen.
        app.read_with(cx,|s,_|{
            let r=s.local.as_ref().unwrap().host_activity(&json!({"id":"other","type":"todo.update",
            "todo_id":first["id"],"expected_revision":first["revision"],"patch":{"title":"提交终稿"}}),||true);
            assert_eq!(r["ok"],true);
        });
        let toggle = |cx: &mut TestAppContext| {
            h.update(cx, |_, w, cx| {
                w.render_frame(cx);
                w.click(("task-toggle", 0usize), cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        toggle(cx);
        assert_eq!(state(cx)["handling_status"], "open");
        assert_eq!(state(cx)["title"], "提交终稿");
        toggle(cx);
        assert_eq!(state(cx)["handling_status"], "done");
        h.update(cx, |_, w, cx| {
            w.render_frame(cx);
            w.click("tasks-completed", cx);
        })
        .unwrap();
        cx.run_until_parked();
        toggle(cx);
        assert_eq!(state(cx)["handling_status"], "open");
        h.update(cx, |_, w, cx| {
            w.render_frame(cx);
            w.click("tasks-completed", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| app.update(cx, open));
        cx.run_until_parked();
        h.update(cx, |_, w, cx| {
            w.render_frame(cx);
            assert!(
                w.try_find(("task-toggle", 0usize)).is_none(),
                "reopening kept the completed tab"
            );
        })
        .unwrap();
        cx.update(|cx| app.update(cx, super::show_saved));
        cx.run_until_parked();
        assert_eq!(app.read_with(cx, |s, _| s.studio.mini_tasks), Some(h));
        h.update(cx, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find(("task-toggle", 0usize)).visible());
        })
        .unwrap();
        assert_eq!(state(cx)["revision"], 3);
        assert_eq!(state(cx)["feedback_status"], "not_required");
    }
}
