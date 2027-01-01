//! Projects are conversation groups. Selection never contributes to the prompt,
//! opens a directory or changes which tools can run.
use super::*;
use tools::launcher_project::AgentProject;

pub(crate) struct Picker {
    owner: i64,
    agent: Option<AgentProject>,
    revision: i64,
    current: Option<(String, String)>,
    rows: Vec<(String, String)>,
    query: Entity<InputState>,
    _watch: Subscription,
}

enum Choice {
    Existing(usize),
    Create(String),
    None,
}

impl Workspace {
    pub(super) fn selected_project_name(&self) -> Option<&str> {
        let db = self.local.as_ref()?;
        if db.selected == 0 {
            return db.draft_project.as_ref().map(|p| p.1.as_str());
        }
        self.rows
            .iter()
            .find(|t| t.id == db.selected)
            .and_then(|t| t.project.as_deref())
            .or_else(|| {
                self.filtered_project
                    .as_ref()
                    .filter(|(id, _)| *id == db.selected)
                    .map(|(_, name)| name.as_str())
            })
    }

    // Search can hide the current conversation from the sidebar. Keep its
    // project visible without doing SQLite work on every render.
    pub(crate) fn sync_filtered_project(&mut self) {
        self.filtered_project = self.local.as_ref().and_then(|db| {
            if db.selected == 0 || self.rows.iter().any(|t| t.id == db.selected) {
                return None;
            }
            let (_, name) = db
                .with_nonblocking_busy_timeout_ref(|db| {
                    db.quick_project(&db.public_id(db.selected)?)
                })
                .ok()??;
            Some((db.selected, name))
        });
    }

    pub(super) fn composer_shortcuts(&self, row: Div, compact: bool, cx: &Context<Self>) -> Div {
        let Some(db) = self.local.as_ref() else {
            return row;
        };
        let group = self.selected_project_name();
        let label = group.unwrap_or("项目");
        let tip = group
            .map(|p| format!("当前项目 · {p}，点击更改归属"))
            .unwrap_or_else(|| "选择或新建项目".to_string());
        let owner = db.selected;
        let locked = self.unread_draft || self.studio.quitting || self.studio.migration.busy();
        let mut row = row.child(div().flex_1()).child(
            Button::new("composer-project")
                .xsmall()
                .ghost()
                .rounded(px(9.))
                .icon(
                    icon(if group.is_some() {
                        "folder-open"
                    } else {
                        "folder"
                    })
                    .size(px(14.)),
                )
                .accessibility_label(tip.clone())
                .tooltip(tip)
                .max_w(px(if compact { 92. } else { 158. }))
                .child(div().min_w_0().truncate().child(label.to_owned()))
                .disabled(locked || self.sending())
                .on_click(cx.listener(move |s, _, w, cx| s.open_chat_projects(owner, w, cx))),
        );
        for (skill, id, icon_name, label, tip) in [
            (
                false,
                "composer-acp",
                "terminal",
                if compact { "助手" } else { "外部助手" },
                "交给外部助手 · ACP",
            ),
            (false, "composer-mcp", "plug", "MCP", "配置 MCP 服务"),
            (
                true,
                "composer-skill",
                "book-open",
                "Skill",
                "配置或使用技能",
            ),
        ] {
            row = row.child(
                Button::new(id)
                    .xsmall()
                    .ghost()
                    .rounded(px(9.))
                    .when(!compact, |b| b.icon(icon(icon_name).size(px(14.))))
                    .label(label)
                    .tooltip(tip)
                    .accessibility_label(tip)
                    .disabled(locked)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.page != Page::Chat
                            || s.local.as_ref().map(|d| d.selected) != Some(owner)
                            || s.linked()
                        {
                            return;
                        }
                        if s.input.read(cx).is_composing() || !s.can_open_tool_settings() {
                            s.notice = if s.input.read(cx).is_composing() {
                                ime::FINISH
                            } else {
                                "请先完成或取消正在进行的工具操作。"
                            }
                            .into();
                            cx.notify();
                            return;
                        }
                        // The Resources route opens the same manager as Settings,
                        // with Back returning directly to this composer.
                        if id == "composer-acp" {
                            s.show_agent_menu(w, cx);
                            return;
                        }
                        s.page(Page::Resources, w, cx);
                        s.open_hub_kind(skill, w, cx);
                        if let Some(hub) = &mut s.studio.tools.hub {
                            hub.tab = crate::hub::Tab::Installed;
                        }
                    })),
            );
        }
        row
    }

    fn check_chat_project(&self, owner: i64, agent: Option<&AgentProject>, cx: &App) -> Result<()> {
        if self.input.read(cx).is_composing() {
            return Err(ime::FINISH.into());
        }
        if self.linked()
            || self.studio.migration.busy()
            || self.studio.quitting
            || self.unread_draft
            || self.sending()
            || self.local.as_ref().map(|db| db.selected) != Some(owner)
        {
            return Err("当前对话已切换或正在处理任务。".into());
        }
        if let Some(source) = agent {
            return self.check_agent_project(source, cx);
        }
        if self.page != Page::Chat {
            return Err("当前对话已切换。".into());
        }
        if owner != 0 {
            let db = self.local.as_ref().ok_or("工作区已关闭")?;
            let public = db.public_id(owner)?;
            self.host.ensure_desktop_removable(&public)?;
            if !self.host.board_editor(&public, 0)
                || self.studio.runtime.busy(store::jobs::Service::Tools)
                || self.host.env.busy()
                || db.ensure_parent_removable(owner).is_err()
            {
                return Err("请先完成这段对话的任务，再调整项目。".into());
            }
        }
        Ok(())
    }

    fn open_chat_projects(&mut self, owner: i64, w: &mut Window, cx: &mut Context<Self>) {
        if self.panel == Panel::None {
            self.open_project_picker(owner, None, w, cx);
        }
    }

    pub(super) fn open_project_picker(
        &mut self,
        owner: i64,
        agent: Option<AgentProject>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let load = || {
            self.check_chat_project(owner, agent.as_ref(), cx)?;
            let db = self.local.as_ref().ok_or("工作区已关闭")?;
            let (revision, rows) = db.quick_projects()?;
            let current = if owner == 0 {
                db.draft_project.clone()
            } else {
                db.quick_project(&db.public_id(owner)?)?
            };
            Ok((revision, rows, current))
        };
        match load() {
            Err(e) => self.notice = e,
            Ok((revision, rows, current)) => {
                let query =
                    cx.new(|cx| InputState::new(w, cx).placeholder("搜索项目，或输入新名称"));
                let watch = cx.subscribe(&query, |_, _, e, cx| {
                    if matches!(e, InputEvent::Change) {
                        cx.notify();
                    }
                });
                self.close_panel();
                self.notice.clear();
                self.panel = Panel::Projects;
                query.update(cx, |i, cx| i.focus(w, cx));
                self.project_picker = Some(Picker {
                    owner,
                    agent,
                    revision,
                    current,
                    rows,
                    query,
                    _watch: watch,
                });
            }
        }
        cx.notify();
    }

    fn project_visit(&self, visit: EntityId) -> Option<&Picker> {
        self.project_picker
            .as_ref()
            .filter(|p| p.query.entity_id() == visit && self.panel == Panel::Projects)
    }

    fn return_from_projects(&mut self, visit: EntityId, w: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.project_visit(visit) else {
            return;
        };
        if picker.agent.is_some() {
            self.close_panel();
            self.notice.clear();
            self.focus_agent_project_draft(w, cx);
        } else {
            self.page(Page::Chat, w, cx);
        }
    }

    fn apply_chat_project(
        &mut self,
        visit: EntityId,
        choice: Choice,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.project_visit(visit) else {
            return;
        };
        if picker.query.read(cx).is_composing() {
            self.notice = ime::FINISH.into();
            cx.notify();
            return;
        }
        let owner = picker.owner;
        let agent = picker.agent.clone();
        let current = picker.current.clone();
        let expected = picker.revision;
        let selected = match &choice {
            Choice::Existing(i) => {
                let Some(row) = picker.rows.get(*i) else {
                    return;
                };
                Some(row.clone())
            }
            Choice::Create(name)
                if name.is_empty() || name != picker.query.read(cx).value().trim() =>
            {
                return;
            }
            _ => None,
        };
        let apply = || -> Result<()> {
            self.check_chat_project(owner, agent.as_ref(), cx)?;
            if agent.is_some() {
                let db = self.local.as_ref().ok_or("工作区已关闭")?;
                if db.quick_projects()?.0 != expected {
                    return Err("项目列表已变化，请刷新后重选。".into());
                }
                if !matches!(choice, Choice::Create(_))
                    && current.as_ref().map(|p| &p.0) == selected.as_ref().map(|p| &p.0)
                {
                    self.return_from_projects(visit, w, cx);
                    return Ok(());
                }
                self.stash(cx)?;
            }
            let db = self.local.as_mut().ok_or("工作区已关闭")?;
            let mut revision = expected;
            let target = if let Choice::Create(name) = choice {
                let p = db.quick_create_project(&name, revision)?;
                self.host.quick_projects_changed(db);
                revision += 1;
                Some(p)
            } else {
                selected
            };
            if let Some(source) = agent {
                return self.switch_agent_project(source, target.map(|p| p.0), revision, w, cx);
            }
            if let Err(e) = db.set_main_project(owner, target, revision) {
                return Err(if revision > expected {
                    format!("已创建项目，归属未更改。请刷新后重选。{e}")
                } else {
                    e
                });
            }
            if owner != 0 {
                self.host.updated(db, owner);
                self.host.quick_projects_changed(db);
            }
            self.refresh(cx);
            self.reveal_history_selection();
            self.page(Page::Chat, w, cx);
            Ok(())
        };
        if let Err(e) = apply() {
            self.notice = e;
            cx.notify();
        }
    }

    pub(super) fn chat_project_picker(&self, p: &Picker, cx: &Context<Self>) -> Div {
        let visit = p.query.entity_id();
        let query = p.query.read(cx).value().trim().to_owned();
        let needle = query.to_lowercase();
        let mut list = v_flex()
            .id("chat-project-list")
            .overflow_y_scroll()
            .w_full()
            .flex_1()
            .min_h_0()
            .gap_1();
        let mut counts = HashMap::new();
        for (_, name) in &p.rows {
            *counts.entry(name).or_insert(0usize) += 1;
        }
        let mut found = false;
        let mut exact = false;
        for (i, (id, name)) in p.rows.iter().enumerate() {
            if !name.to_lowercase().contains(&needle) {
                continue;
            }
            found = true;
            exact |= query == *name;
            let selected = p.current.as_ref().is_some_and(|x| x.0 == *id);
            let label = if counts[name] > 1 {
                format!("{name} · {}", id.chars().take(8).collect::<String>())
            } else {
                name.clone()
            };
            list = list.child(
                Button::new(("chat-project-row", i))
                    .ghost()
                    .h(px(38.))
                    .w_full()
                    .flex_none()
                    .justify_start()
                    .icon(icon(if selected { "folder-open" } else { "folder" }))
                    .when(selected, |b| b.bg(cx.theme().accent))
                    .accessibility_label(label.clone())
                    .tooltip(label.clone())
                    .child(div().min_w_0().flex_1().truncate().child(label))
                    .when(selected, |b| b.child(icon("check")))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.apply_chat_project(visit, Choice::Existing(i), w, cx)
                    })),
            );
        }
        if !found {
            list = list.child(
                muted(
                    if query.is_empty() {
                        "输入名称，创建第一个项目。"
                    } else {
                        "没有匹配的项目。"
                    },
                    cx,
                )
                .p_3(),
            );
        }
        let current = p.current.as_ref().map_or("项目外", |p| p.1.as_str());
        let create = if p.agent.is_some() {
            "新建并切换"
        } else if p.owner == 0 {
            "新建并选择"
        } else {
            "新建并移入"
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .max_w(px(620.))
            .mx_auto()
            .p_4()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("选择项目"))
                    .child(
                        Button::new("chat-project-back")
                            .small()
                            .ghost()
                            .label(if p.agent.is_some() {
                                "返回外部助手"
                            } else {
                                "返回对话"
                            })
                            .on_click(
                                cx.listener(move |s, _, w, cx| {
                                    s.return_from_projects(visit, w, cx)
                                }),
                            ),
                    ),
            )
            .child(muted(
                if let Some(agent) = &p.agent {
                    agent.hint()
                } else if p.owner == 0 {
                    "发送第一条消息后归入项目。项目只用于整理对话。"
                } else {
                    "选择后立即移动整段对话。草稿和附件会保留。"
                },
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .id("chat-project-query")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&p.query)),
                    )
                    .child(
                        Button::new("chat-project-create")
                            .primary()
                            .label(create)
                            .disabled(exact || query.is_empty() || query.chars().count() > 80)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.apply_chat_project(visit, Choice::Create(query.clone()), w, cx)
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        muted(format!("当前 · {current}"), cx)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        Button::new("chat-project-refresh")
                            .small()
                            .ghost()
                            .label("刷新")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                let Some(p) = s.project_visit(visit) else {
                                    return;
                                };
                                if p.query.read(cx).is_composing() {
                                    s.notice = ime::FINISH.into();
                                    cx.notify();
                                    return;
                                }
                                s.open_project_picker(p.owner, p.agent.clone(), w, cx)
                            })),
                    )
                    .child(
                        Button::new("chat-project-none")
                            .small()
                            .label(if p.agent.is_some() {
                                "在项目外新开对话"
                            } else {
                                "移至项目外"
                            })
                            .disabled(p.current.is_none())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.apply_chat_project(visit, Choice::None, w, cx)
                            })),
                    ),
            )
            .child(list)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Page, Panel, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, px, test::TestWindowExt};

    #[gpui_kit::test]
    fn composer_shortcuts_preserve_the_unsent_draft(cx: &mut TestAppContext) {
        for compact in [true, false] {
            let (window, app) = fixture(cx, compact);
            cx.update_window(window, |_, w, cx| {
                app.update(cx, |s, cx| s.set_input("待发送".into(), w, cx));
                w.render_frame(cx);
                for id in [
                    "composer-project",
                    "composer-mcp",
                    "composer-skill",
                    "choose",
                    "submit",
                ] {
                    let el = w.find(id);
                    let b = el.bounds();
                    assert!(
                        el.visible()
                            && b.left() >= px(0.)
                            && b.right() <= w.viewport_size().width
                            && b.bottom() <= w.viewport_size().height,
                        "{id} {b:?}"
                    );
                }
                for (id, skill) in [("composer-mcp", false), ("composer-skill", true)] {
                    w.click(id, cx);
                    w.render_frame(cx);
                    let s = app.read(cx);
                    assert!(s.page == Page::Resources);
                    let hub = s.studio.tools.hub.as_ref().unwrap();
                    assert_eq!(hub.skill, skill);
                    assert!(hub.tab == crate::hub::Tab::Installed);
                    assert!(hub.pending.is_none());
                    w.click("back", cx);
                    w.render_frame(cx);
                    assert!(app.read(cx).page == Page::Chat);
                }
                w.click("composer-project", cx);
                w.render_frame(cx);
                w.click("chat-project-query", cx);
                w.input("六月", cx);
                w.render_frame(cx);
                w.click("chat-project-create", cx);
                w.render_frame(cx);
                let db = app.read(cx).local.as_ref().unwrap();
                assert_eq!(db.draft_project.as_ref().unwrap().1, "六月");
                assert!(db.list("", false).unwrap().is_empty());
                w.click("composer-project", cx);
                w.render_frame(cx);
                w.click("chat-project-none", cx);
                w.render_frame(cx);
                assert!(app.read(cx).local.as_ref().unwrap().draft_project.is_none());
                w.click("composer-project", cx);
                w.render_frame(cx);
                w.click(("chat-project-row", 0usize), cx);
                w.render_frame(cx);
                let s = app.read(cx);
                assert!(s.panel == Panel::None);
                assert_eq!(s.input.read(cx).value().as_str(), "待发送");
                assert_eq!(
                    s.local.as_ref().unwrap().draft_project.as_ref().unwrap().1,
                    "六月"
                );
            })
            .unwrap();
        }
    }
}
