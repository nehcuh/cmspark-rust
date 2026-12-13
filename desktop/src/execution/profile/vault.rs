//! One OS-protected credential per exact reviewed profile. Never search by
//! visible name alone or fall back to plaintext when a secret service is locked.
use super::{Result, SERVICE, VAULT, Zeroizing};

#[cfg(target_os = "linux")]
pub(super) fn load(account: &str) -> Result<Zeroizing<Vec<u8>>> {
    async_io::block_on(async {
        let service = oo7::Keyring::new().await.map_err(|_| VAULT)?;
        let attributes = [("application", SERVICE), ("account", account)];
        let items = service.search_items(&attributes).await.map_err(|_| VAULT)?;
        let [entry] = items.as_slice() else {
            return Err(VAULT.into());
        };
        Ok(Zeroizing::new(
            entry.secret().await.map_err(|_| VAULT)?.as_bytes().to_vec(),
        ))
    })
}
#[cfg(target_os = "linux")]
pub(super) fn change(account: &str, token: Option<&str>) -> Result<()> {
    async_io::block_on(async {
        let service = oo7::Keyring::new().await.map_err(|_| VAULT)?;
        let attributes = [("application", SERVICE), ("account", account)];
        let items = service.search_items(&attributes).await.map_err(|_| VAULT)?;
        match (items.as_slice(), token) {
            ([], Some(value)) => service
                .create_item(
                    "CMspark Native",
                    &attributes,
                    oo7::Secret::blob(value.as_bytes()),
                    false,
                )
                .await
                .map_err(|_| VAULT.into()),
            ([entry], None) => entry.delete().await.map_err(|_| VAULT.into()),
            ([], None) => Ok(()),
            _ => Err(VAULT.into()),
        }
    })
}

#[cfg(windows)]
use windows_sys::Win32::Security::Credentials::*;
#[cfg(windows)]
fn target(account: &str) -> Vec<u16> {
    format!("{SERVICE}/{account}\0").encode_utf16().collect()
}
#[cfg(windows)]
pub(super) fn load(account: &str) -> Result<Zeroizing<Vec<u8>>> {
    let target = target(account);
    let mut entry = std::ptr::null_mut();
    // SAFETY: the target is UTF-16 with a trailing NUL. CredReadW supplies
    // all pointers within an owned block released exactly once via CredFree.
    unsafe {
        if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut entry) == 0 || entry.is_null() {
            return Err(VAULT.into());
        }
        let blob = (*entry).CredentialBlob;
        let size = (*entry).CredentialBlobSize;
        let result = if !blob.is_null() && (1..=CRED_MAX_CREDENTIAL_BLOB_SIZE).contains(&size) {
            let bytes = std::slice::from_raw_parts_mut(blob, size as usize);
            let output = Zeroizing::new(bytes.to_vec());
            zeroize::Zeroize::zeroize(bytes);
            Ok(output)
        } else {
            Err(VAULT.into())
        };
        CredFree(entry.cast());
        result
    }
}
#[cfg(windows)]
pub(super) fn change(account: &str, token: Option<&str>) -> Result<()> {
    let mut target = target(account);
    // SAFETY: all pointers are backed by live mutable buffers throughout
    // the call. Generic blobs are bytes, not wide-character passwords.
    unsafe {
        let success = if let Some(value) = token {
            if value.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
                return Err(VAULT.into());
            }
            let mut data = Zeroizing::new(value.as_bytes().to_vec());
            let credential = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: target.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                CredentialBlob: data.as_mut_ptr(),
                CredentialBlobSize: data.len() as u32,
                ..Default::default()
            };
            CredWriteW(&credential, 0) != 0
        } else {
            CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) != 0
                || windows_sys::Win32::Foundation::GetLastError()
                    == windows_sys::Win32::Foundation::ERROR_NOT_FOUND
        };
        if success { Ok(()) } else { Err(VAULT.into()) }
    }
}
