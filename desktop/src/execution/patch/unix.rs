use super::*;
use std::{
    ffi::{CStr, CString},
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        io::{AsRawFd, FromRawFd},
    },
};

const INVALID: io::ErrorKind = io::ErrorKind::InvalidData;
type Id = (u64, u64);
#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    pub(super) id: Id,
    mode: u32,
    changed: (i64, i64),
}
pub(super) fn id(parent: &Root) -> io::Result<Id> {
    let m = parent.directory.metadata()?;
    Ok((m.dev(), m.ino()))
}
fn stamp(file: &File) -> io::Result<Stamp> {
    let m = file.metadata()?;
    // SAFETY: reads the effective UID and touches no other process.
    if !m.is_file()
        || m.nlink() != 1
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o7111 != 0
        || m.mode() & 0o600 != 0o600
        || m.len() > LIMIT as u64
    {
        return Err(INVALID.into());
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        if m.st_flags() != 0 {
            return Err(INVALID.into());
        }
    }
    Ok(Stamp {
        id: (m.dev(), m.ino()),
        mode: m.mode() & 0o777,
        changed: (m.ctime(), m.ctime_nsec()),
    })
}
fn name(path: &Path) -> io::Result<CString> {
    Ok(CString::new(
        path.file_name().ok_or(INVALID)?.as_encoded_bytes(),
    )?)
}
fn open(root: &Root, name: &CStr, create: bool) -> io::Result<File> {
    let flags = libc::O_CLOEXEC
        | libc::O_NOFOLLOW
        | libc::O_NONBLOCK
        | if create {
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL
        } else {
            libc::O_RDONLY
        };
    // SAFETY: the descriptor and one NUL-terminated component are live.
    // Transfer ownership only for a successful, non-following openat.
    unsafe {
        let fd = libc::openat(root.directory.as_raw_fd(), name.as_ptr(), flags, 0o600u32);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_fd(fd))
    }
}

pub(super) fn existing(root: &Root, path: &Path) -> io::Result<(File, Stamp)> {
    let file = open(root, &name(path)?, false)?;
    let proof = stamp(&file)?;
    Ok((file, proof))
}

pub(super) fn snapshot(root: &Root, path: &Path) -> io::Result<Option<(Stamp, String)>> {
    let leaf = name(path)?;
    let mut file = match open(root, &leaf, false) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let before = stamp(&file)?;
    if before.id.0 != id(root)?.0 {
        return Err(INVALID.into());
    }
    let raw = content(&mut file)?;
    if stamp(&file)? != before || stamp(&open(root, &leaf, false)?)? != before {
        return Err(INVALID.into());
    }
    Ok(Some((before, raw)))
}
fn rename(root: &Root, tmp: &CStr, dest: &CStr, replace: bool) -> io::Result<()> {
    let d = root.directory.as_raw_fd();
    // SAFETY: both single-component names refer to the same pinned
    // directory. Never fall back to overwriting an unverified destination.
    let rc = unsafe {
        #[cfg(target_os = "macos")]
        {
            libc::renameatx_np(
                d,
                tmp.as_ptr(),
                d,
                dest.as_ptr(),
                if replace {
                    libc::RENAME_SWAP
                } else {
                    libc::RENAME_EXCL
                },
            )
        }
        #[cfg(target_os = "linux")]
        {
            libc::renameat2(
                d,
                tmp.as_ptr(),
                d,
                dest.as_ptr(),
                if replace {
                    libc::RENAME_EXCHANGE
                } else {
                    libc::RENAME_NOREPLACE
                },
            )
        }
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
fn remove(root: &Root, path: &CStr, expected: Id) -> io::Result<()> {
    if stamp(&open(root, path, false)?)?.id != expected {
        return Err(INVALID.into());
    }
    // SAFETY: unlink only the generated, verified staging name at its
    // pinned parent. This call never follows links or removes directories.
    if unsafe { libc::unlinkat(root.directory.as_raw_fd(), path.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(super) fn commit(change: &Change, stop: &AtomicBool) -> io::Result<()> {
    commit_checked(change, stop, |_| true)
}

pub(super) fn commit_checked(
    change: &Change,
    stop: &AtomicBool,
    check_stage: impl Fn(&File) -> bool,
) -> io::Result<()> {
    let parent = &change.parent;
    let dest = name(&change.path)?;
    let stage = CString::new(format!(".cmspark-review-{}", uuid::Uuid::new_v4()))?;
    let mut file = open(parent, &stage, true)?;
    let new = stamp(&file)?.id;
    let result = (|| {
        if !check_stage(&file) {
            return Err(INVALID.into());
        }
        file.write_all(change.after.as_bytes())?;
        if let Some((before, _)) = &change.before {
            file.set_permissions(std::fs::Permissions::from_mode(before.mode))?;
        }
        file.sync_all()?;
        if !check_stage(&file)
            || stamp(&file)? != stamp(&open(parent, &stage, false)?)?
            || !change.current()?
            || stop.load(Ordering::Acquire)
        {
            return Err(INVALID.into());
        }
        rename(parent, &stage, &dest, change.before.is_some())
    })();
    if let Err(e) = result {
        let _ = remove(parent, &stage, new);
        return Err(e);
    }
    if let Some((old, expected)) = &change.before {
        // The exchange preserved the displaced file. Verify its identity
        // and exact bytes before dropping it. A rename changes its ctime.
        let mut original = open(parent, &stage, false)?;
        let proof = stamp(&original)?;
        if proof.id != old.id || proof.mode != old.mode || content(&mut original)? != *expected {
            if stamp(&open(parent, &dest, false)?)?.id == new
                && stamp(&open(parent, &stage, false)?)?.id == proof.id
            {
                rename(parent, &stage, &dest, true)?;
                remove(parent, &stage, new)?;
            }
            return Err(INVALID.into());
        }
        remove(parent, &stage, old.id)?;
    }
    parent.directory.sync_all()
}
