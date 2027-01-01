//! Opt-in loopback endpoint for the extension service worker. Authentication and
//! the bounded per-client writer live here. Application RPCs stay on the UI thread.
#[cfg(test)]
pub(crate) mod fixture;
pub(super) mod key;
mod session;
#[cfg(test)]
mod tests;

use crate::Event;
use async_channel::Sender;
use serde_json::Value;
use std::{
    collections::HashMap,
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub const PORT: u16 = 23401;
/// Ordered for first pairing only. Existing connections stay on their approved port.
pub(crate) const PAIRING_PORTS: &[u16] = &[PORT, 23402, 23403];
const MAX_PENDING: usize = 8;
const MAX_CLIENTS: usize = 8;
pub(super) const MAX_MSG: usize = 10 * 1024 * 1024;
const MAX_OUTBOX: usize = 256;
const POLL: Duration = Duration::from_millis(25);
static NEXT_PEER: AtomicU64 = AtomicU64::new(1);

pub enum Update {
    Enrolled(String),
    Connect {
        peer: u64,
        surface: &'static str,
        client_instance_id: String,
    },
    Frame(u64, Value, Credit),
    Disconnect(u64),
}

pub struct Server {
    dir: PathBuf,
    port: u16,
    key: Arc<Zeroizing<String>>,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

enum Access<'a> {
    Fixed(&'a str),
    Resume(&'a str, Zeroizing<String>),
    First(Duration),
    Replace(key::Pairing),
    MovePort(key::Pairing),
}

pub(crate) fn valid_extension(extension: &str) -> bool {
    extension.len() == 32 && extension.bytes().all(|b| matches!(b, b'a'..=b'p'))
}

#[derive(Default)]
struct PeerTable {
    active: HashMap<u64, Peer>,
    disconnected: std::collections::HashSet<u64>,
}

impl std::ops::Deref for PeerTable {
    type Target = HashMap<u64, Peer>;
    fn deref(&self) -> &Self::Target {
        &self.active
    }
}

impl std::ops::DerefMut for PeerTable {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.active
    }
}

impl PeerTable {
    /// Atomically remove a peer, immediately tripping every bound worker cancel
    /// handle, and mark it disconnected ONLY when it completed authentication AND
    /// UI registration (`R17-P1-06`, `R17-P2-09`, `R18-P1-05`, `R18-P2-06`).
    fn remove_peer(&mut self, peer: u64) -> bool {
        let Some(removed) = self.active.remove(&peer) else {
            return false;
        };
        for weak in &removed.cancels {
            if let Some(cancel) = weak.upgrade() {
                cancel.store(true, Ordering::Release);
            }
        }
        if removed.authenticated && removed.ui_registered {
            self.disconnected.insert(peer);
        }
        true
    }

    fn clear_peers(&mut self) {
        for (id, peer) in self.active.drain() {
            for weak in &peer.cancels {
                if let Some(cancel) = weak.upgrade() {
                    cancel.store(true, Ordering::Release);
                }
            }
            if peer.authenticated && peer.ui_registered {
                self.disconnected.insert(id);
            }
        }
    }
}

struct Shared {
    extension: OnceLock<String>,
    // A port move is not permission to replace the extension.
    enrollment_origin: Option<String>,
    enrollment: Option<(PathBuf, Instant)>,
    replacing: Mutex<Option<key::Pairing>>,
    tx: Sender<Event>,
    closing: AtomicBool,
    peers: Mutex<PeerTable>,
    auth_epoch: AtomicU64,
    key: Mutex<Arc<Zeroizing<String>>>,
}

struct Peer {
    socket: TcpStream,
    authenticated: bool,
    ui_registered: bool,
    pending: Arc<AtomicUsize>,
    queue: SyncSender<Outbound>,
    // Weak handles auto-expire when a turn ends, avoiding unbounded growth or
    // duplicate registrations over persistent connections (`R19-P2-05`).
    cancels: Vec<std::sync::Weak<AtomicBool>>,
}

// Lifetime accounting for each direction of one connection. A frame keeps
// its charge while queued, during GPUI dispatch or a partial socket write,
// and releases it on every failure path including rotation/disconnect.
pub struct Credit {
    used: Arc<AtomicUsize>,
    cost: usize,
}

impl Credit {
    fn reserve(used: &Arc<AtomicUsize>, cost: usize) -> Self {
        used.fetch_add(cost, Ordering::AcqRel);
        Self {
            used: used.clone(),
            cost,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self::reserve(&Arc::new(AtomicUsize::new(0)), 1)
    }
}

impl Drop for Credit {
    fn drop(&mut self) {
        self.used.fetch_sub(self.cost, Ordering::AcqRel);
    }
}

struct Outbound {
    frame: String,
    credit: Credit,
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

fn bind_pairing_port(ports: &[u16]) -> Result<TcpListener, String> {
    // Only isolated tests use OS-assigned ports or temporarily occupied fixtures.
    if ports.is_empty()
        || ports.iter().any(|&port| {
            (port != 0 && port < 1024) || (!cfg!(test) && !PAIRING_PORTS.contains(&port))
        })
    {
        return Err("请选择主端口或备用端口。".into());
    }
    for &port in ports {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(listener) => return Ok(listener),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(_) => {
                return Err(format!(
                    "无法在本机端口 {port} 开启连接，请检查本机网络权限。"
                ));
            }
        }
    }
    if let [port] = ports {
        Err(format!(
            "本机端口 {port} 已占用。请在「浏览器扩展」的高级设置中选择其他端口配对。"
        ))
    } else {
        let names = ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join("、");
        Err(format!(
            "本机端口 {names} 均已占用。请在任一端口可用后重试。"
        ))
    }
}

impl Server {
    /// The caller holds the native Store's exclusive lock on this directory.
    pub fn start(
        dir: &Path,
        port: u16,
        extension: &str,
        tx: Sender<Event>,
    ) -> Result<Self, String> {
        Self::open(dir, &[port], Access::Fixed(extension), tx)
    }

    /// Check the stored identity before binding any socket. The native Store
    /// lock protects the key across both steps. No new pairing on startup.
    pub(super) fn resume(
        dir: &Path,
        port: u16,
        extension: &str,
        tx: Sender<Event>,
    ) -> Result<Self, String> {
        let key = key::resume(dir, extension, port)?;
        Self::open(dir, &[port], Access::Resume(extension, key), tx)
    }

    /// Only a local user gesture can begin enrollment. A previous binding on
    /// disk takes precedence even if the UI was closed before the first RPC.
    pub(super) fn pair(
        dir: &Path,
        previous: Option<&str>,
        tx: Sender<Event>,
    ) -> Result<Self, String> {
        // Test windows must never bind a user's Companion or desktop port.
        let ports: &[u16] = if cfg!(test) { &[0] } else { PAIRING_PORTS };
        Self::pair_on(dir, previous, tx, ports)
    }

    /// The prior pairing stays on disk until the new panel confirms possession.
    /// The caller must explicitly stop the existing connection first.
    pub(super) fn replace_extension(dir: &Path, tx: Sender<Event>) -> Result<Self, String> {
        Self::replace_on(dir, tx, if cfg!(test) { &[0] } else { PAIRING_PORTS })
    }

    fn replace_on(dir: &Path, tx: Sender<Event>, allowed: &[u16]) -> Result<Self, String> {
        let old = key::remembered(dir)?.ok_or("没有可更换的扩展，请使用首次配对。")?;
        // Only explicit replacement can enroll a different extension. Prefer the
        // original port but keep the prior binding until the new panel confirms.
        let mut ports = allowed.to_vec();
        ports.sort_by_key(|&port| port != old.1);
        Self::open(dir, &ports, Access::Replace(old), tx)
    }

    pub(super) fn first_on_port(
        dir: &Path,
        port: u16,
        previous: Option<&str>,
        tx: Sender<Event>,
    ) -> Result<Self, String> {
        if previous.is_some_and(|id| !id.is_empty()) || key::remembered(dir)?.is_some() {
            return Err("已配对。原扩展可直接重连，新安装的扩展请点「配对新扩展」。".into());
        }
        Self::open(dir, &[port], Access::First(Duration::from_secs(300)), tx)
    }

    /// A hand-selected port is provisional until the same side panel
    /// confirms the new invitation. Binding a listener alone changes nothing.
    pub(super) fn selected_port(
        dir: &Path,
        port: u16,
        extension: &str,
        tx: Sender<Event>,
    ) -> Result<Self, String> {
        match key::remembered(dir)? {
            Some(previous) if previous.0 != extension => {
                Err("配对信息已变化，请重新打开扩展设置。".into())
            }
            Some(previous) if previous.1 != port => {
                Self::open(dir, &[port], Access::MovePort(previous), tx)
            }
            Some(_) => Self::resume(dir, port, extension, tx),
            None => Self::start(dir, port, extension, tx),
        }
    }

    pub(crate) fn moving_port(&self) -> bool {
        self.shared.enrollment_origin.is_some() && self.extension_id().is_none()
    }

    fn pair_on(
        dir: &Path,
        previous: Option<&str>,
        tx: Sender<Event>,
        ports: &[u16],
    ) -> Result<Self, String> {
        if let Some((id, port, key)) = key::remembered(dir)? {
            // Auto-select a free port only for a fresh pairing. A conflict
            // must not rotate the saved credential before a verified switch.
            if !ports.contains(&port) {
                return Err("配对端口已变化，请在高级设置中重新配对。".into());
            }
            return Self::open(dir, &[port], Access::Resume(&id, key), tx);
        }
        let access = previous
            .filter(|v| !v.is_empty())
            .map(Access::Fixed)
            .unwrap_or(Access::First(Duration::from_secs(300)));
        Self::open(dir, ports, access, tx)
    }

    fn open(
        dir: &Path,
        ports: &[u16],
        access: Access<'_>,
        tx: Sender<Event>,
    ) -> Result<Self, String> {
        let pinned = match &access {
            Access::Fixed(id) | Access::Resume(id, _) => Some(*id),
            Access::First(_) | Access::Replace(_) | Access::MovePort(_) => None,
        };
        if pinned.is_some_and(|id| !valid_extension(id)) {
            return Err("已保存的扩展信息无效，请在扩展设置中重新配对。".into());
        }
        // Bind first. A port conflict with the existing companion must never
        // invalidate the user's previously paired native extension.
        let listener = bind_pairing_port(ports)?;
        #[cfg(target_os = "macos")]
        crate::host::listener::isolate(&listener).map_err(|_| "无法独占扩展连接。")?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let extension = OnceLock::new();
        if let Some(id) = pinned {
            let _ = extension.set(id.to_owned());
        }
        let mut enrollment = None;
        let mut replacing = None;
        let enrollment_origin = match &access {
            Access::MovePort(previous) => Some(previous.0.clone()),
            _ => None,
        };
        let key = Arc::new(match access {
            Access::Resume(_, key) => key,
            Access::Fixed(id) => key::load(dir, id, port)?,
            Access::First(ttl) => {
                enrollment = Some((dir.to_owned(), Instant::now() + ttl));
                key::fresh(port)?
            }
            Access::Replace(previous) | Access::MovePort(previous) => {
                enrollment = Some((dir.to_owned(), Instant::now() + Duration::from_secs(300)));
                replacing = Some(previous);
                key::fresh(port)?
            }
        });
        let shared = Arc::new(Shared {
            extension,
            enrollment_origin,
            enrollment,
            replacing: Mutex::new(replacing),
            tx,
            closing: AtomicBool::new(false),
            peers: Mutex::default(),
            auth_epoch: AtomicU64::new(0),
            key: Mutex::new(key.clone()),
        });
        let service = shared.clone();
        let worker = thread::Builder::new()
            .name("extension-listener".into())
            .spawn(move || listen(listener, service))
            .map_err(|_| "无法启动本机扩展服务。")?;
        Ok(Self {
            dir: dir.to_owned(),
            port,
            key,
            shared,
            worker: Some(worker),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn extension_id(&self) -> Option<&str> {
        self.shared.extension.get().map(String::as_str)
    }

    pub fn expires_in(&self) -> Option<Duration> {
        if self.extension_id().is_some() {
            return None;
        }
        self.shared
            .enrollment
            .as_ref()
            .map(|(_, end)| end.saturating_duration_since(Instant::now()))
    }

    pub fn expired(&self) -> bool {
        if self.extension_id().is_some() || !self.shared.expired() {
            return false;
        }
        // Serialize expiration against persistence of the first successful proof.
        let _guard = self.shared.peers.lock().unwrap();
        self.extension_id().is_none()
    }

    pub fn pairing_key(&self) -> &str {
        &self.key
    }

    /// Revoke authenticated and in-progress sockets in the same critical
    /// section as the in-memory key change. Never reuse a peer ID on restart.
    pub fn rotate(&mut self) -> Result<(), String> {
        if self.worker.is_none() {
            return Err("扩展服务已关闭。".into());
        }
        let id = self
            .extension_id()
            .ok_or("尚未完成配对，请取消后重新配对。")?;
        let next = match key::replace(&self.dir, id, self.port, &self.key) {
            Ok(next) => next,
            Err(e) => {
                self.stop();
                return Err(format!("{e} 服务已停止，无法确认旧配对码已失效。"));
            }
        };
        let mut key = self.shared.key.lock().unwrap();
        self.shared.clear_peers();
        self.key = Arc::new(next);
        *key = self.key.clone();
        Ok(())
    }

    /// Check at dispatch time, including events queued before a revocation.
    pub fn active(&self, peer: u64) -> bool {
        self.shared
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .is_some_and(|p| p.authenticated)
    }

    /// True when an authenticated wire peer was removed (socket closed, backpressure-dropped,
    /// rotated, or stopped), even before `Update::Disconnect` reaches the UI loop
    /// (`R16-P1-03`, `R17-P1-06`). Synthetic test peers never registered with `wire::Server` return false.
    pub fn was_disconnected(&self, peer: u64) -> bool {
        self.shared
            .peers
            .lock()
            .unwrap()
            .disconnected
            .contains(&peer)
    }

    pub(super) fn forget_disconnected(&self, peer: u64) {
        self.shared.peers.lock().unwrap().disconnected.remove(&peer);
    }

    /// Bind a worker cancellation flag directly to a known wire peer's lifetime (`R18-P1-05`).
    /// Returns:
    /// - `Some(true)` if `peer` is currently active & authenticated (flag will trip immediately on drop);
    /// - `Some(false)` if `peer` is unauthenticated or already disconnected (flag tripped now);
    /// - `None` if `peer` was never registered with this `wire::Server` (synthetic test peer).
    pub(crate) fn bind_cancel_if_known(&self, peer: u64, cancel: Arc<AtomicBool>) -> Option<bool> {
        let mut peers = self.shared.peers.lock().unwrap();
        if let Some(p) = peers.active.get_mut(&peer) {
            if p.authenticated {
                p.cancels.retain(|w| w.strong_count() > 0);
                let ptr = Arc::as_ptr(&cancel);
                if !p.cancels.iter().any(|w| w.as_ptr() == ptr) {
                    p.cancels.push(Arc::downgrade(&cancel));
                }
                Some(true)
            } else {
                cancel.store(true, Ordering::Release);
                Some(false)
            }
        } else if peers.disconnected.contains(&peer) {
            cancel.store(true, Ordering::Release);
            Some(false)
        } else {
            None
        }
    }

    #[cfg(test)]
    pub(crate) fn bound_cancel_count_for_test(&self, peer: u64) -> Option<usize> {
        self.shared
            .peers
            .lock()
            .unwrap()
            .active
            .get(&peer)
            .map(|p| p.cancels.len())
    }

    /// Read both facts under the handshake lock. A short second connection
    /// can disappear before its Connect event reaches the UI.
    pub(super) fn exclusive_epoch(&self, peer: u64) -> Option<u64> {
        let peers = self.shared.peers.lock().unwrap();
        let mut authenticated = peers.iter().filter(|(_, p)| p.authenticated);
        (authenticated.next()?.0 == &peer && authenticated.next().is_none())
            .then(|| self.shared.auth_epoch.load(Ordering::Relaxed))
    }

    /// No socket I/O on the UI thread. Disconnect slow consumers rather than
    /// dropping an arbitrary part of a stream or rerouting it to a new socket.
    pub fn send(&self, peer: u64, value: Value) -> bool {
        if !self.active(peer) {
            return false;
        }
        let frame = value.to_string();
        let mut peers = self.shared.peers.lock().unwrap();
        let Some(p) = peers.get(&peer) else {
            return false;
        };
        if frame.len() > MAX_MSG.saturating_sub(p.pending.load(Ordering::Acquire))
            || p.queue
                .try_send(Outbound {
                    credit: Credit::reserve(&p.pending, frame.len()),
                    frame,
                })
                .is_err()
        {
            peers.remove_peer(peer);
            return false;
        }
        true
    }

    pub fn disconnect(&self, peer: u64) {
        self.shared.drop_peer(peer);
    }

    pub fn stop(&mut self) {
        self.shared.closing.store(true, Ordering::Release);
        self.shared.clear_peers();
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn expired(&self) -> bool {
        self.extension.get().is_none()
            && self
                .enrollment
                .as_ref()
                .is_some_and(|(_, deadline)| Instant::now() >= *deadline)
    }
    fn closed(&self) -> bool {
        self.closing.load(Ordering::Acquire) || self.tx.is_closed()
    }

    fn drop_peer(&self, peer: u64) {
        self.peers.lock().unwrap().remove_peer(peer);
    }

    fn clear_peers(&self) {
        self.peers.lock().unwrap().clear_peers();
    }

    fn emit(&self, update: Update) -> bool {
        self.tx.try_send(Event::Host(update)).is_ok()
    }

    fn attach(self: &Arc<Self>, raw: TcpStream) -> Option<JoinHandle<()>> {
        let socket = raw.try_clone().ok()?;
        let mut peers = self.peers.lock().unwrap();
        if self.closed() || peers.values().filter(|p| !p.authenticated).count() >= MAX_PENDING {
            return None;
        }
        let id = NEXT_PEER.fetch_add(1, Ordering::Relaxed);
        let pending = Arc::new(AtomicUsize::new(0));
        let (queue, rx) = sync_channel(MAX_OUTBOX);
        peers.insert(
            id,
            Peer {
                socket,
                authenticated: false,
                ui_registered: false,
                pending: pending.clone(),
                queue,
                cancels: Vec::new(),
            },
        );
        let shared = self.clone();
        let worker = thread::Builder::new()
            .name(format!("extension-{id}"))
            .spawn(move || {
                let connected = session::serve(raw, &shared, id, rx);
                shared.drop_peer(id);
                // After a full UI queue, keep the bounded worker slot until
                // cleanup is observed. Never block Server::stop on the UI.
                if connected {
                    while !shared.closed() && !shared.emit(Update::Disconnect(id)) {
                        thread::sleep(POLL);
                    }
                }
            })
            .ok();
        if worker.is_none() {
            peers.remove(&id);
        }
        worker
    }
}

struct Rate {
    since: Instant,
    left: usize,
    limit: usize,
}

impl Rate {
    fn per_second(limit: usize) -> Self {
        Self {
            since: Instant::now(),
            left: limit,
            limit,
        }
    }

    fn allow(&mut self, units: usize) -> bool {
        if self.since.elapsed() >= Duration::from_secs(1) {
            *self = Self::per_second(self.limit);
        }
        let Some(left) = self.left.checked_sub(units) else {
            return false;
        };
        self.left = left;
        true
    }
}

fn listen(listener: TcpListener, shared: Arc<Shared>) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    let mut rate = Rate::per_second(32);
    let mut announced = shared.enrollment.is_none();
    while !shared.closed() {
        // Reconcile the durable pin even if the panel closes before its
        // first RPC or the UI queue was full when the proof was accepted.
        if !announced && let Some(id) = shared.extension.get() {
            announced = shared.emit(Update::Enrolled(id.clone()));
        }
        workers.retain(|w| !w.is_finished());
        match listener.accept() {
            Ok((raw, addr))
                if addr.ip() == Ipv4Addr::LOCALHOST
                    && workers.len() < MAX_CLIENTS + MAX_PENDING
                    && rate.allow(1) =>
            {
                if let Some(worker) = shared.attach(raw) {
                    workers.push(worker);
                }
            }
            _ => thread::park_timeout(POLL),
        }
    }
    drop(listener);
    shared.clear_peers();
    for worker in workers {
        let _ = worker.join();
    }
}
