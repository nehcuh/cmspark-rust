//! The local manager reads the same passive documents as the meeting picker.
//! Keep the preview, source labels and deletion check in one database snapshot.
use super::{Document, INVALID, MISSING, Result, Store, Value, db_error};
use crate::store::taints::TaintSet;

pub(crate) struct SavedDocument {
    pub skill: bool,
    pub id: String,
    pub title: String,
    pub body: String,
    metadata: Value,
    front: String,
    taints: TaintSet,
}

impl SavedDocument {
    fn check(&self, db: &Store) -> Result<()> {
        let doc = db.document(self.skill, &self.id)?;
        if doc.meta != self.metadata
            || doc.body != self.body
            || doc.front != self.front
            || db.document_taints(self.skill, &self.id)? != self.taints
        {
            return Err("资料或来源已变化，请返回列表重新打开。".into());
        }
        Ok(())
    }

    pub(crate) fn append(&self, db: &Store, draft: &str) -> Result<(String, TaintSet)> {
        let tx = db.db.unchecked_transaction().map_err(db_error)?;
        self.check(db)?;
        tx.commit().map_err(db_error)?;
        let separator = if draft.is_empty() { "" } else { "\n\n" };
        let (label, name) = if self.skill {
            ("参考技能", &self.id)
        } else {
            ("参考资料", &self.title)
        };
        let text = format!("{draft}{separator}{label}「{name}」\n{}", self.body);
        if text.len() > 32 * 1024 {
            return Err(
                "引用后超过草稿的 32 KiB 上限，已保留原草稿。请缩短内容或换一份资料。".into(),
            );
        }
        Ok((text, self.taints.clone()))
    }

    pub(crate) fn remove(&self, db: &Store) -> Result<Vec<Value>> {
        let tx = db.db.unchecked_transaction().map_err(db_error)?;
        self.check(db)?;
        let mut events = Vec::new();
        db.remove_document(self.skill, &self.id, &mut events)?;
        events.push(db.panel_list(self.skill)?);
        tx.commit().map_err(db_error)?;
        Ok(events)
    }
}

impl Store {
    pub(crate) fn open_saved_document(
        &self,
        skill: bool,
        id: &str,
        expected_title: Option<&str>,
    ) -> Result<SavedDocument> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let Document { meta, body, front } = self.document(skill, id)?;
        let title = meta["title"].as_str().ok_or(INVALID)?;
        if expected_title.is_some_and(|expected| expected != title) {
            return Err(MISSING.into());
        }
        let taints = self.document_taints(skill, id)?;
        tx.commit().map_err(db_error)?;
        Ok(SavedDocument {
            skill,
            id: id.into(),
            title: title.into(),
            body,
            metadata: meta,
            front,
            taints,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::Store;
    use serde_json::json;

    #[test]
    fn desktop_preview_blocks_stale_rename_replacement_and_unreviewed_deletion() {
        let db = Store::memory();
        let id = db
            .host_resources(&json!({"type":"knowledge.import","user_gesture":true,
            "content":"第一版","title":"同名背景"}))
            .unwrap()
            .response["imported"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        db.host_resources(&json!({"type":"knowledge.import","user_gesture":true,
            "content":"另一份","title":"同名背景"}))
            .unwrap();
        let old = db
            .open_saved_document(false, &id, Some("同名背景"))
            .unwrap();
        let (draft, taints) = old.append(&db, "原问题").unwrap();
        assert_eq!(draft, "原问题\n\n参考资料「同名背景」\n第一版");
        assert!(!taints.is_public());
        assert!(old.append(&db, &"x".repeat(32768)).is_err());
        db.host_resources(&json!({"type":"knowledge.update","user_gesture":true,
            "id":id,"title":"修订背景","body":"第二版"}))
            .unwrap();
        assert!(
            db.open_saved_document(false, &id, Some("同名背景"))
                .is_err()
        );
        assert!(old.append(&db, "").is_err());
        assert!(old.remove(&db).is_err());
        let current = db
            .open_saved_document(false, &id, Some("修订背景"))
            .unwrap();
        let events = current.remove(&db).unwrap();
        assert_eq!(events.last().unwrap()["docs"].as_array().unwrap().len(), 1);
        assert!(current.remove(&db).is_err());
        let remaining = db.minutes_catalog().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(
            db.minutes_material(&remaining[0]).unwrap()["text"],
            "另一份"
        );
        let install = |body: &str| {
            db.host_resources(&json!({"type":"skill.import","content":format!("---\nname: local-test\n---\n{body}")})).unwrap()
        };
        install("旧内容");
        let original = db.open_saved_document(true, "local-test", None).unwrap();
        db.host_resources(&json!({"type":"skill.delete","skill_name":"local-test"}))
            .unwrap();
        install("新内容");
        assert!(original.remove(&db).is_err());
        assert!(original.append(&db, "").is_err());
        assert_eq!(
            db.approved_skill("local-test").unwrap()["content"],
            "新内容"
        );
    }
}
