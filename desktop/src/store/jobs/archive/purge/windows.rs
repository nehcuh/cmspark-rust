//! On Windows request DELETE only after confirmation, deny concurrent
//! mutation and mark the verified handle for removal, never a pathname.
use super::*;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use windows_sys::Win32::{Foundation::GENERIC_READ, Storage::FileSystem::*};

pub(super) fn current(root: &Root, path: &Path) -> Result<()> {
    if !root.same_directory(path) {
        return Err(CHANGED.into());
    }
    crate::store::migrate::verify_private(&root.directory)
}
pub(super) fn stamp(file: &File, root: &Root) -> Result<Stamp> {
    let meta = directory::stamp(file).map_err(|_| CHANGED)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) || meta.id.0 != root.id().0 {
        return Err(CHANGED.into());
    }
    crate::store::migrate::verify_private(file)?;
    Ok(Stamp {
        stable: format!(
            "{:?}:{:?}:{}:{}:{}",
            root.id(),
            meta.id,
            meta.born,
            meta.size,
            meta.modified
        ),
        change: (meta.changed, 0),
        size: meta.size,
    })
}
pub(super) fn remove(plan: &Purge, item: &Entry, expected: &Stamp, staged: bool) -> Result<()> {
    if staged {
        return Err(CHANGED.into());
    }
    let path = item.job.path(&plan.path)?;
    let file = File::options()
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)
        .map_err(|_| WRITE)?;
    if stamp(&file, &plan.root)? != *expected
        || directory::path(&file).map_err(|_| CHANGED)? != path
    {
        return Err(CHANGED.into());
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the verified disk file remains open, with no sharing for
    // writers or renames. The input pointer and size describe one value.
    let rc = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if rc == 0 {
        return Err(WRITE.into());
    }
    Ok(())
}
