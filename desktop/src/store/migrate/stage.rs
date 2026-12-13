//! One pinned descriptor for the selected output directory, regardless of
//! file count. Staged content is fsynced and closed before SQLite takes its
//! write lock. Relative, exclusive publication keeps existing files intact.
use super::*;
use std::{
    ffi::{CStr, CString},
    io::Write,
    mem::MaybeUninit,
    os::fd::{AsRawFd, FromRawFd},
    sync::Arc,
};
use uuid::Uuid;

pub(in crate::store) struct Output {
    path: PathBuf,
    dir: File,
    private: bool,
}

// Bind closed names to the exact inode and version we created. A successful
// rename changes ctime, so publication rechecks identity, size and mtime.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    #[cfg(target_os = "macos")]
    id: (libc::dev_t, libc::ino_t, i64, i64),
    #[cfg(target_os = "linux")]
    id: (libc::dev_t, libc::ino_t),
    length: i64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    fn read(file: &File, name: Option<&CStr>) -> Result<Self> {
        let mut raw = MaybeUninit::uninit();
        // SAFETY: both descriptors and an optional NUL-terminated component
        // are live for this call. Read the output only on success.
        let meta = unsafe {
            let result = match name {
                Some(name) => libc::fstatat(
                    file.as_raw_fd(),
                    name.as_ptr(),
                    raw.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                ),
                None => libc::fstat(file.as_raw_fd(), raw.as_mut_ptr()),
            };
            if result != 0 {
                return Err(CHANGED.into());
            }
            raw.assume_init()
        };
        if meta.st_mode & libc::S_IFMT != libc::S_IFREG
            || meta.st_nlink != 1
            || meta.st_mode & 0o077 != 0
            || meta.st_uid != unsafe { libc::geteuid() }
        {
            return Err(CHANGED.into());
        }
        Ok(Self {
            #[cfg(target_os = "linux")]
            id: (meta.st_dev, meta.st_ino),
            #[cfg(target_os = "macos")]
            id: (
                meta.st_dev,
                meta.st_ino,
                meta.st_birthtime,
                meta.st_birthtime_nsec,
            ),
            length: meta.st_size,
            modified: (meta.st_mtime, meta.st_mtime_nsec),
            changed: (meta.st_ctime, meta.st_ctime_nsec),
        })
    }
}

pub(in crate::store) struct Staged {
    output: Arc<Output>,
    name: CString,
    stamp: Stamp,
    keep: bool,
}

impl Output {
    pub(in crate::store) fn open(db: &Store) -> Result<Arc<Self>> {
        Self::private(db.meeting_dir()?)
    }
    pub(super) fn private(path: PathBuf) -> Result<Arc<Self>> {
        #[cfg(target_os = "linux")]
        let dir = Root::open(&path).map_err(|_| WRITE)?.directory;
        #[cfg(target_os = "macos")]
        use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt};
        #[cfg(target_os = "macos")]
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
            .open(&path)
            .map_err(|_| WRITE)?;
        let out = Arc::new(Self {
            path,
            dir,
            private: true,
        });
        out.check()?;
        Ok(out)
    }

    // Picker-authorized exports may go to a normal user directory. The new
    // file is always 0600. Reuse descriptor-relative local-only traversal,
    // accepting only Darwin's own temporary-directory aliases.
    pub(in crate::store) fn for_export(parent: &Path) -> Result<Arc<Self>> {
        if !parent.is_absolute() || parent.is_symlink() {
            return Err(WRITE.into());
        }
        #[cfg(target_os = "macos")]
        let path = if let Ok(tail) = parent.strip_prefix("/var/folders") {
            Path::new("/private/var/folders").join(tail)
        } else if let Ok(tail) = parent.strip_prefix("/tmp") {
            Path::new("/private/tmp").join(tail)
        } else {
            parent.to_path_buf()
        };
        #[cfg(target_os = "linux")]
        let path = parent.to_path_buf();
        let root = Root::open(&path).map_err(|_| WRITE)?;
        if parent.canonicalize().map_err(|_| WRITE)? != path || !root.unchanged(&path) {
            return Err(CHANGED.into());
        }
        let out = Arc::new(Self {
            path,
            dir: root.directory,
            private: false,
        });
        out.check()?;
        Ok(out)
    }

    pub(in crate::store) fn check(&self) -> Result<()> {
        let current = self.path.symlink_metadata().map_err(|_| CHANGED)?;
        let opened = self.dir.metadata().map_err(|_| CHANGED)?;
        if !current.is_dir()
            || (self.private
                && (current.mode() & 0o077 != 0 || current.uid() != unsafe { libc::geteuid() }))
            || opened.dev() != current.dev()
            || opened.ino() != current.ino()
            || self.path.canonicalize().map_err(|_| CHANGED)? != self.path
        {
            return Err(CHANGED.into());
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
        let name = CString::new(format!(".{ticket}.part{suffix}")).map_err(|_| WRITE)?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW;
        // SAFETY: path is one fresh local UUID component. O_EXCL forbids
        // replacement and a successful descriptor is owned by exactly one File.
        let mut file = unsafe {
            let fd = libc::openat(
                self.dir.as_raw_fd(),
                name.as_ptr(),
                flags,
                0o600 as libc::c_int,
            );
            if fd < 0 {
                return Err(WRITE.into());
            }
            File::from_raw_fd(fd)
        };
        let mut staged = Staged {
            output: self.clone(),
            name,
            stamp: Stamp::read(&file, None)?,
            keep: false,
        };
        let result = write(&mut file);
        staged.stamp = Stamp::read(&file, None)?;
        result?;
        check(stop)?;
        file.sync_all().map_err(|_| WRITE)?;
        staged.stamp = Stamp::read(&file, None)?;
        check(stop)?;
        Ok(staged)
    }

    pub(super) fn id(&self) -> Result<Identity> {
        self.dir
            .metadata()
            .map(|m| identity(&m))
            .map_err(|_| CHANGED.into())
    }

    pub(super) fn reclaim(&self, name: &str, quarantine: &str, valid: impl FnOnce(&File) -> bool) {
        let Ok(file) = crate::library::directory::selected(&self.path.join(name), true) else {
            return;
        };
        let Ok(before) = Stamp::read(&file, None) else {
            return;
        };
        let (Ok(name), Ok(pending)) = (CString::new(name), CString::new(quarantine)) else {
            return;
        };
        if !valid(&file)
            || self.check().is_err()
            || Stamp::read(&self.dir, Some(&name)) != Ok(before)
        {
            return;
        }
        // Move the candidate aside without clobbering a concurrent replacement.
        // The quarantine name is also covered by the durable ticket.
        let moved = name != pending;
        if moved && !exclusive(&self.dir, &name, &pending) {
            return;
        }
        if !Stamp::read(&file, None).is_ok_and(|after| {
            after.same_content(&before)
                && self.check().is_ok()
                && Stamp::read(&self.dir, Some(&pending)) == Ok(after)
        }) {
            if moved {
                exclusive(&self.dir, &pending, &name);
            }
            return;
        }
        // SAFETY: this is the rechecked, single-component private quarantine
        // under the pinned directory, never an external or user-chosen name.
        unsafe {
            libc::unlinkat(self.dir.as_raw_fd(), pending.as_ptr(), 0);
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

impl Staged {
    // Run on the private staged copy before BEGIN IMMEDIATE. The original
    // archive may change or disappear before confirmation.
    pub(super) fn playable_webm(&self, stop: &AtomicBool) -> Result<bool> {
        self.output.check()?;
        self.verify()?;
        let path = self
            .output
            .path
            .join(self.name.to_str().map_err(|_| WRITE)?);
        let playable = crate::transcription::validate_webm(&path, stop).is_ok();
        check(stop)?;
        self.output.check()?;
        self.verify()?;
        Ok(playable)
    }

    pub(in crate::store) fn verify(&self) -> Result<()> {
        if Stamp::read(&self.output.dir, Some(&self.name))? != self.stamp {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(in crate::store) fn publish(&mut self, name: &str) -> Result<()> {
        if name.is_empty() || name.contains('/') || name.starts_with('.') {
            return Err(WRITE.into());
        }
        let dest = CString::new(name).map_err(|_| WRITE)?;
        let dir = &self.output.dir;
        self.verify()?;
        if !exclusive(dir, &self.name, &dest) {
            return Err(WRITE.into());
        }
        self.name = dest;
        let after = Stamp::read(dir, Some(&self.name))?;
        if !after.same_content(&self.stamp) {
            return Err(CHANGED.into());
        }
        self.stamp = after;
        Ok(())
    }

    pub(in crate::store) fn finish(&mut self) {
        self.keep = true;
    }
}

impl Stamp {
    fn same_content(&self, other: &Self) -> bool {
        self.id == other.id && self.length == other.length && self.modified == other.modified
    }
}

fn exclusive(dir: &File, source: &CStr, dest: &CStr) -> bool {
    let fd = dir.as_raw_fd();
    // SAFETY: both components are local, NUL-terminated, and relative to
    // the same live descriptor. Both variants atomically refuse collisions.
    let rc = unsafe {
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
        #[cfg(target_os = "macos")]
        libc::renameatx_np(fd, source.as_ptr(), fd, dest.as_ptr(), libc::RENAME_EXCL)
    };
    rc == 0
}

impl Drop for Staged {
    fn drop(&mut self) {
        let dir = &self.output.dir;
        if !self.keep && self.verify().is_ok() {
            // SAFETY: only clean the same inode under our pinned descriptor.
            unsafe {
                libc::unlinkat(dir.as_raw_fd(), self.name.as_ptr(), 0);
            }
        }
    }
}

// Reuse the same descriptor-relative, exclusive writer for the runtime's
// import, transcript and notes. Validate the staged file, never the mutable
// picker source. Some native readers require the actual extension.
pub(crate) fn publish_private(
    out: &Path,
    stop: &AtomicBool,
    write: impl FnOnce(&mut File) -> Result<()>,
    validate: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let parent = out.parent().ok_or(WRITE)?;
    let name = out.file_name().and_then(|n| n.to_str()).ok_or(WRITE)?;
    let (id, ext) = name.split_once('.').ok_or(WRITE)?;
    if !(matches!(ext, "wav" | "webm" | "m4a" | "mp4" | "txt" | "md")
        || cfg!(target_os = "macos") && ext == "mp3")
        || !Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
    {
        return Err(WRITE.into());
    }
    let dir = Output::private(parent.to_path_buf())?;
    let mut item = dir.stage_with_suffix(stop, &format!(".{ext}"), write)?;
    dir.check()?;
    item.verify()?;
    validate(&parent.join(item.name.to_str().map_err(|_| WRITE)?))?;
    dir.check()?;
    check(stop)?;
    item.publish(name)?;
    dir.dir.sync_all().map_err(|_| WRITE)?;
    dir.check()?;
    item.verify()?;
    item.finish();
    Ok(())
}
