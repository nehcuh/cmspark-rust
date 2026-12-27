//! Session-only approval for delayed, text-only drafting. Persistence keeps the
//! appointment visible after restart. Only a live approval can start a job.
use super::studio::{box_view, heading};
use super::*;
use crate::{
    runtime::{Model, Request},
    store::{
        jobs::Service,
        schedules::{
            Appointment, Batch, Cadence, Dispatch, MAX_CYCLES, Prefill, Receipt, Schedule,
            ScheduleDetails, Start, Zone,
        },
        taints::{DataCategory, Receiver},
    },
};
use chrono::{Local, NaiveDateTime, TimeZone};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const FORMAT: &str = "%Y-%m-%d %H:%M";

#[cfg(test)]
fn instant(text: &str) -> Result<i64> {
    instant_in(text, Zone::default())
}

fn instant_in(text: &str, zone: Zone) -> Result<i64> {
    let local = NaiveDateTime::parse_from_str(text.trim(), FORMAT)
        .map_err(|_| "请选择日期与时间，或输入 YYYY-MM-DD HH:mm。")?;
    zone.resolve(local)
}

fn local_time(epoch: i64) -> String {
    Local
        .timestamp_opt(epoch, 0)
        .single()
        .map(|t| t.format(FORMAT).to_string())
        .unwrap_or_else(|| "时间无效".into())
}

// Skip every elapsed occurrence, including the claimed one. Never infer a
// local time across a clock change or beyond a full series of missed dates.
fn next_cycle(row: &Schedule, now: i64) -> Option<i64> {
    if !row.clock_matches() {
        return None;
    }
    let mut due = row.due;
    for _ in 0..MAX_CYCLES {
        due = row.cadence.next_in(due, row.zone).ok()?;
        if due > now {
            return Some(due);
        }
    }
    None
}

struct Consent {
    batch: Batch,
    model: Model,
    scope: Option<String>,
}

impl Consent {
    fn receiver(&self) -> Receiver {
        Receiver::from_endpoint(&self.model.endpoint, &self.model.name)
    }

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

// A plan's result can finish while another plan is in view. Keep all review
// state together and in memory only. A receipt alone never grants consent.
#[derive(Default)]
struct PlanReview {
    trial: Option<Flight>,
    receipt: Option<Receipt>,
    accepted: Option<u64>,
    note: String,
}

impl PlanReview {
    fn invalidate_trial(&mut self) {
        self.trial = None;
        self.accepted = None;
    }
}

pub(crate) struct Schedules {
    cadence: BTreeMap<u64, Cadence>,
    time_drafts: BTreeMap<u64, String>,
    zones: BTreeMap<u64, Zone>,
    picker: Option<(u64, chrono::NaiveDate)>,
    flight: Option<Flight>,
    reviews: BTreeMap<u64, PlanReview>,
    at: Entity<InputState>,
    _at_change: Subscription,
    prefills: BTreeMap<u64, Prefill>,
    rows: Vec<Schedule>,
    details: BTreeMap<u64, ScheduleDetails>,
    armed: BTreeMap<u64, (Schedule, Consent)>,
    confirming: Option<(uuid::Uuid, Receiver)>,
    ticking: bool,
}

impl Schedules {
    pub(in crate::ui) fn armed_for_plan(&self, id: u64) -> bool {
        self.armed.contains_key(&id)
    }

    pub(in crate::ui) fn running_label(&self, run: u64) -> Option<String> {
        let flight = self.flight.as_ref().filter(|f| f.run == run)?;
        let kind = if flight.cycle.is_some() {
            "定时交付"
        } else {
            "试跑"
        };
        let plan = flight.plan;
        let name = self
            .details
            .get(&plan)
            .map(|d| d.name.as_str())
            .unwrap_or_default();
        Some(
            format!("{kind} #{run} · 清单 #{plan} {name}")
                .trim_end()
                .to_owned(),
        )
    }

    fn review_mut(&mut self, id: u64) -> &mut PlanReview {
        self.reviews.entry(id).or_default()
    }
    fn accepted(&self, id: u64) -> Option<u64> {
        self.reviews.get(&id)?.accepted
    }
    fn trial(&self, id: u64) -> Option<&Flight> {
        self.reviews.get(&id)?.trial.as_ref()
    }

    pub(in crate::ui) fn forget_plan(&mut self, id: u64) {
        self.reviews.remove(&id);
        self.zones.remove(&id);
        if self.picker.is_some_and(|(p, _)| p == id) {
            self.picker = None;
        }
        self.prefills.remove(&id);
        self.cadence.remove(&id);
        self.time_drafts.remove(&id);
        self.armed.remove(&id);
        self.cancel_confirmation();
    }

    pub(in crate::ui) fn pause_overdue_review(&mut self, id: u64, now: i64) {
        if self.armed.get(&id).is_some_and(|(row, _)| row.due <= now) {
            self.armed.remove(&id);
            self.review_mut(id).note = "确认期间已到预约时间，已暂停。请核对后重新预约。".into();
        }
    }

    pub(in crate::ui) fn forget_history(&mut self, review: &crate::store::schedules::Cleanup) {
        let state = self.review_mut(review.plan.id);
        if state
            .receipt
            .as_ref()
            .is_some_and(|r| review.includes(r.job.id))
        {
            state.receipt = None;
        }
        if state.trial.as_ref().is_some_and(|t| review.includes(t.run)) {
            state.invalidate_trial();
        }
        if review.pause {
            state.note = "原预约时间已保留，请重新试跑并核对后再预约。".into();
            self.armed.remove(&review.plan.id);
            self.cancel_confirmation();
        } else if state.trial.is_none() && state.receipt.is_none() {
            state.note.clear();
        }
    }
    pub(crate) fn revoke_model(&mut self) {
        self.invalidate_consents(|_| true, "模型连接已变化");
    }
    pub(crate) fn revoke_local_materials(&mut self, receivers: &[Receiver]) {
        self.invalidate_consents(|r| receivers.contains(r), "本机资料授权已撤销");
    }
    fn invalidate_consents(&mut self, matches: impl Fn(&Receiver) -> bool, reason: &str) {
        if self.confirming.as_ref().is_some_and(|(_, r)| matches(r)) {
            self.cancel_confirmation();
        }
        for review in self.reviews.values_mut() {
            if review
                .trial
                .as_ref()
                .is_some_and(|t| matches(&t.consent.receiver()))
            {
                review.invalidate_trial();
                review.note = format!("{reason}。原结果仅供查阅，预约前请重新试跑。");
            }
        }
        self.armed.retain(|&id, (_, consent)| {
            if matches(&consent.receiver()) {
                self.reviews.entry(id).or_default().note =
                    format!("{reason}，原预约已暂停。请核对后重新预约。");
                false
            } else {
                true
            }
        });
    }
    pub(crate) fn cancel_confirmation(&mut self) {
        self.confirming = None;
    }
    pub(crate) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let at = cx.new(|cx| InputState::new(w, cx).placeholder("YYYY-MM-DD HH:mm"));
        let change = cx.subscribe(&at, |s, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                s.save_prefill_edit(cx);
                cx.notify();
            }
        });
        Self {
            at,
            _at_change: change,
            prefills: BTreeMap::new(),
            cadence: BTreeMap::new(),
            time_drafts: BTreeMap::new(),
            zones: BTreeMap::new(),
            picker: None,
            flight: None,
            reviews: BTreeMap::new(),
            rows: vec![],
            details: BTreeMap::new(),
            armed: BTreeMap::new(),
            confirming: None,
            ticking: false,
        }
    }

    pub(crate) fn refresh(&mut self, db: &Store) -> Result<()> {
        if let Some(flight) = &self.flight
            && !db.job(flight.run)?.active()
            && let Some(finished) = self.flight.take()
        {
            let id = finished.plan;
            let run = finished.run;
            let scheduled = finished.cycle.is_some();
            if let Err(e) = self.settle(db, finished) {
                self.review_mut(id).note = if db.job(run)?.state == "stopped" {
                    let next = if scheduled && db.schedules()?.iter().any(|r| r.plan == id) {
                        "原预约已暂停。"
                    } else {
                        ""
                    };
                    format!("运行 #{run} 已停止。{next}")
                } else {
                    e
                };
            }
        }
        self.rows = db.schedules()?;
        self.prefills = db.schedule_prefills()?;
        self.armed.retain(|_, (row, _)| self.rows.contains(row));
        self.details.clear();
        if !self.rows.is_empty() {
            self.details = db.schedule_details()?;
        }
        for review in self.reviews.values_mut() {
            if review
                .receipt
                .as_ref()
                .is_some_and(|r| db.job(r.job.id).is_err())
            {
                review.receipt = None;
            }
            if review
                .trial
                .as_ref()
                .is_some_and(|t| !db.current_trial(t.plan, t.run))
            {
                review.invalidate_trial();
                review.note.clear();
            }
        }
        Ok(())
    }

    fn zone(&self, id: u64) -> Zone {
        self.zones
            .get(&id)
            .copied()
            .or_else(|| self.prefills.get(&id).map(|d| d.zone))
            .or_else(|| self.rows.iter().find(|r| r.plan == id).map(|r| r.zone))
            .unwrap_or_default()
    }

    fn cadence(&self, id: u64) -> Cadence {
        self.cadence
            .get(&id)
            .copied()
            .or_else(|| self.prefills.get(&id).map(|p| p.cadence))
            .or_else(|| {
                self.rows
                    .iter()
                    .find(|row| row.plan == id)
                    .map(|row| row.cadence)
            })
            .unwrap_or_default()
    }

    fn executing(&self, row: &Schedule) -> bool {
        self.flight
            .as_ref()
            .and_then(|f| f.cycle.as_ref())
            .is_some_and(|r| r.same_lease(row))
    }

    pub(in crate::ui) fn paused(&self) -> impl Iterator<Item = &Schedule> {
        self.rows
            .iter()
            .filter(|row| !self.armed.contains_key(&row.plan) && !self.executing(row))
    }

    /// Restore only editable appointment details. Grants and adopted receipts
    /// stay scoped to their original live session and exact receiver.
    pub(crate) fn select_plan(
        &mut self,
        previous: Option<u64>,
        id: u64,
        revision: u64,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if previous != Some(id) {
            self.picker = None;
        }
        if self
            .prefills
            .get(&id)
            .is_some_and(|p| p.revision != revision)
        {
            self.prefills.remove(&id);
            self.zones.remove(&id);
            self.time_drafts.remove(&id);
            self.cadence.remove(&id);
            if previous == Some(id) {
                self.at.update(cx, |v, cx| v.set_value("", w, cx));
            }
        }
        let current = self.at.read(cx).value().to_string();
        if previous == Some(id) && !current.is_empty() {
            return;
        }
        if let Some(old) = previous.filter(|old| *old != id) {
            if !current.is_empty() {
                self.time_drafts.insert(old, current);
            }
        }
        let value = self
            .time_drafts
            .remove(&id)
            .or_else(|| self.prefills.get(&id).map(|p| p.time.clone()))
            .or_else(|| {
                self.paused()
                    .find(|r| {
                        r.plan == id
                            && r.revision == revision
                            && !r.uncertain()
                            && r.clock_matches()
                            && r.due > Local::now().timestamp()
                    })
                    .map(|r| wall_time(r.due, r.zone))
            })
            .unwrap_or_default();
        self.at
            .update(cx, |input, cx| input.set_value(value, w, cx));
    }

    fn settle(&mut self, db: &Store, mut done: Flight) -> Result<()> {
        let run = done.run;
        let review = self.reviews.entry(done.plan).or_default();
        review.receipt = db.schedule_receipt(run)?;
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
                review.note = format!("运行 #{run} 的草稿已保存到清单。");
                return Ok(());
            }
        }
        if !review.receipt.as_ref().is_some_and(|r| {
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
                review.note = format!("运行 #{run} 的草稿已保存。");
            } else if let Some(next) = db.advance(&row, run, &done.consent.batch)? {
                review.note = format!("运行 #{run} 已保存，等待下一次。");
                self.armed.insert(next.plan, (next, done.consent));
            } else {
                review.note =
                    format!("运行 #{run} 已保存。已达到 {MAX_CYCLES} 次上限，请重新试跑。");
            }
        } else {
            review.trial = Some(done);
            review.accepted = None;
            review.note = format!("试跑 #{run} 已保存。核对并采用下方结果后可预约。");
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
        let state = self.studio.schedules.review_mut(plan);
        state.receipt = None;
        state.note.clear();
        match db.schedule_receipt(run) {
            Ok(Some(receipt)) if receipt.job.parent == Some(plan) => state.receipt = Some(receipt),
            Ok(None)
                if db.job(run).is_ok_and(|j| {
                    j.kind == crate::store::jobs::Kind::Draft && j.parent == Some(plan)
                }) =>
            {
                state.note = format!("运行 #{run} 的结果请在下方清单的对应步骤中核对。");
            }
            Ok(_) => state.note = "这条记录已变化，请刷新任务列表。".into(),
            Err(e) => state.note = e,
        }
        cx.notify();
    }

    pub(crate) fn trial_schedule(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.confirm_schedule(None, true, w, cx)
    }

    fn check_adoption(&self, plan: u64, run: u64) -> Result<()> {
        let trial = self
            .studio
            .schedules
            .trial(plan)
            .filter(|t| {
                t.run == run
                    && t.consent.current(self)
                    && self
                        .studio
                        .plans
                        .active
                        .as_ref()
                        .is_some_and(|p| (p.id, p.revision) == (plan, t.revision))
            })
            .ok_or("试跑结果已变化，请重新试跑并核对。")?;
        let db = self.local.as_ref().ok_or("暂时无法核对试跑记录。")?;
        let payload = db.delivery_batch(plan, trial.consent.batch.clone())?;
        db.verify_trial_inputs(plan, run, &trial.consent.receiver(), &payload)
    }

    /// Rebuild only a review candidate, never a timer or a grant. Opening
    /// historical results by itself is still strictly read-only.
    fn review_previous_trial(&mut self, row: &Schedule, w: &mut Window, cx: &mut Context<Self>) {
        let id = row.plan;
        if self.studio.quitting
            || self.studio.runtime.busy(Service::Goals)
            || self.studio.schedules.confirming.is_some()
            || row.uncertain()
            || !self.studio.schedules.paused().any(|r| r == row)
            || !self
                .studio
                .plans
                .active
                .as_ref()
                .is_some_and(|p| (p.id, p.revision) == (id, row.revision))
        {
            return;
        }
        let Some(model) = self.configured_model(w, cx) else {
            return;
        };
        let Some(db) = &self.local else { return };
        let run = row.last_run;
        let result = (|| -> Result<_> {
            if !db.schedules()?.contains(row) {
                return Err("预约已变化，请重新核对。".into());
            }
            let saved = db.plan(Some(id))?.ok_or("清单已移除。")?;
            let batch = saved.draft_batch()?;
            let payload = db.delivery_batch(id, batch.clone())?;
            let consent = Consent {
                batch,
                model,
                scope: db.delivery_scope(id)?,
            };
            db.verify_trial_inputs(id, run, &consent.receiver(), &payload)?;
            let receipt = db
                .schedule_receipt(run)?
                .ok_or("旧记录已移除，请重新试跑。")?;
            if !receipt.trial
                || !receipt.job.saved()
                || receipt.job.parent != Some(id)
                || receipt.expected != consent.batch.1.len()
                || receipt.drafts.len() != receipt.expected
            {
                return Err("上次试跑未完整保存，请重新试跑。".into());
            }
            Ok((
                receipt,
                Flight {
                    run,
                    plan: id,
                    revision: saved.revision,
                    consent,
                    cycle: None,
                    started: std::time::Instant::now(),
                },
            ))
        })();
        let review = self.studio.schedules.review_mut(id);
        review.invalidate_trial();
        match result {
            Ok((receipt, trial)) => {
                review.receipt = Some(receipt);
                review.trial = Some(trial);
                review.note = format!(
                    "试跑 #{run} 的接收方、清单和材料均匹配。请核对下方结果并采用，确认预约后才会恢复。"
                );
            }
            Err(e) => review.note = e,
        }
        cx.notify()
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
            self.studio.schedules.review_mut(id).note =
                "请先停止已有预约或查看待核实的执行记录。".into();
            cx.notify();
            return;
        }
        if let Some(row) = &prior
            && ((row.plan, row.revision) != (id, revision)
                || row.uncertain()
                || self.studio.schedules.armed.contains_key(&id)
                || !self.studio.schedules.rows.contains(row))
        {
            self.studio.schedules.review_mut(id).note = "预约信息有变化，请重新核对。".into();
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
        let (method, payload) = match db.delivery_method(id).and_then(|method| {
            db.delivery_batch(id, batch.clone())
                .map(|payload| (method.filter(|m| !m.links.is_empty()), payload))
        }) {
            Ok(pair) => pair,
            Err(e) => {
                self.studio.schedules.review_mut(id).note = e;
                cx.notify();
                return;
            }
        };
        let state = &self.studio.schedules;
        let cadence = state.cadence(id);
        let zone = state.zone(id);
        let due = if trial {
            None
        } else {
            match instant_in(&state.at.read(cx).value(), zone) {
                Ok(due) if due > Local::now().timestamp() => {
                    if let Err(e) = cadence.start_in(due, zone) {
                        self.studio.schedules.review_mut(id).note = e;
                        cx.notify();
                        return;
                    }
                    Some(due)
                }
                result => {
                    self.studio.schedules.review_mut(id).note = result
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
            self.studio.schedules.review_mut(id).note = "上次预览的摘录有变化，请重新核对。".into();
            cx.notify();
            return;
        }
        let snapshot = trial.then(|| payload.clone());
        let consent = Consent {
            batch,
            model,
            scope: method.as_ref().map(|m| m.scope()),
        };
        let repeating = !trial && cadence != Cadence::Once;
        let needs_trial = repeating || (!trial && consent.scope.is_some());
        let accepted = state
            .trial(id)
            .filter(|tested| {
                (tested.plan, tested.revision) == (id, revision)
                    && tested.consent.batch == consent.batch
                    && tested.consent.scope == consent.scope
                    && tested.consent.model.same_target(&consent.model)
                    && state.accepted(id) == Some(tested.run)
            })
            .map(|t| t.run);
        if needs_trial && accepted.is_none() {
            self.studio.schedules.review_mut(id).note =
                "请先用当前模型试跑，核对并采用试跑结果。".into();
            cx.notify();
            return;
        }
        if let Some(run) = accepted.filter(|_| needs_trial)
            && let Err(e) = db.verify_trial_inputs(id, run, &consent.receiver(), &payload)
        {
            let review = self.studio.schedules.review_mut(id);
            review.invalidate_trial();
            review.note = e;
            cx.notify();
            return;
        }
        // A fixed checklist is itself local material. Ask before presenting
        // a runnable trial or creating an appointment. A grant never dispatches
        // a job. The next click takes a new snapshot and rechecks consent.
        let receiver = consent.receiver();
        let grant = self.grant_switch_model(
            Some(&receiver),
            &self.grant_read_state(Some(&receiver)),
            DataCategory::LocalFilesDisclosure,
        );
        if grant.unknown {
            self.studio.schedules.review_mut(id).note =
                "暂时无法核对资料授权，请稍后重试。未运行或预约。".into();
            cx.notify();
            return;
        }
        if !grant.checked {
            if grant.disabled || self.host.research_prompt.is_some() {
                self.studio.schedules.review_mut(id).note =
                    "请先完成当前操作，再核对模型的资料授权。".into();
            } else {
                self.studio.schedules.review_mut(id).note = if trial {
                    "清单目标和步骤属于本机资料。授权不会启动任务，准备好后请再点「试跑一次」。"
                } else {
                    "清单目标和步骤属于本机资料。授权不会建立预约，请核对时间后再点预约。"
                }
                .into();
                self.set_receiver_grant_for(
                    crate::host::research::ReceiverTarget::Current,
                    DataCategory::LocalFilesDisclosure,
                    true,
                    Some(receiver),
                    w,
                    cx,
                );
            }
            cx.notify();
            return;
        }
        let timing = match due {
            Some(time) if repeating => format!(
                "{} 首次运行，{}执行，最多 {MAX_CYCLES} 次。",
                display_time(time, zone),
                cadence.label()
            ),
            Some(time) => format!("{} 仅执行一次。", display_time(time, zone)),
            None => "立即试跑一次，不会自动开启预约。".into(),
        };
        let shown_scope =
            method.map(|m| m.scope_with(|origin| self.assistant_material_title(origin)));
        let mut detail = format!(
            "{timing}\n接收模型为 {} · {}。每次发送清单目标和 {} 个步骤标题，每步请求一次，可能产生费用。只生成文字草稿，不执行网页或桌面操作。\n\n{}\n\n单次最多运行 30 分钟。请保持应用运行。退出、任务或模型变化、错过 5 分钟后暂停，等待重新确认。",
            consent.model.name,
            consent.model.endpoint.base(),
            consent.batch.1.len(),
            shown_scope
                .as_deref()
                .unwrap_or("使用当前固定清单，不读取新材料或核对记录。")
        );
        if let Some(row) = &prior {
            detail = format!(
                "原预约{}执行，时间为 {}，现已暂停。本次确认将替换旧预约。\n\n{detail}",
                row.cadence.label(),
                display_time(row.due, row.zone)
            );
        }
        let token = uuid::Uuid::new_v4();
        self.studio.schedules.confirming = Some((token, receiver));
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
                if s.studio.schedules.confirming.as_ref().map(|(key, _)| *key) != Some(token) {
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
                        s.studio.schedules.zone(id) != zone
                            || instant_in(&s.studio.schedules.at.read(cx).value(), zone).ok()
                                != Some(due)
                    })
                    || (needs_trial && s.studio.schedules.accepted(id) != accepted)
                    || s.studio.schedules.armed.contains_key(&id)
                    || !s
                        .studio
                        .plans
                        .active
                        .as_ref()
                        .is_some_and(|p| (p.id, p.revision) == (id, revision))
                {
                    s.studio.schedules.review_mut(id).note = "预约条件已变化，请重新核对。".into();
                    return;
                }
                let Some(db) = &s.local else {
                    return;
                };
                if db.delivery_scope(id).ok() != Some(consent.scope.clone()) {
                    s.studio.schedules.review_mut(id).note = "材料范围已变化，请重新核对。".into();
                    return;
                }
                let Some(due) = due else {
                    s.studio.schedules.review_mut(id).invalidate_trial();
                    if let Some(payload) = snapshot {
                        s.launch_schedule(id, revision, consent, Start::Trial(payload), cx);
                    }
                    return;
                };
                let result = db.book_in(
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
                    zone,
                    &consent.receiver(),
                );
                match result {
                    Ok(row) => {
                        let schedules = &mut s.studio.schedules;
                        if needs_trial {
                            schedules.review_mut(id).invalidate_trial();
                        }
                        schedules.cadence.remove(&id);
                        schedules.zones.remove(&id);
                        schedules.picker = None;
                        schedules.time_drafts.remove(&id);
                        schedules.armed.insert(id, (row, consent));
                        schedules.review_mut(id).note.clear();
                        schedules
                            .at
                            .update(cx, |input, cx| input.set_value("", w, cx));
                        s.reload_jobs(cx);
                        s.watch_schedules(cx);
                    }
                    Err(e) => s.studio.schedules.review_mut(id).note = e,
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
            .filter_map(|(&id, (r, grant))| {
                let reason = if r.expired(now) {
                    "已错过 5 分钟执行窗口，不会补跑。请另选未来时间。"
                } else if !r.clock_matches() {
                    "本机时区已变化，请核对时间。"
                } else if !grant.current(self) {
                    "模型连接已变化，请复核接收方。"
                } else {
                    return None;
                };
                Some((id, reason))
            })
            .collect();
        if !paused.is_empty() {
            for (id, reason) in paused {
                self.studio.schedules.armed.remove(&id);
                self.studio.schedules.review_mut(id).note = format!("已暂停。{reason}");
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
            // Do not dispatch the very appointment the user is deciding
            // whether to remove. Expiration still applies above.
            .filter(|(row, _)| row.due <= now && !self.studio.plans.reviewing_deletion(row.plan))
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
            self.studio.schedules.review_mut(id).note = self.notice.clone();
            return;
        };
        self.studio.schedules.review_mut(id).note = format!("正在生成运行 #{run} 的文字草稿…");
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

    // The opened receipt, not the inbox's read flag, identifies the occurrence
    // being reviewed. Earlier trials and a different plan must never qualify.
    fn reviewed_series(&self, run: u64) -> Option<&Schedule> {
        let saved = self.studio.plans.active.as_ref()?;
        let state = &self.studio.schedules;
        let receipt = state.reviews.get(&saved.id)?.receipt.as_ref()?;
        if receipt.trial
            || receipt.job.id != run
            || receipt.job.parent != Some(saved.id)
            || receipt.job.active()
            || saved.draft_batch().is_err()
        {
            return None;
        }
        state.paused().find(|r| {
            r.plan == saved.id
                && r.revision == saved.revision
                && r.last_run == run
                && r.uncertain()
                && r.repeats()
        })
    }

    fn reuse_series(
        &mut self,
        row: &Schedule,
        proposed: Option<i64>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(db) = &self.local else { return };
        if self.studio.quitting
            || self.studio.runtime.busy(Service::Goals)
            || self.studio.schedules.confirming.is_some()
            || self.studio.plans.reviewing_deletion(row.plan)
            || self.reviewed_series(row.last_run) != Some(row)
            || next_cycle(row, Local::now().timestamp()) != proposed
            || !db.schedules().is_ok_and(|rows| rows.contains(row))
            || !db.plan(Some(row.plan)).is_ok_and(|plan| {
                plan.is_some_and(|p| p.revision == row.revision && p.draft_batch().is_ok())
            })
        {
            self.notice = "请重新核对清单、预约和起草时间。未更改预约。".into();
            self.reload_jobs(cx);
            return;
        }
        let time = proposed.map(|t| wall_time(t, row.zone)).unwrap_or_default();
        if let Err(e) = db.replace_series_with_prefill(row, &time) {
            self.notice = format!("无法移除旧预约。{e}");
            self.reload_jobs(cx);
            return;
        }
        let state = &mut self.studio.schedules;
        let id = row.plan;
        state.cadence.remove(&id);
        state.zones.remove(&id);
        state.time_drafts.remove(&id);
        state.at.update(cx, |v, cx| v.set_value(time, w, cx));
        let review = state.review_mut(id);
        review.invalidate_trial();
        review.note =
            "已移除旧预约，保留交付记录。请重新试跑并采用结果，核对时间后再确认预约。".into();
        self.notice.clear();
        self.reload_jobs(cx);
    }

    fn save_prefill_edit(&mut self, cx: &mut Context<Self>) {
        let (Some(db), Some(saved)) = (&self.local, &self.studio.plans.active) else {
            return;
        };
        let state = &mut self.studio.schedules;
        let id = saved.id;
        let Some(old) = state
            .prefills
            .get(&id)
            .filter(|p| p.revision == saved.revision)
        else {
            return;
        };
        let input = state.at.read(cx);
        if input.is_composing() {
            return;
        }
        // Keep only a valid local date, never arbitrary pasted text. Clearing
        // the field also clears the previous date on disk.
        let zone = state.zone(id);
        let time = instant_in(&input.value(), zone)
            .ok()
            .map(|t| wall_time(t, zone))
            .unwrap_or_default();
        let next = Prefill {
            revision: saved.revision,
            cadence: state.cadence(id),
            time,
            zone,
        };
        if old == &next {
            return;
        }
        match db.with_nonblocking_busy_timeout_ref(|db| db.edit_prefill(id, old, Some(&next))) {
            Ok(()) => {
                state.prefills.insert(id, next);
            }
            Err(e) => self.notice = format!("预约草稿修改未保存。{e}"),
        }
        cx.notify();
    }

    fn discard_prefill(
        &mut self,
        id: u64,
        expected: &Prefill,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(db) = &self.local else { return };
        let state = &mut self.studio.schedules;
        if state.confirming.is_some()
            || state.prefills.get(&id) != Some(expected)
            || !self
                .studio
                .plans
                .active
                .as_ref()
                .is_some_and(|p| (p.id, p.revision) == (id, expected.revision))
        {
            return;
        }
        if let Err(e) = db.edit_prefill(id, expected, None) {
            self.notice = e;
        } else {
            state.prefills.remove(&id);
            state.zones.remove(&id);
            state.cadence.remove(&id);
            state.time_drafts.remove(&id);
            state.at.update(cx, |v, cx| v.set_value("", w, cx));
            state.review_mut(id).note = "已放弃预约草稿。原交付记录保留。".into();
        }
        cx.notify();
    }

    fn unschedule(&mut self, row: &Schedule, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        let state = &mut self.studio.schedules;
        if state.armed.get(&row.plan).is_some_and(|(r, _)| r == row) {
            state.armed.remove(&row.plan);
        }
        let executing = state.executing(row);
        if let Some(flight) = state.flight.as_ref().filter(|_| executing) {
            self.studio.runtime.stop(flight.run);
        }
        match db.cancel_schedule(row) {
            Ok(()) => {
                state.review_mut(row.plan).note.clear();
                self.notice = format!(
                    "已取消清单 #{} 的{}预约，保留清单与已有结果。",
                    row.plan,
                    row.cadence.label()
                );
                if executing {
                    self.notice
                        .push_str("已请求停止本次运行，已发出的请求可能计费。");
                }
            }
            Err(e) => {
                self.notice = format!("无法取消清单 #{} 的预约，请核对最新状态。{e}", row.plan)
            }
        }
        self.reload_jobs(cx);
    }
}
mod picker;
use picker::{display_time, wall_time};
mod view;
