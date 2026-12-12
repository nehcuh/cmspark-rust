//! Darwin descriptor-relative operations. A displayed relative title is never
//! passed to the OS. All opens after "/" take a single checked component.
use std::{
    ffi::{CStr, CString},
    fs::File,
    io,
    mem::MaybeUninit,
    os::fd::{AsRawFd, FromRawFd, IntoRawFd},
    path::{Component, Path},
    ptr::NonNull,
};

const FLAGS: libc::c_int = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOFOLLOW;
// Darwin <sys/stat.h> SF_DATALESS. Reading a placeholder could fetch remote data.
const DATALESS: u32 = 0x4000_0000;

fn open_at(parent: &File, name: &CStr, directory: bool) -> io::Result<File> {
    let flags = FLAGS | if directory { libc::O_DIRECTORY } else { 0 };
    // SAFETY: a valid directory handle and NUL-terminated name are borrowed
    // for one non-creating open. Ownership of a successful fd transfers once.
    unsafe {
        let fd = libc::openat(parent.as_raw_fd(), name.as_ptr(), flags);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_fd(fd))
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
struct Identity {
    dev: libc::dev_t,
    ino: libc::ino_t,
    mode: libc::mode_t,
    birth: (i64, i64),
    flags: u32,
}

#[derive(PartialEq, Eq, Clone, Copy)]
struct Stamp {
    id: Identity,
    size: i64,
    links: libc::nlink_t,
    change: (i64, i64),
    modified: (i64, i64),
}

// Mirrors desktop/filesystem-identity.ts. Ancestors ignore sibling writes;
// scanned entries additionally bind length, link count and nanosecond times.
fn stamp(file: &File, name: Option<&CStr>) -> io::Result<Stamp> {
    let mut raw = MaybeUninit::uninit();
    // SAFETY: both calls initialize raw on success. A child lookup never
    // follows its final component, including during the post-read recheck.
    let s = unsafe {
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
            return Err(io::Error::last_os_error());
        }
        raw.assume_init()
    };
    Ok(Stamp {
        id: Identity {
            dev: s.st_dev,
            ino: s.st_ino,
            mode: s.st_mode,
            birth: (s.st_birthtime, s.st_birthtime_nsec),
            flags: s.st_flags,
        },
        size: s.st_size,
        links: s.st_nlink,
        change: (s.st_ctime, s.st_ctime_nsec),
        modified: (s.st_mtime, s.st_mtime_nsec),
    })
}

// A .app TLD in knowledge/sites is ambiguous on macOS. Do not traverse
// the directory if a bundle marker (including a link) exists or if its
// absence cannot be established using the original directory descriptor.
pub(super) fn excludes_bundle(file: &File) -> bool {
    [
        c"Contents",
        c"Info.plist",
        c"_CodeSignature",
        c"MacOS",
        c"PkgInfo",
    ]
    .iter()
    .all(|name| stamp(file, Some(name)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound))
}

fn local(file: &File) -> bool {
    let mut info = MaybeUninit::uninit();
    // SAFETY: only examine the statfs buffer after success.
    unsafe {
        libc::fstatfs(file.as_raw_fd(), info.as_mut_ptr()) == 0
            && info.assume_init().f_flags & libc::MNT_LOCAL as u32 != 0
    }
}

pub(crate) struct Root {
    pub directory: File,
    chain: Vec<Identity>,
    selected: Stamp,
}

impl Root {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut components = path.components();
        if components.next() != Some(Component::RootDir) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut directory = File::open("/")?;
        let mut selected = stamp(&directory, None)?;
        let mut chain = vec![selected.id];
        for component in components {
            let Component::Normal(name) = component else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            let name = CString::new(name.as_encoded_bytes())?;
            let before = stamp(&directory, Some(&name))?;
            // Darwin hides the top-level mount and temporary directory parents
            // from Finder. Neither may itself be the selected folder.
            let system_parent =
                chain.len() == 1 && matches!(name.to_bytes(), b"private" | b"Volumes");
            if before.id.mode & libc::S_IFMT != libc::S_IFDIR
                || before.id.flags & DATALESS != 0
                || (before.id.flags & libc::UF_HIDDEN != 0 && !system_parent)
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            directory = open_at(&directory, &name, true)?;
            selected = stamp(&directory, None)?;
            if !local(&directory) || selected.id != before.id {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            chain.push(selected.id);
        }
        if chain.len() < 2
            || selected.id.flags & libc::UF_HIDDEN != 0
            || chain[chain.len() - 2].dev != selected.id.dev
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self {
            directory,
            chain,
            selected,
        })
    }

    pub fn unchanged(&self, path: &Path) -> bool {
        Self::open(path)
            .is_ok_and(|other| self.chain == other.chain && self.selected == other.selected)
    }
}

pub(crate) struct Listing {
    stream: NonNull<libc::DIR>,
    device: libc::dev_t,
}

impl Listing {
    pub fn new(file: &File) -> io::Result<Self> {
        let device = stamp(file, None)?.id.dev;
        let fd = file.try_clone()?.into_raw_fd();
        // SAFETY: fdopendir consumes the duplicate fd only on success.
        let Some(stream) = NonNull::new(unsafe { libc::fdopendir(fd) }) else {
            let error = io::Error::last_os_error();
            // SAFETY: ownership stayed with us on failure.
            unsafe {
                libc::close(fd);
            }
            return Err(error);
        };
        Ok(Self { stream, device })
    }

    pub fn next(&mut self) -> io::Result<Option<Entry>> {
        loop {
            // SAFETY: this is the sole consumer. Copy the returned inode and
            // NUL-terminated name before the next readdir call. errno is local
            // to this worker and distinguishes end-of-directory from failure.
            unsafe {
                *libc::__error() = 0;
                let raw = libc::readdir(self.stream.as_ptr());
                if raw.is_null() {
                    return if *libc::__error() == 0 {
                        Ok(None)
                    } else {
                        Err(io::Error::last_os_error())
                    };
                }
                let name = CStr::from_ptr(std::ptr::addr_of!((*raw).d_name).cast());
                if matches!(name.to_bytes(), b"." | b"..") {
                    continue;
                }
                return Ok(Some(Entry {
                    name: name.to_owned(),
                    ino: (*raw).d_ino,
                    device: self.device,
                }));
            }
        }
    }
}

impl Drop for Listing {
    fn drop(&mut self) {
        // SAFETY: this is the one live handle from fdopendir.
        unsafe {
            libc::closedir(self.stream.as_ptr());
        }
    }
}

pub(crate) struct Entry {
    pub name: CString,
    ino: libc::ino_t,
    device: libc::dev_t,
}

impl Entry {
    pub fn inspect(&self, parent: &File) -> Option<Child<'_>> {
        let before = stamp(parent, Some(&self.name)).ok()?;
        let id = before.id;
        if id.dev != self.device
            || id.ino != self.ino
            || id.flags & (libc::UF_HIDDEN | DATALESS) != 0
        {
            return None;
        }
        match id.mode & libc::S_IFMT {
            libc::S_IFREG if before.links == 1 && before.size >= 0 => (),
            libc::S_IFDIR => (),
            _ => return None,
        }
        Some(Child {
            name: &self.name,
            before,
        })
    }
}

pub(crate) struct Child<'a> {
    name: &'a CStr,
    before: Stamp,
}

impl Child<'_> {
    pub fn is_directory(&self) -> bool {
        self.before.id.mode & libc::S_IFMT == libc::S_IFDIR
    }
    pub fn size(&self) -> usize {
        self.before.size as usize
    }

    pub fn open(&self, parent: &File) -> Option<File> {
        let opened = open_at(parent, self.name, self.is_directory()).ok()?;
        (stamp(&opened, None).ok()? == self.before).then_some(opened)
    }

    pub fn unchanged(&self, parent: &File, file: &File) -> bool {
        stamp(file, None).ok() == Some(self.before)
            && stamp(parent, Some(self.name)).ok() == Some(self.before)
    }
}
