//! Explicit local application commands. No agent or network entry point.
//! An app selection never grants a later action. The confirmation owns the
//! target, the operation, and the identity of the exact process previewed.
mod macos;
#[cfg(test)]
mod tests;

use macos::{AppKit, Handle};
use std::{
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, &'static str>;
pub const REVIEW_DELAY: Duration = Duration::from_millis(500);
pub const TTL: Duration = Duration::from_secs(30);
const VERIFY: Duration = Duration::from_secs(5);
const STALE: &str = "应用状态已变化，请重新选择并核对。";
const EXPIRED: &str = "本次确认已过期，请重新核对。";
const UNKNOWN: &str = "请求已发出，未能核实结果。请在桌面查看。";
const DENIED: &str = "系统未接受请求，请检查应用状态。";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Finder,
    TextEdit,
    Preview,
    Calculator,
}
impl Target {
    pub const ALL: [Self; 4] = [
        Self::Finder,
        Self::TextEdit,
        Self::Preview,
        Self::Calculator,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Finder => "访达",
            Self::TextEdit => "文本编辑",
            Self::Preview => "预览",
            Self::Calculator => "计算器",
        }
    }
    fn bundle(self) -> &'static str {
        match self {
            Self::Finder => "com.apple.finder",
            Self::TextEdit => "com.apple.TextEdit",
            Self::Preview => "com.apple.Preview",
            Self::Calculator => "com.apple.calculator",
        }
    }
    fn path(self) -> &'static str {
        match self {
            Self::Finder => "/System/Library/CoreServices/Finder.app",
            Self::TextEdit => "/System/Applications/TextEdit.app",
            Self::Preview => "/System/Applications/Preview.app",
            Self::Calculator => "/System/Applications/Calculator.app",
        }
    }
    fn executable(self) -> String {
        let name = self
            .path()
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".app");
        format!("{}/Contents/MacOS/{name}", self.path())
    }
}

#[derive(Clone, Copy)]
pub enum Intent {
    Open,
    Visibility,
    AllWindows,
}
impl Intent {
    pub const ALL: [Self; 3] = [Self::Open, Self::Visibility, Self::AllWindows];
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "打开或切换",
            Self::Visibility => "隐藏或显示",
            Self::AllWindows => "移前全部窗口",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Launch,
    Switch,
    Hide,
    Show,
    AllWindows,
}
impl Action {
    fn describe(self) -> &'static str {
        match self {
            Self::Launch => "打开应用。系统可能恢复上次的窗口。",
            Self::Switch => "切换到此应用，显示主窗口。",
            Self::Hide => "隐藏此应用的窗口，应用保持运行。",
            Self::Show => "重新显示此前隐藏的窗口。",
            Self::AllWindows => "切换到此应用，将全部窗口移到前面。",
        }
    }
}

#[derive(PartialEq, Eq)]
struct Process<H> {
    handle: H,
    pid: i32,
    started: u64,
    hidden: bool,
    front: bool,
}
impl<H: PartialEq> Process<H> {
    fn same(&self, other: &Self) -> bool {
        self.pid == other.pid && self.started == other.started && self.handle == other.handle
    }
}

type Launch<H> = Receiver<Option<Process<H>>>;

trait Platform {
    type Handle: PartialEq;
    fn foreground(&self) -> bool;
    fn probe(&self, target: Target) -> Result<Option<Process<Self::Handle>>>;
    fn launch(&self, target: Target) -> Result<Launch<Self::Handle>>;
    fn perform(&self, app: &Self::Handle, action: Action) -> bool;
}

struct Ticket<H> {
    id: Uuid,
    app: Target,
    before: Option<Process<H>>,
    action: Action,
    created: Instant,
    wall: SystemTime,
}
impl<H> Ticket<H> {
    fn valid(&self) -> bool {
        self.created.elapsed() < TTL && self.wall.elapsed().is_ok_and(|d| d < TTL)
    }
    fn details(&self) -> String {
        let status = self
            .before
            .as_ref()
            .map(|v| format!("进程 {}", v.pid))
            .unwrap_or_else(|| "尚未运行".into());
        format!(
            "{}  ·  {status}\n{}\n{}",
            self.app.label(),
            self.app.bundle(),
            self.action.describe()
        )
    }
}

fn inspect<P: Platform>(host: &P, app: Target, intent: Intent) -> Result<Ticket<P::Handle>> {
    let before = host.probe(app)?;
    if before
        .as_ref()
        .is_some_and(|p| p.pid <= 1 || p.started == 0)
    {
        return Err(STALE);
    }
    let action = match (intent, &before) {
        (Intent::Open, None) => Action::Launch,
        (Intent::Open, Some(_)) => Action::Switch,
        (Intent::Visibility, Some(p)) if p.hidden => Action::Show,
        (Intent::Visibility, Some(_)) => Action::Hide,
        (Intent::AllWindows, Some(_)) => Action::AllWindows,
        (_, None) => return Err("应用尚未运行，请先选择「打开或切换」。"),
    };
    Ok(Ticket {
        id: Uuid::new_v4(),
        app,
        before,
        action,
        created: Instant::now(),
        wall: SystemTime::now(),
    })
}

enum Expected<H> {
    Launched(Launch<H>),
    Running(Process<H>),
}
struct Check<H> {
    id: Uuid,
    app: Target,
    expected: Expected<H>,
    action: Action,
    issued: Instant,
}

// Consume the matching ticket before a fresh OS lookup, including on error.
// No fallback from an exited PID to a new instance, or from a previewed
// launch to activating an application that appeared while the user read it.
fn dispatch<P: Platform>(
    host: &P,
    pending: &mut Option<Ticket<P::Handle>>,
    id: Uuid,
) -> Result<Check<P::Handle>> {
    let ticket = pending.take_if(|t| t.id == id).ok_or(STALE)?;
    if !ticket.valid() {
        return Err(EXPIRED);
    }
    if ticket.created.elapsed() < REVIEW_DELAY {
        return Err("请先核对操作内容。");
    }
    let live = host.probe(ticket.app)?;
    if !host.foreground() {
        return Err("请将独立版切换到前台后重新核对。");
    }
    if !ticket.valid() {
        return Err(EXPIRED);
    }
    let expected = match (ticket.before, live) {
        (None, None) if ticket.action == Action::Launch => {
            Expected::Launched(host.launch(ticket.app)?)
        }
        (Some(before), Some(now))
            if ticket.action != Action::Launch
                && before.same(&now)
                && before.hidden == now.hidden =>
        {
            if !host.perform(&now.handle, ticket.action) {
                return Err(DENIED);
            }
            Expected::Running(now)
        }
        _ => return Err(STALE),
    };
    Ok(Check {
        id,
        app: ticket.app,
        expected,
        action: ticket.action,
        issued: Instant::now(),
    })
}

impl<H: PartialEq> Check<H> {
    fn verify<P: Platform<Handle = H>>(&self, host: &P) -> Result<Option<String>> {
        if self.issued.elapsed() >= VERIFY {
            return Err(UNKNOWN);
        }
        let launched = if let Expected::Launched(rx) = &self.expected {
            match rx.try_recv() {
                Ok(Some(app)) => Some(app),
                Err(TryRecvError::Empty) => return Ok(None),
                _ => return Err(UNKNOWN),
            }
        } else {
            None
        };
        let current = host.probe(self.app).ok().flatten().ok_or(UNKNOWN)?;
        match &self.expected {
            Expected::Running(p) if !current.same(p) => return Err(UNKNOWN),
            Expected::Launched(_) if !launched.as_ref().is_some_and(|p| current.same(p)) => {
                return Err(UNKNOWN);
            }
            _ => {}
        }
        let status = match self.action {
            Action::Launch => "应用已打开",
            Action::Hide if current.hidden => "窗口已隐藏",
            Action::Show if !current.hidden => "窗口已显示",
            Action::Switch if current.front && !current.hidden => "已切换至前台",
            Action::AllWindows if current.front && !current.hidden => {
                "应用已前置，请核对各窗口位置"
            }
            _ => return Ok(None),
        };
        Ok(Some(format!(
            "{}  ·  进程 {}  ·  {status}",
            self.app.label(),
            current.pid
        )))
    }
}

#[derive(Default)]
pub struct State {
    pub target: Option<Target>,
    pub notice: String,
    pending: Option<Ticket<Handle>>,
    checking: Option<Check<Handle>>,
}
impl State {
    pub fn clear(&mut self) {
        *self = Self::default()
    }
    pub fn select(&mut self, app: Target) {
        if self.checking.is_none() {
            self.clear();
            self.target = Some(app);
        }
    }
    pub fn prepare(&mut self, app: Target, intent: Intent) -> Option<Uuid> {
        if self.target != Some(app) || self.checking.is_some() || self.pending.is_some() {
            return None;
        }
        self.notice.clear();
        match inspect(&AppKit, app, intent) {
            Ok(ticket) => {
                let id = ticket.id;
                self.pending = Some(ticket);
                Some(id)
            }
            Err(note) => {
                self.notice = note.into();
                None
            }
        }
    }
    pub fn review(&self) -> Option<(Uuid, String, bool)> {
        self.pending.as_ref().map(|p| {
            (
                p.id,
                p.details(),
                p.created.elapsed() >= REVIEW_DELAY && p.valid(),
            )
        })
    }
    pub fn cancel(&mut self, id: Uuid, expired: bool) {
        if self.pending.take_if(|p| p.id == id).is_some() {
            self.notice = if expired {
                EXPIRED
            } else {
                "已取消，没有执行操作。"
            }
            .into();
        }
    }
    pub fn confirm(&mut self, id: Uuid) -> bool {
        if !self.pending.as_ref().is_some_and(|p| p.id == id) {
            return false;
        }
        match dispatch(&AppKit, &mut self.pending, id) {
            Ok(check) => {
                self.checking = Some(check);
                self.notice = "已发出请求，正在核对结果…".into();
                true
            }
            Err(note) => {
                self.notice = note.into();
                false
            }
        }
    }
    pub fn busy(&self) -> bool {
        self.checking.is_some()
    }
    pub fn verify(&mut self, id: Uuid) -> bool {
        let Some(check) = self.checking.as_ref().filter(|p| p.id == id) else {
            return false;
        };
        self.notice = match check.verify(&AppKit) {
            Ok(None) => return true,
            Ok(Some(note)) => note,
            Err(note) => note.into(),
        };
        self.checking = None;
        false
    }
}
