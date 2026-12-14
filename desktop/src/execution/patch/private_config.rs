//! Insert into an existing personal MCP configuration only. Reuse the
//! reviewer's pinned directories, identity checks and rollback on exchange.
//! Neither the original nor the replacement is a diff, log or UI string.
use super::*;
use std::os::unix::fs::MetadataExt;
use zeroize::{Zeroize, Zeroizing};

const PRIVATE: &str =
    "请选择自己已有的本机私人配置文件（权限 0600），不支持共享、链接或超出 512 KiB 的文件。";
const STALE: &str = "配置文件或目录已变化，请重新选择并确认。";
const FAILED: &str = "未能确认写入结果，请检查原文件及同目录中的 .cmspark-review- 文件。";

pub(crate) struct Snapshot {
    change: Change,
    original: File,
    home: PathBuf,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if let Some((_, text)) = &mut self.change.before {
            text.zeroize();
        }
        self.change.after.zeroize();
    }
}

// On Darwin an ACL can grant access even with 0600 mode bits. Reject
// file ACLs and allow only deny entries (such as Finder's delete guard)
// on the private file's parent and on the home directory.
#[cfg(target_os = "macos")]
fn acl_safe(file: &File, directory: bool) -> bool {
    use std::{
        ffi::{c_int, c_void},
        os::fd::AsRawFd,
        ptr,
    };
    // Darwin <sys/acl.h>. The opaque ACL owns its entries.
    const EXTENDED: c_int = 0x100;
    const DENY: c_int = 2;
    const FIRST: c_int = 0;
    const NEXT: c_int = -1;
    type Handle = *mut c_void;
    unsafe extern "C" {
        fn acl_get_fd_np(fd: c_int, kind: c_int) -> Handle;
        fn acl_get_entry(acl: Handle, index: c_int, out: *mut Handle) -> c_int;
        fn acl_get_tag_type(entry: Handle, out: *mut c_int) -> c_int;
        fn acl_free(acl: Handle) -> c_int;
    }
    // SAFETY: file remains open. Only inspect entries after a successful
    // lookup; release the owning ACL exactly once after iteration.
    unsafe {
        let acl = acl_get_fd_np(file.as_raw_fd(), EXTENDED);
        if acl.is_null() {
            return io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT);
        }
        let mut index = FIRST;
        let mut entry = ptr::null_mut();
        let mut tag = 0;
        let safe = loop {
            if acl_get_entry(acl, index, &mut entry) != 0 {
                break io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL);
            }
            if !directory || acl_get_tag_type(entry, &mut tag) != 0 || tag != DENY {
                break false;
            }
            index = NEXT;
        };
        acl_free(acl);
        safe
    }
}

fn private(file: &File) -> bool {
    #[cfg(target_os = "macos")]
    if !acl_safe(file, false) {
        return false;
    }
    file.metadata().is_ok_and(|m| m.mode() & 0o7777 == 0o600)
}

fn owned(dir: &Root) -> bool {
    #[cfg(target_os = "macos")]
    if !acl_safe(&dir.directory, true) {
        return false;
    }
    // SAFETY: geteuid has no preconditions.
    let user = unsafe { libc::geteuid() };
    dir.directory
        .metadata()
        .is_ok_and(|m| m.uid() == user && m.mode() & 0o022 == 0)
}

// Creation of our staging file changes the parent directory's timestamps.
// During commit re-open the same directory by its full path and check the
// pinned identity, owner, permissions and ACL rather than ignoring metadata.
fn trusted(home: &Path, dir: &Path, parent: &Root) -> bool {
    owned(parent)
        && Root::open(dir)
            .and_then(|live| Ok(id(&live)? == id(parent)?))
            .unwrap_or(false)
        && (home == dir || Root::open(home).is_ok_and(|root| owned(&root)))
}

impl Snapshot {
    pub(crate) fn open(home: &Path, path: &Path) -> Result<Self> {
        #[cfg(not(test))]
        if std::env::home_dir().as_deref() != Some(home) {
            return Err(PRIVATE.into());
        }
        if ![".claude.json", ".codex/config.toml"]
            .iter()
            .any(|rel| home.join(rel).as_os_str() == path.as_os_str())
        {
            return Err(PRIVATE.into());
        }
        let dir = path.parent().ok_or(PRIVATE)?;
        let parent = Root::open(dir).map_err(|_| PRIVATE)?;
        if !trusted(home, dir, &parent) {
            return Err(PRIVATE.into());
        }
        let (original, proof) = platform::existing(&parent, path).map_err(|_| PRIVATE)?;
        if !private(&original) {
            return Err(PRIVATE.into());
        }
        let (stamp, raw) = platform::snapshot(&parent, path)
            .map_err(|_| PRIVATE)?
            .ok_or(PRIVATE)?;
        if stamp != proof {
            return Err(PRIVATE.into());
        }
        Ok(Self {
            original,
            home: home.to_owned(),
            change: Change {
                parent,
                path: path.to_owned(),
                before: Some((stamp, raw)),
                after: String::new(),
            },
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.change.path
    }

    pub(crate) fn text(&self) -> &str {
        &self
            .change
            .before
            .as_ref()
            .expect("existing configuration")
            .1
    }

    pub(crate) fn insert(
        mut self,
        at: usize,
        addition: &str,
        verify: impl FnOnce(&str) -> Result<()>,
    ) -> Result<()> {
        let text = self.text();
        let len = text.len().saturating_add(addition.len());
        if len > LIMIT || !text.is_char_boundary(at) || addition.is_empty() {
            return Err(PRIVATE.into());
        }
        let mut merged = Zeroizing::new(String::with_capacity(len));
        merged.push_str(&text[..at]);
        merged.push_str(addition);
        merged.push_str(&text[at..]);
        verify(&merged)?;
        self.change.after = std::mem::take(&mut *merged);
        // Respect cooperating writers and keep checking identity and bytes
        // for applications that do not participate in an advisory lock.
        self.original.try_lock().map_err(|_| STALE)?;
        let dir = self.path().parent().ok_or(STALE)?;
        let safe = || trusted(&self.home, dir, &self.change.parent) && private(&self.original);
        if !safe() || !self.change.parent.unchanged(dir) || !self.change.current().unwrap_or(false)
        {
            return Err(STALE.into());
        }
        platform::commit_checked(&self.change, &AtomicBool::new(false), |file| {
            safe() && private(file)
        })
        .map_err(|_| FAILED.into())
    }
}
