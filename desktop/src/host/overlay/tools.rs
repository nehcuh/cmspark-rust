//! A local, per-window selector for the same saved profiles and skill text
//! as the desktop. Only reviewed, explicit actions can run a task or edit a draft.
use super::*;
use crate::{
    execution::{Mode as Operation, Prepared, profile::Profile},
    hub::{self, Entry, Kind},
    runtime::Request,
    store::jobs::Service,
};
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(test)]
mod tests;

const CHANGED: &str = "选择或会话已变化，请返回后重新选择。";
const BUSY: &str = "请先完成当前工具操作或授权。";

struct Run {
    id: u64,
    cancel: Arc<AtomicBool>,
}

impl Drop for Run {
    fn drop(&mut self) {
        // Only our own request, even if the runtime slot has since been reused.
        self.cancel.store(true, Ordering::Release);
    }
}

enum Step {
    List,
    Skill(Arc<Entry>, String),
    Edit(Profile),
    Review(Profile, Box<Prepared>),
    Job(Profile, Run),
}

pub(super) struct Picker {
    skill: bool,
    thread: String,
    revision: Uuid,
    focus: FocusHandle,
    step: Step,
    mode: Operation,
    target: Entity<TextareaState>,
    args: Entity<TextareaState>,
}

impl Picker {
    fn change(&mut self, step: Step) {
        self.step = step;
        self.revision = Uuid::new_v4();
    }

    fn select_mode(&mut self, mode: Operation, w: &mut Window, cx: &mut App) {
        self.mode = mode;
        for input in [&self.target, &self.args] {
            input.update(cx, |i, cx| i.set_value("", w, cx));
        }
        if mode != Operation::List {
            self.target.update(cx, |i, cx| i.focus(w, cx));
        }
        self.revision = Uuid::new_v4();
    }

    fn running(&self, app: &Workspace) -> bool {
        matches!(&self.step, Step::Job(_,run) if app.studio.runtime.running().iter().any(|r| r.id == run.id))
    }

    fn output<'a>(&self, app: &'a Workspace) -> Option<&'a str> {
        let Step::Job(_, run) = &self.step else {
            return None;
        };
        let rt = &app.studio.runtime;
        if rt.tool_output_job != Some(run.id) || run.cancel.load(Ordering::Acquire) {
            return None;
        }
        rt.tool_output.as_deref()
    }
}

impl Overlay {
    pub(super) fn show_tools(&mut self, skill: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_plan(cx) {
            return;
        }
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        self.tools = Some(Picker {
            skill,
            thread: self.thread.clone(),
            revision: Uuid::new_v4(),
            focus,
            step: Step::List,
            mode: Operation::List,
            target: cx.new(|cx| TextareaState::new(w, cx).auto_grow(1, 3)),
            args: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(1, 4)
                    .placeholder(r#"JSON 参数，如 {"query":"发布记录"}"#)
            }),
        });
        self.error.clear();
        cx.notify();
    }

    fn tool_back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.error.clear();
        if let Some(p) = &mut self.tools {
            w.focus(&p.focus, cx);
            match &p.step {
                Step::List => {
                    self.tools = None;
                    self.input.update(cx, |i, cx| i.focus(w, cx));
                }
                Step::Skill(..) | Step::Edit(_) => p.change(Step::List),
                Step::Review(profile, _) | Step::Job(profile, _) => {
                    p.change(Step::Edit(profile.clone()))
                }
            }
        }
        cx.notify();
    }

    fn tool_owner(&self, revision: Uuid, cx: &App) -> Result<Entity<Workspace>> {
        let owner = self.workspace.upgrade().ok_or(CHANGED)?;
        let app = owner.read(cx);
        if !self.quick
            || !self.owns(cx)
            || self.waiting
            || self.running(cx)
            || self.input_busy()
            || self.projects.is_some()
            || app.linked()
            || app.studio.migration.busy()
            || app.studio.quick.thread != self.thread
            || !self
                .tools
                .as_ref()
                .is_some_and(|p| p.revision == revision && p.thread == self.thread)
            || (!self.thread.is_empty()
                && Some(app.quick_tail(&self.thread, cx)?) != app.studio.quick.last_reply)
        {
            return Err(CHANGED.into());
        }
        Ok(owner)
    }

    fn select_tool(
        &mut self,
        revision: Uuid,
        entry: &Arc<Entry>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let owner = self.tool_owner(revision, cx)?;
        let db = owner.read(cx).local.as_ref().ok_or(CHANGED)?;
        let p = self.tools.as_mut().ok_or(CHANGED)?;
        if !matches!(p.step, Step::List) || p.skill != entry.is_skill() {
            return Err(CHANGED.into());
        }
        match &entry.kind {
            Kind::SavedSkill => p.change(Step::Skill(entry.clone(), entry.preview_skill(db)?)),
            Kind::SavedMcp(profile) if profile.current_in(db) => {
                p.select_mode(Operation::List, w, cx);
                p.change(Step::Edit(profile.clone()));
            }
            _ => return Err("连接已变化或已停用，请在设置中核对。".into()),
        }
        Ok(())
    }

    fn review_mcp(&mut self, revision: Uuid, w: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        let owner = self.tool_owner(revision, cx)?;
        let app = owner.read(cx);
        let p = self.tools.as_mut().ok_or(CHANGED)?;
        let Step::Edit(profile) = &p.step else {
            return Err(CHANGED.into());
        };
        if !app.can_open_tool_settings() {
            return Err(BUSY.into());
        }
        if !profile.current_in(app.local.as_ref().ok_or(CHANGED)?) {
            return Err(CHANGED.into());
        }
        let request =
            profile.prepare(p.mode, &p.target.read(cx).value(), &p.args.read(cx).value())?;
        w.focus(&p.focus, cx);
        p.change(Step::Review(profile.clone(), Box::new(request)));
        let shown = p.revision;
        cx.spawn(async move |this, cx| {
            for (ms, expire) in [(560, false), (90000, true)] {
                cx.background_executor()
                    .timer(Duration::from_millis(ms))
                    .await;
                if !this
                    .update(cx, |s, cx| {
                        let Some(p) = s.tools.as_mut().filter(|p| p.revision == shown) else {
                            return false;
                        };
                        if expire && let Step::Review(profile, _) = &p.step {
                            p.change(Step::Edit(profile.clone()));
                            s.error = "运行确认已过期，请重新核对。".into();
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }

    fn approve_mcp(
        &mut self,
        revision: Uuid,
        clicks: usize,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let owner = self.tool_owner(revision, cx)?;
        let p = self.tools.as_mut().ok_or(CHANGED)?;
        let Step::Review(_, request) = &p.step else {
            return Err(CHANGED.into());
        };
        if !w.is_window_active() || !request.can_confirm(request.ticket, clicks) {
            return Err("请在当前窗口核对运行范围后单击确认。".into());
        }
        let Step::Review(profile, request) = std::mem::replace(&mut p.step, Step::List) else {
            unreachable!()
        };
        p.change(Step::Edit(profile.clone()));
        let run = owner.update(cx, |app, cx| -> Result<Run> {
            if !app.can_open_tool_settings() {
                return Err(BUSY.into());
            }
            if !profile.current_in(app.local.as_ref().ok_or(CHANGED)?) {
                return Err(CHANGED.into());
            }
            app.run_task(Request::Execute(request), cx);
            let job = app
                .studio
                .runtime
                .running()
                .iter()
                .find(|r| r.kind.service() == Service::Tools)
                .ok_or_else(|| {
                    if app.notice.is_empty() {
                        BUSY.to_owned()
                    } else {
                        app.notice.clone()
                    }
                })?;
            Ok(Run {
                id: job.id,
                cancel: job.cancel_token(),
            })
        })?;
        p.change(Step::Job(profile, run));
        Ok(())
    }

    fn append_tool(
        &mut self,
        revision: Uuid,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let owner = self.tool_owner(revision, cx)?;
        let app = owner.read(cx);
        let db = app.local.as_ref().ok_or(CHANGED)?;
        let picker = self.tools.as_ref().ok_or(CHANGED)?;
        if self.input.read(cx).is_composing() {
            return Err(crate::ime::FINISH.into());
        }
        let draft = self.input.read(cx).value();
        let (next, added_taints) = match &picker.step {
            Step::Skill(entry, body) => (
                entry.append_skill(db, body, &draft)?,
                db.document_taints(true, &entry.name)?,
            ),
            Step::Job(profile, _) => {
                let output = picker.output(app).ok_or(CHANGED)?;
                if output.trim().is_empty() || output.chars().nth(20000).is_some() {
                    return Err("结果为空或超过预览范围，请在主窗口查看。".into());
                }
                let sep = if draft.is_empty() { "" } else { "\n\n" };
                let next = format!("{draft}{sep}参考材料《MCP · {}》\n{output}\n", profile.name);
                if next.len() > 128 * 1024 {
                    return Err("合并后请将草稿限制在 128 KiB 内。".into());
                }
                (
                    next,
                    crate::store::taints::TaintSet::singleton(
                        crate::store::taints::TaintClass::PrivateLocal,
                    ),
                )
            }
            _ => return Err(CHANGED.into()),
        };
        self.tools = None;
        self.input.update(cx, |input, cx| {
            input.set_value(next.clone(), w, cx);
            input.focus(w, cx);
        });
        owner.update(cx, |app, cx| {
            app.studio.quick.edit_draft(next);
            app.studio.quick.draft_taints.union_with(&added_taints);
            app.checkpoint_mini_later(cx);
        });
        Ok(())
    }
}

impl Overlay {
    pub(super) fn quick_tools(&self, _: &Window, cx: &Context<Self>) -> Div {
        let Some(p) = &self.tools else { return div() };
        let Some(owner) = self.workspace.upgrade() else {
            return div();
        };
        let app = owner.read(cx);
        let rev = p.revision;
        let t = cx.theme();
        let running = p.running(app);
        let title = match &p.step {
            Step::List if p.skill => "选择技能",
            Step::List => "选择 MCP 连接",
            Step::Skill(entry, _) => &entry.name,
            Step::Edit(profile) => &profile.name,
            Step::Review(..) => "确认运行范围",
            Step::Job(profile, _) => &profile.name,
        };
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut frame = v_flex()
            .size_full()
            .min_h_0()
            .p_4()
            .gap_3()
            .bg(t.background)
            .text_color(t.foreground)
            .track_focus(&p.focus)
            .capture_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" {
                    s.tool_back(w, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                h_flex()
                    .gap_2()
                    .flex_none()
                    .child(icon(if p.skill { "book-open" } else { "plug" }).text_color(t.primary))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(17.))
                            .child(title.to_owned()),
                    )
                    .child(
                        Button::new("quick-tool-back")
                            .small()
                            .ghost()
                            .label(if running {
                                "停止"
                            } else if matches!(p.step, Step::List) {
                                "返回对话"
                            } else {
                                "返回"
                            })
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.tools.as_ref().is_some_and(|p| p.revision == rev) {
                                    s.tool_back(w, cx)
                                }
                            })),
                    ),
            );
        #[cfg(target_os = "macos")]
        {
            frame = frame.on_action(cx.listener(|_, _: &CloseWorkspace, w, _| w.remove_window()));
        }
        let mut body = v_flex()
            .id(("quick-tool-body", gpui_kit::hash(&rev) as usize))
            .flex_1()
            .min_h_0()
            .gap_2()
            .overflow_y_scroll()
            .text_sm();
        let mut footer = h_flex()
            .id(("quick-tool-footer", gpui_kit::hash(&rev) as usize))
            .gap_2()
            .flex_none()
            .justify_end();
        let hint = |note: &str| {
            div()
                .text_size(px(13.))
                .text_color(t.muted_foreground)
                .child(note.to_owned())
        };
        let mut append = false;
        match &p.step {
            Step::List => {
                let entries = app
                    .local
                    .as_ref()
                    .ok_or_else(|| CHANGED.to_owned())
                    .and_then(|db| hub::installed(db, p.skill));
                match entries {
                    Err(e) => body = body.child(hint(&e)),
                    Ok(list) if list.is_empty() => {
                        body = body.child(hint(if p.skill {
                            "还没有已安装的技能。请在主窗口「设置 → Skill 技能」中添加。"
                        } else {
                            "还没有已保存的 MCP 连接。请在主窗口「设置 → MCP」中添加。"
                        }))
                    }
                    Ok(list) => {
                        body = body.child(hint(if p.skill {
                            "先查看技能全文，再决定是否加入草稿。"
                        } else {
                            "选择连接后可查询能力或指定操作。运行前需单独核对。"
                        }));
                        for (i, item) in list.into_iter().enumerate() {
                            let key = gpui_kit::hash(&(rev, i, &item.name)) as usize;
                            let disabled =
                                matches!(&item.kind, Kind::SavedMcp(profile) if profile.disabled);
                            body = body.child(
                                h_flex()
                                    .id(("quick-tool-row", key))
                                    .gap_2()
                                    .p_2()
                                    .rounded(px(10.))
                                    .bg(t.muted)
                                    .flex_none()
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(item.name.clone()),
                                            )
                                            .child(hint(&item.description).truncate()),
                                    )
                                    .child(
                                        Button::new(("quick-tool-choose", i))
                                            .small()
                                            .label(if p.skill { "查看" } else { "选择" })
                                            .disabled(disabled)
                                            .on_click(cx.listener(move |s, _, w, cx| {
                                                s.error = s
                                                    .select_tool(rev, &item, w, cx)
                                                    .err()
                                                    .unwrap_or_default();
                                                cx.notify();
                                            })),
                                    ),
                            );
                        }
                    }
                }
            }
            Step::Skill(_, text) => {
                body = body
                    .child(hint("加入草稿后可编辑。发送前不会提交给模型。"))
                    .child(text.clone());
                append = true;
            }
            Step::Edit(profile) => {
                body = body
                    .child(hint(if profile.http() {
                        "HTTP 服务 · 提交前核对地址和参数。"
                    } else {
                        "本机程序 · 每次查询或调用都需要启动服务。"
                    }))
                    .child(
                        h_flex().flex_wrap().gap_1().flex_none().children(
                            Operation::mcp_actions()
                                .enumerate()
                                .map(|(index, (mode, label))| {
                                    Button::new(("quick-mcp-operation", index))
                                        .small()
                                        .label(label)
                                        .when_else(mode == p.mode, |b| b.primary(), |b| b.ghost())
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            if let Some(p) = s
                                                .tools
                                                .as_mut()
                                                .filter(|p| p.revision == rev && p.mode != mode)
                                            {
                                                p.select_mode(mode, w, cx);
                                                s.error.clear();
                                                cx.notify();
                                            }
                                        }))
                                }),
                        ),
                    );
                let label = match p.mode {
                    Operation::Call => Some("工具名称"),
                    Operation::Read => Some("资源 URI"),
                    Operation::Prompt => Some("提示词名称"),
                    _ => None,
                };
                if let Some(label) = label {
                    body = body
                        .child(label)
                        .child(Textarea::new(&p.target).aria_label(label));
                    if p.mode != Operation::Read {
                        body = body.child(Textarea::new(&p.args).aria_label("JSON 参数"));
                    }
                } else {
                    body = body.child(hint(
                        "先查询可用的工具、资源和提示词。查询不会发送对话内容。",
                    ));
                }
                footer = footer.child(
                    Button::new("quick-mcp-review")
                        .small()
                        .primary()
                        .label("核对本次运行")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.error = s.review_mcp(rev, w, cx).err().unwrap_or_default();
                            cx.notify();
                        })),
                );
            }
            Step::Review(_, request) => {
                body = body
                    .child(hint(request.approval_scope()))
                    .child(request.preview.clone());
                footer = footer.child(
                    Button::new("quick-mcp-approve")
                        .small()
                        .primary()
                        .label("仅批准本次")
                        .disabled(!request.can_confirm(request.ticket, 1))
                        .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                            s.error = s
                                .approve_mcp(rev, e.click_count(), w, cx)
                                .err()
                                .unwrap_or_default();
                            cx.notify();
                        })),
                );
            }
            Step::Job(_, run) => {
                if running {
                    body = body.child(hint(
                        "MCP 正在运行。停止或关闭窗口会请求取消，已完成的操作无法撤销。",
                    ));
                } else if let Some(text) = p.output(app) {
                    append = !text.trim().is_empty() && text.chars().nth(20000).is_none();
                    body = body
                        .child(hint(if append {
                            "结果来自外部服务，仅供参考。请检查敏感内容后再加入草稿。"
                        } else {
                            "结果为空或超过预览范围。最多显示前 20,000 字，完整结果可在主窗口查看。"
                        }))
                        .child(text.chars().take(20000).collect::<String>());
                } else {
                    let detail = app
                        .local
                        .as_ref()
                        .and_then(|db| db.job(run.id).ok())
                        .filter(|j| j.state != "done" && !j.detail.is_empty())
                        .map(|j| j.detail)
                        .unwrap_or_else(|| "没有可用结果，请返回核对。".into());
                    body = body.child(hint(&detail));
                }
            }
        }
        if append {
            footer = footer.child(
                Button::new("quick-tool-append")
                    .small()
                    .primary()
                    .label("加入草稿")
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.error = s.append_tool(rev, w, cx).err().unwrap_or_default();
                        cx.notify();
                    })),
            );
        }
        frame
            .child(body)
            .when(!self.error.is_empty(), |v| v.child(hint(&self.error)))
            .child(footer)
    }
}
