//! User-entered text, never implicit access to files, websites or chat history.
//! One approved batch per thread. Only the foreground event loop mutates state.
use super::*;
use crate::store::fleet::{
    brief_run::{Delivery, Status},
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
const TIME: Duration = Duration::from_secs(240);

struct Preview {
    token: String,
    owner: i64,
    started: Instant,
    digest: String,
    fingerprint: String,
    revision: Option<u64>,
}
fn digest(brief: &Brief) -> Result<String> {
    let bytes = serde_json::to_vec(brief).map_err(|_| STALE)?;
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
    previews: HashMap<u64, Preview>,
    active: HashMap<String, Flight>,
}
impl Sessions {
    pub(in crate::host) fn busy(&self, id: &str) -> bool {
        self.active.contains_key(id)
    }
    pub(in crate::host) fn disconnect(&mut self, peer: u64) {
        self.previews.remove(&peer);
        // Drop cancels all in-flight HTTP. The next read marks only unfinished
        // rows stopped. A disconnected peer can never schedule a second step.
        self.active.retain(|_, f| f.peer != peer);
    }
}

struct Job {
    id: String,
    ids: Vec<usize>,
    checking: bool,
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
        let limit = (self.ids.len() * 640) as u64;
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
        let checking = f.run.items[ids[0]].answer.is_some();
        let prior = ids
            .iter()
            .filter_map(|&i| f.run.items[i].answer.clone())
            .collect::<Vec<_>>();
        let prompt = f
            .run
            .brief
            .prompt(&ids, checking.then_some(prior.as_slice()));
        for &i in &ids {
            f.run.items[i].status = if checking {
                Status::Checking
            } else {
                Status::Answering
            };
        }
        jobs.push(Job {
            id: f.run.run_id.clone(),
            flag: f.flags[ids[0]].clone(),
            ids,
            checking,
            prompt,
        });
    }
    jobs
}

fn complete(run: &mut Delivery, job: &Job, result: Result<String>, elapsed: u64) {
    let ids = &job.ids;
    let phase = if job.checking {
        Status::Checking
    } else {
        Status::Answering
    };
    if run.run_id != job.id || ids.iter().any(|&i| run.items[i].status != phase) {
        return;
    }
    let parsed = result.and_then(|raw| {
        let mut statuses = Vec::with_capacity(ids.len());
        if job.checking {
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
                    if run.brief.docs[i].claim.trim().is_empty() {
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
        let state = |run: Option<&Delivery>| json!({"type":"brief.state","thread_id":public,"run":run.map(Delivery::frame)});
        let mut previous = db.read_brief(owner)?;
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
        if matches!(kind, "brief.stop" | "brief.retry" | "brief.clear") {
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
                                (*i as usize) < run.items.len() && run.brief.mode != "direct"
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
                return Ok(state(None));
            }
        } else if previous.is_some() {
            return Err("本对话已有一份交付，请先查看或清除。".into());
        }
        if !self.host.template_idle(public) || db.ticket_for(owner).is_some() {
            return Err(BUSY.into());
        }
        let (endpoint, fingerprint, receiver) = self.brief_receiver(owner)?;
        let old_id = previous.as_ref().map(|r| r.run_id.clone());
        let run = if kind == "brief.retry" {
            let mut run = previous.ok_or(STALE)?;
            if fingerprint != run.fingerprint {
                return Err("本机模型已更换，请恢复原接收方或重新预览材料。".into());
            }
            run.brief.validate()?;
            run.retry()?;
            run
        } else {
            let brief: Brief =
                serde_json::from_value(m["brief"].clone()).map_err(|_| "请检查本次资料格式。")?;
            brief.validate()?;
            let hash = digest(&brief)?;
            let revision = self.host.browser.revision(public);
            if kind == "brief.preview" {
                let token = uuid::Uuid::new_v4().to_string();
                let checks = brief
                    .docs
                    .iter()
                    .filter(|d| !d.claim.trim().is_empty())
                    .count();
                let calls = if brief.mode == "direct" {
                    1 + usize::from(checks > 0)
                } else {
                    brief.docs.len() + checks
                };
                let frame = json!({"type":"brief.previewed","thread_id":public,"receiver":receiver,"token":token,"tasks":brief.preview(),"calls":calls});
                self.host.briefs.previews.insert(
                    peer,
                    Preview {
                        token,
                        owner,
                        started: Instant::now(),
                        digest: hash,
                        fingerprint,
                        revision,
                    },
                );
                return Ok(frame);
            }
            let preview = self.host.briefs.previews.remove(&peer).ok_or(STALE)?;
            if kind != "brief.start"
                || preview.owner != owner
                || preview.token != label(m, "token", 64)?
                || preview.fingerprint != fingerprint
                || preview.digest != hash
                || preview.revision != revision
                || preview.started.elapsed() > Duration::from_secs(600)
            {
                return Err(STALE.into());
            }
            Delivery::new(brief, receiver, fingerprint)
        };
        let width = if run.brief.mode == "parallel" {
            run.items.len()
        } else {
            1
        };
        let used: usize = self
            .host
            .briefs
            .active
            .values()
            .map(|f| {
                if f.run.brief.mode == "parallel" {
                    f.run.items.len()
                } else {
                    1
                }
            })
            .sum();
        if used + width > 6 {
            return Err(BUSY.into());
        }
        db.save_brief(owner, &run, old_id.as_deref())?;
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
        }
        let jobs = prepare_jobs(&mut flight);
        db.save_brief(flight.owner, &flight.run, Some(&flight.run.run_id))?;
        if !flight.run.running() {
            return Ok(flight.run.clone());
        }
        for job in jobs {
            let endpoint = flight.endpoint.clone();
            let model = flight.model.clone();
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
            assert_eq!(run.groups(), [ids.clone()]);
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
                checking,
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
