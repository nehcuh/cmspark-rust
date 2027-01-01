//! Keep the default writing template separate from each transcript's private
//! snapshot. Archiving preserves the snapshot. Purging the parent removes it.
use super::{Job, Kind, Result, Store, db_error, params};
use crate::runtime::MinutesContext;
use rusqlite::OptionalExtension;
use std::collections::HashSet;
mod drafts;

const DEFAULT_TEMPLATE: &str = "native.minutes.template.1";
const INVALID: &str = "无法读取这份纪要资料，请重新选择。";

impl Store {
    pub(crate) fn minutes_default(&self) -> Result<MinutesContext> {
        let context = MinutesContext {
            template: self.get(DEFAULT_TEMPLATE)?.unwrap_or_default(),
            ..Default::default()
        };
        context.validate()?;
        Ok(context)
    }
    pub(crate) fn set_minutes_template(&self, template: &str) -> Result<()> {
        let context = MinutesContext {
            template: template.trim().to_owned(),
            ..Default::default()
        };
        context.validate()?;
        self.set(DEFAULT_TEMPLATE, &context.template)
    }
    pub(crate) fn minutes_configured(&self, jobs: &[Job]) -> Result<HashSet<u64>> {
        let mut ids = HashSet::new();
        let mut statement = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM native_minutes_context WHERE transcript=?)",
            )
            .map_err(db_error)?;
        for row in jobs
            .iter()
            .filter(|j| j.kind == Kind::Transcribe && j.saved() && !j.archive_only())
        {
            if statement
                .query_row([row.id], |r| r.get::<_, bool>(0))
                .map_err(db_error)?
            {
                ids.insert(row.id);
            }
        }
        Ok(ids)
    }
    fn ensure_minutes_parent(&self, id: u64) -> Result<()> {
        let job = self.job(id)?;
        if !job.saved() || job.archive_only() || job.kind != Kind::Transcribe {
            return Err("只能为已保存的完整转写配置纪要。".into());
        }
        Ok(())
    }
    pub(crate) fn minutes_context(&self, id: u64) -> Result<MinutesContext> {
        self.ensure_minutes_parent(id)?;
        let raw:Option<String>=self.db.query_row(
            "SELECT CASE WHEN length(CAST(snapshot AS BLOB))<=2097152 THEN snapshot ELSE '' END FROM native_minutes_context WHERE transcript=?",
            [id],|r|r.get(0)
        ).optional().map_err(db_error)?;
        let Some(raw) = raw else {
            return self.minutes_default();
        };
        let context: MinutesContext = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        context.validate()?;
        Ok(context)
    }
    pub(crate) fn save_minutes_context(
        &self,
        id: u64,
        context: Option<&MinutesContext>,
    ) -> Result<()> {
        self.ensure_minutes_parent(id)?;
        if let Some(c) = context {
            c.validate()?;
            let json = serde_json::to_string(c).map_err(|_| INVALID)?;
            if json.len() > 2 * 1024 * 1024 {
                return Err("所选资料过大，请精简。".into());
            }
            self.db.execute("INSERT INTO native_minutes_context(transcript,snapshot) VALUES(?,?) ON CONFLICT(transcript) DO UPDATE SET snapshot=excluded.snapshot",params![id,json]).map_err(db_error)?;
        } else {
            self.db
                .execute(
                    "DELETE FROM native_minutes_context WHERE transcript=?",
                    [id],
                )
                .map_err(db_error)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_material_never_leaks_to_another_transcript_or_survives_purge() {
        let folder = crate::store::private_test_dir();
        let db = Store::open(folder.path()).unwrap();
        let audio = db.start_job(Kind::Import, None, "wav").unwrap();
        db.finish_job(audio.id, "done", "").unwrap();
        let add = || {
            let job = db
                .start_job(Kind::Transcribe, Some(audio.id), "txt")
                .unwrap();
            db.finish_job(job.id, "done", "").unwrap();
            job.id
        };
        let (a, b) = (add(), add());
        db.set_minutes_template("## 通用格式").unwrap();
        let snapshot = MinutesContext {
            template: "## 项目摘要".into(),
            reference: "本场参考".into(),
            selected: vec![
                serde_json::json!({"kind":"skill","name":"项目整理","text":"标注已决定事项"}),
            ],
        };
        assert!(db.save_minutes_context(audio.id, Some(&snapshot)).is_err());
        db.save_minutes_context(a, Some(&snapshot)).unwrap();
        drop(db);
        let db = Store::open(folder.path()).unwrap();
        assert!(db.minutes_context(a).unwrap() == snapshot);
        let other = db.minutes_context(b).unwrap();
        assert_eq!(other.template, "## 通用格式");
        assert!(other.reference.is_empty() && other.selected.is_empty());
        db.db
            .execute(
                "UPDATE native_minutes_context SET snapshot='{}' WHERE transcript=?",
                [a],
            )
            .unwrap();
        assert!(db.minutes_context(a).is_err());
        db.save_minutes_context(a, None).unwrap();
        assert!(db.minutes_context(a).unwrap() == other);
        db.save_minutes_context(a, Some(&snapshot)).unwrap();
        db.db
            .execute("DELETE FROM native_jobs WHERE id=?", [a])
            .unwrap();
        assert_eq!(
            db.db
                .query_row("SELECT count(*) FROM native_minutes_context", [], |r| r
                    .get::<_, usize>(
                    0
                ))
                .unwrap(),
            0
        );
    }
}
