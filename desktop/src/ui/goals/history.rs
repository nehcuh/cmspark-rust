use super::*;
use crate::store::schedules::Cleanup;

fn description(review: &Cleanup) -> (String, String) {
    let plan = &review.plan;
    let target = plan_label(plan);
    let title = if let Some(run) = review.only {
        format!("清理{target}的运行记录 #{run}？")
    } else {
        format!("清理{target}的全部运行记录？")
    };
    let what = if plan.assistant {
        "助手方法、材料关联和清单"
    } else {
        "清单"
    };
    let mut detail = format!(
        "将永久清理 {} 条运行记录及其中的 {} 份结果。\n保留{what}、{} 条核对记录和清单中的 {} 份草稿。",
        review.count(),
        review.outputs,
        plan.proofs,
        review.saved_drafts
    );
    if !plan.proof_edits.is_empty() {
        detail.push_str(&format!(
            "另保留 {} 份本机核对草稿。",
            plan.proof_edits.len()
        ));
    }
    if let Some(row) = &plan.schedule {
        detail.push_str(&format!("\n保留 {}。", appointment_label(row)));
        if review.pause {
            detail.push_str("这次清理会移除预约依据，预约将暂停。请重新试跑并确认后再继续。");
        } else {
            detail.push_str("预约状态不变。");
        }
    }
    detail.push_str("\n为防止重复执行，系统会保留最新运行编号和已领取的预约时间。已清理的结果不能再次采用。此操作无法撤销。");
    (title, detail)
}

impl Workspace {
    pub(in crate::ui) fn review_history(
        &mut self,
        id: u64,
        only: Option<u64>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(db) = &self.local else { return };
        let g = &mut self.studio.plans;
        if g.deletion.is_some() || self.studio.quitting {
            return;
        }
        let selection = g.active.as_ref().map(|p| (p.id, p.revision));
        if selection.is_some_and(|(active, _)| active == id) && !g.flush_proof(db, cx) {
            cx.notify();
            return;
        }
        let review = match db.history_cleanup(id, only) {
            Ok(scope) => scope,
            Err(e) => {
                self.notice = e;
                cx.notify();
                return;
            }
        };
        if (only.is_none() || selection.is_some_and(|(plan, _)| plan == id))
            && selection != Some((id, review.plan.revision))
        {
            g.error = "清单已变化，请重新打开后核对。".into();
            cx.notify();
            return;
        }
        let ticket = (id, uuid::Uuid::new_v4());
        g.deletion = Some(ticket);
        let when = std::time::Instant::now();
        let (title, detail) = description(&review);
        let answer = w.prompt(
            PromptLevel::Warning,
            &title,
            Some(&detail),
            &[PromptButton::cancel("保留"), PromptButton::new("确认清理")],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let approved = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                let g = &mut s.studio.plans;
                if g.deletion != Some(ticket) {
                    return;
                }
                g.deletion = None;
                if !approved || s.page != Page::Tasks || s.studio.quitting {
                    cx.notify();
                    return;
                }
                if when.elapsed() >= Duration::from_secs(90)
                    || g.active.as_ref().map(|p| (p.id, p.revision)) != selection
                {
                    s.notice = "确认已过期或任务已变化，未清理。请重新核对。".into();
                    s.studio
                        .schedules
                        .pause_overdue_review(id, chrono::Local::now().timestamp());
                    cx.notify();
                    return;
                }
                let Some(db) = &s.local else { return };
                let cleared = db.clear_history(&review);
                let restore = cleared.is_ok()
                    && review.pause
                    && selection == Some((id, review.plan.revision));
                match cleared {
                    Ok(()) => {
                        s.studio.schedules.forget_history(&review);
                        let target = plan_label(&review.plan);
                        s.notice = if let Some(run) = only {
                            format!("已清理{target}的运行记录 #{run}。")
                        } else {
                            format!("已清理{target}的 {} 条运行记录。", review.count())
                        };
                        if review.pause {
                            s.notice.push_str("原预约已保留并暂停，请重新试跑并确认。");
                        } else if review.plan.schedule.is_some() {
                            s.notice.push_str("预约状态不变。");
                        }
                        if selection.is_some_and(|(plan, _)| plan == id) {
                            g.error.clear();
                            if !s.studio.runtime.busy(Service::Goals) {
                                s.studio.runtime.plan_status.clear();
                            }
                        }
                    }
                    Err(e) => s.notice = e,
                }
                s.reload_jobs(cx);
                if restore {
                    s.studio
                        .schedules
                        .select_plan(Some(id), id, review.plan.revision, w, cx);
                }
            });
        })
        .detach();
    }
}
