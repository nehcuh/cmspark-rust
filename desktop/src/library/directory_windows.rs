//! Pin each component without delete sharing. The picker grants one local
//! directory, never a network path, an alternate data stream or a reparse point.
use std::{
    ffi::{CString, OsString},
    fs::{self, File, ReadDir},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::*;

type Id = (u64, u64);
const OPEN: u32 =
    FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_BACKUP_SEMANTICS;
const REFUSE: u32 = FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_DEVICE
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

pub(crate) fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
    if name.contains(&0) || name.len() >= 32767 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    name.push(0);
    Ok(name)
}

pub(crate) fn component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':', '"', '*', '?', '<', '>', '|'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_uppercase();
    !matches!(
        base.as_str(),
        "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix)
            .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
    })
}

pub(crate) fn path(file: &File) -> io::Result<PathBuf> {
    let mut buf = vec![0u16; 32768];
    // SAFETY: the handle and output slice are live for this call. The returned
    // path is used only while all of the parent handles stay pinned.
    let n = unsafe {
        GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
    } as usize;
    if n == 0 || n >= buf.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..n])))
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub(crate) struct Stamp {
    pub id: Id,
    pub born: i64,
    pub changed: i64,
    pub modified: i64,
    pub size: u64,
    attrs: u32,
}

pub(crate) fn stamp(file: &impl AsRawHandle) -> io::Result<Stamp> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut basic = FILE_BASIC_INFO::default();
    let raw = file.as_raw_handle();
    // SAFETY: both structures have the documented layout. The SQLite handle,
    // when present, is borrowed from its live connection for these calls.
    if unsafe {
        GetFileType(raw) != FILE_TYPE_DISK
            || GetFileInformationByHandle(raw, &mut info) == 0
            || GetFileInformationByHandleEx(
                raw,
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            ) == 0
    } {
        return Err(io::Error::last_os_error());
    }
    let attrs = basic.FileAttributes;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    if index == 0
        || attrs != info.dwFileAttributes
        || attrs & REFUSE != 0
        || (attrs & FILE_ATTRIBUTE_DIRECTORY == 0 && info.nNumberOfLinks != 1)
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(Stamp {
        id: (u64::from(info.dwVolumeSerialNumber), index),
        born: basic.CreationTime,
        changed: basic.ChangeTime,
        modified: basic.LastWriteTime,
        size: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
        attrs,
    })
}

fn open(path: &Path) -> io::Result<(File, Stamp)> {
    open_shared(path, FILE_SHARE_READ)
}

// NT reopens the destination directory with FILE_ADD_FILE for child
// renames. Allow that second open while still denying DELETE on each
// pinned component. Keep leaf reads exclusive against writes and deletes.
fn pin_directory(path: &Path) -> io::Result<(File, Stamp)> {
    let (file, info) = open_shared(path, FILE_SHARE_READ | FILE_SHARE_WRITE)?;
    if info.attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((file, info))
}

fn open_shared(path: &Path, share: FILE_SHARE_MODE) -> io::Result<(File, Stamp)> {
    let file = File::options()
        .read(true)
        .custom_flags(OPEN)
        .share_mode(share)
        .open(path)?;
    let s = stamp(&file)?;
    Ok((file, s))
}

// A sites/<domain>.app entry is a knowledge domain only when no bundle
// marker (including a reparse point) can be observed below the pinned root.
pub(super) fn excludes_bundle(file: &File) -> bool {
    let Ok(dir) = path(file) else { return false };
    [
        "Contents",
        "Info.plist",
        "_CodeSignature",
        "MacOS",
        "PkgInfo",
    ]
    .iter()
    .all(|name| {
        std::fs::symlink_metadata(dir.join(name))
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
    })
}

pub(crate) fn database(path: &Path) -> io::Result<Id> {
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(OPEN)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)?;
    let s = stamp(&file)?;
    if s.attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(s.id)
}

pub(crate) struct Root {
    pub directory: File,
    parents: Vec<(File, Id)>,
    selected: Stamp,
}

impl Root {
    pub(crate) fn open_store(path: &Path) -> io::Result<Self> {
        Self::open(path)
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let mut it = path.components();
        let Some(Component::Prefix(prefix)) = it.next() else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if it.next() != Some(Component::RootDir) || !letter.is_ascii_alphabetic() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut current = PathBuf::from(format!("{}:\\", char::from(letter)));
        let drive = wide(&current)?;
        const FIXED: u32 = 3;
        // SAFETY: drive is an absolute drive-letter root with a trailing NUL.
        if unsafe { GetDriveTypeW(drive.as_ptr()) } != FIXED {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let (mut directory, mut selected) = pin_directory(&current)?;
        let mut parents = vec![];
        for part in it {
            let Component::Normal(name) = part else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            if !name.to_str().is_some_and(component) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            current.push(name);
            let (next, after) = pin_directory(&current)?;
            if after.id.0 != selected.id.0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            parents.push((directory, selected.id));
            directory = next;
            selected = after;
        }
        if parents.is_empty() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self {
            directory,
            parents,
            selected,
        })
    }

    pub fn id(&self) -> Id {
        self.selected.id
    }
    pub fn contains(&self, id: Id) -> bool {
        self.id() == id || self.parents.iter().any(|(_, parent)| *parent == id)
    }
    fn same_chain(&self, other: &Self) -> bool {
        self.id() == other.id()
            && self
                .parents
                .iter()
                .map(|(_, id)| id)
                .eq(other.parents.iter().map(|(_, id)| id))
    }

    /// Output writers add sibling files, so only compare the pinned chain.
    /// Read-only previews still require the entire stamp to remain unchanged.
    pub(crate) fn same_directory(&self, path: &Path) -> bool {
        Self::open(path).is_ok_and(|other| self.same_chain(&other))
    }

    pub fn unchanged(&self, path: &Path) -> bool {
        Self::open(path)
            .is_ok_and(|other| self.same_chain(&other) && self.selected == other.selected)
    }
}

pub(crate) struct Listing {
    stream: ReadDir,
    volume: u64,
}
impl Listing {
    pub fn new(file: &File) -> io::Result<Self> {
        Ok(Self {
            stream: fs::read_dir(path(file)?)?,
            volume: stamp(file)?.id.0,
        })
    }
    pub fn next(&mut self) -> io::Result<Option<Entry>> {
        let Some(item) = self.stream.next() else {
            return Ok(None);
        };
        let name = item?.file_name();
        let name = name.to_str().ok_or(io::ErrorKind::InvalidData)?;
        if !component(name) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Some(Entry {
            name: CString::new(name)?,
            volume: self.volume,
        }))
    }
}

pub(crate) struct Entry {
    pub name: CString,
    volume: u64,
}
impl Entry {
    pub fn inspect(&self, parent: &File) -> Option<Child> {
        let path = path(parent).ok()?.join(self.name.to_str().ok()?);
        let (file, before) = open(&path).ok()?;
        (before.id.0 == self.volume).then_some(Child { file, before, path })
    }
}

pub(crate) struct Child {
    file: File,
    before: Stamp,
    path: PathBuf,
}
impl Child {
    pub fn is_directory(&self) -> bool {
        self.before.attrs & FILE_ATTRIBUTE_DIRECTORY != 0
    }
    pub fn size(&self) -> usize {
        self.before.size as usize
    }
    pub fn open(&self, _: &File) -> Option<File> {
        self.file.try_clone().ok()
    }
    pub fn unchanged(&self, _: &File, file: &File) -> bool {
        stamp(file).is_ok_and(|s| s == self.before)
            && open(&self.path).is_ok_and(|(_, s)| s == self.before)
    }
}

pub(crate) fn selected(input: &Path, private: bool) -> io::Result<File> {
    select_file(input, private, Access::Read)
}

/// An active, private extension recording can still be pinned for append.
/// Query identity and ACLs without acquiring a read or write data handle.
pub(crate) fn inspect_private(input: &Path) -> io::Result<File> {
    select_file(input, true, Access::Metadata)
}

/// Read a recording whose writer still denies all concurrent changes.
/// The caller must validate ACL, identity and bytes against the held writer.
pub(crate) fn read_own_archive(input: &Path) -> io::Result<File> {
    select_file(input, true, Access::Archive)
}

enum Access {
    Metadata,
    Archive,
    Read,
}

fn select_file(input: &Path, private: bool, access: Access) -> io::Result<File> {
    let invalid = io::ErrorKind::InvalidInput;
    let root = Root::open(input.parent().ok_or(invalid)?)?;
    let name = input
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| component(n))
        .ok_or(invalid)?;
    let resolved = path(&root.directory)?.join(name);
    // A private validation read can coincide with the original exclusive
    // staging handle. It still cannot write or replace that pinned file.
    let share = if !matches!(access, Access::Read)
        || (private && (name.ends_with(".part.wav") || name.ends_with(".part.webm")))
    {
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
    } else {
        FILE_SHARE_READ
    };
    let mut options = File::options();
    if matches!(access, Access::Metadata) {
        options.access_mode(FILE_READ_ATTRIBUTES | READ_CONTROL);
    } else {
        options.read(true);
    }
    let file = options
        .custom_flags(OPEN)
        .share_mode(share)
        .open(&resolved)?;
    let info = stamp(&file)?;
    if info.attrs & FILE_ATTRIBUTE_DIRECTORY != 0 || info.id.0 != root.id().0 {
        return Err(invalid.into());
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_chain_allows_publish_but_blocks_directory_and_leaf_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("parent");
        let dir = parent.join("project");
        fs::create_dir_all(&dir).unwrap();
        let root = Root::open(&dir).unwrap();

        let stage = dir.join("draft");
        let output = dir.join("saved");
        fs::write(&stage, b"first").unwrap();
        fs::rename(&stage, &output).unwrap();
        fs::write(&stage, b"replacement").unwrap();
        fs::rename(&stage, &output).unwrap();
        fs::hard_link(&output, &stage).unwrap();
        assert!(selected(&output, false).is_err());
        fs::remove_file(&stage).unwrap();
        assert!(root.same_directory(&dir));
        let moved = parent.join("moved");
        let relocated = temp.path().join("relocated");
        assert!(fs::rename(&dir, &moved).is_err());
        assert!(fs::rename(&parent, &relocated).is_err());

        let leaf = selected(&output, false).unwrap();
        assert!(File::options().write(true).open(&output).is_err());
        assert!(fs::rename(&output, &stage).is_err());
        drop(leaf);
        let entry = Listing::new(&root.directory)
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let child = entry.inspect(&root.directory).unwrap();
        assert!(!child.is_directory());
        assert!(File::options().write(true).open(&output).is_err());
        assert!(fs::rename(&output, &stage).is_err());
        drop(child);
        assert_eq!(fs::read(&output).unwrap(), b"replacement");
        fs::write(&output, b"second").unwrap();
        fs::rename(&output, &stage).unwrap();

        drop(root);
        fs::rename(&dir, &moved).unwrap();
        fs::rename(&parent, &relocated).unwrap();
        assert_eq!(fs::read(relocated.join("moved/draft")).unwrap(), b"second");
    }
}
