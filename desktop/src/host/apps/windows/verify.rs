//! Read a single GUI PE through pinned, read-only handles. No shell,
//! execution, network revocation lookup or fallback to an unsigned file.
use super::{Checked, STALE};
use crate::library::directory::{self, Root, Stamp};
use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use ring::digest::{Context, SHA256, digest};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows::{
    Security::Credentials::UI::{UserConsentVerificationResult, UserConsentVerifier},
    Win32::{
        Foundation::{HANDLE, HWND},
        Security::WinTrust::*,
        System::WinRT::IUserConsentVerifierInterop,
    },
    core::{HSTRING, PCWSTR, factory},
};
use windows_future::IAsyncOperation;

const FILE_ERROR: &str = "APP_DRIFT_MEASUREMENT_FAILED";
const TRUST_ERROR: &str = "APP_DRIFT_SIGNER_UNSUPPORTED";
const HELLO: &str = "BIOMETRIC_DENIED";
const LIMIT: u64 = 256 * 1024 * 1024;
const TIME: Duration = Duration::from_secs(15);

pub(super) fn supported(path: &Path) -> bool {
    let Some(value) = path.to_str() else {
        return false;
    };
    let bytes = value.as_bytes();
    bytes.len() > 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3]==b":\\"
        && value.encode_utf16().count()<=259
        && !value.contains(['%', '!', '@','\''])
        && !value.chars().any(|c|matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
        && value[3..].split('\\').all(directory::component)
        && path.extension().is_some_and(|s|s.eq_ignore_ascii_case("exe"))
}

// Require PE executable image and Windows GUI subsystem. This is a format
// filter only. Trust always comes from WinVerifyTrust on the open file.
fn gui(file: &mut File) -> std::io::Result<bool> {
    let mut header = [0u8; 64];
    file.read_exact(&mut header)?;
    if &header[..2] != b"MZ" {
        return Ok(false);
    }
    let off = u32::from_le_bytes(header[60..].try_into().unwrap());
    if !(64..=1024 * 1024).contains(&off) {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(u64::from(off)))?;
    let mut pe = [0u8; 94];
    file.read_exact(&mut pe)?;
    file.rewind()?;
    let word = |i: usize| u16::from_le_bytes([pe[i], pe[i + 1]]);
    Ok(&pe[..4] == b"PE\0\0"
        && word(20) >= 70
        && word(22) & 0x2002 == 2
        && matches!(word(24), 0x10b | 0x20b)
        && word(92) == 2)
}

fn certificate(file: &File, path: &Path) -> Checked<String> {
    let wide = directory::wide(path).map_err(|_| FILE_ERROR)?;
    let mut image = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        hFile: HANDLE(file.as_raw_handle()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut image },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL
            | WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
            | WTD_DISABLE_MD2_MD4,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: the name, file and structs outlive VERIFY and CLOSE. Provider
    // pointers are borrowed only while hWVTStateData is owned by WinTrust.
    unsafe {
        let rc = WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast());
        let leaf = || -> Option<String> {
            if rc != 0 || data.hWVTStateData.is_invalid() {
                return None;
            }
            let chain = WTHelperProvDataFromStateData(data.hWVTStateData);
            if chain.is_null() {
                return None;
            }
            let signer = WTHelperGetProvSignerFromChain(chain, 0, false, 0);
            if signer.is_null() {
                return None;
            }
            let certificate = WTHelperGetProvCertFromChain(signer, 0).as_ref()?;
            let context = certificate.pCert.as_ref()?;
            if context.pbCertEncoded.is_null()
                || !(1..=1024 * 1024).contains(&context.cbCertEncoded)
            {
                return None;
            }
            let bytes =
                std::slice::from_raw_parts(context.pbCertEncoded, context.cbCertEncoded as usize);
            Some(hex::encode(digest(&SHA256, bytes)))
        };
        let signer = leaf();
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        if WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast()) != 0 {
            return Err(TRUST_ERROR);
        }
        signer.ok_or(TRUST_ERROR)
    }
}

pub(super) struct Proof {
    pub path: PathBuf,
    pub hash: String,
    pub signer: String,
    parent: Root,
    file: File,
    stamp: Stamp,
}
impl Proof {
    pub fn current(&self) -> bool {
        self.path
            .parent()
            .is_some_and(|dir| self.parent.same_directory(dir))
            && directory::stamp(&self.file).is_ok_and(|s| s == self.stamp)
            && directory::selected(&self.path, false)
                .and_then(|f| directory::stamp(&f))
                .is_ok_and(|s| s == self.stamp)
    }
    pub fn matches(&self, new: &Self) -> bool {
        self.path == new.path
            && self.stamp == new.stamp
            && self.hash == new.hash
            && self.signer == new.signer
            && self.current()
            && new.current()
    }
}

pub(super) fn measure(path: PathBuf, store: &Path, stop: &AtomicBool) -> Checked<Proof> {
    let since = Instant::now();
    let checkpoint = || {
        if stop.load(Ordering::Acquire) || since.elapsed() >= TIME {
            Err(STALE)
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    if !supported(&path) {
        return Err(FILE_ERROR);
    }
    let parent = Root::open(path.parent().ok_or(FILE_ERROR)?).map_err(|_| FILE_ERROR)?;
    if parent.contains(Root::open(store).map_err(|_| FILE_ERROR)?.id()) {
        return Err(FILE_ERROR);
    }
    let mut file = directory::selected(&path, false).map_err(|_| FILE_ERROR)?;
    let canonical = directory::path(&file).map_err(|_| FILE_ERROR)?;
    let canonical = canonical
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .ok_or(FILE_ERROR)?;
    if Some(canonical) != path.to_str() {
        return Err(FILE_ERROR);
    }
    let stamp = directory::stamp(&file).map_err(|_| FILE_ERROR)?;
    if !(1..=LIMIT).contains(&stamp.size) || !gui(&mut file).unwrap_or(false) {
        return Err(FILE_ERROR);
    }
    let mut buf = vec![0u8; 65536];
    let mut total = 0;
    let mut hash = Context::new(&SHA256);
    loop {
        checkpoint()?;
        let count = file.read(&mut buf).map_err(|_| FILE_ERROR)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > stamp.size || directory::stamp(&file).map_err(|_| FILE_ERROR)? != stamp {
            return Err(FILE_ERROR);
        }
        hash.update(&buf[..count]);
    }
    if total != stamp.size {
        return Err(FILE_ERROR);
    }
    checkpoint()?;
    file.rewind().map_err(|_| FILE_ERROR)?;
    let signer = certificate(&file, &path)?;
    checkpoint()?;
    let proof = Proof {
        path,
        parent,
        file,
        stamp,
        signer,
        hash: hex::encode(hash.finish()),
    };
    if !proof.current() {
        return Err(FILE_ERROR);
    }
    Ok(proof)
}

type Verification = IAsyncOperation<UserConsentVerificationResult>;

pub(super) fn hello(w: &Window, reason: &str) -> Checked<Verification> {
    if cfg!(any(test, feature = "snapshot")) {
        return Err(HELLO);
    }
    let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(w)
        .map_err(|_| HELLO)?
        .as_raw()
    else {
        return Err(HELLO);
    };
    let consent =
        factory::<UserConsentVerifier, IUserConsentVerifierInterop>().map_err(|_| HELLO)?;
    // SAFETY: use the current GPUI window on its UI thread. WinRT retains
    // the request, never an HWND supplied by the extension.
    unsafe {
        consent.RequestVerificationForWindowAsync(
            HWND(handle.hwnd.get() as *mut _),
            &HSTRING::from(reason),
        )
    }
    .map_err(|_| HELLO)
}

pub(super) async fn verified(hello: Verification) -> Checked<()> {
    if hello.await.map_err(|_| HELLO)? != UserConsentVerificationResult::Verified {
        return Err(HELLO);
    }
    Ok(())
}
