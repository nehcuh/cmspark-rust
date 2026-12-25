use super::*;
impl Workspace {
    pub(in crate::ui) fn schedules_view(&self, cx: &Context<Self>) -> Div {
        let state = &self.studio.schedules;
        let prior = self.studio.plans.active.as_ref().and_then(|saved| {
            state
                .rows
                .iter()
                .find(|row| {
                    row.plan == saved.id
                        && row.revision == saved.revision
                        && !row.uncertain()
                        && !state.armed.contains_key(&saved.id)
                })
                .cloned()
        });
        let active = self.studio.plans.active.as_ref().filter(|saved| {
            saved.draft_batch().is_ok()
                && (prior.is_some() || !state.rows.iter().any(|r| r.plan == saved.id))
        });
        let receipt = state
            .receipt
            .as_ref()
            .filter(|r| r.job.parent == self.studio.plans.active.as_ref().map(|s| s.id));
        let mut rows = state
            .rows
            .iter()
            .filter(|r| self.delivery_editor.focused.is_none_or(|id| r.plan == id))
            .peekable();
        if rows.peek().is_none() && active.is_none() && receipt.is_none() && state.note.is_empty() {
            return div();
        }
        let running = self.studio.runtime.busy(Service::Goals);
        box_view(cx)
            .child(heading(
                "clock-plus",
                0x398a8c,
                "试跑与定时交付",
                "关联材料或周期起草都需先试跑并采用结果。按本地时间执行，退出或错过 5 分钟后暂停。",
                cx,
            ))
            .when_some(active, |v, saved| {
                let id = saved.id;
                let cadence = state.cadence(id);
                let disabled = running || state.confirming.is_some();
                v.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("schedule-trial")
                                .small()
                                .when(self.delivery_editor.focused == Some(id), |b| b.primary())
                                .label("试跑一次")
                                .disabled(disabled)
                                .on_click(cx.listener(|s, _, w, cx| s.trial_schedule(w, cx))),
                        )
                        .children(Cadence::ALL.into_iter().enumerate().map(|(index, c)| {
                            Button::new(("schedule-period", index))
                                .small()
                                .when(cadence == c, |v| v.primary())
                                .label(c.label())
                                .disabled(disabled)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.studio.schedules.cadence = Some((id, c));
                                    cx.notify();
                                }))
                        })),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(168.))
                                .child(Input::new(&state.at).aria_label("起草时间")),
                        )
                        .child(
                            Button::new("schedule-later")
                                .small()
                                .ghost()
                                .label("15 分钟后")
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.studio.schedules.at.update(cx, |input, cx| {
                                        input.set_value(
                                            local_time(Local::now().timestamp() + 900),
                                            w,
                                            cx,
                                        )
                                    });
                                })),
                        )
                        .when_some(
                            prior.as_ref().filter(|r| r.due > Local::now().timestamp()),
                            |line, row| {
                                let due = row.due;
                                line.child(
                                    Button::new("schedule-same-time")
                                        .small()
                                        .ghost()
                                        .label("沿用原时间")
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.studio.schedules.at.update(cx, |input, cx| {
                                                input.set_value(local_time(due), w, cx)
                                            });
                                        })),
                                )
                            },
                        )
                        .child(
                            Button::new("schedule-draft")
                                .small()
                                .label(if self.chosen.is_empty() {
                                    "设置模型".to_owned()
                                } else if prior.is_some() {
                                    format!("重新预约 #{}", saved.id)
                                } else {
                                    format!("预约清单 #{}", saved.id)
                                })
                                .disabled(running || state.confirming.is_some())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.confirm_schedule(prior.clone(), false, w, cx)
                                })),
                        ),
                )
            })
            .when(!state.note.is_empty(), |v| {
                v.child(muted(state.note.clone(), cx))
            })
            .children(rows.map(|r| {
                let row = r.clone();
                let id = row.plan;
                let live = state.armed.get(&id).is_some_and(|(r, _)| r == &row);
                let executing = state
                    .flight
                    .as_ref()
                    .is_some_and(|f| f.plan == id && f.cycle.is_some());
                let status = if executing {
                    "正在起草"
                } else if !row.clock_matches() {
                    "时区变化，请重新预约"
                } else if live {
                    "下次执行"
                } else if row.uncertain() {
                    "可能已启动，请核对任务记录"
                } else if row.expired(Local::now().timestamp()) {
                    "已错过，不会补跑。打开清单后可另选时间"
                } else {
                    "已暂停，打开清单并核对后重新预约"
                };
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new(("schedule-open", id as usize))
                            .ghost()
                            .small()
                            .label(format!("清单 #{id}"))
                            .on_click(cx.listener(move |s, _, w, cx| s.open_plan(id, w, cx))),
                    )
                    .child(
                        muted(
                            format!(
                                "{} · {} · {}{}",
                                row.cadence.label(),
                                local_time(row.due),
                                status,
                                if live && row.repeats() {
                                    format!(" · 剩余 {} 次", row.remaining)
                                } else {
                                    String::new()
                                }
                            ),
                            cx,
                        )
                        .flex_1(),
                    )
                    .when(row.last_run > 0 && !executing, |v| {
                        let run = row.last_run;
                        v.child(
                            Button::new(("schedule-last", id as usize))
                                .small()
                                .ghost()
                                .label(format!("查看上次 #{run}"))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.open_schedule_result(id, run, w, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new(("schedule-cancel", id as usize))
                            .small()
                            .label(if executing {
                                "停止并取消"
                            } else if live {
                                "取消预约"
                            } else {
                                "移除"
                            })
                            .on_click(cx.listener(move |s, _, _, cx| s.unschedule(&row, cx))),
                    )
            }))
            .when_some(receipt, |v, r| v.child(self.schedule_output(r, cx)))
    }

    fn schedule_output(&self, receipt: &Receipt, cx: &Context<Self>) -> Div {
        let state = &self.studio.schedules;
        let run = receipt.job.id;
        let is_trial = receipt.trial
            && state.trial.as_ref().is_some_and(|t| {
                t.run == run
                    && t.consent.current(self)
                    && self
                        .studio
                        .plans
                        .active
                        .as_ref()
                        .is_some_and(|p| (p.id, p.revision) == (t.plan, t.revision))
            });
        let chosen = state.accepted == Some(run);
        let label = if receipt.trial {
            "试跑"
        } else {
            "定时交付"
        };
        let summary = h_flex()
            .gap_2()
            .flex_wrap()
            .justify_between()
            .child(format!(
                "{label} #{run} · {} · {}",
                receipt.job.date,
                receipt.job.status()
            ))
            .when(is_trial, |v| {
                let accept = Button::new("schedule-accept")
                    .small()
                    .primary()
                    .label(if chosen {
                        "已采用，待预约"
                    } else {
                        "采用试跑结果"
                    })
                    .disabled(
                        chosen
                            || self.studio.runtime.busy(Service::Goals)
                            || state.confirming.is_some(),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let state = &mut s.studio.schedules;
                        if state.trial.as_ref().is_some_and(|t| t.run == run) {
                            state.accepted = Some(run);
                            state.note =
                                "已采用试跑结果。请选择频率和未来时间，确认预约后才会运行。".into();
                            if let Some(db) = &s.local
                                && let Ok(job) = db.job(run)
                                && let Err(e) = db.acknowledge_delivery(&job)
                            {
                                s.notice = e
                            }
                            s.reload_jobs(cx);
                        }
                    }));
                v.child(accept)
            });
        v_flex()
            .gap_2()
            .p_3()
            .rounded(px(10.))
            .bg(cx.theme().muted)
            .child(summary)
            .children(receipt.drafts.iter().map(|(i, text)| {
                let bar = h_flex()
                    .gap_1()
                    .child(muted(format!("第 {} 步 · 仅草稿", i + 1), cx))
                    .child(Clipboard::new(("copy-schedule", *i)).value(text.clone()));
                let (index, expected) = (*i, text.clone());
                let bar = bar.when(receipt.job.saved(), |v| {
                    v.child(
                        Button::new(("continue-delivery", index))
                            .small()
                            .ghost()
                            .label("在新对话跟进")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if let Some(run_taints) = s.local.as_ref().and_then(|db| {
                                    let r = db.schedule_receipt(run).ok().flatten()?;
                                    (r.job.saved()
                                        && r.drafts
                                            .iter()
                                            .any(|(i, t)| *i == index && *t == expected))
                                    .then(|| db.schedule_run_taints(run).ok())
                                    .flatten()
                                }) {
                                    s.discuss_material_with_taints(
                                        format!("任务 #{run} 第 {} 步\n{expected}", index + 1),
                                        &[],
                                        Some(run_taints),
                                        w,
                                        cx,
                                    );
                                } else {
                                    s.notice = "交付记录已变化，请重新打开。".into();
                                    cx.notify()
                                }
                            })),
                    )
                });
                v_flex().gap_1().child(bar).child(
                    div()
                        .id(("schedule-output", *i))
                        .max_h(px(215.))
                        .overflow_y_scroll()
                        .child(text.clone()),
                )
            }))
    }
}
