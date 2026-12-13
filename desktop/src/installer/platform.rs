use super::*;
use std::fs::OpenOptions;
#[cfg(target_os = "linux")]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

#[cfg(windows)]
pub(super) const EXE: &str = "CMsparkNative.exe";
#[cfg(windows)]
pub(super) const ICON: &str = "CMspark.ico";
#[cfg(windows)]
pub(super) const IMAGE: &[u8] = include_bytes!("../../../../companion/assets/cmspark.ico");
#[cfg(target_os = "linux")]
pub(super) const EXE: &str = "cmspark-native";
#[cfg(target_os = "linux")]
pub(super) const ICON: &str = "cmspark.png";
#[cfg(target_os = "linux")]
pub(super) const IMAGE: &[u8] = include_bytes!("../../../../companion/assets/cmspark.png");

pub(super) fn image() -> Result<Vec<u8>> {
    // Copy the image we are running. Never accept another input filename.
    #[cfg(target_os = "linux")]
    return read(File::open("/proc/self/exe").map_err(|_| INVALID)?, LIMIT);
    #[cfg(windows)]
    return bytes(&std::env::current_exe().map_err(|_| INVALID)?, LIMIT);
}

pub(super) fn permissions(file: &File, executable: bool) -> Result<()> {
    #[cfg(target_os = "linux")]
    file.set_permissions(fs::Permissions::from_mode(if executable {
        0o700
    } else {
        0o600
    }))
    .map_err(|_| FAILED)?;
    #[cfg(windows)]
    let _ = (file, executable);
    Ok(())
}

#[cfg(target_os = "linux")]
fn create(parent: &Root, path: &Path, _owned: bool) -> Result<()> {
    use std::{ffi::CString, os::fd::AsRawFd};
    let name =
        CString::new(path.file_name().ok_or(INVALID)?.as_encoded_bytes()).map_err(|_| INVALID)?;
    // SAFETY: the name is one checked component and its parent stays pinned.
    if unsafe { libc::mkdirat(parent.directory.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
        return Err(FAILED.into());
    }
    Ok(())
}

#[cfg(windows)]
fn create(_parent: &Root, path: &Path, owned: bool) -> Result<()> {
    if owned {
        crate::store::migrate::private_directory(path)
    } else {
        fs::create_dir(path).map_err(|_| FAILED.into())
    }
}

pub(super) fn prepare(path: &Path, install: bool, owned: bool) -> Result<Root> {
    if install && !exists(path)? {
        let parent = path.parent().ok_or(INVALID)?;
        let base = if exists(parent)? {
            Root::open(parent).map_err(|_| INVALID)?
        } else {
            prepare(parent, true, false)?
        };
        create(&base, path, owned)?;
    }
    let root = Root::open(path).map_err(|_| INVALID)?;
    #[cfg(target_os = "linux")]
    {
        let stat = root.directory.metadata().map_err(|_| INVALID)?;
        if stat.uid() != unsafe { libc::geteuid() }
            || stat.mode() & (if owned { 0o077 } else { 0o022 }) != 0
        {
            return Err(INVALID.into());
        }
    }
    #[cfg(windows)]
    if owned {
        crate::store::migrate::verify_private(&root.directory)?;
    }
    Ok(root)
}

pub(super) fn lock(dir: &Path) -> Result<File> {
    let path = dir.join("install.lock");
    let mut opts = OpenOptions::new();
    opts.write(true).read(true).truncate(false);
    #[cfg(target_os = "linux")]
    opts.create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ);
    }
    // Never rely on inherited permissions for a new lock. If another
    // installer wins the race, CREATE_NEW must fail without touching it.
    #[cfg(windows)]
    let file = if exists(&path)? {
        opts.open(&path).map_err(|_| LOCKED)?
    } else {
        crate::store::migrate::create_private(&path).map_err(|_| LOCKED)?
    };
    #[cfg(target_os = "linux")]
    let file = opts.open(&path).map_err(|_| LOCKED)?;
    let stat = file.metadata().map_err(|_| INVALID)?;
    if !stat.is_file() || stat.len() != 0 {
        return Err(INVALID.into());
    }
    #[cfg(windows)]
    {
        directory::stamp(&file).map_err(|_| INVALID)?;
        crate::store::migrate::verify_private(&file)?;
    }
    #[cfg(target_os = "linux")]
    if stat.nlink() != 1 || stat.uid() != unsafe { libc::geteuid() } || stat.mode() & 0o077 != 0 {
        return Err(INVALID.into());
    }
    file.try_lock().map_err(|_| LOCKED)?;
    Ok(file)
}

#[cfg(target_os = "linux")]
pub(super) fn launcher(p: &Paths) -> Result<Vec<u8>> {
    let program = p.program();
    let exe = program.to_str().ok_or(INVALID)?;
    // The desktop file grammar has both escape sequences and % expansion.
    // Keep the quoted path literal, with no command shell or field codes.
    if exe.contains(['"', '%', '\x60', '$', '\\']) || exe.chars().any(char::is_control) {
        return Err("本机安装目录含应用菜单不支持的字符。".into());
    }
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=CMspark Native\nExec=\"{exe}\"\nIcon={}\nTerminal=false\nCategories=Office;Utility;\n",
        p.icon().display()).into_bytes())
}

#[cfg(windows)]
pub(super) fn launcher(p: &Paths) -> Result<Vec<u8>> {
    use ::windows::{
        Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, IPersistFile,
            },
            UI::Shell::{IShellLinkW, ShellLink},
        },
        core::{Interface, PCWSTR},
    };
    let dir = tempfile::tempdir_in(&p.root).map_err(|_| FAILED)?;
    let staged = dir.path().join("CMspark Native.lnk");
    let wide = |path: &Path| directory::wide(path).map_err(|_| INVALID);
    let exe = wide(&p.program())?;
    let icon = wide(&p.icon())?;
    let cwd = wide(&p.root)?;
    let name = wide(&staged)?;
    // SAFETY: a dedicated CLI invocation initializes COM on this thread.
    // The object and all NUL-terminated paths outlive each call. No shell
    // arguments, elevation flags or registry changes are requested.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|_| FAILED)?;
        let result = (|| -> ::windows::core::Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(exe.as_ptr()))?;
            link.SetWorkingDirectory(PCWSTR(cwd.as_ptr()))?;
            link.SetIconLocation(PCWSTR(icon.as_ptr()), 0)?;
            link.cast::<IPersistFile>()?
                .Save(PCWSTR(name.as_ptr()), true)
        })();
        CoUninitialize();
        result.map_err(|_| "无法创建当前用户的开始菜单快捷方式。")?;
    }
    bytes(&staged, 1024 * 1024)
}

// Detect a busy executable, shortcut or retained backup before removing any
// files. The actual removal still rechecks the content of every entry.
#[cfg(windows)]
pub(super) fn can_remove(path: &Path) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ,
    };
    let file = File::options()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| LOCKED)?;
    directory::stamp(&file).map_err(|_| INVALID)?;
    if file
        .metadata()
        .map_err(|_| INVALID)?
        .permissions()
        .readonly()
    {
        return Err(INVALID.into());
    }
    Ok(())
}

#[cfg(all(windows, test))]
#[test]
fn private_install_lock_is_exclusive_and_never_truncates_existing_content() {
    let tmp = crate::store::private_test_dir();
    let dir = tmp.path();
    let held = lock(dir).unwrap();
    crate::store::migrate::verify_private(&held).unwrap();
    assert!(lock(dir).is_err());
    drop(held);
    drop(lock(dir).unwrap());
    let path = dir.join("install.lock");
    fs::write(&path, b"foreign content").unwrap();
    assert!(lock(dir).is_err());
    assert_eq!(fs::read(path).unwrap(), b"foreign content");
}
