//! A fully delivered WebM can outlive its socket. The job is archive-only
//! until the entire original has been checked. A checkpoint is never made
//! for an interrupted upload or for a partial recorder result.
use super::*;
use ring::digest::{Context, SHA256};
#[cfg(target_os = "macos")]
use std::os::macos::fs::MetadataExt as _;

pub(crate) const WAITING: &str = "Chrome 扩展 · 录屏已收齐，待校验音轨";
const SUCCESS: &str = "Chrome 扩展 · 已保存 WebM，音轨通过校验";
const CHECK_FAILED: &str = "无法校验这份录屏，已保留原文件。";
#[cfg(target_os = "macos")]
const DATALESS: u32 = 0x4000_0000;

pub(crate) struct Check {
    path: PathBuf,
    id: u64,
    bytes: u64,
    digest: String,
    identity: String,
    // While a panel is connected its exclusive archive writer must remain
    // pinned even if the socket closes midway through verification.
    #[cfg(windows)]
    pinned: Option<File>,
}
pub(crate) struct Validated(Check);

#[cfg(unix)]
fn identity(m: &std::fs::Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}",
        m.dev(),
        m.ino(),
        m.ctime(),
        m.ctime_nsec(),
        m.mtime(),
        m.mtime_nsec()
    )
}

#[cfg(windows)]
fn identity(stamp: Stamp) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        stamp.id.0, stamp.id.1, stamp.born, stamp.changed, stamp.modified
    )
}

impl Recording {
    // The verifier receives no writable file handle. This is called only by
    // meeting.video.finish after the panel's final offset has matched.
    pub(crate) fn checkpoint(&self, db: &Store) -> Result<Check> {
        if self.is_wave()
            || !self.writer.archive.published.load(Ordering::Acquire)
            || !(45..=MAX_BYTES).contains(&self.bytes())
        {
            return Err(INVALID.into());
        }
        let name = self.name(db)?;
        let tx = db.db.unchecked_transaction().map_err(db_error)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS native_webm_checks(
            job INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
            bytes INTEGER NOT NULL, digest TEXT NOT NULL, identity TEXT NOT NULL)",
        )
        .map_err(db_error)?;
        let id=tx.query_row(
            "UPDATE native_jobs SET detail=? WHERE file=? AND kind='Import' AND state='done' AND archive_only=1 RETURNING id",
            [WAITING,name],|r|r.get(0)).map_err(db_error)?;
        #[cfg(unix)]
        let identity = identity(&self.writer.file.metadata().map_err(|_| INVALID)?);
        #[cfg(windows)]
        let identity = identity(self.stamp);
        #[cfg(windows)]
        let pinned = Some(self.writer.file.try_clone().map_err(|_| INVALID)?);
        self.check()?;
        let digest = hex::encode(self.hash.clone().finish().as_ref());
        let bytes = self.bytes();
        tx.execute(
            "INSERT INTO native_webm_checks(job,bytes,digest,identity) VALUES(?,?,?,?)",
            params![id, bytes, digest, identity],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(Check {
            path: self.writer.archive.path.clone(),
            id,
            bytes,
            digest,
            identity,
            #[cfg(windows)]
            pinned,
        })
    }
}

impl Check {
    pub(crate) fn load(db: &Store, id: u64) -> Result<Self> {
        let job = db.job(id)?;
        let path = job.path(&db.meeting_dir()?)?;
        if !job.saved()
            || !job.archive_only()
            || job.kind != Kind::Import
            || job.detail != WAITING
            || path.extension().is_none_or(|v| v != "webm")
        {
            return Err(INVALID.into());
        }
        let (bytes, digest, identity): (u64, String, String) = db
            .db
            .query_row(
                "SELECT bytes,digest,identity FROM native_webm_checks WHERE job=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(db_error)?;
        if !(45..=MAX_BYTES).contains(&bytes) || digest.len() != 64 || identity.len() > 160 {
            return Err(INVALID.into());
        }
        Ok(Self {
            path,
            id,
            bytes,
            digest,
            identity,
            #[cfg(windows)]
            pinned: None,
        })
    }

    #[cfg(windows)]
    fn open(&self) -> Result<File> {
        let file = if let Some(writer) = &self.pinned {
            let reader = directory::read_own_archive(&self.path).map_err(|_| INVALID)?;
            if directory::stamp(writer).map_err(|_| INVALID)?
                != directory::stamp(&reader).map_err(|_| INVALID)?
            {
                return Err(INVALID.into());
            }
            reader
        } else {
            directory::selected(&self.path, true).map_err(|_| INVALID)?
        };
        verify_private(&file)?;
        let value = directory::stamp(&file).map_err(|_| INVALID)?;
        if value.size != self.bytes || identity(value) != self.identity {
            return Err(INVALID.into());
        }
        Ok(file)
    }

    #[cfg(unix)]
    fn open(&self) -> Result<File> {
        let m = self.path.symlink_metadata().map_err(|_| INVALID)?;
        let valid = |m: &std::fs::Metadata| {
            #[cfg(target_os = "macos")]
            if m.st_flags() & DATALESS != 0 {
                return false;
            }
            m.is_file()
                && m.len() == self.bytes
                && m.nlink() == 1
                && m.uid() == unsafe { libc::geteuid() }
                && m.mode() & 0o077 == 0
                && identity(m) == self.identity
        };
        if !valid(&m) {
            return Err(INVALID.into());
        }
        #[cfg(target_os = "linux")]
        let file = directory::selected(&self.path, true).map_err(|_| INVALID)?;
        #[cfg(target_os = "macos")]
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW_ANY)
            .open(&self.path)
            .map_err(|_| INVALID)?;
        if !valid(&file.metadata().map_err(|_| INVALID)?) {
            return Err(INVALID.into());
        }
        Ok(file)
    }

    pub(crate) fn verify(self, stop: &AtomicBool) -> Result<Validated> {
        if stop.load(Ordering::Acquire) {
            return Err(CHECK_FAILED.into());
        }
        let file = self.open()?;
        let mut ctx = Context::new(&SHA256);
        let mut bytes = vec![0u8; 256 * 1024];
        let mut offset = 0u64;
        while offset < self.bytes {
            if stop.load(Ordering::Acquire) {
                return Err(CHECK_FAILED.into());
            }
            let count = bytes.len().min((self.bytes - offset) as usize);
            file.read_exact_at(&mut bytes[..count], offset)
                .map_err(|_| INVALID)?;
            ctx.update(&bytes[..count]);
            offset += count as u64;
        }
        if hex::encode(ctx.finish().as_ref()) != self.digest {
            return Err(INVALID.into());
        }
        self.open()?;
        #[cfg(windows)]
        crate::transcription::validate_pinned(&self.path, file, stop).map_err(|_| CHECK_FAILED)?;
        #[cfg(unix)]
        crate::transcription::validate_webm(&self.path, stop).map_err(|_| CHECK_FAILED)?;
        self.open()?;
        Ok(Validated(self))
    }
}

impl Validated {
    // Re-check ownership after returning from the worker and atomically
    // consume the checkpoint. Do not grant access to a new extension peer.
    pub(crate) fn publish(self, db: &Store) -> Result<()> {
        let c = self.0;
        if c.path.parent() != Some(&db.meeting_dir()?) {
            return Err(INVALID.into());
        }
        let name = c.path.file_name().and_then(|s| s.to_str()).ok_or(INVALID)?;
        let tx = db.db.unchecked_transaction().map_err(db_error)?;
        c.open()?;
        if tx.execute("DELETE FROM native_webm_checks WHERE job=? AND bytes=? AND digest=? AND identity=?",
            params![c.id,c.bytes,c.digest,c.identity]).map_err(db_error)?!=1||
            tx.execute("UPDATE native_jobs SET archive_only=0,detail=? WHERE id=? AND file=? AND detail=?
                AND archive_only=1 AND kind='Import' AND state='done'",
                params![SUCCESS,c.id,name,WAITING]).map_err(db_error)?!=1 {
            return Err(INVALID.into())
        }
        tx.commit().map_err(db_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_requires_original_sealed_identity_and_never_promotes_missing_or_bad_media() {
        for change in 0..4 {
            let tmp = crate::store::private_test_dir();
            let db = Store::open(tmp.path()).unwrap();
            let dir = db.meeting_dir().unwrap();
            let mut file = Recording::new(&dir).unwrap();
            let bytes = [&b"\x1a\x45\xdf\xa3"[..], &[0; 96]].concat();
            file.append(0, &bytes).unwrap();
            file.journal(&db, false).unwrap();
            let job = db.jobs(true, 1).unwrap().remove(0);
            assert!(Check::load(&db, job.id).is_err());
            let path = job.existing(&dir).unwrap();
            file.checkpoint(&db).unwrap();
            drop(file);
            let check = Check::load(&db, job.id).unwrap();
            match change {
                0 => std::fs::remove_file(path).unwrap(),
                1 => {
                    std::fs::rename(&path, dir.join("old")).unwrap();
                    std::fs::write(&path, bytes).unwrap();
                    #[cfg(unix)]
                    std::fs::set_permissions(
                        path,
                        std::os::unix::fs::PermissionsExt::from_mode(0o600),
                    )
                    .unwrap();
                }
                2 => std::fs::hard_link(path, dir.join("link")).unwrap(),
                _ => {}
            }
            assert!(check.verify(&AtomicBool::new(false)).is_err());
            assert!(db.job(job.id).unwrap().archive_only());
        }
    }

    #[test]
    #[ignore = "requires CMSPARK_SYNTHETIC_LONG_WEBM pointing to generated WebM"]
    fn long_webm_reopens_after_cancel_and_requires_a_fresh_full_pass() {
        use std::io::Read;
        let tmp = crate::store::private_test_dir();
        let db = Store::open(tmp.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let mut file = Recording::new(&dir).unwrap();
        let mut input =
            File::open(std::env::var_os("CMSPARK_SYNTHETIC_LONG_WEBM").unwrap()).unwrap();
        let mut chunk = vec![0u8; 1024 * 1024];
        loop {
            let n = input.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            file.append(file.bytes(), &chunk[..n]).unwrap();
            file.journal(&db, false).unwrap();
        }
        let key = file.checkpoint(&db).unwrap();
        let bytes = file.bytes();
        let id = key.id;
        drop(file);
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(50));
                cancel.store(true, Ordering::Release);
            });
            assert!(key.verify(&cancel).is_err());
        });
        assert!(db.job(id).unwrap().archive_only());
        drop(db);
        let db = Store::open(tmp.path()).unwrap();
        let time = std::time::Instant::now();
        let check = Check::load(&db, id).unwrap();
        let ready = check.verify(&AtomicBool::new(false)).unwrap();
        assert!(db.job(id).unwrap().archive_only());
        ready.publish(&db).unwrap();
        assert!(Check::load(&db, id).is_err());
        assert!(db.job(id).unwrap().can_transcribe());
        assert_eq!(db.jobs(true, 5).unwrap().len(), 1);
        eprintln!("reverified {bytes} bytes in {:?}", time.elapsed());
    }
}
