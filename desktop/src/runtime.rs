//! Native background work is owned by the independent workspace. No localhost
//! RPC endpoint, inherited Companion session, shell, or implicit retries.
use crate::store::revision::matches_revision;
use crate::transcription;
use crate::{
    Event, Result, Store,
    planner::Plan,
    store::jobs::{Job, Kind, Service},
};
#[cfg(target_os = "macos")]
use crate::{
    browser::{Action, Browser, Snapshot},
    library::Library,
    meeting::{self, Source},
};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
mod model;
pub use model::{LANGUAGES, Model};
#[cfg(target_os = "macos")]
pub use model::{Proposal, ReviewAction, ReviewTask};
pub(crate) use model::{json_body, verified_notes};

/// A private, immutable copy of exactly the transcript reviewed for release.
/// A changed file or a new approval session must never substitute its content.
#[cfg(target_os = "macos")]
pub struct MinutesSource {
    text: zeroize::Zeroizing<String>,
    pub count: usize,
}

#[cfg(target_os = "macos")]
impl MinutesSource {
    pub fn read(path: &Path) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let file = read_private(path)?;
        let info = file.metadata().map_err(|_| "无法读取转写属性")?;
        if info.nlink() != 1 || info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0
        {
            return Err("转写文件权限异常，请先检查。".into());
        }
        const LIMIT: u64 = 2 * 1024 * 1024;
        let mut text = zeroize::Zeroizing::new(String::new());
        file.take(LIMIT + 1)
            .read_to_string(&mut text)
            .map_err(|_| "无法读取转写内容")?;
        if text.len() as u64 > LIMIT || text.len() as u64 != info.len() {
            return Err("转写文本已变化或超出 2 MiB".into());
        }
        let count = model::sections(&text)?.len();
        Ok(Self { text, count })
    }
}

pub enum Request {
    Execute(Box<crate::execution::Prepared>),
    Plan(String, Option<Model>),
    Draft(u64, u64, Model),
    /// Same worker as Draft. Check the exact payload approved before the delay.
    ScheduledDraft(u64, u64, Model, crate::store::schedules::Batch),
    #[cfg(target_os = "macos")]
    Folder(PathBuf),
    #[cfg(target_os = "macos")]
    LegacyFolder(PathBuf),
    #[cfg(target_os = "macos")]
    Record(Source, Option<meeting::Live>),
    Import(PathBuf),
    Transcribe(u64, PathBuf),
    #[cfg(target_os = "macos")]
    Minutes(u64, Model, MinutesSource),
    #[cfg(target_os = "macos")]
    Review(Model, ReviewTask),
    #[cfg(target_os = "macos")]
    Open(String),
    #[cfg(target_os = "macos")]
    Operate(Action),
    #[cfg(target_os = "macos")]
    Suggest(String, Model),
    #[cfg(target_os = "macos")]
    Close,
}
impl Request {
    pub(crate) fn spec(&self) -> Result<(Kind, Option<u64>, &str)> {
        Ok(match self {
            Self::Execute(invocation) => {
                use crate::execution::Mode;
                (
                    match invocation.mode {
                        Mode::Terminal => Kind::Terminal,
                        Mode::Agent => Kind::Agent,
                        _ => Kind::Mcp,
                    },
                    None,
                    "",
                )
            }
            Self::Draft(id, ..) | Self::ScheduledDraft(id, ..) => (Kind::Draft, Some(*id), ""),
            Self::Plan(goal, _) => {
                if goal.trim().is_empty() || goal.chars().count() > 4096 {
                    return Err("请写下任务目标，最多 4096 字".into());
                }
                (Kind::Plan, None, "")
            }
            #[cfg(target_os = "macos")]
            Self::LegacyFolder(_) | Self::Folder(_) => (Kind::Folder, None, ""),
            #[cfg(target_os = "macos")]
            Self::Record(s, _) => (
                match s {
                    Source::Microphone => Kind::Microphone,
                    Source::Screen => Kind::Screen,
                    Source::ScreenAndMic => Kind::ScreenAndMic,
                },
                None,
                s.extension(),
            ),
            Self::Import(path) => (
                Kind::Import,
                None,
                match path
                    .extension()
                    .and_then(|v| v.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "wav" => "wav",
                    #[cfg(target_os = "macos")]
                    "m4a" => "m4a",
                    #[cfg(target_os = "macos")]
                    "mp4" => "mp4",
                    "webm"
                        if path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .is_none_or(|name| {
                                let name = name.to_ascii_lowercase();
                                name == "partial.webm" || name.ends_with(".partial.webm")
                            }) =>
                    {
                        return Err("未完整录制的 WebM 仅可从旧版归档，不可自动转写。".into());
                    }
                    "webm" => "webm",
                    #[cfg(not(target_os = "macos"))]
                    _ => return Err("请选择 WAV 录音或带 Opus 音轨的 WebM 文件。".into()),
                    #[cfg(target_os = "macos")]
                    _ => return Err("请选择 WAV、M4A、MP4 或 WebM 文件".into()),
                },
            ),
            Self::Transcribe(id, _) => (Kind::Transcribe, Some(*id), "txt"),
            #[cfg(target_os = "macos")]
            Self::Minutes(id, ..) => (Kind::Minutes, Some(*id), "md"),
            #[cfg(target_os = "macos")]
            Self::Review(_, task) => {
                task.description()?;
                (task.kind(), Some(task.doc.job.id), "md")
            }
            #[cfg(target_os = "macos")]
            Self::Open(_) => (Kind::Open, None, ""),
            #[cfg(target_os = "macos")]
            Self::Operate(a) => (
                match a {
                    Action::Navigate(_) => Kind::Navigate,
                    Action::Back => Kind::Back,
                    Action::Click(_) => Kind::Click,
                    Action::Read => Kind::Read,
                    Action::Fill(_, _) => Kind::Fill,
                },
                None,
                "",
            ),
            #[cfg(target_os = "macos")]
            Self::Suggest(_, _) => (Kind::Suggest, None, ""),
            #[cfg(target_os = "macos")]
            Self::Close => (Kind::Close, None, ""),
        })
    }
}

pub struct Running {
    pub id: u64,
    pub kind: Kind,
    pub ready: Option<Instant>,
    stop: Arc<AtomicBool>,
    uses_model: bool,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Running {
    pub(crate) fn cancel_token(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }
    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    pub fn recording(&self) -> bool {
        matches!(
            self.kind,
            Kind::Microphone | Kind::Screen | Kind::ScreenAndMic
        )
    }
}

pub enum Update {
    Step {
        run: u64,
        plan: u64,
        revision: u64,
        index: usize,
        text: String,
        ack: std::sync::mpsc::Sender<Result<()>>,
    },
    #[cfg(target_os = "macos")]
    Ready(u64),
    Finished {
        id: u64,
        #[cfg(target_os = "macos")]
        browser: Option<Box<Browser>>,
        result: Result<Output>,
    },
}
pub enum Output {
    Drafted,
    Text(String),
    Plan(Plan),
    #[cfg(target_os = "macos")]
    Files(Arc<Library>),
    Stored,
    #[cfg(target_os = "macos")]
    Review(Box<crate::store::speakers::PendingResponse>),
    #[cfg(target_os = "macos")]
    Page(Snapshot),
    #[cfg(target_os = "macos")]
    Advice(Proposal),
    #[cfg(target_os = "macos")]
    Closed,
}

#[derive(Default)]
pub struct Runtime {
    runs: Vec<Running>,
    retiring: Arc<AtomicBool>,
    #[cfg(target_os = "macos")]
    browser: Option<Box<Browser>>,
    #[cfg(target_os = "macos")]
    pub snapshot: Option<Snapshot>,
    #[cfg(target_os = "macos")]
    pub advice: Option<Proposal>,
    #[cfg(target_os = "macos")]
    pub web_status: String,
    pub media_status: String,
    #[cfg(target_os = "macos")]
    pub library: Option<Arc<Library>>,
    #[cfg(target_os = "macos")]
    pub file_status: String,
    pub plan_status: String,
    pub tool_status: String,
    pub tool_output: Option<String>,
    pub tool_output_job: Option<u64>,
}

impl Runtime {
    pub fn running(&self) -> &[Running] {
        &self.runs
    }
    pub fn busy(&self, service: Service) -> bool {
        self.runs.iter().any(|j| j.kind.service() == service)
    }
    #[cfg(target_os = "macos")]
    pub fn connected(&self) -> bool {
        self.browser.is_some()
    }
    /// Last resort if we cannot journal or spawn a Close job on exit.
    #[cfg(target_os = "macos")]
    pub fn release_browser(&mut self) {
        self.snapshot = None;
        self.advice = None;
        self.browser = None;
    }
    #[cfg(target_os = "macos")]
    pub fn recording(&self) -> Option<&Running> {
        self.runs.iter().find(|j| j.recording())
    }
    pub fn stop(&self, id: u64) {
        if let Some(run) = self.runs.iter().find(|r| matches_revision(r.id, id)) {
            run.stop.store(true, Ordering::Release)
        }
    }
    pub fn stop_model_jobs(&self) {
        for run in self.runs.iter().filter(|r| r.uses_model) {
            run.stop.store(true, Ordering::Release)
        }
    }
    pub fn stop_all(&self) {
        for run in &self.runs {
            run.stop.store(true, Ordering::Release)
        }
    }
    pub fn submit(
        &mut self,
        db: &Store,
        tx: &async_channel::Sender<Event>,
        request: Request,
    ) -> Result<()> {
        let (kind, parent, ext) = request.spec()?;
        let uses_model = match &request {
            Request::Plan(_, model) => model.is_some(),
            Request::Draft(..) | Request::ScheduledDraft(..) => true,
            #[cfg(target_os = "macos")]
            Request::Minutes(..) | Request::Suggest(..) | Request::Review(..) => true,
            _ => false,
        };
        if self.busy(kind.service()) {
            return Err("请等待正在执行的任务结束".into());
        }
        #[cfg(target_os = "macos")]
        {
            if matches!(request, Request::Open(_)) && self.connected() {
                return Err("请先关闭已有的浏览器".into());
            }
            if matches!(
                request,
                Request::Operate(_) | Request::Close | Request::Suggest(..)
            ) && !self.connected()
            {
                return Err("请先打开浏览器".into());
            }
            if let Request::Suggest(goal, _) = &request
                && (goal.trim().is_empty() || goal.len() > 8192 || self.snapshot.is_none())
            {
                return Err("请先读取网页并填写任务目标（不超过 8 KB）".into());
            }
        }
        let batch =
            if let Request::Draft(id, rev, _) | Request::ScheduledDraft(id, rev, ..) = &request {
                let saved = db
                    .plan(Some(*id))?
                    .filter(|p| p.revision == *rev)
                    .ok_or("任务清单已变化，请重新核对。")?;
                let batch = saved.draft_batch()?;
                if let Request::ScheduledDraft(_, _, _, approved) = &request
                    && approved != &batch
                {
                    return Err("预约内容已变化，请重新核对。".into());
                }
                Some(batch)
            } else {
                None
            };
        if kind.service() == Service::Goals {
            self.plan_status.clear();
        }
        if kind.meeting() {
            self.media_status.clear();
        }
        let (directory, source) = {
            let directory = if kind.meeting() {
                Some(db.meeting_dir()?)
            } else {
                None
            };
            let source = if let (Some(id), Some(dir)) = (parent, &directory) {
                let source = db.job(id)?;
                if kind == Kind::Transcribe && !source.can_transcribe() {
                    return Err("录音未确认保存、仅归档或此平台不支持该格式。".into());
                }
                Some(source.existing(dir)?)
            } else {
                None
            };
            (directory, source)
        };
        #[cfg(target_os = "macos")]
        let review_archive = kind
            .review_result()
            .then(|| db.archive_handle())
            .transpose()?;
        let job = db.start_job(kind, parent, ext)?;
        let id = job.id;
        if kind.service() == Service::Tools {
            self.tool_output = None;
            self.tool_output_job = None;
            self.tool_status.clear();
        }
        #[cfg(target_os = "macos")]
        let (mut browser, page) = {
            let browser = if matches!(kind.service(), Service::Tools | Service::Goals) {
                None
            } else if kind == Kind::Folder {
                self.file_status.clear();
                self.library = None;
                None
            } else if kind.meeting() {
                None
            } else {
                self.advice = None;
                self.web_status.clear();
                if kind == Kind::Suggest {
                    // The model needs only a frozen page. Keep live Chrome owned here.
                    None
                } else {
                    self.snapshot = None;
                    self.browser.take()
                }
            };
            let page = if kind == Kind::Suggest {
                self.snapshot.clone()
            } else {
                None
            };

            (browser, page)
        };
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let tx = tx.clone();
        let retiring = self.retiring.clone();
        let spawn = std::thread::Builder::new()
            .name(format!("native-{id}"))
            .spawn(move || {
                // A dropped or saturated GPUI channel must not keep workers alive.
                let publish = |mut update: Event| -> Result<()> {
                    while !retiring.load(Ordering::Acquire) {
                        match tx.try_send(update) {
                            Ok(()) => return Ok(()),
                            Err(async_channel::TrySendError::Closed(_)) => break,
                            Err(async_channel::TrySendError::Full(evt)) => {
                                update = evt;
                                std::thread::sleep(std::time::Duration::from_millis(8));
                            }
                        }
                    }
                    Err("工作区已关闭".into())
                };
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Output> {
                        if signal.load(Ordering::Acquire) {
                            return Err("启动前已取消".into());
                        }
                        match request {
                            #[cfg(target_os = "macos")]
                            Request::Open(url) => {
                                let (session, snapshot) = Browser::open(url.trim(), &signal)?;
                                browser = Some(Box::new(session));
                                #[cfg(target_os = "macos")]
                                Ok(Output::Page(snapshot))
                            }
                            #[cfg(target_os = "macos")]
                            Request::Operate(action) => {
                                let session = browser.as_mut().ok_or("请重新打开浏览器")?;
                                session.execute(action, &signal).map(Output::Page)
                            }
                            Request::Execute(invocation) => {
                                invocation.execute(&signal).map(Output::Text)
                            }
                            Request::Draft(plan, revision, model)
                            | Request::ScheduledDraft(plan, revision, model, _) => {
                                let (goal, steps) = batch.ok_or("未找到任务清单")?;
                                for (index, step) in steps {
                                    if signal.load(Ordering::Acquire) {
                                        return Err("已停止".into());
                                    }
                                    let text = model.draft(&goal, &step, signal.clone())?;
                                    let (ack, wait) = std::sync::mpsc::channel();
                                    publish(Event::Work(Box::new(Update::Step {
                                        run: id,
                                        plan,
                                        revision,
                                        index,
                                        text,
                                        ack,
                                    })))
                                    .map_err(|_| "工作区已关闭")?;
                                    // Start the next chargeable call only after durable storage.
                                    let began = Instant::now();
                                    loop {
                                        if signal.load(Ordering::Acquire) {
                                            return Err("已停止".into());
                                        }
                                        match wait
                                            .recv_timeout(std::time::Duration::from_millis(40))
                                        {
                                            Ok(r) => {
                                                r?;
                                                break;
                                            }
                                            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                                                if began.elapsed().as_secs() < 10 =>
                                            {
                                                continue;
                                            }
                                            _ => return Err("草稿保存回执中断，请核对。".into()),
                                        }
                                    }
                                }
                                Ok(Output::Drafted)
                            }
                            Request::Plan(goal, model) => {
                                let plan = if let Some(model) = model {
                                    model.plan(&goal, signal.clone())?
                                } else {
                                    let items = goal
                                        .lines()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .collect::<Vec<_>>();
                                    Plan::new(
                                        &goal,
                                        &serde_json::json!({"steps":items}).to_string(),
                                    )?
                                };
                                Ok(Output::Plan(plan))
                            }
                            #[cfg(target_os = "macos")]
                            Request::LegacyFolder(path) => Library::open_legacy(&path, &signal)
                                .map(|lib| Output::Files(Arc::new(lib))),
                            #[cfg(target_os = "macos")]
                            Request::Folder(path) => Library::open(&path, &signal)
                                .map(|lib| Output::Files(Arc::new(lib))),
                            #[cfg(target_os = "macos")]
                            Request::Close => {
                                drop(browser.take());
                                #[cfg(target_os = "macos")]
                                Ok(Output::Closed)
                            }
                            #[cfg(target_os = "macos")]
                            Request::Review(model, task) => {
                                let archive = review_archive.ok_or("未找到会议档案")?;
                                let result = archive.respond(&task.doc, job, &signal, || {
                                    task.generate(&model, signal.clone())
                                })?;
                                Ok(Output::Review(Box::new(result)))
                            }
                            #[cfg(target_os = "macos")]
                            Request::Suggest(goal, model) => {
                                let page = page.as_ref().ok_or("页面已失效")?;
                                model
                                    .suggest(&goal, page, signal.clone())
                                    .map(Output::Advice)
                            }
                            task => {
                                let destination =
                                    job.path(directory.as_deref().ok_or("未找到会议目录")?)?;
                                save(task, source, &destination, signal.clone(), || {
                                    #[cfg(target_os = "macos")]
                                    let _ = publish(Event::Work(Box::new(Update::Ready(id))));
                                })?;
                                Ok(Output::Stored)
                            }
                        }
                    }))
                    .unwrap_or_else(|_| Err("本机任务异常中断，请核对结果".into()));
                #[cfg(target_os = "macos")]
                if signal.load(Ordering::Acquire) || browser.as_mut().is_some_and(|b| !b.is_alive())
                {
                    drop(browser.take());
                }
                let _ = publish(Event::Work(Box::new(Update::Finished {
                    id,
                    #[cfg(target_os = "macos")]
                    browser,
                    result,
                })));
            });
        let Ok(worker) = spawn else {
            let detail = "无法启动本机工作线程";
            #[cfg(target_os = "macos")]
            if matches!(kind.service(), Service::Web) && kind != Kind::Suggest {
                self.release_browser();
                self.web_status = "临时浏览器已关闭，请重新打开".into();
            }
            db.finish_job(id, "error", detail)?;
            return Err(detail.into());
        };
        self.runs.push(Running {
            uses_model,
            worker: Some(worker),
            id,
            kind,
            ready: None,
            stop,
        });
        Ok(())
    }

    pub fn apply(&mut self, db: &Store, update: Update) -> Result<Option<Job>> {
        #[cfg(target_os = "macos")]
        let session;
        let (id, result) = match update {
            Update::Step {
                run,
                plan,
                revision,
                index,
                text,
                ack,
            } => {
                let active = self
                    .runs
                    .iter()
                    .any(|r| matches_revision(r.id, run) && r.kind == Kind::Draft && !r.stopping());
                let result = if active {
                    db.save_step(run, plan, revision, index, &text)
                } else {
                    Err("已停止".into())
                };
                if result.is_ok() {
                    self.plan_status = format!("第 {} 步草稿已保存", index + 1)
                }
                let _ = ack.send(result);
                return Ok(None);
            }
            #[cfg(target_os = "macos")]
            Update::Ready(id) => {
                if let Some(r) = self
                    .runs
                    .iter_mut()
                    .find(|r| matches_revision(r.id, id) && r.recording() && r.ready.is_none())
                {
                    r.ready = Some(Instant::now());
                }
                return Ok(None);
            }
            Update::Finished {
                id,
                #[cfg(target_os = "macos")]
                browser,
                result,
            } => {
                #[cfg(target_os = "macos")]
                {
                    session = browser;
                }
                (id, result)
            }
        };
        let Some(i) = self
            .runs
            .iter()
            .position(|run| matches_revision(run.id, id))
        else {
            return Ok(None);
        };
        let mut run = self.runs.swap_remove(i);
        // Finished is the worker's final send. It never waits for GPUI after it.
        if let Some(worker) = run.worker.take() {
            let _ = worker.join();
        }
        #[cfg(target_os = "macos")]
        if run.kind == Kind::Suggest && self.browser.as_mut().is_some_and(|b| !b.is_alive()) {
            self.browser = None;
            self.snapshot = None;
        }
        let media = run.kind.meeting();
        let cancelled = run.stopping();
        #[cfg(target_os = "macos")]
        let result = match result {
            Ok(Output::Review(staged)) if !cancelled => {
                match staged.publish(db, id, run.kind, &run.stop) {
                    Ok(job) => {
                        self.media_status =
                            format!("{} #{} 已保存，可在会议档案中核对。", job.kind.label(), id);
                        return Ok(Some(job));
                    }
                    Err(e) => Err(e),
                }
            }
            Ok(_) if run.kind.review_result() => Err("本次答复未保存。".to_owned()),
            Ok(Output::Review(_)) => Err("会议任务不匹配。".to_owned()),
            other => other,
        };
        let (state, detail) = match &result {
            _ if cancelled && run.kind.service() == Service::Tools => {
                ("stopped", "已停止。程序或服务可能已产生外部更改，请核对。")
            }
            Err(_) if run.kind.service() == Service::Tools => {
                ("error", "程序或服务运行失败，请核对实际结果")
            }
            Ok(Output::Text(_)) => ("done", "程序或服务已返回，请核对实际结果"),
            Ok(Output::Stored) => ("done", "文件已保存"),
            #[cfg(target_os = "macos")]
            Ok(Output::Review(_)) => ("error", "未经核对的答复未保存。"),
            _ if cancelled && run.kind == Kind::Draft => {
                ("stopped", "已停止，已保存的草稿可继续核对")
            }
            Ok(Output::Drafted) => ("done", "已保存文字草稿，请逐项核对"),
            _ if cancelled && run.kind == Kind::Plan => ("stopped", "已停止生成计划"),
            Ok(Output::Plan(_)) => ("done", "计划已保存，请逐项复核"),
            _ if cancelled && run.kind == Kind::Folder => ("stopped", "已取消读取工作目录"),
            #[cfg(target_os = "macos")]
            Ok(Output::Files(_)) => ("done", "本次目录快照仅保存在内存中"),
            _ if cancelled && run.kind == Kind::Suggest => {
                ("stopped", "已停止页面分析，未执行网页操作")
            }
            _ if cancelled && !media => ("stopped", "已停止。网页操作可能已生效，请核对。"),
            #[cfg(target_os = "macos")]
            Ok(Output::Advice(_)) if !self.connected() => ("error", "临时浏览器已退出，请重新打开"),
            #[cfg(target_os = "macos")]
            Ok(Output::Page(_)) if session.is_none() => ("error", "临时浏览器已退出，请重新打开"),
            #[cfg(target_os = "macos")]
            Ok(Output::Advice(_)) => ("done", "建议已生成，未执行操作"),
            #[cfg(target_os = "macos")]
            Ok(Output::Page(_)) => ("done", "网页已更新，请核对页面结果"),
            #[cfg(target_os = "macos")]
            Ok(Output::Closed) => ("done", "临时浏览器已关闭"),
            #[cfg(target_os = "macos")]
            Err(_) if cancelled && run.kind.review_result() => {
                ("stopped", "已停止，未保存结果。已发送的文字无法撤回。")
            }
            #[cfg(target_os = "macos")]
            Err(_) if cancelled && run.kind == Kind::Minutes => {
                ("stopped", "纪要已停止，发送过的转写无法撤回。")
            }
            #[cfg(target_os = "macos")]
            Err(e)
                if cancelled
                    && (!run.recording()
                        || (run.ready.is_none() && e == crate::meeting::CANCELLED)) =>
            {
                ("stopped", "已停止会议处理")
            }
            #[cfg(not(target_os = "macos"))]
            Err(_) if cancelled && media => ("stopped", "已停止会议处理"),
            // Never copy worker errors (potentially derived from private data)
            // into the persisted job journal. Keep diagnostics in this session.
            Err(_) => (
                "error",
                match run.kind {
                    Kind::Transcribe => "Whisper 本机转写失败",
                    Kind::Minutes => "整理纪要失败",
                    Kind::Translation => "段落翻译失败",
                    Kind::MeetingAnswer => "会议问答失败",
                    Kind::Folder => "读取目录失败",
                    Kind::Plan | Kind::Draft => "文字任务失败",
                    _ if media => "会议处理失败，请核对文件",
                    _ => "网页操作失败，请核对页面结果",
                },
            ),
        };
        if state == "done"
            && let Ok(Output::Plan(plan)) = &result
        {
            if let Err(e) = db.publish_plan(id, plan) {
                db.finish_job(id, "error", "计划未保存")?;
                return Err(e);
            }
        } else if !db.finish_job(id, state, detail)? {
            return Err("任务记录已变化，请核对文件".into());
        }
        let status = match &result {
            Err(e) if state == "error" => e.as_str(),
            _ => detail,
        }
        .to_owned();
        if run.kind.service() == Service::Goals {
            self.plan_status = status;
        } else if media {
            self.media_status = status;
        } else if run.kind.service() == Service::Tools {
            self.tool_status = status;
            if !cancelled && let Ok(Output::Text(text)) = result {
                self.tool_output = Some(text);
                self.tool_output_job = Some(run.id);
            }
        } else {
            #[cfg(target_os = "macos")]
            {
                if run.kind == Kind::Folder {
                    self.file_status = status;
                    if state == "done"
                        && let Ok(Output::Files(lib)) = result
                    {
                        self.library = Some(lib)
                    }
                } else {
                    self.web_status = status;
                    if !cancelled && run.kind != Kind::Suggest {
                        self.browser = session
                    }
                    if !self.connected() {
                        self.snapshot = None
                    }
                    if state == "done" {
                        match result {
                            Ok(Output::Advice(advice)) => self.advice = Some(advice),
                            Ok(Output::Page(page)) => self.snapshot = Some(page),
                            _ => {}
                        }
                    }
                }
            }
        }
        db.job(id).map(Some)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.retiring.store(true, Ordering::Release);
        self.stop_all();
        // Normal close drains all events. Bound the exceptional shutdown path
        // (e.g. host termination during a system picker) across all workers.
        let began = Instant::now();
        while began.elapsed().as_secs() < 3
            && self
                .runs
                .iter()
                .any(|r| r.worker.as_ref().is_some_and(|h| !h.is_finished()))
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for run in &mut self.runs {
            if let Some(worker) = run.worker.take()
                && worker.is_finished()
            {
                let _ = worker.join();
            }
        }
    }
}

fn save(
    task: Request,
    source: Option<PathBuf>,
    out: &Path,
    stop: Arc<AtomicBool>,
    _ready: impl FnOnce(),
) -> Result<()> {
    let source = || source.as_deref().ok_or("未找到原始文件".to_owned());
    match task {
        #[cfg(target_os = "macos")]
        Request::Record(s, live) => meeting::record_live(s, out, stop, _ready, live)?,
        Request::Import(input) => crate::store::migrate::publish_private(
            out,
            &stop,
            |file| copy_media(&input, file, &stop),
            |staged| {
                if staged.extension().is_some_and(|ext| ext == "webm") {
                    return transcription::validate_webm(staged, &stop);
                }
                let mut samples = 0usize;
                transcription::decode(staged, &stop, |_, pcm| {
                    samples += pcm.len();
                    Ok(())
                })?;
                if samples == 0 {
                    return Err("无法读取录音音轨。".into());
                }
                Ok(())
            },
        )?,
        Request::Transcribe(_, model) => {
            let text = transcription::transcribe(source()?, &model, stop.clone())?;
            write_text(out, &text, &stop)?;
        }
        #[cfg(target_os = "macos")]
        Request::Minutes(_, model, approved) => {
            if MinutesSource::read(source()?)?.text != approved.text {
                return Err("转写内容已变化，请重新核对。".into());
            }
            let summary = model.minutes(&approved.text, stop.clone())?;
            write_text(out, &summary, &stop)?;
        }
        _ => return Err("无效的会议任务".into()),
    }
    if !out
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0)
    {
        return Err("文件保存未确认".into());
    }
    Ok(())
}

fn write_text(out: &Path, text: &str, stop: &AtomicBool) -> Result<()> {
    if text.trim().is_empty() {
        return Err("没有可保存的内容".into());
    }
    crate::store::migrate::publish_private(
        out,
        stop,
        |f| {
            f.write_all(text.as_bytes())
                .map_err(|_| "保存文本失败".into())
        },
        |_| Ok(()),
    )
}

#[cfg(target_os = "macos")]
fn read_private(path: &Path) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "无法读取所选文件")?;
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err("请选择本机普通文件".into());
    }
    Ok(f)
}

fn copy_media(path: &Path, out: &mut File, stop: &AtomicBool) -> Result<()> {
    use std::io::Seek;
    #[cfg(target_os = "macos")]
    let mut file = read_private(path)?;
    #[cfg(not(target_os = "macos"))]
    let mut file = crate::library::directory::selected(path, false)
        .map_err(|_| "请选择本机磁盘上的普通文件，不支持链接或网络位置")?;
    let info = file.metadata().map_err(|_| "无法读取文件信息")?;
    const MAX: u64 = 32 * 1024 * 1024 * 1024;
    if info.len() > MAX {
        return Err("请使用小于 32 GB 的媒体文件".into());
    }
    let mut header = [0u8; 12];
    file.read_exact(&mut header).map_err(|_| "媒体文件不完整")?;
    let wav = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
    if !(if wav {
        &header[..4] == b"RIFF" && &header[8..] == b"WAVE"
    } else if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("webm"))
    {
        header[..4] == [0x1a, 0x45, 0xdf, 0xa3]
    } else {
        &header[4..8] == b"ftyp"
    }) {
        return Err("文件内容与所选音视频格式不符".into());
    }
    file.rewind().map_err(|_| "无法读取媒体文件")?;
    let mut buf = vec![0u8; 128 * 1024];
    let mut copied = 0;
    loop {
        if stop.load(Ordering::Acquire) {
            return Err("已取消导入".into());
        }
        let n = file.read(&mut buf).map_err(|_| "读取媒体失败")?;
        if n == 0 {
            break;
        }
        copied += n as u64;
        if copied > info.len() {
            return Err("导入时文件已变化".into());
        }
        out.write_all(&buf[..n])
            .map_err(|_| "保存会议失败，请检查可用空间")?;
    }
    if copied != info.len()
        || file.metadata().and_then(|m| m.modified()).ok() != info.modified().ok()
    {
        return Err("导入时文件已变化".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
