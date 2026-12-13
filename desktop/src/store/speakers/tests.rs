use super::*;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::{f32::consts::TAU, fs};

pub(crate) fn waveform(freqs: &[f32]) -> Vec<u8> {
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
        Self::with_audio(&[145., 265., 145., 265.])
    }
    fn with_audio(freqs: &[f32]) -> Self {
        let temp = crate::store::private_test_dir();
        let db = Store::open(temp.path()).unwrap();
        let directory = db.meeting_dir().unwrap();
        let add = |kind, parent, ext, bytes: &[u8]| {
            let job = db.start_job(kind, parent, ext).unwrap();
            synthetic_file(job.path(&directory).unwrap(), bytes);
            assert!(db.finish_job(job.id, "done", "文件已保存").unwrap());
            db.job(job.id).unwrap()
        };
        let media = add(Kind::Import, None, "wav", &waveform(freqs));
        let original = (0..freqs.len())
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
fn replay_preserves_the_exact_parent_interval_with_no_visible_cache_or_source_mutation() {
    let f = Fixture::new();
    let doc = f.open();
    let raw = f.worker.load(f.media.id, &f.stop).unwrap();
    let dir = f.db.meeting_dir().unwrap();
    let original = fs::read(f.path(&f.media)).unwrap();
    let count = || fs::read_dir(&dir).unwrap().count();
    let before = count();
    let track = f.worker.replay(&raw, 0, &f.stop).unwrap();
    let segment = f.worker.replay(&doc, 1, &f.stop).unwrap();
    assert_eq!(track.frames, 4 * 16_000);
    assert_eq!(segment.frames, 16_000);
    assert!(segment.peaks.iter().all(|peak| *peak > 2000));
    #[cfg(unix)]
    assert_eq!(count(), before);
    #[cfg(windows)]
    for entry in fs::read_dir(&dir).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e == "play") {
            assert!(File::open(entry.path()).is_err());
        }
    }
    let mut selected = vec![0; 32000];
    segment.read(0, &mut selected).unwrap();
    let mut expected = vec![0; 32000];
    track.read(16_000, &mut expected).unwrap();
    assert_eq!(selected, expected);
    assert!(selected.iter().any(|n| *n != 0));
    track.read(0, &mut expected).unwrap();
    assert!(selected != expected);
    assert!(segment.read(1, &mut selected).is_err());
    assert!(segment.read(0, &mut [0]).is_err());
    drop((segment, track));
    assert_eq!(count(), before);
    assert_eq!(fs::read(f.path(&f.media)).unwrap(), original);
}

#[test]
fn replay_refuses_an_unlinked_range_new_revision_partial_file_or_stop() {
    let f = Fixture::new();
    let mut doc = f.open();
    assert!(f.worker.replay(&doc, 99, &f.stop).is_err());
    assert!(f.worker.replay(&doc, 0, &AtomicBool::new(true)).is_err());
    doc.rows[0].stamp = "[00:00:03.000–00:00:05.000]".into();
    assert!(f.worker.replay(&doc, 0, &f.stop).is_err());
    doc.rows[0].stamp = "[无时标]".into();
    assert!(!doc.can_play(0));
    let notes = f.worker.load(f.notes.id, &f.stop).unwrap();
    assert!(f.worker.replay(&notes, 0, &f.stop).is_err());
    let media = f.worker.load(f.media.id, &f.stop).unwrap();
    f.db.db
        .execute(
            "UPDATE native_jobs SET archive_only=1 WHERE id=?",
            [f.media.id],
        )
        .unwrap();
    assert!(f.worker.replay(&media, 0, &f.stop).is_err());
    assert!(f.worker.replay(&doc, 1, &f.stop).is_err());
    f.db.db
        .execute(
            "UPDATE native_jobs SET archive_only=0 WHERE id=?",
            [f.media.id],
        )
        .unwrap();
    let path = f.path(&f.media);
    fs::rename(&path, path.with_extension("original")).unwrap();
    synthetic_file(path, waveform(&[145., 265., 145., 265.]));
    assert!(f.worker.replay(&doc, 1, &f.stop).is_err());
    assert!(f.worker.replay(&media, 0, &f.stop).is_err());
}

#[test]
fn related_files_cannot_promote_an_archive_only_transcript_to_a_new_review() {
    let f = Fixture::new();
    let current = f.open();
    f.db.db
        .execute(
            "UPDATE native_jobs SET archive_only=1 WHERE id=?",
            [f.transcript.id],
        )
        .unwrap();
    let media = f.worker.load(f.media.id, &f.stop).unwrap();
    assert!(!media.related.iter().any(|j| j.id == f.transcript.id));
    assert!(f.worker.load(f.transcript.id, &f.stop).is_err());
    assert!(f.worker.save(&current, &f.stop).is_err());
    assert!(f.worker.replay(&current, 0, &f.stop).is_err());
    assert_eq!(f.db.jobs(true, 10).unwrap().len(), 3);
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
    let mut automatic = f.open();
    assert_eq!(f.worker.group(&mut automatic, 0, &f.stop).unwrap(), 4);
    assert_eq!(f.worker.group(&mut doc, 2, &f.stop).unwrap(), 4);
    assert!(
        doc.rows
            .iter()
            .zip(&automatic.rows)
            .all(|(a, b)| a.speaker == b.speaker)
    );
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
fn cached_grouping_can_change_k_without_serializing_features_or_overwriting_confirmations() {
    let f = Fixture::with_audio(&[145., 220., 315., 145., 220., 315.]);
    let media = fs::read(f.path(&f.media)).unwrap();
    let untouched = || fs::read_dir(f.db.meeting_dir().unwrap()).unwrap().count();
    let initial_files = untouched();
    let mut doc = f.open();
    let distinct = |doc: &Document| {
        doc.rows
            .iter()
            .map(|row| &row.speaker)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    };
    assert!(!doc.cached_analysis());
    assert_eq!(f.worker.group(&mut doc, 3, &f.stop).unwrap(), 6);
    assert!(doc.cached_analysis() && !doc.reused_analysis());
    assert_eq!(distinct(&doc), 3);
    let first = doc.rows.clone();
    assert_eq!(f.worker.group(&mut doc, 2, &f.stop).unwrap(), 6);
    assert!(doc.reused_analysis());
    assert_eq!(distinct(&doc), 2);
    assert_eq!(f.worker.group(&mut doc, 3, &f.stop).unwrap(), 6);
    assert!(doc.reused_analysis() && doc.rows == first);
    // A manual verification and a manual bulk clear both take precedence.
    doc.edit(0, "发言人1", "手动核对", false).unwrap();
    doc.edit(1, "", "标记不清", true).unwrap();
    assert_eq!(f.worker.group(&mut doc, 3, &f.stop).unwrap(), 3);
    assert!(doc.reused_analysis());
    assert_eq!(doc.rows[0].speaker, "发言人1");
    assert!(doc.rows[1].speaker.is_empty() && doc.rows[4].speaker.is_empty());
    assert!(doc.rows[0].verified && doc.rows[1].verified && !doc.rows[4].verified);
    assert!(doc.rows.iter().all(|row| row.speaker != "发言人 1"));
    assert!(doc.discard_suggestions());
    assert!(!doc.cached_analysis() && !doc.has_suggestions());
    assert_eq!(doc.rows[0].content, "手动核对");
    assert!(doc.rows[1..].iter().all(|row| row.speaker.is_empty()));
    assert_eq!(untouched(), initial_files);
    assert_eq!(fs::read(f.path(&f.media)).unwrap(), media);
    assert_eq!(
        fs::read_to_string(f.path(&f.transcript)).unwrap(),
        f.original
    );
    let new = f.open();
    assert!(!new.cached_analysis() && !new.has_suggestions());
    assert!(new.rows.iter().all(|row| row.speaker.is_empty()));
}

#[test]
fn cancelled_invalid_or_stale_regroup_never_replaces_previous_suggestions() {
    let f = Fixture::new();
    let mut doc = f.open();
    let original = doc.rows.clone();
    f.worker.group(&mut doc, 0, &f.stop).unwrap();
    let suggestions = doc.rows.clone();
    assert!(doc.has_suggestions() && suggestions != original);
    assert!(f.worker.group(&mut doc, 2, &AtomicBool::new(true)).is_err());
    assert!(f.worker.group(&mut doc, 6, &f.stop).is_err());
    assert!(doc.rows == suggestions);
    doc.rows[0].stamp = "[00:00:00.100–00:00:01.000]".into();
    assert_eq!(f.worker.group(&mut doc, 2, &f.stop).unwrap_err(), CHANGED);
    doc.rows[0].stamp.clone_from(&suggestions[0].stamp);
    fs::write(f.path(&f.media), waveform(&[145., 145., 265., 265.])).unwrap();
    // Simulate filesystems reusing a timestamp for a same-size rewrite.
    doc.audio_version = f.open().audio_version;
    assert_eq!(f.worker.group(&mut doc, 2, &f.stop).unwrap_err(), CHANGED);
    assert!(doc.rows == suggestions);
    assert!(!doc.discard_suggestions());
    assert!(!doc.cached_analysis() && doc.rows == original);
}

#[test]
fn model_grouping_never_falls_back_to_an_existing_acoustic_cache() {
    let f = Fixture::new();
    let mut doc = f.open();
    let path = f.temp.path().canonicalize().unwrap().join("speaker.onnx");
    fs::write(&path, b"wrong model").unwrap();
    f.worker.group(&mut doc, 2, &f.stop).unwrap();
    let before = doc.rows.clone();
    let run = |doc: &mut Document| f.worker.group_using(doc, 2, Some(&path), &f.stop);
    assert!(run(&mut doc).unwrap_err().contains("登记"));
    f.db.set(
        "native.speaker.catalog.1",
        &serde_json::to_string(&path).unwrap(),
    )
    .unwrap();
    assert!(run(&mut doc).unwrap_err().contains("无法校验"));
    assert!(doc.cached_analysis() && doc.rows == before);
    assert!(
        f.worker
            .group_using(&mut doc, 2, Some(&path), &AtomicBool::new(true))
            .is_err()
    );
    assert!(doc.rows == before);
    doc.rows[3].stamp = "[00:00:03.000–00:01:03.001]".into();
    assert!(run(&mut doc).unwrap_err().contains("最长"));
    doc.rows[3].stamp = "[00:00:02.999–00:00:04.000]".into();
    assert!(run(&mut doc).unwrap_err().contains("重叠"));
    doc.rows[3].stamp.clone_from(&before[3].stamp);
    doc.rows[2].verified = true;
    doc.rows[3].verified = true;
    doc.rows[1].verified = true;
    assert!(run(&mut doc).unwrap_err().contains("未署名"));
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
    #[cfg(unix)]
    {
        symlink(f.path(&f.transcript), &path).unwrap();
        assert!(f.worker.load(reviewed, &f.stop).is_err());
        fs::remove_file(&path).unwrap();
    }
    fs::hard_link(f.path(&f.transcript), &path).unwrap();
    assert!(f.worker.load(reviewed, &f.stop).is_err());
}

#[test]
#[cfg(unix)]
fn text_changed_in_the_same_timestamp_is_rejected_while_work_is_pending() {
    let f = Fixture::new();
    let mut source = Source::open(&f.db, &f.transcript).unwrap();
    let original = source.read_text().unwrap();
    let altered = original.replace("原文", "篡改");
    assert_ne!(altered, original);
    assert_eq!(altered.len(), original.len());
    fs::write(f.path(&f.transcript), altered).unwrap();
    // Explicitly model the identical timestamp that coarse filesystems
    // return on two updates within the same tick.
    source.before.identity = version(&source.file).unwrap();
    assert_eq!(source.check().err().as_deref(), Some(CHANGED));
}

#[test]
fn source_changed_while_waiting_for_a_write_lock_never_gets_a_new_review() {
    use std::time::{Duration, Instant};
    for classify_only in [false, true] {
        let f = Fixture::new();
        let dir = f.db.meeting_dir().unwrap();
        let path = f.transcript.existing(&dir).unwrap();
        let doc = f.worker.load(f.transcript.id, &f.stop).unwrap();
        let stop = &f.stop;
        let archive = f.worker;
        f.db.db.execute_batch("BEGIN IMMEDIATE").unwrap();
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || archive.save(&doc, stop));
            let start = Instant::now();
            while !fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .any(|e| e.path().extension().is_some_and(|ext| ext == "part"))
            {
                assert!(start.elapsed() < Duration::from_secs(3));
                std::thread::sleep(Duration::from_millis(5));
            }
            #[cfg(windows)]
            if !classify_only {
                assert!(fs::write(&path, "must be denied while source is held").is_err());
            }
            if classify_only || cfg!(windows) {
                f.db.db
                    .execute(
                        "UPDATE native_jobs SET archive_only=1 WHERE id=?",
                        [f.transcript.id],
                    )
                    .unwrap();
                f.db.db.execute_batch("COMMIT").unwrap();
            } else {
                fs::write(&path, "changed by a different operation").unwrap();
                f.db.db.execute_batch("ROLLBACK").unwrap();
            }
            assert_eq!(worker.join().unwrap().err().as_deref(), Some(CHANGED));
        });
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            if classify_only || cfg!(windows) {
                f.original.as_str()
            } else {
                "changed by a different operation"
            }
        );
        assert_eq!(f.db.jobs(true, 10).unwrap().len(), 3);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
    }
}

#[test]
fn media_substituted_after_open_cannot_be_exported_or_used_for_speaker_grouping() {
    let f = Fixture::new();
    let mut transcript = f.open();
    let recording = f.worker.load(f.media.id, &f.stop).unwrap();
    let original = f.path(&f.media);
    fs::rename(&original, original.with_extension("old")).unwrap();
    synthetic_file(&original, waveform(&[125., 285., 125., 285.]));
    let out = f.temp.path().join("export.wav");
    assert_eq!(
        f.worker.export(&recording, &out, &f.stop).err().as_deref(),
        Some(CHANGED)
    );
    assert!(!out.exists());
    assert_eq!(
        f.worker.group(&mut transcript, 2, &f.stop).err().as_deref(),
        Some(CHANGED)
    );
    assert!(transcript.rows.iter().all(|row| row.speaker.is_empty()));
}

#[cfg(unix)]
#[test]
fn export_refuses_a_redirected_ancestor_and_never_creates_a_file_there() {
    let f = Fixture::new();
    let doc = f.open();
    let base = f.temp.path().canonicalize().unwrap();
    let target = base.join("unselected");
    fs::create_dir_all(target.join("sub")).unwrap();
    symlink(&target, base.join("alias")).unwrap();
    let out = base.join("alias/sub/copy.txt");
    assert!(f.worker.export(&doc, &out, &f.stop).is_err());
    assert!(fs::read_dir(target.join("sub")).unwrap().next().is_none());
}

#[test]
fn audit_deleting_only_the_source_preserves_the_review_and_clears_its_link() {
    let f = Fixture::new();
    let doc = f.open();
    let reviewed = f.worker.save(&doc, &f.stop).unwrap();
    // Simulate database maintenance. No public command removes recordings.
    f.db.db
        .execute("DELETE FROM native_jobs WHERE id=?", [f.notes.id])
        .unwrap();
    f.db.db
        .execute("DELETE FROM native_jobs WHERE id=?", [f.transcript.id])
        .unwrap();
    let reloaded = f.worker.load(reviewed, &f.stop).unwrap();
    assert_eq!(reloaded.previous, None);
    assert_eq!(reloaded.rows.len(), 4);
}

#[test]
fn earlier_review_schema_preserves_existing_edits_during_foreign_key_upgrade() {
    let f = Fixture::new();
    let doc = f.open();
    let previous =
        f.db.start_job(Kind::Transcribe, Some(f.media.id), "txt")
            .unwrap();
    synthetic_file(
        previous.path(&f.db.meeting_dir().unwrap()).unwrap(),
        &f.original,
    );
    f.db.finish_job(previous.id, "done", "旧版复核稿").unwrap();
    f.db.db
        .execute_batch(
            "CREATE TABLE speaker_reviews(
        job INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
        previous INTEGER REFERENCES native_jobs(id), digest TEXT NOT NULL, labels TEXT NOT NULL);",
        )
        .unwrap();
    let labels =
        serde_json::to_string(&[("", true), ("", false), ("", false), ("", false)]).unwrap();
    f.db.db
        .execute(
            "INSERT INTO speaker_reviews(job,previous,digest,labels) VALUES (?,?,?,?)",
            params![previous.id, f.transcript.id, signature(&f.original), labels],
        )
        .unwrap();
    f.worker.save(&doc, &f.stop).unwrap();
    let old = f.worker.load(previous.id, &f.stop).unwrap();
    assert_eq!(old.previous, Some(f.transcript.id));
    assert!(old.rows[0].verified);
    f.db.db
        .execute("DELETE FROM native_jobs WHERE id=?", [f.notes.id])
        .unwrap();
    f.db.db
        .execute("DELETE FROM native_jobs WHERE id=?", [f.transcript.id])
        .unwrap();
    let updated = f.worker.load(previous.id, &f.stop).unwrap();
    assert_eq!(updated.previous, None);
    assert!(updated.rows[0].verified);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "CMSPARK_SYNTHETIC_48K_AAC is a four-second synthetic AAC at 48 kHz, alternating 145/265 Hz every second"]
fn resampled_aac_reaches_the_acoustic_analyzer_in_contiguous_windows() {
    let path = PathBuf::from(std::env::var_os("CMSPARK_SYNTHETIC_48K_AAC").unwrap());
    let f = Fixture::new();
    let doc = f.open();
    let mut windows = vec![];
    crate::transcription::decode(&path, &f.stop, |at, pcm| {
        windows.push((at, pcm.len()));
        Ok(())
    })
    .unwrap();
    eprintln!("Decoded intervals in 16 kHz samples: {windows:?}");
    assert_eq!(windows.len(), 1);
    assert!(windows[0].1 >= 63_900);
    let spans = acoustic::spans(&doc.rows, 2).unwrap();
    let data = acoustic::measure(&path, &spans, &f.stop).unwrap();
    assert_eq!(data.labels(2, &f.stop).unwrap(), [1, 2, 1, 2]);
}

#[test]
fn real_truncation_is_not_treated_as_submillisecond_decoder_rounding() {
    let f = Fixture::new();
    let mut doc = f.open();
    doc.rows[3].stamp = "[00:00:03.000–00:00:04.001]".into();
    assert!(f.worker.replay(&doc, 3, &f.stop).is_err());
    assert!(f.worker.group(&mut doc, 2, &f.stop).is_err());
    assert!(doc.rows.iter().all(|row| row.speaker.is_empty()));
}

#[test]
fn knowledge_publishes_only_the_selected_version_and_deduplicates_competing_tickets() {
    use serde_json::json;
    use std::sync::Arc;
    let f = Fixture::new();
    let count = || {
        f.db.host_resources(&json!({"type":"knowledge.list"}))
            .unwrap()
            .response["docs"]
            .as_array()
            .unwrap()
            .len()
    };
    let doc = Arc::new(f.open());
    let prepare = || f.worker.preview_knowledge(doc.clone(), &f.stop);
    let first = prepare().unwrap();
    let late = prepare().unwrap();
    assert_eq!(count(), 0);
    assert!(!first.description.contains("第0段"));
    f.worker.publish_knowledge(first, &f.stop).unwrap();
    assert!(prepare().is_err());
    assert!(f.worker.publish_knowledge(late, &f.stop).is_err());
    assert_eq!(count(), 1);
    let list =
        f.db.host_resources(&json!({"type":"knowledge.list"}))
            .unwrap();
    let id = &list.response["docs"][0]["id"];
    let doc =
        f.db.host_resources(&json!({"type":"knowledge.get","id":id}))
            .unwrap();
    assert_eq!(
        doc.response["doc"]["body"].as_str().unwrap().trim(),
        f.original.trim()
    );
    assert!(!doc.response.to_string().contains("# 纪要"));
    let notes = f.worker.load(f.notes.id, &f.stop).unwrap();
    let separate = f
        .worker
        .preview_knowledge(Arc::new(notes), &f.stop)
        .unwrap();
    f.worker.publish_knowledge(separate, &f.stop).unwrap();
    assert_eq!(count(), 2);
}

#[test]
fn knowledge_refuses_unsaved_replaced_cancelled_sensitive_and_audio_sources() {
    use std::sync::Arc;
    let f = Fixture::new();
    let audio = f.worker.load(f.media.id, &f.stop).unwrap();
    assert!(
        f.worker
            .preview_knowledge(Arc::new(audio), &f.stop)
            .is_err()
    );
    let mut draft = f.open();
    draft.edit(0, "甲", "未保存修改", false).unwrap();
    assert!(
        f.worker
            .preview_knowledge(Arc::new(draft), &f.stop)
            .is_err()
    );
    let cancelled = f
        .worker
        .preview_knowledge(Arc::new(f.open()), &f.stop)
        .unwrap();
    assert!(
        f.worker
            .publish_knowledge(cancelled, &AtomicBool::new(true))
            .is_err()
    );
    let stale = f
        .worker
        .preview_knowledge(Arc::new(f.open()), &f.stop)
        .unwrap();
    fs::write(
        f.path(&f.transcript),
        "[00:00:00.000–00:00:01.000] Authorization: Bearer abcdefghijklmnop",
    )
    .unwrap();
    assert!(f.worker.publish_knowledge(stale, &f.stop).is_err());
    assert!(
        f.worker
            .preview_knowledge(Arc::new(f.open()), &f.stop)
            .is_err()
    );
    let count: i64 =
        f.db.db
            .query_row("SELECT count(*) FROM panel_documents", [], |r| r.get(0))
            .unwrap();
    assert_eq!(count, 0);
}
