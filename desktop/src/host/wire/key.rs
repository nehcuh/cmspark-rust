//! Native pairing lives only in the explicitly selected, locked Store. Never
//! discover, import or reset a Node companion's shared secret.
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::Path,
};
use zeroize::Zeroizing;

const FILE: &str = "extension-pairing-v1";
const PREFIX: &str = "cmspark-rust-v1.";
const UNSAFE: &str = "无法安全读取本机扩展配对文件，请检查数据目录权限。";
const FAILED: &str = "无法保存扩展配对码，请检查磁盘或目录权限。";

pub(in crate::host) fn random<const N: usize>() -> Result<String, String> {
    let mut bytes = Zeroizing::new([0; N]);
    SystemRandom::new()
        .fill(bytes.as_mut())
        .map_err(|_| "系统随机数不可用。")?;
    Ok(hex::encode(bytes.as_ref()))
}

#[cfg(unix)]
fn safe(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    meta.uid() == unsafe { libc::geteuid() }
        && meta.mode() & 0o077 == 0
        && (meta.is_dir() || meta.nlink() == 1)
}

#[cfg(windows)]
fn safe(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 == 0 // FILE_ATTRIBUTE_REPARSE_POINT
}

fn read(dir: &Path) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    read_named(dir, FILE)
}

pub(in crate::host) fn read_named(
    dir: &Path,
    name: &str,
) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    read_limited(dir, name, 4096)
}

pub(in crate::host) fn read_limited(
    dir: &Path,
    name: &str,
    limit: u64,
) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    #[cfg(windows)]
    let binding = crate::host::vault::binding(dir, name)?;
    let Some(file) = private_file(dir, name)? else {
        return Ok(None);
    };
    let size = file.metadata()?.len();
    if size > limit {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let mut buf = Zeroizing::new(Vec::with_capacity(size as usize));
    file.take(limit + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > limit {
        return Err(ErrorKind::InvalidData.into());
    }
    #[cfg(windows)]
    let buf = dpapi(&mut buf, false, binding.as_ref().map(|b| b.1))?;
    Ok(Some(buf))
}

pub(in crate::host) fn private_file(dir: &Path, name: &str) -> io::Result<Option<File>> {
    let meta = dir.symlink_metadata()?;
    if !dir.is_absolute() || !meta.is_dir() || !safe(&meta) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = match options.open(dir.join(name)) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || !safe(&meta) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(Some(file))
}

fn issue(
    dir: &Path,
    extension: &str,
    port: u16,
    replace: bool,
) -> Result<Zeroizing<String>, String> {
    let secret = fresh(port)?;
    persist(dir, extension, &secret, replace)?;
    Ok(secret)
}

pub(super) fn fresh(port: u16) -> Result<Zeroizing<String>, String> {
    let mut secret = Zeroizing::new(random::<32>()?);
    secret.insert_str(0, PREFIX);
    if port != super::PORT {
        secret.push('.');
        secret.push_str(&port.to_string());
    }
    Ok(secret)
}

pub(super) fn persist(
    dir: &Path,
    extension: &str,
    secret: &str,
    replace: bool,
) -> Result<(), String> {
    let mut buf = Zeroizing::new(extension.as_bytes().to_vec());
    buf.extend_from_slice(secret.as_bytes());
    save_named(dir, FILE, buf, replace)
}

pub(in crate::host) fn save_named(
    dir: &Path,
    name: &str,
    buf: Zeroizing<Vec<u8>>,
    replace: bool,
) -> Result<(), String> {
    let meta = dir.symlink_metadata().map_err(|_| UNSAFE)?;
    if !dir.is_absolute() || !meta.is_dir() || !safe(&meta) {
        return Err(UNSAFE.into());
    }
    #[cfg(windows)]
    let mut buf = buf;
    #[cfg(windows)]
    let binding = crate::host::vault::binding(dir, name).map_err(|_| UNSAFE)?;
    #[cfg(windows)]
    let buf = dpapi(&mut buf, true, binding.as_ref().map(|b| b.1)).map_err(|_| FAILED)?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| FAILED)?;
    let meta = file.as_file().metadata().map_err(|_| FAILED)?;
    if !safe(&meta) {
        return Err(UNSAFE.into());
    }
    file.write_all(&buf)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| FAILED)?;
    if replace {
        file.persist(dir.join(name)).map_err(|_| FAILED)?;
    } else {
        file.persist_noclobber(dir.join(name)).map_err(|_| FAILED)?;
    }
    #[cfg(unix)]
    if let Ok(parent) = File::open(dir) {
        let _ = parent.sync_all();
    }
    Ok(())
}

pub(super) fn load(dir: &Path, extension: &str, port: u16) -> Result<Zeroizing<String>, String> {
    load_pairing(dir, extension, port, false)
}

/// Startup cannot enroll an extension or replace the last manually issued key.
pub(super) fn resume(dir: &Path, extension: &str, port: u16) -> Result<Zeroizing<String>, String> {
    load_pairing(dir, extension, port, true)
}

fn load_pairing(
    dir: &Path,
    extension: &str,
    port: u16,
    existing_only: bool,
) -> Result<Zeroizing<String>, String> {
    const REPAIR: &str = "没有匹配此扩展和端口的配对码。已暂停自动连接，请手动配对。";
    let Some((id, saved, key)) = remembered(dir)? else {
        if existing_only {
            return Err(REPAIR.into());
        }
        return issue(dir, extension, port, false);
    };
    if id != extension || saved != port {
        if existing_only {
            return Err(REPAIR.into());
        }
        // The previous endpoint cannot regain a valid key by being selected later.
        return issue(dir, extension, port, true);
    }
    Ok(key)
}

pub(super) type Pairing = (String, u16, Zeroizing<String>);

pub(in crate::host) fn remembered(dir: &Path) -> Result<Option<Pairing>, String> {
    let Some(buf) = read(dir).map_err(|_| UNSAFE)? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&buf).map_err(|_| UNSAFE)?;
    let (id, key) = text.split_at_checked(32).ok_or(UNSAFE)?;
    let secret = key.strip_prefix(PREFIX).ok_or(UNSAFE)?;
    let (hex, saved) = match secret.split_once('.') {
        Some((hex, suffix)) => {
            let port = suffix.parse::<u16>().map_err(|_| UNSAFE)?;
            if port < 1024 || port.to_string() != suffix {
                return Err(UNSAFE.into());
            }
            (hex, port)
        }
        None => (secret, super::PORT),
    };
    if !id.bytes().all(|b| matches!(b, b'a'..=b'p'))
        || hex.len() != 64
        || !hex.bytes().all(|b| matches!(b, b'0'..=b'9'|b'a'..=b'f'))
    {
        return Err(UNSAFE.into());
    }
    Ok(Some((id.to_owned(), saved, Zeroizing::new(key.to_owned()))))
}

pub(super) fn replace(
    dir: &Path,
    extension: &str,
    port: u16,
    old: &str,
) -> Result<Zeroizing<String>, String> {
    let buf = read(dir).map_err(|_| UNSAFE)?.ok_or(UNSAFE)?;
    if buf.strip_prefix(extension.as_bytes()) != Some(old.as_bytes()) {
        return Err(UNSAFE.into());
    }
    issue(dir, extension, port, true)
}

/// Current-user protection, no prompts, no system-wide or plaintext fallback.
#[cfg(windows)]
fn dpapi(
    input: &mut [u8],
    protect: bool,
    mut entropy: Option<[u8; 32]>,
) -> io::Result<Zeroizing<Vec<u8>>> {
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
    };
    use zeroize::Zeroize;
    #[repr(C)]
    struct Blob {
        size: u32,
        data: *mut u8,
    }
    #[link(name = "Crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            src: *const Blob,
            descr: *const u16,
            entropy: *const Blob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            dst: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            src: *const Blob,
            descr: *mut *mut u16,
            entropy: *const Blob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            dst: *mut Blob,
        ) -> i32;
    }
    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn LocalFree(handle: *mut c_void) -> *mut c_void;
    }
    let src = Blob {
        size: u32::try_from(input.len()).map_err(|_| ErrorKind::InvalidInput)?,
        data: input.as_mut_ptr(),
    };
    let mut dst = Blob {
        size: 0,
        data: null_mut(),
    };
    let optional = entropy.as_mut().map(|bytes| Blob {
        size: bytes.len() as u32,
        data: bytes.as_mut_ptr(),
    });
    let extra = optional.as_ref().map_or(null(), std::ptr::from_ref);
    // SAFETY: input and any entropy fit a DWORD and stay live throughout
    // the synchronous call. DPAPI allocates dst. No UI or fallback is allowed.
    let ok = unsafe {
        if protect {
            CryptProtectData(&src, null(), extra, null_mut(), null(), 1, &mut dst)
        } else {
            CryptUnprotectData(&src, null_mut(), extra, null_mut(), null(), 1, &mut dst)
        }
    };
    if ok == 0 || dst.data.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful DPAPI output is writable for dst.size bytes and
    // must be released by LocalFree. No references survive this block.
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(dst.data, dst.size as usize);
        let copy = Zeroizing::new(bytes.to_vec());
        bytes.zeroize();
        LocalFree(dst.data.cast());
        Ok(copy)
    }
}

#[cfg(all(test, windows))]
#[test]
fn vault_rejects_legacy_unbound_dpapi_without_rewriting_it() {
    let root = crate::store::private_test_dir();
    let legacy = dpapi(&mut [42; 32], true, None).unwrap();
    let name = "models-key-v1";
    fs::write(root.path().join(name), &legacy).unwrap();
    assert!(read_named(root.path(), name).is_err());
    assert_eq!(fs::read(root.path().join(name)).unwrap(), *legacy);
}
