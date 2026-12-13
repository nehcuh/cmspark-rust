use super::*;
use crate::library::directory;
pub(super) use directory::Stamp;
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt};
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, ReplaceFileW};

const INVALID: io::ErrorKind = io::ErrorKind::InvalidData;
pub(super) fn id(parent: &Root) -> io::Result<(u64, u64)> {
    Ok(parent.id())
}

pub(super) fn snapshot(root: &Root, path: &Path) -> io::Result<Option<(Stamp, String)>> {
    let mut file = match directory::selected(path, false) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let before = directory::stamp(&file)?;
    if before.id.0 != root.id().0
        || before.size > LIMIT as u64
        || file.metadata()?.permissions().readonly()
        || directory::path(&file)? != path
    {
        return Err(INVALID.into());
    }
    let raw = content(&mut file)?;
    if directory::stamp(&file)? != before {
        return Err(INVALID.into());
    }
    Ok(Some((before, raw)))
}

fn rename(from: &Path, to: &Path, backup: Option<&Path>) -> io::Result<()> {
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let source = wide(from);
    let dest = wide(to);
    // SAFETY: these validated paths are single components in a pinned
    // directory. Each UTF-16 buffer remains alive and NUL terminated.
    let ok = unsafe {
        if let Some(backup) = backup {
            let keep = wide(backup);
            ReplaceFileW(
                dest.as_ptr(),
                source.as_ptr(),
                keep.as_ptr(),
                0,
                std::ptr::null(),
                std::ptr::null(),
            )
        } else {
            MoveFileExW(source.as_ptr(), dest.as_ptr(), 0)
        }
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
pub(super) fn commit(change: &Change, stop: &AtomicBool) -> io::Result<()> {
    let temporary = || {
        change
            .path
            .with_file_name(format!(".cmspark-review-{}", uuid::Uuid::new_v4()))
    };
    let stage = temporary();
    let backup = temporary();
    let mut file = File::options()
        .write(true)
        .read(true)
        .create_new(true)
        .share_mode(0)
        .open(&stage)?;
    let staged = directory::stamp(&file)?.id;
    let result = (|| {
        file.write_all(change.after.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if !change.current()?
            || directory::stamp(&directory::selected(&stage, false)?)?.id != staged
            || stop.load(Ordering::Acquire)
        {
            return Err(INVALID.into());
        }
        rename(
            &stage,
            &change.path,
            change.before.as_ref().map(|_| backup.as_path()),
        )
    })();
    if let Err(e) = result {
        if directory::selected(&stage, false)
            .and_then(|f| directory::stamp(&f))
            .is_ok_and(|s| s.id == staged)
        {
            let _ = std::fs::remove_file(stage);
        }
        return Err(e);
    }
    if let Some((old, expected)) = &change.before {
        let (displaced, actual) = snapshot(&change.parent, &backup)?.ok_or(INVALID)?;
        if displaced.id != old.id || actual != *expected {
            if directory::stamp(&directory::selected(&change.path, false)?)?.id == staged {
                rename(&backup, &change.path, Some(&stage))?;
            }
            return Err(INVALID.into());
        }
        std::fs::remove_file(backup)?;
    }
    Ok(())
}
