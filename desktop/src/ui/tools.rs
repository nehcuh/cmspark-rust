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
mod center;
mod conversation;
mod profiles;
#[cfg(target_os = "macos")]
mod terminal;

pub struct Tools {
    pub(crate) hub: Option<crate::hub::Hub>,
    pub show: bool,
    mode: Mode,
    http: bool,
    endpoint: Entity<TextareaState>,
    program: Option<PathBuf>,
    directory: Option<PathBuf>,
    arguments: Entity<TextareaState>,
    target: Entity<TextareaState>,
    content: Entity<TextareaState>,
    pub pending: Option<Prepared>,
    profiles: profiles::Profiles,
    #[cfg(target_os = "macos")]
    terminal: Option<terminal::State>,
    conversation: Option<conversation::Selection>,
}
impl Tools {
    pub fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            hub: None,
            show: !cfg!(target_os = "macos"),
            mode: Mode::Terminal,
            http: false,
            endpoint: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(1, 3)
                    .placeholder("MCP 地址，如 https://example.org/mcp")
            }),
            program: None,
            directory: None,
            pending: None,
            profiles: Default::default(),
            #[cfg(target_os = "macos")]
            terminal: None,
            conversation: None,
            arguments: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(1, 4)
                    .placeholder(r#"启动参数数组，如 ["--version"]"#)
            }),
            target: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(1, 4)
                    .placeholder("工具名、资源 URI、提示词名或智能体任务")
            }),
            content: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(1, 4)
                    .placeholder(r#"JSON 参数，如 {"query":"发布记录"}"#)
            }),
        }
    }
    fn prepare(&self, cx: &App) -> Result<Prepared> {
        if let Some(entry) = &self.profiles.selected {
            let mut p = entry.prepare(
                self.mode,
                &self.target.read(cx).value(),
                &self.content.read(cx).value(),
            )?;
            if let Some(selected) = &self.conversation {
                selected.link.attach(&mut p)?;
            }
            return Ok(p);
        }
        if self.mode.mcp() && self.http {
            return Prepared::http(
                self.mode,
                &self.endpoint.read(cx).value(),
                &self.target.read(cx).value(),
                &self.content.read(cx).value(),
            );
        }
        Prepared::inspect(
            self.mode,
            self.program.as_deref().ok_or("请选择可信的可执行文件")?,
            self.directory.as_deref().ok_or("请选择工作目录")?,
            &self.arguments.read(cx).value(),
            &self.target.read(cx).value(),
            &self.content.read(cx).value(),
        )
    }
}
impl Workspace {
    fn choose_tool_path(&mut self, folder: bool, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some(
                if folder {
                    "设为工作目录"
                } else {
                    "选择可信程序"
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let selected = pick.await;
            let _ = this.update(cx, |s, cx| {
                let tools = &mut s.studio.tools;
                if s.page != Page::Resources || !tools.show || tools.pending.is_some() {
                    return;
                }
                match selected {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        if folder {
                            tools.directory = paths.pop()
                        } else {
                            tools.program = paths.pop()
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
                        self.studio.tools.hub.is_some(),
                        |b| b.primary(),
                        |b| b.ghost(),
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.open_hub(w, cx))),
            )
    }
    pub(super) fn tools_view(&self, cx: &Context<Self>) -> Div {
        let rt = &self.studio.runtime;
        let t = &self.studio.tools;
        let mut panel = box_view(cx).child(heading(
            "terminal",
            0x247b72,
            "程序与工具",
            "选择本机程序或 MCP 服务。运行前逐次核对，模型无法自行执行。",
            cx,
        ));
        if rt.busy(Service::Tools) {
            return panel.child(self.progress(Service::Tools, cx));
        }
        #[cfg(target_os = "macos")]
        if let Some(card) = self.terminal_card(cx) {
            return panel.child(card);
        }
        if let Some((id, name)) = self.held_agent() {
            return panel
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .flex_wrap()
                        .child(format!("ACP · {name} · 等待 Chrome 追问"))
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
                .when_some(rt.tool_output.as_ref(), |v, text| {
                    v.child(
                        div()
                            .id("agent-response")
                            .max_h(px(300.))
                            .overflow_y_scroll()
                            .p_3()
                            .rounded(px(9.))
                            .bg(cx.theme().muted)
                            .child(text.clone()),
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
            return panel.child(div().font_weight(FontWeight::SEMIBOLD).child("确认运行范围"))
                .child(div().id("command-preview").max_h(px(176.)).overflow_y_scroll().bg(cx.theme().muted).p_3().rounded(px(9.)).child(p.preview.clone()))
                .child(muted(if p.via_http() {"向所列服务发送初始化、目录查询和本次操作。服务可能产生外部更改。结束时尝试关闭本次会话。批准在 90 秒内有效。"} else {"程序拥有当前账户的权限，可访问网络和目录外的文件。请确认程序来源和参数可信。工作目录只指定起始位置。批准在 90 秒内有效。"},cx))
                .child(h_flex().gap_2().justify_between().w_full()
                .child(Button::new("deny-process").label("取消").on_click(cx.listener(|s,_,_,cx|{s.studio.tools.cancel();cx.notify()})))
                   .child(Button::new("confirm-process").primary().label("仅批准本次").disabled(!p.can_confirm(ticket,1)).on_click(cx.listener(move |s,e:&ClickEvent,w,cx|{
                       if s.page==Page::Resources&&s.studio.tools.show&&w.is_window_active()&&let Some(p)=s.studio.tools.pending.take_if(|p|p.can_confirm(ticket,e.click_count())){
                           if s.studio.tools.current(s.local.as_ref()) {s.run_task(Request::Execute(Box::new(p)),cx)}
                           else {s.notice="连接已变化，请重新选择。".into();s.studio.tools.cancel();s.load_profiles();cx.notify();}
                       }
                   }))));
        }
        let choice = |folder: bool, caption: &'static str, path: &Option<PathBuf>| {
            h_flex()
                .gap_2()
                .child(
                    Button::new(if folder { "pick-cwd" } else { "pick-program" })
                        .label(caption)
                        .small()
                        .on_click(cx.listener(move |s, _, _, cx| s.choose_tool_path(folder, cx))),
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
        panel = panel
            .child(self.profiles_view(cx))
            .when_some(self.conversation_controls(cx), |v, controls|v.child(controls))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(Mode::ALL.into_iter().enumerate().map(|(i, mode)| {
                        Button::new(("tool-mode", i))
                            .small()
                            .label(mode.label())
                            .when_else(t.mode == mode, |b| b.primary(), |b| b.ghost())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                let tools = &mut s.studio.tools;
                                if tools.mode != mode {
                                    if mode==Mode::Terminal||mode.mcp()!=tools.mode.mcp(){
                                        tools.conversation=None;
                                        tools.profiles.selected=None;
                                    }
                                    tools.mode = mode;
                                    tools.target.update(cx, |v, cx| v.set_value("", w, cx));
                                    tools.content.update(cx, |v, cx| v.set_value("", w, cx));
                                }
                                cx.notify()
                            }))
                    })),
            )
            .map(|v|{
                #[cfg(target_os="macos")]
                let v=v.when(t.mode == Mode::Terminal, |v|v.child(
                    h_flex().gap_2().flex_wrap().child(self.terminal_button(cx))
                        .child(muted("单独选择目录，只接受本机键入。",cx))
                ));
                v
            })
            .when(t.profiles.selected.is_none(),|v|v
            .when(t.mode.mcp(),|v|v.child(h_flex().gap_2().children([(false,"本机程序"),(true,"HTTP 服务")].into_iter().enumerate().map(|(i,(remote,label))|{
                Button::new(("mcp-transport",i)).small().label(label)
                .when_else(remote==t.http,|b|b.primary(),|b|b.ghost())
                .on_click(cx.listener(move|s,_,w,cx|{
                    let t=&mut s.studio.tools;
                    if t.http!=remote{
                       t.http=remote;
                       for f in [&t.target,&t.content]{f.update(cx,|v,cx|v.set_value("",w,cx));}
                       s.notice.clear();
                       cx.notify()
                    }
                }))
            }))))
            .when_else(t.mode.mcp() && t.http, |v|v.child(Textarea::new(&t.endpoint)), |v|v
                .child(choice(false, "选择程序", &t.program))
                .child(choice(true, "选择目录", &t.directory))
                .child(Textarea::new(&t.arguments))))
            .when(!matches!(t.mode, Mode::List | Mode::Terminal), |v| {
                v.child(Textarea::new(&t.target))
            })
            .when(matches!(t.mode, Mode::Call | Mode::Prompt), |v| {
                v.child(Textarea::new(&t.content))
            })
            .child(muted(
                match t.mode {
                    Mode::Agent => "仅接收文本答复。智能体的权限申请、文件和终端反向请求会被拒绝。",
                    Mode::Terminal => "逐个传递参数。仅显示标准输出，超时 3 分钟。请勿填写凭据。",
                    _ if t.conversation.is_some() => "沿用已确认的服务进程，每次调用前重新核对目录、参数和凭据。",
                    _ if t.http => "支持公网 HTTPS 和本机回环 HTTP，不跟随跳转。需要 Bearer 凭据时，请先将 HTTPS 地址保存为连接。",
                    _ => "每次新建 MCP 会话。运行目录查询也会启动所选服务，请勿在启动参数中填写凭据。",
                },
                cx,
            ))
            .child(
                h_flex().gap_2().flex_wrap().child(
                    Button::new("prepare-process")
                        .label("核对本次运行")
                        .disabled(t.profiles.selected.is_some() && !t.current(self.local.as_ref()))
                        .primary()
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.notice.clear();
                            #[cfg(target_os="macos")]
                            s.studio.mac.desktop.clear();
                            match s.studio.tools.prepare(cx) {
                                Ok(p) => {
                                    let ticket = p.ticket;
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
                                                s.notice = "运行确认已过期，请重新核对。".into();
                                                cx.notify()
                                            }
                                        });
                                    })
                                    .detach()
                                }
                                Err(e) => s.notice = e,
                            }
                            cx.notify()
                        })),
                ).when(t.mode!=Mode::Terminal && t.profiles.selected.is_none(), |v|v.child(self.profile_button(cx))),
            );
        panel
            .when(!rt.tool_status.is_empty(), |v| {
                v.child(muted(rt.tool_status.clone(), cx))
            })
            .when_some(rt.tool_output.as_ref(), |v, text| {
                v.child(
                    h_flex().justify_between().child("程序返回内容").child(
                        Button::new("clear-output")
                            .small()
                            .ghost()
                            .label("清除")
                            .on_click(cx.listener(|s, _, _, cx| {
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
                        .child(text.chars().take(20000).collect::<String>()),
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
                                .on_click(cx.listener(|s, _, w, cx| {
                                    if let Some(value) = s.studio.runtime.tool_output.clone() {
                                        s.append_reference("程序返回内容", &value, w, cx)
                                    }
                                })),
                        ),
                )
            })
    }
}
