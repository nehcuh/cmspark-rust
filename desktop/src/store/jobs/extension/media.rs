//! A single private recording backs the archived job and the range reader.
//! A caller never supplies a filesystem path or a file name.
mod integrity;
pub(crate) mod seal;
use super::*;
#[cfg(unix)]
use std::os::unix::fs::FileExt;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use crate::library::directory::Stamp;
#[cfg(windows)]
use windows::Positional;

const MAX_BYTES: u64 = 1024 * 1024 * 1024;
pub(crate) const CHUNK: usize = 2 * 1024 * 1024;
pub(crate) const RANGE: usize = 256 * 1024;
const INVALID: &str = "录制归档无效或已更改";

#[cfg(unix)]
#[derive(PartialEq, Eq)]
struct Stamp(i64, i64, i64, i64);

pub(crate) struct Recording {
    blocks: integrity::Blocks,
    writer: Writer,
    hash: ring::digest::Context,
    stamp: Stamp,
    pub(crate) started: i64,
}

#[cfg(windows)]
fn stamp(writer: &Writer) -> Result<Stamp> {
    let value = crate::library::directory::stamp(&writer.file).map_err(|_| INVALID)?;
    if value.size != writer.size || writer.archive.size() != Some(writer.size) {
        return Err(INVALID.into());
    }
    Ok(value)
}
#[cfg(unix)]
fn stamp(writer: &Writer) -> Result<Stamp> {
    let meta = writer.file.metadata().map_err(|_| INVALID)?;
    if writer.archive.size() != Some(writer.size) || meta.len() != writer.size {
        return Err(INVALID.into());
    }
    Ok(Stamp(
        meta.ctime(),
        meta.ctime_nsec(),
        meta.mtime(),
        meta.mtime_nsec(),
    ))
}

impl Recording {
    pub(crate) fn new(dir: &Path) -> Result<Self> {
        let writer = Writer::open(dir, "webm")?;
        Ok(Self {
            blocks: Default::default(),
            hash: ring::digest::Context::new(&ring::digest::SHA256),
            stamp: stamp(&writer)?,
            writer,
            started: Local::now().timestamp_millis(),
        })
    }

    /// Write the accepted mono S16LE sample range and its RIFF checkpoint
    /// on the speech worker. The worker waits for publication before it
    /// can update this descriptor again. Only a sealed file is playable.
    pub(crate) fn wave(
        dir: &Path,
        previous: Option<&Self>,
        start: usize,
        samples: &[f32],
    ) -> Result<Self> {
        start
            .checked_add(samples.len())
            .filter(|n| *n <= 16_000 * 10_800 && !samples.is_empty())
            .ok_or(INVALID)?;
        let (mut writer, started) = if let Some(last) = previous {
            if last.bytes() != 44 + (start as u64) * 2 || !last.is_wave() {
                return Err(INVALID.into());
            }
            last.check()?;
            (
                Writer {
                    archive: last.writer.archive.clone(),
                    size: last.bytes(),
                    file: last.writer.file.try_clone().map_err(|_| INVALID)?,
                },
                last.started,
            )
        } else if start == 0 {
            (Writer::open(dir, "wav")?, Local::now().timestamp_millis())
        } else {
            return Err(INVALID.into());
        };
        let bytes: Vec<u8> = samples
            .iter()
            .flat_map(|s| ((*s * 32768.) as i16).to_le_bytes())
            .collect();
        write_pcm(&mut writer, 16_000, &bytes)?;
        let mut blocks = previous.map(|last| last.blocks.clone()).unwrap_or_default();
        blocks.append(&bytes);
        Ok(Self {
            blocks,
            hash: ring::digest::Context::new(&ring::digest::SHA256),
            stamp: stamp(&writer)?,
            writer,
            started,
        })
    }

    fn is_wave(&self) -> bool {
        self.writer
            .archive
            .path
            .extension()
            .is_some_and(|e| e == "wav")
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.writer.size
    }

    fn check(&self) -> Result<()> {
        if self.stamp != stamp(&self.writer)? {
            return Err(INVALID.into());
        }
        if self.is_wave() {
            let mut header = [0u8; 44];
            self.writer
                .file
                .read_exact_at(&mut header, 0)
                .map_err(|_| INVALID)?;
            if header != crate::transcription::pcm_header_at((self.bytes() - 44) as u32, 16_000) {
                return Err(INVALID.into());
            }
        }
        Ok(())
    }

    pub(crate) fn append(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        if self.is_wave()
            || bytes.is_empty()
            || bytes.len() > CHUNK
            || offset != self.bytes()
            || offset.saturating_add(bytes.len() as u64) > MAX_BYTES
            || (offset == 0 && !bytes.starts_with(b"\x1a\x45\xdf\xa3"))
        {
            return Err(INVALID.into());
        }
        self.check()?;
        let w = &mut self.writer;
        #[cfg(unix)]
        let written = w.file.write_all(bytes);
        #[cfg(windows)]
        let written = w.file.write_all_at(bytes, offset);
        written
            .and_then(|_| w.file.sync_all())
            .map_err(|_| INVALID)?;
        w.size += bytes.len() as u64;
        self.hash.update(bytes);
        self.blocks.append(bytes);
        self.stamp = stamp(w)?;
        Ok(())
    }

    pub(crate) fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>> {
        if length > RANGE || offset.saturating_add(length as u64) > self.bytes() {
            return Err(INVALID.into());
        }
        self.check()?;
        let at = offset as usize;
        let bytes = self.blocks.read(
            &self.writer.file,
            if self.is_wave() { 44 } else { 0 },
            at..at + length,
        )?;
        self.check()?;
        Ok(bytes)
    }

    fn name(&self, db: &Store) -> Result<&str> {
        self.check()?;
        let a = &self.writer.archive;
        if a.path.parent() != Some(&db.meeting_dir()?) || self.bytes() == 0 {
            return Err(INVALID.into());
        }
        a.path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| INVALID.into())
    }

    // The first acknowledged chunk must already be recoverable. A dropped
    // connection, error or cancellation can only leave an archive-only job.
    pub(crate) fn journal(&self, db: &Store, complete: bool) -> Result<()> {
        let name = self.name(db)?;
        let a = &self.writer.archive;
        if !a.published.load(Ordering::Acquire) {
            if complete {
                return Err(INVALID.into());
            }
            db.db
                .execute(
                    "INSERT INTO native_jobs(kind,parent,started,state,file,detail,archive_only)
                VALUES ('Import',NULL,?,'done',?,?,1)",
                    params![
                        self.started / 1000,
                        name,
                        if self.is_wave() {
                            "Chrome 扩展 · 录音片段，未校验完整性"
                        } else {
                            "Chrome 扩展 · 录屏片段，未校验完整性"
                        }
                    ],
                )
                .map_err(db_error)?;
            a.published.store(true, Ordering::Release);
        }
        if complete && (!self.is_wave() || db.db.execute(
            "UPDATE native_jobs SET archive_only=0,detail='Chrome 扩展 · 已保存 WAV 录音' WHERE kind='Import' AND file=? AND state='done' AND archive_only=1",
            [name]).map_err(db_error)?!=1) { return Err(INVALID.into()) }
        Ok(())
    }

    // The recorder and the speech worker can finish in either order.
    pub(crate) fn link(&self, db: &Store, text: &Archive) -> Result<()> {
        let name = self.name(db)?;
        if !text.published.load(Ordering::Acquire)
            || text.size().is_none_or(|s| s == 0)
            || text.path.parent() != self.writer.archive.path.parent()
        {
            return Err(INVALID.into());
        }
        let file = text
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(INVALID)?;
        let parent:i64=db
            .db
            .query_row(
                "UPDATE native_jobs AS t SET parent=m.id,detail=CASE WHEN t.archive_only=1
             THEN 'Chrome 扩展 · 转写片段' ELSE 'Chrome 扩展 · 已保存原稿' END
             FROM native_jobs m WHERE m.kind='Import' AND m.file=? AND m.state='done'
             AND t.kind='Transcribe' AND t.file=? AND t.state='done' AND t.parent IS NULL RETURNING parent",
                params![name, file],|row|row.get(0)
            )
            .map_err(db_error)?;
        text.linked.store(parent, Ordering::Release);
        Ok(())
    }
}

fn write_pcm(writer: &mut Writer, rate: u32, bytes: &[u8]) -> Result<()> {
    let start = writer.size.max(44);
    let end = start.checked_add(bytes.len() as u64).ok_or(INVALID)?;
    if bytes.is_empty()
        || !bytes.len().is_multiple_of(2)
        || !(8_000..=96_000).contains(&rate)
        || end > 44 + u64::from(rate) * 2 * 10_800
    {
        return Err(INVALID.into());
    }
    let header = crate::transcription::pcm_header_at((end - 44) as u32, rate);
    writer
        .file
        .write_all_at(bytes, start)
        .and_then(|_| writer.file.write_all_at(&header, 0))
        .and_then(|_| writer.file.sync_all())
        .map_err(|_| INVALID)?;
    writer.size = end;
    Ok(())
}

/// A desktop recording has a job ID and a unique filename before capture.
/// It shares private handles and RIFF checkpoints with panel recordings but
/// never enters a panel playback lease or creates a second job.
#[cfg(not(target_os = "macos"))]
pub(crate) struct Microphone {
    writer: Writer,
    stamp: Stamp,
}

#[cfg(not(target_os = "macos"))]
impl Microphone {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let stem = path.file_stem().and_then(|s| s.to_str()).ok_or(INVALID)?;
        let id = Uuid::parse_str(stem).map_err(|_| INVALID)?;
        if !path.is_absolute()
            || id.to_string() != stem
            || path.extension().is_none_or(|e| e != "wav")
        {
            return Err(INVALID.into());
        }
        let writer = Writer::create(path.parent().ok_or(INVALID)?, id, "wav")?;
        Ok(Self {
            stamp: stamp(&writer)?,
            writer,
        })
    }

    pub(crate) fn checkpoint(&mut self, rate: u32, bytes: &[u8]) -> Result<()> {
        self.check()?;
        write_pcm(&mut self.writer, rate, bytes)?;
        self.stamp = stamp(&self.writer)?;
        self.writer.archive.published.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn check(&self) -> Result<()> {
        if stamp(&self.writer)? != self.stamp {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_webm_never_seals_and_a_saved_prefix_survives_reopening() {
        let tmp = crate::store::private_test_dir();
        let db = Store::open(tmp.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let mut file = Recording::new(&dir).unwrap();
        assert!(file.append(0, b"not a recording").is_err());
        let bytes = [&b"\x1a\x45\xdf\xa3"[..], &[0u8; 72]].concat();
        assert!(file.append(1, &bytes).is_err());
        assert!(file.append(0, &vec![0; CHUNK + 1]).is_err());
        file.append(0, &bytes).unwrap();
        file.journal(&db, false).unwrap();
        assert!(file.journal(&db, true).is_err());
        let id = db.jobs(true, 1).unwrap()[0].id;
        assert!(seal::Check::load(&db, id).is_err());
        assert!(
            file.checkpoint(&db)
                .unwrap()
                .verify(&AtomicBool::new(false))
                .is_err()
        );
        assert!(file.append(0, &bytes).is_err());
        assert!(file.read(0, RANGE + 1).is_err());
        assert!(file.read(u64::MAX, 1).is_err());
        assert!(file.read(file.bytes(), 0).unwrap().is_empty());
        assert_eq!(file.read(0, bytes.len()).unwrap(), bytes);
        drop(file);
        drop(db);
        let db = Store::open(tmp.path()).unwrap();
        let row = db.jobs(true, 1).unwrap().remove(0);
        assert!(row.saved() && row.archive_only());
        assert_eq!(std::fs::read(row.existing(&dir).unwrap()).unwrap(), bytes);
    }

    #[test]
    fn wave_rebuilds_header_registers_once_and_links_the_original_text() {
        let tmp = crate::store::private_test_dir();
        let db = Store::open(tmp.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let first = Recording::wave(&dir, None, 0, &[-1., 0., 0.5]).unwrap();
        first.journal(&db, false).unwrap();
        let clip = db.jobs(true, 5).unwrap().remove(0);
        assert!(clip.archive_only());
        assert!(Recording::wave(&dir, Some(&first), 0, &[0.25]).is_err());
        let second = Recording::wave(&dir, Some(&first), 3, &[0.25]).unwrap();
        assert!(first.read(44, 2).is_err());
        second.journal(&db, false).unwrap();
        second.journal(&db, true).unwrap();
        assert!(second.journal(&db, true).is_err());
        let transcript = Writer::new(&dir)
            .unwrap()
            .append("[00:00:00.000–00:00:01.000] sample\n")
            .unwrap();
        transcript.commit(&db, false).unwrap();
        second.link(&db, &transcript).unwrap();
        assert!(second.link(&db, &transcript).is_err());
        transcript.commit(&db, true).unwrap();
        let jobs = db.jobs(true, 5).unwrap();
        assert_eq!(jobs.len(), 2);
        assert!(jobs.iter().all(|j| j.saved() && !j.archive_only()));
        assert!(
            jobs.iter()
                .any(|j| j.parent == Some(clip.id) && j.kind == Kind::Transcribe)
        );
        let bytes = second.read(0, 52).unwrap();
        assert_eq!(&bytes[..44], &crate::transcription::pcm_header(8));
        assert_eq!(&bytes[44..], &[0, 128, 0, 0, 0, 64, 0, 32]);
    }

    #[test]
    fn ranges_match_the_uploaded_blocks_even_when_the_filesystem_reuses_a_timestamp() {
        let tmp = crate::store::private_test_dir();
        let db = Store::open(tmp.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let head = Recording::wave(&dir, None, 0, &vec![0.125; 40_000]).unwrap();
        let mut clip = Recording::wave(&dir, Some(&head), 40_000, &vec![0.25; 30_000]).unwrap();
        assert_eq!(clip.read(42, 4).unwrap(), [2, 0, 0, 16]);
        assert_eq!(
            clip.read(44 + 65_536 - 3, 8).unwrap(),
            [16, 0, 16, 0, 16, 0, 16, 0]
        );
        assert_eq!(clip.read(44 + 80_000 - 2, 4).unwrap(), [0, 16, 0, 32]);
        assert_eq!(clip.read(44 + 140_000 - 2, 2).unwrap(), [0, 32]);
        assert_eq!(clip.read(0, 140_044).unwrap().len(), 140_044);
        for at in [44, 44 + 65_536, 44 + 139_999] {
            clip.writer.file.write_all_at(&[1], at).unwrap();
            clip.writer.file.sync_all().unwrap();
            // Simulate a filesystem where the same-size write did not
            // change the recorded mtime/ctime, on every test platform.
            clip.stamp = stamp(&clip.writer).unwrap();
            assert!(clip.read(at, 1).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn playback_pins_the_file_and_refuses_mutation_or_an_unexpected_link() {
        let tmp = crate::store::private_test_dir();
        let db = Store::open(tmp.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        for change in 0..3 {
            let clip = Recording::wave(&dir, None, 0, &[0.; 16]).unwrap();
            let path = &clip.writer.archive.path;
            let other = dir.join(format!("other{change}"));
            match change {
                0 => std::fs::hard_link(path, other).unwrap(),
                1 => {
                    std::fs::rename(path, other).unwrap();
                    std::fs::write(path, [0; 76]).unwrap();
                }
                _ => {
                    std::fs::write(path, [0; 76]).unwrap();
                }
            }
            assert!(clip.read(0, 76).is_err());
            assert!(clip.journal(&db, false).is_err());
        }
        assert!(db.jobs(true, 1).unwrap().is_empty());
    }
}
