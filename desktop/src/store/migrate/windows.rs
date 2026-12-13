//! SQLite on Windows does not implement the Unix HAS_MOVED control. Compare
//! the two live handles (including SQLite's own handle) with a no-follow open.
pub(super) mod permissions;
use super::*;
use rusqlite::ffi;
use std::os::windows::{fs::MetadataExt, io::BorrowedHandle};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

pub(super) fn identify(seal: &mut Context, file: &File) -> Result<()> {
    let s = directory::stamp(file).map_err(|_| INVALID)?;
    for part in [
        s.id.0,
        s.id.1,
        s.born as u64,
        s.changed as u64,
        s.modified as u64,
    ] {
        seal.update(&part.to_le_bytes());
    }
    Ok(())
}

pub(super) fn modified(m: &fs::Metadata) -> (i64, i64) {
    let ticks = m.last_write_time();
    (
        (ticks / 10_000_000) as i64 - 11_644_473_600,
        (ticks % 10_000_000) as i64 * 100,
    )
}

impl Destination {
    pub(super) fn current(store: &Store) -> Result<Self> {
        let database = Path::new(store.db.path().ok_or(WRITE)?);
        let parent = database.parent().ok_or(WRITE)?;
        let root = Root::open(parent).map_err(|_| WRITE)?;
        let path = directory::path(&root.directory).map_err(|_| WRITE)?;
        let db_id = directory::database(database).map_err(|_| CHANGED)?;
        let lock = directory::database(&path.join("native.lock")).map_err(|_| CHANGED)?;
        let held: &std::fs::File = store._lock.as_deref().ok_or(WRITE)?;
        let opened = directory::stamp(held).map_err(|_| CHANGED)?;
        let mut handle = INVALID_HANDLE_VALUE;
        // SAFETY: the bundled Windows VFS writes one borrowed HANDLE. Do not
        // close or retain it beyond this connection borrow.
        let rc = unsafe {
            ffi::sqlite3_file_control(
                store.db.handle(),
                c"main".as_ptr(),
                ffi::SQLITE_FCNTL_WIN32_GET_HANDLE,
                (&mut handle as *mut std::os::windows::io::RawHandle).cast(),
            )
        };
        if rc != ffi::SQLITE_OK || handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(CHANGED.into());
        }
        // SAFETY: the live connection keeps this checked handle open.
        let file = unsafe { BorrowedHandle::borrow_raw(handle) };
        if directory::stamp(&file).map_err(|_| CHANGED)?.id != db_id || lock != opened.id {
            return Err(CHANGED.into());
        }
        Ok(Self {
            path,
            directory: root.id(),
            database: db_id,
            lock,
        })
    }

    pub(super) fn separate(&self, _: &Path, root: &Root) -> Result<()> {
        let storage = Root::open(&self.path).map_err(|_| CHANGED)?;
        if storage.id() != self.directory {
            return Err(CHANGED.into());
        }
        if storage.contains(root.id()) || root.contains(self.directory) {
            return Err("请选择与本机数据目录分开的旧版目录".into());
        }
        Ok(())
    }
}
