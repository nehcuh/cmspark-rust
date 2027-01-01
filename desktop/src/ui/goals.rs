use super::studio::{box_view, heading};
use super::*;
mod history;
mod proofs;
#[cfg(test)]
mod tests;
use crate::{
    planner::Plan,
    runtime::Request,
    store::{
        jobs::Service,
        plans::{PlanImpact, ProofDrafts, Saved},
        schedules::Schedule,
    },
};

fn plan_label(plan: &PlanImpact) -> String {
    let kind = if plan.assistant { "助手" } else { "清单" };
    let name: String = plan
        .name
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(64)
        .collect();
    format!("{kind} #{}「{name}」", plan.id)
}

fn appointment_label(row: &Schedule) -> String {
    let time = chrono::DateTime::from_timestamp(row.due, 0)
        .map(|v| {
            v.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "时间未知".into());
    format!(
        "1 个预约（{time}，{}，剩余 {} 次）",
        row.cadence.label(),
        row.remaining
    )
}

pub struct Goals {
    pub goal: Entity<TextareaState>,
    evidence: Entity<InputState>,
    pub(crate) active: Option<Saved>,
    editing: Option<usize>,
    proof_drafts: ProofDrafts,
    proof_checkpoint: Option<Task<()>>,
    committed: Option<String>,
    _proof_subs: Vec<Subscription>,
    deletion: Option<(u64, uuid::Uuid)>,
    error: String,
}
impl Goals {
    pub(crate) fn cancel_deletion(&mut self) {
        self.deletion = None;
    }
    pub(crate) fn reviewing_deletion(&self, plan: u64) -> bool {
        self.deletion.is_some_and(|(id, _)| id == plan)
    }
    pub fn new(db: Option<&Store>, w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let (active, proof_drafts, error) = match db.map(|db| Self::load(db, None)).transpose() {
            Ok(Some((plan, drafts))) => (plan, drafts, String::new()),
            Ok(None) => (None, Default::default(), String::new()),
            Err(e) => (None, Default::default(), e),
        };
        let evidence = cx.new(|cx| InputState::new(w, cx).placeholder("写下已核实的结果和依据"));
        Self {
            active,
            error,
            editing: None,
            proof_drafts,
            proof_checkpoint: None,
            committed: None,
            _proof_subs: Self::subscribe_proof(&evidence, cx),
            deletion: None,
            goal: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(2, 5)
                    .placeholder("输入目标让模型拆解，或每行写一个步骤")
            }),
            evidence,
        }
    }
}
impl Workspace {
    pub fn open_plan(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.studio.schedules.cancel_confirmation();
        let Some(db) = &self.local else { return };
        let plans = &mut self.studio.plans;
        self.delivery_editor.preview = None;
        plans.deletion = None;
        if !plans.park_proof(db, cx) {
            cx.notify();
            return;
        }
        plans.evidence.update(cx, |v, cx| v.set_value("", w, cx));
        match Goals::load(db, Some(id)) {
            Ok((Some(plan), drafts)) => {
                self.studio.schedules.select_plan(
                    plans.active.as_ref().map(|p| p.id),
                    id,
                    plan.revision,
                    w,
                    cx,
                );
                self.delivery_editor.focused = db.delivery_method(id).ok().flatten().map(|_| id);
                plans.active = Some(plan);
                plans.proof_drafts = drafts;
                plans.error.clear()
            }
            Err(e) => plans.error = e,
            _ => plans.error = "无法读取该任务清单".into(),
        }
        cx.notify()
    }

    pub(crate) fn refresh_drafts(&mut self) {
        let Some(saved) = &mut self.studio.plans.active else {
            return;
        };
        if let Some(db) = &self.local
            && let Ok(Some(current)) = db.plan(Some(saved.id))
            && saved.revision == current.revision
        {
            saved.drafts = current.drafts;
        }
    }
    fn edit_proof(
        &mut self,
        id: u64,
        revision: u64,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let g = &mut self.studio.plans;
        let Some(saved) = g
            .active
            .as_ref()
            .filter(|p| (p.id, p.revision) == (id, revision))
        else {
            return;
        };
        if g.deletion.is_some() || self.studio.runtime.busy(Service::Goals) {
            return;
        }
        let Some((_, proof)) = saved.plan.steps().get(i).cloned() else {
            return;
        };
        let Some(db) = &self.local else { return };
        if !g.park_proof(db, cx) {
            cx.notify();
            return;
        }
        let value = g
            .proof_drafts
            .get(&i)
            .map(|v| v.body.clone())
            .or(proof)
            .unwrap_or_default();
        g.editing = Some(i);
        g.evidence.update(cx, |v, cx| {
            v.set_value(value, w, cx);
            v.focus(w, cx)
        });
        cx.notify()
    }

    fn save_proof(
        &mut self,
        id: u64,
        revision: u64,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let g = &mut self.studio.plans;
        if g.deletion.is_some() || self.studio.runtime.busy(Service::Goals) {
            return;
        }
        let Some(saved) = g
            .active
            .as_ref()
            .filter(|p| (p.id, p.revision) == (id, revision) && g.editing == Some(i))
        else {
            return;
        };
        let Some((_, old)) = saved.plan.steps().get(i).cloned() else {
            return;
        };
        if g.evidence.read(cx).is_composing() {
            g.error = crate::ime::FINISH.into();
            cx.notify();
            return;
        }
        let proof = g.evidence.read(cx).value().to_string();
        if old.as_deref() == Some(proof.trim()) {
            self.discard_proof(id, revision, i, w, cx);
            return;
        }
        self.revise_plan(
            Some(i),
            |p| {
                if old.is_some() {
                    p.reopen(i)?;
                }
                p.record(i, &proof)
            },
            w,
            cx,
        );
    }

    fn revise_plan(
        &mut self,
        consume: Option<usize>,
        edit: impl FnOnce(&mut Plan) -> Result<()>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(db) = &self.local else { return };
        let Some(saved) = &self.studio.plans.active else {
            return;
        };
        let mut next = saved.plan.clone();
        let id = saved.id;
        let plans = &self.studio.plans;
        if consume != plans.editing || plans.deletion.is_some() {
            return;
        }
        let result = edit(&mut next).and_then(|()| {
            if let Some(i) = consume {
                db.commit_plan(
                    id,
                    saved.revision,
                    &next,
                    Some((i, plans.proof_drafts.get(&i))),
                )
            } else {
                db.update_plan(id, saved.revision, &next)
            }
        });
        match result {
            Ok(()) => {
                self.studio.plans.end_edit();
                self.open_plan(id, w, cx)
            }
            Err(e) => self.studio.plans.error = e,
        }
        self.reload_jobs(cx)
    }
    fn undo_proof(
        &mut self,
        id: u64,
        revision: u64,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let plans = &mut self.studio.plans;
        if plans.deletion.is_some()
            || plans.editing != Some(i)
            || !plans
                .active
                .as_ref()
                .is_some_and(|p| (p.id, p.revision) == (id, revision))
        {
            return;
        }
        let ticket = (id, uuid::Uuid::new_v4());
        plans.deletion = Some(ticket);
        let when = std::time::Instant::now();
        let answer = w.prompt(
            PromptLevel::Warning,
            &format!("撤销清单 #{id} 第 {} 步的核对？", i + 1),
            Some("这一步已保存的证据将被清除，清单恢复为待核对。已预约的任务需要重新确认。"),
            &[PromptButton::cancel("保留"), PromptButton::new("撤销核对")],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let approved = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                let plans = &mut s.studio.plans;
                if plans.deletion != Some(ticket) {
                    return;
                }
                plans.deletion = None;
                if approved
                    && when.elapsed() < Duration::from_secs(90)
                    && s.page == Page::Tasks
                    && !s.studio.quitting
                    && !s.studio.runtime.busy(Service::Goals)
                    && plans.editing == Some(i)
                    && plans
                        .active
                        .as_ref()
                        .is_some_and(|p| (p.id, p.revision) == (id, revision))
                    && let Some(db) = &s.local
                    && plans.park_proof(db, cx)
                {
                    s.revise_plan(None, |p| p.reopen(i), w, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn erase_plan(&mut self, id: u64, revision: u64, w: &mut Window, cx: &mut Context<Self>) {
        let plans = &mut self.studio.plans;
        let Some(saved) = &plans.active else { return };
        if (saved.id, saved.revision) != (id, revision)
            || plans.deletion.is_some()
            || self.studio.quitting
        {
            return;
        }
        let Some(db) = &self.local else { return };
        if !plans.flush_proof(db, cx) {
            cx.notify();
            return;
        }
        let impact = match db.plan_deletion(id, revision) {
            Ok(scope) => scope,
            Err(e) => {
                plans.error = e;
                cx.notify();
                return;
            }
        };
        let target = plan_label(&impact);
        let title = format!("删除{target}？");
        let mut detail = format!(
            "将永久删除这份清单、{} 条核对记录、{} 份清单草稿，以及 {} 条运行记录和其中的 {} 份结果。",
            impact.proofs,
            impact.drafts,
            impact.run_count(),
            impact.outputs
        );
        let pending = impact.proof_edits.len();
        if pending != 0 {
            detail.push_str(&format!("\n还会丢弃 {pending} 份本机核对草稿。"));
        }
        if impact.has_comparison {
            detail.push_str("\n同时删除上次手动对照（含已保存的意见和引文）。");
        }
        if impact.sources > 0 {
            detail.push_str(&format!(
                "\n同时删除助手方法，解除 {} 份材料的关联。原对话和会议文档保留。",
                impact.sources
            ));
        } else if impact.assistant {
            detail.push_str("\n同时删除助手方法。没有关联的材料。");
        }
        if let Some(row) = &impact.schedule {
            detail.push_str(&format!("\n同时取消 {}。", appointment_label(row)));
            if row.uncertain() {
                detail.push_str("上次请求可能已发出，删除后无法撤回。请先核对结果。");
            }
        } else {
            detail.push_str("\n没有关联的预约。");
        }
        detail.push_str("\n此操作无法撤销。");
        let ticket = (id, uuid::Uuid::new_v4());
        plans.deletion = Some(ticket);
        let when = std::time::Instant::now();
        let answer = w.prompt(
            PromptLevel::Warning,
            &title,
            Some(&detail),
            &[PromptButton::cancel("保留"), PromptButton::new("确认删除")],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let approved = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                let plans = &mut s.studio.plans;
                if plans.deletion != Some(ticket) {
                    return;
                }
                plans.deletion = None;
                if !approved || s.page != Page::Tasks || s.studio.quitting {
                    cx.notify();
                    return;
                }
                if when.elapsed() >= Duration::from_secs(90)
                    || !plans
                        .active
                        .as_ref()
                        .is_some_and(|p| (p.id, p.revision) == (id, revision))
                {
                    s.notice = "确认已过期或任务已变化，未删除。请重新核对。".into();
                    s.studio
                        .schedules
                        .pause_overdue_review(id, chrono::Local::now().timestamp());
                    cx.notify();
                    return;
                }
                let Some(db) = &s.local else { return };
                match db.delete_reviewed_plan(&impact) {
                    Ok(()) => {
                        s.studio.schedules.forget_plan(id);
                        plans.active = None;
                        plans.end_edit();
                        plans.proof_drafts.clear();
                        s.delivery_editor.focused = None;
                        s.delivery_editor.preview = None;
                        if !s.studio.runtime.busy(Service::Goals) {
                            s.studio.runtime.plan_status.clear();
                        }
                        s.notice = format!("已删除{target}。");
                        if impact.schedule.is_some() {
                            s.notice.push_str("已取消关联预约。");
                        }
                        if impact.sources > 0 {
                            s.notice.push_str("原对话和会议文档已保留。");
                        }
                        plans.error.clear();
                        plans.evidence.update(cx, |v, cx| v.set_value("", w, cx))
                    }
                    Err(e) => {
                        s.notice = e.clone();
                        plans.error = e;
                    }
                }
                s.reload_jobs(cx)
            });
        })
        .detach();
    }

    fn proof_editor(&self, saved: &Saved, i: usize, verified: bool, cx: &Context<Self>) -> Div {
        let (id, revision) = (saved.id, saved.revision);
        let g = &self.studio.plans;
        let blocked = self.studio.runtime.busy(Service::Goals) || g.deletion.is_some();
        let changed = g.dirty_proof(cx);
        let last =
            !verified
                && !saved.drafts.contains_key(&i)
                && saved.plan.steps().iter().enumerate().all(|(idx, (_, v))| {
                    idx == i || v.is_some() || saved.drafts.contains_key(&idx)
                });
        v_flex()
            .gap_1()
            .child(
                div().id("proof-input").test_support().child(
                    Input::new(&g.evidence)
                        .disabled(blocked)
                        .aria_label("核对依据"),
                ),
            )
            .child(muted(
                if g.committed.is_some() {
                    "核对草稿待写入本机。"
                } else if g.proof_drafts.contains_key(&i) {
                    "核对草稿已保留在本机，尚未更改清单。"
                } else {
                    "草稿仅保存在本机。保存核对结果后才会更新清单。"
                },
                cx,
            ))
            .when(
                g.proof_drafts.get(&i).is_some_and(|d| d.basis != revision),
                |d| {
                    d.child(muted(
                        "草稿写于清单更新前。请先核对当前记录，再决定是否保存。",
                        cx,
                    ))
                },
            )
            .when(changed && self.studio.schedules.armed_for_plan(id), |d| {
                d.child(muted(
                    "保存核对结果会暂停这份清单的预约。保留草稿不影响预约。",
                    cx,
                ))
            })
            .when(last, |d| {
                d.child(muted(
                    "这是最后一个待起草步骤。保存后若需再次试跑，请先撤销这一步的核对。",
                    cx,
                ))
            })
            .when(saved.plan.finished(), |d| {
                d.child(muted("保存修改后，需要重新确认全部完成。", cx))
            })
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        Button::new(("save-proof", i))
                            .disabled(blocked)
                            .small()
                            .primary()
                            .label(if verified {
                                "保存修改"
                            } else {
                                "保存核对结果"
                            })
                            .on_click(
                                cx.listener(move |s, _, w, cx| {
                                    s.save_proof(id, revision, i, w, cx)
                                }),
                            ),
                    )
                    .child(
                        Button::new(("cancel-proof", i))
                            .disabled(blocked)
                            .small()
                            .label(if changed {
                                "取消并保留草稿"
                            } else {
                                "取消"
                            })
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.park_current_proof(id, revision, i, w, cx)
                            })),
                    )
                    .when(changed || g.proof_drafts.contains_key(&i), |row| {
                        row.child(
                            Button::new(("discard-proof", i))
                                .small()
                                .ghost()
                                .disabled(blocked)
                                .label("丢弃核对草稿")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.discard_proof(id, revision, i, w, cx)
                                })),
                        )
                    })
                    .when(verified, |row| {
                        row.child(
                            Button::new(("undo-proof", i))
                                .disabled(blocked)
                                .small()
                                .ghost()
                                .label("撤销核对")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.undo_proof(id, revision, i, w, cx)
                                })),
                        )
                    }),
            )
    }
    pub(super) fn plans_view(&self, cx: &Context<Self>) -> Div {
        let g = &self.studio.plans;
        let running = self.studio.runtime.busy(Service::Goals);
        let tip = if self.chosen.is_empty() {
            "手写步骤会直接存到本机。使用模型前需先完成设置。".into()
        } else {
            format!(
                "「拆解目标」将目标发送给 {}。清单和核对记录保存在本机。",
                self.destination()
            )
        };
        let mut view = box_view(cx)
            .child(heading("list-checks", 0x6759ce, "目标清单", tip, cx))
            .child(
                Textarea::new(&g.goal)
                    .disabled(running)
                    .aria_label("任务目标"),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("plan-manual")
                            .small()
                            .label("按行建清单")
                            .disabled(running)
                            .on_click(cx.listener(|s, _, _, cx| {
                                let goal = s.studio.plans.goal.read(cx).value().to_string();
                                s.run_task(Request::Plan(goal, None), cx)
                            })),
                    )
                    .child(
                        Button::new("plan-model")
                            .primary()
                            .small()
                            .label(if self.chosen.is_empty() {
                                "设置模型"
                            } else {
                                "拆解目标"
                            })
                            .disabled(running)
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(model) = s.configured_model(w, cx) {
                                    let goal = s.studio.plans.goal.read(cx).value().to_string();
                                    s.run_task(Request::Plan(goal, Some(model)), cx)
                                }
                            })),
                    ),
            )
            .when(!g.error.is_empty(), |v| v.child(muted(g.error.clone(), cx)))
            .when(!self.studio.runtime.plan_status.is_empty(), |v| {
                v.child(muted(self.studio.runtime.plan_status.clone(), cx))
            });
        if let Some(saved) = &g.active {
            let focused = self.delivery_editor.focused == Some(saved.id);
            if focused {
                view = box_view(cx).child(heading(
                    "list-checks",
                    0x168577,
                    "完成核对",
                    "确认每一项证据后，可以结束这份清单。",
                    cx,
                ));
                if !g.error.is_empty() {
                    view = view.child(muted(g.error.clone(), cx))
                }
            }
            let steps = saved.plan.steps();
            let count = steps.iter().filter(|(_, e)| e.is_some()).count();
            let finished = saved.plan.finished();
            let todo = steps
                .iter()
                .enumerate()
                .filter(|(i, (_, proof))| proof.is_none() && !saved.drafts.contains_key(i))
                .count();
            let (id, revision) = (saved.id, saved.revision);
            let cannot_delete = self.plan_running(id) || g.deletion.is_some();
            let method = self.local.as_ref().map(|db| db.delivery_method(id));
            let assistant = matches!(&method, Some(Ok(Some(_))));
            let unavailable = !matches!(&method, Some(Ok(_)));
            let linked = unavailable || matches!(&method,Some(Ok(Some(m))) if !m.links.is_empty());
            let has_history = self.local.as_ref().is_some_and(|db| {
                db.with_nonblocking_busy_timeout_ref(|db| db.has_draft_history(id).unwrap_or(false))
            });
            if !g.error.is_empty() {
                view = view.child(
                    h_flex().child(
                        Button::new("reload-plan")
                            .small()
                            .label("重新加载并保留核对草稿")
                            .on_click(cx.listener(move |s, _, w, cx| s.open_plan(id, w, cx))),
                    ),
                );
            }
            if unavailable {
                view = view.child(muted("无法核对关联助手，暂不能删除。", cx));
            }
            if !focused {
                view = view.children(self.plan_sources(id, cx));
            }
            view=view.child(h_flex().justify_between().gap_2()
              .child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(if focused {format!("清单 #{}",saved.id)}else{format!("#{}  {}",saved.id,saved.plan.goal())}))
              .child(muted(format!("已核对 {count} / {}",steps.len()),cx)))
              .when(!running&&todo>0&&!self.chosen.is_empty()&&!linked&&!focused,|v|v.child(v_flex().gap_2()
                  .child(muted(format!("向 {} 分 {} 次发送目标和各步骤标题，生成文字草稿。不会发送核对记录或执行外部操作。",self.destination(),todo),cx))
                  .child(h_flex().child(Button::new("write-steps").small().label(format!("起草 {todo} 个步骤")).on_click(cx.listener(move|s,_,w,cx|{
                       if let Some(model)=s.configured_model(w,cx){s.run_task(Request::Draft(id,revision,model),cx)}
                  }))))))
              .children(steps.iter().enumerate().map(|(i,(step,evidence))|{
                let verified=evidence.is_some();
                v_flex().gap_2().py_2().border_t_1().border_color(cx.theme().border)
                .child(h_flex().gap_2().child(icon(if verified{"circle-check"}else{"circle"}))
                    .child(div().flex_1().min_w_0().child(step.clone()))
                    .child(Button::new(("edit-proof",i)).disabled(running||g.deletion.is_some()||g.editing==Some(i)).small().ghost()
                    .label(if g.editing==Some(i){"正在编辑"}else if g.proof_drafts.contains_key(&i){"继续编辑草稿"}else if verified{"重新核对"}else{"记录结果"})
                    .on_click(cx.listener(move |s,_,w,cx|s.edit_proof(id,revision,i,w,cx)))))
                .when_some(saved.drafts.get(&i),|v,text|v.child(v_flex().p_3().gap_2().rounded(px(8.)).bg(cx.theme().muted)
                    .child(h_flex().justify_between().child(muted("模型草稿 · 需核对",cx)).child(Clipboard::new(("copy-step",i)).value(text.clone())))
                    .child(div().id(("draft-step",i)).max_h(px(200.)).overflow_y_scroll().child(text.clone()))))
                .when_some(evidence.as_ref(),|d,e|d.child(muted(e.clone(),cx)))
                .when(g.editing==Some(i),|d|d.child(self.proof_editor(saved,i,verified,cx)))
              }))
              .child(h_flex().justify_between().gap_2().flex_wrap()
                .child(Button::new("finish-plan").small().primary().disabled(running||finished||count!=steps.len()||g.editing.is_some())
                    .label(if finished{"已确认完成"}else{"确认全部完成"})
                    .on_click(cx.listener(|s,_,w,cx|s.revise_plan(None, Plan::finish,w,cx))))
                .when(has_history,|row|row.child(
                    Button::new("clear-plan-history").disabled(cannot_delete||unavailable).small()
                    .label("清理运行记录")
                    .on_click(cx.listener(move |s,_,w,cx|s.review_history(id,None,w,cx)))))
                .child(Button::new("erase-plan").disabled(cannot_delete||unavailable).ghost().small()
                    .label(if assistant {"删除助手及关联数据"} else {"删除清单及关联数据"})
                    .on_click(cx.listener(move |s,_,w,cx|s.erase_plan(id,revision,w,cx)))));
        }
        view
    }
}
