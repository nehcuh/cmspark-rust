//! Length-bounded EBML reader. Never follow a SeekHead, cue, attachment,
//! file name or segment reference. Unknown sizes are legal only for the two
//! containers Chrome streams before it knows their final length.
use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
    sync::atomic::AtomicBool,
};

#[cfg(not(target_os = "macos"))]
use crate::library::directory;
#[cfg(windows)]
use crate::library::directory::Stamp;
#[cfg(unix)]
use std::{fs::Metadata as Stamp, os::unix::fs::MetadataExt};
#[cfg(target_os = "macos")]
use std::{
    fs::OpenOptions,
    os::{macos::fs::MetadataExt as _, unix::fs::OpenOptionsExt},
};

use super::{BAD, CLUSTER, Result, SEGMENT, check};

const MAX_BYTES: u64 = 32 * 1024 * 1024 * 1024;
const MAX_ELEMENTS: usize = 3_000_000;
#[cfg(target_os = "macos")]
const DATALESS: u32 = 0x4000_0000;

pub(super) struct Input<'a> {
    file: BufReader<File>,
    original: Stamp,
    path: &'a Path,
    stop: &'a AtomicBool,
    left: usize,
    pub pos: u64,
    pub end: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Element {
    pub id: u32,
    pub end: u64,
    pub unknown: bool,
}

fn validate_path(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path.file_name().and_then(|n| n.to_str()).is_none_or(|n| {
            let name = n.to_ascii_lowercase();
            name == "partial.webm" || name.ends_with(".partial.webm")
        })
    {
        return Err(BAD.into());
    }
    Ok(())
}

#[cfg(unix)]
fn open(path: &Path) -> Result<(File, Stamp)> {
    #[cfg(target_os = "linux")]
    let file = directory::selected(path, true).map_err(|_| BAD)?;
    #[cfg(target_os = "macos")]
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| BAD)?;
    let m = file.metadata().map_err(|_| BAD)?;
    #[cfg(target_os = "macos")]
    if m.st_flags() & DATALESS != 0 {
        return Err(BAD.into());
    }
    if !m.is_file() || m.nlink() != 1 || !(1..=MAX_BYTES).contains(&m.len()) {
        return Err(BAD.into());
    }
    Ok((file, m))
}

#[cfg(windows)]
fn stamp(file: &File) -> Result<Stamp> {
    crate::store::migrate::verify_private(file).map_err(|_| BAD)?;
    let value = directory::stamp(file).map_err(|_| BAD)?;
    if !(1..=MAX_BYTES).contains(&value.size) {
        return Err(BAD.into());
    }
    Ok(value)
}

impl<'a> Input<'a> {
    pub fn new(path: &'a Path, stop: &'a AtomicBool) -> Result<Self> {
        check(stop)?;
        validate_path(path)?;
        #[cfg(unix)]
        let (file, original) = open(path)?;
        #[cfg(windows)]
        let file = directory::selected(path, true).map_err(|_| BAD)?;
        #[cfg(windows)]
        let original = stamp(&file)?;
        Ok(Self::reader(path, stop, file, original))
    }

    #[cfg(windows)]
    pub fn pinned(path: &'a Path, mut file: File, stop: &'a AtomicBool) -> Result<Self> {
        use std::io::Seek;
        check(stop)?;
        validate_path(path)?;
        let original = stamp(&file)?;
        file.rewind().map_err(|_| BAD)?;
        Ok(Self::reader(path, stop, file, original))
    }

    fn reader(path: &'a Path, stop: &'a AtomicBool, file: File, original: Stamp) -> Self {
        Self {
            file: BufReader::with_capacity(64 * 1024, file),
            pos: 0,
            #[cfg(unix)]
            end: original.len(),
            #[cfg(windows)]
            end: original.size,
            original,
            path,
            stop,
            left: MAX_ELEMENTS,
        }
    }

    pub fn finish(&self) -> Result<()> {
        check(self.stop)?;
        if self.pos != self.end {
            return Err(BAD.into());
        }
        #[cfg(windows)]
        {
            let path = directory::inspect_private(self.path).map_err(|_| BAD)?;
            if stamp(&path)? != self.original || stamp(self.file.get_ref())? != self.original {
                return Err(BAD.into());
            }
        }
        #[cfg(unix)]
        {
            let (_, after) = open(self.path)?;
            let stamp = |m: &Stamp| {
                (
                    m.dev(),
                    m.ino(),
                    m.len(),
                    m.ctime(),
                    m.ctime_nsec(),
                    m.mtime(),
                    m.mtime_nsec(),
                )
            };
            if stamp(&after) != stamp(&self.original) {
                return Err(BAD.into());
            }
        }
        Ok(())
    }

    pub fn skip(&mut self, end: u64) -> Result<()> {
        let distance = end
            .checked_sub(self.pos)
            .filter(|_| end <= self.end)
            .ok_or(BAD)?;
        self.file.seek_relative(distance as i64).map_err(|_| BAD)?;
        self.pos = end;
        Ok(())
    }

    pub fn read(&mut self, end: u64, out: &mut [u8]) -> Result<()> {
        let next = self.pos + out.len() as u64;
        if next > end {
            return Err(BAD.into());
        }
        self.file.read_exact(out).map_err(|_| BAD)?;
        self.pos = next;
        Ok(())
    }

    pub fn bytes<const N: usize>(&mut self, end: u64) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        self.read(end, &mut bytes)?;
        Ok(bytes)
    }

    pub fn exact<const N: usize>(&mut self, end: u64) -> Result<[u8; N]> {
        if self.pos + N as u64 != end {
            return Err(BAD.into());
        }
        self.bytes(end)
    }

    fn vint(&mut self, end: u64, id: bool) -> Result<Option<u64>> {
        let [head] = self.bytes(end)?;
        let extra = head.leading_zeros();
        if extra > if id { 3 } else { 7 } {
            return Err(BAD.into());
        }
        let mut bytes = [0u8; 8];
        let start = 7 - extra as usize;
        bytes[start] = head;
        self.read(end, &mut bytes[start + 1..])?;
        let raw = u64::from_be_bytes(bytes);
        let mask = (1u64 << (7 * (extra + 1))) - 1;
        let value = raw & mask;
        if id {
            if value == mask {
                return Err(BAD.into());
            }
            Ok(Some(raw))
        } else {
            Ok((value != mask).then_some(value))
        }
    }

    pub fn element(&mut self, end: u64) -> Result<Element> {
        check(self.stop)?;
        self.left = self.left.checked_sub(1).ok_or(BAD)?;
        let id = self.vint(end, true)?.ok_or(BAD)? as u32;
        let size = self.vint(end, false)?;
        let child_end = match size {
            Some(n) => self.pos.checked_add(n).filter(|p| *p <= end).ok_or(BAD)?,
            None if matches!(id, SEGMENT | CLUSTER) => end,
            None => return Err(BAD.into()),
        };
        Ok(Element {
            id,
            end: child_end,
            unknown: size.is_none(),
        })
    }

    pub fn uint(&mut self, end: u64) -> Result<u64> {
        self.uint_or(end, 0)
    }

    pub fn uint_or(&mut self, end: u64, default: u64) -> Result<u64> {
        let n = end.checked_sub(self.pos).ok_or(BAD)?;
        if n == 0 {
            return Ok(default);
        }
        if n > 8 {
            return Err(BAD.into());
        }
        let mut b = [0; 8];
        self.read(end, &mut b[8 - n as usize..])?;
        Ok(u64::from_be_bytes(b))
    }

    pub fn float(&mut self, end: u64) -> Result<f64> {
        match end - self.pos {
            4 => Ok(f32::from_be_bytes(self.exact(end)?) as f64),
            8 => Ok(f64::from_be_bytes(self.exact(end)?)),
            _ => Err(BAD.into()),
        }
    }
}
