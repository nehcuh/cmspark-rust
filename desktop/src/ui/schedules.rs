//! Session-only approval for delayed, text-only drafting. Persistence keeps the
//! appointment visible after restart. Only a live approval can start a job.
use super::studio::{box_view, heading};
use super::*;
use crate::{
    runtime::{Model, Request},
    store::{
        jobs::Service,
        schedules::{
            Appointment, Batch, Cadence, Dispatch, MAX_CYCLES, Receipt, Schedule, Start, resolve,
        },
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
    resolve(local)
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
    scope: Option<String>,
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

struct Flight {
    run: u64,
    plan: u64,
    revision: u64,
    consent: Consent,
    cycle: Option<Schedule>,
    started: std::time::Instant,
}

pub(crate) struct Schedules {
    cadence: Option<(u64, Cadence)>,
    flight: Option<Flight>,
    trial: Option<Flight>,
    receipt: Option<Receipt>,
    accepted: Option<u64>,
    at: Entity<InputState>,
    rows: Vec<Schedule>,
    armed: BTreeMap<u64, (Schedule, Consent)>,
    confirming: Option<uuid::Uuid>,
    ticking: bool,
    note: String,
}

impl Schedules {
    pub(crate) fn revoke_model(&mut self) {
        self.cancel_confirmation();
        self.trial = None;
        self.accepted = None;
        if !self.armed.is_empty() {
            self.armed.clear();
            self.note = "模型连接已变化，原预约已暂停。".into();
        }
    }
    pub(crate) fn cancel_confirmation(&mut self) {
        self.confirming = None;
    }
    pub(crate) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            at: cx.new(|cx| InputState::new(w, cx).placeholder("YYYY-MM-DD HH:mm")),
            cadence: None,
            flight: None,
            trial: None,
            receipt: None,
            accepted: None,
            rows: vec![],
            armed: BTreeMap::new(),
            confirming: None,
            ticking: false,
            note: String::new(),
        }
    }

    pub(crate) fn refresh(&mut self, db: &Store) -> Result<()> {
        if let Some(flight) = &self.flight
            && !db.job(flight.run)?.active()
            && let Some(finished) = self.flight.take()
            && let Err(e) = self.settle(db, finished)
        {
            self.note = format!("已暂停。{e}");
        }
        self.rows = db.schedules()?;
        self.armed.retain(|_, (row, _)| self.rows.contains(row));
        if self
            .receipt
            .as_ref()
            .is_some_and(|r| db.job(r.job.id).is_err())
        {
            self.receipt = None;
            self.trial = None;
            self.accepted = None;
        }
        Ok(())
    }

    fn cadence(&self, id: u64) -> Cadence {
        self.cadence
            .filter(|(plan, _)| *plan == id)
            .map(|(_, c)| c)
            .unwrap_or_default()
    }

    fn settle(&mut self, db: &Store, mut done: Flight) -> Result<()> {
        let run = done.run;
        self.receipt = db.schedule_receipt(run)?;
        if let Some(row) = &done.cycle
            && !row.repeats()
        {
            // Stopping from the appointment itself may already have removed it.
            if db.schedules()?.iter().any(|r| r.same_lease(row)) {
                db.cancel_schedule(row)?;
            }
            if done.consent.scope.is_none() {
                // Ordinary one-offs save to the original checklist, not a receipt.
                let job = db.job(run)?;
                if !job.saved() || job.parent != Some(done.plan) {
                    return Err(format!("运行 #{run} 未完整交付，请检查已保存的步骤。"));
                }
                self.note = format!("运行 #{run} 的草稿已保存到清单。");
                return Ok(());
            }
        }
        if !self.receipt.as_ref().is_some_and(|r| {
            r.job.saved()
                && r.job.parent == Some(done.plan)
                && r.drafts.len() == done.consent.batch.1.len()
        }) {
            return Err(format!("运行 #{run} 未完整交付，请检查已保存的步骤。"));
        }
        if done.consent.scope != db.delivery_scope(done.plan)?
            || done.consent.model.endpoint.is_revoked()
        {
            return Err("模型或材料范围已变化。".into());
        }
        if let Some(row) = done.cycle.take() {
            if !row.repeats() {
                self.note = format!("运行 #{run} 的草稿已保存。");
            } else if let Some(next) = db.advance(&row, run, &done.consent.batch)? {
                self.note = format!("运行 #{run} 已保存，等待下一次。");
                self.armed.insert(next.plan, (next, done.consent));
            } else {
                self.note = format!("运行 #{run} 已保存。已达到 {MAX_CYCLES} 次上限，请重新试跑。");
            }
        } else {
            self.trial = Some(done);
            self.note = format!("试跑 #{run} 已保存。核对并采用下方结果后可预约。");
        }
        Ok(())
    }
}

impl Workspace {
    pub(crate) fn open_schedule_result(
        &mut self,
        plan: u64,
        run: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_plan(plan, w, cx);
        let Some(db) = &self.local else {
            return;
        };
        let state = &mut self.studio.schedules;
        state.receipt = None;
        match db.schedule_receipt(run) {
            Ok(Some(receipt)) if receipt.job.parent == Some(plan) => state.receipt = Some(receipt),
            Ok(_) => {}
            Err(e) => state.note = e,
        }
        cx.notify();
    }

    pub(crate) fn trial_schedule(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.confirm_schedule(None, true, w, cx)
    }

    fn confirm_schedule(
        &mut self,
        prior: Option<Schedule>,
        trial: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(saved) = self.studio.plans.active.as_ref() else {
            return;
        };
        if self.studio.schedules.confirming.is_some()
            || self.studio.quitting
            || self.studio.runtime.busy(Service::Goals)
        {
            return;
        }
        let (id, revision) = (saved.id, saved.revision);
        if self.studio.schedules.armed.contains_key(&id)
            || self
                .studio
                .schedules
                .rows
                .iter()
                .any(|r| r.plan == id && r.uncertain())
        {
            self.studio.schedules.note = "请先停止已有预约或查看待核实的执行记录。".into();
            cx.notify();
            return;
        }
        if let Some(row) = &prior
            && ((row.plan, row.revision) != (id, revision)
                || row.uncertain()
                || self.studio.schedules.armed.contains_key(&id)
                || !self.studio.schedules.rows.contains(row))
        {
            self.studio.schedules.note = "预约信息有变化，请重新核对。".into();
            cx.notify();
            return;
        }
        let Ok(batch) = saved.draft_batch() else {
            return;
        };
        let Some(model) = self.configured_model(w, cx) else {
            return;
        };
        let Some(db) = &self.local else {
            return;
        };
        let (scope, payload) = match db.delivery_scope(id).and_then(|scope| {
            db.delivery_batch(id, batch.clone())
                .map(|payload| (scope, payload))
        }) {
            Ok(pair) => pair,
            Err(e) => {
                self.studio.schedules.note = e;
                cx.notify();
                return;
            }
        };
        let state = &self.studio.schedules;
        let cadence = state.cadence(id);
        let due = if trial {
            None
        } else {
            match instant(&state.at.read(cx).value()) {
                Ok(due) if due > Local::now().timestamp() => Some(due),
                result => {
                    self.studio.schedules.note = result
                        .err()
                        .unwrap_or_else(|| "请选择一个未来时间。".into());
                    cx.notify();
                    return;
                }
            }
        };
        if let Some((_, items)) = self
            .delivery_editor
            .preview
            .as_ref()
            .filter(|(plan, _)| *plan == id)
            && db.check_materials(items).is_err()
        {
            self.delivery_editor.preview = None;
            self.studio.schedules.note = "上次预览的摘录有变化，请重新核对。".into();
            cx.notify();
            return;
        }
        let snapshot = trial.then_some(payload);
        let consent = Consent {
            batch,
            model,
            scope,
        };
        let repeating = !trial && cadence != Cadence::Once;
        let needs_trial = repeating || (!trial && consent.scope.is_some());
        let accepted = state
            .trial
            .as_ref()
            .filter(|tested| {
                (tested.plan, tested.revision) == (id, revision)
                    && tested.consent.batch == consent.batch
                    && tested.consent.scope == consent.scope
                    && tested.consent.model.same_target(&consent.model)
                    && state.accepted == Some(tested.run)
            })
            .map(|t| t.run);
        if needs_trial && accepted.is_none() {
            self.studio.schedules.note = "请先用当前模型试跑，核对并采用试跑结果。".into();
            cx.notify();
            return;
        }
        let timing = match due {
            Some(time) if repeating => format!(
                "{} 首次运行，按本地时间{}执行，最多 {MAX_CYCLES} 次。",
                local_time(time),
                cadence.label()
            ),
            Some(time) => format!("{} 仅执行一次。", local_time(time)),
            None => "立即试跑一次，不会自动开启预约。".into(),
        };
        let mut detail = format!(
            "{timing}\n接收模型为 {} · {}。每次发送清单目标和 {} 个步骤标题，每步请求一次，可能产生费用。只生成文字草稿，不执行网页或桌面操作。\n\n{}\n\n单次最多运行 30 分钟。请保持应用运行。退出、任务或模型变化、错过 5 分钟后暂停，等待重新确认。",
            consent.model.name,
            consent.model.endpoint.base(),
            consent.batch.1.len(),
            consent
                .scope
                .as_deref()
                .unwrap_or("使用当前固定清单，不读取新材料或核对记录。")
        );
        if let Some(row) = &prior {
            detail = format!(
                "原预约 {} 已暂停。本次确认将替换旧预约。\n\n{detail}",
                local_time(row.due)
            );
        }
        let token = uuid::Uuid::new_v4();
        self.studio.schedules.confirming = Some(token);
        let start = std::time::Instant::now();
        let answer = w.prompt(
            PromptLevel::Warning,
            &format!("{}清单 #{id}？", if trial { "试跑" } else { "预约起草" }),
            Some(&detail),
            &[
                PromptButton::cancel("取消"),
                PromptButton::new(if trial {
                    "确认试跑"
                } else {
                    "确认预约"
                }),
            ],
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
                    || s.studio.schedules.cadence(id) != cadence
                    || due.is_some_and(|due| {
                        instant(&s.studio.schedules.at.read(cx).value()).ok() != Some(due)
                    })
                    || (needs_trial && s.studio.schedules.accepted != accepted)
                    || s.studio.schedules.armed.contains_key(&id)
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
                if db.delivery_scope(id).ok() != Some(consent.scope.clone()) {
                    s.studio.schedules.note = "材料范围已变化，请重新核对。".into();
                    return;
                }
                let Some(due) = due else {
                    s.studio.schedules.accepted = None;
                    s.studio.schedules.trial = None;
                    if let Some(payload) = snapshot {
                        s.launch_schedule(id, revision, consent, Start::Trial(payload), cx);
                    }
                    return;
                };
                let result = db.book(
                    id,
                    revision,
                    &consent.batch,
                    Appointment {
                        due,
                        now: Local::now().timestamp(),
                        prior: prior.as_ref(),
                        cadence,
                        trial: accepted,
                    },
                );
                match result {
                    Ok(row) => {
                        let schedules = &mut s.studio.schedules;
                        if needs_trial {
                            schedules.accepted = None;
                            schedules.trial = None;
                        }
                        schedules.cadence = None;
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
                    timers.ticking = !timers.armed.is_empty() || timers.flight.is_some();
                    timers.ticking
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    // Check both on the timer and before acknowledging a billable step.
    pub(crate) fn supervise_schedule(&self, now: std::time::Instant) {
        if let Some(flight) = &self.studio.schedules.flight
            && (now.saturating_duration_since(flight.started) >= Duration::from_secs(1800)
                || !flight.consent.current(self))
        {
            self.studio.runtime.stop(flight.run);
        }
    }

    fn schedule_tick(&mut self, now: i64, cx: &mut Context<Self>) {
        if self.studio.quitting || self.local.is_none() {
            self.studio.schedules.armed.clear();
            return;
        }
        self.supervise_schedule(std::time::Instant::now());
        let schedules = &self.studio.schedules;
        let paused: Vec<_> = schedules
            .armed
            .iter()
            .filter(|(_, (r, grant))| r.expired(now) || !r.clock_matches() || !grant.current(self))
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
        self.launch_schedule(id, row.revision, grant, Start::Scheduled(row, now), cx);
    }

    fn launch_schedule(
        &mut self,
        id: u64,
        revision: u64,
        consent: Consent,
        start: Start,
        cx: &mut Context<Self>,
    ) {
        let cycle = match &start {
            Start::Scheduled(row, _) => Some(row.clone()),
            _ => None,
        };
        let model = Model {
            endpoint: consent.model.endpoint.clone(),
            name: consent.model.name.clone(),
            usage: consent.model.usage,
        };
        let dispatch = Dispatch {
            batch: consent.batch.clone(),
            scope: consent.scope.clone(),
            start,
        };
        self.run_task(
            Request::ScheduledDraft(id, revision, model, Box::new(dispatch)),
            cx,
        );
        let Some(run) = self
            .studio
            .runtime
            .running()
            .iter()
            .find(|r| r.kind.service() == Service::Goals)
            .map(|r| r.id)
        else {
            self.studio.schedules.note = self.notice.clone();
            return;
        };
        self.studio.schedules.note = format!("正在生成运行 #{run} 的文字草稿…");
        self.studio.schedules.flight = Some(Flight {
            run,
            plan: id,
            revision,
            consent,
            cycle,
            started: std::time::Instant::now(),
        });
        self.watch_schedules(cx);
        self.reload_jobs(cx);
    }

    fn unschedule(&mut self, row: &Schedule, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        let state = &mut self.studio.schedules;
        if state.armed.get(&row.plan).is_some_and(|(r, _)| r == row) {
            state.armed.remove(&row.plan);
        }
        if let Some(flight) = &state.flight
            && flight.cycle.as_ref().is_some_and(|r| r.same_lease(row))
        {
            self.studio.runtime.stop(flight.run);
        }
        state.note = db.cancel_schedule(row).err().unwrap_or_default();
        self.reload_jobs(cx);
    }
}
mod view;
