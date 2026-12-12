//! Native background work is owned by the independent workspace. No localhost
//! RPC endpoint, inherited Companion session, shell, or implicit retries.
use crate::store::revision::matches_revision;
use crate::{
    Event, Result, Store,
    browser::{Action, Browser, Snapshot},
    library::Library,
    meeting::{self, Source},
    planner::Plan,
    store::jobs::{Job, Kind, Service},
    transcription,
};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
mod model;
pub use model::{Model, Proposal};

pub enum Request {
    Execute(Box<crate::execution::Prepared>),
    Plan(String, Option<Model>),
    Draft(u64, u64, Model),
    Folder(PathBuf),
    LegacyFolder(PathBuf),
    Record(Source),
    Import(PathBuf),
    Transcribe(u64, PathBuf),
    Minutes(u64, Model),
    Open(String),
    Operate(Action),
    Suggest(String, Model),
    Close,
}
impl Request {
    fn spec(&self) -> Result<(Kind, Option<u64>, &str)> {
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
            Self::Draft(id, _, _) => (Kind::Draft, Some(*id), ""),
            Self::Plan(goal, _) => {
                if goal.trim().is_empty() || goal.chars().count() > 4096 {
                    return Err("请写下任务目标，最多 4096 字".into());
                }
                (Kind::Plan, None, "")
            }
            Self::LegacyFolder(_) | Self::Folder(_) => (Kind::Folder, None, ""),
            Self::Record(s) => (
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
                    "m4a" => "m4a",
                    "mp4" => "mp4",
                    _ => return Err("请选择 WAV、M4A 或 MP4 文件".into()),
                },
            ),
            Self::Transcribe(id, _) => (Kind::Transcribe, Some(*id), "txt"),
            Self::Minutes(id, _) => (Kind::Minutes, Some(*id), "md"),
            Self::Open(_) => (Kind::Open, None, ""),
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
            Self::Suggest(_, _) => (Kind::Suggest, None, ""),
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
    Ready(u64),
    Finished {
        id: u64,
        browser: Option<Box<Browser>>,
        result: Result<Output>,
    },
}
pub enum Output {
    Drafted,
    Text(String),
    Plan(Plan),
    Files(Arc<Library>),
    Stored,
    Page(Snapshot),
    Advice(Proposal),
    Closed,
}

#[derive(Default)]
pub struct Runtime {
    runs: Vec<Running>,
    retiring: Arc<AtomicBool>,
    browser: Option<Box<Browser>>,
    pub snapshot: Option<Snapshot>,
    pub advice: Option<Proposal>,
    pub web_status: String,
    pub media_status: String,
    pub library: Option<Arc<Library>>,
    pub file_status: String,
    pub plan_status: String,
    pub tool_status: String,
    pub tool_output: Option<String>,
}

impl Runtime {
    pub fn running(&self) -> &[Running] {
        &self.runs
    }
    pub fn busy(&self, service: Service) -> bool {
        self.runs.iter().any(|j| j.kind.service() == service)
    }
    pub fn connected(&self) -> bool {
        self.browser.is_some()
    }
    /// Last resort if we cannot journal or spawn a Close job on exit.
    pub fn release_browser(&mut self) {
        self.snapshot = None;
        self.advice = None;
        self.browser = None;
    }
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
        let uses_model = matches!(
            &request,
            Request::Plan(_, Some(_))
                | Request::Draft(..)
                | Request::Minutes(..)
                | Request::Suggest(..)
        );
        if self.busy(kind.service()) {
            return Err("请等待正在执行的任务结束".into());
        }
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
        let batch = if let Request::Draft(id, rev, _) = &request {
            let saved = db
                .plan(Some(*id))?
                .filter(|p| p.revision == *rev)
                .ok_or("任务清单已变化，请重新核对。")?;
            let steps: Vec<_> = saved
                .plan
                .steps()
                .into_iter()
                .enumerate()
                .filter_map(|(i, (step, proof))| {
                    (proof.is_none() && !saved.drafts.contains_key(&i)).then_some((i, step))
                })
                .collect();
            if steps.is_empty() {
                return Err("没有待起草的步骤。".into());
            }
            Some((saved.plan.goal().to_owned(), steps))
        } else {
            None
        };
        let directory = if kind.meeting() {
            Some(db.meeting_dir()?)
        } else {
            None
        };
        let source = if let (Some(id), Some(dir)) = (parent, &directory) {
            Some(db.job(id)?.existing(dir)?)
        } else {
            None
        };
        let job = db.start_job(kind, parent, ext)?;
        let id = job.id;
        let mut browser = if kind.service() == Service::Tools {
            self.tool_output = None;
            self.tool_status.clear();
            None
        } else if kind.service() == Service::Goals {
            self.plan_status.clear();
            None
        } else if kind == Kind::Folder {
            self.file_status.clear();
            self.library = None;
            None
        } else if kind.meeting() {
            self.media_status.clear();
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
                            Request::Open(url) => {
                                let (session, snapshot) = Browser::open(url.trim(), &signal)?;
                                browser = Some(Box::new(session));
                                Ok(Output::Page(snapshot))
                            }
                            Request::Operate(action) => {
                                let session = browser.as_mut().ok_or("请重新打开浏览器")?;
                                session.execute(action, &signal).map(Output::Page)
                            }
                            Request::Execute(invocation) => {
                                invocation.execute(&signal).map(Output::Text)
                            }
                            Request::Draft(plan, revision, model) => {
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
                            Request::LegacyFolder(path) => Library::open_legacy(&path, &signal)
                                .map(|lib| Output::Files(Arc::new(lib))),
                            Request::Folder(path) => Library::open(&path, &signal)
                                .map(|lib| Output::Files(Arc::new(lib))),
                            Request::Close => {
                                drop(browser.take());
                                Ok(Output::Closed)
                            }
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
                                    let _ = publish(Event::Work(Box::new(Update::Ready(id))));
                                })?;
                                Ok(Output::Stored)
                            }
                        }
                    }))
                    .unwrap_or_else(|_| Err("本机任务异常中断，请核对结果".into()));
                if signal.load(Ordering::Acquire) || browser.as_mut().is_some_and(|b| !b.is_alive())
                {
                    drop(browser.take());
                }
                let _ = publish(Event::Work(Box::new(Update::Finished {
                    id,
                    browser,
                    result,
                })));
            });
        let Ok(worker) = spawn else {
            let detail = "无法启动本机工作线程";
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
        let (id, session, result) = match update {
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
                browser,
                result,
            } => (id, browser, result),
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
        if run.kind == Kind::Suggest && self.browser.as_mut().is_some_and(|b| !b.is_alive()) {
            self.browser = None;
            self.snapshot = None;
        }
        let media = run.kind.meeting();
        let cancelled = run.stopping();
        let (state, detail) = match &result {
            _ if cancelled && run.kind.service() == Service::Tools => {
                ("stopped", "已停止。程序可能已产生外部更改，请核对。")
            }
            Err(_) if run.kind.service() == Service::Tools => {
                ("error", "程序运行失败，请核对实际结果")
            }
            Ok(Output::Text(_)) => ("done", "程序已返回，请核对实际结果"),
            Ok(Output::Stored) => ("done", "文件已保存"),
            _ if cancelled && run.kind == Kind::Draft => {
                ("stopped", "已停止，已保存的草稿可继续核对")
            }
            Ok(Output::Drafted) => ("done", "已保存文字草稿，请逐项核对"),
            _ if cancelled && run.kind == Kind::Plan => ("stopped", "已停止生成计划"),
            Ok(Output::Plan(_)) => ("done", "计划已保存，请逐项复核"),
            _ if cancelled && run.kind == Kind::Folder => ("stopped", "已取消读取工作目录"),
            Ok(Output::Files(_)) => ("done", "本次目录快照仅保存在内存中"),
            _ if cancelled && run.kind == Kind::Suggest => {
                ("stopped", "已停止页面分析，未执行网页操作")
            }
            _ if cancelled && !media => ("stopped", "已停止。网页操作可能已生效，请核对。"),
            Ok(Output::Advice(_)) if !self.connected() => ("error", "临时浏览器已退出，请重新打开"),
            Ok(Output::Page(_)) if session.is_none() => ("error", "临时浏览器已退出，请重新打开"),
            Ok(Output::Advice(_)) => ("done", "建议已生成，未执行操作"),
            Ok(Output::Page(_)) => ("done", "网页已更新，请核对页面结果"),
            Ok(Output::Closed) => ("done", "临时浏览器已关闭"),
            Err(_) if cancelled && (!run.recording() || run.ready.is_none()) => {
                ("stopped", "已停止会议处理")
            }
            // Never copy worker errors (potentially derived from private data)
            // into the persisted job journal. Keep diagnostics in this session.
            Err(_) => (
                "error",
                match run.kind {
                    Kind::Transcribe => "Whisper 本机转写失败",
                    Kind::Minutes => "整理纪要失败",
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
        if run.kind.service() == Service::Tools {
            self.tool_status = status;
            if !cancelled && let Ok(Output::Text(text)) = result {
                self.tool_output = Some(text);
            }
        } else if run.kind.service() == Service::Goals {
            self.plan_status = status
        } else if run.kind == Kind::Folder {
            self.file_status = status;
            if state == "done"
                && let Ok(Output::Files(lib)) = result
            {
                self.library = Some(lib)
            }
        } else if media {
            self.media_status = status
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
    ready: impl FnOnce(),
) -> Result<()> {
    let source = || source.as_deref().ok_or("未找到原始文件".to_owned());
    match task {
        Request::Record(s) => meeting::record(s, out, stop, ready)?,
        Request::Import(input) => publish(out, &stop, |file| copy_media(&input, file, &stop))?,
        Request::Transcribe(_, model) => {
            let text = transcription::transcribe(source()?, &model, stop.clone())?;
            write_text(out, &text, &stop)?;
        }
        Request::Minutes(_, model) => {
            let file = read_private(source()?)?;
            let mut text = String::new();
            file.take(2 * 1024 * 1024 + 1)
                .read_to_string(&mut text)
                .map_err(|_| "无法读取转写内容")?;
            if text.len() > 2 * 1024 * 1024 {
                return Err("转写文本超出可处理范围".into());
            }
            let summary = model.minutes(&text, stop.clone())?;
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

fn publish(
    out: &Path,
    stop: &AtomicBool,
    write: impl FnOnce(&mut File) -> Result<()>,
) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(out.parent().ok_or("路径无效")?)
        .map_err(|_| "无法创建临时文件")?;
    write(tmp.as_file_mut())?;
    tmp.as_file().sync_all().map_err(|_| "文件同步失败")?;
    if stop.load(Ordering::Acquire) {
        return Err("已取消".into());
    }
    tmp.persist_noclobber(out)
        .map_err(|_| "未能保存文件，请检查本机可用空间")?;
    Ok(())
}

fn write_text(out: &Path, text: &str, stop: &AtomicBool) -> Result<()> {
    if text.trim().is_empty() {
        return Err("没有可保存的内容".into());
    }
    publish(out, stop, |f| {
        f.write_all(text.as_bytes())
            .map_err(|_| "保存文本失败".into())
    })
}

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
    let mut file = read_private(path)?;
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
