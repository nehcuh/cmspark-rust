//! Quarantine one verified component under a fresh, journalled UUID first.
//! Never pass the user-visible name directly to unlink or replace a target.
use super::*;
use std::{
    ffi::{CStr, CString},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
};

pub(super) fn current(root: &Root, path: &Path) -> Result<()> {
    let opened = root.directory.metadata().map_err(|_| CHANGED)?;
    let actual = Root::open_store(path)
        .and_then(|r| r.directory.metadata())
        .map_err(|_| CHANGED)?;
    // SAFETY: geteuid has no preconditions.
    if (opened.dev(), opened.ino()) != (actual.dev(), actual.ino())
        || actual.mode() & 0o077 != 0
        || actual.uid() != unsafe { libc::geteuid() }
    {
        return Err(CHANGED.into());
    }
    Ok(())
}

pub(super) fn stamp(file: &File, root: &Root) -> Result<Stamp> {
    let meta = file.metadata().map_err(|_| CHANGED)?;
    let dir = root.directory.metadata().map_err(|_| CHANGED)?;
    // SAFETY: geteuid has no preconditions.
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.dev() != dir.dev()
        || meta.mode() & 0o077 != 0
        || meta.uid() != unsafe { libc::geteuid() }
    {
        return Err(CHANGED.into());
    }
    Ok(Stamp {
        stable: format!(
            "{}:{}:{}:{}:{}:{}:{:?}",
            dir.dev(),
            dir.ino(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.created().ok()
        ),
        change: (meta.ctime(), meta.ctime_nsec()),
        size: meta.len(),
    })
}

fn exclusive(root: &Root, source: &CStr, dest: &CStr) -> bool {
    let fd = root.directory.as_raw_fd();
    // SAFETY: both validated single components are relative to one pinned
    // directory. Both operating systems atomically refuse replacement.
    let rc = unsafe {
        #[cfg(target_os = "macos")]
        {
            libc::renameatx_np(fd, source.as_ptr(), fd, dest.as_ptr(), libc::RENAME_EXCL)
        }
        #[cfg(target_os = "linux")]
        {
            libc::renameat2(
                fd,
                source.as_ptr(),
                fd,
                dest.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        }
    };
    rc == 0
}

pub(super) fn remove(plan: &Purge, item: &Entry, expected: &Stamp, staged: bool) -> Result<()> {
    let root = &plan.root;
    let original = CString::new(item.job.file.as_str()).map_err(|_| CHANGED)?;
    let pending = CString::new(item.pending()).map_err(|_| CHANGED)?;
    let file = directory::selected(
        &plan.path.join(if staged {
            item.pending()
        } else {
            item.job.file.clone()
        }),
        true,
    )
    .map_err(|_| CHANGED)?;
    if stamp(&file, root)? != *expected {
        return Err(CHANGED.into());
    }
    if !staged && !exclusive(root, &original, &pending) {
        return Err(WRITE.into());
    }
    let target = plan.path.join(item.pending());
    let valid = || -> Result<()> {
        current(root, &plan.path)?;
        let now = directory::selected(&target, true).map_err(|_| CHANGED)?;
        let pinned = stamp(&file, root)?;
        if pinned.stable != expected.stable || stamp(&now, root)? != pinned {
            return Err(CHANGED.into());
        }
        Ok(())
    };
    if let Err(e) = valid() {
        if !staged {
            exclusive(root, &pending, &original);
        }
        return Err(e);
    }
    // SAFETY: the private, freshly minted UUID is a single component.
    // Check the pinned identity again after the exclusive rename above.
    if unsafe { libc::unlinkat(root.directory.as_raw_fd(), pending.as_ptr(), 0) } != 0 {
        return Err(WRITE.into());
    }
    Ok(())
}
