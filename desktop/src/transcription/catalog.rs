//! Enrollment is by reference. The catalog never downloads, duplicates,
//! rewrites or deletes a weight. Whisper still verifies the bytes it loads.
use super::recognizer::{MODEL_IDS, check, checked_model};
use crate::{Result, store::Store};
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
pub(crate) mod download;
mod prefs;
pub(crate) mod speaker;
pub(crate) use prefs::Prefs;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const KEY: &str = "native.whisper.catalog.1";
const BAD: &str = "无法核验所选本机模型，请重新选择完整的原版 GGML 权重。";

pub(crate) fn id(path: &Path) -> Option<&'static str> {
    let file = path.file_name()?.to_str()?;
    MODEL_IDS
        .into_iter()
        .find(|v| file == format!("ggml-{v}.bin"))
}

#[cfg(unix)]
fn same(a: &File, b: &File) -> bool {
    use std::os::unix::fs::MetadataExt;
    let key = |m: std::fs::Metadata| (m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec());
    a.metadata()
        .ok()
        .zip(b.metadata().ok())
        .is_some_and(|(x, y)| key(x) == key(y))
}
#[cfg(windows)]
fn same(a: &File, b: &File) -> bool {
    use crate::library::directory::stamp;
    stamp(a)
        .ok()
        .zip(stamp(b).ok())
        .is_some_and(|(x, y)| x == y)
}
pub(crate) struct Verified(PathBuf);
pub(crate) fn verify(path: &Path, stop: &AtomicBool) -> Result<Verified> {
    id(path).ok_or(BAD)?;
    let (mut file, size, expected) = checked_model(path, stop)?;
    checked_bytes(&mut file, size, &expected, stop)?;
    if !same(&file, &checked_model(path, stop)?.0) {
        return Err(BAD.into());
    }
    Ok(Verified(path.to_owned()))
}
fn checked_bytes(file: &mut File, size: usize, expected: &str, stop: &AtomicBool) -> Result<()> {
    let mut remaining = size;
    let mut digest = Context::new(&SHA256);
    let mut block = vec![0; 1024 * 1024];
    while remaining > 0 {
        check(stop)?;
        let len = remaining.min(block.len());
        file.read_exact(&mut block[..len]).map_err(|_| BAD)?;
        digest.update(&block[..len]);
        remaining -= len;
    }
    check(stop)?;
    if hex::encode(digest.finish()) != expected
        || file.metadata().map_err(|_| BAD)?.len() != size as u64
    {
        return Err(BAD.into());
    }
    Ok(())
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    active: Option<String>,
    entries: std::collections::BTreeMap<String, PathBuf>,
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) proposal: Option<download::Proposal>,
    pub(crate) transfer: Option<download::Transfer>,
    prefs: Prefs,
    registry: Registry,
    speaker: Option<PathBuf>,
    pub(crate) checking: Option<Arc<AtomicBool>>,
}
impl Drop for Catalog {
    fn drop(&mut self) {
        self.cancel();
    }
}
impl Catalog {
    pub(crate) fn cancel(&self) {
        if let Some(v) = &self.checking {
            v.store(true, Ordering::Release);
        }
    }
    pub(crate) fn busy(&self) -> bool {
        self.checking.is_some()
    }
    pub(crate) fn entries(&self) -> impl Iterator<Item = &str> {
        self.registry.entries.keys().map(String::as_str)
    }
    pub(crate) fn registered(&self, path: &Path) -> bool {
        id(path).is_some_and(|id| self.registry.entries.get(id).is_some_and(|p| p == path))
    }
    pub(crate) fn active(&self) -> Option<&str> {
        self.registry.active.as_deref()
    }
    pub(crate) fn selected(&self) -> Option<PathBuf> {
        self.model_path(self.active()?)
    }
    pub(crate) fn model_path(&self, id: &str) -> Option<PathBuf> {
        self.registry.entries.get(id).cloned()
    }
    pub(crate) fn restore(&mut self, db: &Store) -> Result<bool> {
        self.restore_speaker(db)?;
        self.prefs = db
            .get(prefs::KEY)?
            .map(|raw| serde_json::from_str(&raw).map_err(|_| "无法读取听写偏好。"))
            .transpose()?
            .unwrap_or_default();
        let Some(raw) = db.get(KEY)? else {
            return Ok(false);
        };
        if raw.len() > 64 * 1024 {
            return Err(BAD.into());
        }
        let registry: Registry = serde_json::from_str(&raw).map_err(|_| BAD)?;
        if registry
            .entries
            .iter()
            .any(|(key, path)| !path.is_absolute() || id(path) != Some(key.as_str()))
            || registry
                .active
                .as_ref()
                .is_some_and(|key| !registry.entries.contains_key(key))
        {
            return Err(BAD.into());
        }
        self.registry = registry;
        Ok(true)
    }
    fn save(&mut self, db: &Store, registry: Registry) -> Result<()> {
        let encoded = serde_json::to_string(&registry).map_err(|_| BAD)?;
        if encoded.len() > 64 * 1024 {
            return Err(BAD.into());
        }
        db.set(KEY, &encoded)?;
        self.registry = registry;
        Ok(())
    }
    pub(crate) fn enroll(&mut self, db: &Store, verified: Verified) -> Result<()> {
        self.register(db, verified, true)
    }
    fn register(&mut self, db: &Store, verified: Verified, activate: bool) -> Result<()> {
        let path = verified.0;
        if speaker::valid_path(&path) {
            return self.change_speaker(db, Some(path));
        }
        let key = id(&path).ok_or(BAD)?;
        if !path.is_absolute() {
            return Err(BAD.into());
        }
        let mut next = self.registry.clone();
        if next.entries.get(key).is_some_and(|old| old != &path) {
            return Err("已登记同名权重。如需换路径，请先移除原登记。".into());
        }
        next.entries.insert(key.into(), path);
        if activate {
            next.active = Some(key.into());
        }
        self.save(db, next)
    }
    pub(crate) fn select(&mut self, db: &Store, key: &str, remove: bool) -> Result<()> {
        if key == speaker::ID && remove && self.speaker.is_some() {
            return self.change_speaker(db, None);
        }
        if !self.registry.entries.contains_key(key) {
            return Err(BAD.into());
        }
        let mut next = self.registry.clone();
        if remove {
            next.entries.remove(key);
            if next.active.as_deref() == Some(key) {
                next.active = None;
            }
        } else {
            next.active = Some(key.into());
        }
        self.save(db, next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installation_and_activation_are_separate_choices_even_after_restart() {
        let root = crate::store::private_test_dir();
        let db = Store::memory();
        let mut catalog = Catalog::default();
        let medium = root.path().join("ggml-medium.bin");
        let small = root.path().join("ggml-small.bin");
        catalog.enroll(&db, Verified(medium.clone())).unwrap();
        catalog
            .register(&db, Verified(small.clone()), false)
            .unwrap();
        assert_eq!(catalog.selected(), Some(medium.clone()));
        let mut restored = Catalog::default();
        assert!(restored.restore(&db).unwrap());
        assert_eq!(restored.selected(), Some(medium));
        restored.select(&db, "small", false).unwrap();
        assert_eq!(restored.selected(), Some(small));
    }

    #[test]
    fn registration_tracks_only_validated_local_paths_and_never_deletes_weights() {
        let temp = crate::store::private_test_dir();
        let db = Store::memory();
        let medium = temp.path().join("ggml-medium.bin");
        let small = temp.path().join("ggml-small.bin");
        std::fs::write(&medium, b"short").unwrap();
        assert!(verify(&medium, &AtomicBool::default()).is_err());
        assert!(verify(&small, &AtomicBool::new(true)).is_err());
        assert!(id(Path::new("ggml-unknown.bin")).is_none());

        // Exercise the reference transaction independently of the digest.
        // The end-to-end test enrolls a real manifest-pinned model.
        let mut catalog = Catalog::default();
        assert!(!catalog.restore(&db).unwrap());
        catalog.enroll(&db, Verified(medium.clone())).unwrap();
        catalog.enroll(&db, Verified(medium.clone())).unwrap();
        catalog.enroll(&db, Verified(small.clone())).unwrap();
        assert_eq!(catalog.selected(), Some(small.clone()));
        assert!(
            catalog
                .enroll(&db, Verified(temp.path().join("another/ggml-small.bin")))
                .is_err()
        );
        assert!(catalog.select(&db, "../../private", false).is_err());
        assert_eq!(catalog.selected(), Some(small));
        catalog.select(&db, "medium", false).unwrap();
        let mut restored = Catalog::default();
        assert!(restored.restore(&db).unwrap());
        assert_eq!(restored.selected(), Some(medium.clone()));
        restored.select(&db, "medium", true).unwrap();
        assert!(catalog.restore(&db).unwrap());
        assert!(catalog.selected().is_none());
        assert_eq!(catalog.entries().collect::<Vec<_>>(), ["small"]);
        assert_eq!(std::fs::read(medium).unwrap(), b"short");
        db.set(
            KEY,
            r#"{"active":"small","entries":{"small":"relative/ggml-small.bin"}}"#,
        )
        .unwrap();
        assert!(catalog.restore(&db).is_err());
        assert!(catalog.selected().is_none());
        db.set(KEY, r#"{"active":"small","entries":{}}"#).unwrap();
        assert!(catalog.restore(&db).is_err());
        catalog.checking = Some(Arc::default());
        catalog.cancel();
        assert!(catalog.checking.as_ref().unwrap().load(Ordering::Acquire));
    }
}
