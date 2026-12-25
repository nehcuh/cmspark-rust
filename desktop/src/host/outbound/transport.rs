//! The stdio adapter has no browser or profile privileges of its own. Each
//! request goes to the current desktop instance with fresh authentication.
//! Only the desktop knows the installed grant and its current task scope.
use crate::{Event, Result, data_path};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::Duration,
};
use uuid::Uuid;
use zeroize::Zeroizing;

mod ipc;
mod protocol;
pub(super) use ipc::Server;
#[cfg(test)]
mod tests;

const NO_GRANT: &str = "请在 CMspark 中登记此助手，并使用该助手的专用配置。";
const OFFLINE: &str = "无法确认本机 CMspark 服务，请检查应用是否已启动、助手是否已授权。";
const UNKNOWN: &str = "未收到最终回执，请先人工核对页面状态。不会自动重试。";
const INVALID: &str = "请求格式不受支持。";
const MAX_LINE: usize = 128 * 1024;
const MAX_ID: usize = 128;

pub(crate) struct Request {
    pub grant_hash: String,
    pub session: Uuid,
    pub id: String,
    pub method: String,
    pub params: Value,
    pub cancel: Arc<AtomicBool>,
    pub dispatch_gate: Arc<std::sync::Mutex<Option<Arc<std::sync::atomic::AtomicU8>>>>,
    pub reply: SyncSender<Result<Value>>,
}

impl Request {
    /// Bind the active stage's atomic dispatch gate to this request so IPC
    /// disconnect cancellation and final dispatch compete atomically on the
    /// exact same `AtomicU8` state transition (R7-P0-04).
    pub(crate) fn bind_dispatch_gate(&self, gate: Arc<std::sync::atomic::AtomicU8>) {
        if self.cancel.load(Ordering::Acquire) {
            let _ = crate::host::try_expire_dispatch_gate(&gate);
        }
        *self.dispatch_gate.lock().unwrap_or_else(|e| e.into_inner()) = Some(gate.clone());
        if self.cancel.load(Ordering::Acquire) {
            let _ = crate::host::try_expire_dispatch_gate(&gate);
        }
    }

    /// Atomically cancel this request AND expire any currently bound dispatch
    /// gate (`GATE_PREPARING -> GATE_CANCELLED`) so `commit_prepared_frame`
    /// cannot race past cancellation (R7-P0-04).
    pub(crate) fn cancel_now(&self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(gate) = self
            .dispatch_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = crate::host::try_expire_dispatch_gate(gate);
        }
    }
}

struct Client {
    dir: PathBuf,
    grant: Zeroizing<String>,
    session: Uuid,
}

pub(super) fn valid_grant(token: &str) -> bool {
    token.strip_prefix("cmg_").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    })
}

impl Client {
    fn load() -> Result<Self> {
        let grant = Zeroizing::new(std::env::var("CMSPARK_OUTBOUND_GRANT").map_err(|_| NO_GRANT)?);
        if !valid_grant(&grant) {
            return Err(NO_GRANT.into());
        }
        let dir = data_path(|name| std::env::var_os(name).map(PathBuf::from)).ok_or(OFFLINE)?;
        Ok(Self {
            dir,
            grant,
            session: Uuid::new_v4(),
        })
    }
    fn simple(&self, method: &str) -> Result<Value> {
        self.request(method, json!({}), &AtomicBool::new(false))
    }
}

// The user-visible command has no token option: secrets do not belong in argv.
// Return silently for every other invocation, including normal GUI startup.
pub(crate) fn cli() {
    let mut args = std::env::args_os().skip(1);
    let check = match args.next().as_deref().and_then(|v| v.to_str()) {
        Some("mcp-serve") => false,
        Some("mcp-check") => true,
        _ => return,
    };
    let result = if args.next().is_some() {
        Err(INVALID.into())
    } else {
        Client::load().and_then(|client| {
            if check {
                let status = client.simple("status")?;
                let _ = client.simple("close");
                emit(&status)
            } else {
                serve_stdio(Arc::new(client))
            }
        })
    };
    if let Err(reason) = result {
        let _ = writeln!(io::stderr().lock(), "CMspark MCP · {reason}");
        std::process::exit(1);
    }
    std::process::exit(0);
}

fn emit(frame: &Value) -> Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "{frame}")
        .and_then(|_| output.flush())
        .map_err(|_| OFFLINE.into())
}

enum Input {
    Frame(std::result::Result<Value, ()>),
    Done(Value, Result<Value>),
    End,
}

fn read_line(reader: &mut impl BufRead) -> io::Result<Option<std::result::Result<Value, ()>>> {
    let mut line = Zeroizing::new(Vec::new());
    loop {
        let data = match reader.fill_buf() {
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if data.is_empty() {
            return Ok(None); // never run a truncated command
        }
        let end = data.iter().position(|&b| b == b'\n');
        let n = end.unwrap_or(data.len());
        if line.len() + n > MAX_LINE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        line.extend_from_slice(&data[..n]);
        reader.consume(n + usize::from(end.is_some()));
        if end.is_some() {
            return Ok(Some(serde_json::from_slice(&line).map_err(|_| ())));
        }
    }
}

fn serve_stdio(client: Arc<Client>) -> Result<()> {
    let (tx, rx) = mpsc::sync_channel(8);
    let reader = tx.clone();
    thread::Builder::new()
        .name("mcp-input".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            while let Ok(Some(frame)) = read_line(&mut stdin) {
                if reader.send(Input::Frame(frame)).is_err() {
                    return;
                }
            }
            let _ = reader.send(Input::End);
        })
        .map_err(|_| OFFLINE)?;
    let mut rpc = protocol::Rpc::default();
    let outcome = rpc.process(&client, tx, rx, emit);
    rpc.shutdown(&client);
    outcome
}
