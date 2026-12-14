//! Experimental, opt-in local speaker model. A registration is a reference,
//! never an authorization to receive, process or persist anyone's audio.
use super::{Catalog, Path, PathBuf, Result, Store, Verified, check, same};
use std::sync::atomic::AtomicBool;

pub(crate) const ID: &str = "3dspeaker_speech_eres2net_sv_en_voxceleb_16k";
pub(crate) const NAME: &str = "speaker.onnx";
pub(crate) const SIZE: usize = 26_485_264;
pub(crate) const SHA256: &str = "c4947caf150b8502fdd75bbe4089b971ab1ec42e90ee3ba547faca2cde44d9ee";
pub(super) const MANIFEST: &str =
    include_str!("../../../../../companion/assets/diarize-models.manifest.json");
const KEY: &str = "native.speaker.catalog.1";
const ERROR: &str = "无法校验 3D-Speaker。请选择清单中的完整 speaker.onnx 文件。";

pub(super) fn valid_path(path: &Path) -> bool {
    path.is_absolute()
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name == NAME || name.strip_suffix(".onnx") == Some(ID))
}

// Called on a worker both at registration and before inference. Feed only
// the returned in-memory bytes to the ONNX reader, never reopen by path.
pub(crate) fn read(path: &Path, stop: &AtomicBool) -> Result<Vec<u8>> {
    check(stop)?;
    if !valid_path(path) || super::download::manifest(ID).is_none() {
        return Err(ERROR.into());
    }
    let open = || {
        #[cfg(target_os = "macos")]
        let private = crate::data_path(|k| std::env::var_os(k).map(PathBuf::from))
            .is_some_and(|base| path == base.join("SpeechModels").join(NAME));
        #[cfg(not(target_os = "macos"))]
        let private = false;
        let f = crate::library::directory::selected(path, private).map_err(|_| ERROR)?;
        if f.metadata().map_err(|_| ERROR)?.len() != SIZE as u64 {
            return Err(ERROR);
        }
        Ok(f)
    };
    let file = open()?;
    let data = super::super::recognizer::verified_bytes(
        file.try_clone().map_err(|_| ERROR)?,
        SIZE,
        SHA256,
        stop,
    );
    check(stop)?;
    let data = data.map_err(|_| ERROR)?;
    if !same(&file, &open()?) {
        return Err(ERROR.into());
    }
    Ok(data)
}

pub(crate) fn verify(path: &Path, stop: &AtomicBool) -> Result<Verified> {
    read(path, stop)?;
    Ok(Verified(path.to_owned()))
}

pub(crate) fn require_registration(db: &Store, model: &Path) -> Result<()> {
    let expected = serde_json::to_string(model).map_err(|_| ERROR)?;
    if db.get(KEY)?.as_ref() != Some(&expected) || !valid_path(model) {
        return Err("模型登记已变化，请重新确认。".into());
    }
    Ok(())
}

impl Catalog {
    pub(crate) fn speaker_path(&self) -> Option<PathBuf> {
        self.speaker.clone()
    }

    pub(super) fn restore_speaker(&mut self, db: &Store) -> Result<()> {
        let Some(value) = db.get(KEY)? else {
            self.speaker = None;
            return Ok(());
        };
        if value.len() > 64 * 1024 {
            return Err(ERROR.into());
        }
        let path: Option<PathBuf> = serde_json::from_str(&value).map_err(|_| ERROR)?;
        if path.as_ref().is_some_and(|p| !valid_path(p)) {
            return Err(ERROR.into());
        }
        self.speaker = path;
        Ok(())
    }

    pub(super) fn change_speaker(&mut self, db: &Store, path: Option<PathBuf>) -> Result<()> {
        if let Some(p) = &path
            && (!valid_path(p) || self.speaker.as_ref().is_some_and(|old| old != p))
        {
            return Err("已有其他登记，请先移除原登记。".into());
        }
        let value = serde_json::to_string(&path).map_err(|_| ERROR)?;
        if value.len() > 64 * 1024 {
            return Err(ERROR.into());
        }
        db.set(KEY, &value)?;
        self.speaker = path;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn rejects_unknown_names_untrusted_bytes_and_invalid_registries() {
        let root = crate::store::private_test_dir();
        let root = root.path().canonicalize().unwrap();
        let path = root.join(NAME);
        let flag = AtomicBool::default();
        assert!(valid_path(&path) && valid_path(&root.join(format!("{ID}.onnx"))));
        assert!(!valid_path(Path::new(NAME)) && !valid_path(&root.join("another.onnx")));
        fs::write(&path, "short").unwrap();
        assert!(read(&path, &flag).is_err());
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(SIZE as u64)
            .unwrap();
        assert!(read(&path, &flag).is_err());
        assert!(read(&path, &AtomicBool::new(true)).is_err());
        let db = Store::memory();
        for value in [
            r#""../speaker.onnx""#,
            r#""relative/speaker.onnx""#,
            r#"{"model":true}"#,
        ] {
            db.set(KEY, value).unwrap();
            let mut state = Catalog::default();
            assert!(state.restore(&db).is_err());
            assert!(state.speaker_path().is_none());
        }
    }

    #[test]
    #[ignore = "requires the explicitly supplied official 3D-Speaker model"]
    fn verified_onnx_is_independent_of_whisper_and_unregister_preserves_the_source() {
        let source = PathBuf::from(std::env::var_os("CMSPARK_TEST_SPEAKER_ONNX").unwrap());
        let tmp = crate::store::private_test_dir();
        let root = tmp.path().canonicalize().unwrap();
        let db = Store::open(&root).unwrap();
        let path = root.join(NAME);
        fs::write(&path, fs::read(&source).unwrap()).unwrap();
        let stop = AtomicBool::default();
        let mut state = Catalog::default();
        let whisper = root.join("ggml-medium.bin");
        state.enroll(&db, Verified(whisper.clone())).unwrap();
        state.enroll(&db, verify(&path, &stop).unwrap()).unwrap();
        assert_eq!(state.speaker_path(), Some(path.clone()));
        assert_eq!(state.selected(), Some(whisper.clone()));
        assert_eq!(state.entries().collect::<Vec<_>>(), ["medium"]);
        let mut reopened = Catalog::default();
        reopened.restore(&db).unwrap();
        assert_eq!(reopened.speaker_path(), Some(path.clone()));
        assert!(reopened.select(&db, ID, false).is_err());
        reopened.select(&db, ID, true).unwrap();
        assert!(reopened.speaker_path().is_none());
        assert_eq!(reopened.selected(), Some(whisper));
        assert_eq!(read(&path, &stop).unwrap(), fs::read(&source).unwrap());
        let alias = root.join(format!("{ID}.onnx"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&path, &alias).unwrap();
            assert!(verify(&alias, &stop).is_err());
            fs::remove_file(&alias).unwrap();
        }
        fs::hard_link(&path, &alias).unwrap();
        assert!(verify(&path, &stop).is_err());
        fs::remove_file(&alias).unwrap();
        let mut changed = fs::read(&path).unwrap();
        changed[42] ^= 1;
        fs::write(&path, changed).unwrap();
        assert!(read(&path, &stop).is_err());
    }
}
