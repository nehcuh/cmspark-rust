//! On Windows hold each staged file with DELETE access and no sharing of
//! writes/deletes. Rename and rollback address the same live file by handle.
use super::{windows::permissions, *};
use std::{
    io::Write,
    mem::offset_of,
    os::windows::io::{AsRawHandle, FromRawHandle},
    ptr::null_mut,
    sync::Arc,
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, GENERIC_READ, GENERIC_WRITE, GetLastError, INVALID_HANDLE_VALUE,
    },
    Storage::FileSystem::*,
};

pub(in crate::store) struct Output {
    root: Root,
    path: PathBuf,
    private: bool,
}

impl Store {
    pub fn meeting_dir(&self) -> Result<PathBuf> {
        let path = Path::new(self.db.path().ok_or(WRITE)?)
            .parent()
            .ok_or(WRITE)?;
        let parent = Root::open(path).map_err(|_| WRITE)?;
        let dir = directory::path(&parent.directory)
            .map_err(|_| WRITE)?
            .join("Meetings");
        private_directory(&dir)?;
        Ok(dir)
    }
}

pub(crate) fn private_directory(dir: &Path) -> Result<()> {
    make_private_directory(dir, true)
}

pub(crate) fn create_private_directory(dir: &Path) -> Result<()> {
    make_private_directory(dir, false)
}

fn make_private_directory(dir: &Path, reuse: bool) -> Result<()> {
    let name = directory::wide(dir).map_err(|_| WRITE)?;
    // SAFETY: path and protected security attributes are borrowed only
    // during this call. An existing directory must pass the same ACL check.
    if !permissions::create(true, |security| unsafe {
        CreateDirectoryW(name.as_ptr(), security) != 0
            || (reuse && GetLastError() == ERROR_ALREADY_EXISTS)
    })? {
        return Err(WRITE.into());
    }
    let root = Root::open(dir).map_err(|_| WRITE)?;
    permissions::private(&root.directory)?;
    Ok(())
}

impl Output {
    pub(in crate::store) fn open(db: &Store) -> Result<Arc<Self>> {
        Self::private(db.meeting_dir()?)
    }

    pub(super) fn private(path: PathBuf) -> Result<Arc<Self>> {
        let root = Root::open(&path).map_err(|_| WRITE)?;
        let out = Arc::new(Self {
            root,
            path,
            private: true,
        });
        out.check()?;
        Ok(out)
    }

    // Only an explicit user export may use an ordinary directory. Pin the
    // original local drive and every ancestor before resolving its final
    // name, including the verbatim prefix returned by Windows. Never create
    // or change the ACL of the user's chosen directory.
    pub(in crate::store) fn for_export(parent: &Path) -> Result<Arc<Self>> {
        let root = Root::open(parent).map_err(|_| WRITE)?;
        let path = directory::path(&root.directory).map_err(|_| WRITE)?;
        if !root.same_directory(parent) {
            return Err(CHANGED.into());
        }
        let out = Arc::new(Self {
            root,
            path,
            private: false,
        });
        out.check()?;
        Ok(out)
    }

    pub(in crate::store) fn check(&self) -> Result<()> {
        if !self.root.same_directory(&self.path) {
            return Err(CHANGED.into());
        }
        if self.private {
            permissions::private(&self.root.directory)?;
        }
        Ok(())
    }

    pub(in crate::store) fn stage(
        self: &Arc<Self>,
        stop: &AtomicBool,
        write: impl FnOnce(&mut File) -> Result<()>,
    ) -> Result<Staged> {
        self.stage_with_suffix(stop, "", write)
    }

    pub(super) fn stage_with_suffix(
        self: &Arc<Self>,
        stop: &AtomicBool,
        suffix: &str,
        write: impl FnOnce(&mut File) -> Result<()>,
    ) -> Result<Staged> {
        self.stage_named(stop, Uuid::new_v4(), suffix, write)
    }

    pub(super) fn stage_named(
        self: &Arc<Self>,
        stop: &AtomicBool,
        ticket: Uuid,
        suffix: &str,
        write: impl FnOnce(&mut File) -> Result<()>,
    ) -> Result<Staged> {
        check(stop)?;
        self.check()?;
        if !matches!(suffix, "" | ".webm" | ".wav" | ".txt" | ".md") {
            return Err(WRITE.into());
        }
        let path = self.path.join(format!(".{ticket}.part{suffix}"));
        let file = create_private(&path)?;
        let mut staged = Staged {
            file,
            output: self.clone(),
            path,
            id: None,
            keep: false,
        };
        permissions::private(&staged.file)?;
        self.check()?;
        if directory::stamp(&staged.file).map_err(|_| CHANGED)?.id.0 != self.root.id().0
            || directory::path(&staged.file).map_err(|_| CHANGED)? != staged.path
        {
            return Err(CHANGED.into());
        }
        write(&mut staged.file)?;
        check(stop)?;
        staged.file.sync_all().map_err(|_| WRITE)?;
        let stamp = directory::stamp(&staged.file).map_err(|_| WRITE)?;
        staged.id = Some((stamp.id, stamp.size));
        staged.verify()?;
        check(stop)?;
        Ok(staged)
    }

    pub(super) fn id(&self) -> Result<Identity> {
        Ok(self.root.id())
    }

    pub(super) fn reclaim(&self, name: &str, _: &str, valid: impl FnOnce(&File) -> bool) {
        use std::os::windows::fs::OpenOptionsExt;
        // Deny writers and renames while validating the private disk handle.
        let path = self.path.join(name);
        let Ok(file) = File::options()
            .access_mode(GENERIC_READ | DELETE)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
        else {
            return;
        };
        if directory::stamp(&file).is_ok_and(|meta| meta.id.0 == self.root.id().0)
            && file.metadata().is_ok_and(|meta| meta.is_file())
            && directory::path(&file).is_ok_and(|current| current == path)
            && permissions::private(&file).is_ok()
            && valid(&file)
            && self.check().is_ok()
        {
            discard_private(&file);
        }
    }

    pub(in crate::store) fn text(
        self: &Arc<Self>,
        body: &str,
        stop: &AtomicBool,
    ) -> Result<Staged> {
        self.stage(stop, |file| {
            file.write_all(body.as_bytes()).map_err(|_| WRITE.into())
        })
    }
}

pub(in crate::store) struct Staged {
    file: File,
    output: Arc<Output>,
    path: PathBuf,
    id: Option<(Identity, u64)>,
    keep: bool,
}

impl Staged {
    pub(super) fn playable_webm(&self, stop: &AtomicBool) -> Result<bool> {
        self.output.check()?;
        self.verify()?;
        let playable = crate::transcription::validate_webm(&self.path, stop).is_ok();
        check(stop)?;
        self.output.check()?;
        self.verify()?;
        Ok(playable)
    }

    pub(in crate::store) fn verify(&self) -> Result<()> {
        self.output.check()?;
        let now = directory::stamp(&self.file).map_err(|_| CHANGED)?;
        if self.id != Some((now.id, now.size))
            || now.id.0 != self.output.root.id().0
            || directory::path(&self.file).map_err(|_| CHANGED)? != self.path
        {
            return Err(CHANGED.into());
        }
        permissions::private(&self.file)
    }

    pub(in crate::store) fn publish(&mut self, name: &str) -> Result<()> {
        if name.starts_with('.') || !directory::component(name) {
            return Err(WRITE.into());
        }
        self.verify()?;
        let dest = self.output.path.join(name);
        let wide = directory::wide(&dest).map_err(|_| WRITE)?;
        let bytes = (wide.len() - 1) * 2;
        let len = size_of::<FILE_RENAME_INFO>() + bytes;
        let mut data = vec![0usize; len.div_ceil(size_of::<usize>())];
        let info = data.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: usize provides pointer alignment. The zeroed header means
        // ReplaceIfExists=false, RootDirectory=NULL. FileName is variable
        // length and the allocation above includes room for a trailing NUL.
        if unsafe {
            (*info).FileNameLength = bytes as u32;
            let target = info
                .cast::<u8>()
                .add(offset_of!(FILE_RENAME_INFO, FileName))
                .cast();
            std::ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
            SetFileInformationByHandle(
                self.file.as_raw_handle(),
                FileRenameInfo,
                info.cast(),
                len as u32,
            )
        } == 0
        {
            return Err(WRITE.into());
        }
        self.path = dest;
        self.verify()
    }

    pub(in crate::store) fn finish(&mut self) {
        self.keep = true;
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.keep {
            discard_private(&self.file);
        }
    }
}

/// Create one private file under a pinned, validated directory. No other
/// opener may modify or remove the archive while its owner holds this handle.
pub(crate) fn create_private(path: &Path) -> Result<File> {
    open_file(path, false)
}

/// Scratch playback audio must not be readable by a second handle. Delete
/// on close also covers a crashed player; never record its name in SQLite.
pub(crate) fn playback_cache(dir: &Path) -> Result<File> {
    let parent = Output::private(dir.to_path_buf())?;
    let path = dir.join(format!(".{}.play", Uuid::new_v4()));
    let file = open_file(&path, true)?;
    parent.check()?;
    permissions::private(&file)?;
    if directory::path(&file).map_err(|_| CHANGED)? != path {
        return Err(CHANGED.into());
    }
    Ok(file)
}

fn open_file(path: &Path, temporary: bool) -> Result<File> {
    let name = directory::wide(path).map_err(|_| WRITE)?;
    // SAFETY: CREATE_NEW prevents replacement. Successful ownership is
    // transferred immediately to an RAII guard before running the copy.
    let handle = permissions::create(false, |security| unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE | DELETE,
            if temporary { 0 } else { FILE_SHARE_READ },
            security,
            CREATE_NEW,
            FILE_FLAG_OPEN_REPARSE_POINT
                | if temporary {
                    FILE_FLAG_DELETE_ON_CLOSE | FILE_ATTRIBUTE_TEMPORARY
                } else {
                    0
                },
            null_mut(),
        )
    })?;
    if handle == INVALID_HANDLE_VALUE {
        return Err(WRITE.into());
    }
    // SAFETY: owned successful CreateFileW handle.
    Ok(unsafe { File::from_raw_handle(handle) })
}

pub(in crate::store) fn discard_private(file: &File) {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: mark only this exact owned file for deletion on close;
    // never resolve a mutable path during rollback.
    unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        );
    }
}

pub(crate) fn publish_private(
    out: &Path,
    stop: &AtomicBool,
    write: impl FnOnce(&mut File) -> Result<()>,
    validate: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let name = out.file_name().and_then(|n| n.to_str()).ok_or(WRITE)?;
    let (id, ext) = name.split_once('.').ok_or(WRITE)?;
    if !matches!(ext, "wav" | "txt" | "webm" | "md")
        || !Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
    {
        return Err(WRITE.into());
    }
    let dir = Output::private(out.parent().ok_or(WRITE)?.to_path_buf())?;
    let mut item = dir.stage_with_suffix(stop, &format!(".{ext}"), write)?;
    validate(&item.path)?;
    dir.check()?;
    check(stop)?;
    item.publish(name)?;
    dir.check()?;
    item.verify()?;
    item.finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn picked_export_only_creates_private_files_and_cannot_replace_an_existing_name() {
        let sandbox = crate::store::private_test_dir();
        let dir = sandbox.path().join("用户导出");
        fs::create_dir(&dir).unwrap();
        let out = Output::for_export(&dir).unwrap();
        let stop = AtomicBool::new(false);
        let mut file = out.text("合成会议", &stop).unwrap();
        permissions::private(&file.file).unwrap();
        let existing = dir.join("existing.txt");
        fs::write(&existing, "prior").unwrap();
        fs::hard_link(&existing, dir.join("alias.txt")).unwrap();
        for name in [
            "",
            ".hidden.txt",
            "..",
            "child/other.txt",
            r"..\other.txt",
            "existing.txt",
            "alias.txt",
            "nul.txt",
            "COM1.txt",
            "report.txt:stream",
            "report.txt.",
            "report.txt ",
        ] {
            assert!(file.publish(name).is_err(), "{name:?}");
        }
        assert_eq!(fs::read_to_string(&existing).unwrap(), "prior");
        file.publish("会议记录.txt").unwrap();
        assert!(fs::write(dir.join("会议记录.txt"), "replace").is_err());
        assert!(fs::rename(&dir, sandbox.path().join("moved")).is_err());
        file.verify().unwrap();
        file.finish();
        drop(file);
        let path = dir.join("会议记录.txt");
        let opened = File::open(&path).unwrap();
        permissions::private(&opened).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "合成会议");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
    }

    #[test]
    fn picked_export_rejects_nonlocal_destinations_and_removes_cancelled_writes() {
        for name in [
            r"\\localhost\share",
            r"\\.\C:\Users",
            r"\\?\UNC\localhost\share",
            "relative",
            r"C:\",
        ] {
            assert!(Output::for_export(Path::new(name)).is_err());
        }
        let sandbox = crate::store::private_test_dir();
        let dir = sandbox.path().join("out");
        fs::create_dir(&dir).unwrap();
        assert!(Output::for_export(&dir.join("..")).is_err());
        let out = Output::for_export(&dir).unwrap();
        let stop = AtomicBool::new(false);
        assert!(
            out.stage(&stop, |file| {
                file.write_all(b"cancel").unwrap();
                stop.store(true, std::sync::atomic::Ordering::Release);
                Ok(())
            })
            .is_err()
        );
        assert!(fs::read_dir(&dir).unwrap().next().is_none());
        let mut staged = out.text("temporary", &AtomicBool::new(false)).unwrap();
        staged.publish("cancelled.txt").unwrap();
        drop(staged);
        assert!(fs::read_dir(&dir).unwrap().next().is_none());
    }
}
