use super::*;
use std::{f32::consts::TAU, os::unix::fs::symlink};

fn waveform(freqs: &[f32]) -> Vec<u8> {
    let size = (freqs.len() * 16_000 * 2) as u32;
    let mut head=*b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\0\0\0\0";
    head[4..8].copy_from_slice(&(size + 36).to_le_bytes());
    head[40..44].copy_from_slice(&size.to_le_bytes());
    let mut data = head.to_vec();
    for &freq in freqs {
        for i in 0..16_000 {
            let phase = TAU * freq * (i as f32 / 16_000.);
            let value = (6000. * phase.sin() + 1400. * (phase * 2.).sin()) as i16;
            data.extend(value.to_le_bytes());
        }
    }
    data
}

struct Fixture {
    db: Store,
    worker: Archive,
    media: Job,
    transcript: Job,
    notes: Job,
    original: String,
    stop: AtomicBool,
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let db = Store::open(temp.path()).unwrap();
        let directory = db.meeting_dir().unwrap();
        let add = |kind, parent, ext, bytes: &[u8]| {
            let job = db.start_job(kind, parent, ext).unwrap();
            fs::write(job.path(&directory).unwrap(), bytes).unwrap();
            assert!(db.finish_job(job.id, "done", "文件已保存").unwrap());
            db.job(job.id).unwrap()
        };
        let media = add(
            Kind::Import,
            None,
            "wav",
            &waveform(&[145., 265., 145., 265.]),
        );
        let original = (0..4)
            .map(|i| format!("[00:00:0{i}.000–00:00:0{}.000] 原文：第{i}段\n", i + 1))
            .collect::<String>();
        let transcript = add(Kind::Transcribe, Some(media.id), "txt", original.as_bytes());
        let notes = add(
            Kind::Minutes,
            Some(transcript.id),
            "md",
            "# 纪要".as_bytes(),
        );
        let worker = db.archive_handle().unwrap();
        Self {
            db,
            worker,
            media,
            transcript,
            notes,
            stop: AtomicBool::new(false),
            temp,
            original,
        }
    }
    fn open(&self) -> Document {
        self.worker.load(self.transcript.id, &self.stop).unwrap()
    }
    fn path(&self, job: &Job) -> PathBuf {
        job.existing(&self.db.meeting_dir().unwrap()).unwrap()
    }
}

#[test]
fn reviewed_transcript_is_a_new_version_and_old_notes_keep_their_source() {
    let f = Fixture::new();
    let mut doc = f.open();
    assert_eq!(doc.audio, Some(f.media.id));
    assert_eq!(doc.related.len(), 2);
    assert_eq!(doc.rows[0].speaker, "");
    assert_eq!(doc.rows[0].content, "原文：第0段");
    doc.edit(0, "A", "校正第一段", false).unwrap();
    doc.edit(2, "A", "校正第三段", false).unwrap();
    doc.edit(0, "研发", "校正第一段", true).unwrap();
    assert!(doc.rows[0].verified && !doc.rows[2].verified);
    let id = f.worker.save(&doc, &f.stop).unwrap();
    let copy = f.worker.load(id, &f.stop).unwrap();
    assert_eq!(copy.previous, Some(f.transcript.id));
    assert_eq!(copy.rows[2].speaker, "研发");
    assert_eq!(copy.rows[0].stamp, "[00:00:00.000–00:00:01.000]");
    assert!(
        copy.related
            .iter()
            .any(|job| job.id == f.notes.id && job.parent == Some(f.transcript.id))
    );
    assert_eq!(
        fs::read_to_string(f.path(&f.transcript)).unwrap(),
        f.original
    );
    let notes = f.worker.load(f.notes.id, &f.stop).unwrap();
    assert_eq!(notes.notes, "# 纪要");
    assert!(notes.related.iter().any(|job| job.id == id));
    let next = f.db.start_job(Kind::Minutes, Some(id), "md").unwrap();
    assert_eq!(next.parent, Some(id));
}

#[test]
fn local_grouping_measures_timed_pcm_instead_of_guessing_from_lines() {
    let f = Fixture::new();
    let mut doc = f.open();
    assert_eq!(f.worker.group(&mut doc, 2, &f.stop).unwrap(), 4);
    assert_eq!(doc.rows[0].speaker, doc.rows[2].speaker);
    assert_ne!(doc.rows[0].speaker, doc.rows[1].speaker);
    assert!(doc.rows.iter().all(|r| !r.verified));
    fs::write(f.path(&f.media), waveform(&[145., 145., 265., 265.])).unwrap();
    let mut changed = f.open();
    changed.edit(3, "主持人", "已核对", false).unwrap();
    assert_eq!(f.worker.group(&mut changed, 2, &f.stop).unwrap(), 3);
    assert_eq!(changed.rows[0].speaker, changed.rows[1].speaker);
    assert_ne!(changed.rows[0].speaker, changed.rows[2].speaker);
    assert_eq!(changed.rows[3].speaker, "主持人");
    assert!(changed.rows[3].verified);
}

#[test]
fn no_acoustic_labels_for_silence_identical_sound_or_missing_timestamps() {
    let f = Fixture::new();
    for freq in [0., 145.] {
        fs::write(f.path(&f.media), waveform(&[freq; 4])).unwrap();
        let mut doc = f.open();
        assert!(f.worker.group(&mut doc, 2, &f.stop).is_err());
        assert!(doc.rows.iter().all(|row| row.speaker.is_empty()));
    }
    let mut doc = f.open();
    doc.rows[0].stamp = "[原文第 1 行]".into();
    assert!(f.worker.group(&mut doc, 2, &f.stop).is_err());
    assert!(doc.edit(0, "匿名\n越界", "错误", false).is_err());
    assert!(doc.edit(usize::MAX, "", "无效", false).is_err());
    assert!(doc.edit(1, "新名字", "内容", true).is_err());
}

#[test]
fn exports_never_clobber_and_cancelled_or_changed_sources_cannot_publish() {
    let f = Fixture::new();
    let doc = f.open();
    let path = f.temp.path().join("copy.txt");
    f.worker.export(&doc, &path, &f.stop).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), f.original);
    fs::write(&path, "已有内容").unwrap();
    assert!(f.worker.export(&doc, &path, &f.stop).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "已有内容");
    let media = f.worker.load(f.media.id, &f.stop).unwrap();
    let wav = f.temp.path().join("media.wav");
    f.worker.export(&media, &wav, &f.stop).unwrap();
    assert_eq!(fs::read(wav).unwrap(), fs::read(f.path(&f.media)).unwrap());
    let new_path = f.temp.path().join("cancelled.txt");
    f.stop.store(true, Ordering::Release);
    assert!(f.worker.export(&doc, &new_path, &f.stop).is_err());
    assert!(f.worker.save(&doc, &f.stop).is_err());
    f.stop.store(false, Ordering::Release);
    fs::write(f.path(&f.transcript), "已修改").unwrap();
    assert!(f.worker.save(&doc, &f.stop).is_err());
    assert!(f.worker.export(&doc, &new_path, &f.stop).is_err());
    assert!(!new_path.exists());
    assert_eq!(f.db.jobs(true, 20).unwrap().len(), 3);
}

#[test]
fn replacing_a_version_invalidates_labels_and_linked_files_are_rejected() {
    let f = Fixture::new();
    let mut doc = f.open();
    doc.edit(1, "乙", "更新", false).unwrap();
    let reviewed = f.worker.save(&doc, &f.stop).unwrap();
    let path = f.path(&f.db.job(reviewed).unwrap());
    fs::write(&path, f.original.as_bytes()).unwrap();
    assert!(f.worker.load(reviewed, &f.stop).is_err());
    fs::remove_file(&path).unwrap();
    symlink(f.path(&f.transcript), &path).unwrap();
    assert!(f.worker.load(reviewed, &f.stop).is_err());
    fs::remove_file(&path).unwrap();
    fs::hard_link(f.path(&f.transcript), &path).unwrap();
    assert!(f.worker.load(reviewed, &f.stop).is_err());
}
