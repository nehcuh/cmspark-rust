//! Speaker labels are linked to the exact saved transcript on import and review.
use super::{Result, params};
use ring::digest::{SHA256, digest};

const INVALID: &str = "无法读取转写分段或说话人标记";
const WRITE: &str = "未能保存文件，请检查目录权限和可用空间";

pub(super) fn signature(text: &str) -> String {
    hex::encode(digest(&SHA256, text.as_bytes()))
}

pub(super) struct ReviewLabels {
    digest: String,
    data: String,
}

impl ReviewLabels {
    pub(super) fn new(text: &str, labels: &[(String, bool)]) -> Result<Self> {
        Ok(Self {
            digest: signature(text),
            data: serde_json::to_string(labels).map_err(|_| INVALID)?,
        })
    }
    pub(super) fn prepare(db: &rusqlite::Transaction<'_>) -> Result<()> {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS speaker_reviews(
        job INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
        previous INTEGER REFERENCES native_jobs(id) ON DELETE SET NULL,
        digest TEXT NOT NULL, labels TEXT NOT NULL);",
        )
        .map_err(|_| WRITE)?;
        // Upgrade the initial standalone schema in the same transaction as
        // the new revision. Keep the old references and all user edits intact.
        let action: String = db
            .query_row(
                "SELECT on_delete FROM pragma_foreign_key_list('speaker_reviews')
             WHERE \"from\"='previous' AND \"table\"='native_jobs' AND \"to\"='id'",
                [],
                |r| r.get(0),
            )
            .map_err(|_| WRITE)?;
        match action.as_str() {
            "SET NULL" => Ok(()),
            "NO ACTION" => db.execute_batch(
                "ALTER TABLE speaker_reviews RENAME COLUMN previous TO old_previous;
                 ALTER TABLE speaker_reviews ADD COLUMN previous INTEGER REFERENCES native_jobs(id) ON DELETE SET NULL;
                 UPDATE speaker_reviews SET previous=old_previous;
                 ALTER TABLE speaker_reviews DROP COLUMN old_previous;"
            ).map_err(|_| WRITE.into()),
            _ => Err(WRITE.into()),
        }
    }

    pub(super) fn save(
        &self,
        db: &rusqlite::Transaction<'_>,
        job: i64,
        previous: Option<u64>,
    ) -> Result<()> {
        db.execute(
            "INSERT INTO speaker_reviews(job,previous,digest,labels) VALUES (?,?,?,?)",
            params![job, previous, self.digest, self.data],
        )
        .map_err(|_| WRITE)?;
        Ok(())
    }
}

fn time(seconds: f64) -> Result<String> {
    if !seconds.is_finite() || !(0.0..=359_999.999).contains(&seconds) {
        return Err(INVALID.into());
    }
    let ms = (seconds * 1000.0).round() as u64;
    Ok(format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    ))
}

pub(super) fn row_stamp(t0: Option<f64>, t1: Option<f64>, n: usize) -> Result<String> {
    let label = match (t0, t1) {
        (Some(a), Some(b)) if b >= a => format!("{}–{}", time(a)?, time(b)?),
        (Some(a), None) => time(a)?,
        (None, None) => format!("原文第 {} 行", n + 1),
        _ => return Err(INVALID.into()),
    };
    Ok(label)
}
