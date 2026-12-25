//! Phase 3A Browser Task Evidence Drawer & Inline Tool Step Timeline
//! (`DESIGN.md` Components #2 & #4, Responsive Behavior, Accessibility).
//!
//! Defaults to evidence-first display (sanitized `display_url`, engine badge,
//! step timeline with monospace elapsed times, verified/observed/unknown sources
//! & excerpts, explicit amber `OutcomeUnknown` warning, opt-in read-only preview
//! suspended on takeover/sensitive fields, and generation-bound controls).

use super::*;
use crate::host::coordinator::{TaskStatus, TaskStep, TaskView, TrustDomain, VerificationState};
use component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    clipboard::Clipboard,
    h_flex,
    input::Input,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;

/// Explicit ownership binding for the Evidence Drawer (`P1-01`): ensures switching
/// conversations never leaks foreign task controls or evidence across threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DrawerTarget {
    pub(crate) thread_id: String,
    pub(crate) task_id: String,
    pub(crate) task_generation: u64,
}

pub(super) fn format_elapsed_ms(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m{:02}s", secs / 60, secs % 60)
    }
}

pub(super) const fn trust_domain_label(domain: TrustDomain) -> &'static str {
    match domain {
        TrustDomain::PublicResearch => "公开研究",
        TrustDomain::IsolatedCdp => "独立无头浏览器",
        TrustDomain::LoggedInChrome => "已登录 Chrome",
        TrustDomain::LocalTools => "本机工具",
        TrustDomain::ChatOnly => "仅对话",
    }
}

fn verification_icon(state: VerificationState) -> &'static str {
    match state {
        VerificationState::Verified => "check",
        VerificationState::Observed => "eye",
        VerificationState::OutcomeUnknown => "triangle-alert",
    }
}

fn status_icon(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Running => "activity",
        TaskStatus::Paused => "pause",
        TaskStatus::HumanTakeover => "hand",
        TaskStatus::AwaitingLoginEscalation => "lock",
        TaskStatus::OutcomeUnknown => "triangle-alert",
        TaskStatus::Completed => "check",
        TaskStatus::Stopped => "square",
        TaskStatus::Failed => "x",
    }
}

fn status_accent_color(status: TaskStatus, dark: bool, cx: &App) -> Hsla {
    match status {
        TaskStatus::Completed => semantic_success(dark),
        TaskStatus::OutcomeUnknown
        | TaskStatus::Paused
        | TaskStatus::HumanTakeover
        | TaskStatus::AwaitingLoginEscalation => semantic_warning(dark),
        TaskStatus::Failed => semantic_danger(dark),
        TaskStatus::Running => cx.theme().primary,
        TaskStatus::Stopped => cx.theme().muted_foreground,
    }
}

fn verification_color(state: VerificationState, dark: bool, cx: &App) -> Hsla {
    match state {
        VerificationState::Verified => semantic_success(dark),
        VerificationState::Observed => cx.theme().secondary_foreground,
        VerificationState::OutcomeUnknown => semantic_warning(dark),
    }
}

fn format_timestamp_hms(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "--:--:--".into())
}

fn evidence_counts(view: &TaskView) -> (usize, usize, usize) {
    let mut verified = 0usize;
    let mut observed = 0usize;
    let mut unknown = 0usize;
    for entry in &view.evidence {
        match entry.verification {
            VerificationState::Verified => verified += 1,
            VerificationState::Observed => observed += 1,
            VerificationState::OutcomeUnknown => unknown += 1,
        }
    }
    (verified, observed, unknown)
}

fn step_row_compact(step: &TaskStep, dark: bool, cx: &App) -> Div {
    let t = cx.theme();
    let v_color = if !step.finished {
        t.primary
    } else {
        verification_color(step.verification, dark, cx)
    };
    let status_tag = if !step.finished {
        "进行中"
    } else {
        step.verification.label()
    };
    let glyph = if !step.finished {
        "activity"
    } else {
        verification_icon(step.verification)
    };
    let mut row = v_flex().gap_0p5().w_full().child(
        h_flex()
            .w_full()
            .gap_1p5()
            .items_center()
            .child(icon(glyph).size(px(13.)).text_color(v_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(t.foreground)
                    .child(step.label.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(v_color)
                    .child(status_tag),
            )
            .child(
                div()
                    .flex_none()
                    .font_family("Consolas")
                    .text_size(px(11.5))
                    .text_color(t.muted_foreground)
                    .child(format_elapsed_ms(step.elapsed_ms)),
            ),
    );
    if let Some(url) = &step.display_url {
        row = row.child(
            div()
                .pl_4()
                .truncate()
                .text_size(px(11.5))
                .text_color(t.muted_foreground)
                .child(url.clone()),
        );
    }
    row
}

impl Workspace {
    /// Returns the authoritative `TaskView` belonging strictly to the currently selected
    /// conversation (`P1-01`). Never leaks a foreign conversation's task controls or
    /// evidence into an unrelated thread. Pure in-memory lookup (zero SQLite I/O).
    pub(super) fn evidence_drawer_task_view(&self) -> Option<TaskView> {
        let selected_thread = self
            .local
            .as_ref()
            .and_then(|db| db.selected_public_id_cached());
        if let Some(target) = &self.evidence_drawer_target {
            if selected_thread == Some(target.thread_id.as_str())
                && let Some(view) = self.host.coordinator.task_view(&target.task_id)
                && view.thread_id == target.thread_id
            {
                return Some(view);
            }
            return None;
        }
        if let Some(view) = self.selected_isolated_task_view().filter(|v| {
            selected_thread == Some(v.thread_id.as_str())
                && (v.status.is_active()
                    || v.live_human_control
                    || v.takeover_view_open
                    || v.outcome_unknown
                    || v.current_display_url.is_some()
                    || !v.steps.is_empty()
                    || !v.evidence.is_empty())
        }) {
            return Some(view);
        }
        self.selected_thread_task_view().filter(|v| {
            selected_thread == Some(v.thread_id.as_str())
                && v.domain != TrustDomain::ChatOnly
                && (v.status.is_active()
                    || v.outcome_unknown
                    || v.current_display_url.is_some()
                    || !v.steps.is_empty()
                    || !v.evidence.is_empty())
        })
    }

    /// Determines whether the on-demand right Evidence Drawer should be visible right now.
    /// Auto-opens for running web tasks across all three web domains (`P2-02`) as well as
    /// live takeover and `OutcomeUnknown` states, unless explicitly dismissed for that
    /// exact `(task_id, task_generation)`.
    pub(super) fn should_show_evidence_drawer(&self, view: Option<&TaskView>) -> bool {
        let Some(view) = view else {
            return false;
        };
        if view.takeover_view_open {
            return true;
        }
        if self
            .evidence_drawer_target
            .as_ref()
            .is_some_and(|t| t.task_id == view.task_id && t.thread_id == view.thread_id)
        {
            return true;
        }
        if self
            .evidence_drawer_dismissed
            .as_ref()
            .is_some_and(|(id, g)| id == &view.task_id && *g == view.task_generation)
        {
            return false;
        }
        view.live_human_control
            || view.status.is_active()
            || view.outcome_unknown
            || (view.domain == TrustDomain::IsolatedCdp && view.current_display_url.is_some())
    }

    pub(super) fn open_evidence_drawer_for(&mut self, view: &TaskView, cx: &mut Context<Self>) {
        self.evidence_drawer_target = Some(DrawerTarget {
            thread_id: view.thread_id.clone(),
            task_id: view.task_id.clone(),
            task_generation: view.task_generation,
        });
        self.evidence_drawer_dismissed = None;
        cx.notify();
    }

    pub(super) fn close_evidence_drawer(
        &mut self,
        task_key: Option<(String, u64)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.evidence_drawer_target = None;
        self.evidence_preview_opt_in = None;
        self.evidence_drawer_dismissed = task_key;
        if self.page == Page::Chat && !self.archived {
            self.input.update(cx, |i, cx| i.focus(w, cx));
        } else {
            w.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// Compact, collapsible inline tool step timeline rendered inside its originating
    /// assistant message (`DESIGN.md` Component #2, `P1-02`, `P2-01`).
    pub(super) fn inline_tool_timeline(
        &self,
        this: Entity<Workspace>,
        view: &TaskView,
        cx: &App,
    ) -> AnyElement {
        let t = cx.theme();
        let dark = t.is_dark();
        let accent = status_accent_color(view.status, dark, cx);
        let (verified_count, observed_count, unknown_count) = evidence_counts(view);
        let mut parts = vec![
            trust_domain_label(view.domain).to_owned(),
            view.status.label().to_owned(),
        ];
        if verified_count > 0 {
            parts.push(format!("已核验 {verified_count} 份"));
        }
        if observed_count > 0 {
            parts.push(format!("已观察 {observed_count} 份"));
        }
        if unknown_count > 0 {
            parts.push(format!("待核对 {unknown_count} 份"));
        }
        if verified_count == 0
            && observed_count == 0
            && unknown_count == 0
            && !view.steps.is_empty()
        {
            parts.push(format!("{} 步", view.steps.len()));
        }
        let summary_text = parts.join(" · ");
        // Per-task collapse state (`P2-F`): collapsing one turn never collapses other turns.
        let collapsed = self.inline_steps_collapsed.contains(&view.task_id);
        let toggle_task_id = view.task_id.clone();
        let toggle_entity = this.clone();
        let drawer_entity = this.clone();
        let outcome_entity = this;
        let target_for_drawer = view.clone();
        let target_for_outcome = view.clone();
        let has_unknown = view.outcome_unknown
            || unknown_count > 0
            || view
                .steps
                .iter()
                .any(|s| s.verification == VerificationState::OutcomeUnknown);

        let mut strip = v_flex()
            .id(SharedString::from(format!(
                "inline-tool-timeline-{}",
                view.task_id
            )))
            .test_support()
            .w_full()
            .rounded(px(14.))
            .border_1()
            .border_color(if has_unknown {
                semantic_warning(dark)
            } else {
                border_control(dark)
            })
            .bg(t.muted)
            .px_3()
            .py_2()
            .gap_1p5()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        icon(status_icon(view.status))
                            .size(px(14.))
                            .text_color(accent),
                    )
                    .child(
                        div()
                            .id("inline-tool-timeline")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.foreground)
                            .child(summary_text),
                    )
                    .when(!view.steps.is_empty(), |row| {
                        let toggle_id =
                            SharedString::from(format!("inline-timeline-toggle-{}", view.task_id));
                        row.child(
                            Button::new(toggle_id)
                                .xsmall()
                                .ghost()
                                .label(if collapsed { "展开步骤" } else { "收起" })
                                .on_click(move |_, _, cx| {
                                    toggle_entity.update(cx, |s, cx| {
                                        if !s.inline_steps_collapsed.remove(&toggle_task_id) {
                                            s.inline_steps_collapsed.insert(toggle_task_id.clone());
                                        }
                                        cx.notify();
                                    });
                                }),
                        )
                    })
                    .child(
                        Button::new("inline-timeline-open-drawer")
                            .xsmall()
                            .ghost()
                            .label("证据抽屉")
                            .on_click(move |_, _, cx| {
                                drawer_entity.update(cx, |s, cx| {
                                    s.open_evidence_drawer_for(&target_for_drawer, cx);
                                });
                            }),
                    ),
            );

        if !collapsed && !view.steps.is_empty() {
            let mut steps_box = v_flex()
                .id(SharedString::from(format!(
                    "inline-timeline-steps-{}",
                    view.task_id
                )))
                .test_support()
                .w_full()
                .gap_1()
                .pt_1()
                .border_t_1()
                .border_color(t.border);
            for step in view.steps.iter().rev().take(4).rev() {
                steps_box = steps_box.child(step_row_compact(step, dark, cx));
            }
            strip = strip.child(steps_box);
        }

        if has_unknown {
            strip = strip.child(
                h_flex()
                    .id("inline-outcome-unknown-notice")
                    .test_support()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(semantic_warning(dark))
                    .bg(t.background)
                    .px_2p5()
                    .py_1p5()
                    .child(
                        icon("triangle-alert")
                            .size(px(14.))
                            .text_color(semantic_warning(dark)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(t.foreground)
                            .child("动作已发出但结果未确认 — 请先核对页面，不要自动重试"),
                    )
                    .child(
                        Button::new("inline-outcome-check")
                            .xsmall()
                            .ghost()
                            .label("查看证据")
                            .on_click(move |_, _, cx| {
                                outcome_entity.update(cx, |s, cx| {
                                    s.open_evidence_drawer_for(&target_for_outcome, cx);
                                });
                            }),
                    ),
            );
        }

        strip.into_any_element()
    }

    /// On-demand Right Browser Task Evidence Drawer (`320px` on wide/medium; compact
    /// bounded pane on narrow `< 820px`), housing evidence-first display, step timeline,
    /// verified sources with clickable actions, opt-in read-only page preview, live
    /// same-target human takeover panel, and generation-bound controls.
    pub(super) fn evidence_drawer(
        &self,
        view: &TaskView,
        compact: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let dark = t.is_dark();
        let accent = status_accent_color(view.status, dark, cx);
        let is_isolated = view.domain == TrustDomain::IsolatedCdp;
        let is_running_isolated = is_isolated && view.status == TaskStatus::Running;
        let is_running_other = !is_isolated && view.status.is_active();
        let is_paused_or_human = view.live_human_control;
        let is_takeover_active = view.takeover_view_open;
        let can_stop_destroy = is_isolated && (view.status.is_active() || view.live_human_control);
        let needs_ack = view.outcome_unknown;
        let resume_pending = view.resume_pending;
        let has_url = is_isolated && view.current_display_url.is_some();
        let tid_pause = view.task_id.clone();
        let tid_takeover = view.task_id.clone();
        let tid_resume = view.task_id.clone();
        let tid_open = view.task_id.clone();
        let tid_stop = view.task_id.clone();
        let tid_preview = view.task_id.clone();
        let tid_expand = view.task_id.clone();
        let task_gen = view.task_generation;
        let url_rev = view.url_revision;
        let dismiss_key = (view.task_id.clone(), view.task_generation);

        let (verified_count, observed_count, unknown_count) = evidence_counts(view);
        let counts_label = if unknown_count > 0 {
            format!("核验 {verified_count} · 观察 {observed_count} · 待核对 {unknown_count}")
        } else if observed_count > 0 {
            format!("核验 {verified_count} · 观察 {observed_count}")
        } else {
            format!("已核验 {verified_count} 份")
        };

        let header = h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .pb_2()
            .border_b_1()
            .border_color(t.border)
            .child(icon("globe").size(px(15.)).text_color(t.primary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("网页任务证据"),
            )
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .py_0p5()
                    .rounded(px(8.))
                    .bg(t.accent)
                    .text_color(t.primary)
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .child(trust_domain_label(view.domain)),
            )
            .when_else(
                is_takeover_active,
                |row| {
                    // During active takeover, drawer stays open (`P2-G`): replace ineffective
                    // Close with an explicit takeover status indicator.
                    row.child(
                        div()
                            .id("evidence-drawer-takeover-pinned")
                            .test_support()
                            .flex_none()
                            .px_2()
                            .py_0p5()
                            .rounded(px(8.))
                            .bg(t.background)
                            .border_1()
                            .border_color(semantic_warning(dark))
                            .text_color(semantic_warning(dark))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("接管中"),
                    )
                },
                |row| {
                    row.child(
                        tool("evidence-drawer-close", "x", "关闭证据抽屉 (Esc)").on_click(
                            cx.listener(move |s, _, w, cx| {
                                s.close_evidence_drawer(Some(dismiss_key.clone()), w, cx);
                            }),
                        ),
                    )
                },
            );

        let status_card = v_flex()
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(border_control(dark))
            .bg(surface_elevated(dark))
            .p_2p5()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .gap_1p5()
                    .items_center()
                    .child(
                        icon(status_icon(view.status))
                            .size(px(14.))
                            .text_color(accent),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(accent)
                            .child(view.status.label()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.muted_foreground)
                            .child(counts_label),
                    ),
            )
            .when_some(view.current_display_url.clone(), |card, url| {
                card.child(
                    div()
                        .id("drawer-display-url")
                        .test_support()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(t.secondary_foreground)
                        .child(url),
                )
            })
            .when_some(view.last_control_error.clone(), |card, err| {
                card.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(semantic_danger(dark))
                        .child(err),
                )
            });

        let mut body = v_flex()
            .id("browser-evidence-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_2p5()
            .py_2()
            .child(status_card);

        if view.outcome_unknown {
            body = body.child(
                v_flex()
                    .id("drawer-outcome-unknown-banner")
                    .test_support()
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(semantic_warning(dark))
                    .bg(t.background)
                    .p_2p5()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                icon("triangle-alert")
                                    .size(px(14.))
                                    .text_color(semantic_warning(dark)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(semantic_warning(dark))
                                    .child("结果待核对"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(t.foreground)
                            .child("动作已发出但结果未确认 — 请先核对页面，不要自动重试。"),
                    ),
            );
        }

        if view.login_wall_detected {
            body = body.child(
                v_flex()
                    .id("drawer-login-wall-banner")
                    .test_support()
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(semantic_warning(dark))
                    .bg(t.background)
                    .p_2p5()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(icon("lock").size(px(13.)).text_color(semantic_warning(dark)))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("检测到登录页面"),
                            ),
                    )
                    .child(
                        muted(
                            "独立浏览器不持有登录态，不会自动切换。如需继续，请切换至「我的 Chrome」并选定已登录标签页。",
                            cx,
                        )
                        .text_size(px(12.))
                        .line_height(px(17.)),
                    ),
            );
        }

        if view.cleanup_failed {
            body = body.child(
                v_flex()
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(semantic_danger(dark))
                    .bg(t.background)
                    .p_2p5()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(semantic_danger(dark))
                            .child("临时浏览目录清理异常"),
                    )
                    .when_some(view.cleanup_error.clone(), |box_, err| {
                        box_.child(muted(err, cx).text_size(px(11.5)))
                    }),
            );
        }

        // Step timeline section
        let mut steps_section = v_flex().w_full().gap_1p5().child(
            h_flex()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.secondary_foreground)
                        .child("执行步骤与耗时"),
                )
                .child(
                    div()
                        .font_family("Consolas")
                        .text_size(px(11.5))
                        .text_color(t.muted_foreground)
                        .child(format!("{} 步", view.steps.len())),
                ),
        );
        if view.steps.is_empty() {
            steps_section = steps_section.child(muted("等待首个执行步骤…", cx).text_size(px(12.)));
        } else {
            for step in &view.steps {
                steps_section = steps_section.child(
                    v_flex()
                        .w_full()
                        .rounded(px(10.))
                        .bg(surface_elevated(dark))
                        .border_1()
                        .border_color(t.border)
                        .px_2p5()
                        .py_1p5()
                        .child(step_row_compact(step, dark, cx)),
                );
            }
        }
        body = body.child(steps_section);

        // Verified sources & excerpts section with expansion & clickable sanitized URLs (`P2-05`)
        let show_all_sources = self
            .evidence_sources_expanded
            .as_deref()
            .is_some_and(|id| id == view.task_id);
        let source_limit = if show_all_sources {
            view.evidence.len()
        } else {
            8
        };
        let total_evidence = view.evidence.len();
        let tid_expand_hdr = tid_expand.clone();
        let mut evidence_section = v_flex().w_full().gap_1p5().child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.secondary_foreground)
                        .child("来源与摘录证据"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .font_family("Consolas")
                                .text_size(px(11.5))
                                .text_color(t.muted_foreground)
                                .child(format!("{total_evidence} 项")),
                        )
                        .when(total_evidence > 8, |row| {
                            row.child(
                                Button::new("evidence-show-all")
                                    .xsmall()
                                    .ghost()
                                    .label(if show_all_sources {
                                        "收起至 8 项".to_owned()
                                    } else {
                                        format!("展开全部 {total_evidence} 项")
                                    })
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if s.evidence_sources_expanded.as_deref()
                                            == Some(tid_expand_hdr.as_str())
                                        {
                                            s.evidence_sources_expanded = None;
                                        } else {
                                            s.evidence_sources_expanded =
                                                Some(tid_expand_hdr.clone());
                                        }
                                        cx.notify();
                                    })),
                            )
                        }),
                ),
        );
        if view.evidence.is_empty() {
            evidence_section =
                evidence_section.child(muted("尚未采集到来源摘录。", cx).text_size(px(12.)));
        } else {
            for entry in view.evidence.iter().rev().take(source_limit) {
                let v_col = verification_color(entry.verification, dark, cx);
                let url_for_open = entry.display_url.clone();
                let can_open_https = url_for_open.starts_with("https://");
                let mut card = v_flex()
                    .w_full()
                    .rounded(px(10.))
                    .bg(surface_elevated(dark))
                    .border_1()
                    .border_color(t.border)
                    .p_2()
                    .gap_1()
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1p5()
                            .items_center()
                            .child(
                                icon(verification_icon(entry.verification))
                                    .size(px(12.))
                                    .text_color(v_col),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(v_col)
                                    .child(entry.verification.label()),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .text_size(px(11.5))
                                    .text_color(t.muted_foreground)
                                    .child(format_timestamp_hms(entry.captured_at_ms)),
                            ),
                    )
                    .when(!entry.title.is_empty(), |c| {
                        c.child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.foreground)
                                .child(entry.title.clone()),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.primary)
                                    .child(entry.display_url.clone()),
                            )
                            .child(
                                Clipboard::new(("copy-evidence-url", entry.id as usize))
                                    .with_size(component::Size::XSmall)
                                    .value(entry.display_url.clone())
                                    .tooltip("复制脱敏来源地址")
                                    .accessibility_label("复制脱敏来源地址"),
                            )
                            .when(can_open_https, |row| {
                                row.child(
                                    Button::new(("open-evidence-url", entry.id as usize))
                                        .xsmall()
                                        .ghost()
                                        .label("打开")
                                        .tooltip("在默认浏览器打开该脱敏来源")
                                        .on_click(move |_, _, cx| {
                                            cx.open_url(&url_for_open);
                                        }),
                                )
                            }),
                    );
                if let Some(pub_hint) = &entry.published_hint {
                    card = card.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.muted_foreground)
                            .child(format!("时间依据：{pub_hint}")),
                    );
                }
                if !entry.excerpt.is_empty() {
                    card = card.child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(17.))
                            .text_color(t.secondary_foreground)
                            .child(entry.excerpt.clone()),
                    );
                }
                evidence_section = evidence_section.child(card);
            }
        }
        let _ = tid_expand;
        body = body.child(evidence_section);

        // Opt-in read-only page preview (`P1-07`, `P1-B`, `P2-06`, `R4-P2-4`): scoped strictly
        // to `(task_id, task_generation)`, only eligible for live capture while actively running
        // or paused (never on cancelled/stopped OutcomeUnknown tasks), while still allowing
        // inspection of an already-cached frame.
        let can_capture_now = view.status.is_active();
        if is_isolated && !is_takeover_active && (can_capture_now || view.human_view.is_some()) {
            let preview_open = self
                .evidence_preview_opt_in
                .as_ref()
                .is_some_and(|(id, g)| id == &view.task_id && *g == task_gen);
            let tid_toggle = tid_preview.clone();
            let tid_refresh = tid_preview.clone();
            body = body.child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.secondary_foreground)
                            .child("按需页面预览（只读）"),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .when(preview_open && can_capture_now, |row| {
                                row.child(
                                    Button::new("evidence-preview-refresh")
                                        .xsmall()
                                        .ghost()
                                        .label("刷新")
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            s.capture_readonly_preview_by_id(
                                                tid_refresh.clone(),
                                                task_gen,
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .child(
                                Button::new("evidence-preview-toggle")
                                    .xsmall()
                                    .ghost()
                                    .label(if preview_open {
                                        "隐藏预览"
                                    } else {
                                        "显示预览"
                                    })
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        let currently_on =
                                            s.evidence_preview_opt_in.as_ref().is_some_and(
                                                |(id, g)| id == &tid_toggle && *g == task_gen,
                                            );
                                        if currently_on {
                                            s.evidence_preview_opt_in = None;
                                        } else {
                                            s.evidence_preview_opt_in =
                                                Some((tid_toggle.clone(), task_gen));
                                            if can_capture_now {
                                                s.capture_readonly_preview_by_id(
                                                    tid_toggle.clone(),
                                                    task_gen,
                                                    cx,
                                                );
                                            }
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
            if preview_open {
                let hv = view.human_view.as_ref();
                let redacted = hv.is_some_and(|v| !v.preview_verified || v.screenshot_redacted);
                let readonly_bitmap = hv.and_then(|v| {
                    if !v.preview_verified || v.screenshot_redacted || v.png_bytes.is_empty() {
                        None
                    } else {
                        Image::from_bytes(ImageFormat::Png, v.png_bytes.clone())
                            .to_image_data(cx.svg_renderer())
                            .ok()
                    }
                });
                if redacted {
                    body = body.child(
                        div()
                            .id("evidence-preview-redacted")
                            .test_support()
                            .rounded(px(10.))
                            .bg(t.background)
                            .border_1()
                            .border_color(semantic_warning(dark))
                            .p_2()
                            .text_size(px(11.5))
                            .text_color(t.foreground)
                            .child("当前页检测到密码/验证码输入框或来源未核验，只读预览已自动暂停保护。"),
                    );
                } else if let Some(bitmap) = readonly_bitmap {
                    body = body.child(
                        v_flex()
                            .id("evidence-readonly-preview")
                            .test_support()
                            .rounded(px(10.))
                            .bg(surface_elevated(dark))
                            .border_1()
                            .border_color(border_control(dark))
                            .p_1p5()
                            .gap_1()
                            .child(
                                img(bitmap)
                                    .w_full()
                                    .h(px(160.))
                                    .rounded(px(6.))
                                    .object_fit(ObjectFit::Contain),
                            )
                            .child(
                                muted(
                                    "只读页面预览（不含交互；进入人工接管或检测到敏感输入时自动暂停）",
                                    cx,
                                )
                                .text_size(px(11.5)),
                            ),
                    );
                } else {
                    body = body.child(
                        div()
                            .id("evidence-preview-empty")
                            .test_support()
                            .rounded(px(10.))
                            .bg(surface_elevated(dark))
                            .border_1()
                            .border_color(t.border)
                            .p_2()
                            .text_size(px(11.5))
                            .text_color(t.muted_foreground)
                            .child("尚无已核验的静态截图；点击下方「接管」或等待下一步采集后即可查看画面。"),
                    );
                }
            }
        }

        // Live Same-Target Human Takeover interactive panel (`R5-P1-07`):
        // operates directly on the EXISTING isolated headless target (same PID,
        // BrowserContext, targetId, and live DOM) while all 3 egress layers stay live!
        if is_takeover_active {
            let tid_refresh = view.task_id.clone();
            let tid_scroll = view.task_id.clone();
            let tid_back = view.task_id.clone();
            let tid_enter = view.task_id.clone();
            let tid_click = view.task_id.clone();
            let tid_type = view.task_id.clone();
            let viewport_bounds = self.takeover_viewport_bounds.clone();
            let hv = view.human_view.clone();
            let header_text = match &hv {
                Some(v) => format!(
                    "同目标接管（PID {} · {}x{}）· {}",
                    v.chrome_pid,
                    v.viewport_width,
                    v.viewport_height,
                    if v.title.is_empty() {
                        v.display_url.as_str()
                    } else {
                        v.title.as_str()
                    }
                ),
                None => "同目标接管 · 正在获取隔离目标画面…".into(),
            };
            let preview_bitmap = hv.as_ref().and_then(|v| {
                if !v.preview_verified || v.screenshot_redacted || v.png_bytes.is_empty() {
                    None
                } else {
                    Image::from_bytes(ImageFormat::Png, v.png_bytes.clone())
                        .to_image_data(cx.svg_renderer())
                        .ok()
                }
            });
            let click_vw = hv.as_ref().map(|v| v.viewport_width).unwrap_or(1280);
            let click_vh = hv.as_ref().map(|v| v.viewport_height).unwrap_or(800);
            let redacted = hv
                .as_ref()
                .is_some_and(|v| !v.preview_verified || v.screenshot_redacted);
            let takeover_text_empty = self.takeover_input.read(cx).value().is_empty();
            body = body.child(
                v_flex()
                    .id("task-takeover-panel")
                    .test_support()
                    .gap_1p5()
                    .p_2()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(border_control(dark))
                    .bg(surface_elevated(dark))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.foreground)
                            .child(header_text),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .child(
                                Button::new("task-takeover-refresh")
                                    .xsmall()
                                    .ghost()
                                    .label("刷新画面")
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.human_interact_task_by_id(
                                            tid_refresh.clone(),
                                            task_gen,
                                            crate::browser::HumanInteraction::CaptureView,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("task-takeover-scroll")
                                    .xsmall()
                                    .ghost()
                                    .disabled(needs_ack)
                                    .label("下滑")
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if needs_ack {
                                            return;
                                        }
                                        s.human_interact_task_by_id(
                                            tid_scroll.clone(),
                                            task_gen,
                                            crate::browser::HumanInteraction::Scroll {
                                                x: 400.0,
                                                y: 300.0,
                                                delta_x: 0.0,
                                                delta_y: 420.0,
                                            },
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("task-takeover-back")
                                    .xsmall()
                                    .ghost()
                                    .disabled(needs_ack)
                                    .label("后退")
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if needs_ack {
                                            return;
                                        }
                                        s.human_interact_task_by_id(
                                            tid_back.clone(),
                                            task_gen,
                                            crate::browser::HumanInteraction::GoBack,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("task-takeover-enter")
                                    .xsmall()
                                    .ghost()
                                    .disabled(needs_ack)
                                    .label("回车")
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if needs_ack {
                                            return;
                                        }
                                        s.human_interact_task_by_id(
                                            tid_enter.clone(),
                                            task_gen,
                                            crate::browser::HumanInteraction::KeyPress {
                                                key: "Enter".into(),
                                            },
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .when(needs_ack, |panel| {
                        panel.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(semantic_warning(dark))
                                .child("上一笔接管写操作结果未确认，已暂停继续写入；请先刷新画面核对页面后点击「核对后恢复」或「停止销毁」。"),
                        )
                    })
                    .when(!needs_ack, |panel| {
                        panel.child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .id("task-takeover-input")
                                        .test_support()
                                        .flex_1()
                                        .min_w_0()
                                        .child(Input::new(&self.takeover_input).small()),
                                )
                                .child(
                                    Button::new("task-takeover-type")
                                        .xsmall()
                                        .primary()
                                        .disabled(takeover_text_empty)
                                        .label("输入")
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            if s.takeover_input_owner.as_ref()
                                                != Some(&(tid_type.clone(), task_gen))
                                            {
                                                s.takeover_input.update(cx, |inp, cx| {
                                                    inp.set_value(String::new(), w, cx);
                                                });
                                                return;
                                            }
                                            let text = s.takeover_input.read(cx).value();
                                            if text.is_empty() {
                                                return;
                                            }
                                            s.takeover_input.update(cx, |inp, cx| {
                                                inp.set_value(String::new(), w, cx);
                                            });
                                            s.human_interact_task_by_id(
                                                tid_type.clone(),
                                                task_gen,
                                                crate::browser::HumanInteraction::TypeText {
                                                    text: text.to_string(),
                                                },
                                                cx,
                                            );
                                        })),
                                ),
                        )
                    })
                    .when_some(preview_bitmap, |panel, bitmap| {
                        let bounds_for_canvas = viewport_bounds.clone();
                        panel.child(
                            div()
                                .id("task-takeover-viewport")
                                .test_support()
                                .relative()
                                .w_full()
                                .h(px(150.))
                                .overflow_hidden()
                                .rounded(px(8.))
                                .cursor_pointer()
                                .on_mouse_down(
                                    gpui_kit::MouseButton::Left,
                                    cx.listener(
                                        move |s, ev: &gpui_kit::MouseDownEvent, _, cx| {
                                            if needs_ack {
                                                return;
                                            }
                                            let bounds = s
                                                .takeover_viewport_bounds
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .to_owned();
                                            let Some(b) = bounds else {
                                                return;
                                            };
                                            let local_x = f32::from(ev.position.x - b.origin.x);
                                            let local_y = f32::from(ev.position.y - b.origin.y);
                                            let box_w = f32::from(b.size.width);
                                            let box_h = f32::from(b.size.height);
                                            if let Some((x, y)) = map_takeover_viewport_click(
                                                local_x, local_y, box_w, box_h, click_vw, click_vh,
                                            ) {
                                                s.human_interact_task_by_id(
                                                    tid_click.clone(),
                                                    task_gen,
                                                    crate::browser::HumanInteraction::Click {
                                                        x,
                                                        y,
                                                    },
                                                    cx,
                                                );
                                            }
                                        },
                                    ),
                                )
                                .child(
                                    img(bitmap)
                                        .w_full()
                                        .h(px(150.))
                                        .object_fit(ObjectFit::Contain),
                                )
                                .child(
                                    gpui_kit::canvas(
                                        move |bounds, _, _| {
                                            *bounds_for_canvas
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner()) = Some(bounds);
                                        },
                                        |_, _, _, _| (),
                                    )
                                    .absolute()
                                    .inset_0(),
                                ),
                        )
                    })
                    .when(redacted, |panel| {
                        panel.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.muted_foreground)
                                .child("当前页检测到密码/验证码输入框或来源无法核验，已自动暂停画面预览；请改用「我的 Chrome」完成登录。"),
                        )
                    }),
            );
        }

        // Distinct action footer (generation-bound coordinator commands + domain actions)
        let is_chrome = view.domain == TrustDomain::LoggedInChrome;
        let has_actions = is_running_isolated
            || is_paused_or_human
            || has_url
            || can_stop_destroy
            || is_running_other
            || is_chrome;
        let actions = h_flex()
            .w_full()
            .pt_2()
            .border_t_1()
            .border_color(t.border)
            .gap_1p5()
            .flex_wrap()
            .when(is_running_isolated, |row| {
                row.child(
                    Button::new("task-pause")
                        .small()
                        .ghost()
                        .label("暂停")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.pause_task_by_id(&tid_pause, Some(task_gen), cx);
                        })),
                )
                .child(
                    Button::new("task-takeover")
                        .small()
                        .primary()
                        .label("接管")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.take_over_task_by_id(&tid_takeover, Some(task_gen), cx);
                        })),
                )
            })
            .when(is_paused_or_human, |row| {
                row.child(
                    Button::new("task-resume")
                        .small()
                        .primary()
                        .disabled(resume_pending)
                        .label(if resume_pending {
                            "核验恢复中…"
                        } else if needs_ack {
                            "核对后恢复"
                        } else {
                            "恢复"
                        })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.resume_task_by_id(tid_resume.clone(), Some(task_gen), needs_ack, cx);
                        })),
                )
            })
            .when(has_url, |row| {
                row.child(
                    Button::new("task-open-url")
                        .small()
                        .ghost()
                        .label("浏览器打开")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.open_task_url_by_id(&tid_open, Some(task_gen), Some(url_rev), cx);
                        })),
                )
            })
            .when(can_stop_destroy, |row| {
                row.child(
                    Button::new("task-stop-destroy")
                        .small()
                        .ghost()
                        .label("停止销毁")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.stop_and_destroy_task_with_generation(
                                tid_stop.clone(),
                                Some(task_gen),
                                cx,
                            );
                        })),
                )
            })
            .when(is_chrome, |row| {
                row.child(
                    Button::new("task-chrome-confirm-center")
                        .small()
                        .ghost()
                        .label("确认中心")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.host
                                .request_view(crate::host::handoff::Destination::Confirm);
                            cx.notify();
                        })),
                )
            })
            .when(is_running_other, |row| {
                let tid_stop_other = view.task_id.clone();
                row.child(
                    Button::new("task-stop-active")
                        .small()
                        .ghost()
                        .label("停止任务")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.stop_task_by_id(&tid_stop_other, task_gen, cx);
                        })),
                )
            });

        let mut container = v_flex()
            .id("browser-evidence-drawer")
            .test_support()
            .bg(t.muted)
            .text_color(t.foreground)
            .p_3()
            .gap_1();

        if compact {
            container = container
                .w_full()
                .max_h(px(210.))
                .rounded(px(14.))
                .border_1()
                .border_color(border_control(dark));
        } else {
            container = container
                .flex_none()
                .w(px(320.))
                .h_full()
                .border_l_1()
                .border_color(t.border);
        }

        container
            .child(header)
            .child(body)
            .when(has_actions, |c| c.child(actions))
            .into_any_element()
    }
}
