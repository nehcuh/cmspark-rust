//! Session-only approval for delayed, text-only drafting. Persistence keeps the
//! appointment visible after restart. Only a live approval can start a job.
use super::studio::{box_view, heading};
use super::*;
use crate::{
    runtime::{Model, Request},
    store::{
        jobs::Service,
        schedules::{Batch, Schedule},
    },
};
use chrono::{Local, NaiveDateTime, TimeZone};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const FORMAT: &str = "%Y-%m-%d %H:%M";

fn instant(text: &str) -> Result<i64> {
    let local = NaiveDateTime::parse_from_str(text.trim(), FORMAT)
        .map_err(|_| "请填写本地日期与时间，格式为 YYYY-MM-DD HH:mm。")?;
    Local
        .from_local_datetime(&local)
        .single()
        .map(|t| t.timestamp())
        .ok_or_else(|| "本地时间不存在或存在夏令时歧义，请换一个时间。".into())
}

fn local_time(epoch: i64) -> String {
    Local
        .timestamp_opt(epoch, 0)
        .single()
        .map(|t| t.format(FORMAT).to_string())
        .unwrap_or_else(|| "时间无效".into())
}

struct Consent {
    batch: Batch,
    model: Model,
}

impl Consent {
    fn current(&self, app: &Workspace) -> bool {
        app.chosen == self.model.name
            && app.request_usage == self.model.usage
            && app
                .auxiliary_endpoint()
                .is_ok_and(|endpoint| self.model.endpoint.same_generation(&endpoint))
    }
}

pub(crate) struct Schedules {
    at: Entity<InputState>,
    rows: Vec<Schedule>,
    armed: BTreeMap<u64, (Schedule, Consent)>,
    confirming: Option<uuid::Uuid>,
    ticking: bool,
    note: String,
}

impl Schedules {
    pub(crate) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            at: cx.new(|cx| InputState::new(w, cx).placeholder("YYYY-MM-DD HH:mm")),
            rows: vec![],
            armed: BTreeMap::new(),
            confirming: None,
            ticking: false,
            note: String::new(),
        }
    }

    pub(crate) fn refresh(&mut self, db: &Store) -> Result<()> {
        self.rows = db.schedules()?;
        self.armed.retain(|_, (row, _)| self.rows.contains(row));
        Ok(())
    }
}

impl Workspace {
    fn plan_schedule(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = self.studio.plans.active.as_ref() else {
            return;
        };
        if self.studio.schedules.confirming.is_some() || self.studio.quitting {
            return;
        }
        let (id, revision) = (saved.id, saved.revision);
        let Ok(batch) = saved.draft_batch() else {
            return;
        };
        let Some(model) = self.configured_model(w, cx) else {
            return;
        };
        let due = match instant(&self.studio.schedules.at.read(cx).value()) {
            Ok(due) if due > Local::now().timestamp() => due,
            result => {
                self.studio.schedules.note = result
                    .err()
                    .unwrap_or_else(|| "请选择一个未来时间。".into());
                cx.notify();
                return;
            }
        };
        let consent = Consent { batch, model };
        let detail = format!(
            "{} 将向 {} · {} 发送清单目标和 {} 个步骤标题，每步请求一次，可能产生费用。仅生成草稿，结果需你核对。\n\n需保持应用运行。若重启、任务或模型变更，或错过 5 分钟，将暂停等待确认。",
            local_time(due),
            consent.model.name,
            consent.model.endpoint.base(),
            consent.batch.1.len()
        );
        let token = uuid::Uuid::new_v4();
        self.studio.schedules.confirming = Some(token);
        let start = std::time::Instant::now();
        let answer = w.prompt(
            PromptLevel::Warning,
            &format!("预约起草清单 #{id}？"),
            Some(&detail),
            &[PromptButton::cancel("取消"), PromptButton::new("确认预约")],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let ok = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                if s.studio.schedules.confirming != Some(token) {
                    return;
                }
                s.studio.schedules.confirming = None;
                cx.notify();
                if !ok {
                    return;
                }
                if start.elapsed() >= Duration::from_secs(90)
                    || s.page != Page::Tasks
                    || s.studio.quitting
                    || s.studio.runtime.busy(Service::Goals)
                    || !consent.current(s)
                    || instant(&s.studio.schedules.at.read(cx).value()).ok() != Some(due)
                    || !s
                        .studio
                        .plans
                        .active
                        .as_ref()
                        .is_some_and(|p| (p.id, p.revision) == (id, revision))
                {
                    s.studio.schedules.note = "预约条件已变化，请重新核对。".into();
                    return;
                }
                let Some(db) = &s.local else {
                    return;
                };
                match db.schedule(id, revision, &consent.batch, due, Local::now().timestamp()) {
                    Ok(row) => {
                        let schedules = &mut s.studio.schedules;
                        schedules.armed.insert(id, (row, consent));
                        schedules.note.clear();
                        schedules
                            .at
                            .update(cx, |input, cx| input.set_value("", w, cx));
                        s.reload_jobs(cx);
                        s.watch_schedules(cx);
                    }
                    Err(e) => s.studio.schedules.note = e,
                }
            });
        })
        .detach();
    }

    fn watch_schedules(&mut self, cx: &mut Context<Self>) {
        if self.studio.schedules.ticking {
            return;
        }
        self.studio.schedules.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let keep = this.update(cx, |s, cx| {
                    s.schedule_tick(Local::now().timestamp(), cx);
                    let timers = &mut s.studio.schedules;
                    timers.ticking = !timers.armed.is_empty();
                    timers.ticking
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn schedule_tick(&mut self, now: i64, cx: &mut Context<Self>) {
        if self.studio.quitting || self.local.is_none() {
            self.studio.schedules.armed.clear();
            return;
        }
        let schedules = &self.studio.schedules;
        let paused: Vec<_> = schedules
            .armed
            .iter()
            .filter(|(_, (r, grant))| r.expired(now) || !grant.current(self))
            .map(|(&id, _)| id)
            .collect();
        if !paused.is_empty() {
            for id in paused {
                self.studio.schedules.armed.remove(&id);
            }
            cx.notify();
        }
        if self.studio.runtime.busy(Service::Goals) || self.studio.schedules.confirming.is_some() {
            return;
        }
        #[cfg(target_os = "macos")]
        if self.review_busy() {
            return;
        }
        if self.studio.migration.busy() {
            return;
        }
        let schedules = &mut self.studio.schedules;
        let Some(id) = schedules
            .armed
            .values()
            .filter(|(row, _)| row.due <= now)
            .min_by_key(|(r, _)| (r.due, r.plan))
            .map(|(r, _)| r.plan)
        else {
            return;
        };
        // Remove the in-memory grant first, even if the claim or submit fails.
        let Some((row, grant)) = schedules.armed.remove(&id) else {
            return;
        };
        let Some(db) = &self.local else { return };
        if let Err(e) = db.claim_schedule(&row, &grant.batch, now) {
            schedules.note = e;
            self.reload_jobs(cx);
            return;
        }
        self.run_task(
            Request::ScheduledDraft(id, row.revision, grant.model, grant.batch),
            cx,
        );
        if let Some(db) = &self.local
            && self.studio.runtime.busy(Service::Goals)
            && let Err(e) = db.cancel_schedule(&row)
        {
            self.studio.schedules.note = e;
        }
        self.reload_jobs(cx);
    }

    fn unschedule(&mut self, row: &Schedule, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        let state = &mut self.studio.schedules;
        if state.armed.get(&row.plan).is_some_and(|(r, _)| r == row) {
            state.armed.remove(&row.plan);
        }
        state.note = db.cancel_schedule(row).err().unwrap_or_default();
        self.reload_jobs(cx);
    }

    pub(super) fn schedules_view(&self, cx: &Context<Self>) -> Div {
        let state = &self.studio.schedules;
        let active = self.studio.plans.active.as_ref().filter(|saved| {
            saved.draft_batch().is_ok() && !state.rows.iter().any(|r| r.plan == saved.id)
        });
        if state.rows.is_empty() && active.is_none() {
            return div();
        }
        let running = self.studio.runtime.busy(Service::Goals);
        box_view(cx)
            .child(heading(
                "clock-plus",
                0x398a8c,
                "定时起草",
                "按本地时间执行一次。退出后暂停，重新打开应用不会自动补跑。",
                cx,
            ))
            .when_some(active, |v, saved| {
                v.child(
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
                        .child(
                            Button::new("schedule-draft")
                                .small()
                                .label(if self.chosen.is_empty() {
                                    "设置模型".to_owned()
                                } else {
                                    format!("预约清单 #{}", saved.id)
                                })
                                .disabled(running || state.confirming.is_some())
                                .on_click(cx.listener(|s, _, w, cx| s.plan_schedule(w, cx))),
                        ),
                )
            })
            .when(!state.note.is_empty(), |v| {
                v.child(muted(state.note.clone(), cx))
            })
            .children(state.rows.iter().map(|r| {
                let row = r.clone();
                let id = row.plan;
                let live = state.armed.get(&id).is_some_and(|(r, _)| r == &row);
                let status = if live {
                    "已预约"
                } else if row.uncertain() {
                    "可能已启动，请核对任务记录"
                } else {
                    "已暂停，移除后可重新预约"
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
                    .child(muted(format!("{} · {status}", local_time(row.due)), cx).flex_1())
                    .child(
                        Button::new(("schedule-cancel", id as usize))
                            .small()
                            .label(if live { "取消预约" } else { "移除" })
                            .on_click(cx.listener(move |s, _, _, cx| s.unschedule(&row, cx))),
                    )
            }))
    }
}
