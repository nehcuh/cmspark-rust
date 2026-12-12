//! A prepared invocation is immutable, short-lived and consumed exactly once.
//! No command strings, inherited provider environment, retries or model-to-OS dispatch.
use crate::{
    Result,
    library::policy,
    protocol::{self, Operation, Transport},
};
use serde_json::Value;
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawFd,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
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
#[derive(Debug, PartialEq, Eq)]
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
    s.chars().any(|ch|ch.is_control()||matches!(ch,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
}

fn unsafe_json(value: &Value) -> bool {
    let forbidden = |s: &str| unsafe_text(s) || policy::sensitive(&s.to_lowercase());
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
    root: PathBuf,
    exe: PathBuf,
    args: Vec<String>,
    op: Option<Operation>,
    before: (Identity, Identity),
    created: Instant,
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
        let exe = exe.canonicalize().map_err(|_| "未找到所选程序")?;
        let root = root.canonicalize().map_err(|_| "未找到工作目录")?;
        let before = (identity(&exe, false)?, identity(&root, true)?);
        let (Some(program), Some(cwd)) = (exe.to_str(), root.to_str()) else {
            return Err("路径需要使用 UTF-8".into());
        };
        if [program, cwd, args, target, data]
            .iter()
            .any(|s| s.len() > 8192 || unsafe_text(s))
        {
            return Err("输入过长或包含不可见控制字符。".into());
        }
        let args: Vec<String> =
            serde_json::from_str(if args.trim().is_empty() { "[]" } else { args })
                .map_err(|_| "参数应为 JSON 字符串数组")?;
        if args.len() > 64 || args.iter().any(|a| unsafe_text(a)) {
            return Err("请限制为 64 个以内的普通参数。".into());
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
        let mut preview = format!(
            "{}\n程序  {}\n工作目录  {}\n启动参数  {}",
            mode.label(),
            program,
            cwd,
            serde_json::to_string(&args).map_err(|_| "无效参数")?
        );
        if !matches!(mode, Mode::Terminal | Mode::List) {
            preview.push_str(&format!("\n目标  {target}"))
        }
        if let Some(Operation::McpCall { arguments, .. } | Operation::McpPrompt { arguments, .. }) =
            &op
        {
            preview.push_str(&format!("\n内容  {arguments}"))
        }
        if preview.len() > 8192 || policy::sensitive(&preview.to_lowercase()) {
            return Err("请移除可能的密钥或过长的内容。".into());
        }
        Ok(Self {
            ticket: uuid::Uuid::new_v4(),
            mode,
            exe,
            root,
            args,
            op,
            before,
            preview,
            created: Instant::now(),
        })
    }
    pub fn can_confirm(&self, ticket: uuid::Uuid, clicks: usize) -> bool {
        self.ticket == ticket
            && clicks <= 1
            && self.created.elapsed() >= Duration::from_millis(550)
            && self.created.elapsed() < Duration::from_secs(90)
    }
    pub fn execute(self, stop: &AtomicBool) -> Result<String> {
        if stop.load(Ordering::Acquire) {
            return Err("已取消".into());
        }
        if self.created.elapsed() > Duration::from_secs(90) {
            return Err("确认已超时，请再次核对。".into());
        }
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
        let mut cmd = Command::new(&self.exe);
        cmd.args(&self.args)
            .process_group(0)
            .env_clear()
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
            .stderr(Stdio::null());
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
        if stop.load(Ordering::Acquire) || self.created.elapsed() > Duration::from_secs(90) {
            return Err("已取消或本次确认已过期。".into());
        }
        let mut process = Session::launch(cmd, stop)?;
        let text = if let Some(op) = self.op {
            protocol::run(op, &mut process)?
        } else {
            process.terminal()?
        };
        if text.len() > LIMIT {
            return Err("输出超过 1 MiB".into());
        }
        Ok(text)
    }
}

struct Session<'a> {
    child: Child,
    stdout: ChildStdout,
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
        let s = Self {
            child,
            stdout,
            buffer: vec![],
            total: 0,
            until: Instant::now() + Duration::from_secs(180),
            stop,
            reaped: false,
        };
        nonblocking(&s.stdout)?;
        if let Some(tx) = &s.child.stdin {
            nonblocking(tx)?
        }
        Ok(s)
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
    fn read(&mut self) -> Result<bool> {
        let mut chunk = [0u8; 16384];
        loop {
            self.check()?;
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
            if let Some(status) = self.child.try_wait().map_err(|_| BROKEN)? {
                self.reaped = true;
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
            let id = self.child.id() as libc::pid_t;
            if id > 1 {
                // SAFETY: this child leads its own process group. It has not
                // been reaped, so its id cannot yet have been recycled.
                unsafe {
                    libc::kill(-id, libc::SIGKILL);
                }
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
#[cfg(test)]
mod tests;
