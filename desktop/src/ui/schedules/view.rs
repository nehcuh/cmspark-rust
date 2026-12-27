use super::*;

fn incomplete_delivery(saved: usize, expected: usize) -> &'static str {
    if saved == 0 {
        "还没有保存任何步骤。不会自动补跑，已发出的请求可能计费。"
    } else if saved < expected {
        "仅保留下方已保存的步骤，其余步骤不会自动补跑。已发出的请求可能计费。"
    } else {
        "步骤已保存，但未收到完成确认。请核对下方结果，本次不会自动重跑或采用。"
    }
}

#[cfg(test)]
mod tests {
    use super::incomplete_delivery;

    #[test]
    fn incomplete_delivery_reports_what_can_actually_be_reviewed() {
        assert!(incomplete_delivery(0, 1).contains("没有保存"));
        assert!(incomplete_delivery(1, 2).contains("其余步骤不会自动补跑"));
        assert!(incomplete_delivery(2, 2).contains("未收到完成确认"));
    }
}

impl Schedules {
    fn status(&self, row: &Schedule, now: i64) -> &'static str {
        let details = self.details.get(&row.plan);
        if self.executing(row) {
            "正在起草"
        } else if row.uncertain()
            && row.repeats()
            && details.is_some_and(|d| d.revision == row.revision)
        {
            "已暂停，不会补跑。请查看本次交付，核对后可沿用周期或移除旧预约。"
        } else if row.uncertain() {
            "已暂停，上次请求可能已发出。请先核对结果，再移除旧预约。不会自动补跑。"
        } else if details.is_some_and(|d| d.revision != row.revision) {
            "清单已改版，旧预约已暂停。请先移除旧预约，再按新清单安排。"
        } else if !row.clock_matches() {
            "时区已变，原预约不会执行。请按本地时间重新预约。"
        } else if row.expired(now) {
            "已暂停，错过 5 分钟执行窗口。不会补跑，请另选未来时间。"
        } else if self.armed.contains_key(&row.plan) {
            "下次执行"
        } else if self.accepted(row.plan) == Some(row.last_run) {
            "已采用本次试跑。请核对时间、频率并确认重新预约。"
        } else if self.trial(row.plan).is_some() {
            "已暂停。请先核对并采用本次试跑结果，再重新预约。"
        } else if row.due <= now {
            "已暂停，原定时间已过。不会补跑，请另选未来时间。"
        } else if row.waiting() {
            "原授权已失效，预约已暂停。请重新核对接收模型、材料和起草时间。"
        } else if details.is_some_and(|d| d.latest.is_some_and(|(_, kind)| kind == "试跑")) {
            "已暂停，上次执行授权已失效。接收方、清单和材料版本均匹配时，可复核并沿用试跑。"
        } else if row.repeats() || details.is_some_and(|d| d.linked) {
            "已暂停。没有可沿用的最新试跑，请重新试跑并采用结果。"
        } else {
            "已暂停。退出后执行授权失效，请复核清单与时间后恢复。"
        }
    }
}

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
        let review = self
            .studio
            .plans
            .active
            .as_ref()
            .and_then(|p| state.reviews.get(&p.id));
        let receipt = review.and_then(|r| r.receipt.as_ref());
        let note = review.map(|r| r.note.as_str()).unwrap_or_default();
        let mut rows = state
            .rows
            .iter()
            .filter(|r| self.delivery_editor.focused.is_none_or(|id| r.plan == id))
            .peekable();
        if rows.peek().is_none() && active.is_none() && receipt.is_none() && note.is_empty() {
            return div();
        }
        let running = self.studio.runtime.busy(Service::Goals);
        box_view(cx)
            .child(heading(
                "clock-plus",
                0x398a8c,
                "试跑与定时交付",
                "关联材料或周期起草需采用试跑结果。退出、模型变化或错过 5 分钟会暂停，不会自动补跑。",
                cx,
            ))
            .when_some(active, |v, saved| {
                let id = saved.id;
                let cadence = state.cadence(id);
                let zone=state.zone(id);
                let picker=state.picker.filter(|(p,_)|*p==id);
                let now=Local::now().timestamp();
                let preview=picker::preview(&state.at.read(cx).value(),zone,cadence,now).unwrap_or_else(|e|e);
                let disabled = running || state.confirming.is_some();
                v.when_some(state.prefills.get(&id), |v, draft| {
                    let expected = draft.clone();
                    v.child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(muted(
                                "仅保留预约草稿，尚未预约。修改后的有效时间和频率保存在本机。",
                                cx,
                            ))
                            .child(
                                Button::new("discard-prefill")
                                    .small()
                                    .ghost()
                                    .label("放弃预约草稿")
                                    .disabled(disabled)
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.discard_prefill(id, &expected, w, cx)
                                    })),
                            ),
                    )
                })
                .child(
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
                        .when_some(prior.as_ref().filter(|r|state.trial(id).is_none()
                            && state.details.get(&id).is_some_and(|d|d.latest==Some((r.last_run,"试跑")))),
                            |line,row|{
                                let row=row.clone();
                                line.child(Button::new("schedule-review-previous").small()
                                    .label("复核上次试跑").disabled(disabled)
                                    .tooltip("先在本机核对模型、清单与材料版本，不会向模型发起请求")
                                    .on_click(cx.listener(move|s,_,w,cx|s.review_previous_trial(&row,w,cx))))
                            })
                        .children(Cadence::ALL.into_iter().enumerate().map(|(index, c)| {
                            Button::new(("schedule-period", index))
                                .small()
                                .when(cadence == c, |v| v.primary())
                                .label(c.label())
                                .disabled(disabled)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.studio.schedules.cadence.insert(id, c);
                                    s.save_prefill_edit(cx);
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
                        .child(Button::new("schedule-picker").small()
                            .label(if picker.is_some(){"收起选择器"}else{"选择日期和时间"})
                            .disabled(disabled)
                            .on_click(cx.listener(move|s,_,_,cx|{
                                let state=&mut s.studio.schedules;
                                state.picker=if picker.is_some(){None}else{
                                    let day=NaiveDateTime::parse_from_str(state.at.read(cx).value().trim(),FORMAT)
                                        .ok().or_else(||zone.civil(Local::now().timestamp()+900).ok());
                                    day.map(|d|(id,d.date()))
                                };
                                cx.notify();
                            })))
                        .child(
                            Button::new("schedule-later")
                                .small()
                                .ghost()
                                .label("15 分钟后")
                                .disabled(disabled)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.studio.schedules.at.update(cx, |input, cx| {
                                        input.set_value(
                                            wall_time(Local::now().timestamp() + 900,zone),
                                            w,
                                            cx,
                                        )
                                    });
                                    s.save_prefill_edit(cx);
                                })),
                        )
                        .when_some(
                            prior
                                .as_ref()
                                .filter(|r| r.clock_matches() && r.due > Local::now().timestamp()),
                            |line, row| {
                                let due = row.due;
                                line.child(
                                    Button::new("schedule-same-time")
                                        .small()
                                        .ghost()
                                        .label("沿用原时间")
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.studio.schedules.at.update(cx, |input, cx| {
                                                input.set_value(wall_time(due,zone), w, cx)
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
                                    "复核后恢复".to_owned()
                                } else {
                                    format!("预约清单 #{}", saved.id)
                                })
                                .disabled(running || state.confirming.is_some())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.confirm_schedule(prior.clone(), false, w, cx)
                                })),
                        ),
                )
                .when_some(picker, |line,(_,shown)|line.child(self.schedule_picker(id,shown,cx)))
                .child(div().id("schedule-preview").child(preview))
                .child(muted(if self.chosen.is_empty(){
                    "还未设置接收模型。请先设置模型，再试跑或预约。".into()
                }else if let Some(run)=state.accepted(id){
                    format!("已采用试跑 #{run} · 接收模型 {}。确认时将重新核对材料。",self.chosen)
                }else if state.trial(id).is_some(){
                    "请核对下方试跑结果，点「采用试跑结果」后再预约。".to_owned()
                }else if cadence!=Cadence::Once || state.details.get(&id).is_some_and(|d|d.linked){
                    format!("接收模型 {} · 预约前需核对并采用试跑结果。",self.chosen)
                }else{
                    format!("接收模型 {} · 确认后才预约。",self.chosen)
                },cx))
            })
            .when(!note.is_empty(), |v| v.child(muted(note.to_owned(), cx)))
            .children(rows.map(|r| {
                let row = r.clone();
                let id = row.plan;
                let live = state.armed.get(&id).is_some_and(|(r, _)| r == &row);
                let executing = state.executing(&row);
                let status = state.status(&row, Local::now().timestamp());
                let details = state.details.get(&id);
                let latest = details
                    .and_then(|d| d.latest)
                    .filter(|(run, _)| !executing && *run == row.last_run);
                let title = details.map(|d| d.name.as_str()).unwrap_or_default();
                // A recurrence can advance while the pointer is down. Keep the
                // press on the reviewed appointment, never its replacement.
                let key = gpui_kit::hash(&(r, live, executing));
                let actions = h_flex()
                    .id(("appointment-actions", key as usize))
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new(("schedule-open", id as usize))
                            .ghost()
                            .small()
                            .label(format!("打开清单 #{id}"))
                            .on_click(cx.listener(move |s, _, w, cx| s.open_plan(id, w, cx))),
                    )
                    .when_some(latest, |v, (run, label)| {
                        v.child(
                            Button::new(("schedule-last", id as usize))
                                .small()
                                .ghost()
                                .label(format!("查看{label} #{run}"))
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
                                "移除旧预约"
                            })
                            .tooltip("只移除这项预约，保留清单、助手与已保存的结果。")
                            .on_click(cx.listener(move |s, _, _, cx| s.unschedule(&row, cx))),
                    );
                let remaining = if r.repeats() {
                    format!(" · 剩余 {} 次", r.remaining)
                } else {
                    String::new()
                };
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(div().truncate().child(title.to_owned()))
                    .child(muted(
                        format!("{} · {}{remaining}", r.cadence.label(), display_time(r.due,r.zone)),
                        cx,
                    ))
                    .child(muted(status, cx))
                    .child(actions)
            }))
            .when_some(receipt, |v, r| v.child(self.schedule_output(r, cx)))
    }

    fn schedule_output(&self, receipt: &Receipt, cx: &Context<Self>) -> Div {
        let state = &self.studio.schedules;
        let Some(plan) = receipt.job.parent else {
            return div();
        };
        let run = receipt.job.id;
        let is_trial = receipt.trial
            && state.trial(plan).is_some_and(|t| {
                t.run == run
                    && t.consent.current(self)
                    && self
                        .studio
                        .plans
                        .active
                        .as_ref()
                        .is_some_and(|p| (p.id, p.revision) == (t.plan, t.revision))
            });
        let chosen = state.accepted(plan) == Some(run);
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
                "{label} #{run} · {} · {} · 已保存 {}/{} 步",
                receipt.job.date,
                receipt.job.status(),
                receipt.drafts.len(),
                receipt.expected,
            ))
            .when(
                self.local.as_ref().is_some_and(|db| {
                    db.with_nonblocking_busy_timeout_ref(|db| db.delivery_pending(run))
                        .unwrap_or(false)
                }),
                |v| {
                    let job = receipt.job.clone();
                    v.child(
                        Button::new("ack-receipt")
                            .small()
                            .label("标为已阅")
                            .tooltip("保留交付记录，移出待核对列表")
                            .on_click(
                                cx.listener(move |s, _, _, cx| s.mark_delivery_read(&job, cx)),
                            ),
                    )
                },
            )
            .when_some(receipt.job.parent, |v, plan| {
                v.child(
                    Button::new("clear-receipt")
                        .small()
                        .ghost()
                        .label("清理本条记录")
                        .disabled(self.plan_running(plan) || state.confirming.is_some())
                        .on_click(
                            cx.listener(move |s, _, w, cx| {
                                s.review_history(plan, Some(run), w, cx)
                            }),
                        ),
                )
            })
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
                        if let Err(error) = s.check_adoption(plan, run) {
                            let state = s.studio.schedules.review_mut(plan);
                            if state.trial.as_ref().is_some_and(|t| t.run == run) {
                                state.invalidate_trial();
                            }
                            state.note = error;
                        } else {
                            let state = s.studio.schedules.review_mut(plan);
                            state.accepted = Some(run);
                            state.note =
                                "已采用试跑结果。请选择频率和未来时间，确认预约后才会运行。".into();
                            if let Some(db) = &s.local
                                && let Ok(job) = db.job(run)
                                && let Err(e) = db.acknowledge_delivery(&job)
                            {
                                s.notice = e
                            }
                        }
                        s.reload_jobs(cx);
                    }));
                v.child(accept)
            });
        v_flex()
            .gap_2()
            .p_3()
            .rounded(px(10.))
            .bg(cx.theme().muted)
            .child(summary)
            .when(!receipt.job.saved(), |v| {
                v.child(muted(
                    incomplete_delivery(receipt.drafts.len(), receipt.expected),
                    cx,
                ))
            })
            .when_some(self.reviewed_series(run), |v, row| {
                let row = row.clone();
                let next = next_cycle(&row, Local::now().timestamp());
                let date = next
                    .map(|t| display_time(t, row.zone))
                    .unwrap_or_else(|| "请另选未来时间".into());
                let preview = format!(
                    "{} · {date}。仅填写新预约，仍需试跑并确认。",
                    row.cadence.label()
                );
                v.child(
                    h_flex()
                        .id(("reuse-series", gpui_kit::hash(&(&row, next)) as usize))
                        .gap_2()
                        .flex_wrap()
                        .child(muted(preview, cx).flex_1().min_w(px(150.)))
                        .child(
                            Button::new("schedule-reuse")
                                .small()
                                .label("移除旧预约并沿用周期")
                                .accessibility_label(format!(
                                    "移除清单 #{plan} 的旧预约并沿用周期填写新预约"
                                ))
                                .disabled(
                                    self.studio.runtime.busy(Service::Goals)
                                        || state.confirming.is_some(),
                                )
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.reuse_series(&row, next, w, cx)
                                })),
                        ),
                )
            })
            .when(receipt.job.saved() && receipt.trial && !is_trial, |v| {
                v.child(muted(
                    "这份试跑仅供查阅。需要新的预约时，请按当前清单和模型重新试跑并采用结果。",
                    cx,
                ))
            })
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
