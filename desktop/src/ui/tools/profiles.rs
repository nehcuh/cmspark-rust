use super::*;
use crate::execution::profile::{self, Profile, Target};
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Profiles {
    pub(super) selected: Option<Profile>,
    pub(super) rows: Vec<Profile>,
    editor: Option<Editor>,
    removing: Option<uuid::Uuid>,
    saving: bool,
}

struct Editor {
    update: bool,
    require_key: bool,
    target: Target,
    description: String,
    binding: Option<String>,
    name: Entity<InputState>,
    variable: Entity<InputState>,
    secret: Entity<InputState>,
    shared: bool,
}

impl Profile {
    pub(crate) fn current_in(&self, db: &Store) -> bool {
        profile::panel::available(db, self)
            && profile::list(db).is_ok_and(|list| list.contains(self))
    }
}

impl Tools {
    pub(super) fn form_available(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.terminal.is_some() {
            return false;
        }
        self.pending.is_none()
            && self.profiles.editor.is_none()
            && self.profiles.removing.is_none()
            && !self.profiles.saving
    }

    pub(crate) fn plugin_idle(&self) -> bool {
        self.form_available() && self.hub.is_none() && self.conversation.is_none()
    }

    pub(crate) fn cancel(&mut self) {
        self.access.reset();
        self.picker = None;
        self.setup = None;
        self.reconnect = None;
        self.chooser = None;
        self.hub = None;
        self.pending = None;
        self.agent.cancel_review();
        #[cfg(target_os = "macos")]
        {
            self.terminal = None;
        }
        self.conversation = None;
        self.profiles.editor = None;
        self.profiles.removing = None;
    }

    pub(super) fn current(&self, db: Option<&Store>) -> bool {
        self.conversation
            .as_ref()
            .is_none_or(|s| s.link.active() && db.is_some_and(|db| db.selected == s.thread))
            && self
                .profiles
                .selected
                .as_ref()
                .is_none_or(|p| db.is_some_and(|db| p.current_in(db)))
    }

    fn destination(&self, cx: &App) -> Result<Target> {
        match self.mode {
            Mode::Terminal => Err("命令行不保存凭据。".into()),
            mode if mode.mcp() && self.http => Ok(Target::HttpsOrLoopback {
                url: self.endpoint.read(cx).value().to_string(),
            }),
            mode => Ok(Target::Program {
                agent: mode == Mode::Agent,
                program: self.program.clone().ok_or("请先选择程序")?,
                root: self.directory.clone().ok_or("请先选择工作目录")?,
                args: self.launch_arguments(cx)?,
            }),
        }
    }

    pub(super) fn select(
        &mut self,
        entry: Option<Profile>,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        self.cancel();
        self.npm = None;
        self.program = None;
        self.directory = None;
        self.http = entry.as_ref().is_some_and(Profile::http);
        self.advanced = false;
        let mode = entry.as_ref().map_or_else(
            || {
                if self.mode.mcp() {
                    Mode::List
                } else {
                    self.mode
                }
            },
            Profile::mode,
        );
        self.change_operation(mode, w, cx);
        for input in [&self.endpoint, &self.arguments] {
            input.update(cx, |v, cx| v.set_value("", w, cx));
        }
        if self.profiles.selected != entry {
            self.agent.transcript.clear_carry();
        }
        if let Some(profile) = entry.as_ref().filter(|p| p.mode() == Mode::Agent) {
            self.agent.recipient = Some(profile.clone());
        }
        self.access.bind(entry.as_ref());
        self.profiles.selected = entry;
        cx.notify();
    }
}

pub(super) fn diff_preview(summary: &str, dark: bool) -> gpui_kit::StyledText {
    use gpui_kit::{HighlightStyle, StyledText, rgb};
    let mut offset = 0;
    let colors = summary.split_inclusive('\n').filter_map(|line| {
        let start = offset;
        offset += line.len();
        let (day, night) = match line.as_bytes().first()? {
            b'+' => (0x08705d, 0x76dfb0),
            b'-' => (0x9c3344, 0xff9baf),
            b'@' => (0x395cad, 0x9db6ff),
            _ => return None,
        };
        Some((
            start..offset,
            HighlightStyle {
                color: Some(rgb(if dark { night } else { day }).into()),
                ..Default::default()
            },
        ))
    });
    StyledText::new(summary.to_owned()).with_highlights(colors)
}

impl Workspace {
    pub(super) fn plugin_card(&self, cx: &Context<Self>) -> Option<Div> {
        let (id, summary, ready, run) = self.plugin_review()?;
        let agent = self.plugin_agent_summary();
        let details = self.studio.tools.expanded_request == Some(id);
        let summary = agent.filter(|_| !details).unwrap_or(summary);
        let diff = self.shows_diff();
        let (title, approve, deny, description) = self.handoff_review().or_else(||self.report_review()).or_else(||self.mcp_review()).or_else(||self.workspace_read_review()).unwrap_or(if run {
            ("Chrome 请求运行 ACP","仅运行这次","拒绝","仅批准本轮。读取指定文件的请求需在桌面另行核对，写入和终端请求会被拒绝。程序本身仍可访问其他目录或联网。结果正文只在桌面显示。")
        } else {
            ("Chrome 请求更改工具设置","批准更改","拒绝","请核对连接和启动参数。本次只更新设置，不授予自动执行权限。")
        });
        Some(
            v_flex()
                .gap_2()
                .child(self.review_heading(title, id, agent.is_some(), cx))
                .child(
                    div()
                        .id(("plugin-review", gpui_kit::hash(&(id, details)) as usize))
                        .max_h(px(if diff || run { 300. } else { 180. }))
                        .overflow_y_scroll()
                        .bg(cx.theme().muted)
                        .p_3()
                        .rounded(px(9.))
                        .when(diff, |v| {
                            v.font_family(if cfg!(target_os = "macos") {
                                "Menlo"
                            } else if cfg!(windows) {
                                "Consolas"
                            } else {
                                "monospace"
                            })
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .child(diff_preview(summary, cx.theme().is_dark()))
                        })
                        .when(!diff, |v| v.child(summary.to_owned())),
                )
                .child(muted(description, cx))
                .when(self.can_hold_agent(id), |v| {
                    v.child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("plugin-retain")
                                    .small()
                                    .label("运行并保留上下文")
                                    .disabled(!ready)
                                    .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                        s.hold_agent(id, e.click_count(), w, cx)
                                    })),
                            )
                            .child(muted("保留同一进程，空闲 5 分钟关闭。追问仍需审批。", cx)),
                    )
                })
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .w_full()
                        .child(Button::new("plugin-reject").label(deny).on_click(
                            cx.listener(move |s, _, w, cx| s.answer_plugin(id, false, 1, w, cx)),
                        ))
                        .child(
                            Button::new("plugin-approve")
                                .primary()
                                .label(approve)
                                .disabled(!ready)
                                .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                    s.answer_plugin(id, true, e.click_count(), w, cx)
                                })),
                        ),
                ),
        )
    }
    pub(in crate::ui) fn open_agent_chat(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.open_tool_mode(Mode::Agent, w, cx);
        let tools = &mut self.studio.tools;
        let mut agents = tools
            .profiles
            .rows
            .iter()
            .filter(|p| p.mode() == Mode::Agent && !p.disabled);
        let first = agents.next().cloned();
        let entry = if agents.next().is_none() {
            first
        } else {
            let name = tools.agent.transcript.last_agent_name();
            tools
                .profiles
                .rows
                .iter()
                .find(|p| p.mode() == Mode::Agent && !p.disabled && Some(p.name.as_str()) == name)
                .cloned()
        };
        if let Some(entry) = entry {
            tools.select(Some(entry), w, cx);
            tools.agent.task.update(cx, |input, cx| input.focus(w, cx));
        }
    }

    pub(crate) fn load_profiles(&mut self) {
        let Some(db) = &self.local else { return };
        let profiles = &mut self.studio.tools.profiles;
        profiles.rows = profile::list(db).unwrap_or_else(|e| {
            self.notice = e;
            vec![]
        });
        if profiles
            .selected
            .as_ref()
            .is_some_and(|p| !profiles.rows.contains(p))
        {
            profiles.selected = None;
            self.studio.tools.agent.transcript.clear_carry();
            self.studio.tools.cancel();
        }
    }

    pub(super) fn edit_profile(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.notice.clear();
        let tools = &mut self.studio.tools;
        let result = tools.destination(cx).and_then(|target| {
            let (description, binding) = target.review()?;
            Ok(Editor {
                update: tools.setup.as_ref().and_then(|s| s.replaceable()).is_some(),
                require_key: false,
                target,
                description,
                binding,
                shared: false,
                name: cx.new(|cx| InputState::new(w, cx).placeholder("连接名称，如 research")),
                variable: cx
                    .new(|cx| InputState::new(w, cx).placeholder("凭据变量名，如 MCP_TOKEN")),
                secret: cx.new(|cx| {
                    InputState::new(w, cx)
                        .masked(true)
                        .placeholder("可选密钥 · 仅存入系统凭据库")
                }),
            })
        });
        match result {
            Ok(editor) => {
                let setup = tools.setup.take();
                tools.cancel();
                if let Some(state) = &setup
                    && let Some(original) = &state.original
                {
                    let label = if state.replaceable().is_some() {
                        original.name.clone()
                    } else {
                        let stem = original.name.chars().take(36).collect::<String>();
                        (2..=34)
                            .map(|i| format!("{stem}-{i}"))
                            .find(|n| {
                                !tools
                                    .profiles
                                    .rows
                                    .iter()
                                    .any(|p| p.name.eq_ignore_ascii_case(n))
                            })
                            .unwrap_or_default()
                    };
                    editor.name.update(cx, |v, cx| v.set_value(label, w, cx));
                }
                tools.setup = setup;
                tools.profiles.editor = Some(editor);
            }
            Err(e) => self.notice = e,
        }
        cx.notify();
    }

    pub(super) fn hub_profile_name(&mut self, name: &str, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.studio.tools.profiles.editor.as_mut() {
            editor.require_key = true;
            editor
                .name
                .update(cx, |i, cx| i.set_value(name.to_owned(), w, cx));
        }
    }

    fn save_from_env(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self
            .local
            .as_ref()
            .and_then(|s| s.directory().ok())
            .map(std::path::Path::to_owned)
        else {
            return;
        };
        let profiles = &mut self.studio.tools.profiles;
        let Some(editor) = profiles.editor.as_ref() else {
            return;
        };
        if profiles.saving
            || !matches!(editor.target, Target::Program { .. })
            || self.studio.quitting
        {
            return;
        }
        if !editor.secret.read(cx).value().is_empty() {
            self.notice = "请清空密钥框，再复制同名变量。".into();
            cx.notify();
            return;
        }
        let field = editor.variable.clone();
        let name = editor.name.read(cx).value().trim().to_owned();
        let variable = field.read(cx).value().trim().to_owned();
        let target = editor.target.clone();
        let binding = editor.binding.clone();
        let shared = editor.shared;
        profiles.saving = true;
        let task = cx.background_spawn(async move {
            let value = crate::host::env::for_profile(&dir, &variable)?;
            let entry = Profile::new(&name, target, shared, &value, &variable)?;
            entry.check_review(binding.as_deref())?;
            Ok::<_, String>((entry, value))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                let profiles = &mut s.studio.tools.profiles;
                profiles.saving = false;
                if profiles
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.variable == field)
                    && !s.studio.quitting
                {
                    match result {
                        Ok((entry, value)) => s.change_profile(entry, Some(value), cx),
                        Err(e) => s.notice = e,
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_profile(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.studio.tools.profiles.editor else {
            return;
        };
        let value = Zeroizing::new(editor.secret.read(cx).value().to_string());
        if editor.require_key && value.is_empty() {
            self.notice = "这个来源需要单独填写凭据，原来的密钥不会被复制。".into();
            cx.notify();
            return;
        }
        match Profile::new(
            editor.name.read(cx).value().trim(),
            editor.target.clone(),
            editor.shared,
            &value,
            editor.variable.read(cx).value().trim(),
        )
        .and_then(|p| p.check_review(editor.binding.as_deref()).map(|()| p))
        {
            Ok(entry) => self.change_profile(entry, Some(value), cx),
            Err(e) => {
                self.notice = e;
                cx.notify();
            }
        }
    }

    fn remove_profile(&mut self, entry: Profile, w: &mut Window, cx: &mut Context<Self>) {
        self.studio.tools.conversation = None;
        let ticket = uuid::Uuid::new_v4();
        self.studio.tools.profiles.removing = Some(ticket);
        let when = std::time::Instant::now();
        let answer = w.prompt(
            PromptLevel::Warning,
            &format!("删除连接 {}？", entry.name),
            Some("将移除本机连接和对应的系统凭据。不会撤销服务端令牌。"),
            &[PromptButton::cancel("保留"), PromptButton::new("删除连接")],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let remove = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, _, cx| {
                let t = &mut s.studio.tools;
                if t.profiles.removing != Some(ticket) {
                    return;
                }
                t.profiles.removing = None;
                if remove
                    && s.page == Page::Resources
                    && t.show
                    && !s.studio.quitting
                    && t.pending.is_none()
                    && when.elapsed() < Duration::from_secs(90)
                    && t.profiles.selected.as_ref() == Some(&entry)
                    && t.current(s.local.as_ref())
                {
                    s.change_profile(entry, None, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Stage metadata first on add, delete the credential first on removal.
    /// A crash can leave a profile with a missing key. Such profiles always
    /// fail closed and never silently fall back to anonymous execution.
    fn change_profile(
        &mut self,
        entry: Profile,
        secret: Option<Zeroizing<String>>,
        cx: &mut Context<Self>,
    ) {
        let Some(db) = &self.local else { return };
        let remove = secret.is_none();
        if !remove && let Some(setup) = &self.studio.tools.setup {
            let old = setup.original.as_ref();
            if !self.agent_setup_current()
                || self.studio.quitting
                || self.studio.runtime.busy(Service::Tools)
                || old.is_some_and(|p| !profile::list(db).is_ok_and(|rows| rows.contains(p)))
            {
                self.notice = "连接或当前项目已变化，未保存。请返回并重新核对。".into();
                cx.notify();
                return;
            }
            if let Some(p) = old.filter(|p| p.name.eq_ignore_ascii_case(&entry.name)) {
                if !self
                    .studio
                    .tools
                    .profiles
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.update)
                {
                    self.notice = "名称已被原连接使用，请换一个名称。".into();
                    cx.notify();
                    return;
                }
                match profile::replace_local_agent(db, p, &entry) {
                    Err(e) => {
                        self.notice = e;
                        cx.notify();
                    }
                    Ok(()) => {
                        self.studio.tools.profiles.editor = None;
                        self.finish_profile(entry, false, Ok(()), cx);
                    }
                }
                return;
            }
        }
        let profiles = &mut self.studio.tools.profiles;
        if profiles.saving || self.studio.quitting {
            return;
        }
        self.notice.clear();
        let account = match entry.account() {
            Ok(v) => v,
            Err(e) => {
                self.notice = e;
                cx.notify();
                return;
            }
        };
        if !remove && let Err(e) = profile::change(db, &entry, false) {
            self.notice = e;
            cx.notify();
            return;
        }
        profiles.editor = None;
        profiles.saving = true;
        if entry.authenticated() {
            let task = cx.background_spawn(async move {
                profile::write(&account, secret.as_ref().map(|s| s.as_str()))
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |s, cx| s.finish_profile(entry, remove, result, cx));
            })
            .detach();
        } else {
            self.finish_profile(entry, remove, Ok(()), cx);
        }
        cx.notify();
    }

    fn finish_profile(
        &mut self,
        entry: Profile,
        remove: bool,
        result: Result<()>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.studio.tools.profiles;
        state.saving = false;
        let Some(db) = &self.local else { return };
        // Roll back a failed credential write. On failed deletion leave the
        // entry available for an explicit retry.
        let result = match (remove, result) {
            (true, Ok(())) => profile::change(db, &entry, true).map(|_| ()),
            (false, Err(e)) => profile::change(db, &entry, true).and(Err(e)),
            (_, result) => result,
        };
        match result {
            Ok(()) => {
                let shared = entry.shared;
                if !remove && entry.mode() == Mode::Agent {
                    self.studio.tools.agent.recipient = Some(entry.clone());
                }
                state.selected = (!remove).then_some(entry);
                let resumed = self.studio.tools.setup.take().is_some();
                if shared {
                    self.profiles_changed(db);
                }
                self.notice = if remove {
                    "连接已删除。"
                } else if resumed {
                    "连接已保存。核对问题后再发送。"
                } else {
                    "连接已保存，运行时仍需逐次批准。"
                }
                .into();
            }
            Err(e) => self.notice = e,
        }
        self.load_profiles();
        if self.dedicated_agent() {
            self.persist_agent_draft(cx);
        }
        cx.notify();
    }

    pub(super) fn profiles_view(&self, cx: &Context<Self>) -> Div {
        let t = &self.studio.tools;
        let state = &t.profiles;
        let mut card = v_flex().gap_2();
        let rows = state.rows.iter().filter(|p| p.mode().mcp() == t.mode.mcp());
        if rows.clone().next().is_some() {
            card = card.child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        Button::new("profile-reset")
                            .small()
                            .ghost()
                            .label("手动配置")
                            .when(state.selected.is_none(), |b| b.primary())
                            .on_click(cx.listener(|s, _, w, cx| {
                                if s.tool_form_current()
                                    && s.studio.tools.profiles.selected.is_some()
                                {
                                    s.notice.clear();
                                    s.studio.tools.select(None, w, cx);
                                    if s.studio.tools.mode == Mode::Agent {
                                        s.discover_agents(cx);
                                    }
                                }
                            })),
                    )
                    .children(rows.cloned().enumerate().map(|(i, entry)| {
                        let active = state.selected.as_ref() == Some(&entry);
                        let label = entry.name.clone();
                        Button::new(("profile-select", i))
                            .small()
                            .label(if label.len() > 24 {
                                format!("{}…", label.chars().take(24).collect::<String>())
                            } else {
                                label.clone()
                            })
                            .tooltip(label)
                            .when_else(active, |b| b.primary(), |b| b.ghost())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.tool_form_current()
                                    && s.studio.tools.mode != Mode::Terminal
                                    && s.studio.tools.mode.mcp() == entry.mode().mcp()
                                    && s.studio.tools.profiles.selected.as_ref() != Some(&entry)
                                {
                                    s.notice.clear();
                                    s.studio.tools.select(Some(entry.clone()), w, cx)
                                }
                            }))
                    })),
            );
        }
        if let Some(p) = state.selected.clone() {
            let auth = if self
                .local
                .as_ref()
                .is_none_or(|db| !profile::panel::available(db, &p))
            {
                "连接已停用"
            } else if p.authenticated() {
                "使用系统凭据"
            } else {
                "匿名"
            };
            let share = if p.shared {
                "扩展可见名称 · 逐次授权"
            } else {
                "仅在本机显示"
            };
            let transport = if p.mode() == Mode::Agent {
                "ACP"
            } else if p.http() {
                "HTTP"
            } else {
                "本机程序"
            };
            card = card.child(
                h_flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .child(muted(format!("{transport} · {auth} · {share}"), cx))
                    .child(
                        Button::new("profile-remove")
                            .small()
                            .ghost()
                            .label("删除连接")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.tool_form_current()
                                    && s.studio.tools.profiles.selected.as_ref() == Some(&p)
                                {
                                    s.remove_profile(p.clone(), w, cx);
                                }
                            })),
                    ),
            );
        }
        card
    }

    pub(super) fn profile_editing(&self, cx: &Context<Self>) -> Option<Div> {
        let state = &self.studio.tools.profiles;
        if state.saving {
            return Some(muted("正在更新系统凭据库…", cx));
        }
        let editor = state.editor.as_ref()?;
        let update = editor.update;
        let env = matches!(editor.target, Target::Program { .. });
        let secure = env
            || matches!(&editor.target,Target::HttpsOrLoopback{url} if url.starts_with("https://"));
        let mut form = v_flex()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(if update {
                format!("更新本机连接 · {}", editor.name.read(cx).value())
            } else {
                "保存本机连接".to_string()
            }))
            .child(
                div()
                    .id("profile-review")
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .child(editor.description.clone()),
            );
        if update {
            form = form
                .child(muted(
                    "仅更新此连接的程序、工作目录和启动参数。保存后回到草稿，不会发送。",
                    cx,
                ))
                .child(
                    h_flex().child(
                        Button::new("profile-copy")
                            .small()
                            .ghost()
                            .label("另存为新连接…")
                            .tooltip("保留原配置，或单独设置凭据和共享")
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(e) = &mut s.studio.tools.profiles.editor {
                                    e.update = false;
                                    e.name.update(cx, |v, cx| {
                                        v.set_value("", w, cx);
                                        v.focus(w, cx);
                                    });
                                    cx.notify();
                                }
                            })),
                    ),
                );
        } else {
            form = form.child(muted("名称、地址和启动参数存入本机数据库，请勿在这些位置填写密钥。分享名称后，扩展可发起审批请求。每次运行仍需单独批准。",cx))
            .when(editor.require_key,|panel|panel.child(muted("此连接需要独立凭据，请在下方填写。原服务的密钥不会被复制。",cx)))
            .child(Input::new(&editor.name).aria_label("连接名称"))
            .when(env,|v|v.child(Input::new(&editor.variable).aria_label("凭据变量名")))
            .when(secure,|v|v.child(Input::new(&editor.secret).aria_label("连接密钥"))
                .child(muted(if env {"批准后，所选程序及其子进程可以读取该变量。"}else{"批准后，仅向此 HTTPS 地址附加 Bearer 凭据。"},cx)))
            .when(env,|v|v.child(muted("也可留空密钥，按变量名复制到此连接的系统凭据库。之后修改或删除原变量不会更新副本。",cx))
                .child(Button::new("profile-from-env").small().label("复制同名变量并保存连接").on_click(cx.listener(|s,_,_,cx|s.save_from_env(cx)))))
            .child(h_flex().flex_wrap().gap_2()
                .child(Button::new("profile-share").small().label(if editor.shared {"已允许扩展查看名称"}else{"允许扩展查看名称"})
                    .when(editor.shared,|b|b.primary())
                    .on_click(cx.listener(|s,_,_,cx|{
                        if let Some(e) = &mut s.studio.tools.profiles.editor { e.shared = !e.shared; }
                        cx.notify();
                    }))))
            .when(editor.shared && matches!(editor.target, Target::Program {agent:false,..}), |v|v.child(muted(
                "开启扩展工具后，在对话中手动选择此连接，本机模型可申请查询目录或调用。每次运行和发送结果都需分别确认。",cx)));
        }
        Some(
            form.child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .child(
                        Button::new("profile-cancel")
                            .label("取消")
                            .on_click(cx.listener(|s, _, _, cx| {
                                if s.studio.tools.setup.is_some() {
                                    s.studio.tools.profiles.editor = None;
                                } else {
                                    s.studio.tools.cancel();
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("profile-save")
                            .label(if update {
                                "更新连接"
                            } else {
                                "保存连接"
                            })
                            .primary()
                            .on_click(cx.listener(|s, _, w, cx| {
                                let setup = s.studio.tools.setup.is_some();
                                s.save_profile(cx);
                                if setup && s.dedicated_agent() && s.studio.tools.setup.is_none() {
                                    s.studio.tools.agent.task.update(cx, |v, cx| v.focus(w, cx));
                                }
                            })),
                    ),
            ),
        )
    }

    pub(super) fn profile_button(&self, cx: &Context<Self>) -> Button {
        Button::new("profile-new")
            .ghost()
            .label("保存为连接")
            .on_click(cx.listener(|s, _, w, cx| {
                if s.tool_form_current() && s.studio.tools.profiles.selected.is_none() {
                    s.edit_profile(w, cx);
                }
            }))
    }
}
