use super::*;
use crate::store::quick_draft::Draft;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Editors {
    pub(crate) files: HashMap<i64, Files>,
    pub(crate) missing: HashMap<i64, Vec<String>>,
    pub(crate) picking: Option<Uuid>,
    pub(crate) quit_prompt: bool,
    pub(crate) quit_save: Option<bool>,
}

impl Workspace {
    pub(crate) fn has_main_files(&self) -> bool {
        self.local
            .as_ref()
            .is_some_and(|db| self.studio.edits.files.contains_key(&db.selected))
    }
    pub(crate) fn forget_editor_drafts(&mut self, public_id: &str, row: i64) {
        self.studio.edits.missing.remove(&row);
        self.studio.quick.parked.remove(public_id);
        if self.studio.quick.thread == public_id && !public_id.is_empty() {
            self.studio.quick.draft.clear();
            self.studio.quick.missing.clear();
            self.studio.quick.reset();
        }
        self.studio.edits.files.remove(&row);
    }
}

impl Files {
    /// Drop just the chosen item, including its exact JSON record or picture.
    /// Old approvals and callbacks are scoped to the former selection.
    pub(crate) fn remove(slot: &mut Option<Self>, version: Uuid, index: usize) -> bool {
        let Some(batch) = slot.as_mut() else {
            return false;
        };
        if version != batch.selection || index >= batch.names.len() {
            return false;
        }
        if batch.names.len() == 1 {
            *slot = None;
            return true;
        }
        if batch.names.len() != batch.parts.len() {
            return false;
        }
        let (len, _) = batch.parts[index];
        if len == 0 {
            let pos = batch.parts[..index].iter().filter(|(n, _)| *n == 0).count();
            batch.pictures.remove(pos);
        } else {
            let start =
                batch.background.len() - batch.parts[index..].iter().map(|(n, _)| n).sum::<usize>();
            batch.background.drain(start..start + len);
        }
        batch.names.remove(index);
        batch.parts.remove(index);
        if batch.parts.iter().all(|(n, _)| *n == 0) {
            batch.background.clear();
        }
        let mut receipt = ring::digest::Context::new(&ring::digest::SHA256);
        receipt.update(b"cmspark.attachment-selection.v1");
        for (_, hash) in &batch.parts {
            receipt.update(hash);
        }
        batch.digest = hex::encode(receipt.finish());
        batch.selection = Uuid::new_v4();
        true
    }

    pub(crate) fn validate_for(
        &self,
        db: &Store,
        endpoint: &inference::Endpoint,
    ) -> crate::Result<()> {
        if db.upload_limits()? != self.limits {
            return Err("附件限额已更新，请重新选择文件。".into());
        }
        if endpoint.mentions_credential(&self.background)
            || self.names.iter().any(|v| endpoint.mentions_credential(v))
        {
            return Err("附件可能包含当前连接的密钥，未发送。".into());
        }
        Ok(())
    }
}

pub(super) struct Parked {
    saved: Draft,
    files: Option<Files>,
    project: Option<Project>,
}

impl Parked {
    pub(super) fn saved(saved: Draft) -> Self {
        Self {
            saved,
            files: None,
            project: None,
        }
    }
}

impl State {
    pub(super) fn snapshot(&self, save_names: bool) -> Draft {
        let mut reselect = self.reselect;
        if self.files.is_some() {
            reselect |= RESELECT_FILES;
        }
        if self.project.is_some() {
            reselect |= RESELECT_PROJECT;
        }
        Draft {
            body: self.draft.clone(),
            thread: self.thread.clone(),
            taints: self.draft_taints.clone(),
            last_reply: self.last_reply.clone(),
            reselect,
            names: self
                .files
                .as_ref()
                .filter(|_| save_names)
                .map_or_else(|| self.missing.clone(), |f| f.names.clone()),
        }
    }

    // A restored conversation can detach into a new draft while an earlier
    // unsent new draft is still parked. Shelf keys never become thread IDs.
    fn new_drafts(&self) -> impl Iterator<Item = (u64, &str)> {
        self.parked.keys().filter_map(|key| {
            let seq = if key.is_empty() {
                0
            } else {
                key.strip_prefix("draft:")?.parse().ok()?
            };
            Some((seq, key.as_str()))
        })
    }

    pub(crate) fn parked(&self, id: &str) -> bool {
        if id.is_empty() {
            self.new_drafts().next().is_some()
        } else {
            self.parked.contains_key(id)
        }
    }

    pub(crate) fn switch_editor(
        &mut self,
        db: &Store,
        thread: &str,
        tail: Option<String>,
    ) -> crate::Result<String> {
        if self.thread == thread && !self.parked(thread) {
            return Ok(self.draft.clone());
        }
        let mut previous = self.snapshot(false);
        if previous.thread.is_empty()
            && previous.pending()
            && let Some((last, _)) = self.new_drafts().max()
        {
            let seq = last.checked_add(1).ok_or("暂存草稿过多，请先处理一份。")?;
            previous.thread = format!("draft:{seq}");
        }
        let key = if thread.is_empty() {
            self.new_drafts().min().map_or("", |(_, key)| key)
        } else {
            thread
        }
        .to_owned();
        let mut next = self
            .parked
            .get(&key)
            .map(|p| p.saved.clone())
            .unwrap_or_default();
        let updated = next.pending() && next.last_reply != tail;
        next.thread = thread.to_owned();
        next.last_reply = tail;
        db.switch_mini(&previous, &key, &next)
            .map_err(|_| "草稿未能暂存，请稍后再切换。".to_owned())?;
        if previous.pending() {
            self.parked.insert(
                previous.thread.clone(),
                Parked {
                    saved: previous,
                    files: self.files.take(),
                    project: self.project.take(),
                },
            );
        }
        let parked = self.parked.remove(&key);
        self.files = None;
        self.project = None;
        if let Some(parked) = parked {
            self.files = parked.files;
            self.project = parked.project;
        }
        self.thread = next.thread;
        self.draft = next.body;
        self.draft_taints = next.taints;
        self.ticket = None;
        self.last_reply = next.last_reply;
        self.reselect = next.reselect;
        if self.files.is_some() {
            self.reselect &= !RESELECT_FILES;
        }
        if self.project.is_some() {
            self.reselect &= !RESELECT_PROJECT;
        }
        self.missing = next.names;
        self.recovery_notice = updated.then_some("对话有更新，请核对后再发送。");
        Ok(self.draft.clone())
    }

    pub(crate) fn has_missing(&self) -> bool {
        !self.missing.is_empty()
    }
    pub(crate) fn dismiss_missing(&mut self) {
        self.missing.clear();
        self.reselect &= !(RESELECT_FILES | RESELECT_LEGACY);
    }
}

impl Editors {
    pub(crate) fn restore(db: Option<&Store>) -> Self {
        let mut missing = db
            .and_then(|db| db.editor_reminders().ok())
            .unwrap_or_default();
        missing.remove(&-1);
        Self {
            missing,
            ..Self::default()
        }
    }
}

impl Workspace {
    pub(crate) fn switch_quick(
        &mut self,
        thread: &str,
        tail: Option<String>,
    ) -> crate::Result<String> {
        let db = self.local.as_ref().ok_or("工作区已关闭。")?;
        if self.studio.quitting || self.studio.quick.running(db) {
            return Err("当前操作完成后再切换。".into());
        }
        self.studio.quick.switch_editor(db, thread, tail)
    }
    pub(crate) fn needs_editor_prompt(&self) -> bool {
        let quick = &self.studio.quick;
        !self.studio.edits.files.is_empty()
            || !quick.parked.is_empty()
            || quick.files.is_some()
            || !quick.draft.is_empty()
    }
    pub(crate) fn finish_editor_quit(&self) -> crate::Result<()> {
        let quick = &self.studio.quick;
        let db = self.local.as_ref().ok_or("工作区已关闭。")?;
        let Some(save) = self.studio.edits.quit_save else {
            return quick.stash(db);
        };
        if quick.unread_draft {
            return Err("Mini 草稿暂时无法读取，请先重新打开 Mini。".into());
        }
        let mut files = self.studio.edits.missing.clone();
        let mut parked = Vec::new();
        let mut active = Draft::default();
        if save {
            for (id, batch) in &self.studio.edits.files {
                files.insert(*id, batch.names.clone());
            }
            active = quick.snapshot(true);
            for item in quick.parked.values() {
                let mut d = item.saved.clone();
                if let Some(ref batch) = item.files {
                    d.names = batch.names.clone();
                }
                parked.push(d);
            }
        }
        db.finish_editors(&active, &parked, &files.into_iter().collect::<Vec<_>>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::taints::{TaintClass, TaintSet};

    #[test]
    fn detached_mini_and_older_new_draft_survive_switches_and_restarts() {
        let mut db = Store::memory();
        let (req, turn) = db.begin_quick("", "第一条对话").unwrap();
        db.finish(req.ticket, Ok(())).unwrap();
        let (req, other) = db.begin_quick("", "另一条对话").unwrap();
        db.finish(req.ticket, Ok(())).unwrap();
        let mut q = State::default();
        q.edit_draft("新对话中未发的文字".into());
        q.switch_editor(&db, &turn.thread, Some(turn.reply.clone()))
            .unwrap();
        q.edit_draft("未发的追问".into());
        q.draft_taints = TaintSet::singleton(TaintClass::PrivateLocal);
        q.missing = vec!["核对甲.txt".into()];
        q.reselect = RESELECT_FILES;
        q.stash(&db).unwrap();
        let (req, _) = db.begin_quick(&turn.thread, "另一窗口已更新").unwrap();
        db.finish(req.ticket, Ok(())).unwrap();

        let mut q = State::restore(&db);
        assert!(q.thread.is_empty() && q.parked(""));
        q.switch_editor(&db, &other.thread, Some(other.reply))
            .unwrap();
        assert_eq!(db.mini_shelf().unwrap().len(), 2);
        let mut q = State::restore(&db);
        for _ in 0..3 {
            assert_eq!(
                q.switch_editor(&db, "", None).unwrap(),
                "新对话中未发的文字"
            );
            assert!(q.thread.is_empty() && !q.has_missing() && q.draft_taints.is_public());
            q = State::restore(&db);
            assert_eq!(q.switch_editor(&db, "", None).unwrap(), "未发的追问");
            assert!(q.thread.is_empty() && !q.draft_taints.is_public());
            assert_eq!(q.missing, ["核对甲.txt"]);
            q = State::restore(&db);
        }
        q.dismiss_missing();
        q.edit_draft(String::new());
        assert_eq!(
            q.switch_editor(&db, "", None).unwrap(),
            "新对话中未发的文字"
        );
        assert!(!q.parked(""));
    }

    #[test]
    fn switch_restart_and_discard_preserve_main() {
        let mut db = Store::memory();
        db.save_draft("主窗口").unwrap();
        let (req, turn) = db.begin_quick("", "原话题").unwrap();
        db.finish(req.ticket, Ok(())).unwrap();
        let mut q = State::default();
        q.edit_draft("新稿".into());
        q.draft_taints = TaintSet::singleton(TaintClass::PrivateLocal);
        q.switch_editor(&db, &turn.thread, Some(turn.reply.clone()))
            .unwrap();
        assert!(q.draft.is_empty() && q.draft_taints.is_public());
        q.edit_draft("继续".into());
        q.stash(&db).unwrap();
        let mut restored = State::restore(&db);
        assert_eq!(restored.draft, "继续");
        assert_eq!(restored.switch_editor(&db, "", None).unwrap(), "新稿");
        assert!(!restored.draft_taints.is_public());
        assert_eq!(db.mini_shelf().unwrap()[0].body, "继续");
        assert_eq!(db.quick_draft().unwrap().unwrap().body, "新稿");
        db.finish_editors(&Draft::default(), &[], &[]).unwrap();
        assert!(db.quick_draft().unwrap().is_none() && db.mini_shelf().unwrap().is_empty());
        assert_eq!(db.draft().unwrap(), "主窗口");
    }

    #[test]
    fn removed_item_stays_out_of_request_and_file_names_are_opt_in() {
        let root = crate::execution::fixture_project();
        let dir = root.path().canonicalize().unwrap();
        let database = dir.join("db");
        let mut db = Store::open(&database).unwrap();
        let mut paths = vec![];
        for (name, body) in [("a.txt", "AAA1"), ("b.txt", "BBB2"), ("c.txt", "CCC3")] {
            let file = dir.join(name);
            std::fs::write(&file, body).unwrap();
            paths.push(file);
        }
        let mut q = State::default();
        let batch = crate::host::prepare_local_files(
            &paths,
            &database,
            db.upload_limits().unwrap(),
            &false.into(),
        )
        .unwrap();
        let original = batch.selection;
        let digest = batch.digest.clone();
        q.attach(batch);
        assert!(Files::remove(&mut q.files, original, 1));
        assert!(!Files::remove(&mut q.files, original, 0));
        q.stash(&db).unwrap();
        assert!(db.editor_reminders().unwrap().is_empty());
        db.finish_editors(&q.snapshot(true), &[], &[]).unwrap();
        let r = State::restore(&db);
        assert_eq!(r.missing, ["a.txt", "c.txt"]);
        assert!(r.files.is_none());
        let files = q.files.as_ref().unwrap();
        assert_ne!(files.digest, digest);
        let request = db
            .begin_main_files("内容", files, TaintSet::singleton(TaintClass::PrivateLocal))
            .unwrap();
        let text = serde_json::to_string(&request.messages).unwrap();
        assert!(
            text.contains("AAA1")
                && text.contains("CCC3")
                && !text.contains("BBB2")
                && !text.contains("b.txt")
        );
        assert_eq!(db.quick_draft().unwrap().unwrap().reselect, RESELECT_FILES);
        assert!(!db.lines.iter().any(|line| line.body.contains("AAA1")));
        db.finish(request.ticket, Ok(())).unwrap();
    }
}
