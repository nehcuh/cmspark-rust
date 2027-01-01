//! Only the live agent session can advertise choices. Editing a selection
//! never contacts a program. The next reviewed turn negotiates it first.
use super::*;
use crate::protocol::options::{Kind, Options, Review, Selection, Usage};

#[derive(Default)]
pub(super) struct Choices {
    pub(super) usage: Option<Usage>,
    menu: Option<Kind>,
    changes: Vec<Selection>,
}

impl Choices {
    pub(super) fn changed(&self) -> bool {
        !self.changes.is_empty()
    }

    fn choose(&mut self, options: &Options, change: Selection) {
        self.menu = None;
        let Some(s) = options.selector(change.kind) else {
            return;
        };
        if !s.choices.iter().any(|c| c.id == change.id) {
            return;
        }
        self.changes.retain(|c| c.kind != change.kind);
        if s.current != change.id {
            self.changes.push(change);
        }
    }
}

impl conversation::Selection {
    fn settings_review(&self) -> Review {
        Review {
            original: self.link.settings().as_ref().clone(),
            changes: self.choices.changes.clone(),
        }
    }

    pub(super) fn bind_settings(&self, p: &mut Prepared) -> Result<()> {
        let review = self.settings_review();
        for change in &review.changes {
            review.original.request("", change)?;
        }
        p.bind_settings(review)
    }
}

fn title(kind: Kind) -> &'static str {
    match kind {
        Kind::Model => "模型",
        Kind::Mode => "运行模式",
    }
}

fn short(name: &str) -> String {
    if name.chars().count() > 30 {
        let start: String = name.chars().take(14).collect();
        let end: String = name
            .chars()
            .rev()
            .take(13)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("{start}…{end}")
    } else {
        name.into()
    }
}

fn usage_line(usage: Usage) -> String {
    let pct = (u128::from(usage.used) * 100 + u128::from(usage.size / 2)) / u128::from(usage.size);
    format!("上下文  {} / {} · {pct}%", usage.used, usage.size)
}

impl Workspace {
    pub(super) fn review_agent_settings(&self, p: &Prepared, cx: &App) -> Option<Div> {
        if p.mode != Mode::Agent {
            return None;
        }
        let review;
        let bound = if let Some(review) = p.reviewed_settings() {
            review
        } else {
            let ticket = p.resume?;
            let session = &self.studio.tools.reconnect.as_ref()?.session;
            if ticket != session.ticket {
                return None;
            }
            review = session.settings_review();
            &review
        };
        let mut lines = Vec::new();
        for kind in [Kind::Model, Kind::Mode] {
            let Some(selector) = bound.original.selector(kind) else {
                continue;
            };
            let current = selector.current_name();
            if let Some(change) = bound.changes.iter().find(|c| c.kind == kind) {
                let selected = selector.choices.iter().find(|v| v.id == change.id)?;
                let mut line = format!("{}  {} → {}", title(kind), current, selected.name);
                if !selected.name.eq_ignore_ascii_case(&selected.id) {
                    line.push_str(&format!("（{}）", selected.id));
                }
                lines.push(line);
            } else {
                lines.push(format!("{}  {current}", title(kind)));
            }
        }
        if lines.is_empty() {
            return None;
        }
        Some(
            v_flex()
                .gap_1()
                .children(lines.into_iter().map(|line| div().child(line)))
                .when(bound.changes.iter().any(|s| s.kind == Kind::Model), |v| {
                    v.child(muted(
                        "新模型可能由其他服务提供，也会接收原会话上下文。",
                        cx,
                    ))
                })
                .when(bound.changes.iter().any(|s| s.kind == Kind::Mode), |v| {
                    v.child(muted(
                        "运行模式决定助手可自行执行哪些操作。向 CMspark 申请的权限仍需单独确认。",
                        cx,
                    ))
                }),
        )
    }

    pub(super) fn agent_settings(&self, cx: &Context<Self>) -> Option<Div> {
        let t = &self.studio.tools;
        let Some(session) = &t.conversation else {
            let activity = self.studio.runtime.acp.as_ref()?;
            let connection = t.profiles.selected.as_ref()?.connection_id();
            if t.last_desktop_job != Some(activity.job)
                || !t.agent.transcript.last_completed(activity.job, connection)
            {
                return None;
            }
            let receipt = activity.settings()?;
            let mut labels = Vec::new();
            for kind in [Kind::Model, Kind::Mode] {
                if let Some(s) = receipt.selector(kind) {
                    labels.push(format!("{} {}", title(kind), short(s.current_name())));
                }
            }
            if let Some(usage) = receipt.usage {
                labels.push(usage_line(usage));
            }
            return (!labels.is_empty())
                .then(|| muted(format!("上一轮 · {}", labels.join("   ")), cx));
        };
        if !session.link.active() || !t.agent.transcript.completed_session(session) {
            return None;
        }
        let options = session.link.settings();
        if options.mode.is_none() && options.model.is_none() && options.usage.is_none() {
            return None;
        }
        let owner = (session.ticket, session.last_job?);
        let mut selectors = h_flex().gap_1().flex_wrap().min_w_0();
        for kind in [Kind::Model, Kind::Mode] {
            let Some(selector) = options.selector(kind) else {
                continue;
            };
            let change = session.choices.changes.iter().find(|s| s.kind == kind);
            let next = change.and_then(|c| selector.choices.iter().find(|v| v.id == c.id));
            let name = next.map_or(selector.current_name(), |c| c.name.as_str());
            let label = format!(
                "{}{}  {}",
                if next.is_some() { "下轮" } else { "" },
                title(kind),
                short(name)
            );
            if selector.choices.len() == 1
                || (kind == Kind::Mode
                    && t.elevated_session()
                    && matches!(selector.current.as_str(), "auto" | "yolo"))
            {
                selectors = selectors.child(muted(label, cx));
            } else {
                let tooltip = if next.is_some() {
                    format!("当前为 {}，核对后切换到 {name}", selector.current_name())
                } else {
                    format!("{} · {name}", title(kind))
                };
                selectors = selectors.child(
                    Button::new(match kind {
                        Kind::Model => "acp-model",
                        Kind::Mode => "acp-mode",
                    })
                    .xsmall()
                    .ghost()
                    .label(label)
                    .tooltip(tooltip)
                    .icon(icon("chevron-down").size(px(13.)))
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.pick_setting(owner, kind, None, w, cx)),
                    ),
                );
            }
        }
        let mut area = v_flex().gap_1().px_1().min_w_0();
        if let Some(kind) = session.choices.menu
            && let Some(selector) = options.selector(kind)
        {
            let mut menu = h_flex()
                .flex_wrap()
                .id("acp-settings-options")
                .max_h(px(142.))
                .overflow_y_scroll()
                .p_1()
                .gap_1()
                .rounded(px(10.))
                .bg(cx.theme().muted);
            for (i, item) in selector.choices.iter().enumerate() {
                // Kimi exposes its privileges in the same list as plan mode.
                // Keep one entry point with a visible scope and expiry.
                let permission_mode = kind == Kind::Mode
                    && matches!(item.id.as_str(), "yolo" | "auto")
                    && selector.choices.iter().any(|c| c.id == "default")
                    && selector.choices.iter().any(|c| c.id == "plan");
                let current = selector.current == item.id;
                let pending = session
                    .choices
                    .changes
                    .iter()
                    .any(|c| c.kind == kind && c.id == item.id);
                let suffix = if current {
                    "  · 当前"
                } else if pending {
                    "  · 下轮"
                } else {
                    ""
                };
                let id = item.id.clone();
                menu = menu.child(
                    Button::new(("acp-setting-choice", i))
                        .small()
                        .ghost()
                        .label(if permission_mode {
                            format!("{} · 请从权限选择", short(&item.name))
                        } else {
                            format!("{}{suffix}", short(&item.name))
                        })
                        .disabled(permission_mode)
                        .tooltip(format!("{} · {}", item.name, item.id))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.pick_setting(owner, kind, Some(id.clone()), w, cx)
                        })),
                );
            }
            area = area.child(menu);
        }
        Some(
            area.child(
                h_flex()
                    .justify_between()
                    .flex_wrap()
                    .gap_1()
                    .child(selectors)
                    .when_some(options.usage, |v, u| v.child(muted(usage_line(u), cx))),
            ),
        )
    }

    fn pick_setting(
        &mut self,
        owner: (uuid::Uuid, u64),
        kind: Kind,
        id: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !w.is_window_active() || !self.tool_form_current() || !self.agent_scope_current(w, cx) {
            return;
        }
        let t = &mut self.studio.tools;
        if t.mode != Mode::Agent
            || t.pending.is_some()
            || t.agent.task.read(cx).is_composing()
            || !t.current(self.local.as_ref())
        {
            return;
        }
        let Some(session) = &mut t.conversation else {
            return;
        };
        if (session.ticket, session.last_job) != (owner.0, Some(owner.1))
            || !t.agent.transcript.completed_session(session)
        {
            return;
        }
        if let Some(id) = id {
            if session.choices.menu != Some(kind) {
                return;
            }
            session
                .choices
                .choose(&session.link.settings(), Selection { kind, id });
            t.agent.task.update(cx, |v, cx| v.focus(w, cx));
        } else {
            session.choices.menu = (session.choices.menu != Some(kind)).then_some(kind);
        }
        cx.notify();
    }
}
