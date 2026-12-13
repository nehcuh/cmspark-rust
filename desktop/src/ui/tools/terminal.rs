//! Interactive input is deliberately private to this focused desktop view.
//! No Event, IPC, stored command, model tool or panel action can send bytes.
use super::*;
use std::time::Instant;
use uuid::Uuid;

mod display;
mod panel;
mod pty;
#[cfg(test)]
mod tests;
const WAIT: Duration = Duration::from_millis(550);
const TTL: Duration = Duration::from_secs(90);

pub(super) struct State {
    ticket: Uuid,
    thread: i64,
    since: Instant,
    ready: bool,
    stage: Stage,
    panel: Option<panel::Link>,
}
enum Stage {
    Picking,
    Review(pty::Directory),
    Running(Box<pty::Shell>, FocusHandle),
}

impl State {
    fn allow(&self, ticket: Uuid, clicks: usize) -> bool {
        ticket == self.ticket
            && clicks == 1
            && self.ready
            && matches!(self.stage, Stage::Review(_))
            && (WAIT..TTL).contains(&self.since.elapsed())
    }
}

fn key(k: &Keystroke, application: bool) -> Option<String> {
    let m = k.modifiers;
    if m.platform || m.alt {
        return None;
    }
    let text = if m.control {
        match k.key.as_str() {
            "a" => "\x01",
            "b" => "\x02",
            "c" => "\x03",
            "d" => "\x04",
            "e" => "\x05",
            "f" => "\x06",
            "k" => "\x0b",
            "l" => "\x0c",
            "r" => "\x12",
            "u" => "\x15",
            "w" => "\x17",
            "z" => "\x1a",
            _ => return None,
        }
    } else {
        match k.key.as_str() {
            "enter" => "\r",
            "backspace" => "\x7f",
            "delete" => "\x1b[3~",
            "escape" => "\x1b",
            "tab" => "\t",
            "space" => " ",
            "home" => "\x01",
            "end" => "\x05",
            "up" | "down" | "right" | "left" => {
                let code = match k.key.as_str() {
                    "up" => "A",
                    "down" => "B",
                    "right" => "C",
                    _ => "D",
                };
                return Some(format!("\x1b{}{code}", if application { 'O' } else { '[' }));
            }
            _ => {
                // One printable keystroke, never a pasted or multiline command.
                let s = k.key_char.as_deref().unwrap_or(&k.key);
                let c = s.chars().next()?;
                if c.len_utf8() != s.len() || c.is_control() {
                    return None;
                }
                s
            }
        }
    };
    Some(text.to_owned())
}

impl Workspace {
    fn terminal_current(&self, ticket: Uuid) -> bool {
        self.page == Page::Resources
            && self.studio.tools.show
            && !self.disconnected
            && !self.studio.quitting
            && !self.studio.migration.busy()
            && !self.studio.runtime.busy(Service::Tools)
            && self.studio.tools.terminal.as_ref().is_some_and(|s| {
                s.ticket == ticket
                    && s.panel.as_ref().is_none_or(|link| link.current(self))
                    && self
                        .local
                        .as_ref()
                        .is_some_and(|db| db.selected == s.thread)
            })
    }

    fn close_terminal(&mut self, ticket: Uuid, message: &str, cx: &mut Context<Self>) {
        if self
            .studio
            .tools
            .terminal
            .take_if(|s| s.ticket == ticket)
            .is_some()
        {
            self.notice = message.into();
            cx.notify();
        }
    }

    fn terminal_tick(&mut self, ticket: Uuid, cx: &mut Context<Self>) -> Option<Duration> {
        if !self.terminal_current(ticket) {
            self.close_terminal(ticket, "终端会话已关闭。", cx);
            return None;
        }
        let state = self.studio.tools.terminal.as_mut()?;
        match &mut state.stage {
            Stage::Running(shell, _) => {
                let changed = match shell.poll() {
                    Ok(changed) => changed,
                    Err(e) => {
                        self.close_terminal(ticket, &e, cx);
                        return None;
                    }
                };
                let ready = !state.ready && state.since.elapsed() >= WAIT;
                if ready {
                    state.ready = true;
                }
                if changed || ready {
                    cx.notify();
                }
                if let Some(link) = state.panel.as_mut()
                    && let Some(msg) = link.update(shell.screen(), changed)
                {
                    let peer = link.route.peer();
                    if !self.terminal_authorized() {
                        self.close_terminal(ticket, "工作区授权已失效，已停止终端。", cx);
                        return None;
                    }
                    self.terminal_reply(peer, msg);
                }
                Some(Duration::from_millis(42))
            }
            _ if state.since.elapsed() >= TTL => {
                self.close_terminal(ticket, "终端请求已过期，请重新选择。", cx);
                None
            }
            _ => {
                if !state.ready
                    && matches!(state.stage, Stage::Review(_))
                    && state.since.elapsed() >= WAIT
                {
                    state.ready = true;
                    cx.notify()
                }
                Some(Duration::from_millis(120))
            }
        }
    }

    pub(super) fn terminal_button(&self, cx: &Context<Self>) -> Button {
        Button::new("open-interactive")
            .label("交互终端…")
            .on_click(cx.listener(|s, event: &ClickEvent, w, cx| {
                let Some(db) = &s.local else { return };
                if event.click_count() != 1
                    || !w.is_window_active()
                    || !s.studio.tools.plugin_idle()
                    || s.page != Page::Resources
                    || !s.studio.tools.show
                    || s.studio.quitting
                    || s.studio.tools.mode != Mode::Terminal
                    || s.studio.runtime.busy(Service::Tools)
                    || s.plugin_review().is_some()
                {
                    return;
                }
                let ticket = Uuid::new_v4();
                s.studio.tools.terminal = Some(State {
                    ticket,
                    thread: db.selected,
                    since: Instant::now(),
                    ready: false,
                    stage: Stage::Picking,
                    panel: None,
                });
                s.studio.mac.desktop.clear();
                s.notice.clear();
                cx.notify();
                let pick = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("选择交互终端目录".into()),
                });
                cx.spawn(async move |this, cx| {
                    let chosen = pick.await;
                    let _ = this.update(cx, |s, cx| {
                        if !s.terminal_current(ticket) {
                            return;
                        }
                        let selected = match chosen {
                            Ok(Ok(Some(paths))) if paths.len() == 1 => {
                                pty::Directory::inspect(&paths[0])
                            }
                            Ok(Ok(_)) => Err(String::new()),
                            _ => Err("无法打开系统目录选择器。".into()),
                        };
                        match selected {
                            Ok(dir) => {
                                if let Some(t) = s.studio.tools.terminal.as_mut()
                                    && matches!(t.stage, Stage::Picking)
                                    && t.since.elapsed() < TTL
                                {
                                    t.stage = Stage::Review(dir);
                                    t.since = Instant::now();
                                    cx.notify();
                                }
                            }
                            Err(e) => s.close_terminal(ticket, &e, cx),
                        }
                    });
                })
                .detach();
                s.watch_terminal(ticket, None, cx);
            }))
    }

    fn start_terminal(
        &mut self,
        ticket: Uuid,
        clicks: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.terminal_current(ticket) || !w.is_window_active() {
            return;
        }
        if !self.terminal_authorized() {
            self.close_terminal(ticket, "工作区授权已失效。", cx);
            return;
        }
        let Some(mut session) = self
            .studio
            .tools
            .terminal
            .take_if(|s| s.allow(ticket, clicks))
        else {
            return;
        };
        let Stage::Review(dir) = session.stage else {
            return;
        };
        let cols = if w.viewport_size().width < px(680.) {
            36
        } else {
            72
        };
        match pty::Shell::open(dir, cols) {
            Ok(shell) => {
                let focus = cx.focus_handle();
                focus.focus(w, cx);
                session.stage = Stage::Running(Box::new(shell), focus);
                session.since = Instant::now();
                session.ready = false;
                self.studio.tools.terminal = Some(session);
            }
            Err(e) => self.notice = e,
        }
        cx.notify();
    }

    fn type_terminal(
        &mut self,
        ticket: Uuid,
        k: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.terminal_current(ticket) || !w.is_window_active() {
            return;
        }
        let Some(State {
            stage: Stage::Running(shell, focus),
            ..
        }) = &mut self.studio.tools.terminal
        else {
            return;
        };
        if !focus.is_focused(w) || k.modifiers.platform {
            return;
        }
        cx.stop_propagation();
        w.prevent_default();
        if let Some(text) = key(k, shell.application_cursor())
            && let Err(e) = shell.key(&text)
        {
            self.close_terminal(ticket, &e, cx);
        }
    }

    pub(super) fn terminal_card(&self, cx: &Context<Self>) -> Option<Div> {
        let session = self.studio.tools.terminal.as_ref()?;
        let ticket = session.ticket;
        let running = matches!(session.stage, Stage::Running(..));
        let cancel = Button::new("terminal-stop")
            .label(if running { "结束终端" } else { "取消" })
            .on_click(cx.listener(move |s, _, _, cx| s.close_terminal(ticket, "", cx)));
        let card = v_flex().gap_3().w_full().min_w_0();
        Some(match &session.stage{
            Stage::Picking=>card.child(muted("请选择本机工作目录。",cx)).child(cancel),
            Stage::Review(dir)=>card.child(div().font_weight(FontWeight::SEMIBOLD).child("确认开启本机交互终端"))
                .when(session.panel.is_some(),|v|v.child("Chrome 请求在所选工作区启动。开启后请单独确认共享当前画面。未共享或关闭标签页会结束本次终端。"))
                .child(div().rounded(px(9.)).p_3().bg(cx.theme().muted).child(dir.path.display().to_string()))
                .child("命令拥有当前账户权限，可以读取私密文件、访问网络、修改或删除目录外的内容。所选目录仅指定起始位置。")
                .child(muted("启动 /bin/bash --noprofile --norc -i。不带入表单参数或模型凭据。临时 HOME 在结束时删除，请将工作保存在项目目录。",cx))
                .child(muted("仅接受当前窗口的键盘输入。切换页面或对话、15 分钟无输入或运行满 2 小时会结束终端。",cx))
                .child(h_flex().w_full().justify_between().gap_2().flex_wrap().child(cancel).child(
                    Button::new("terminal-approve").label("仅开启本次").primary().disabled(!session.allow(ticket,1))
                        .on_click(cx.listener(move |s,e:&ClickEvent,w,cx|s.start_terminal(ticket,e.click_count(),w,cx)))
                )),
            Stage::Running(shell,focus)=>{
                let focus=focus.clone();
                card.child(h_flex().w_full().justify_between().gap_2().flex_wrap()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("本机终端  ·  bash")).child(cancel))
                    .when_some(session.panel.as_ref(),|v,link|{
                        if link.shared {
                            v.child("Chrome 正在只读查看终端画面。请勿输入隐私信息。结束终端即停止共享。")
                        } else {
                            v.child("尚未共享。授权后，发起请求的 Chrome 终端页可查看当前画面及后续输出，包括命令和敏感内容。仅在桌面输入，请勿录入密码。")
                            .child(Button::new("terminal-share").label("仅本次共享只读画面").disabled(!session.ready)
                                .on_click(cx.listener(move |s,e:&ClickEvent,w,cx|s.share_terminal(ticket,e.click_count(),w,cx))))
                        }
                    })
                    .child(div().id("terminal-screen").w_full().min_w_0().rounded(px(10.)).p_3()
                        .font_family("Menlo").line_height(px(17.)).text_size(px(12.5))
                        .bg(rgb(0x151925)).text_color(rgb(0xddeee9))
                        .border_1().border_color(rgb(0x343b4e))
                        .focus(|v|v.border_color(rgb(0x44b79f)))
                        .overflow_x_scroll().whitespace_nowrap()
                        .track_focus(&focus).on_click(cx.listener(move|_,_,w,cx|focus.focus(w,cx)))
                        .on_key_down(cx.listener(move |s,e:&KeyDownEvent,w,cx|s.type_terminal(ticket,&e.keystroke,w,cx)))
                        .child(display::render(shell.screen())))
                    .child(muted("点击终端后键入。Ctrl+C 中断，Ctrl+D 退出。不能粘贴，内容不发送给模型。",cx))
            }
        })
    }
}
