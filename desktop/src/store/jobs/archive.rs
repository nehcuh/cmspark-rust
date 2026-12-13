//! Reversible, local-only meeting archive. Change journal visibility for
//! the entire recording family without moving, opening or deleting files.
//! A separate, explicitly confirmed operation can purge archived copies.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
mod purge;
pub(crate) use purge::Purge;

const CHANGED: &str = "本次会议或关联档案已变化，请重新核对。";
const WRITE: &str = "暂时无法更改会议归档状态，请稍后重试。";
const CANCEL: &str = "本次归档操作已取消。";
const LIMIT: usize = 4096;

#[derive(PartialEq, Eq)]
pub(crate) struct Bundle {
    id: u64,
    restore: bool,
    assets: Vec<Job>,
}

impl Bundle {
    pub(crate) fn len(&self) -> usize {
        self.assets.len()
    }
}

impl Store {
    // One graph for the review UI and archive preview. A corrected version
    // can have an audio parent and a previous transcript. Imported folders
    // may contain several recordings without any single audio parent.
    pub(in crate::store) fn meeting_family(&self, id: u64, review: bool) -> Result<Vec<Job>> {
        let db = &self.db;
        let exists = |table: &str| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
                [table],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_error)
        };
        let mut edges = String::from(
            "SELECT id AS a,parent AS b FROM native_jobs WHERE parent IS NOT NULL AND state IN ('done','archived','purging','running')",
        );
        if exists("speaker_reviews")? {
            edges.push_str(
                " UNION ALL SELECT job,previous FROM speaker_reviews WHERE previous IS NOT NULL",
            );
        }
        if exists("archive_assets")? {
            edges.push_str(" UNION ALL SELECT a.job,b.first FROM archive_assets a
                JOIN (SELECT origin,min(job) AS first FROM archive_assets GROUP BY origin) b ON a.origin=b.origin");
        }
        let query=format!("WITH RECURSIVE edges AS ({edges}), family(id) AS (
            SELECT ?1 UNION SELECT b FROM edges JOIN family ON family.id=a
            UNION SELECT a FROM edges JOIN family ON family.id=b)
            SELECT j.id,j.kind,j.parent,j.started,j.state,j.file,j.detail,j.archive_only FROM family f JOIN native_jobs j ON j.id=f.id
            WHERE ?2=0 OR (j.id<>?1 AND j.state='done' AND j.archive_only=0) ORDER BY j.id DESC LIMIT ?3");
        let mut stmt = db.prepare(&query).map_err(db_error)?;
        stmt.query_map(
            params![id, review, if review { 201 } else { LIMIT + 1 }],
            decode,
        )
        .map_err(db_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_error)
    }

    pub(crate) fn plan_archive(&self, id: u64, restore: bool) -> Result<Bundle> {
        let assets = self.meeting_family(id, false)?;
        if !assets.iter().any(|j| j.id == id)
            || assets.len() > LIMIT
            || assets.iter().any(|j| {
                !j.kind.meeting()
                    || j.file.is_empty()
                    || j.purging()
                    || if restore { !j.archived() } else { !j.saved() }
            })
        {
            return Err(CHANGED.into());
        }
        Ok(Bundle {
            id,
            restore,
            assets,
        })
    }

    pub(crate) fn move_archive(&self, plan: &Bundle, stop: &AtomicBool) -> Result<usize> {
        super::super::migrate::save::transaction(
            &self.db,
            stop,
            CANCEL,
            WRITE,
            |tx| {
                if &self.plan_archive(plan.id, plan.restore)? != plan {
                    return Err(CHANGED.into());
                }
                let target = if plan.restore { "done" } else { "archived" };
                let mut update = tx
                    .prepare("UPDATE native_jobs SET state=? WHERE id=? AND state=? AND file=?")
                    .map_err(db_error)?;
                for job in &plan.assets {
                    if stop.load(Ordering::Acquire) {
                        return Err(CANCEL.into());
                    }
                    if update
                        .execute(params![target, job.id, job.state, job.file])
                        .map_err(db_error)?
                        != 1
                    {
                        return Err(CHANGED.into());
                    }
                }
                Ok(plan.assets.len())
            },
            |_| Ok(()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::extension::{Writer, revision::Revision, shared::Selection};
    use super::*;
    use crate::store::private_test_dir;
    use serde_json::json;

    #[test]
    fn revisions_hide_and_restore_as_one_family_without_touching_files() {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let create = |body: &str| {
            let file = Writer::stage(&dir, Kind::Transcribe, body).unwrap();
            file.commit(&db, false).unwrap();
            file.commit(&db, true).unwrap();
            file
        };
        let unrelated = create("[1] Unrelated");
        let original = create("[1] Original");
        let edit = Revision::stage(&dir, &[json!({"text":"Edited"})])
            .unwrap()
            .publish(&db, Some(&original))
            .unwrap();
        let note = Writer::stage(&dir, Kind::Minutes, "This note").unwrap();
        note.publish(&db, Kind::Minutes, Some(&edit), "synthetic")
            .unwrap();
        drop((unrelated, original, edit, note));
        let rows = db.jobs(true, 8).unwrap();
        let (notes, edited, raw, other) = (&rows[0], &rows[1], &rows[2], &rows[3]);
        let before = std::fs::read(raw.existing(&dir).unwrap()).unwrap();
        let (share, _, _) = Selection::load(&db, notes.id).unwrap();
        let change = db.plan_archive(raw.id, false).unwrap();
        assert_eq!(change.len(), 3);
        let stop = AtomicBool::new(false);
        db.move_archive(&change, &stop).unwrap();
        assert!(db.move_archive(&change, &stop).is_err());
        assert!(!share.current(&db));
        assert_eq!(db.jobs(true, 8).unwrap(), std::slice::from_ref(other));
        assert_eq!(db.jobs(false, 8).unwrap(), std::slice::from_ref(other));
        let hidden = db.jobs_view(true, 8, true).unwrap();
        assert_eq!(hidden.len(), 3);
        for row in hidden {
            assert!(
                row.archived() && !row.saved() && !row.can_transcribe() && !row.shareable_text()
            );
            assert!(row.existing(&dir).is_err());
        }
        assert!(db.start_job(Kind::Minutes, Some(edited.id), "md").is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 4);
        let plan = db.plan_archive(edited.id, true).unwrap();
        assert_eq!(db.move_archive(&plan, &stop).unwrap(), 3);
        assert_eq!(db.jobs(true, 8).unwrap(), rows);
        assert_eq!(std::fs::read(raw.existing(&dir).unwrap()).unwrap(), before);
    }

    #[test]
    fn cancelled_archive_new_children_busy_jobs_and_rollback_are_not_partial_success() {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let file = db.start_job(Kind::Import, None, "wav").unwrap();
        db.finish_job(file.id, "done", "recording").unwrap();
        let snapshot = db.plan_archive(file.id, false).unwrap();
        let child = db
            .start_job(Kind::Transcribe, Some(file.id), "txt")
            .unwrap();
        assert!(db.plan_archive(file.id, false).is_err());
        db.finish_job(child.id, "done", "text").unwrap();
        let stop = AtomicBool::new(false);
        assert!(db.move_archive(&snapshot, &stop).is_err());
        let current = db.plan_archive(child.id, false).unwrap();
        assert!(db.move_archive(&current, &AtomicBool::new(true)).is_err());
        db.db.execute_batch("CREATE TRIGGER deny_media BEFORE UPDATE ON native_jobs
            WHEN NEW.state='archived' AND NEW.kind='Import' BEGIN SELECT RAISE(ABORT,'synthetic'); END;").unwrap();
        assert!(db.move_archive(&current, &stop).is_err());
        assert_eq!(db.jobs(true, 10).unwrap().len(), 2);
        assert!(db.jobs_view(true, 10, true).unwrap().is_empty());
    }
}
