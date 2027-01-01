//! A prepared invocation is immutable, short-lived and consumed exactly once.
//! No command strings, inherited provider environment, retries or model-to-OS dispatch.
use crate::{
    Result,
    library::policy,
    protocol::{self, Operation, Transport},
};
use serde_json::Value;
mod conversation;
#[cfg(unix)]
#[path = "execution/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "execution/windows.rs"]
mod platform;
mod recovery;
mod stream;
#[cfg(windows)]
pub(crate) use platform::PROTECTED_ROOT;
use platform::{ChildStderr, ChildStdout, identity};
pub(crate) mod patch;
pub(crate) mod profile;
pub(crate) use conversation::Conversation;
pub(crate) use recovery::agent_recovery;
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const CHANGED: &str = "程序或目录已变化，请重新核对。";
const BROKEN: &str = "子进程响应中断，请检查程序与启动参数。";
const TIMEOUT: &str = "进程等待超时，已请求停止。";
const LIMIT: usize = 1024 * 1024;

// A working directory must pass the production path policy. Windows TEMP
// usually lives under AppData, which deliberately isn't an eligible project.
#[cfg(all(test, unix))]
pub(crate) use crate::store::private_test_dir as fixture_project;
#[cfg(all(test, windows))]
pub(crate) fn fixture_project() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("cmspark-tools-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap()
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Mode {
    #[default]
    Terminal,
    List,
    Call,
    Read,
    Prompt,
    Agent,
}

impl Mode {
    pub fn mcp(self) -> bool {
        !matches!(self, Self::Terminal | Self::Agent)
    }
    pub const ALL: [Self; 6] = [
        Self::Terminal,
        Self::List,
        Self::Call,
        Self::Read,
        Self::Prompt,
        Self::Agent,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Terminal => "命令行",
            Self::List => "MCP 目录",
            Self::Call => "MCP 工具",
            Self::Read => "MCP 资源",
            Self::Prompt => "MCP 提示词",
            Self::Agent => "ACP 智能体",
        }
    }
}
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
struct Identity {
    dev: u64,
    ino: u64,
    stamp: Option<(i64, i64, u64)>,
}
fn unsafe_text(s: &str) -> bool {
    s.chars().any(char::is_control) || unsafe_body(s)
}

/// A discovery hint only. Never run, authorize, or save a program here.
/// The actual invocation rechecks both paths and pins their identities.
pub(crate) fn inspect_agent_path(path: &Path) -> Option<PathBuf> {
    let visible = |p: &Path| {
        p.to_str()
            .is_some_and(|s| s.len() <= 8192 && !unsafe_text(s))
    };
    if !path.is_absolute() || !visible(path) {
        return None;
    }
    #[cfg(windows)]
    let resolved = {
        // Validate each component and the .exe before resolving the path.
        // Do not stat a UNC share, reparse point or batch wrapper.
        identity(path, false).ok()?;
        path.to_owned()
    };
    #[cfg(unix)]
    let resolved = {
        // Homebrew and npm publish aliases. Check the real target just as
        // Prepared::inspect does, while preserving the caller's argv[0].
        let real = path.canonicalize().ok()?;
        identity(&real, false).ok()?;
        real
    };
    visible(&resolved).then_some(resolved)
}
fn unsafe_body(s: &str) -> bool {
    s.chars().any(|ch|(ch.is_control()&&!matches!(ch,'\r'|'\n'|'\t'))||matches!(ch,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
}

pub(crate) fn unsafe_json(value: &Value) -> bool {
    let forbidden = |s: &str| unsafe_body(s) || policy::sensitive(&s.to_lowercase());
    match value {
        Value::String(s) => forbidden(s),
        Value::Array(a) => a.iter().any(unsafe_json),
        Value::Object(m) => m.iter().any(|(k, v)| forbidden(k) || unsafe_json(v)),
        _ => false,
    }
}

pub struct Prepared {
    pub ticket: uuid::Uuid,
    pub mode: Mode,
    pub preview: String,
    // Never parse user-controlled lines out of the full request for display.
    agent_summary: Option<String>,
    route: Route,
    created: Instant,
    credential: Option<profile::Credential>,
    provider: Option<String>,
    lease: Option<conversation::Lease>,
    pub(crate) resume: Option<uuid::Uuid>,
}
enum Route {
    Local(Program),
    Http(protocol::http::Destination, Operation),
}
/// Scoped to one desktop invocation. Never inferred from the program name,
/// user prompt, a retained transport or a browser-supplied profile.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAccess {
    #[default]
    Ask,
    Read,
    Auto,
    Never,
}

impl AgentAccess {
    fn native(self) -> Option<&'static str> {
        match self {
            Self::Auto => Some("yolo"),
            Self::Never => Some("auto"),
            _ => None,
        }
    }
}

struct Program {
    access: AgentAccess,
    root: PathBuf,
    exe: PathBuf,
    selected: PathBuf,
    args: Vec<String>,
    op: Option<Operation>,
    // A turn owns its observer. Never attach it to the resident process.
    activity: Option<crate::acp::Activity>,
    before: (Identity, Identity),
}
// Display only. Access checks and process identity keep the canonical path.
pub(crate) fn display_local_path(path: &str) -> &str {
    #[cfg(windows)]
    if let Some(drive) = path.strip_prefix(r"\\?\")
        && drive.as_bytes().get(1..3) == Some(b":\\")
        && drive.as_bytes()[0].is_ascii_alphabetic()
    {
        return drive;
    }
    path
}

impl Program {
    fn launch_summary(&self) -> String {
        fn display(path: &Path) -> &str {
            display_local_path(path.to_str().expect("validated program path"))
        }
        let mut summary = format!(
            "工作目录  {}\n程序  {}",
            display(&self.root),
            display(&self.exe)
        );
        if display(&self.selected) != display(&self.exe) {
            summary.push_str(&format!("\n调用路径  {}", display(&self.selected)));
        }
        if !self.args.is_empty() {
            summary.push_str(&format!("\n启动参数  {}", serde_json::json!(&self.args)));
        }
        summary
    }
}

impl Prepared {
    pub(crate) fn desktop_access(&mut self, access: AgentAccess) -> Result<()> {
        let Route::Local(p) = &mut self.route else {
            return Err(CHANGED.into());
        };
        let Some(Operation::AcpPrompt { prompt, .. }) = &p.op else {
            return Err(CHANGED.into());
        };
        if self.mode != Mode::Agent
            || p.activity.is_some()
            || (access.native().is_some() && profile::panel::restricted_prompt(prompt))
        {
            return Err("请核对助手、任务方式和工具权限。".into());
        }
        p.access = access;
        Ok(())
    }
    pub(crate) fn reviewed_settings(&self) -> Option<&protocol::options::Review> {
        self.lease.as_ref()?.review.as_ref()
    }

    pub(crate) fn bind_settings(&mut self, review: protocol::options::Review) -> Result<()> {
        if self.mode != Mode::Agent {
            return Err(CHANGED.into());
        }
        self.lease.as_mut().ok_or(CHANGED)?.review = Some(review);
        Ok(())
    }

    pub(crate) fn agent_summary(&self) -> Option<&str> {
        self.agent_summary.as_deref()
    }

    pub(crate) fn review_note(&mut self, note: &str) {
        self.preview.push_str(note);
        if let Some(summary) = &mut self.agent_summary {
            summary.push_str(note);
        }
    }

    pub(crate) fn review_task(&mut self, intent: &str, goal: &str, warning: &str) {
        let title = profile::panel::agent_heading(intent, goal);
        self.preview.insert_str(0, &format!("{title}{warning}"));
        if let Some(summary) = &mut self.agent_summary {
            // Escape line breaks so a task cannot impersonate a launch field.
            let goal = Value::String(goal.to_owned());
            summary.insert_str(0, &format!("{intent}  {goal}\n{warning}"));
        }
    }

    pub(crate) fn observe_acp(&mut self, activity: crate::acp::Activity) {
        if let Route::Local(p) = &mut self.route
            && matches!(&p.op, Some(Operation::AcpPrompt { .. }))
        {
            match p.access {
                AgentAccess::Read | AgentAccess::Auto => activity.grant_desktop_reads(),
                AgentAccess::Never => activity.grant_desktop_tools(),
                AgentAccess::Ask => {}
            }
            p.activity = Some(activity);
        }
    }

    /// Pin a model request to the exact public catalog entry the user saw.
    /// The server is queried again only after a fresh desktop confirmation.
    pub(crate) fn pin_catalog(&mut self, entry: Value) -> Result<()> {
        let Route::Local(program) = &mut self.route else {
            return Err(CHANGED.into());
        };
        let op = program.op.take().ok_or(CHANGED)?;
        match &op {
            Operation::McpRead { uri } if entry["uri"] == *uri => {}
            Operation::McpCall { name, .. } | Operation::McpPrompt { name, .. }
                if entry["name"] == *name => {}
            _ => return Err(CHANGED.into()),
        }
        program.op = Some(Operation::McpReviewed {
            entry,
            op: Box::new(op),
        });
        Ok(())
    }

    pub fn inspect(
        mode: Mode,
        exe: &Path,
        root: &Path,
        args: &str,
        target: &str,
        data: &str,
    ) -> Result<Self> {
        if !exe.is_absolute() {
            return Err("请选择程序的完整路径".into());
        }
        #[cfg(windows)]
        platform::preflight(exe, root)?;
        let selected = exe.to_path_buf();
        let supplied = exe.to_str().ok_or("路径需要使用 UTF-8")?;
        let exe = exe.canonicalize().map_err(|_| "未找到所选程序")?;
        let root = root.canonicalize().map_err(|_| "未找到工作目录")?;
        let before = (identity(&exe, false)?, identity(&root, true)?);
        let (Some(program), Some(cwd)) = (exe.to_str(), root.to_str()) else {
            return Err("路径需要使用 UTF-8".into());
        };
        if [program, supplied, cwd]
            .iter()
            .any(|s| s.len() > 8192 || unsafe_text(s))
            || args.len() > 8192
            || unsafe_body(args)
        {
            return Err("输入过长或包含不可见控制字符。".into());
        }
        let args: Vec<String> =
            serde_json::from_str(if args.trim().is_empty() { "[]" } else { args })
                .map_err(|_| "参数应为 JSON 字符串数组")?;
        if args.len() > 64
            || args
                .iter()
                .any(|a| unsafe_body(a) || policy::sensitive(&a.to_lowercase()))
        {
            return Err("请限制为 64 个以内的普通参数。".into());
        }
        let mut preview = format!(
            "{}\n程序  {}\n工作目录  {}\n启动参数  {}",
            mode.label(),
            program,
            cwd,
            serde_json::to_string(&args).map_err(|_| "无效参数")?
        );
        if supplied != program {
            preview.push_str(&format!("\n调用路径  {supplied}"))
        }
        let op = Self::operation(mode, cwd, target, data, &mut preview)?;
        Ok(Self::new(
            mode,
            preview,
            Route::Local(Program {
                access: AgentAccess::Ask,
                exe,
                selected,
                root,
                args,
                op,
                activity: None,
                before,
            }),
        ))
    }
    pub fn http(mode: Mode, url: &str, target: &str, data: &str) -> Result<Self> {
        if !mode.mcp() {
            return Err("仅 MCP 支持网络连接".into());
        }
        let dest = protocol::http::Destination::parse(url)?;
        let mut preview = format!("{} · Streamable HTTP\n服务地址  {}", mode.label(), url);
        let op = Self::operation(mode, "", target, data, &mut preview)?.ok_or("缺少 MCP 操作")?;
        Ok(Self::new(mode, preview, Route::Http(dest, op)))
    }
    pub fn via_http(&self) -> bool {
        matches!(self.route, Route::Http(..))
    }
    fn new(mode: Mode, preview: String, route: Route) -> Self {
        Self {
            ticket: uuid::Uuid::new_v4(),
            mode,
            preview,
            agent_summary: match &route {
                Route::Local(p) if mode == Mode::Agent => Some(p.launch_summary()),
                _ => None,
            },
            route,
            created: Instant::now(),
            credential: None,
            provider: None,
            lease: None,
            resume: None,
        }
    }
    fn operation(
        mode: Mode,
        cwd: &str,
        target: &str,
        data: &str,
        preview: &mut String,
    ) -> Result<Option<Operation>> {
        if [target, data]
            .iter()
            .any(|s| s.len() > 8192 || unsafe_body(s))
            || (mode != Mode::Agent && unsafe_text(target))
        {
            return Err("输入过长或包含不可见控制字符。".into());
        }
        let arguments = || -> Result<Value> {
            let v: Value = serde_json::from_str(if data.trim().is_empty() { "{}" } else { data })
                .map_err(|_| "需要有效的 JSON 对象")?;
            if !v.is_object() || unsafe_json(&v) {
                return Err("参数必须是 JSON 对象，不可包含凭据或不可见字符。".into());
            }
            Ok(v)
        };
        let name = || {
            if target.trim().is_empty() {
                Err("请指定目标名称或资源 URI")
            } else {
                Ok(target.to_owned())
            }
        };
        let op = match mode {
            Mode::Terminal => None,
            Mode::List => Some(Operation::McpList),
            Mode::Call => Some(Operation::McpCall {
                name: name()?,
                arguments: arguments()?,
            }),
            Mode::Read => Some(Operation::McpRead { uri: name()? }),
            Mode::Prompt => Some(Operation::McpPrompt {
                name: name()?,
                arguments: arguments()?,
            }),
            Mode::Agent => Some(Operation::AcpPrompt {
                cwd: cwd.into(),
                prompt: name()?,
            }),
        };
        if !matches!(mode, Mode::Terminal | Mode::List) {
            preview.push_str(&format!("\n目标  {}", Value::String(target.to_owned())))
        }
        if let Some(Operation::McpCall { arguments, .. } | Operation::McpPrompt { arguments, .. }) =
            &op
        {
            preview.push_str(&format!("\n内容  {arguments}"))
        }
        if preview.len() > 8192 || policy::sensitive(&preview.to_lowercase()) {
            return Err("请移除可能的密钥或过长的内容。".into());
        }
        Ok(op)
    }
    pub(crate) fn review_pending(&self) -> bool {
        self.created.elapsed() < Duration::from_secs(90)
    }
    pub fn can_confirm(&self, ticket: uuid::Uuid, clicks: usize) -> bool {
        self.ticket == ticket
            && clicks <= 1
            && self.created.elapsed() >= Duration::from_millis(550)
            && self.review_pending()
    }
    pub fn execute(self, stop: &AtomicBool) -> Result<String> {
        self.execute_with(stop, profile::read)
    }

    fn execute_with(
        self,
        stop: &AtomicBool,
        get: impl FnOnce(&str) -> Result<zeroize::Zeroizing<String>>,
    ) -> Result<String> {
        let lease = self.lease.clone();
        let result = self.run_approved(stop, get);
        if result.is_err()
            && let Some(lease) = lease
        {
            lease.revoke();
        }
        result
    }
    fn run_approved(
        self,
        stop: &AtomicBool,
        get: impl FnOnce(&str) -> Result<zeroize::Zeroizing<String>>,
    ) -> Result<String> {
        if self.resume.is_some() && self.lease.is_none() {
            return Err(protocol::ACP_RESUME.into());
        }
        if stop.load(Ordering::Acquire) || self.lease.as_ref().is_some_and(|l| !l.active()) {
            return Err("已取消".into());
        }
        if self.created.elapsed() > Duration::from_secs(90) {
            return Err("确认已超时，请再次核对。".into());
        }
        let secret = self
            .credential
            .as_ref()
            .map(|slot| get(&slot.account))
            .transpose()?;
        // The OS may have asked for authorization since the first check.
        if stop.load(Ordering::Acquire) || self.created.elapsed() > Duration::from_secs(90) {
            return Err("已取消或本次确认已过期。".into());
        }
        let result = match self.route {
            Route::Http(mut destination, op) => {
                if let Some(token) = &secret {
                    destination.authorize(token)?;
                }
                destination.execute(op, stop)
            }
            Route::Local(program) => {
                let env = self
                    .credential
                    .as_ref()
                    .and_then(|c| c.variable.as_deref())
                    .zip(secret.as_ref().map(|s| s.as_str()));
                if let Some(lease) = self.lease {
                    lease.execute(program, self.created, stop, env)
                } else {
                    program.execute(self.created, stop, env)
                }
            }
        };
        if self.mode == Mode::Agent && stop.load(Ordering::Acquire) {
            return Err("已停止。外部程序可能已改变原件，请核对。".into());
        }
        if let Some(token) = &secret {
            // A tool may echo a key on stderr or in an otherwise valid reply.
            // No raw diagnostics or reflected key enters the job journal or UI.
            return match result {
                Ok(body) if !body.contains(token.as_str()) => Ok(body),
                Ok(_) => Err("服务返回了本次凭据，已隐藏响应。".into()),
                Err(error) => Err(recovery::credential_failure(self.mode, &error, token).into()),
            };
        }
        result
    }
}
impl Program {
    fn start<'a>(
        &self,
        root: platform::Scope,
        created: Instant,
        stop: &'a AtomicBool,
        credential: Option<(&str, &str)>,
        previous: Option<tempfile::TempDir>,
    ) -> Result<(Session<'a>, tempfile::TempDir)> {
        // Isolate program caches and temporary files without disclosing the
        // user's real home directory, credentials, or environment.
        let mut scratch = tempfile::Builder::new();
        scratch.prefix("cmspark-tool-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            scratch.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let scratch = match previous {
            Some(home) => home,
            None => scratch.tempdir().map_err(|_| "无法创建临时工作目录。")?,
        };
        // Keep the reviewed binary as exec target, but preserve argv[0] for
        // virtual environments and multi-call executables.
        let mut cmd = Command::new(&self.exe);
        cmd.env_clear().env("TMPDIR", scratch.path());
        if self.op.is_some() {
            cmd.env("HOME", scratch.path());
            if let Some((name, token)) = credential {
                cmd.env(name, token);
            }
        }
        cmd.args(&self.args)
            .env("LANG", "en_US.UTF-8")
            .env("PWD", &self.root)
            .stdin(if self.op.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        platform::configure(self, &mut cmd, &root, scratch.path())?;
        if stop.load(Ordering::Acquire) || created.elapsed() > Duration::from_secs(90) {
            return Err("已取消或本次确认已过期。".into());
        }
        Ok((Session::launch(cmd, stop)?, scratch))
    }
    fn execute(
        self,
        created: Instant,
        stop: &AtomicBool,
        credential: Option<(&str, &str)>,
    ) -> Result<String> {
        let (mut process, _scratch) =
            self.start(self.directory()?, created, stop, credential, None)?;
        let agent = matches!(&self.op, Some(Operation::AcpPrompt { .. }));
        let outcome = if let Some(op) = self.op {
            let mut state = protocol::Context::default();
            state.desktop_permission = self.access.native();
            let result = process.invoke(
                &mut state,
                op,
                self.activity.as_ref(),
                credential.map(|(_, key)| key),
            );
            process.finish_protocol((agent && result.is_ok()).then_some(&mut state));
            if agent
                && result.is_ok()
                && let Some(activity) = &self.activity
            {
                activity.report_settings(&state.options);
            }
            result
        } else {
            process.terminal()
        };
        let text = outcome.map_err(|error| process.diagnose(error, agent))?;
        if text.len() > LIMIT {
            return Err("输出超过 1 MiB".into());
        }
        Ok(text)
    }
}

struct Session<'a> {
    #[cfg(windows)]
    job: platform::Group,
    child: Child,
    stdout: ChildStdout,
    stderr: ChildStderr,
    diagnostic: zeroize::Zeroizing<Vec<u8>>,
    output: stream::Output,
    until: Instant,
    stop: &'a AtomicBool,
    reaped: bool,
    handshake: Option<Instant>,
    prompt_activity: Option<crate::acp::Activity>,
}
impl Session<'_> {
    fn invoke(
        &mut self,
        state: &mut protocol::Context,
        op: Operation,
        activity: Option<&crate::acp::Activity>,
        credential: Option<&str>,
    ) -> Result<String> {
        self.check()?;
        self.output.begin(&op);
        if matches!(&op, Operation::AcpPrompt { .. }) {
            self.handshake = Some(Instant::now() + Duration::from_secs(30));
            self.prompt_activity = activity.cloned();
        }
        let observation = activity.map(|activity| protocol::Observation {
            activity,
            stop: self.stop,
            until: self.until,
            credential,
        });
        let text = state.run_observed(op, self, observation)?;
        state.options.redact(credential);
        self.check()?;
        Ok(text)
    }
    // Never publish raw stderr, which may contain prompts or credentials.
    // Drain concurrently with stdout even when the service fills the pipe.
    fn drain_stderr(&mut self) {
        let mut chunk = [0; 8192];
        for _ in 0..8 {
            match self.stderr.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let remaining = 4096usize.saturating_sub(self.diagnostic.len());
                    self.diagnostic
                        .extend_from_slice(&chunk[..n.min(remaining)]);
                }
            }
        }
    }
    fn diagnose(&mut self, error: String, agent: bool) -> String {
        self.drain_stderr();
        let Ok(diagnostic) = std::str::from_utf8(&self.diagnostic) else {
            return error;
        };
        recovery::diagnose(error, diagnostic, agent)
    }
    fn check(&self) -> Result<()> {
        if self.stop.load(Ordering::Acquire) {
            Err("已停止。程序可能已产生外部更改，请核对。".into())
        } else if self
            .handshake
            .is_some_and(|deadline| Instant::now() > deadline)
        {
            Err(recovery::HANDSHAKE_TIMEOUT.into())
        } else if Instant::now() > self.until {
            Err(TIMEOUT.into())
        } else {
            Ok(())
        }
    }
    fn finish_protocol(&mut self, mut state: Option<&mut protocol::Context>) {
        drop(self.child.stdin.take());
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(350) && self.check().is_ok() {
            // Some agents emit usage after end_turn. Reuse the existing
            // shutdown window and the resident reader's exact session check.
            if let Some(context) = state.as_deref_mut()
                && (context.options.usage.is_some() || self.idle(context).is_err())
            {
                state = None;
            }
            if !matches!(self.exited(), Ok(false)) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    fn read(&mut self) -> Result<bool> {
        let mut chunk = [0u8; 16384];
        loop {
            self.check()?;
            self.drain_stderr();
            match self.stdout.read(&mut chunk) {
                Ok(0) => return Ok(false),
                Ok(n) => return self.output.append(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // A background grandchild may still hold stdout after the
                    // reviewed parent exits. Never wait on it for three minutes.
                    #[cfg(windows)]
                    if self.exited()? {
                        self.job.stop();
                    }
                    #[cfg(unix)]
                    if self.exited()? {
                        // Drain the race between EAGAIN and waitid before EOF.
                        match self.stdout.read(&mut chunk) {
                            Ok(n) if n > 0 => return self.output.append(&chunk[..n]),
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                            _ => return Ok(false),
                        }
                    }
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(BROKEN.into()),
            }
        }
    }
    fn terminal(&mut self) -> Result<String> {
        while self.read()? {}
        loop {
            self.check()?;
            self.drain_stderr();
            if self.exited()? {
                let status = self.reap()?;
                if !status.success() {
                    return Err(format!("程序未成功退出（{status}），请核对结果。"));
                }
                let text = String::from_utf8(std::mem::take(&mut self.output.buffer))
                    .map_err(|_| "命令输出不符合 UTF-8")?;
                return Ok(if text.trim().is_empty() {
                    "程序成功退出，无标准输出。".into()
                } else {
                    text
                });
            }
            thread::sleep(Duration::from_millis(10))
        }
    }
}

impl Transport for Session<'_> {
    fn acp_setting_start(&mut self, model: bool) {
        // Initialization has completed. Slow configuration RPCs after a
        // human pause share the original turn deadline, never restart it.
        self.handshake = None;
        if let Some(activity) = &self.prompt_activity {
            let phase = if model {
                "等待助手确认模型 · 问题尚未发送"
            } else {
                "等待助手确认运行模式 · 问题尚未发送"
            };
            activity.progress(Some(phase), None);
        }
    }
    fn acp_prompt_start(&mut self) {
        self.handshake = None;
        if let Some(activity) = self.prompt_activity.take() {
            activity.progress(Some("等待助手响应"), None);
            activity.prompt_start();
        }
    }
    fn send(&mut self, frame: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(frame).map_err(|_| BROKEN)?;
        bytes.push(b'\n');
        if bytes.len() > LIMIT {
            return Err("请求内容过长".into());
        }
        self.write_frame(bytes)
    }
    fn receive(&mut self) -> Result<Value> {
        let mut offset = 0;
        loop {
            self.check()?;
            if let Some(frame) = self.output.frame(&mut offset)? {
                return Ok(frame);
            }
            if !self.read()? {
                return Err(BROKEN.into());
            }
        }
    }
}
#[cfg(all(test, unix))]
mod tests;
