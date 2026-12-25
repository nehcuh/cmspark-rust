//! Structured `CMS-BR02` worker handshake, production `--headless=new` flag
//! construction (strictly separated from `#[cfg(test)]` `--host-resolver-rules`),
//! `1:1:1:1:1` isolated session concurrency slots with serialized/generation-pinned
//! pending-cleanup retention, directory identity verification, independent worker
//! completion accounting, and bounded observable diagnostics (`docs/ROADMAP.md` §3.7).

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Child,
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};

pub(crate) const HANDSHAKE_MAGIC: &[u8; 8] = b"CMS-BR02";
pub(crate) const HANDSHAKE_LEN: usize = 12;
pub(crate) const MAX_ISOLATED_SESSIONS: usize = 4;
const MAX_CLEANUP_DIAGNOSTICS: usize = 64;

/// Isolation profile for launching Chrome.
/// Public headless mode and Enterprise Intranet mode NEVER share a Chrome
/// process, ephemeral profile directory, or local filtering proxy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IsolationProfile {
    /// Legacy user-operated headed window (Studio compatibility).
    HeadedUser,
    /// Production isolated public headless browser (`--headless=new` + 3-layer egress isolation).
    PublicHeadless,
    /// Opt-in enterprise intranet isolated headless browser (strictly separate process/profile/proxy,
    /// default OFF, explicit origin allowlist only).
    EnterpriseIntranetHeadless,
}

impl IsolationProfile {
    pub const fn code(self) -> u8 {
        match self {
            Self::HeadedUser => 0,
            Self::PublicHeadless => 1,
            Self::EnterpriseIntranetHeadless => 2,
        }
    }

    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::HeadedUser),
            1 => Some(Self::PublicHeadless),
            2 => Some(Self::EnterpriseIntranetHeadless),
            _ => None,
        }
    }

    pub const fn is_headless_isolated(self) -> bool {
        matches!(
            self,
            Self::PublicHeadless | Self::EnterpriseIntranetHeadless
        )
    }

    pub const fn profile_prefix(self) -> &'static str {
        match self {
            Self::HeadedUser => "cmspark-browser-",
            Self::PublicHeadless => "cmspark-public-headless-",
            Self::EnterpriseIntranetHeadless => "cmspark-enterprise-headless-",
        }
    }
}

/// Wire packet sent from parent host to authenticated browser supervisor worker
/// over the private control channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaunchHandshake {
    pub profile: IsolationProfile,
    /// Loopback filtering proxy port (`127.0.0.1:<proxy_port>`).
    /// MUST be non-zero for `PublicHeadless` and `EnterpriseIntranetHeadless`.
    pub proxy_port: u16,
    /// Reserved flags (bit 0 = allow test-only loopback resolver rules for legacy `HeadedUser` tests).
    pub flags: u8,
}

pub(crate) const FLAG_TEST_LEGACY_LOOPBACK: u8 = 0x01;

impl LaunchHandshake {
    pub fn new(profile: IsolationProfile, proxy_port: u16) -> Result<Self, String> {
        if profile.is_headless_isolated() && proxy_port == 0 {
            return Err("独立无头浏览器必须绑定独占本地过滤代理端口，已拒绝启动。".into());
        }
        if profile == IsolationProfile::HeadedUser && proxy_port != 0 {
            return Err("非隔离模式不应携带过滤代理端口。".into());
        }
        let flags = if cfg!(test) && profile == IsolationProfile::HeadedUser {
            FLAG_TEST_LEGACY_LOOPBACK
        } else {
            0
        };
        Ok(Self {
            profile,
            proxy_port,
            flags,
        })
    }

    pub fn encode(self) -> [u8; HANDSHAKE_LEN] {
        let mut out = [0u8; HANDSHAKE_LEN];
        out[..8].copy_from_slice(HANDSHAKE_MAGIC);
        out[8] = self.profile.code();
        out[9..11].copy_from_slice(&self.proxy_port.to_be_bytes());
        out[11] = self.flags;
        out
    }

    pub fn decode(bytes: &[u8; HANDSHAKE_LEN]) -> Option<Self> {
        if &bytes[..8] != HANDSHAKE_MAGIC {
            return None;
        }
        let profile = IsolationProfile::from_code(bytes[8])?;
        let proxy_port = u16::from_be_bytes([bytes[9], bytes[10]]);
        let flags = bytes[11];
        if profile.is_headless_isolated() && proxy_port == 0 {
            return None;
        }
        if profile == IsolationProfile::HeadedUser && proxy_port != 0 {
            return None;
        }
        // Production builds never honor the legacy test-only loopback resolver bit.
        if !cfg!(test) && (flags & FLAG_TEST_LEGACY_LOOPBACK) != 0 {
            return None;
        }
        Some(Self {
            profile,
            proxy_port,
            flags,
        })
    }

    /// Build the additional Chrome CLI arguments required for this launch mode.
    /// Production headless launches ALWAYS pass `--headless=new` and the proxy/anti-leak
    /// flags, and NEVER emit `--host-resolver-rules`.
    pub fn extra_chrome_flags(self) -> Vec<String> {
        let mut out = Vec::new();
        if self.profile.is_headless_isolated() {
            out.push("--headless=new".into());
            out.push(format!(
                "--proxy-server=http://127.0.0.1:{}",
                self.proxy_port
            ));
            // `<-loopback>` disables Chromium's implicit loopback proxy bypass so
            // localhost/127.0.0.1/::1 requests cannot escape our filtering proxy.
            out.push("--proxy-bypass-list=<-loopback>".into());
            out.push("--disable-quic".into());
            out.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".into());
            out.push("--disable-component-extensions-with-background-pages".into());
        } else {
            #[cfg(test)]
            if (self.flags & FLAG_TEST_LEGACY_LOOPBACK) != 0 {
                out.push("--headless=new".into());
                out.push("--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1".into());
            }
        }
        out
    }
}

/// Worker startup acknowledgement parsed by parent before Chrome resumes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerAck {
    pub chrome_pid: u32,
    pub profile_dir: PathBuf,
}

impl WorkerAck {
    pub fn format_frame(chrome_pid: u32, profile_dir: &Path) -> String {
        format!("CMS-BR02:{chrome_pid} {}\0", profile_dir.display())
    }

    pub fn parse_frame(raw: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(raw).ok()?;
        let payload = text.rsplit_once("CMS-BR02:")?.1;
        let (pid_str, path_str) = payload.split_once(' ')?;
        let chrome_pid: u32 = pid_str.parse().ok()?;
        if chrome_pid <= 1 || path_str.is_empty() {
            return None;
        }
        Some(Self {
            chrome_pid,
            profile_dir: PathBuf::from(path_str),
        })
    }
}

/// Stable OS filesystem identity for an ephemeral profile directory so
/// `retry_pending_cleanup` never blindly deletes a replacement directory or
/// symlink/reparse point created at the same path (`P1-01`/`P1-02`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProfileIdentity {
    volume_or_dev: u64,
    file_index_or_ino: u64,
}

impl ProfileIdentity {
    pub(crate) fn capture(path: &Path) -> Option<Self> {
        if path.as_os_str().is_empty() {
            return None;
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::{
                Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
                Storage::FileSystem::{
                    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
                    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
                    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
                    FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING,
                },
            };
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            // SAFETY: null-terminated UTF-16 path, metadata-only open without
            // acquiring read/write locks or following reparse points.
            unsafe {
                let h = CreateFileW(
                    wide.as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    std::ptr::null_mut(),
                );
                if h == INVALID_HANDLE_VALUE {
                    return None;
                }
                let mut info = BY_HANDLE_FILE_INFORMATION::default();
                let ok = GetFileInformationByHandle(h, &mut info) != 0;
                CloseHandle(h);
                if !ok {
                    return None;
                }
                if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0
                    || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                {
                    return None;
                }
                let idx = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
                Some(Self {
                    volume_or_dev: info.dwVolumeSerialNumber as u64,
                    file_index_or_ino: idx,
                })
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::symlink_metadata(path).ok()?;
            if !meta.file_type().is_dir() {
                return None;
            }
            Some(Self {
                volume_or_dev: meta.dev(),
                file_index_or_ino: meta.ino(),
            })
        }
    }

    #[cfg(windows)]
    pub(crate) fn from_handle(handle: std::os::windows::io::BorrowedHandle<'_>) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: querying file metadata on a valid live directory handle.
        let ok = unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) != 0 };
        if !ok
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        {
            return None;
        }
        let idx = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
        Some(Self {
            volume_or_dev: info.dwVolumeSerialNumber as u64,
            file_index_or_ino: idx,
        })
    }

    pub(crate) fn matches(self, path: &Path) -> bool {
        Self::capture(path).is_some_and(|current| current == self)
    }
}

/// Fallible existence check: returns `Ok(true)` ONLY when `symlink_metadata`
/// confirms `ErrorKind::NotFound`. Access/permission/IO errors return `Err`
/// instead of silently folding to `false` like `Path::exists()` (`P1-01`).
pub(crate) fn path_definitely_absent(path: &Path) -> Result<bool, String> {
    if path.as_os_str().is_empty() {
        return Ok(true);
    }
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(true),
        Ok(_) => Ok(false),
        Err(e) => Err(format!(
            "无法核验临时 Profile 目录状态 ({}): {}",
            path.display(),
            e
        )),
    }
}

/// Tri-state OS process exit check distinguishing confirmed exit from still-running
/// or OS inspection failure (`P1-01`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProcessExitState {
    Exited,
    StillRunning,
    Unknown(String),
}

pub(crate) fn check_process_exited(pid: u32) -> ProcessExitState {
    if pid <= 1 {
        return ProcessExitState::Unknown("无效的 Chrome PID".into());
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{
                CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT,
            },
            System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        };
        // SAFETY: synchronize-only query on the freshly spawned Chrome PID.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                let err = GetLastError();
                if err == ERROR_INVALID_PARAMETER {
                    return ProcessExitState::Exited;
                }
                return ProcessExitState::Unknown(format!(
                    "OpenProcess(PID {pid}) 失败 (win32={err})"
                ));
            }
            let status = WaitForSingleObject(h, 0);
            CloseHandle(h);
            if status == WAIT_OBJECT_0 {
                ProcessExitState::Exited
            } else if status == WAIT_TIMEOUT {
                ProcessExitState::StillRunning
            } else {
                ProcessExitState::Unknown(format!(
                    "WaitForSingleObject(PID {pid}) 返回异常状态 ({status})"
                ))
            }
        }
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 queries existence only on our spawned child PID.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            ProcessExitState::StillRunning
        } else {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                ProcessExitState::Exited
            } else {
                ProcessExitState::Unknown(format!("kill(PID {pid}, 0) 失败: {err}"))
            }
        }
    }
}

/// Deterministic verification record returned when an isolated browser session
/// is torn down (`docs/ROADMAP.md` §3.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestructionReceipt {
    pub task_id: String,
    pub profile: IsolationProfile,
    pub chrome_pid: u32,
    pub chrome_exited: bool,
    /// Independent supervisor worker completion evidence (`P1-01`).
    /// True ONLY when the worker exited with a confirmed exit code (`0` or
    /// `WORKER_EXIT_CLEANUP_FAILED` when only profile deletion was deferred).
    pub worker_completed: bool,
    pub proxy_closed: bool,
    pub cdp_closed: bool,
    pub profile_removed: bool,
    pub popups_blocked: u64,
    pub proxy_requests_allowed: u64,
    pub proxy_requests_denied: u64,
    pub fetch_requests_denied: u64,
}

impl DestructionReceipt {
    pub fn is_complete(&self) -> bool {
        self.chrome_exited
            && self.worker_completed
            && self.proxy_closed
            && self.cdp_closed
            && self.profile_removed
    }
}

/// Explicit teardown failure (never swallowed — fixes `windows/launch.rs:175-191`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DestructionError {
    CleanupFailed {
        receipt: DestructionReceipt,
        reason: String,
    },
}

impl fmt::Display for DestructionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CleanupFailed { receipt, reason } => write!(
                f,
                "CleanupFailed(task={}, pid={}, exited={}, worker_completed={}, proxy_closed={}, cdp_closed={}, profile_removed={}): {}",
                receipt.task_id,
                receipt.chrome_pid,
                receipt.chrome_exited,
                receipt.worker_completed,
                receipt.proxy_closed,
                receipt.cdp_closed,
                receipt.profile_removed,
                reason
            ),
        }
    }
}

/// Bounded, observable diagnostic alert recorded whenever explicit or implicit
/// browser destruction fails (`P0-02`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupDiagnostic {
    pub task_id: String,
    pub chrome_pid: u32,
    pub reason: String,
    pub implicit_drop: bool,
}

/// Retained live supervisor worker handle for pending cleanup retry (`P1-01`).
pub(crate) type PendingWorkerHandle = Arc<Mutex<Option<Child>>>;

#[derive(Clone)]
struct PendingCleanup {
    reservation_id: u64,
    receipt: DestructionReceipt,
    profile_dir: PathBuf,
    profile_identity: Option<ProfileIdentity>,
    worker_child: Option<PendingWorkerHandle>,
    reason: String,
    in_flight_retry: bool,
    _recorded_at: Instant,
}

/// Worker process exit code indicating process termination succeeded but
/// ephemeral profile directory cleanup failed (`CleanupFailed`).
pub(crate) const WORKER_EXIT_CLEANUP_FAILED: i32 = 2;
/// Worker process exit code indicating startup failed cleanly BEFORE any
/// Chrome process or persistent ephemeral profile directory was created (or any
/// partial directory was verified absent), so the parent concurrency slot may
/// be released without permanent pool exhaustion (`P1 #3`).
pub(crate) const WORKER_EXIT_PRE_SPAWN_FAILED: i32 = 3;

/// Global `1:1:1:1:1` isolated browser concurrency slot registry.
/// - Active tasks live in `active_tasks`.
/// - Failed teardowns move into `pending_cleanup` with a unique monotonic
///   `reservation_id`, KEEPING the concurrency slot and `task_id` reserved until
///   `retry_pending_cleanup(task_id)` verifies full cleanup (`P0-01`, `docs/ROADMAP.md` §3.7).
/// - All failures append to a bounded (`MAX_CLEANUP_DIAGNOSTICS`) observable ring
///   buffer (`P0-02`).
struct SlotState {
    next_reservation_id: u64,
    active_tasks: BTreeSet<String>,
    pending_cleanup: BTreeMap<String, PendingCleanup>,
    diagnostics: VecDeque<CleanupDiagnostic>,
}

fn registry() -> &'static Mutex<SlotState> {
    static REG: OnceLock<Mutex<SlotState>> = OnceLock::new();
    REG.get_or_init(|| {
        Mutex::new(SlotState {
            next_reservation_id: 1,
            active_tasks: BTreeSet::new(),
            pending_cleanup: BTreeMap::new(),
            diagnostics: VecDeque::new(),
        })
    })
}

fn push_diagnostic(state: &mut SlotState, diag: CleanupDiagnostic) {
    if state.diagnostics.len() >= MAX_CLEANUP_DIAGNOSTICS {
        state.diagnostics.pop_front();
    }
    state.diagnostics.push_back(diag);
}

/// Record a bounded diagnostic alert for non-slotted (e.g. legacy `HeadedUser`)
/// teardown failures so `Drop` never silently swallows errors (`P0-02`).
pub(crate) fn record_cleanup_diagnostic(
    task_id: String,
    chrome_pid: u32,
    reason: String,
    implicit_drop: bool,
) {
    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    push_diagnostic(
        &mut guard,
        CleanupDiagnostic {
            task_id,
            chrome_pid,
            reason,
            implicit_drop,
        },
    );
}

/// Return recent bounded cleanup diagnostics for UI/status consumers and tests.
pub fn cleanup_diagnostics() -> Vec<CleanupDiagnostic> {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .diagnostics
        .iter()
        .cloned()
        .collect()
}

/// List task IDs currently reserved in `pending_cleanup` awaiting verified cleanup.
pub fn pending_cleanup_tasks() -> Vec<String> {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pending_cleanup
        .keys()
        .cloned()
        .collect()
}

struct RetryLeaseGuard {
    task_id: String,
    reservation_id: u64,
    committed: bool,
}

impl Drop for RetryLeaseGuard {
    fn drop(&mut self) {
        if !self.committed {
            let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(current) = guard.pending_cleanup.get_mut(&self.task_id)
                && current.reservation_id == self.reservation_id
            {
                current.in_flight_retry = false;
            }
        }
    }
}

/// Attempt to finish cleanup for a task held in `pending_cleanup` (`P0-01`, `P1-01`, `P1-02`).
/// - Serialized per reservation (`in_flight_retry`) and protected by monotonic
///   `reservation_id` so concurrent retries can NEVER remove or overwrite a newer
///   reservation for the same `task_id`.
/// - Enforces strict §3.7 verification order:
///   (1) Chrome PID exited + worker completion confirmed (never erasing unresolved
///   worker crash/signal/timeout errors);
///   (2) Proxy closed + CDP closed;
///   (3) Ephemeral profile directory identity-verified removal + FINAL fallible
///   `path_definitely_absent` check.
pub fn retry_pending_cleanup(task_id: &str) -> Result<DestructionReceipt, DestructionError> {
    let (mut entry, reservation_id) = {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = guard.pending_cleanup.get_mut(task_id) else {
            return Err(DestructionError::CleanupFailed {
                receipt: DestructionReceipt {
                    task_id: task_id.to_owned(),
                    profile: IsolationProfile::PublicHeadless,
                    chrome_pid: 0,
                    chrome_exited: false,
                    worker_completed: false,
                    proxy_closed: false,
                    cdp_closed: false,
                    profile_removed: false,
                    popups_blocked: 0,
                    proxy_requests_allowed: 0,
                    proxy_requests_denied: 0,
                    fetch_requests_denied: 0,
                },
                reason: "未找到待清理任务记录".into(),
            });
        };
        if slot.in_flight_retry {
            return Err(DestructionError::CleanupFailed {
                receipt: slot.receipt.clone(),
                reason: "该任务的残留清理重试正在进行中，拒绝并发重试".into(),
            });
        }
        slot.in_flight_retry = true;
        let res_id = slot.reservation_id;
        (slot.clone(), res_id)
    };

    let mut lease_guard = RetryLeaseGuard {
        task_id: task_id.to_owned(),
        reservation_id,
        committed: false,
    };

    let mut step_err: Option<String> = None;

    // Step 1a: Poll any retained supervisor worker child handle so unresolved
    // worker timeouts can only resolve when the worker genuinely finishes.
    let has_verified_identity = entry.receipt.chrome_pid > 1
        && !entry.profile_dir.as_os_str().is_empty()
        && entry.profile_identity.is_some();
    if !entry.receipt.worker_completed
        && let Some(worker_arc) = entry.worker_child.as_ref()
    {
        let mut child_guard = worker_arc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(child) = child_guard.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let _ = child_guard.take();
                    match status.code() {
                        Some(0) | Some(WORKER_EXIT_PRE_SPAWN_FAILED) => {
                            entry.receipt.worker_completed = true;
                        }
                        // Only treat `WORKER_EXIT_CLEANUP_FAILED` as worker-completed
                        // when the parent actually received `WorkerAck` (PID + pinned
                        // profile identity) so it can independently verify both (`P0 #2`).
                        Some(WORKER_EXIT_CLEANUP_FAILED) if has_verified_identity => {
                            entry.receipt.worker_completed = true;
                        }
                        Some(WORKER_EXIT_CLEANUP_FAILED) => {
                            step_err = Some(
                                "缺少启动回执（PID/Profile 身份未知）且守护进程清理失败，无法确认残留已清除"
                                    .into(),
                            );
                        }
                        Some(code) => {
                            step_err = Some(format!("浏览器守护进程异常退出 (code={code})"));
                        }
                        None => {
                            step_err = Some("浏览器守护进程被信号终止，无法确认清理完成".into());
                        }
                    }
                }
                Ok(None) => {
                    step_err = Some("浏览器守护进程尚未退出".into());
                }
                Err(e) => {
                    step_err = Some(format!("等待浏览器守护进程失败: {e}"));
                }
            }
        }
    }

    // Step 1b: Re-verify Chrome process exit before touching the profile directory.
    if !entry.receipt.chrome_exited {
        if entry.receipt.chrome_pid > 1 {
            match check_process_exited(entry.receipt.chrome_pid) {
                ProcessExitState::Exited => entry.receipt.chrome_exited = true,
                ProcessExitState::StillRunning => {
                    step_err = Some(format!(
                        "Chrome 进程 (PID {}) 仍在运行，禁止提前删除临时 Profile 目录",
                        entry.receipt.chrome_pid
                    ));
                }
                ProcessExitState::Unknown(e) => {
                    step_err = Some(format!(
                        "无法确认 Chrome 进程 (PID {}) 已退出: {e}",
                        entry.receipt.chrome_pid
                    ));
                }
            }
        } else if entry.receipt.worker_completed && entry.profile_dir.as_os_str().is_empty() {
            // Only reached when worker exited with `0` or `WORKER_EXIT_PRE_SPAWN_FAILED`
            // (never `WORKER_EXIT_CLEANUP_FAILED` without ack — `P0 #2`).
            entry.receipt.chrome_exited = true;
        }
    }

    // Step 2: Refuse to touch profile deletion until process + worker + proxy + CDP
    // are ALL confirmed shut down (literal §3.7 order, `P1-02`).
    let pre_profile_ok = entry.receipt.chrome_exited
        && entry.receipt.worker_completed
        && entry.receipt.proxy_closed
        && entry.receipt.cdp_closed;

    if pre_profile_ok && !entry.profile_dir.as_os_str().is_empty() {
        match path_definitely_absent(&entry.profile_dir) {
            Ok(true) => {
                entry.receipt.profile_removed = true;
            }
            Ok(false) => {
                // Verify directory OS identity immediately before recursive deletion
                // so we NEVER delete a replacement directory or symlink (`P1 #2`).
                match entry.profile_identity {
                    Some(expected_id) if expected_id.matches(&entry.profile_dir) => {
                        match std::fs::remove_dir_all(&entry.profile_dir) {
                            Ok(()) => {}
                            Err(e) if e.kind() == ErrorKind::NotFound => {}
                            Err(e) => {
                                step_err = Some(format!("重试删除临时 Profile 目录失败: {e}"));
                            }
                        }
                        match path_definitely_absent(&entry.profile_dir) {
                            Ok(true) => {
                                entry.receipt.profile_removed = true;
                                step_err = None;
                            }
                            Ok(false) => {
                                entry.receipt.profile_removed = false;
                                if step_err.is_none() {
                                    step_err = Some(format!(
                                        "临时 Profile 目录仍存在 ({})",
                                        entry.profile_dir.display()
                                    ));
                                }
                            }
                            Err(e) => {
                                entry.receipt.profile_removed = false;
                                step_err = Some(e);
                            }
                        }
                    }
                    _ => {
                        entry.receipt.profile_removed = false;
                        step_err = Some(format!(
                            "临时 Profile 目录身份校验失败，拒绝盲删 ({})",
                            entry.profile_dir.display()
                        ));
                    }
                }
            }
            Err(e) => {
                entry.receipt.profile_removed = false;
                step_err = Some(e);
            }
        }
    } else if pre_profile_ok {
        // Empty profile_dir is only valid when `worker_completed` confirmed clean
        // pre-spawn failure or clean worker exit (`0` / `3`), NEVER missing-ack failure!
        entry.receipt.profile_removed = true;
    } else if step_err.is_none() {
        step_err = Some(entry.reason.clone());
    }

    // Final conditional commit guarded by exact `reservation_id` (`P0-01`).
    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    lease_guard.committed = true;

    let same_reservation = guard
        .pending_cleanup
        .get(task_id)
        .is_some_and(|cur| cur.reservation_id == reservation_id);
    if !same_reservation {
        return Err(DestructionError::CleanupFailed {
            receipt: entry.receipt,
            reason: "待清理槽位已被更新的会话替换，已放弃过期重试提交".into(),
        });
    }

    if entry.receipt.is_complete() && step_err.is_none() {
        guard.pending_cleanup.remove(task_id);
        Ok(entry.receipt)
    } else {
        let reason = step_err.unwrap_or_else(|| entry.reason.clone());
        if let Some(slot) = guard.pending_cleanup.get_mut(task_id) {
            slot.receipt = entry.receipt.clone();
            slot.reason = reason.clone();
            slot.in_flight_retry = false;
        }
        Err(DestructionError::CleanupFailed {
            receipt: entry.receipt,
            reason,
        })
    }
}

#[derive(Debug)]
pub(crate) struct SessionSlot {
    task_id: String,
    settled: bool,
}

impl SessionSlot {
    pub(crate) fn acquire(task_id: String) -> Result<Self, String> {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        if guard.active_tasks.contains(&task_id) || guard.pending_cleanup.contains_key(&task_id) {
            return Err("该任务已存在活跃或待清理的独占无头浏览器槽位，禁止重复创建。".into());
        }
        if guard.active_tasks.len() + guard.pending_cleanup.len() >= MAX_ISOLATED_SESSIONS {
            return Err("独立无头浏览器并发槽位已满，请等待现有任务结束或完成残留清理。".into());
        }
        guard.active_tasks.insert(task_id.clone());
        Ok(Self {
            task_id,
            settled: false,
        })
    }

    pub(crate) fn task_id(&self) -> &str {
        &self.task_id
    }

    /// Release the concurrency slot ONLY when `receipt.is_complete()` and
    /// `failure_reason.is_none()`. Any incomplete destruction moves the task into
    /// `pending_cleanup` under a fresh monotonic `reservation_id` (preserving slot
    /// reservation & task-ID lock!) and records a bounded observable diagnostic
    /// alert (`P0-01`, `P0-02`, `P1-01`, `P1-02`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn release_with_receipt(
        &mut self,
        receipt: DestructionReceipt,
        profile_dir: PathBuf,
        profile_identity: Option<ProfileIdentity>,
        worker_child: Option<PendingWorkerHandle>,
        failure_reason: Option<String>,
        implicit_drop: bool,
    ) -> Result<DestructionReceipt, DestructionError> {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.active_tasks.remove(&self.task_id);
        self.settled = true;

        if receipt.is_complete() && failure_reason.is_none() {
            guard.pending_cleanup.remove(&self.task_id);
            Ok(receipt)
        } else {
            let reason = failure_reason.unwrap_or_else(|| {
                "临时浏览器退出、守护进程确认、传输关闭或临时 Profile 目录删除未全部确认，已保留槽位并标记 CleanupFailed。".into()
            });
            push_diagnostic(
                &mut guard,
                CleanupDiagnostic {
                    task_id: self.task_id.clone(),
                    chrome_pid: receipt.chrome_pid,
                    reason: reason.clone(),
                    implicit_drop,
                },
            );
            let reservation_id = guard.next_reservation_id;
            guard.next_reservation_id = guard.next_reservation_id.saturating_add(1);
            guard.pending_cleanup.insert(
                self.task_id.clone(),
                PendingCleanup {
                    reservation_id,
                    receipt: receipt.clone(),
                    profile_dir,
                    profile_identity,
                    worker_child,
                    reason: reason.clone(),
                    in_flight_retry: false,
                    _recorded_at: Instant::now(),
                },
            );
            Err(DestructionError::CleanupFailed { receipt, reason })
        }
    }

    /// Release a slot ONLY when neither a worker/Chrome process nor an active
    /// proxy remains unverified (e.g., pre-spawn failure where `Command::spawn`
    /// never succeeded and proxy shutdown succeeded).
    pub(crate) fn release_unspawned(&mut self) {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.active_tasks.remove(&self.task_id);
        self.settled = true;
    }

    #[cfg(test)]
    pub(crate) fn active_and_pending_count() -> usize {
        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.active_tasks.len() + guard.pending_cleanup.len()
    }

    #[cfg(test)]
    pub(crate) fn clear_pending_for_test(task_id: &str) {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.pending_cleanup.remove(task_id);
    }

    #[cfg(test)]
    pub(crate) fn set_retry_in_flight_for_test(task_id: &str, in_flight: bool) -> Option<u64> {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.pending_cleanup.get_mut(task_id)?;
        entry.in_flight_retry = in_flight;
        Some(entry.reservation_id)
    }

    #[cfg(test)]
    pub(crate) fn reservation_id_for_test(task_id: &str) -> Option<u64> {
        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.pending_cleanup.get(task_id).map(|e| e.reservation_id)
    }
}

impl Drop for SessionSlot {
    fn drop(&mut self) {
        if !self.settled {
            let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
            guard.active_tasks.remove(&self.task_id);
            push_diagnostic(
                &mut guard,
                CleanupDiagnostic {
                    task_id: self.task_id.clone(),
                    chrome_pid: 0,
                    reason: "SessionSlot 在未提交销毁回执的情况下被释放".into(),
                    implicit_drop: true,
                },
            );
            self.settled = true;
        }
    }
}
