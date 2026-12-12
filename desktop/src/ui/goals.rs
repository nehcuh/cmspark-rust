use super::studio::{box_view, heading};
use super::*;
use crate::{
    planner::Plan,
    runtime::Request,
    store::{jobs::Service, plans::Saved},
};

pub struct Goals {
    pub goal: Entity<TextareaState>,
    evidence: Entity<InputState>,
    pub(crate) active: Option<Saved>,
    editing: Option<usize>,
    deleting: bool,
    error: String,
}
impl Goals {
    pub fn new(db: Option<&Store>, w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let (active, error) = match db.map(|db| db.plan(None)).transpose() {
            Ok(saved) => (saved.flatten(), String::new()),
            Err(e) => (None, e),
        };
        Self {
            active,
            error,
            editing: None,
            deleting: false,
            goal: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(2, 5)
                    .placeholder("输入目标让模型拆解，或每行写一个步骤")
            }),
            evidence: cx.new(|cx| InputState::new(w, cx).placeholder("写下已核实的结果和依据")),
        }
    }
}
impl Workspace {
    pub fn open_plan(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        let plans = &mut self.studio.plans;
        plans.deleting = false;
        plans.editing = None;
        plans.evidence.update(cx, |v, cx| v.set_value("", w, cx));
        match db.plan(Some(id)) {
            Ok(Some(plan)) => {
                plans.active = Some(plan);
                plans.error.clear()
            }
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
    fn revise_plan(
        &mut self,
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
        let result = edit(&mut next).and_then(|()| db.update_plan(id, saved.revision, &next));
        match result {
            Ok(()) => self.open_plan(id, w, cx),
            Err(e) => self.studio.plans.error = e,
        }
        self.reload_jobs(cx)
    }
    fn erase_plan(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        let plans = &mut self.studio.plans;
        if !plans.deleting {
            plans.deleting = true;
            cx.notify();
            return;
        }
        if let Some(saved) = &plans.active {
            match db.delete_plan(saved.id, saved.revision) {
                Ok(()) => {
                    plans.active = None;
                    plans.editing = None;
                    plans.deleting = false;
                    plans.error.clear();
                    plans.evidence.update(cx, |v, cx| v.set_value("", w, cx))
                }
                Err(e) => plans.error = e,
            }
        }
        self.reload_jobs(cx)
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
            let steps = saved.plan.steps();
            let count = steps.iter().filter(|(_, e)| e.is_some()).count();
            let finished = saved.plan.finished();
            let todo = steps
                .iter()
                .enumerate()
                .filter(|(i, (_, proof))| proof.is_none() && !saved.drafts.contains_key(i))
                .count();
            let (id, revision) = (saved.id, saved.revision);
            view=view.child(h_flex().justify_between().gap_2()
              .child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(format!("#{}  {}",saved.id,saved.plan.goal())))
              .child(muted(format!("已核对 {count} / {}",steps.len()),cx)))
              .when(running,|v|v.child(self.progress(Service::Goals,cx)))
              .when(!running&&todo>0&&!self.chosen.is_empty(),|v|v.child(v_flex().gap_2()
                  .child(muted(format!("向 {} 分 {} 次发送目标和各步骤标题，生成文字草稿。不会发送核对记录或执行外部操作。",self.destination(),todo),cx))
                  .child(h_flex().child(Button::new("write-steps").small().label(format!("起草 {todo} 个步骤")).on_click(cx.listener(move|s,_,w,cx|{
                       if let Some(model)=s.configured_model(w,cx){s.run_task(Request::Draft(id,revision,model),cx)}
                  }))))))
              .children(steps.iter().enumerate().map(|(i,(step,evidence))|{
                let verified=evidence.is_some();
                v_flex().gap_2().py_2().border_t_1().border_color(cx.theme().border)
                .child(h_flex().gap_2().child(icon(if verified{"circle-check"}else{"circle"}))
                    .child(div().flex_1().min_w_0().child(step.clone()))
                    .child(Button::new(("edit-proof",i)).disabled(running).small().ghost().label(if verified{"重新核对"}else{"记录结果"})
                     .on_click(cx.listener(move |s,_,w,cx|{
                        if verified{s.revise_plan(|p|p.reopen(i),w,cx)}
                        else{
                            s.studio.plans.editing=Some(i);
                            s.studio.plans.evidence.update(cx,|v,cx|{v.set_value("",w,cx);v.focus(w,cx)});cx.notify()
                        }
                    }))))
                .when_some(saved.drafts.get(&i),|v,text|v.child(v_flex().p_3().gap_2().rounded(px(8.)).bg(cx.theme().muted)
                    .child(h_flex().justify_between().child(muted("模型草稿 · 需核对",cx)).child(Clipboard::new(("copy-step",i)).value(text.clone())))
                    .child(div().id(("draft-step",i)).max_h(px(200.)).overflow_y_scroll().child(text.clone()))))
                .when_some(evidence.as_ref(),|d,e|d.child(muted(e.clone(),cx)))
                .when(g.editing==Some(i),|d|d.child(h_flex().gap_1()
                    .child(div().flex_1().min_w_0().child(Input::new(&g.evidence)))
                    .child(Button::new(("save-proof",i)).disabled(running).small().label("已核对")
                    .on_click(cx.listener(move|s,_,w,cx|{
                        let proof=s.studio.plans.evidence.read(cx).value().to_string();
                        s.revise_plan(|p|p.record(i,&proof),w,cx)
                    })))))
              }))
              .child(h_flex().justify_between().gap_2()
                .child(Button::new("finish-plan").small().primary().disabled(running||finished||count!=steps.len())
                    .label(if finished{"已确认完成"}else{"确认全部完成"})
                    .on_click(cx.listener(|s,_,w,cx|s.revise_plan(Plan::finish,w,cx))))
                .when(g.deleting,|r|r.child(Button::new("keep-plan").ghost().small().label("保留")
                    .on_click(cx.listener(|s,_,_,cx|{s.studio.plans.deleting=false;cx.notify()}))))
                .child(Button::new("erase-plan").disabled(running).ghost().small().label(if g.deleting{"确认删除清单与记录"}else{"删除清单"})
                    .on_click(cx.listener(|s,_,w,cx|s.erase_plan(w,cx)))));
        }
        view
    }
}
