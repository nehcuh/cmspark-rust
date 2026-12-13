//! Verify the central directory and local names for a Native archive.
//! Do not decompress, extract or execute any bundled file.
use super::MAX_ZIP;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

#[cfg(target_os = "linux")]
const LAUNCHER: &str = "cmspark-native";
#[cfg(windows)]
const LAUNCHER: &str = "CMsparkNative.exe";
#[cfg(not(target_os = "macos"))]
const FILES: [(&str, u16); 3] = [
    (LAUNCHER, 0o100755),
    ("README.txt", 0o100644),
    ("audio-licenses.txt", 0o100644),
];

#[cfg(target_os = "macos")]
const FILES: [&str; 5] = [
    "CMspark Native.app/Contents/MacOS/CMsparkNative",
    "CMspark Native.app/Contents/Info.plist",
    "CMspark Native.app/Contents/_CodeSignature/CodeResources",
    "CMspark Native.app/Contents/Resources/CMspark.icns",
    "CMspark Native.app/Contents/Resources/whisper-licenses.txt",
];

// ditto records UNIX timestamps (and UID/GID on local headers). Do not
// accept alternate names, links, ZIP64 extensions or resource forks.
#[cfg(target_os = "macos")]
fn unix_extra(file: &mut File, length: u16, expected: u16) -> std::io::Result<()> {
    if length == 0 {
        return Ok(());
    }
    let mut field = [0u8; 4];
    file.read_exact(&mut field)?;
    if length != expected || field != [b'U', b'X', (expected - 4) as u8, 0] {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

// Native archives are single-disk, non-ZIP64. Outside macOS require the
// exact flat format produced by examples/package-native.rs. No gaps, extra
// fields, data descriptors, alternate names, links or hidden payloads.
pub(super) fn verify_layout(file: &mut File, size: u64) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let invalid = || Error::from(ErrorKind::InvalidData);
    let mut end = [0u8; 22];
    file.seek(SeekFrom::End(-22))?;
    file.read_exact(&mut end)?;
    if &end[..8] != b"PK\x05\x06\0\0\0\0" || end[8..10] != end[10..12] || end[20..] != [0, 0] {
        return Err(invalid());
    }
    let count = u16::from_le_bytes([end[10], end[11]]);
    let offset = u32::from_le_bytes(end[16..20].try_into().unwrap()) as u64;
    let length = u32::from_le_bytes(end[12..16].try_into().unwrap()) as u64;
    if count > 8192 || offset + length + 22 != size {
        return Err(invalid());
    }
    file.seek(SeekFrom::Start(offset))?;
    #[cfg(not(target_os = "macos"))]
    if usize::from(count) != FILES.len() {
        return Err(invalid());
    }
    #[cfg(target_os = "macos")]
    let mut names = std::collections::HashSet::new();
    let mut last_end = 0u64;
    let mut expanded = 0u64;
    for _index in 0..count {
        let mut header = [0u8; 46];
        file.read_exact(&mut header)?;
        let len = |i: usize| u16::from_le_bytes([header[i], header[i + 1]]);
        let field = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap()) as u64;
        expanded += field(24);
        if &header[..4] != b"PK\x01\x02"
            || len(28) > 4096
            || len(8) & 1 != 0
            || !matches!(len(10), 0 | 8)
            || len(34) != 0
            || !matches!(len(40) & 0xf000, 0 | 0x4000 | 0x8000)
            || expanded > MAX_ZIP * 2
        {
            return Err(invalid());
        }
        let mut name = vec![0u8; len(28) as usize];
        file.read_exact(&mut name)?;
        let path = std::str::from_utf8(&name).map_err(|_| invalid())?;
        if path.starts_with('/')
            || path.contains(['\\', '\0', ':'])
            || path
                .trim_end_matches('/')
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(invalid());
        }
        #[cfg(not(target_os = "macos"))]
        if (path, len(40)) != FILES[usize::from(_index)]
            || len(38) != 0
            || len(8) != 0
            || len(30) != 0
            || len(32) != 0
            || !(1..=256 * 1024 * 1024).contains(&field(24))
            || field(20) == 0
            || field(42) != last_end
        {
            return Err(invalid());
        }
        let next = file.stream_position()? + u64::from(len(30)) + u64::from(len(32));
        #[cfg(target_os = "macos")]
        {
            if !names.insert(path.to_owned()) || len(32) != 0 || !matches!(len(8), 0 | 8) {
                return Err(invalid());
            }
            if path.ends_with('/') {
                if !FILES.iter().any(|entry| entry.starts_with(path))
                    || !matches!(len(40), 0o40755 | 0o40700)
                    || field(24) != 0
                    || field(20) != 0
                {
                    return Err(invalid());
                }
            } else if !FILES.contains(&path)
                || field(20) == 0
                || field(24) == 0
                || if path == FILES[0] {
                    len(40) != 0o100755
                } else {
                    !matches!(len(40), 0o100644 | 0o100600)
                }
            {
                return Err(invalid());
            }
            unix_extra(file, len(30), 12)?;
        }
        let local_at = field(42);
        if local_at != last_end || local_at >= offset {
            return Err(invalid());
        }
        file.seek(SeekFrom::Start(local_at))?;
        let mut local = [0u8; 30];
        file.read_exact(&mut local)?;
        if &local[..4] != b"PK\x03\x04"
            || local[6..10] != header[8..12]
            || local[26..28] != header[28..30]
        {
            return Err(invalid());
        }
        #[cfg(not(target_os = "macos"))]
        if local[4..30] != header[6..32] {
            return Err(invalid());
        }
        let mut local_name = vec![0u8; name.len()];
        file.read_exact(&mut local_name)?;
        let extra = u16::from_le_bytes([local[28], local[29]]);
        last_end = file.stream_position()? + u64::from(extra) + field(20);
        #[cfg(target_os = "macos")]
        {
            unix_extra(file, extra, 16)?;
            if len(8) == 8 {
                if local[14..26] != [0; 12] {
                    return Err(invalid());
                }
                file.seek(SeekFrom::Start(last_end))?;
                let mut descriptor = [0u8; 16];
                file.read_exact(&mut descriptor)?;
                if &descriptor[..4] != b"PK\x07\x08" || descriptor[4..] != header[16..28] {
                    return Err(invalid());
                }
                last_end += 16;
            } else if local[14..26] != header[16..28] {
                return Err(invalid());
            }
        }
        if local_name != name || last_end > offset {
            return Err(invalid());
        }
        file.seek(SeekFrom::Start(next))?;
    }
    #[cfg(target_os = "macos")]
    if FILES.iter().any(|name| !names.contains(*name)) {
        return Err(invalid());
    }
    if last_end != offset {
        return Err(invalid());
    }
    if file.stream_position()? != offset + length {
        return Err(invalid());
    }
    Ok(())
}
