//! Retain the public release URL, never the temporary CDN query. An
//! unsupported filesystem must not turn a failed marker into a success.
use super::*;
use crate::library::directory;

pub(super) fn parent(target: &Path) -> Result<directory::Root, String> {
    #[cfg(windows)]
    if !target
        .file_name()
        .and_then(|v| v.to_str())
        .is_some_and(directory::component)
    {
        return Err(TARGET.into());
    }
    directory::Root::open(target.parent().ok_or(TARGET)?).map_err(|_| TARGET.into())
}

#[cfg(target_os = "linux")]
pub(super) fn quarantine(file: &File, _: &Path, source: &str) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    const ERROR: &str = "系统无法保存来源，请选择支持用户扩展属性的本机目录。";
    let key = c"user.xdg.origin.url";
    let mut buffer = vec![0u8; source.len()];
    // SAFETY: all pointers refer to the borrowed live file, immutable C
    // string or exact-size slices kept alive until the calls return.
    unsafe {
        if libc::fsetxattr(
            file.as_raw_fd(),
            key.as_ptr(),
            source.as_ptr().cast(),
            source.len(),
            libc::XATTR_CREATE,
        ) != 0
            || libc::fgetxattr(
                file.as_raw_fd(),
                key.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            ) != source.len() as isize
            || buffer != source.as_bytes()
        {
            return Err(ERROR.into());
        }
    }
    file.sync_all().map_err(|_| ERROR.into())
}

#[cfg(windows)]
pub(super) fn same_file(file: &File, path: &Path, size: u64) -> Result<(), String> {
    let opened = directory::stamp(file).map_err(|_| STORAGE)?;
    let current = directory::database(path).map_err(|_| STORAGE)?;
    if opened.id != current || opened.size != size {
        return Err(STORAGE.into());
    }
    Ok(())
}

#[cfg(windows)]
fn internet_zone(marker: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(marker) else {
        return false;
    };
    let mut lines = text.trim_start_matches('\u{FEFF}').lines();
    if lines.next() != Some("[ZoneTransfer]") {
        return false;
    }
    let mut found = false;
    for line in lines {
        if line.starts_with('[') {
            return false;
        }
        if let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("zoneid")
        {
            if found || !matches!(value.trim(), "3" | "4") {
                return false;
            }
            found = true;
        }
    }
    found
}

#[cfg(windows)]
pub(super) fn quarantine(_: &File, path: &Path, source: &str) -> Result<(), String> {
    use ::windows::{
        Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            UI::Shell::{AttachmentServices, IAttachmentExecute},
        },
        core::PCWSTR,
    };
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    const ERROR: &str = "Windows 未能验证并标记下载文件，请检查安全设置或选择本机 NTFS 目录。";
    let local = directory::wide(path).map_err(|_| ERROR)?;
    let origin = directory::wide(Path::new(source)).map_err(|_| ERROR)?;
    // SAFETY: both paths are NUL-terminated UTF-16, kept live through Save.
    // The object is confined to the download worker. Attachment Services may
    // reject, remove or modify a file. The caller rechecks its ID and digest.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|_| ERROR)?;
        let result = (|| -> ::windows::core::Result<()> {
            let attachment: IAttachmentExecute =
                CoCreateInstance(&AttachmentServices, None, CLSCTX_INPROC_SERVER)?;
            attachment.SetLocalPath(PCWSTR(local.as_ptr()))?;
            attachment.SetSource(PCWSTR(origin.as_ptr()))?;
            attachment.Save()
        })();
        CoUninitialize();
        result.map_err(|_| ERROR)?;
    }
    let mut zone = path.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    let mut marker = Vec::new();
    File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(zone)
        .map_err(|_| ERROR)?
        .take(16385)
        .read_to_end(&mut marker)
        .map_err(|_| ERROR)?;
    if marker.len() > 16384 || !internet_zone(&marker) {
        return Err(ERROR.into());
    }
    Ok(())
}

#[cfg(all(windows, test))]
#[test]
fn only_an_unambiguous_internet_or_restricted_zone_is_accepted() {
    assert!(internet_zone(
        b"[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://github.com/\r\n"
    ));
    for bad in [
        &b""[..],
        b"[ZoneTransfer]\r\nZoneId=2",
        b"[ZoneTransfer]\nZoneId=3\nZoneId=0\n",
        b"[Another]\nZoneId=3\n",
        b"[ZoneTransfer]\n[Another]\nZoneId=3\n",
    ] {
        assert!(!internet_zone(bad));
    }
}
