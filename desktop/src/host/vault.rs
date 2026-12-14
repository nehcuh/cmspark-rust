//! Authenticated, per-directory storage. A model credential is never
//! readable as an extension variable, even if the two files are swapped.
use super::wire::key;
use ring::{
    aead,
    rand::{SecureRandom, SystemRandom},
};
use std::{path::Path, sync::Mutex};
use zeroize::Zeroizing;
type Checked<T> = std::result::Result<T, &'static str>;
const IO: &str = "IO_ERROR";
const LIMIT: u64 = 7 * 1024 * 1024;
#[derive(Copy, Clone)]
pub(super) enum Vault {
    Variables,
    Models,
}
impl Vault {
    fn data(self) -> &'static str {
        match self {
            Self::Variables => "environment-v1",
            Self::Models => "models-v1",
        }
    }
    #[cfg(all(
        any(target_os = "macos", target_os = "linux"),
        not(any(test, feature = "snapshot"))
    ))]
    fn service(self) -> &'static str {
        match self {
            Self::Variables => "com.cmspark.native.environment.v1",
            Self::Models => "com.cmspark.native.models.v1",
        }
    }
    // Keychain identity is bound to the native data directory, separate from
    // program credentials. Tests and snapshots never touch any real Keychain.
    #[cfg(all(target_os = "macos", not(any(test, feature = "snapshot"))))]
    fn master(self, dir: &Path, create: bool) -> Checked<Zeroizing<Vec<u8>>> {
        use ring::digest::{SHA256, digest};
        use security_framework::passwords::{get_generic_password, set_generic_password};
        let service = self.service();
        let account = hex::encode(digest(&SHA256, dir.as_os_str().as_encoded_bytes()));
        match get_generic_password(service, &account) {
            Ok(bytes) => Ok(Zeroizing::new(bytes)),
            Err(e) if create && e.code() == -25300 => {
                let bytes = Self::fresh::<32>()?;
                set_generic_password(service, &account, bytes.as_ref()).map_err(|_| IO)?;
                Ok(Zeroizing::new(bytes.to_vec()))
            }
            _ => Err(IO),
        }
    }
    #[cfg(all(target_os = "linux", not(any(test, feature = "snapshot"))))]
    fn master(self, dir: &Path, create: bool) -> Checked<Zeroizing<Vec<u8>>> {
        let account = hex::encode(ring::digest::digest(
            &ring::digest::SHA256,
            dir.as_os_str().as_encoded_bytes(),
        ));
        async_io::block_on(async {
            let service = oo7::Keyring::new().await.map_err(|_| IO)?;
            let attributes = [
                ("application", self.service()),
                ("directory", account.as_str()),
            ];
            let items = service.search_items(&attributes).await.map_err(|_| IO)?;
            match items.as_slice() {
                [item] => Ok(Zeroizing::new(
                    item.secret().await.map_err(|_| IO)?.as_bytes().to_vec(),
                )),
                [] if create => {
                    let secret = Self::fresh::<32>()?;
                    service
                        .create_item(
                            "CMspark Native",
                            &attributes,
                            oo7::Secret::blob(secret.as_slice()),
                            false,
                        )
                        .await
                        .map_err(|_| IO)?;
                    Ok(Zeroizing::new(secret.to_vec()))
                }
                _ => Err(IO),
            }
        })
    }
    #[cfg(any(windows, test, feature = "snapshot"))]
    fn master(self, dir: &Path, create: bool) -> Checked<Zeroizing<Vec<u8>>> {
        // In production this branch is Windows-only. wire::key wraps
        // both the master key and the file in current-user DPAPI.
        let file = match self {
            Self::Variables => "environment-key-v1",
            Self::Models => "models-key-v1",
        };
        if let Some(bytes) = key::read_named(dir, file).map_err(|_| IO)? {
            return Ok(bytes);
        }
        if !create {
            return Err(IO);
        }
        let secret = Zeroizing::new(Self::fresh::<32>()?.to_vec());
        key::save_named(dir, file, secret.clone(), false).map_err(|_| IO)?;
        Ok(secret)
    }
    // Windows wraps the entire AES-GCM record in DPAPI. A fixed offset in
    // that outer file may only change metadata, leaving the record intact.
    // Exercise the same authenticated bytes on every platform.
    #[cfg(test)]
    pub(super) fn corrupt_record(self, dir: &Path, offset: usize) {
        let name = self.data();
        let mut record = key::read_limited(dir, name, LIMIT).unwrap().unwrap();
        record[offset] ^= 1;
        key::save_named(dir, name, record.clone(), true).unwrap();
        assert!(key::read_limited(dir, name, LIMIT).unwrap().unwrap() == record);
    }
    fn fresh<const N: usize>() -> Checked<Zeroizing<[u8; N]>> {
        let mut bytes = Zeroizing::new([0u8; N]);
        SystemRandom::new().fill(bytes.as_mut()).map_err(|_| IO)?;
        Ok(bytes)
    }
    fn cipher(self, dir: &Path, create: bool) -> Checked<aead::LessSafeKey> {
        let bytes = self.master(dir, create)?;
        aead::UnboundKey::new(&aead::AES_256_GCM, &bytes)
            .map(aead::LessSafeKey::new)
            .map_err(|_| IO)
    }
    pub(super) fn read<T: serde::de::DeserializeOwned + Default>(self, dir: &Path) -> Checked<T> {
        let Some(mut file) = key::read_limited(dir, self.data(), LIMIT).map_err(|_| IO)? else {
            return Ok(T::default());
        };
        let (prefix, body) = file.split_at_mut_checked(12).ok_or(IO)?;
        let nonce = aead::Nonce::try_assume_unique_for_key(prefix).map_err(|_| IO)?;
        let raw = self
            .cipher(dir, false)?
            .open_in_place(nonce, aead::Aad::from(self.data()), body)
            .map_err(|_| IO)?;
        serde_json::from_slice(raw).map_err(|_| IO)
    }
    pub(super) fn persist(
        self,
        dir: &Path,
        state: &impl serde::Serialize,
        permit: &Mutex<bool>,
    ) -> Checked<()> {
        let nonce = Self::fresh::<12>()?;
        let mut body = Zeroizing::new(serde_json::to_vec(state).map_err(|_| IO)?);
        if body.len() + 4096 > LIMIT as usize {
            return Err("VALUE_TOO_LONG");
        }
        self.cipher(dir, true)?
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(*nonce),
                aead::Aad::from(self.data()),
                &mut *body,
            )
            .map_err(|_| IO)?;
        let mut buf = Zeroizing::new(nonce.to_vec());
        buf.extend_from_slice(&body);
        // Keychain work may have blocked while pairing was revoked. Serialize
        // only the final commit against withdrawal, never an OS key prompt.
        let guard = permit.lock().map_err(|_| IO)?;
        if !*guard {
            return Err("DESKTOP_APPROVAL_REQUIRED");
        }
        key::save_named(dir, self.data(), buf, true).map_err(|_| IO)
    }
}

// DPAPI is user-scoped. A copied user profile must not implicitly authorize
// a second native store under the same account. Pin the canonical directory
// across file access and bind both purpose and path to DPAPI. Pairing and
// control records retain their own established protocol.
#[cfg(windows)]
pub(super) fn binding(
    dir: &Path,
    name: &str,
) -> std::io::Result<Option<(crate::library::directory::Root, [u8; 32])>> {
    use crate::library::directory::{Root, path};
    use ring::digest::{Context, SHA256};
    if !matches!(
        name,
        "models-key-v1"
            | "models-v1"
            | "environment-key-v1"
            | "environment-v1"
            | "application-pins-v1"
    ) {
        return Ok(None);
    }
    let root = Root::open(dir)?;
    let canonical = path(&root.directory)?;
    let mut hash = Context::new(&SHA256);
    hash.update(b"com.cmspark.native.dpapi.v1\0");
    hash.update(name.as_bytes());
    hash.update(&[0]);
    hash.update(canonical.as_os_str().as_encoded_bytes());
    let mut binding = [0; 32];
    binding.copy_from_slice(hash.finish().as_ref());
    Ok(Some((root, binding)))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::store::private_test_dir;
    use std::fs;

    #[test]
    fn damaged_dpapi_envelope_cannot_be_opened() {
        let root = private_test_dir();
        let dir = root.path();
        for vault in [Vault::Variables, Vault::Models] {
            vault.persist(dir, &"fixture", &Mutex::new(true)).unwrap();
            let file = dir.join(vault.data());
            let mut bytes = fs::read(&file).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(&file, &bytes).unwrap();
            assert!(key::read_limited(dir, vault.data(), LIMIT).is_err());
            assert_eq!(vault.read::<String>(dir), Err(IO));
            assert_eq!(fs::read(file).unwrap(), bytes);
        }
    }

    #[test]
    fn copying_both_dpapi_files_cannot_transfer_or_reset_the_vault() {
        let permit = Mutex::new(true);
        let first = private_test_dir();
        let other = private_test_dir();
        let a = first.path();
        let b = other.path();
        for (vault, master) in [
            (Vault::Models, "models-key-v1"),
            (Vault::Variables, "environment-key-v1"),
        ] {
            vault.persist(a, &"fixture", &permit).unwrap();
            for name in [master, vault.data()] {
                fs::copy(a.join(name), b.join(name)).unwrap();
            }
            assert_eq!(vault.read::<String>(b), Err(IO));
            assert_eq!(vault.persist(b, &"changed", &permit), Err(IO));
            for name in [master, vault.data()] {
                assert_eq!(
                    fs::read(a.join(name)).unwrap(),
                    fs::read(b.join(name)).unwrap()
                );
            }
            let canonical = a.canonicalize().unwrap();
            assert_eq!(vault.read::<String>(&canonical).unwrap(), "fixture");
        }
    }
}
