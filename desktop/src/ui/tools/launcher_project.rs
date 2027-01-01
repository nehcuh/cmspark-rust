//! Choosing a different project starts a separate ACP chat. The connection
//! determines the working directory, independently of the chat's project.
use super::*;
use crate::execution::profile::Profile;
use agents::Owner;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::ui) struct AgentProject {
    owner: Owner,
    profile: Profile,
    session: Option<uuid::Uuid>,
    editor: EntityId,
    question: gpui_kit::SharedString,
    intent: &'static str,
}

impl AgentProject {
    pub(in crate::ui) fn hint(&self) -> &'static str {
        if self.session.is_some() {
            "切换项目会结束当前连续会话并新开对话。只带入本次问题和任务类型，工作目录不变。"
        } else {
            "切换项目会新开对话。只带入本次问题和任务类型，原对话和工作目录不变。"
        }
    }
}

impl Workspace {
    fn agent_project_source(&self, cx: &App) -> Option<AgentProject> {
        let t = &self.studio.tools;
        if !self.dedicated_agent()
            || !self.tool_controls_available()
            || t.picker.is_some()
            || t.setup.is_some()
            || t.chooser.is_some()
            || self.archived
        {
            return None;
        }
        Some(AgentProject {
            owner: t.agent_owner.clone()?,
            profile: t.profiles.selected.clone()?,
            session: t.conversation.as_ref().map(|s| s.ticket),
            editor: t.agent.task.entity_id(),
            question: t.agent.task.read(cx).value(),
            intent: t.agent.intent_label(),
        })
    }

    pub(super) fn agent_project_button(&self, cx: &Context<Self>) -> Button {
        let source = self.agent_project_source(cx);
        let label = self.selected_project_name().unwrap_or("项目外");
        Button::new("acp-project")
            .small()
            .ghost()
            .icon(icon("folder").size(px(14.)))
            .max_w(px(156.))
            .child(div().min_w_0().truncate().child(label.to_owned()))
            .accessibility_label(format!("切换项目 · {label}"))
            .tooltip(format!("当前项目 · {label}，切换项目不改变工作目录"))
            .disabled(source.is_none() || self.unread_draft || self.sending())
            .on_click(cx.listener(move |s, _, w, cx| {
                if s.panel == Panel::None
                    && let Some(source) = &source
                {
                    s.open_project_picker(source.owner.thread, Some(source.clone()), w, cx);
                }
            }))
    }

    pub(in crate::ui) fn check_agent_project(&self, source: &AgentProject, cx: &App) -> Result<()> {
        if self.studio.tools.agent.task.read(cx).is_composing() {
            return Err(crate::ime::FINISH.into());
        }
        let db = self.local.as_ref().ok_or("工作区已关闭")?;
        if self.agent_project_source(cx).as_ref() != Some(source)
            || Owner::read(db)? != source.owner
            || !source.profile.current_in(db)
        {
            return Err("对话、助手或问题已变化，请返回后重新选择项目。".into());
        }
        if source.owner.thread != 0 {
            db.check_acp_thread(source.owner.thread, source.owner.project.as_deref())?;
        }
        Ok(())
    }

    pub(in crate::ui) fn focus_agent_project_draft(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dedicated_agent()
            && self.tool_controls_available()
            && self.agent_scope_current(w, cx)
        {
            self.studio
                .tools
                .agent
                .task
                .update(cx, |i, cx| i.focus(w, cx));
        }
        cx.notify();
    }

    pub(in crate::ui) fn switch_agent_project(
        &mut self,
        source: AgentProject,
        project: Option<String>,
        revision: i64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let db = self.local.as_ref().ok_or("工作区已关闭")?;
        let id = db.new_acp_thread(project.as_deref().map(|id| (id, revision)))?;
        if project.is_some() {
            self.host.quick_projects_changed(db);
        }
        // Select only after insertion succeeds. This ends the old connection
        // and loads a different main editor without consuming its draft.
        self.choose_stashed(&id.to_string(), w, cx);
        if self.local.as_ref().is_none_or(|db| db.selected != id) {
            return Err("已创建对话，请从历史列表打开。原草稿已保留。".into());
        }
        if !self.history_query(cx).is_empty() && !self.search.read(cx).is_composing() {
            self.search.update(cx, |i, cx| i.set_value("", w, cx));
        }
        self.refresh(cx);
        self.reveal_history_selection();
        self.page(Page::Resources, w, cx);
        self.open_tool_mode(Mode::Agent, w, cx);
        let tools = &mut self.studio.tools;
        if tools.agent_owner.as_ref()
            != Some(&Owner {
                thread: id,
                project,
            })
            || self
                .local
                .as_ref()
                .is_none_or(|db| !source.profile.current_in(db))
        {
            return Err("已新开对话，请重新核对项目和助手。原草稿已保留。".into());
        }
        tools.select(Some(source.profile), w, cx);
        tools.agent.match_intent(source.intent);
        tools.agent.replace_question(source.question, w, cx);
        tools.agent.task.update(cx, |field, cx| field.focus(w, cx));
        self.persist_agent_draft(cx);
        cx.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Page, Panel, Profile, store};
    use crate::execution::{
        fixture_project,
        profile::{self, Target},
    };
    use gpui_kit::AppContext;
    use gpui_kit::{TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn acp_project_picker_only_copies_the_question_and_intent(cx: &mut TestAppContext) {
        let dir = fixture_project();
        let program = dir
            .path()
            .join(format!("fake{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&program, b"#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let entry = Profile::new(
            "kimi",
            Target::Program {
                agent: true,
                program,
                root: dir.path().to_owned(),
                args: "[]".into(),
            },
            false,
            "",
            "",
        )
        .unwrap();
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            w.activate_window();
            let (origin, session) = app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                profile::change(db, &entry, false).unwrap();
                let a = db.quick_create_project("项目甲", 0).unwrap();
                db.set_main_project(0, Some(a.clone()), 1).unwrap();
                s.set_input("普通对话草稿".into(), w, cx);
                s.page(Page::Resources, w, cx);
                s.open_agent_chat(w, cx);
                let t = &mut s.studio.tools;
                t.agent.match_intent("请求仅审查");
                t.agent
                    .task
                    .update(cx, |i, cx| i.set_value("审查导出", w, cx));
                s.start_conversation(None, cx).unwrap();
                (a, s.studio.tools.conversation.as_ref().unwrap().ticket)
            });
            w.render_frame(cx);
            // Cancel and reselecting the same project preserve the live lease.
            for id in [
                gpui_kit::ElementId::from("chat-project-back"),
                ("chat-project-row", 0usize).into(),
            ] {
                w.click("acp-project", cx);
                w.render_frame(cx);
                w.click(id, cx);
                w.render_frame(cx);
                let s = app.read(cx);
                assert!(
                    s.dedicated_agent() && s.panel == Panel::None,
                    "{}",
                    s.notice
                );
                assert_eq!(
                    s.studio.tools.conversation.as_ref().unwrap().ticket,
                    session
                );
                assert!(
                    s.local
                        .as_ref()
                        .unwrap()
                        .list("", false)
                        .unwrap()
                        .is_empty()
                );
            }
            w.click("acp-project", cx);
            w.render_frame(cx);
            app.update(cx, |s, cx| {
                s.studio
                    .tools
                    .agent
                    .task
                    .update(cx, |i, cx| i.set_value("审查导出和筛选", w, cx));
            });
            w.click("chat-project-none", cx);
            w.render_frame(cx);
            assert!(app.read(cx).panel == Panel::Projects);
            w.click("chat-project-back", cx);
            w.render_frame(cx);
            assert_eq!(
                app.read(cx)
                    .studio
                    .tools
                    .conversation
                    .as_ref()
                    .unwrap()
                    .ticket,
                session
            );
            w.click("acp-project", cx);
            w.render_frame(cx);
            w.click("chat-project-query", cx);
            w.input("项目乙", cx);
            w.render_frame(cx);
            w.click("chat-project-create", cx);
            w.render_frame(cx);
            let (first, project) = app.update(cx, |s, cx| {
                assert!(
                    s.dedicated_agent() && s.panel == Panel::None,
                    "{}",
                    s.notice
                );
                let db = s.local.as_ref().unwrap();
                let thread = db.selected;
                assert_ne!(thread, 0);
                assert_eq!(db.draft_project.as_ref(), Some(&origin));
                let (project, name) = db
                    .quick_project(&db.public_id(thread).unwrap())
                    .unwrap()
                    .unwrap();
                assert_eq!(name, "项目乙");
                let t = &s.studio.tools;
                assert!(t.conversation.is_none() && t.pending.is_none());
                assert!(t.profiles.selected.as_ref() == Some(&entry));
                assert_eq!(t.agent.intent_label(), "请求仅审查");
                assert_eq!(t.agent.task.read(cx).value().as_str(), "审查导出和筛选");
                assert_eq!(
                    t.agent.task.read(cx).selected_range().end,
                    "审查导出和筛选".len()
                );
                assert!(!t.prepare(cx).unwrap().preview.contains("普通对话草稿"));
                let mut turn = store::acp_history::Entry {
                    job: 1,
                    session: None,
                    name: entry.name.clone(),
                    connection_id: Some(entry.connection_id().to_owned()),
                    intent: "请求仅审查".into(),
                    goal: "历史问题".into(),
                    tools: vec![],
                    response: None,
                    status: "处理中".into(),
                };
                db.save_acp_entry(thread, Some(&project), &turn).unwrap();
                turn.response = Some("旧项目回答".into());
                turn.status = "已完成".into();
                db.save_acp_entry(thread, Some(&project), &turn).unwrap();
                s.refresh_panel_acp_history(thread, cx);
                (thread, project)
            });
            w.render_frame(cx);
            w.click("acp-continue", cx);
            w.render_frame(cx);
            assert!(app.read(cx).studio.tools.agent.transcript.carry.is_some());
            w.click("acp-repair", cx);
            w.render_frame(cx);
            w.click("acp-setup-back", cx);
            w.render_frame(cx);
            assert!(app.read(cx).studio.tools.agent.transcript.carry.is_some());
            w.click("acp-project", cx);
            w.render_frame(cx);
            // Another window created a project. The old "outside" choice
            // must validate the revision even though it has no target ID.
            app.update(cx, |s, _| {
                let db = s.local.as_ref().unwrap();
                db.quick_create_project("项目丙", db.quick_projects().unwrap().0)
                    .unwrap();
            });
            w.click("chat-project-none", cx);
            w.render_frame(cx);
            assert_eq!(app.read(cx).local.as_ref().unwrap().selected, first);
            w.click("chat-project-refresh", cx);
            w.render_frame(cx);
            w.click("chat-project-none", cx);
            w.render_frame(cx);
            app.update(cx, |s, cx| {
                let db = s.local.as_ref().unwrap();
                let second = db.selected;
                assert_ne!(second, first);
                assert_eq!(db.list("", false).unwrap().len(), 2);
                assert_eq!(
                    db.acp_history(first, Some(&project), None).unwrap().len(),
                    1
                );
                let t = &mut s.studio.tools;
                assert!(t.agent_owner.as_ref().unwrap().project.is_none());
                assert!(!t.agent.transcript.has_turns() && t.agent.transcript.carry.is_none());
                assert!(!t.prepare(cx).unwrap().preview.contains("旧项目回答"));
                t.pending = Some(t.prepare(cx).unwrap());
                assert!(s.agent_project_source(cx).is_none());
                s.choose("0", w, cx);
                assert_eq!(s.input.read(cx).value().as_str(), "普通对话草稿");
                assert_eq!(s.local.as_ref().unwrap().draft_project, Some(origin));
                s.page(Page::Resources, w, cx);
                assert_eq!(
                    s.studio.tools.agent.task.read(cx).value().as_str(),
                    "审查导出和筛选"
                );
                // Return through an unsent project row after the normal
                // composer was opened. No assistant or approval is replayed.
                s.choose(&second.to_string(), w, cx);
                s.open_saved_agent_thread(w, cx);
                assert!(s.dedicated_agent(), "{}", s.notice);
                let tools = &s.studio.tools;
                assert!(tools.profiles.selected.as_ref() == Some(&entry));
                assert_eq!(tools.agent.task.read(cx).value().as_str(), "审查导出和筛选");
                assert_eq!(tools.agent.intent_label(), "请求仅审查");
                assert!(tools.pending.is_none() && tools.conversation.is_none());
                assert!(s.studio.runtime.running().is_empty());
            });
        })
        .unwrap();
    }
}
