//! User edits stay outside Saved, model drafts, receipts and dispatch batches.
//! A checkpoint is never accepted as evidence or allowed to advance a plan.
use super::*;
use std::collections::BTreeMap;

const CHANGED: &str = "核对草稿已变化，未覆盖。请先保留当前输入，再重新打开清单。";

#[derive(PartialEq, Eq)]
pub(crate) struct ProofDraft {
    pub body: String,
    pub basis: u64,
    token: String,
}

pub(crate) type ProofDrafts = BTreeMap<usize, ProofDraft>;

impl Store {
    pub(crate) fn proof_drafts(&self, id: u64) -> Result<ProofDrafts> {
        self.db
            .prepare("SELECT step, draft, basis, token FROM native_proof_drafts WHERE plan=?")
            .map_err(db_error)?
            .query_map([id], |r| {
                Ok((
                    r.get(0)?,
                    ProofDraft {
                        body: r.get(1)?,
                        basis: r.get(2)?,
                        token: r.get(3)?,
                    },
                ))
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)
    }

    pub(super) fn proof_tokens(&self, id: u64) -> Result<Vec<String>> {
        self.db
            .prepare("SELECT token FROM native_proof_drafts WHERE plan=? ORDER BY step")
            .map_err(db_error)?
            .query_map([id], |r| r.get(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)
    }

    pub(crate) fn checkpoint_proof(
        &self,
        saved: &Saved,
        step: usize,
        previous: Option<&ProofDraft>,
        body: &str,
    ) -> Result<ProofDraft> {
        if body.len() > 128 * 1024 {
            return Err("核对草稿超过 128 KiB，请缩短后再保留。".into());
        }
        let id = saved.id;
        let steps = saved.plan.steps();
        let (label, _) = steps.get(step).ok_or(CHANGED)?;
        let draft = ProofDraft {
            body: body.to_owned(),
            basis: previous.map_or(saved.revision, |d| d.basis),
            token: uuid::Uuid::new_v4().to_string(),
        };
        // A different step may have been saved in the meantime. Preserve the
        // original revision so a user can compare against the current proof.
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let current = self.plan(Some(id))?.ok_or(CHANGED)?;
        if current.plan.steps().get(step).map(|s| &s.0) != Some(label) {
            return Err(CHANGED.into());
        }
        self.remove_proof_draft(id, step, previous)?;
        tx.execute(
            "INSERT INTO native_proof_drafts(plan,step,basis,token,draft)
             VALUES(?,?,?,?,?)",
            params![id, step, draft.basis, draft.token, body],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(draft)
    }

    // Also called inside the transaction which saves the evidence. A stale
    // editor cannot consume someone else's checkpoint, even on the same plan.
    pub(crate) fn remove_proof_draft(
        &self,
        id: u64,
        step: usize,
        expected: Option<&ProofDraft>,
    ) -> Result<()> {
        if let Some(old) = expected {
            if self
                .db
                .execute(
                    "DELETE FROM native_proof_drafts WHERE plan=? AND step=? AND token=?",
                    params![id, step, old.token],
                )
                .map_err(db_error)?
                != 1
            {
                return Err(CHANGED.into());
            }
        } else if self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_proof_drafts WHERE plan=? AND step=?)",
                params![id, step],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_error)?
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{jobs::Kind, private_test_dir};

    fn plan(db: &Store) -> Saved {
        let id = db.start_job(Kind::Plan, None, "").unwrap().id;
        let p = Plan::new("项目复核", r#"{"steps":["时间","进度"]}"#).unwrap();
        db.publish_plan(id, &p).unwrap();
        db.plan(Some(id)).unwrap().unwrap()
    }

    #[test]
    fn proof_checkpoint_reopens_without_touching_batches_history_or_other_plans() {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let a = plan(&db);
        let b = plan(&db);
        let batch = a.draft_batch().unwrap();
        db.checkpoint_proof(&a, 0, None, "原件单号 🧭").unwrap();
        db.checkpoint_proof(&a, 1, None, "未复核").unwrap();
        db.checkpoint_proof(&b, 0, None, "另一份").unwrap();
        let run = db.start_job(Kind::Draft, Some(a.id), "").unwrap().id;
        db.finish_job(run, "done", "").unwrap();
        let review = db.history_cleanup(a.id, None).unwrap();
        assert_eq!(review.plan.proof_edits.len(), 2);
        assert_eq!(review.saved_drafts, 0);
        db.clear_history(&review).unwrap();
        drop(db);

        let db = Store::open(root.path()).unwrap();
        let saved = db.plan(Some(a.id)).unwrap().unwrap();
        assert_eq!(saved.revision, 0);
        assert_eq!(saved.draft_batch().unwrap(), batch);
        assert!(saved.plan.steps().iter().all(|(_, proof)| proof.is_none()));
        let edits = db.proof_drafts(a.id).unwrap();
        assert_eq!(edits[&0].body, "原件单号 🧭");
        assert_eq!(edits[&1].body, "未复核");
        let mut changed = saved.plan.clone();
        changed.record(0, "已核实").unwrap();
        db.commit_plan(a.id, 0, &changed, Some((0, edits.get(&0))))
            .unwrap();
        let kept = db.proof_drafts(a.id).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[&1].body, "未复核");
        assert_eq!(kept[&1].basis, 0);
        db.delete_plan(a.id, 1).unwrap();
        assert!(db.proof_drafts(a.id).unwrap().is_empty());
        assert!(db.checkpoint_proof(&a, 0, None, "晚到").is_err());
        assert_eq!(db.proof_drafts(b.id).unwrap()[&0].body, "另一份");
    }

    #[test]
    fn stale_checkpoint_cannot_erase_replace_or_accept_another_edit() {
        let db = Store::memory();
        let p = plan(&db);
        let a = db.checkpoint_proof(&p, 0, None, "甲").unwrap();
        let deletion = db.plan_deletion(p.id, 0).unwrap();
        let b = db.checkpoint_proof(&p, 0, Some(&a), "乙").unwrap();
        assert!(db.delete_reviewed_plan(&deletion).is_err());
        assert!(db.remove_proof_draft(p.id, 0, Some(&a)).is_err());
        assert!(db.checkpoint_proof(&p, 0, Some(&a), "迟报").is_err());
        assert!(db.checkpoint_proof(&p, 0, None, "错误覆盖").is_err());
        let mut changed = p.plan.clone();
        changed.record(0, "已核实").unwrap();
        assert!(
            db.commit_plan(p.id, 0, &changed, Some((0, Some(&a))))
                .is_err()
        );
        assert_eq!(db.plan(Some(p.id)).unwrap().unwrap().revision, 0);
        assert_eq!(db.proof_drafts(p.id).unwrap()[&0].body, "乙");
        db.remove_proof_draft(p.id, 0, Some(&b)).unwrap();
        assert!(db.proof_drafts(p.id).unwrap().is_empty());
    }
}
