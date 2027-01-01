//! User-entered text, never implicit access to files, websites or chat history.
//! One approved batch per thread. Only the foreground event loop mutates state.
use super::*;
use crate::store::fleet::{
    brief_run::{Delivery, Dispatch, Outcome, Status, Step},
    briefs::Brief,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const STALE: &str = "材料、接收方或进度已变化，请刷新重新核对。";
const BUSY: &str = "当前有其他任务在运行，请稍后再试。";
const LOCAL: &str = "请先在桌面选择本机模型。按材料交付不使用远程连接。";
const MODEL_CHANGED: &str =
    "所选分件模型已不可用，请恢复同一连接的模型方案或重新选择。不会改用其他模型。";
const TIME: Duration = Duration::from_secs(240);

#[derive(PartialEq, Eq)]
struct Preview {
    peer: u64,
    owner: i64,
    digest: String,
    fingerprint: String,
    revision: Option<u64>,
}
fn digest(scope: &impl serde::Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(scope).map_err(|_| STALE)?;
    Ok(hex::encode(ring::digest::digest(
        &ring::digest::SHA256,
        &bytes,
    )))
}
struct Flight {
    owner: i64,
    peer: u64,
    endpoint: inference::Endpoint,
    model: String,
    started: Instant,
    prior_ms: u64,
    flags: Vec<Arc<AtomicBool>>,
    run: Delivery,
}
impl Drop for Flight {
    fn drop(&mut self) {
        for f in &self.flags {
            f.store(true, Ordering::Release)
        }
    }
}
impl Flight {
    fn update_time(&mut self) {
        self.run.elapsed_ms = self.prior_ms + self.started.elapsed().as_millis() as u64;
    }
    fn stop(&mut self, index: Option<usize>) {
        for (i, f) in self.flags.iter().enumerate() {
            if index.is_none_or(|j| j == i) {
                f.store(true, Ordering::Release)
            }
        }
        self.run.stop(index);
    }
}
#[derive(Default)]
pub(in crate::host) struct Sessions {
    previews: HashMap<String, (Instant, Preview)>,
    active: HashMap<String, Flight>,
}
impl Sessions {
    pub(in crate::host) fn busy(&self, id: &str) -> bool {
        self.active.contains_key(id)
    }
    pub(in crate::host) fn disconnect(&mut self, peer: u64) {
        self.previews.retain(|_, (_, p)| p.peer != peer);
        // Drop cancels all in-flight HTTP. The next read marks only unfinished
        // rows stopped. A disconnected peer can never schedule a second step.
        self.active.retain(|_, f| f.peer != peer);
    }

    fn invalidate(&mut self, owner: i64) {
        self.previews.retain(|_, (_, p)| p.owner != owner);
    }

    fn cancel(&mut self, peer: u64, owner: i64, token: &str) -> Result<()> {
        let (_, preview) = self.previews.get(token).ok_or(STALE)?;
        if preview.peer != peer || preview.owner != owner {
            return Err(STALE.into());
        }
        self.previews.remove(token);
        Ok(())
    }

    // Two panels may share a socket. Cancel only the selected preview, and
    // invalidate all previews of the same saved state on successful commit.
    fn authorize(&mut self, m: &Value, scope: Preview) -> Result<Option<String>> {
        self.previews
            .retain(|_, (start, _)| start.elapsed() <= Duration::from_secs(600));
        if m["type"] == "brief.preview" {
            if self
                .previews
                .values()
                .filter(|(_, p)| p.peer == scope.peer)
                .count()
                >= 24
            {
                return Err("待确认的预览过多，请取消不用的预览后重试。".into());
            }
            let token = uuid::Uuid::new_v4().to_string();
            self.previews.insert(token.clone(), (Instant::now(), scope));
            return Ok(Some(token));
        }
        let token = label(m, "token", 64)?;
        if m["type"] != "brief.start"
            || self
                .previews
                .get(token)
                .is_none_or(|(_, saved)| saved != &scope)
        {
            return Err(STALE.into());
        }
        self.previews.remove(token);
        Ok(None)
    }
}

impl Step {
    fn status(self) -> Status {
        if self == Self::Answer {
            Status::Answering
        } else {
            Status::Checking
        }
    }
}

fn step_for(run: &Delivery, index: usize) -> Step {
    run.next_step(index)
}

#[cfg(test)]
fn call_count(brief: &Brief) -> usize {
    Delivery::new(brief.clone(), String::new(), String::new())
        .initial_plan()
        .len()
}

fn job_prompt(run: &Delivery, ids: &[usize], step: Step) -> String {
    let i = ids[0];
    match step {
        Step::Answer => run.brief.prompt(ids, None),
        Step::Check => {
            let prior = ids
                .iter()
                .filter_map(|&id| run.items[id].answer.clone())
                .collect::<Vec<_>>();
            run.brief.prompt(ids, Some(&prior))
        }
        Step::Evidence => run.brief.evidence_prompt(i),
        Step::Audit => {
            let item = &run.items[i];
            item.answer
                .as_ref()
                .map(|answer| run.brief.audit_prompt(i, answer, item.evidence.as_deref()))
                .unwrap_or_default()
        }
    }
}

fn output_limit(step: Step, count: usize) -> u64 {
    match step {
        Step::Evidence => 320,
        Step::Audit => 1400,
        _ => (count * 640) as u64,
    }
}

// The local endpoint does not declare a tokenizer or loaded window size.
// Estimate each concrete initial prompt. Never silently clip approved sources.
fn answer_windows(brief: &Brief, dispatch: &[Dispatch]) -> Vec<Value> {
    dispatch.iter().filter(|d| d.step == Step::Answer).map(|d| {
        let input = crate::host::uploads::token_estimate(&brief.prompt(&d.ids, None));
        json!({"ids":d.ids,"input":input,"output":output_limit(d.step,d.ids.len()),"reserve":512})
    }).collect()
}

// A legacy panel which only understands one receiver cannot consent to
// resending a mixed delivery. The echo is a check, never a routing input.
fn check_model_echo(m: &Value, brief: &Brief) -> Result<()> {
    let models: Vec<_> = brief.docs.iter().map(|d| d.model.as_deref()).collect();
    if (models.iter().any(Option::is_some) || m.get("models").is_some())
        && m["models"] != json!(models)
    {
        return Err(STALE.into());
    }
    Ok(())
}

fn verify_models(run: &Delivery, available: &[String]) -> Result<()> {
    for (i, item) in run.items.iter().enumerate() {
        if item.status.active()
            && let Some(model) = &run.brief.docs[i].model
            && !available.contains(model)
        {
            return Err(MODEL_CHANGED.into());
        }
    }
    Ok(())
}

struct Job {
    id: String,
    ids: Vec<usize>,
    step: Step,
    prompt: String,
    flag: Arc<AtomicBool>,
}
impl Job {
    fn execute(
        &self,
        endpoint: inference::Endpoint,
        model: &str,
        deadline: Instant,
    ) -> Result<String> {
        if self.flag.load(Ordering::Acquire) || self.prompt.is_empty() || Instant::now() >= deadline
        {
            return Err(STALE.into());
        }
        let mut text = String::new();
        let limit = output_limit(self.step, self.ids.len());
        endpoint
            .for_chat(limit)
            .stream_measured_with_deadline(
                model,
                vec![json!({"role":"user","content":self.prompt})],
                self.flag.clone(),
                true,
                deadline,
                |s| text.push_str(&s),
            )
            .map_err(|_| "模型未完整返回。请核对连接、上下文长度和输出上限后补做。")?;
        if self.flag.load(Ordering::Acquire) {
            return Err(STALE.into());
        }
        Ok(text)
    }
}

fn prepare_jobs(f: &mut Flight) -> Vec<Job> {
    let mut jobs = vec![];
    for ids in f.run.groups() {
        let step = step_for(&f.run, ids[0]);
        let prompt = job_prompt(&f.run, &ids, step);
        for &i in &ids {
            f.run.items[i].status = step.status();
        }
        // The pending record is persisted before the background call. A lost
        // callback must stay unknown, not be inferred from a saved answer.
        f.run.record_start(step, &ids);
        jobs.push(Job {
            id: f.run.run_id.clone(),
            flag: f.flags[ids[0]].clone(),
            ids,
            step,
            prompt,
        });
    }
    jobs
}

fn complete(run: &mut Delivery, job: &Job, result: Result<String>, elapsed: u64) {
    let ids = &job.ids;
    // The UI presents evidence collection and comparison as a single check.
    // Guard the inner step too so a stale extraction can never overwrite a seal.
    if run.run_id != job.id
        || ids
            .iter()
            .any(|&i| run.items[i].status != job.step.status() || step_for(run, i) != job.step)
    {
        return;
    }
    let replied = result.is_ok();
    let parsed = result.and_then(|raw| {
        let mut statuses = Vec::with_capacity(ids.len());
        if job.step == Step::Evidence {
            let i = ids[0];
            run.items[i].evidence = Some(run.brief.evidence(i, &raw)?);
            statuses.push(Ok(Status::Waiting));
        } else if job.step == Step::Audit {
            let i = ids[0];
            let item = &mut run.items[i];
            let answer = item.answer.as_ref().ok_or(STALE)?;
            item.audit = Some(run.brief.audit(i, answer, &raw)?);
            statuses.push(Ok(Status::Done));
        } else if job.step == Step::Check {
            for (&i, row) in ids.iter().zip(run.brief.checks(ids, &raw)?) {
                statuses.push(row.map(|check| {
                    run.items[i].check = Some(check);
                    Status::Done
                }));
            }
        } else {
            for (&i, row) in ids.iter().zip(run.brief.answers(ids, &raw)?) {
                statuses.push(row.map(|answer| {
                    run.items[i].answer = Some(answer);
                    if run.after_answer(i).is_none() {
                        Status::Done
                    } else {
                        Status::Waiting
                    }
                }));
            }
        }
        Ok(statuses)
    });
    let statuses = parsed.unwrap_or_else(|reason| vec![Err(reason); ids.len()]);
    let outcome = if !replied {
        Outcome::Unknown
    } else if statuses.len() != ids.len() || statuses.iter().any(|s| s.is_err()) {
        Outcome::Invalid
    } else {
        Outcome::Returned
    };
    run.record_end(job.step, ids, outcome);
    for (&i, status) in ids.iter().zip(statuses) {
        let item = &mut run.items[i];
        item.elapsed_ms += elapsed;
        item.status = status.unwrap_or_else(|reason| {
            item.error = reason;
            Status::Failed
        });
    }
}

impl Workspace {
    fn brief_receiver(&self, owner: i64) -> Result<(inference::Endpoint, String, String)> {
        let endpoint = self.active_endpoint().map_err(|_| LOCAL)?;
        if endpoint.provider() != inference::Provider::Local
            || endpoint.is_revoked()
            || self.chosen.trim().is_empty()
        {
            return Err(LOCAL.into());
        }
        let db = self.local.as_ref().ok_or(STALE)?;
        let row = db.host_row(owner)?;
        if row["execution_policy"] == "plan_readonly"
            || !store::packs::permits(&row, "spawn_worker")
        {
            return Err("当前对话限制分派，请换用普通对话。".into());
        }
        let receiver = store::taints::Receiver::from_endpoint(&endpoint, &self.chosen);
        let label = handoff_receiver(&receiver)?["label"]
            .as_str()
            .ok_or(LOCAL)?
            .to_owned();
        Ok((endpoint, receiver.fingerprint(), label))
    }

    pub(in crate::host) fn brief_request(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Value> {
        let kind = label(m, "type", 32)?;
        let public = label(m, "thread_id", 64)?;
        let db = self.local.as_ref().ok_or(STALE)?;
        let (owner, host) = db.board_owner(public)?;
        if host != public || !self.board_writable(owner, public, peer) || m["user_gesture"] != true
        {
            return Err("请回到有编辑权的原对话操作。".into());
        }
        let mut previous = db.read_brief(owner)?;
        let models = if previous.is_none()
            || matches!(
                kind,
                "brief.clear" | "brief.preview" | "brief.start" | "brief.retry"
            ) {
            self.active_endpoint()
                .and_then(|ep| db.brief_models(&ep, &self.chosen))
                .unwrap_or_default()
        } else {
            vec![]
        };
        let state = |run: Option<&Delivery>| {
            let mut frame =
                json!({"type":"brief.state","thread_id":public,"run":run.map(Delivery::frame)});
            if run.is_none() {
                frame["models"] = json!(models);
            }
            frame
        };
        if let Some(saved) = previous.as_mut()
            && saved.running()
        {
            let live = self.host.briefs.active.get_mut(public);
            if let Some(f) = live.filter(|f| f.run.run_id == saved.run_id) {
                f.update_time();
                saved.elapsed_ms = f.run.elapsed_ms;
            } else {
                saved.stop(None);
                db.save_brief(owner, saved, Some(&saved.run_id))?;
            }
        }
        if kind == "brief.status" {
            return Ok(state(previous.as_ref()));
        }
        if kind == "brief.cancel" {
            self.host
                .briefs
                .cancel(peer, owner, label(m, "token", 64)?)?;
            return Ok(state(previous.as_ref()));
        }
        let editing = matches!(kind, "brief.preview" | "brief.start") && m.get("run_id").is_some();
        if editing
            || matches!(
                kind,
                "brief.stop" | "brief.retry" | "brief.split" | "brief.clear"
            )
        {
            let run = previous.as_ref().ok_or(STALE)?;
            if run.run_id != label(m, "run_id", 64)? {
                return Err(STALE.into());
            }
            if kind == "brief.stop" {
                let f = self
                    .host
                    .briefs
                    .active
                    .get_mut(public)
                    .filter(|f| f.run.run_id == run.run_id)
                    .ok_or(STALE)?;
                let index = if let Some(v) = m.get("index") {
                    Some(
                        v.as_u64()
                            .filter(|i| {
                                *i < run.items.len() as u64
                                    && (run.separated || run.brief.mode != "direct")
                            })
                            .ok_or(STALE)? as usize,
                    )
                } else {
                    None
                };
                f.stop(index);
                return self.drive_brief(public, cx).map(|x| state(Some(&x)));
            }
            if run.running() {
                return Err(BUSY.into());
            }
            if kind == "brief.clear" {
                db.clear_brief(owner, &run.run_id)?;
                self.host.briefs.invalidate(owner);
                return Ok(state(None));
            }
            check_model_echo(m, &run.brief)?;
        } else if previous.is_some() {
            return Err("本对话已有一份交付，请先查看或清除。".into());
        }
        if !editing && (m.get("index").is_some() || m.get("text").is_some()) {
            return Err(STALE.into());
        }
        // Explicit null withdraws the slot even after the model is removed.
        // A missing field is never an instruction to delete.
        let (endpoint, fingerprint, receiver) = if editing && m.get("text") == Some(&Value::Null) {
            let run = previous.as_ref().ok_or(STALE)?;
            (None, run.fingerprint.clone(), run.receiver.clone())
        } else {
            if !self.host.template_idle(public) || db.ticket_for(owner).is_some() {
                return Err(BUSY.into());
            }
            let (endpoint, fingerprint, receiver) = self.brief_receiver(owner)?;
            (Some(endpoint), fingerprint, receiver)
        };
        let old_id = previous.as_ref().map(|r| r.run_id.clone());
        if previous
            .as_ref()
            .is_some_and(|r| r.fingerprint != fingerprint || r.receiver != receiver)
        {
            return Err("本机模型已更换，请恢复原接收方或重新预览材料。".into());
        }
        let revision = self.host.browser.revision(public);
        let scope = |digest| Preview {
            peer,
            owner,
            digest,
            fingerprint: fingerprint.clone(),
            revision,
        };
        let run = if editing {
            if m.get("brief").is_some() || m.get("indices").is_some() {
                return Err(STALE.into());
            }
            let before = previous.as_ref().ok_or(STALE)?;
            let index = m["index"]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or(STALE)?;
            let text = match m.get("text") {
                Some(Value::String(s)) => Some(s.as_str()),
                Some(Value::Null) => None,
                _ => return Err(STALE.into()),
            };
            let (next, action, dispatch) = before.revised(index, text)?;
            verify_models(&next, &models)?;
            let hash = digest(&(
                &before.run_id,
                index,
                action,
                &next.versions,
                &next.brief,
                &dispatch,
                dispatch
                    .iter()
                    .any(|d| d.model.is_some())
                    .then(|| db.host_config_revision())
                    .transpose()?,
            ))?;
            if let Some(token) = self.host.briefs.authorize(m, scope(hash))? {
                return Ok(json!({
                    "type":"brief.previewed", "thread_id":public, "receiver":receiver,
                    "token":token, "run_id":before.run_id, "index":index,
                    "action":action, "version":next.versions[index], "tasks":[],
                    "calls":dispatch.len(), "windows":answer_windows(&next.brief,&dispatch), "dispatch":dispatch
                }));
            }
            if !next.running() {
                db.save_brief(owner, &next, Some(&before.run_id))?;
                self.host.briefs.invalidate(owner);
                return Ok(state(Some(&next)));
            }
            next
        } else if matches!(kind, "brief.retry" | "brief.split") {
            if m.get("brief").is_some() {
                return Err(STALE.into());
            }
            let mut run = previous.ok_or(STALE)?;
            run.validate_live_docs()?;
            if kind == "brief.split" {
                // Only indexes into the immutable saved attempt may be supplied.
                let ids = m["indices"]
                    .as_array()
                    .filter(|v| (1..=run.items.len()).contains(&v.len()))
                    .ok_or(STALE)?
                    .iter()
                    .map(|v| {
                        v.as_u64()
                            .and_then(|i| usize::try_from(i).ok())
                            .ok_or(STALE)
                    })
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                run.retry_separately(&ids)?;
            } else {
                if m.get("indices").is_some() {
                    return Err(STALE.into());
                }
                run.retry()?;
            }
            verify_models(&run, &models)?;
            run
        } else {
            let brief: Brief =
                serde_json::from_value(m["brief"].clone()).map_err(|_| "请检查本次资料格式。")?;
            brief.validate()?;
            let run = Delivery::new(brief, receiver.clone(), fingerprint.clone());
            verify_models(&run, &models)?;
            let brief = &run.brief;
            let revision = brief
                .docs
                .iter()
                .any(|d| d.model.is_some())
                .then(|| db.host_config_revision())
                .transpose()?;
            let hash = digest(&(brief, revision))?;
            if let Some(token) = self.host.briefs.authorize(m, scope(hash))? {
                let dispatch = run.initial_plan();
                let calls = dispatch.len();
                return Ok(
                    json!({"type":"brief.previewed","thread_id":public,"receiver":receiver,"token":token,"tasks":brief.preview(),"cancelable":true,"calls":calls,"windows":answer_windows(brief,&dispatch),"dispatch":dispatch}),
                );
            }
            run
        };
        let endpoint = endpoint.ok_or(STALE)?;
        let width = run.width();
        let used: usize = self
            .host
            .briefs
            .active
            .values()
            .map(|f| f.run.width())
            .sum();
        if used + width > 6 {
            return Err(BUSY.into());
        }
        db.save_brief(owner, &run, old_id.as_deref())?;
        self.host.briefs.invalidate(owner);
        let flags = (0..run.items.len())
            .map(|_| Arc::new(AtomicBool::new(false)))
            .collect();
        self.host.briefs.active.insert(
            public.into(),
            Flight {
                owner,
                peer,
                endpoint,
                model: self.chosen.clone(),
                started: Instant::now(),
                prior_ms: run.elapsed_ms,
                flags,
                run,
            },
        );
        self.drive_brief(public, cx).map(|x| state(Some(&x)))
    }
    // Commit every completed part before scheduling a dependent check. The
    // callback must still own this exact attempt, even after cancel + retry.
    fn drive_brief(&mut self, public: &str, cx: &mut Context<Self>) -> Result<Delivery> {
        let mut flight = self.host.briefs.active.remove(public).ok_or(STALE)?;
        let db = self.local.as_ref().ok_or(STALE)?;
        flight.update_time();
        let deadline = flight.started + TIME;
        let valid = Instant::now() < deadline
            && self.host.active(flight.peer)
            && db.host_id(public, false) == Ok(flight.owner)
            && self.brief_receiver(flight.owner).is_ok_and(|(ep, fp, _)| {
                fp == flight.run.fingerprint && flight.endpoint.same_connection(&ep)
            });
        if !valid {
            flight.stop(None)
        } else if flight.run.brief.docs.iter().any(|d| d.model.is_some()) {
            let models = db
                .brief_models(&flight.endpoint, &flight.model)
                .unwrap_or_default();
            for i in 0..flight.run.items.len() {
                if flight.run.items[i].status.active()
                    && flight.run.brief.docs[i]
                        .model
                        .as_ref()
                        .is_some_and(|model| !models.contains(model))
                {
                    flight.stop(Some(i));
                    flight.run.items[i].error = MODEL_CHANGED.into();
                }
            }
        }
        let jobs = prepare_jobs(&mut flight);
        db.save_brief(flight.owner, &flight.run, Some(&flight.run.run_id))?;
        if !flight.run.running() {
            return Ok(flight.run.clone());
        }
        for job in jobs {
            let endpoint = flight.endpoint.clone();
            let model = flight.run.brief.docs[job.ids[0]]
                .model
                .clone()
                .unwrap_or_else(|| flight.model.clone());
            let thread = public.to_string();
            cx.spawn(async move |this, cx| {
                let before = Instant::now();
                let (job, result) = cx
                    .background_executor()
                    .spawn(async move {
                        let result = job.execute(endpoint, &model, deadline);
                        (job, result)
                    })
                    .await;
                let elapsed = before.elapsed().as_millis() as u64;
                let _ = this.update(cx, |s, cx| {
                    let Some(f) = s.host.briefs.active.get_mut(&thread) else {
                        return;
                    };
                    if f.run.run_id != job.id || job.flag.load(Ordering::Acquire) {
                        return;
                    }
                    complete(&mut f.run, &job, result, elapsed);
                    if let Err(reason) = s.drive_brief(&thread, cx) {
                        s.notice = reason;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        let frame = flight.run.clone();
        self.host.briefs.active.insert(public.into(), flight);
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn model_override_is_explicit_approved_and_scoped_to_one_material() {
        let mut brief: Brief = serde_json::from_value(json!({
            "goal":"列出时限", "mode":"direct", "review":"audit",
            "docs":[{"title":"甲","text":"三月"},
                    {"title":"乙","text":"四月","model":"fixture-light"}]
        }))
        .unwrap();
        assert!(brief.validate().is_err());
        let available = ["fixture-light".to_string()];
        for mode in ["serial", "parallel"] {
            brief.mode = mode.into();
            brief.validate().unwrap();
            let mut run = Delivery::new(brief.clone(), "默认".into(), "fp".into());
            assert!(verify_models(&run, &[]).is_err());
            verify_models(&run, &available).unwrap();
            let plan = run.initial_plan();
            assert_eq!(plan.len(), 6);
            for call in &plan {
                let selected = (call.ids == [1]).then_some("fixture-light");
                assert_eq!(call.model.as_deref(), selected);
            }
            assert!(!job_prompt(&run, &[1], Step::Answer).contains("fixture-light"));
            let mut switched = brief.clone();
            switched.docs[1].model = None;
            assert_ne!(digest(&switched).unwrap(), digest(&brief).unwrap());
            assert!(check_model_echo(&json!({}), &brief).is_err());
            assert!(check_model_echo(&json!({"models":["fixture-light",null]}), &brief).is_err());
            check_model_echo(&json!({"models":[null,"fixture-light"]}), &brief).unwrap();
            run.record_start(Step::Answer, &[1]);
            run.stop(None);
            run.items[0].status = Status::Done;
            let mut restored: Delivery = serde_json::from_value(json!(run)).unwrap();
            let frame = restored.frame();
            assert_eq!(frame["history"][0]["calls"][0]["model"], "fixture-light");
            assert_eq!(frame["retry_plan"], json!(&plan[3..]));
            restored.retry().unwrap();
            assert_eq!(restored.groups(), [vec![1]]);
            assert!(verify_models(&restored, &[]).is_err());
            restored.stop(None);
            let (changed, _, redo) = restored.revised(1, Some("五月")).unwrap();
            assert_eq!(json!(redo), json!(&plan[3..]));
            verify_models(&changed, &available).unwrap();
            let (withdrawn, _, _) = restored.revised(1, None).unwrap();
            assert!(withdrawn.brief.docs[1].model.is_none());
            verify_models(&withdrawn, &[]).unwrap();
            assert_eq!(
                withdrawn.frame()["history"][0]["calls"][0]["model"],
                "fixture-light"
            );
        }
    }

    #[::core::prelude::v1::test]
    fn estimate_includes_scoped_instructions_and_output_per_job() {
        let mut brief: Brief = serde_json::from_value(json!({
            "goal":"说明变更", "mode":"direct","review":"independent",
            "docs":[{"title":"甲","text":"三月"},{"title":"乙","text":"四月","claim":"四月"}]
        }))
        .unwrap();
        let estimate = |b: &Brief| {
            answer_windows(
                b,
                &Delivery::new(b.clone(), String::new(), String::new()).initial_plan(),
            )
        };
        let together = estimate(&brief);
        assert_eq!(together.len(), 1);
        assert_eq!(together[0]["output"], 1280);
        brief.mode = "serial".into();
        let each = estimate(&brief);
        assert_eq!(each.len(), 2);
        assert_eq!(each[0]["output"], 640);
        assert_eq!(
            each[0]["input"],
            crate::host::uploads::token_estimate(&brief.prompt(&[0], None))
        );
        brief.mode = "parallel".into();
        assert_eq!(each, estimate(&brief));
        brief.docs[1].text = "延期".repeat(3000);
        let enlarged = estimate(&brief);
        assert_eq!(each[0], enlarged[0]);
        assert!(enlarged[1]["input"].as_u64().unwrap() > 8192);
    }

    #[::core::prelude::v1::test]
    fn preview_is_one_use_bound_to_the_owner_and_cancelled_individually() {
        let mut sessions = Sessions::default();
        let scope = |owner, text: &str| Preview {
            peer: 42,
            owner,
            digest: digest(&("old-run", 1, text)).unwrap(),
            fingerprint: "local-only".into(),
            revision: Some(7),
        };
        let preview = |sessions: &mut Sessions, owner, text: &str| {
            let token = sessions
                .authorize(&json!({"type":"brief.preview"}), scope(owner, text))
                .unwrap()
                .unwrap();
            json!({"type":"brief.start","token":token})
        };
        let a = preview(&mut sessions, 1, "甲");
        let b = preview(&mut sessions, 1, "乙");
        let c = preview(&mut sessions, 2, "丙");
        let token = a["token"].as_str().unwrap();
        assert!(sessions.cancel(42, 2, token).is_err());
        assert!(sessions.cancel(43, 1, token).is_err());
        sessions.cancel(42, 1, token).unwrap();
        assert!(sessions.authorize(&a, scope(1, "甲")).is_err());
        assert!(sessions.authorize(&b, scope(1, "甲")).is_err());
        let mut wrong = scope(1, "乙");
        wrong.revision = Some(8);
        assert!(sessions.authorize(&b, wrong).is_err());
        let mut wrong = scope(1, "乙");
        wrong.fingerprint = "other-model".into();
        assert!(sessions.authorize(&b, wrong).is_err());
        assert!(sessions.authorize(&b, scope(1, "乙")).unwrap().is_none());
        assert!(sessions.authorize(&b, scope(1, "乙")).is_err());
        let old = preview(&mut sessions, 1, "旧窗口");
        sessions.invalidate(1);
        assert!(sessions.authorize(&old, scope(1, "旧窗口")).is_err());
        assert!(sessions.authorize(&c, scope(2, "丙")).unwrap().is_none());
        let d = preview(&mut sessions, 1, "断开");
        sessions.disconnect(42);
        assert!(sessions.authorize(&d, scope(1, "断开")).is_err());
    }

    #[::core::prelude::v1::test]
    fn revised_answer_drops_late_receipt_and_sends_only_the_new_source() {
        let brief: Brief = serde_json::from_value(json!({
            "mode":"parallel","review":"audit","goal":"保留期限",
            "docs":[{"title":"甲","text":"甲方秘密。"},
                    {"title":"乙","text":"旧期限三天。"}]
        }))
        .unwrap();
        let mut original = Delivery::new(brief, "本机".into(), "fp".into());
        let old_job = Job {
            id: original.run_id.clone(),
            ids: vec![1],
            step: Step::Answer,
            prompt: job_prompt(&original, &[1], Step::Answer),
            flag: Arc::new(AtomicBool::new(false)),
        };
        original.stop(None);
        let (mut next, _, calls) = original.revised(1, Some("新期限五天。")).unwrap();
        assert_eq!(
            json!(calls),
            json!([
                {"step":"answer","ids":[1]}, {"step":"evidence","ids":[1]},
                {"step":"audit","ids":[1]}
            ])
        );
        let prompt = job_prompt(&next, &[1], Step::Answer);
        assert!(prompt.contains("新期限五天。") && prompt.contains("@2.1"));
        assert!(!prompt.contains("甲方秘密") && !prompt.contains("旧期限"));
        next.items[1].status = Status::Answering;
        let before = next.frame();
        let reply = json!({"items":[{"source":2,"answer":"旧期限三天。","quote":"@2.1"}]});
        complete(&mut next, &old_job, Ok(reply.to_string()), 50);
        assert_eq!(before, next.frame());
    }

    #[::core::prelude::v1::test]
    fn claim_audit_seals_evidence_rejects_late_siblings_and_never_rewrites() {
        let brief: Brief = serde_json::from_value(json!({
            "mode":"direct","review":"audit","goal":"简答",
            "docs":[{"title":"甲","text":"导出确认仅在发起连接有效，45 秒后过期。"},
                    {"title":"乙","text":"需要手动同步。"}]
        }))
        .unwrap();
        assert_eq!(call_count(&brief), 5);
        let mut run = Delivery::new(brief, "本机".into(), "fp".into());
        let start = |run: &mut Delivery| {
            let ids = run.groups().remove(0);
            let step = step_for(run, ids[0]);
            let prompt = job_prompt(run, &ids, step);
            run.record_start(step, &ids);
            for &id in &ids {
                run.items[id].status = step.status();
            }
            Job {
                id: run.run_id.clone(),
                ids,
                step,
                prompt,
                flag: Arc::new(AtomicBool::new(false)),
            }
        };
        let answer = start(&mut run);
        let raw = json!({"items":[{"source":1,"answer":"连接45秒后过期。","quote":"@1.1"},
                         {"source":2,"answer":"手动同步。","quote":"@2.1"}]})
        .to_string();
        complete(&mut run, &answer, Ok(raw), 1);
        let extract = start(&mut run);
        assert_eq!(extract.step, Step::Evidence);
        assert_eq!(extract.ids, [0]);
        assert!(!extract.prompt.contains("连接45秒后过期") && !extract.prompt.contains("手动同步"));
        let sealed = json!({"source":1,"quotes":["@1.1"]}).to_string();
        complete(&mut run, &extract, Ok(sealed), 1);
        let first = start(&mut run);
        assert_eq!(first.step, Step::Audit);
        assert!(first.prompt.contains("连接45秒后过期"));
        assert!(!first.prompt.contains("手动同步"));
        complete(&mut run, &extract, Err("旧回执".into()), 1);
        assert_eq!(run.items[0].status, Status::Checking);
        run.stop(None);
        let saved = serde_json::to_string(&run).unwrap();
        run = serde_json::from_str(&saved).unwrap();
        run.retry().unwrap();
        let retry = start(&mut run);
        assert_eq!(first.prompt, retry.prompt);
        assert_ne!(first.id, retry.id);
        complete(&mut run, &first, Err("已停止".into()), 1);
        assert_eq!(run.items[0].status, Status::Checking);
        let verdict=json!({"source":1,"items":[{"id":1,"verdict":"contradicts","quote":"@1.1","reason":"限时的是导出确认。"}]}).to_string();
        complete(&mut run, &retry, Ok(verdict), 1);
        let item = &run.items[0];
        assert_eq!(item.answer.as_ref().unwrap().answer, "连接45秒后过期。");
        assert_eq!(item.audit.as_ref().unwrap()[0].verdict, "contradicts");
        assert_eq!(item.status, Status::Done);
        let f = run.frame();
        assert_eq!(
            f["history"][0]["calls"],
            json!([
                {"step":"answer","ids":[0,1],"outcome":"returned"},
                {"step":"evidence","ids":[0],"outcome":"returned"},
                {"step":"audit","ids":[0],"outcome":"unknown"}
            ])
        );
        assert_eq!(
            f["history"][1]["calls"],
            json!([{"step":"audit","ids":[0],"outcome":"returned"}])
        );
        assert_eq!(start(&mut run).ids, [1]);
        let mut brief = run.brief.clone();
        brief.review = "audit_self".into();
        assert_eq!(call_count(&brief), 3);
        brief.mode = "parallel".into();
        assert_eq!(call_count(&brief), 4);
        brief.review = "audit".into();
        assert_eq!(call_count(&brief), 6);
    }

    #[::core::prelude::v1::test]
    fn direct_partial_answers_and_checks_retry_only_unfinished_steps() {
        let brief = serde_json::from_value(json!({
            "mode":"direct","review":"self","goal":"查运输方式",
            "docs":[
                {"title":"甲","text":"铁路运输","claim":"火车"},
                {"title":"乙","text":"空中运输","claim":"飞机"},
                {"title":"丙","text":"公路运输","claim":"货车"}
            ]
        }))
        .unwrap();
        let mut run = Delivery::new(brief, "本机".into(), "fp".into());
        let reply = |run: &mut Delivery, ids: Vec<usize>, checking: bool, items: Value| {
            assert_eq!(run.groups(), std::slice::from_ref(&ids));
            for &i in &ids {
                assert_eq!(run.items[i].answer.is_some(), checking);
                run.items[i].status = if checking {
                    Status::Checking
                } else {
                    Status::Answering
                };
            }
            assert!(run.groups().is_empty());
            let job = Job {
                id: run.run_id.clone(),
                ids,
                step: if checking { Step::Check } else { Step::Answer },
                prompt: String::new(),
                flag: Arc::new(AtomicBool::new(false)),
            };
            complete(run, &job, Ok(json!({"items":items}).to_string()), 10);
        };
        reply(
            &mut run,
            vec![0, 1, 2],
            false,
            json!([
                {"source":3,"answer":"公路","quote":"公路运输"},
                {"source":1,"answer":"铁路","quote":"铁路运输"},
                {"source":2,"answer":"铁路","quote":"铁路运输"}
            ]),
        );
        assert_eq!(run.items[1].status, Status::Failed);
        assert!(run.items[1].answer.is_none());
        assert!(!run.items[1].error.is_empty());
        reply(
            &mut run,
            vec![0, 2],
            true,
            json!([
                {"source":1,"verdict":"supports","reason":"铁路","quote":"空中运输"},
                {"source":3,"verdict":"unknown","reason":"未写车型","quote":""}
            ]),
        );
        assert_eq!(run.items[0].status, Status::Failed);
        assert!(run.items[0].check.is_none());
        assert_eq!(run.items[0].answer.as_ref().unwrap().answer, "铁路");
        assert_eq!(run.items[2].status, Status::Done);
        assert_eq!(run.items[2].check.as_ref().unwrap().verdict, "unknown");
        run.retry().unwrap();
        reply(
            &mut run,
            vec![1],
            false,
            json!([
                {"source":2,"answer":"空运","quote":"空中运输"}
            ]),
        );
        reply(
            &mut run,
            vec![0, 1],
            true,
            json!([
                {"source":1,"verdict":"supports","reason":"铁路","quote":"铁路运输"},
                {"source":2,"verdict":"unknown","reason":"未写机型","quote":""}
            ]),
        );
        assert!(
            run.items
                .iter()
                .all(|i| i.status == Status::Done && i.error.is_empty())
        );
        assert_eq!(run.items[2].elapsed_ms, 20);
        assert_eq!(run.items[0].elapsed_ms, 30);
        assert_eq!(run.items[1].elapsed_ms, 30);
    }
}
