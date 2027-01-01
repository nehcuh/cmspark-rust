//! A single owner, one stdio process and a series of independent approvals.
//! The sender is local to the desktop view or the exact authenticated ACP
//! session. No global pool, auto-reconnect, background replay or persisted IDs.
use super::*;
use crate::protocol::options::{Options, Review};
use ring::digest::{SHA256, digest};
use std::sync::{
    Arc, Mutex, Weak,
    mpsc::{self, Receiver, SyncSender},
};
use zeroize::Zeroizing;
#[cfg(all(test, unix))]
mod tests;

const IDLE: Duration = Duration::from_secs(300);
const MAX: Duration = Duration::from_secs(1800);
pub(super) const CLOSED: &str = "连接已结束，请重新核对后开启新会话。";
const WAIT: Duration = Duration::from_millis(40);

pub(crate) struct Conversation(Arc<Gate>);
#[derive(Clone)]
pub(super) struct Lease {
    gate: Weak<Gate>,
    pub(super) review: Option<Review>,
    resident_only: bool,
}
// A reconnect offer is local to its original gate. No new process runs
// until a new question and this particular connection are reviewed again.
struct Standby {
    cwd: String,
    id: String,
    proof: ring::digest::Digest,
    home: tempfile::TempDir,
    home_id: (u64, u64),
    since: Instant,
}
impl Standby {
    fn fresh(&self) -> bool {
        self.since.elapsed() < IDLE
    }
}
fn home_id(home: &tempfile::TempDir) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let file = std::fs::File::options()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(home.path())
            .ok()?;
        Some(crate::library::directory::stamp(&file).ok()?.id)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = home.path().symlink_metadata().ok()?;
        meta.is_dir().then_some((meta.dev(), meta.ino()))
    }
}
struct Gate {
    provider: String,
    changed: Arc<AtomicBool>,
    settings: Arc<Mutex<Arc<Options>>>,
    standby: Arc<Mutex<Option<Standby>>>,
    closed: Arc<AtomicBool>,
    group: Arc<Mutex<Option<platform::Group>>>,
    busy: AtomicBool,
    tx: SyncSender<Turn>,
}
impl Gate {
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        // The app can exit without another worker tick. Signal the reviewed
        // child's process group synchronously. Resident::drop removes this
        // registration *before* Session can wait and release the leader PID.
        let group = self.group.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(group) = group.as_ref() {
            platform::stop(group);
        }
    }
}
struct Turn {
    program: Program,
    review: Option<Review>,
    resident_only: bool,
    created: Instant,
    auth: Option<(String, Zeroizing<String>)>,
    answer: SyncSender<Result<String>>,
}
impl Drop for Conversation {
    fn drop(&mut self) {
        self.close()
    }
}
impl Conversation {
    pub(crate) fn settings_changed(&self) -> bool {
        self.0.changed.load(Ordering::Acquire)
    }

    pub(crate) fn settings(&self) -> Arc<Options> {
        self.0
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn close(&self) {
        self.0.close()
    }
    #[cfg(all(test, windows))]
    pub(crate) fn disconnect_fixture(&self) {
        // Only for an opt-in integration test's own resident process. Keep
        // the gate alive so the normal idle reader discovers transport loss.
        assert!(!self.0.busy.load(Ordering::Acquire));
        let group = self.0.group.lock().unwrap();
        platform::stop(group.as_ref().expect("resident test process"));
    }
    pub(crate) fn new(p: &profile::Profile) -> Result<Self> {
        Self::spawn(p, None)
    }
    pub(crate) fn resumable(&self) -> bool {
        !self.active()
            && self
                .0
                .standby
                .try_lock()
                .is_ok_and(|v| v.as_ref().is_some_and(Standby::fresh))
    }
    pub(crate) fn resume(&self, p: &profile::Profile) -> Result<Self> {
        if p.mode() != Mode::Agent || p.account()? != self.0.provider || !self.resumable() {
            return Err(protocol::ACP_RESUME.into());
        }
        let previous = self
            .0
            .standby
            .lock()
            .map_err(|_| protocol::ACP_RESUME)?
            .take()
            .ok_or(protocol::ACP_RESUME)?;
        Self::spawn(p, Some(previous))
    }
    fn spawn(p: &profile::Profile, previous: Option<Standby>) -> Result<Self> {
        if p.disabled || p.http() {
            return Err(CLOSED.into());
        }
        let provider = p.account()?;
        let (tx, rx) = mpsc::sync_channel(1);
        let closed = Arc::new(AtomicBool::new(false));
        let stop = closed.clone();
        let group = Arc::new(Mutex::new(None));
        let registration = group.clone();
        let standby = Arc::new(Mutex::new(None));
        let outgoing = standby.clone();
        let settings = Arc::new(Mutex::new(Arc::new(Options::default())));
        let report = settings.clone();
        let changed = Arc::new(AtomicBool::new(false));
        let changes = changed.clone();
        thread::Builder::new()
            .name("tool-conversation".into())
            .spawn(move || {
                let _guard = OnExit(&stop);
                let offer = serve(rx, &stop, &registration, previous, &report, &changes);
                if !stop.load(Ordering::Acquire)
                    && let Ok(mut slot) = outgoing.lock()
                {
                    *slot = offer;
                }
            })
            .map_err(|_| CLOSED)?;
        Ok(Self(Arc::new(Gate {
            provider,
            settings,
            changed,
            standby,
            closed,
            group,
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
        p.review_note(if p.mode == Mode::Agent {
            "\n连续会话 · 沿用同一个本机进程及其上下文。空闲 5 分钟或满 30 分钟关闭。"
        } else {
            "\n连续会话 · 沿用同一个本机进程及其上下文。每轮独立授权，空闲 5 分钟或满 30 分钟关闭。"
        });
        p.lease = Some(Lease {
            gate: Arc::downgrade(&self.0),
            review: None,
            resident_only: false,
        });
        Ok(())
    }
    // A direct follow-up only narrows an already attached ACP turn. Two
    // conversations using the same saved profile still own different gates.
    pub(crate) fn require_resident(&self, p: &mut Prepared) -> Result<()> {
        let lease = p.lease.as_mut().ok_or(CLOSED)?;
        if p.mode != Mode::Agent
            || !matches!(
                &p.route,
                Route::Local(Program {
                    op: Some(Operation::AcpPrompt { .. }),
                    ..
                })
            )
            || !lease.gate.ptr_eq(&Arc::downgrade(&self.0))
            || !lease.active()
            || !self.0.group.try_lock().is_ok_and(|group| group.is_some())
        {
            return Err(CLOSED.into());
        }
        lease.resident_only = true;
        Ok(())
    }
}
impl Lease {
    pub(super) fn active(&self) -> bool {
        self.gate
            .upgrade()
            .is_some_and(|g| !g.closed.load(Ordering::Acquire) && !g.busy.load(Ordering::Acquire))
    }
    pub(super) fn revoke(&self) {
        if let Some(g) = self.gate.upgrade() {
            g.close()
        }
    }
    pub(super) fn execute(
        &self,
        program: Program,
        created: Instant,
        stop: &AtomicBool,
        auth: Option<(&str, &str)>,
    ) -> Result<String> {
        let g = self.gate.upgrade().ok_or(CLOSED)?;
        if g.closed.load(Ordering::Acquire) || g.busy.swap(true, Ordering::AcqRel) {
            return Err(CLOSED.into());
        }
        let _guard = Ready(&g.busy);
        let (answer, rx) = mpsc::sync_channel(1);
        let agent = matches!(&program.op, Some(Operation::AcpPrompt { .. }));
        let auth = auth.map(|(name, value)| (name.to_owned(), Zeroizing::new(value.to_owned())));
        g.tx.try_send(Turn {
            program,
            review: self.review.clone(),
            resident_only: self.resident_only,
            created,
            auth,
            answer,
        })
        .map_err(|_| CLOSED)?;
        loop {
            if stop.load(Ordering::Acquire) {
                self.revoke();
                return Err(CLOSED.into());
            }
            if g.closed.load(Ordering::Acquire) {
                // A failed launch may close the gate before the caller wakes.
                // Preserve its queued diagnostic, never a revoked success.
                if agent && let Ok(Err(error)) = rx.try_recv() {
                    return Err(error);
                }
                return Err(CLOSED.into());
            }
            match rx.recv_timeout(WAIT) {
                Ok(_) if stop.load(Ordering::Acquire) => {
                    self.revoke();
                    return Err(CLOSED.into());
                }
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
    home: Option<tempfile::TempDir>,
    home_id: Option<(u64, u64)>,
    proof: ring::digest::Digest,
    protocol: protocol::Context,
    group: &'a Mutex<Option<platform::Group>>,
}
impl Drop for Resident<'_> {
    fn drop(&mut self) {
        self.group.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

fn serve(
    rx: Receiver<Turn>,
    stop: &AtomicBool,
    group: &Mutex<Option<platform::Group>>,
    mut previous: Option<Standby>,
    settings: &Mutex<Arc<Options>>,
    changed: &AtomicBool,
) -> Option<Standby> {
    let born = Instant::now();
    let mut idle = born;
    let mut current: Option<Resident> = None;
    while !stop.load(Ordering::Acquire) && born.elapsed() < MAX && idle.elapsed() < IDLE {
        let mut turn = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(request) => request,
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(state) = &mut current {
                    let before = state.protocol.options.usage;
                    if state.process.idle(&mut state.protocol).is_err() {
                        break;
                    }
                    if before != state.protocol.options.usage {
                        *settings.lock().ok()? = Arc::new(state.protocol.options.clone());
                    }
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
                    r.process.idle(&mut r.protocol)?;
                    if !r.process.output.buffer.is_empty() {
                        return Err(BROKEN.into());
                    }
                    r
                }
                // The registration seen when the user clicked is only a
                // snapshot. A direct prompt never authorizes a fresh process.
                None if turn.resident_only => return Err(CLOSED.into()),
                None => {
                    let env = turn.auth.as_ref().map(|(n, v)| (n.as_str(), v.as_str()));
                    let (protocol, scratch) = match previous.take() {
                        Some(original) => {
                            if !original.fresh()
                                || original.proof.as_ref() != proof.as_ref()
                                || Some(original.home_id) != home_id(&original.home)
                            {
                                return Err(protocol::ACP_RESUME.into());
                            }
                            (
                                protocol::Context::for_resume(original.cwd, original.id),
                                Some(original.home),
                            )
                        }
                        None => (protocol::Context::default(), None),
                    };
                    let (process, home) = program.start(dir, turn.created, stop, env, scratch)?;
                    let state = current.insert(Resident {
                        process,
                        home_id: home_id(&home),
                        home: Some(home),
                        proof,
                        protocol,
                        group,
                    });
                    *group.lock().unwrap_or_else(|e| e.into_inner()) = Some(state.process.group());
                    state
                }
            };
            if turn.created.elapsed() > Duration::from_secs(90) || stop.load(Ordering::Acquire) {
                return Err(CLOSED.into());
            }
            state.process.until = (Instant::now() + Duration::from_secs(180)).min(born + MAX);
            state.process.diagnostic.clear();
            let op = program.op.take().ok_or(CLOSED)?;
            let agent = matches!(&op, Operation::AcpPrompt { .. });
            state.protocol.review = turn.review.take();
            state.protocol.desktop_permission = program.access.native();
            let result = state
                .process
                .invoke(
                    &mut state.protocol,
                    op,
                    program.activity.as_ref(),
                    turn.auth.as_ref().map(|(_, token)| token.as_str()),
                )
                .map_err(|error| {
                    if agent {
                        state.process.diagnose(error, true)
                    } else {
                        error
                    }
                })?;
            if result.len() > LIMIT {
                return Err("输出超过 1 MiB".into());
            }
            if agent {
                changed.store(state.protocol.settings_changed, Ordering::Release);
                *settings.lock().map_err(|_| CLOSED)? = Arc::new(state.protocol.options.clone());
                if let Some(activity) = &program.activity {
                    activity.report_settings(&state.protocol.options);
                }
            }
            Ok(result)
        })();
        let failed = result.is_err();
        if turn.answer.send(result).is_err() || failed {
            // Never offer a partially executed or unknown prompt for replay.
            return None;
        }
        idle = Instant::now();
    }
    if stop.load(Ordering::Acquire) {
        return None;
    }
    let state = current.as_mut()?;
    let (cwd, id) = state.protocol.resume_offer()?;
    Some(Standby {
        cwd,
        id,
        proof: state.proof,
        home: state.home.take()?,
        home_id: state.home_id?,
        since: Instant::now(),
    })
}
impl Session<'_> {
    pub(super) fn idle(&mut self, protocol: &mut protocol::Context) -> Result<()> {
        // An unsolicited response cannot be attributed to the next turn.
        // Bound server chatter and never allow requests for host capabilities.
        self.drain_stderr();
        if self.exited()? {
            return Err(CLOSED.into());
        }
        let mut bytes = [0; 8192];
        loop {
            match self.stdout.read(&mut bytes) {
                Ok(0) => return Err(BROKEN.into()),
                Ok(n) => self.output.buffer.extend_from_slice(&bytes[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => return Err(BROKEN.into()),
            }
            if self.output.buffer.len() > 64 * 1024 {
                return Err(BROKEN.into());
            }
        }
        let mut budget = 64u32;
        self.until = Instant::now() + Duration::from_secs(1);
        while let Some(end) = self.output.buffer.iter().position(|&b| b == b'\n') {
            budget = budget.checked_sub(1).ok_or(BROKEN)?;
            let frame: Value =
                serde_json::from_slice(&self.output.buffer[..end]).map_err(|_| BROKEN)?;
            self.output.buffer.drain(..=end);
            if frame["jsonrpc"] != "2.0"
                || frame.get("result").is_some()
                || frame.get("error").is_some()
            {
                return Err(BROKEN.into());
            }
            let op = frame["method"].as_str().ok_or(BROKEN)?;
            if op == "session/update" {
                if !protocol.discard_idle_usage(&frame) {
                    return Err(BROKEN.into());
                }
            } else if let Some(id) = frame.get("id") {
                self.send(&protocol::control_reply(op, id)?)?;
                if matches!(op, "session/request_permission" | "request_permission") {
                    // No active turn owns this request. Don't allow its
                    // result or a retry to become the next turn's data.
                    return Err(BROKEN.into());
                }
            } else if !op.starts_with("notifications/") {
                return Err(BROKEN.into());
            }
        }
        Ok(())
    }
}

#[test]
fn direct_followup_cannot_be_the_first_turn_even_if_it_reaches_the_worker() {
    let dir = fixture_project();
    let p = profile::Profile::new(
        "agent",
        profile::Target::Program {
            agent: true,
            program: std::env::current_exe().unwrap(),
            root: dir.path().to_owned(),
            args: r#"["--list"]"#.into(),
        },
        false,
        "",
        "",
    )
    .unwrap();
    let link = Conversation::new(&p).unwrap();
    let mut turn = p.prepare(Mode::Agent, "继续", "").unwrap();
    assert!(link.require_resident(&mut turn).is_err());
    link.attach(&mut turn).unwrap();
    assert!(link.require_resident(&mut turn).is_err());
    // Exercise the final guard independently of the UI-time check.
    turn.lease.as_mut().unwrap().resident_only = true;
    assert_eq!(turn.execute(&AtomicBool::new(false)).unwrap_err(), CLOSED);
    assert!(!link.active());
}
