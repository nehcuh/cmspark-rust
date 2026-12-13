//! A single owner, one stdio process and a series of independent approvals.
//! The sender is local to the desktop view or the exact authenticated ACP
//! session. No global pool, auto-reconnect, background replay or persisted IDs.
use super::*;
use ring::digest::{SHA256, digest};
use std::sync::{
    Arc, Weak,
    mpsc::{self, Receiver, SyncSender},
};
use zeroize::Zeroizing;

const IDLE: Duration = Duration::from_secs(300);
const MAX: Duration = Duration::from_secs(1800);
const CLOSED: &str = "连接已结束，请重新核对后开启新会话。";
const WAIT: Duration = Duration::from_millis(40);

pub(crate) struct Conversation(Arc<Gate>);
#[derive(Clone)]
pub(super) struct Lease(Weak<Gate>);
struct Gate {
    provider: String,
    closed: Arc<AtomicBool>,
    busy: AtomicBool,
    tx: SyncSender<Turn>,
}
struct Turn {
    program: Program,
    created: Instant,
    auth: Option<(String, Zeroizing<String>)>,
    answer: SyncSender<Result<String>>,
}
impl Drop for Conversation {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::Release);
    }
}
impl Conversation {
    pub(crate) fn new(p: &profile::Profile) -> Result<Self> {
        if p.disabled || p.http() {
            return Err(CLOSED.into());
        }
        let provider = p.account()?;
        let (tx, rx) = mpsc::sync_channel(1);
        let closed = Arc::new(AtomicBool::new(false));
        let stop = closed.clone();
        thread::Builder::new()
            .name("tool-conversation".into())
            .spawn(move || {
                let _guard = OnExit(&stop);
                serve(rx, &stop);
            })
            .map_err(|_| CLOSED)?;
        Ok(Self(Arc::new(Gate {
            provider,
            closed,
            busy: AtomicBool::new(false),
            tx,
        })))
    }
    pub(crate) fn active(&self) -> bool {
        !self.0.closed.load(Ordering::Acquire)
    }
    pub(crate) fn attach(&self, p: &mut Prepared) -> Result<()> {
        if !self.active()
            || self.0.busy.load(Ordering::Acquire)
            || p.mode == Mode::Terminal
            || p.via_http()
            || p.provider.as_ref() != Some(&self.0.provider)
            || p.lease.is_some()
        {
            return Err(CLOSED.into());
        }
        p.preview.push_str("\n连续会话 · 沿用同一个本机进程及其上下文。每轮独立授权，空闲 5 分钟或满 30 分钟关闭。");
        p.lease = Some(Lease(Arc::downgrade(&self.0)));
        Ok(())
    }
}
impl Lease {
    pub(super) fn revoke(&self) {
        if let Some(g) = self.0.upgrade() {
            g.closed.store(true, Ordering::Release)
        }
    }
    pub(super) fn execute(
        &self,
        program: Program,
        created: Instant,
        stop: &AtomicBool,
        auth: Option<(&str, &str)>,
    ) -> Result<String> {
        let g = self.0.upgrade().ok_or(CLOSED)?;
        if g.closed.load(Ordering::Acquire) || g.busy.swap(true, Ordering::AcqRel) {
            return Err(CLOSED.into());
        }
        let _guard = Ready(&g.busy);
        let (answer, rx) = mpsc::sync_channel(1);
        let auth = auth.map(|(name, value)| (name.to_owned(), Zeroizing::new(value.to_owned())));
        g.tx.try_send(Turn {
            program,
            created,
            auth,
            answer,
        })
        .map_err(|_| CLOSED)?;
        loop {
            if stop.load(Ordering::Acquire) || g.closed.load(Ordering::Acquire) {
                self.revoke();
                return Err(CLOSED.into());
            }
            match rx.recv_timeout(WAIT) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Err(CLOSED.into()),
            }
        }
    }
}
struct OnExit<'a>(&'a AtomicBool);
impl Drop for OnExit<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release)
    }
}
struct Ready<'a>(&'a AtomicBool);
impl Drop for Ready<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release)
    }
}

struct Resident<'a> {
    process: Session<'a>,
    _home: tempfile::TempDir,
    proof: ring::digest::Digest,
    protocol: protocol::Context,
}

fn serve(rx: Receiver<Turn>, stop: &AtomicBool) {
    let born = Instant::now();
    let mut idle = born;
    let mut current: Option<Resident> = None;
    while !stop.load(Ordering::Acquire) && born.elapsed() < MAX && idle.elapsed() < IDLE {
        let mut turn = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(request) => request,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(state) = &mut current
                    && state.process.idle().is_err()
                {
                    break;
                }
                continue;
            }
        };
        if stop.load(Ordering::Acquire) || born.elapsed() >= MAX || idle.elapsed() >= IDLE {
            break;
        }
        let result = (|| -> Result<String> {
            let program = &mut turn.program;
            let dir = program.directory()?;
            // Compare the reviewed executable, cwd, arguments and the value
            // freshly returned by this profile's credential lookup every turn.
            let mut hash = ring::digest::Context::new(&SHA256);
            hash.update(
                &serde_json::to_vec(&(
                    &program.exe,
                    &program.root,
                    &program.selected,
                    &program.before,
                    &program.args,
                ))
                .map_err(|_| CHANGED)?,
            );
            if let Some((name, value)) = &turn.auth {
                hash.update(name.as_bytes());
                hash.update(digest(&SHA256, value.as_bytes()).as_ref());
            }
            let proof = hash.finish();
            let state = match &mut current {
                Some(r) => {
                    if proof.as_ref() != r.proof.as_ref() {
                        return Err(CHANGED.into());
                    }
                    r.process.idle()?;
                    r
                }
                None => {
                    let env = turn.auth.as_ref().map(|(n, v)| (n.as_str(), v.as_str()));
                    let (process, home) = program.start(dir, turn.created, stop, env)?;
                    current.insert(Resident {
                        process,
                        _home: home,
                        proof,
                        protocol: protocol::Context::default(),
                    })
                }
            };
            if turn.created.elapsed() > Duration::from_secs(90) || stop.load(Ordering::Acquire) {
                return Err(CLOSED.into());
            }
            state.process.until = (Instant::now() + Duration::from_secs(180)).min(born + MAX);
            state.process.total = 0;
            state.process.diagnostic.clear();
            let result = state
                .protocol
                .run(program.op.take().ok_or(CLOSED)?, &mut state.process)?;
            if result.len() > LIMIT {
                return Err("输出超过 1 MiB".into());
            }
            Ok(result)
        })();
        let failed = result.is_err();
        if turn.answer.send(result).is_err() || failed {
            break;
        }
        idle = Instant::now();
    }
}
impl Session<'_> {
    fn idle(&mut self) -> Result<()> {
        // An unsolicited response cannot be attributed to the next turn.
        // Bound server chatter and never allow requests for host capabilities.
        self.drain_stderr();
        if self.exited()? {
            return Err(CLOSED.into());
        }
        let mut bytes = [0; 8192];
        match self.stdout.read(&mut bytes) {
            Ok(0) => return Err(BROKEN.into()),
            Ok(n) => self.buffer.extend_from_slice(&bytes[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => return Err(BROKEN.into()),
        }
        if self.buffer.len() > LIMIT {
            return Err(BROKEN.into());
        }
        while let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
            let frame: Value = serde_json::from_slice(&self.buffer[..end]).map_err(|_| BROKEN)?;
            self.buffer.drain(..=end);
            if frame["jsonrpc"] != "2.0"
                || frame.get("result").is_some()
                || frame.get("error").is_some()
            {
                return Err(BROKEN.into());
            }
            let op = frame["method"].as_str().ok_or(BROKEN)?;
            if let Some(id) = frame.get("id") {
                self.send(&protocol::control_reply(op, id)?)?;
            } else if !op.starts_with("notifications/") {
                return Err(BROKEN.into());
            }
        }
        Ok(())
    }
}
