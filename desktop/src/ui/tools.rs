//! Manual invocations. The preview owns the entire request and replaces
//! the editor. Responses are only plain text and never interpreted as actions.
use super::studio::{box_view, heading};
use super::*;
use crate::{
    execution::{Mode, Prepared},
    runtime::Request,
    store::jobs::Service,
};
use std::path::PathBuf;
mod access;
mod activity;
mod agents;
mod center;
mod chat;
mod conversation;
mod dialogue;
mod launcher;
pub(super) mod launcher_project;
mod npm;
mod profiles;
mod queue;
mod settings;
#[cfg(target_os = "macos")]
mod terminal;

#[derive(Clone, Copy)]
enum ToolPath {
    Program,
    Directory,
    Script,
}

impl Prepared {
    pub(crate) fn approval_scope(&self) -> &'static str {
        if self.mode == Mode::Agent {
            "请在 90 秒内决定。读取请求需另行核对，写入和终端请求会被拒绝。程序仍可用当前账户访问网络和其他目录。"
        } else if self.via_http() {
            "向所列服务发送初始化、目录查询和本次操作。服务可能产生外部更改。结束时尝试关闭本次会话。批准在 90 秒内有效。"
        } else {
            "程序拥有当前账户的权限，可访问网络和目录外的文件。请确认程序来源和参数可信。工作目录只指定起始位置。批准在 90 秒内有效。"
        }
    }
}

impl Mode {
    pub(crate) fn mcp_actions() -> impl Iterator<Item = (Self, &'static str)> {
        Self::ALL.into_iter().filter_map(|mode| {
            let label = match mode {
                Self::List => "查询能力",
                Self::Call => "调用工具",
                Self::Read => "读取资源",
                Self::Prompt => "获取提示词",
                Self::Terminal | Self::Agent => return None,
            };
            Some((mode, label))
        })
    }
}

pub struct Tools {
    access: access::Controls,
    agents: agents::Discovery,
    chooser: Option<launcher::Chooser>,
    setup: Option<launcher::Setup>,
    agent: agents::AgentForm,
    agent_owner: Option<agents::Owner>,
    agent_drafts: std::collections::HashMap<agents::Owner, agents::AgentForm>,
    pub(crate) hub: Option<crate::hub::Hub>,
    npm: Option<npm::Setup>,
    pub show: bool,
    mode: Mode,
    advanced: bool,
    picker: Option<uuid::Uuid>,
    http: bool,
    endpoint: Entity<TextareaState>,
    program: Option<PathBuf>,
    directory: Option<PathBuf>,
    arguments: Entity<TextareaState>,
    target: Entity<TextareaState>,
    content: Entity<TextareaState>,
    pub pending: Option<Prepared>,
    expanded_request: Option<uuid::Uuid>,
    direct_request: Option<uuid::Uuid>,
    last_desktop_job: Option<u64>,
    profiles: profiles::Profiles,
    #[cfg(target_os = "macos")]
    terminal: Option<terminal::State>,
    conversation: Option<conversation::Selection>,
    reconnect: Option<conversation::Reconnect>,
}
impl Tools {
    pub(in crate::ui) fn mode(&self) -> Mode {
        self.mode
    }
    pub fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            access: Default::default(),
            agents: Default::default(),
            chooser: None,
            setup: None,
            agent: agents::AgentForm::new(w, cx),
            agent_owner: None,
            agent_drafts: Default::default(),
            hub: None,
            npm: None,
            show: !cfg!(target_os = "macos"),
            mode: Mode::Terminal,
            advanced: false,
            picker: None,
            http: false,
            endpoint: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(1, 3)
                    .placeholder("MCP 地址，如 https://example.org/mcp")
            }),
            program: None,
            directory: None,
            pending: None,
            expanded_request: None,
            direct_request: None,
            last_desktop_job: None,
            profiles: Default::default(),
            #[cfg(target_os = "macos")]
            terminal: None,
            conversation: None,
            reconnect: None,
            arguments: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(1, 4)
                    .placeholder(r#"启动参数数组，如 ["--version"]"#)
            }),
            target: cx.new(|cx| TextareaState::new(w, cx).auto_grow(1, 4)),
            content: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(1, 4)
                    .placeholder(r#"JSON 参数，如 {"query":"发布记录"}"#)
            }),
        }
    }
    fn change_operation(&mut self, mode: Mode, w: &mut Window, cx: &mut Context<Workspace>) {
        self.picker = None;
        self.mode = mode;
        // MCP fields belong to one operation. The ACP editor is separate so
        // replacing a connection does not clear a task or put it in an MCP request.
        for field in [&self.target, &self.content] {
            field.update(cx, |input, cx| input.set_value("", w, cx));
        }
    }

    fn prepare(&self, cx: &App) -> Result<Prepared> {
        let agent_prompt = if self.mode == Mode::Agent {
            Some(self.agent.prompt(cx)?)
        } else {
            None
        };
        self.prepare_target(agent_prompt.as_deref(), cx)
    }

    fn prepare_target(&self, agent_prompt: Option<&str>, cx: &App) -> Result<Prepared> {
        let target = self.target.read(cx).value();
        let target = agent_prompt.unwrap_or(&target);
        if let Some(entry) = &self.profiles.selected {
            let mut p = entry.prepare(self.mode, target, &self.content.read(cx).value())?;
            if let Some(selected) = &self.conversation {
                selected.link.attach(&mut p)?;
                if self.mode == Mode::Agent && selected.last_job.is_some() {
                    selected.bind_settings(&mut p)?;
                }
            }
            return Ok(p);
        }
        if self.mode.mcp() && self.http {
            return Prepared::http(
                self.mode,
                &self.endpoint.read(cx).value(),
                target,
                &self.content.read(cx).value(),
            );
        }
        Prepared::inspect(
            self.mode,
            self.program.as_deref().ok_or("请选择可信的可执行文件")?,
            self.directory.as_deref().ok_or("请选择工作目录")?,
            &self.launch_arguments(cx)?,
            target,
            &self.content.read(cx).value(),
        )
    }
}
impl Workspace {
    fn tool_controls_available(&self) -> bool {
        self.local.is_some()
            && !self.disconnected
            && !self.studio.quitting
            && !self.studio.migration.busy()
            && !self.studio.runtime.busy(Service::Tools)
            && self.held_agent().is_none()
            && self.plugin_review().is_none()
            && self.studio.tools.form_available()
    }

    fn can_switch_tool_mode(&self) -> bool {
        self.page == Page::Resources && self.can_open_tool_settings()
    }

    pub(crate) fn can_open_tool_settings(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.studio.mac.desktop.busy() || self.studio.mac.desktop.review().is_some() {
            return false;
        }
        self.tool_controls_available() && self.studio.tools.conversation.is_none()
    }

    pub(in crate::ui) fn open_tool_mode(
        &mut self,
        mode: Mode,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Resources || self.local.is_none() || self.studio.quitting {
            return;
        }
        if !self.can_switch_tool_mode() {
            if self.plugin_review().is_some() && self.studio.tools.hub.is_none() {
                self.studio.tools.show = true;
            }
            self.notice = "请先完成或取消当前操作，再切换工具。".into();
            cx.notify();
            return;
        }
        self.notice.clear();
        self.studio.cancel_approvals();
        let tools = &mut self.studio.tools;
        tools.show = true;
        tools.select(None, w, cx);
        tools.mode = mode;
        tools.advanced = mode.mcp() && mode != Mode::List;
        self.load_profiles();
        if mode == Mode::Agent {
            self.discover_agents(cx);
        }
        cx.notify();
    }

    fn can_choose_tool_path(&self) -> bool {
        let t = &self.studio.tools;
        self.tool_form_current() && t.profiles.selected.is_none() && !(t.mode.mcp() && t.http)
    }

    fn choose_tool_path(&mut self, path: ToolPath, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_choose_tool_path()
            || matches!(path, ToolPath::Script)
                && self.studio.tools.npm.as_ref().is_none_or(|f| f.advanced)
        {
            return;
        }
        // Navigation, changing connection and a newer picker all retire the old dialog.
        let ticket = uuid::Uuid::new_v4();
        self.studio.tools.picker = Some(ticket);
        let folder = matches!(path, ToolPath::Directory);
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some(
                match path {
                    ToolPath::Directory => "设为工作目录",
                    ToolPath::Program => "选择可信程序",
                    ToolPath::Script => "选择已安装包的入口脚本",
                }
                .into(),
            ),
        });
        cx.spawn_in(w, async move |this, cx| {
            let selected = pick.await;
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                if s.studio.tools.picker != Some(ticket) {
                    return;
                }
                s.studio.tools.picker = None;
                if !s.can_choose_tool_path() {
                    return;
                }
                let tools = &mut s.studio.tools;
                match selected {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        s.notice.clear();
                        if let Some(state) = &mut tools.setup {
                            state.problem = None;
                        }
                        match path {
                            ToolPath::Directory => {
                                tools.directory = paths.pop();
                                #[cfg(windows)]
                                if let Some(dir) = tools.directory.as_deref()
                                    && crate::library::policy::root(dir).is_none()
                                {
                                    // Never reuse the old cwd after a rejected change.
                                    tools.directory = None;
                                    s.notice = crate::execution::PROTECTED_ROOT.into();
                                }
                            }
                            ToolPath::Program => {
                                let next = paths.pop();
                                if tools.mode == Mode::Agent
                                    && tools.program != next
                                    && tools.program.is_some()
                                {
                                    // Raw arguments and directory were chosen for a different program.
                                    tools.directory = None;
                                    tools.arguments.update(cx, |v, cx| v.set_value("", w, cx));
                                }
                                tools.program = next;
                            }
                            ToolPath::Script => {
                                if let Some(form) = &mut tools.npm
                                    && let Err(reason) = form.select_script(paths.remove(0))
                                {
                                    s.notice = reason;
                                }
                            }
                        }
                    }
                    Ok(Ok(_)) => return,
                    _ => s.notice = "无法打开系统选择器".to_string(),
                }
                cx.notify()
            });
        })
        .detach()
    }
    pub(super) fn tool_switch(&self, cx: &Context<Self>) -> Div {
        h_flex()
            .gap_1()
            .flex_wrap()
            .children(
                [(false, "本机资料"), (true, "程序与工具")]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (show, label))| {
                        Button::new(("resource-section", i))
                            .label(label)
                            .small()
                            .when_else(
                                self.studio.tools.hub.is_none() && show == self.studio.tools.show,
                                |b| b.primary(),
                                |b| b.ghost(),
                            )
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.studio.cancel_approvals();
                                s.studio.tools.show = show;
                                s.notice.clear();
                                if show {
                                    s.load_profiles();
                                }
                                cx.notify()
                            }))
                    }),
            )
            .child(
                Button::new("capability-center")
                    .small()
                    .icon(icon("grid-2x2"))
                    .label("能力中心")
                    .when_else(
                        self.studio.tools.hub.as_ref().is_some_and(|h| !h.knowledge),
                        |b| b.primary(),
                        |b| b.ghost(),
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.open_hub(w, cx))),
            )
            .child(
                Button::new("desktop-knowledge")
                    .small()
                    .label("知识库")
                    .when_else(
                        self.studio.tools.hub.as_ref().is_some_and(|h| h.knowledge),
                        |b| b.primary(),
                        |b| b.ghost(),
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.open_knowledge(None, w, cx))),
            )
    }
    fn tool_tabs(&self, cx: &Context<Self>) -> Div {
        let current = self.studio.tools.mode;
        h_flex().gap_1().flex_wrap().children(
            [
                (Mode::Terminal, "命令行"),
                (Mode::List, "MCP"),
                (Mode::Agent, "ACP 智能体"),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (mode, label))| {
                let active = current == mode || (mode.mcp() && current.mcp());
                Button::new(("tool-mode", i))
                    .small()
                    .label(label)
                    .when_else(active, |b| b.primary(), |b| b.ghost())
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if !active && s.studio.tools.show && s.studio.tools.hub.is_none() {
                            s.open_tool_mode(mode, w, cx);
                        }
                    }))
            }),
        )
    }

    fn tool_form_current(&self) -> bool {
        self.page == Page::Resources
            && self.tool_controls_available()
            && self.studio.tools.show
            && self.studio.tools.hub.is_none()
    }

    fn mcp_connection(&self, cx: &Context<Self>) -> Div {
        let t = &self.studio.tools;
        h_flex()
            .gap_2()
            .flex_wrap()
            .justify_between()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("连接 MCP 服务"),
            )
            .child(
                Button::new("mcp-discover")
                    .small()
                    .icon(icon("grid-2x2"))
                    .label("发现与安装")
                    .disabled(!t.plugin_idle())
                    .on_click(cx.listener(|s, _, w, cx| s.open_hub_kind(false, w, cx))),
            )
    }

    fn mcp_transport(&self, cx: &Context<Self>) -> Div {
        let t = &self.studio.tools;
        h_flex().gap_1().flex_wrap().children(
            [(false, "本机程序"), (true, "HTTP 服务")]
                .into_iter()
                .enumerate()
                .map(|(i, (remote, label))| {
                    Button::new(("mcp-transport", i))
                        .small()
                        .label(label)
                        .when_else(remote == t.http, |b| b.primary(), |b| b.ghost())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            let t = &s.studio.tools;
                            if !s.tool_form_current()
                                || !t.mode.mcp()
                                || t.http == remote
                                || t.profiles.selected.is_some()
                            {
                                return;
                            }
                            s.studio.tools.select(None, w, cx);
                            s.studio.tools.http = remote;
                            s.notice.clear();
                            cx.notify();
                        }))
                }),
        )
    }

    fn mcp_operations(&self, cx: &Context<Self>) -> Div {
        let t = &self.studio.tools;
        v_flex()
            .gap_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .pt_2()
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .flex_wrap()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("使用此连接"))
                    .child(
                        Button::new("mcp-advanced")
                            .small()
                            .ghost()
                            .icon(icon(if t.advanced {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            }))
                            .label(if t.advanced {
                                "收起高级操作"
                            } else {
                                "高级操作"
                            })
                            .on_click(cx.listener(|s, _, w, cx| {
                                if !s.tool_form_current() || !s.studio.tools.mode.mcp() {
                                    return;
                                }
                                let t = &mut s.studio.tools;
                                t.advanced = !t.advanced;
                                if !t.advanced {
                                    t.change_operation(Mode::List, w, cx);
                                }
                                s.notice.clear();
                                cx.notify();
                            })),
                    ),
            )
            .when(t.advanced, |v| {
                v.child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .children(Mode::mcp_actions().enumerate().map(|(i, (mode, label))| {
                            Button::new(("mcp-operation", i))
                                .small()
                                .label(label)
                                .when_else(mode == t.mode, |b| b.primary(), |b| b.ghost())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    let t = &s.studio.tools;
                                    if !s.tool_form_current()
                                        || !t.advanced
                                        || !t.mode.mcp()
                                        || t.mode == mode
                                    {
                                        return;
                                    }
                                    s.studio.tools.change_operation(mode, w, cx);
                                    s.notice.clear();
                                    cx.notify();
                                }))
                        })),
                )
            })
            .when(t.mode == Mode::List && !t.advanced, |v| {
                v.child(muted(
                    "先查询可用的工具、资源和提示词。需要手动调用时，展开高级操作。",
                    cx,
                ))
            })
    }

    fn review_heading(
        &self,
        title: &'static str,
        id: uuid::Uuid,
        agent: bool,
        cx: &Context<Self>,
    ) -> Div {
        let expanded = self.studio.tools.expanded_request == Some(id);
        h_flex()
            .justify_between()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .when(agent, |row| {
                row.child(
                    Button::new("acp-review-detail")
                        .small()
                        .label(if expanded {
                            "返回摘要"
                        } else {
                            "查看完整请求"
                        })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.studio.tools.expanded_request = (!expanded).then_some(id);
                            cx.notify();
                        })),
                )
            })
    }

    pub(super) fn tools_view(&self, cx: &Context<Self>) -> Div {
        let rt = &self.studio.runtime;
        let t = &self.studio.tools;
        if let Some(active) = self.running_acp(cx) {
            return active;
        }
        let (glyph, title, sub) = match (self.studio.tool_settings, t.mode) {
            (_, Mode::Agent) if t.profiles.selected.is_some() => (
                "terminal",
                "外部助手对话",
                "选择单次运行或连续对话。文件读取另行决定。",
            ),
            (_, Mode::Agent) => (
                "terminal",
                "ACP 智能体",
                "选择已保存的助手，或配置本机助手和工作目录。",
            ),
            (true, mode) if mode.mcp() => (
                "plug",
                "MCP 连接",
                "添加服务或选择已保存的连接。需要查询或调用时再核对并运行。",
            ),
            _ => (
                "terminal",
                "程序与工具",
                "每次运行前请核对程序、目标和参数。批准仅对本次操作有效。",
            ),
        };
        let mut panel = box_view(cx).child(heading(glyph, 0x247b72, title, sub, cx));
        if rt.busy(Service::Tools) {
            return panel.child(self.progress(Service::Tools, cx));
        }
        #[cfg(target_os = "macos")]
        if let Some(card) = self.terminal_card(cx) {
            return panel.child(card);
        }
        if let Some((id, name)) = self.held_agent() {
            return panel
                .children(self.acp_receipt(true, cx))
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .flex_wrap()
                        .child(format!("ACP · {name} · 可在 Chrome 追问"))
                        .child(
                            Button::new("end-agent")
                                .label("结束会话")
                                .on_click(cx.listener(move |s, _, _, cx| s.end_agent(id, cx))),
                        ),
                )
                .child(muted(
                    "保留本机进程与上下文。每轮都要单独核对，空闲 5 分钟会自动关闭。",
                    cx,
                ))
                .when_some(self.tool_response(), |v, text| {
                    v.child(
                        div()
                            .id("agent-response")
                            .max_h(px(300.))
                            .overflow_y_scroll()
                            .p_3()
                            .rounded(px(9.))
                            .bg(cx.theme().muted)
                            .child(self.acp_markdown(rt.acp.as_ref().map_or(0, |a| a.job), text)),
                    )
                });
        }
        if let Some(form) = self.profile_editing(cx) {
            return panel.child(form);
        }
        if t.plugin_idle()
            && let Some(card) = self.plugin_card(cx)
        {
            return panel.child(card);
        }
        if let Some(p) = &t.pending {
            let ticket = p.ticket;
            let details = t.expanded_request == Some(ticket);
            let resume = p.resume.is_some();
            let eligible = p.mode == Mode::Agent && t.profiles.selected.is_some();
            let direct = eligible && t.direct_request == Some(ticket);
            let approve = if resume {
                if direct {
                    "接续并允许直接追问"
                } else {
                    "仅接续本轮"
                }
            } else if direct {
                "开始连续对话"
            } else {
                "仅批准本次"
            };
            let summary = p.agent_summary();
            let visible = summary.filter(|_| !details).unwrap_or(&p.preview);
            return panel
                .child(self.review_heading("确认运行范围", ticket, summary.is_some(), cx))
                .children(self.review_agent_settings(p, cx))
                .child(
                    div()
                        .id((
                            "command-preview",
                            gpui_kit::hash(&(ticket, details)) as usize,
                        ))
                        .max_h(px(if p.mode == Mode::Agent { 320. } else { 176. }))
                        .overflow_y_scroll()
                        .bg(cx.theme().muted)
                        .p_3()
                        .rounded(px(9.))
                        .child(visible.to_owned()),
                )
                .child(self.access_review(p,cx))
                .when(eligible, |v| {
                    v.child(
                        Switch::new("acp-direct-opt-in")
                            .small()
                            .label("后续允许直接追问")
                            .checked(direct)
                            .on_change(cx.listener(move |s, checked: &bool, w, cx| {
                                let t = &mut s.studio.tools;
                                if w.is_window_active()
                                    && t.pending.as_ref().is_some_and(|p| p.ticket == ticket)
                                {
                                    t.direct_request = (*checked).then_some(ticket);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(muted(if direct {
                        "保留本次进程。同一助手、目录和任务方式下可直接追问，切页、空闲 5 分钟或满 30 分钟结束。"
                    } else if t.conversation.is_some() {
                        "沿用当前进程，下一条消息仍需核对。"
                    } else {
                        "本轮完成后关闭进程，下次发送需重新核对。"
                    }, cx))
                })
                .child(
                    h_flex()
                        .gap_2()
                        .justify_between()
                        .w_full()
                        .child(
                            Button::new("deny-process")
                                .label("取消")
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    let t = &mut s.studio.tools;
                                    if !t.pending.as_ref().is_some_and(|p| p.ticket == ticket) {
                                        return;
                                    }
                                    if t.mode == Mode::Agent {
                                        t.discard_agent_review();
                                    } else {
                                        t.cancel();
                                    }
                                    cx.notify()
                                })),
                        )
                        .child(
                            Button::new("confirm-process")
                                .primary()
                                .label(approve)
                                .disabled(!p.can_confirm(ticket, 1))
                                .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                    if (s.studio.tools.direct_request == Some(ticket)) == direct {
                                        s.approve_launch(ticket, direct, e.click_count(), w, cx)
                                    }
                                })),
                        ),
                );
        }
        let choice = |kind: ToolPath, caption: &'static str, path: &Option<PathBuf>| {
            h_flex()
                .gap_2()
                .child(
                    Button::new(match kind {
                        ToolPath::Directory => "pick-cwd",
                        ToolPath::Program => "pick-program",
                        ToolPath::Script => "pick-npm-script",
                    })
                    .label(caption)
                    .small()
                    .on_click(cx.listener(move |s, _, w, cx| s.choose_tool_path(kind, w, cx))),
                )
                .child(
                    muted(
                        path.as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "尚未选择".into()),
                        cx,
                    )
                    .flex_1()
                    .min_w_0()
                    .truncate(),
                )
        };
        if !self.studio.tool_settings {
            panel = panel.child(self.tool_tabs(cx));
        }
        let own_turn = rt
            .acp
            .as_ref()
            .is_some_and(|a| t.last_desktop_job == Some(a.job));
        if !own_turn && let Some(receipt) = self.acp_receipt(false, cx) {
            panel = self.tool_reply(panel.child(receipt), cx);
        }
        #[cfg(target_os = "macos")]
        if t.mode == Mode::Terminal {
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(self.terminal_button(cx))
                    .child(muted("单独选择工作目录，只接受本机键入。", cx)),
            );
        }
        if t.mode.mcp() {
            panel = panel.child(self.mcp_connection(cx));
        }
        if t.mode != Mode::Terminal {
            panel = panel
                .when(t.mode != Mode::Agent || t.conversation.is_none(), |v| {
                    v.child(self.profiles_view(cx))
                })
                .when_some(self.conversation_controls(cx), |v, controls| {
                    v.child(controls)
                });
        }
        if t.profiles.selected.is_none() {
            if t.mode == Mode::Agent {
                panel = panel.child(self.agent_choices(cx));
            }
            if t.mode.mcp() {
                panel = panel.child(self.mcp_transport(cx));
                if let Some(form) = &t.npm {
                    panel = panel.child(self.npm_programs(form, cx));
                }
            }
            if t.mode.mcp() && t.http {
                panel = panel
                    .child(Textarea::new(&t.endpoint).aria_label("MCP 服务地址"))
                    .child(muted("支持公网 HTTPS 和本机回环 HTTP，不跟随跳转。需要 Bearer 凭据时，请先将 HTTPS 地址保存为连接。", cx));
            } else {
                panel = panel
                    .child(choice(ToolPath::Program, "选择程序", &t.program))
                    .child(choice(ToolPath::Directory, "工作目录", &t.directory))
                    .child(muted("工作目录是程序启动时所在的文件夹。程序可使用你的账户权限访问其他文件或联网。", cx));
                if let Some(form) = &t.npm {
                    panel = panel.child(self.npm_parameters(form, cx, choice));
                } else {
                    panel = panel.child(Textarea::new(&t.arguments).aria_label("启动参数"));
                }
            }
            if t.mode != Mode::Terminal {
                panel = panel.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(self.profile_button(cx))
                        .child(muted("只保存连接，暂不运行。", cx)),
                );
            }
        }
        if t.mode.mcp() {
            panel = panel.child(self.mcp_operations(cx));
        }
        let target = match t.mode {
            Mode::Call => Some("工具名称"),
            Mode::Read => Some("资源 URI"),
            Mode::Prompt => Some("提示词名称"),
            Mode::Agent | Mode::Terminal | Mode::List => None,
        };
        let preview_npm = t.npm.is_some() && t.profiles.selected.is_none() && t.mode == Mode::List;
        let direct = self.direct_turn();
        if let Some(history) = self.dialogue(None, cx) {
            panel = panel.child(history);
        }
        panel = panel
            .when(t.mode == Mode::Agent, |v| v.child(self.agent_task_form(cx)))
            .when_some(target, |v, label| {
                v.child(
                    v_flex()
                        .gap_1()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                        .child(Textarea::new(&t.target).aria_label(label)),
                )
            })
            .when(matches!(t.mode, Mode::Call | Mode::Prompt), |v| {
                v.child(Textarea::new(&t.content).aria_label("JSON 参数"))
            })
            .child(muted(
                match t.mode {
                    Mode::Agent if direct.is_some() && cfg!(target_os="macos") => "⌘ Enter 发送追问 · Enter 换行 · 读取请求仍由你决定",
                    Mode::Agent if direct.is_some() => "Ctrl + Enter 发送追问 · Enter 换行 · 读取请求仍由你决定",
                    Mode::Agent => "读取请求需逐次决定，写入和终端请求会被拒绝。外部程序仍有当前账户的权限。",
                    Mode::Terminal => "逐个传递参数。仅显示标准输出，超时 3 分钟。请勿填写凭据。",
                    _ if t.conversation.is_some() => {
                        "沿用已确认的服务进程，每次调用前重新核对目录、参数和凭据。"
                    }
                    _ if t.http => "批准后会向服务发送本次请求，服务可能更改外部数据。",
                    _ if preview_npm => "预览不会启动程序。核对后点「仅批准本次」才会启动并查询能力。请勿在参数中填写凭据。",
                    _ => "每次新建 MCP 会话。查询服务能力也会启动程序，请勿在启动参数中填写凭据。",
                },
                cx,
            ))
            .child(
                h_flex().gap_2().flex_wrap().when_some(direct, |row, owner| {
                    let goal = t.agent.task.read(cx).value();
                    row.child(Button::new("acp-send").primary().label("发送追问")
                        .disabled(goal.trim().is_empty())
                        .on_click(cx.listener(move|s,e:&ClickEvent,w,cx|{
                            s.submit_followup(owner, &goal, e.click_count(),w,cx)
                        })))
                }).child(
                    Button::new("prepare-process")
                        .label(if preview_npm {
                            "预览启动配置"
                        } else if t.mode == Mode::List {
                            "核对并查询能力"
                        } else {
                            "核对本次运行"
                        })
                        .disabled(t.profiles.selected.is_some() && !t.current(self.local.as_ref()))
                        .when(direct.is_none(),|b|b.primary())
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.review_tool(w,cx)
                        })),
                ),
            );
        if rt.acp.is_some() {
            return panel;
        }
        self.tool_reply(panel, cx)
    }

    fn review_tool(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.review_destination(false, w, cx)
    }

    fn review_destination(&mut self, resume: bool, w: &mut Window, cx: &mut Context<Self>) {
        let s = self;
        if !s.tool_form_current() || !s.agent_scope_current(w, cx) {
            return;
        }
        s.notice.clear();
        s.studio.tools.picker = None;
        #[cfg(target_os = "macos")]
        s.studio.mac.desktop.clear();
        if resume && !s.studio.tools.can_resume() {
            s.notice = "原会话已不可用。草稿已保留，请另开会话。".into();
            cx.notify();
            return;
        }
        match s.studio.tools.prepare(cx) {
            Ok(mut p) => {
                let ticket = p.ticket;
                if let Err(reason) = s.prepare_access(&p) {
                    s.notice = reason;
                    cx.notify();
                    return;
                }
                if p.mode == Mode::Agent {
                    s.studio
                        .tools
                        .agent
                        .review(&mut p, s.studio.runtime.acp.as_ref(), cx);
                }
                if resume {
                    p.resume = s.studio.tools.reconnect.as_ref().map(|r| r.session.ticket);
                    p.review_note("\n接续原会话 · 启动新进程，沿用助手在此对话中的上下文。仅提交本次新问题，接续失败时不发送。");
                } else if p.mode == Mode::Agent && s.studio.tools.conversation.is_none() {
                    p.review_note("\n新会话 · 不继承旧进程，仅附带本次选中的引用。");
                }
                s.studio.tools.pending = Some(p);
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(560))
                        .await;
                    if !this
                        .update(cx, |s, cx| {
                            let current = s
                                .studio
                                .tools
                                .pending
                                .as_ref()
                                .is_some_and(|p| p.ticket == ticket);
                            if current {
                                cx.notify()
                            }
                            current
                        })
                        .unwrap_or(false)
                    {
                        return;
                    }
                    cx.background_executor()
                        .timer(Duration::from_secs(90))
                        .await;
                    let _ = this.update(cx, |s, cx| {
                        if s.studio
                            .tools
                            .pending
                            .take_if(|p| p.ticket == ticket)
                            .is_some()
                        {
                            s.studio.tools.discard_agent_review();
                            s.notice = if s.studio.tools.mode == Mode::Agent {
                                "确认已过期，输入内容已保留。请重新核对后发送。"
                            } else {
                                "运行确认已过期，请重新核对。"
                            }
                            .into();
                            cx.notify()
                        }
                    });
                })
                .detach()
            }
            Err(e) => s.notice = e,
        }
        cx.notify()
    }

    fn tool_reply(&self, panel: Div, cx: &Context<Self>) -> Div {
        let rt = &self.studio.runtime;
        let job = rt.tool_output_job;
        panel
            .when(rt.acp.is_none() && !rt.tool_status.is_empty(), |v| {
                v.child(muted(rt.tool_status.clone(), cx))
            })
            .when_some(self.tool_response(), |v, text| {
                v.child(
                    h_flex().justify_between().child("上次运行结果").child(
                        Button::new("clear-output")
                            .small()
                            .ghost()
                            .label("清除")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.studio.runtime.tool_output_job != job {
                                    return;
                                }
                                s.studio.runtime.tool_output = None;
                                s.studio.runtime.tool_output_job = None;
                                cx.notify()
                            })),
                    ),
                )
                .child(
                    div()
                        .id("tool-result")
                        .max_h(px(330.))
                        .overflow_y_scroll()
                        .p_3()
                        .rounded(px(10.))
                        .bg(cx.theme().muted)
                        .when_else(
                            rt.acp.is_some(),
                            |v| v.child(self.acp_markdown(job.unwrap_or(0), text)),
                            |v| v.child(text.chars().take(20000).collect::<String>()),
                        ),
                )
                .when(text.chars().nth(20000).is_some(), |v| {
                    v.child(muted("仅预览前 20,000 字。", cx))
                })
                .child(
                    h_flex()
                        .gap_2()
                        .child(Clipboard::new("copy-tool-result").value(text.clone()))
                        .child(
                            Button::new("tool-to-draft")
                                .small()
                                .label("加入对话草稿")
                                .disabled(text.len() > 128 * 1024)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if s.studio.runtime.tool_output_job == job
                                        && let Some(value) = s.tool_response().cloned()
                                    {
                                        s.append_reference("程序返回内容", &value, w, cx)
                                    }
                                })),
                        ),
                )
            })
    }
}
