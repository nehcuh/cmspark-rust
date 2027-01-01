//! Local conversation groups, independent of filesystem directories and tools.
use super::*;
use crate::mini::chat::Project;
use component::input::Input;

pub(super) struct Picker {
    query: Entity<InputState>,
    focus: FocusHandle,
    _watch: Subscription,
}

enum Action {
    Choose(String, String),
    Create,
    Clear,
}

impl Host {
    /// Publish the resulting list, never the desktop's private operation receipt.
    pub(crate) fn quick_projects_changed(&self, db: &Store) {
        let mut peers = self
            .peers
            .iter()
            .copied()
            .filter(|&peer| self.browser.project_surface(peer))
            .peekable();
        if peers.peek().is_none() {
            return;
        }
        let state = db.project_request(&json!({"type":"project.list"}), |_| true);
        if state["type"] == "project.state" {
            for peer in peers {
                self.send(peer, state.clone());
            }
        }
    }
}

impl Workspace {
    fn check_project_target(&self, thread: &str, cx: &App) -> Result<()> {
        if self.studio.quitting
            || self.studio.migration.busy()
            || self.studio.quick.thread != thread
        {
            return Err("对话已切换，请稍后重新选择。".into());
        }
        if !thread.is_empty() {
            if !self.host.template_idle(thread)
                || self.studio.runtime.busy(store::jobs::Service::Tools)
                || self.host.env.busy()
            {
                return Err("请先结束当前操作，再整理对话。".into());
            }
            let last = self.quick_tail(thread, cx)?;
            if Some(&last) != self.studio.quick.last_reply.as_ref() {
                return Err("对话内容已变化，请重新打开后再整理。".into());
            }
        }
        Ok(())
    }

    fn apply_project(
        &mut self,
        thread: &str,
        revision: i64,
        query: &str,
        action: &Action,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.check_project_target(thread, cx)?;
        let db = self.local.as_ref().ok_or("工作区已关闭")?;
        let (mut expected, projects) = db.quick_projects()?;
        if revision != expected {
            return Err("项目已变化，请重新选择。".into());
        }
        let target = match action {
            Action::Choose(id, name) => {
                let item = projects
                    .into_iter()
                    .find(|p| &p.0 == id && &p.1 == name)
                    .ok_or("项目已变化，请重新选择。")?;
                Some(item)
            }
            Action::Create => {
                let item = db.quick_create_project(query, expected)?;
                expected += 1;
                Some(item)
            }
            Action::Clear => None,
        };
        if thread.is_empty() {
            // A new draft is only bound when its first message is committed.
            self.studio
                .quick
                .set_project(target.map(|(id, name)| Project {
                    id,
                    name,
                    revision: expected,
                }));
            if matches!(action, Action::Create) {
                self.host.quick_projects_changed(db);
            }
            self.checkpoint_mini_later(cx);
        } else {
            let id = target.as_ref().map(|p| p.0.as_str());
            if id != db.quick_project(thread)?.as_ref().map(|p| p.0.as_str()) {
                let row = db.host_id(thread, false)?;
                if let Err(error) = db.quick_set_project(thread, id, expected) {
                    if matches!(action, Action::Create) {
                        self.host.quick_projects_changed(db);
                        cx.notify();
                        return Err(format!("已新建项目，对话未移动。{error}"));
                    }
                    return Err(error);
                }
                self.host.updated(db, row);
                self.host.quick_projects_changed(db);
                self.refresh_nonblocking(cx);
            }
        }
        cx.notify();
        Ok(())
    }
}

impl Overlay {
    fn projects_available(&self, cx: &App) -> bool {
        self.quick && !self.waiting && !self.input_busy() && self.owns(cx) && !self.running(cx)
    }

    pub(super) fn show_projects(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.projects.is_some() || !self.projects_available(cx) {
            return;
        }
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        if let Err(error) = owner.read(cx).check_project_target(&self.thread, cx) {
            self.error = error;
            cx.notify();
            return;
        }
        self.error.clear();
        let query = cx.new(|cx| InputState::new(w, cx).placeholder("搜索项目，或输入新名称"));
        let watch = cx.subscribe_in(&query, w, |s, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                s.error.clear();
                cx.notify();
            }
        });
        w.focus(&query.read(cx).focus_handle(cx), cx);
        self.projects = Some(Picker {
            query,
            focus: cx.focus_handle(),
            _watch: watch,
        });
        cx.notify();
    }

    fn close_projects(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.error.clear();
        self.projects = None;
        self.input.update(cx, |i, cx| i.focus(w, cx));
        cx.notify();
    }

    fn current_project(&self, cx: &App) -> Option<(String, String)> {
        let owner = self.workspace.upgrade()?;
        let app = owner.read(cx);
        if !self.quick
            || app.studio.quick.token != Some(self.token)
            || app.studio.quick.thread != self.thread
        {
            return None;
        }
        if self.thread.is_empty() {
            app.studio
                .quick
                .project
                .as_ref()
                .map(|p| (p.id.clone(), p.name.clone()))
        } else {
            // Nonblocking SQLite read (`R11-P1-10`) so Mini composer repaints never stall for 5s!
            app.local
                .as_ref()?
                .with_nonblocking_busy_timeout_ref(|db| db.quick_project(&self.thread))
                .ok()
                .flatten()
        }
    }

    pub(super) fn project_name(&self, cx: &App) -> Option<String> {
        self.current_project(cx).map(|(_, name)| name)
    }

    fn pick_project(
        &mut self,
        stamp: u64,
        revision: i64,
        action: &Action,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = &self.projects else {
            return;
        };
        let query = picker.query.read(cx).value();
        if !self.projects_available(cx)
            || stamp
                != gpui_kit::hash(&(
                    picker.query.entity_id(),
                    &self.thread,
                    query.as_str(),
                    revision,
                ))
        {
            return;
        }
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        match owner.update(cx, |app, cx| {
            app.apply_project(&self.thread, revision, &query, action, cx)
        }) {
            Ok(()) => self.close_projects(w, cx),
            Err(error) => {
                self.error = error;
                cx.notify();
            }
        }
    }

    pub(super) fn projects_view(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let Some(picker) = &self.projects else {
            return div().into_any_element();
        };
        let t = cx.theme();
        let query = picker.query.read(cx).value();
        let needle = query.trim().to_lowercase();
        let active = self.current_project(cx);
        let snapshot = self
            .workspace
            .upgrade()
            .and_then(|owner| owner.read(cx).local.as_ref()?.quick_projects().ok());
        let ready = snapshot.is_some() && self.projects_available(cx);
        let (revision, projects) = snapshot.unwrap_or_default();
        let stamp = gpui_kit::hash(&(
            picker.query.entity_id(),
            &self.thread,
            query.as_str(),
            revision,
        ));
        let mut list = v_flex()
            .id("quick-project-list")
            .test_support()
            .flex_1()
            .min_h_0()
            .gap_1()
            .overflow_y_scroll();
        let mut counts = HashMap::new();
        for (_, name) in &projects {
            *counts.entry(name).or_insert(0usize) += 1;
        }
        let mut shown = 0;
        for (id, name) in projects
            .iter()
            .filter(|(_, name)| name.to_lowercase().contains(&needle))
        {
            let selected = active.as_ref().is_some_and(|p| p.0 == *id);
            let duplicate = counts[name] > 1;
            let action = Action::Choose(id.clone(), name.clone());
            let key = gpui_kit::hash(&(stamp, id));
            let row = h_flex()
                .id(("project-entry", key as usize))
                .h(px(42.))
                .w_full()
                .rounded(px(10.))
                .gap_2()
                .px_3()
                .when(selected, |v| v.bg(t.accent))
                .when(ready, |v| {
                    v.cursor_pointer()
                        .hover(|v| v.bg(t.primary.opacity(0.08)))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.pick_project(stamp, revision, &action, w, cx)
                        }))
                })
                .child(icon(if selected { "folder-open" } else { "folder" }).text_color(t.primary))
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .when(duplicate, |v| {
                    v.child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.muted_foreground)
                            .child(id.chars().take(8).collect::<String>()),
                    )
                })
                .when(selected, |v| v.child(icon("check").text_color(t.primary)));
            list = list.child(
                div()
                    .id(SharedString::from(format!("quick-project-row-{shown}")))
                    .test_support()
                    .flex_none()
                    .w_full()
                    .child(row),
            );
            shown += 1;
        }
        if shown == 0 {
            list = list.child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_color(t.muted_foreground)
                    .text_size(px(13.))
                    .child(icon("folder-open").size(px(24.)))
                    .child(if !ready {
                        "暂时无法读取项目"
                    } else if needle.is_empty() {
                        "输入名称，创建第一个项目"
                    } else {
                        "没有匹配的项目"
                    }),
            );
        }
        let note = if !self.error.is_empty() {
            self.error.clone()
        } else if let Some((_, name)) = active.as_ref() {
            format!("当前项目 · {name}")
        } else if self.thread.is_empty() {
            "发送第一条消息后，对话会归入所选项目。".into()
        } else {
            "选择项目后立即移动当前对话。".into()
        };
        v_flex()
            .size_full()
            .min_h_0()
            .p_4()
            .gap_3()
            .bg(t.background)
            .text_color(t.foreground)
            .track_focus(&picker.focus)
            .capture_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" {
                    s.close_projects(w, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                h_flex()
                    .justify_between()
                    .flex_none()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(icon("folder").text_color(t.primary).size(px(20.)))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(17.))
                                    .child("选择项目"),
                            ),
                    )
                    .child(
                        Button::new("quick-project-back")
                            .small()
                            .ghost()
                            .icon(icon("arrow-left"))
                            .label("返回")
                            .on_click(cx.listener(|s, _, w, cx| s.close_projects(w, cx))),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .w_full()
                    .flex_none()
                    .child(
                        div()
                            .id("quick-project-query")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&picker.query).small().cleanable(true)),
                    )
                    .child(
                        div().id(("project-create-stamp", stamp as usize)).child(
                            Button::new("quick-project-create")
                                .small()
                                .primary()
                                .label("新建")
                                .disabled(!ready || needle.is_empty())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.pick_project(stamp, revision, &Action::Create, w, cx)
                                })),
                        ),
                    ),
            )
            .child(list)
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .border_t_1()
                    .border_color(t.border)
                    .pt_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(self.error.is_empty(), |v| v.truncate())
                            .text_size(px(12.))
                            .text_color(if self.error.is_empty() {
                                t.muted_foreground
                            } else {
                                t.danger
                            })
                            .child(note),
                    )
                    .child(
                        div().id(("project-clear-stamp", stamp as usize)).child(
                            Button::new("quick-project-none")
                                .small()
                                .ghost()
                                .label("不归入项目")
                                .disabled(!ready || active.is_none())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.pick_project(stamp, revision, &Action::Clear, w, cx)
                                })),
                        ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use crate::mini::chat::open;
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn panel_rename_refreshes_main_list_without_revalidating_old_picker(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            let project = app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let req = db.begin("核对交付", false).unwrap();
                db.delta(req.ticket, "已完成");
                db.finish(req.ticket, Ok(())).unwrap();
                let (id, _) = db.quick_create_project("原名称", 0).unwrap();
                db.quick_set_project(&db.public_id(db.selected).unwrap(), Some(&id), 1)
                    .unwrap();
                s.refresh(cx);
                s.sync_list(true, cx);
                s.set_input("待发送".into(), w, cx);
                id
            });
            w.render_frame(cx);
            w.click("composer-project", cx);
            w.render_frame(cx);
            app.update(cx, |s, cx| {
                s.host.browser.connect(7, "panel", "project-test");
                let rename = serde_json::json!({
                    "type": "project.rename", "name": "新名称", "project_id": project,
                    "user_gesture": true, "expected_revision": 2,
                    "operation_id": uuid::Uuid::new_v4().to_string()
                });
                let reply = s.host_route(7, &rename, w, cx).unwrap().unwrap();
                assert_eq!(reply["type"], "project.changed");
                assert_eq!(s.rows[0].project.as_deref(), Some("新名称"));
            });
            w.render_frame(cx);
            w.click("chat-project-none", cx);
            w.render_frame(cx);
            let s = app.read(cx);
            assert!(!s.notice.is_empty());
            assert_eq!(s.input.read(cx).value().as_ref(), "待发送");
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.quick_projects().unwrap().0, 3);
            assert_eq!(db.list("", false).unwrap()[0].project_id, Some(project));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn quick_project_picker_keeps_the_draft_and_does_not_create_a_thread(cx: &mut TestAppContext) {
        let (_, app) = crate::tests::fixture(cx, false);
        cx.update(|cx| {
            app.update(cx, |s, cx| {
                s.studio.quick.draft = "暂存草稿".into();
                open(s, cx);
            })
        });
        cx.run_until_parked();
        let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.click("quick-project", cx);
            w.render_frame(cx);
            w.click("quick-project-query", cx);
            w.input("夏季", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.click("quick-project-create", cx);
            w.render_frame(cx);
            assert_eq!(
                app.read(cx).studio.quick.project.as_ref().unwrap().name,
                "夏季"
            );
            w.click("quick-project", cx);
            w.render_frame(cx);
            w.click("quick-project-none", cx);
            w.render_frame(cx);
            assert!(app.read(cx).studio.quick.project.is_none());
            w.click("quick-project", cx);
            w.render_frame(cx);
            w.click("quick-project-row-0", cx);
            w.render_frame(cx);
        })
        .unwrap();
        app.read_with(cx, |s, _| {
            let db = s.local.as_ref().unwrap();
            assert!(db.list("", false).unwrap().is_empty());
            assert_eq!(s.studio.quick.project.as_ref().unwrap().revision, 1);
            assert!(s.studio.quick.thread.is_empty());
            assert_eq!(s.studio.quick.draft, "暂存草稿");
        });
    }

    #[gpui_kit::test]
    fn quick_project_picker_moves_existing_chat_but_rechecks_writer(cx: &mut TestAppContext) {
        let (_, app) = crate::tests::fixture(cx, false);
        let turn = cx.update(|cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                db.quick_create_project("归档前复核", 0).unwrap();
                let (req, turn) = db.begin_quick("", "整理").unwrap();
                db.delta(req.ticket, "完成");
                db.finish(req.ticket, Ok(())).unwrap();
                s.studio
                    .quick
                    .resume(turn.thread.clone(), turn.reply.clone());
                open(s, cx);
                turn
            })
        });
        cx.run_until_parked();
        let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.click("quick-project", cx);
            w.render_frame(cx);
            w.click("quick-project-row-0", cx);
            w.render_frame(cx);
            w.click("quick-project", cx);
            w.render_frame(cx);
            app.update(cx, |s, _| {
                assert_eq!(
                    s.rows
                        .iter()
                        .find(|r| r.id == turn.row)
                        .unwrap()
                        .project
                        .as_deref(),
                    Some("归档前复核")
                );
                let db = s.local.as_mut().unwrap();
                assert_eq!(
                    db.quick_project(&turn.thread).unwrap().unwrap().1,
                    "归档前复核"
                );
                db.host_begin(turn.row, "侧栏继续", None, None).unwrap();
            });
            w.click("quick-project-none", cx);
            w.render_frame(cx);
            assert!(w.find("quick-project-back").visible());
            w.press("escape", cx);
            w.render_frame(cx);
            assert!(w.find("quick-project").visible());
        })
        .unwrap();
        app.read_with(cx, |s, _| {
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.quick_projects().unwrap().0, 2);
            assert!(db.quick_project(&turn.thread).unwrap().is_some());
            assert!(s.studio.quick.project.is_none());
        });
    }
}
