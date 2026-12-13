//! A prepared invocation is immutable, short-lived and consumed exactly once.
//! No command strings, inherited provider environment, retries or model-to-OS dispatch.
use crate::{
    Result,
    library::policy,
    protocol::{self, Operation, Transport},
};
use serde_json::Value;
mod conversation;
pub(crate) mod profile;
pub(crate) use conversation::Conversation;
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawFd,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, ChildStderr, ChildStdout, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const CHANGED: &str = "程序或目录已变化，请重新核对。";
const BROKEN: &str = "子进程响应中断，请检查程序与启动参数。";
const LIMIT: usize = 1024 * 1024;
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
fn identity(p: &Path, directory: bool) -> Result<Identity> {
    if !p.is_absolute() || p.canonicalize().as_deref().ok() != Some(p) {
        return Err(CHANGED.into());
    }
    let m = p.symlink_metadata().map_err(|_| CHANGED)?;
    if directory {
        if !m.is_dir() || policy::root(p).is_none() {
            return Err("请选择单独的工作目录，不能选择主目录、隐藏或系统目录。".into());
        }
    } else if !m.is_file() || m.mode() & 0o111 == 0 || m.mode() & 0o6002 != 0 {
        return Err("请选择有执行权限且不可由所有人改写的普通程序。".into());
    }
    Ok(Identity {
        dev: m.dev(),
        ino: m.ino(),
        stamp: (!directory).then_some((m.ctime(), m.ctime_nsec(), m.len())),
    })
}
fn unsafe_text(s: &str) -> bool {
    s.chars().any(char::is_control) || unsafe_body(s)
}
fn unsafe_body(s: &str) -> bool {
    s.chars().any(|ch|(ch.is_control()&&!matches!(ch,'\r'|'\n'|'\t'))||matches!(ch,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
}

fn unsafe_json(value: &Value) -> bool {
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
    route: Route,
    created: Instant,
    credential: Option<profile::Credential>,
    provider: Option<String>,
    lease: Option<conversation::Lease>,
}
enum Route {
    Local(Program),
    Http(protocol::http::Destination, Operation),
}
struct Program {
    root: PathBuf,
    exe: PathBuf,
    selected: PathBuf,
    args: Vec<String>,
    op: Option<Operation>,
    before: (Identity, Identity),
}
impl Prepared {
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
                exe,
                selected,
                root,
                args,
                op,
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
            route,
            created: Instant::now(),
            credential: None,
            provider: None,
            lease: None,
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
    pub fn can_confirm(&self, ticket: uuid::Uuid, clicks: usize) -> bool {
        self.ticket == ticket
            && clicks <= 1
            && self.created.elapsed() >= Duration::from_millis(550)
            && self.created.elapsed() < Duration::from_secs(90)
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
        if stop.load(Ordering::Acquire) {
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
        if let Some(token) = &secret {
            // A tool may echo a key on stderr or in an otherwise valid reply.
            // No raw diagnostics or reflected key enters the job journal or UI.
            return match result {
                Ok(body) if !body.contains(token.as_str()) => Ok(body),
                Ok(_) => Err("服务返回了本次凭据，已隐藏响应。".into()),
                Err(_) => Err(
                    "已停止或服务未能完成，凭据相关诊断已隐藏。操作可能已生效，请先核对。".into(),
                ),
            };
        }
        result
    }
}
impl Program {
    fn directory(&self) -> Result<File> {
        let root = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.root)
            .map_err(|_| CHANGED)?;
        let meta = root.metadata().map_err(|_| CHANGED)?;
        if (meta.dev(), meta.ino()) != (self.before.1.dev, self.before.1.ino)
            || (identity(&self.exe, false)?, identity(&self.root, true)?) != self.before
        {
            return Err(CHANGED.into());
        }
        if self.selected.canonicalize().as_ref().ok() != Some(&self.exe) {
            return Err(CHANGED.into());
        }
        Ok(root)
    }
    fn start<'a>(
        &self,
        root: File,
        created: Instant,
        stop: &'a AtomicBool,
        credential: Option<(&str, &str)>,
    ) -> Result<(Session<'a>, tempfile::TempDir)> {
        // Isolate program caches and temporary files without disclosing the
        // user's real home directory, credentials, or environment.
        let scratch = tempfile::Builder::new()
            .prefix("cmspark-tool-")
            .tempdir()
            .map_err(|_| "无法创建临时工作目录。")?;
        // Keep the reviewed binary as exec target, but preserve argv[0] for
        // virtual environments and multi-call executables.
        let mut cmd = Command::new(&self.exe);
        cmd.arg0(&self.selected);
        cmd.env_clear().env("TMPDIR", scratch.path());
        if self.op.is_some() {
            cmd.env("HOME", scratch.path());
            if let Some((name, token)) = credential {
                cmd.env(name, token);
            }
        }
        cmd.args(&self.args)
            .process_group(0)
            .env(
                "PATH",
                "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin",
            )
            .env("LANG", "en_US.UTF-8")
            .env("PWD", &self.root)
            .stdin(if self.op.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // SAFETY: the directory descriptor is owned until exec. fchdir is
        // async-signal-safe and binds the child to the reviewed directory.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fchdir(root.as_raw_fd()) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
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
        let (mut process, _scratch) = self.start(self.directory()?, created, stop, credential)?;
        let outcome = if let Some(op) = self.op {
            let result = protocol::run(op, &mut process);
            process.finish_protocol();
            result
        } else {
            process.terminal()
        };
        let text = outcome.map_err(|error| process.diagnose(error))?;
        if text.len() > LIMIT {
            return Err("输出超过 1 MiB".into());
        }
        Ok(text)
    }
}

struct Session<'a> {
    child: Child,
    stdout: ChildStdout,
    stderr: ChildStderr,
    diagnostic: zeroize::Zeroizing<Vec<u8>>,
    buffer: Vec<u8>,
    total: usize,
    until: Instant,
    stop: &'a AtomicBool,
    reaped: bool,
}
fn nonblocking(fd: &impl AsRawFd) -> Result<()> {
    // SAFETY: fd belongs to a live pipe on this worker.
    let rc = unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        if flags < 0 {
            -1
        } else {
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK)
        }
    };
    if rc < 0 {
        Err("无法配置子进程管道".into())
    } else {
        Ok(())
    }
}
impl<'a> Session<'a> {
    fn launch(mut cmd: Command, stop: &'a AtomicBool) -> Result<Self> {
        let mut child = cmd
            .spawn()
            .map_err(|_| "进程启动失败，请核对系统授权与程序路径。")?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let s = Self {
            stderr,
            diagnostic: Default::default(),
            child,
            stdout,
            buffer: vec![],
            total: 0,
            until: Instant::now() + Duration::from_secs(180),
            stop,
            reaped: false,
        };
        nonblocking(&s.stdout)?;
        nonblocking(&s.stderr)?;
        if let Some(tx) = &s.child.stdin {
            nonblocking(tx)?
        }
        Ok(s)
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
    fn diagnose(&mut self, error: String) -> String {
        self.drain_stderr();
        let Ok(diagnostic) = std::str::from_utf8(&self.diagnostic) else {
            return error;
        };
        let note = if diagnostic.contains("ModuleNotFoundError")
            || diagnostic.contains("Cannot find module")
        {
            "请检查程序的虚拟环境与模块依赖。"
        } else if diagnostic.contains("No such file") || diagnostic.contains("command not found") {
            "请检查文件路径与运行环境。"
        } else if diagnostic.contains("Permission denied")
            || diagnostic.contains("Operation not permitted")
        {
            "请检查所选程序与文件的访问权限。"
        } else if diagnostic.contains("unrecognized argument")
            || diagnostic.contains("unknown option")
        {
            "程序不接受当前启动参数。"
        } else {
            return error;
        };
        format!("{error} {note}")
    }
    fn check(&self) -> Result<()> {
        if self.stop.load(Ordering::Acquire) {
            Err("已停止。程序可能已产生外部更改，请核对。".into())
        } else if Instant::now() > self.until {
            Err("进程等待超时，已请求停止。".into())
        } else {
            Ok(())
        }
    }
    // Observe an exited child without releasing its PID. All process-group
    // signals must precede wait(), even when the leader already exited.
    fn exited(&self) -> Result<bool> {
        // SAFETY: waitid writes a siginfo_t for our unreaped child only.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let pid = self.child.id();
            if libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ) == 0
            {
                Ok(info.si_pid() == pid as libc::pid_t)
            } else if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err("无法核对程序的退出状态".into())
            }
        }
    }
    fn signal_group(&self, signal: libc::c_int) {
        let id = self.child.id() as libc::pid_t;
        if id > 1 && !self.reaped {
            // SAFETY: this process group was created for the unreaped leader.
            unsafe {
                libc::kill(-id, signal);
            }
        }
    }
    fn reap(&mut self) -> Result<std::process::ExitStatus> {
        self.signal_group(libc::SIGKILL);
        let _ = self.child.kill();
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().map_err(|_| BROKEN)? {
                self.reaped = true;
                return Ok(status);
            }
            if start.elapsed() >= Duration::from_secs(1) {
                // Never block UI shutdown on an uninterruptible kernel wait.
                // Still reap our own child if the kernel releases it later.
                let pid = self.child.id() as libc::pid_t;
                self.reaped = true;
                let _ = thread::Builder::new()
                    .name("program-reaper".into())
                    .spawn(move || {
                        // SAFETY: ownership of this unreaped child is transferred once.
                        while unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) } < 0
                            && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
                        {
                        }
                    });
                return Err("程序退出等待超时，请核对相关进程。".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
    fn finish_protocol(&mut self) {
        drop(self.child.stdin.take());
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(350) && self.check().is_ok() {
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
                Ok(n) => {
                    self.total += n;
                    if self.total > LIMIT {
                        return Err("程序输出超过 1 MiB，已停止。".into());
                    }
                    self.buffer.extend_from_slice(&chunk[..n]);
                    return Ok(true);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // A background grandchild may still hold stdout after the
                    // reviewed parent exits. Never wait on it for three minutes.
                    if self.exited()? {
                        // Drain the race between EAGAIN and waitid before EOF.
                        match self.stdout.read(&mut chunk) {
                            Ok(n) if n > 0 => {
                                self.total += n;
                                if self.total > LIMIT {
                                    return Err("输出超过 1 MiB".into());
                                }
                                self.buffer.extend_from_slice(&chunk[..n]);
                                return Ok(true);
                            }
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
                let text = String::from_utf8(std::mem::take(&mut self.buffer))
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
    fn send(&mut self, frame: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(frame).map_err(|_| BROKEN)?;
        bytes.push(b'\n');
        if bytes.len() > LIMIT {
            return Err("请求内容过长".into());
        }
        let mut remaining = &bytes[..];
        while !remaining.is_empty() {
            self.check()?;
            self.drain_stderr();
            match self.child.stdin.as_mut().ok_or(BROKEN)?.write(remaining) {
                Ok(0) => return Err(BROKEN.into()),
                Ok(n) => remaining = &remaining[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(BROKEN.into()),
            }
        }
        Ok(())
    }
    fn receive(&mut self) -> Result<Value> {
        let mut offset = 0;
        loop {
            self.check()?;
            if let Some(i) = self.buffer[offset..].iter().position(|c| *c == b'\n') {
                let n = offset + i;
                let frame = serde_json::from_slice(&self.buffer[..n])
                    .map_err(|_| "服务未返回有效的 JSON 行")?;
                self.buffer.drain(..=n);
                return Ok(frame);
            }
            offset = self.buffer.len();
            if !self.read()? {
                return Err(BROKEN.into());
            }
        }
    }
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        if !self.reaped {
            drop(self.child.stdin.take());
            if matches!(self.exited(), Ok(false)) {
                self.signal_group(libc::SIGTERM);
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(100)
                    && matches!(self.exited(), Ok(false))
                {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            let _ = self.reap();
        }
    }
}
#[cfg(test)]
mod tests;
