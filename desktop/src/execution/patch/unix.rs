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
// Rollback needs the directory entry's identity even when the displaced
// item became unreadable, grew too large, gained a link or is a symlink.
// Never follow that entry or depend on it passing the content policy.
fn entry_id(root: &Root, path: &CStr) -> io::Result<Id> {
    let mut raw = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: root pins a live directory; path is one NUL-terminated leaf.
    // fstatat initializes the struct on success and does not follow links.
    let meta = unsafe {
        if libc::fstatat(
            root.directory.as_raw_fd(),
            path.as_ptr(),
            raw.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        raw.assume_init()
    };
    #[cfg(target_os = "macos")]
    let device = meta.st_dev as u64;
    #[cfg(target_os = "linux")]
    let device = meta.st_dev;
    Ok((device, meta.st_ino))
}

fn remove(root: &Root, path: &CStr, expected: Id) -> io::Result<()> {
    if entry_id(root, path)? != expected {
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
        if stamp(&file)? != stamp(&open(parent, &stage, false)?)?
            || !change.current()?
            || !check_stage(&file)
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
        // An exchange changes ctime. Snapshot both sides again, checking
        // content as well as identity. Every fallible operation up to the
        // removal of the displaced file must flow through rollback.
        let mut displaced = old.id;
        let verified = (|| {
            displaced = entry_id(parent, &stage)?;
            if displaced != old.id {
                return Err(INVALID.into());
            }
            let mut original = open(parent, &stage, false)?;
            let mut written = open(parent, &dest, false)?;
            let before = stamp(&original)?;
            let after = stamp(&written)?;
            if before.id != old.id
                || before.mode != old.mode
                || after.id != new
                || after.mode != old.mode
                || !check_stage(&original)
                || !check_stage(&written)
                || zeroize::Zeroizing::new(content(&mut original)?).as_str() != expected
                || zeroize::Zeroizing::new(content(&mut written)?).as_str() != change.after
                || stamp(&open(parent, &stage, false)?)? != before
                || stamp(&open(parent, &dest, false)?)? != after
            {
                return Err(INVALID.into());
            }
            parent.directory.sync_all()?;
            remove(parent, &stage, old.id)
        })();
        if let Err(error) = verified {
            // A second writer may already have replaced either leaf. In
            // that case preserve both rather than overwriting their work.
            if entry_id(parent, &dest).ok() == Some(new)
                && entry_id(parent, &stage).ok() == Some(displaced)
                && rename(parent, &stage, &dest, true).is_ok()
                && entry_id(parent, &dest).ok() == Some(displaced)
            {
                let _ = remove(parent, &stage, new);
                let _ = parent.directory.sync_all();
            }
            return Err(error);
        }
    }
    parent.directory.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, os::unix::fs::symlink};

    fn fixture() -> (tempfile::TempDir, Change) {
        let temp = crate::store::private_test_dir();
        let base = temp.path().canonicalize().unwrap();
        let parent = Root::open(&base).unwrap();
        let path = base.join(".claude.json");
        fs::write(&path, b"before").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let before = snapshot(&parent, &path).unwrap();
        (
            temp,
            Change {
                path,
                parent,
                before,
                after: "new-only".into(),
            },
        )
    }

    #[test]
    fn exchange_rolls_back_unreadable_changed_or_replaced_originals() {
        for fault in [
            "locked",
            "read-only",
            "executable",
            "linked",
            "symlink",
            "oversize",
            "non-utf8",
            "edited",
            "replacement",
            #[cfg(target_os = "macos")]
            "flags",
        ] {
            let (_temp, change) = fixture();
            let path = &change.path;
            let dir = path.parent().unwrap();
            let other = dir.join("peer");
            let displaced = Cell::new(None);
            // Inject once, after the last current() and before exchanging
            // names. Capture the exact identity that must be returned.
            let outcome = commit_checked(&change, &AtomicBool::new(false), |stage| {
                if stage.metadata().unwrap().len() != 0 && displaced.get().is_none() {
                    match fault {
                        "locked" | "read-only" | "executable" => {
                            let mode = match fault {
                                "locked" => 0,
                                "read-only" => 0o400,
                                _ => 0o700,
                            };
                            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap()
                        }
                        "linked" => fs::hard_link(path, &other).unwrap(),
                        "symlink" => {
                            fs::rename(path, &other).unwrap();
                            symlink(&other, path).unwrap();
                        }
                        "oversize" => fs::write(path, vec![b'x'; LIMIT + 1]).unwrap(),
                        "non-utf8" => fs::write(path, [0xff]).unwrap(),
                        "edited" => fs::write(path, b"edited").unwrap(),
                        "replacement" => {
                            fs::rename(path, &other).unwrap();
                            fs::write(path, b"other").unwrap();
                        }
                        #[cfg(target_os = "macos")]
                        "flags" => {
                            let file = File::open(path).unwrap();
                            // SAFETY: the temporary fixture owns the live file.
                            assert_eq!(
                                unsafe { libc::fchflags(file.as_raw_fd(), libc::UF_NODUMP) },
                                0
                            );
                        }
                        _ => unreachable!(),
                    }
                    displaced.set(Some(path.symlink_metadata().unwrap().ino()));
                }
                true
            });
            assert!(outcome.is_err(), "{fault}");
            let restored = path.symlink_metadata().unwrap();
            assert_eq!(Some(restored.ino()), displaced.get(), "{fault}");
            assert!(
                dir.read_dir().unwrap().all(|item| {
                    !item
                        .unwrap()
                        .file_name()
                        .as_encoded_bytes()
                        .starts_with(b".cmspark-review-")
                }),
                "{fault}"
            );
            if fault == "locked" {
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            }
            assert!(fs::read(path).unwrap() != b"new-only", "{fault}");
        }
    }

    #[test]
    fn rollback_preserves_a_second_writer_that_replaced_the_destination() {
        let (_temp, change) = fixture();
        let path = &change.path;
        let dir = path.parent().unwrap();
        let result = commit_checked(&change, &AtomicBool::new(false), |file| {
            // The original is only passed to the validator after exchange.
            if file.metadata().unwrap().ino() == change.before.as_ref().unwrap().0.id.1 {
                let latest = dir.join("latest");
                fs::write(&latest, b"other writer").unwrap();
                fs::rename(latest, path).unwrap();
                return false;
            }
            true
        });
        assert!(result.is_err());
        assert!(fs::read(path).unwrap() == b"other writer");
        let backup = dir
            .read_dir()
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p != path)
            .unwrap();
        assert!(fs::read(backup).unwrap() == b"before");
    }
}
