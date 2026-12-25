//! Panel edits and desktop review use the same revision edges and labels.
//! The worker stages a new file. Only its authorized host can publish it.
use super::*;
use crate::store::review_labels::{ReviewLabels, row_stamp};
use serde_json::Value;

pub(crate) struct Revision {
    file: Arc<Archive>,
    labels: ReviewLabels,
}

impl Revision {
    pub(crate) fn stage(dir: &Path, lines: &[Value]) -> Result<Self> {
        let mut output = String::new();
        let mut labels = Vec::new();
        for (i, row) in lines.iter().enumerate() {
            let speaker = row["speaker"].as_str().unwrap_or("");
            let stamp = row_stamp(row["t0"].as_f64(), row["t1"].as_f64(), i)?;
            let text = row["text"].as_str().ok_or(FAILED)?;
            for part in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
                if labels.len() >= 20_000 {
                    return Err(FAILED.into());
                }
                output.push('[');
                output.push_str(&stamp);
                output.push_str("] ");
                if !speaker.is_empty() {
                    output.push_str(speaker);
                    output.push('：');
                }
                output.push_str(part);
                output.push('\n');
                if output.len() as u64 > MAX_TEXT {
                    return Err(FAILED.into());
                }
                labels.push((speaker.to_owned(), false));
            }
        }
        Ok(Self {
            labels: ReviewLabels::new(&output, &labels)?,
            file: Writer::stage(dir, Kind::Transcribe, &output)?,
        })
    }

    pub(crate) fn publish(self, db: &Store, source: Option<&Archive>) -> Result<Arc<Archive>> {
        self.file.publish_record(
            db,
            Kind::Transcribe,
            source,
            "Chrome 扩展 · 已保存校订稿",
            Some(&self.labels),
            None,
        )?;
        Ok(self.file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::private_test_dir;
    use serde_json::json;

    #[test]
    fn reviewed_copy_preserves_the_recording_original_and_label_lineage() {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let clip = media::Recording::wave(&dir, None, 0, &[0.; 16]).unwrap();
        clip.journal(&db, false).unwrap();
        clip.journal(&db, true).unwrap();
        let source =
            Writer::stage(&dir, Kind::Transcribe, "[00:00:00.000–00:00:00.001] a\n").unwrap();
        source.commit(&db, false).unwrap();
        clip.link(&db, &source).unwrap();
        let stage = || {
            Revision::stage(
                &dir,
                &[json!({"t0":0.,"t1":0.001,"text":"corrected","speaker":"甲"})],
            )
            .unwrap()
        };
        assert!(stage().publish(&db, Some(&source)).is_err());
        source.commit(&db, true).unwrap();
        let updated = stage().publish(&db, Some(&source)).unwrap();
        let list = db.jobs(true, 10).unwrap();
        assert_eq!(list.len(), 3);
        let (edit, original, media) = (&list[0], &list[1], &list[2]);
        assert!(edit.shareable_text() && original.shareable_text());
        assert_eq!(edit.parent, Some(media.id));
        assert_eq!(original.parent, Some(media.id));
        let prev: u64 = db
            .db
            .query_row(
                "SELECT previous FROM speaker_reviews WHERE job=?",
                [edit.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(prev, original.id);
        // Abort exactly between registering the next job and its speaker
        // labels. Neither an orphan file nor a phantom receipt can remain.
        db.db.execute_batch("CREATE TRIGGER fail_labels BEFORE INSERT ON speaker_reviews BEGIN SELECT RAISE(ABORT,'synthetic');END;").unwrap();
        assert!(stage().publish(&db, Some(&updated)).is_err());
        assert_eq!(db.jobs(true, 10).unwrap().len(), 3);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        drop((updated, clip, source));
        let (_, body, _) = shared::Selection::load(&db, edit.id).unwrap();
        assert_eq!(body, "[00:00:00.000–00:00:00.001] 甲：corrected\n");
        let (_, raw, _) = shared::Selection::load(&db, original.id).unwrap();
        assert_eq!(raw, "[00:00:00.000–00:00:00.001] a\n");
        #[cfg(target_os = "macos")]
        {
            let review = db
                .archive_handle()
                .unwrap()
                .load(edit.id, &AtomicBool::new(false))
                .unwrap();
            assert_eq!(review.previous, Some(original.id));
            assert_eq!(review.rows[0].speaker, "甲");
            assert!(!review.rows[0].verified);
            assert_eq!(review.rows[0].content, "corrected");
        }
    }
}
