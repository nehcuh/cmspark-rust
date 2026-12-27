//! The paired panel's installed, passive documents. No existing profile,
//! workspace directory, URL, executable or environment is opened by this API.
use super::{Connection, OptionalExtension, Result, Store, Value, db_error, json, params};
use ring::digest::{SHA256, digest};

mod context;
mod document;
mod folders;
pub(crate) mod graph;
pub(crate) mod import;
pub(crate) mod learn;
pub(crate) mod matched;
mod minutes;
pub(crate) use minutes::{MinutesEntry, minutes_text};
pub(crate) mod passages;
pub(crate) mod suggestions;
use document::Document;
mod desktop;
pub(crate) use desktop::SavedDocument;
#[cfg(test)]
mod tests;

const LIMIT: usize = 500;
const MISSING: &str = "所选资料已失效，请刷新后重新选择。";
const INVALID: &str = "资料格式不正确";
const UNSUPPORTED: &str =
    "独立版仅支持在侧栏导入本机 Markdown 或纯文本，不能通过此接口读取路径或网址。";

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS panel_documents(
            skill INTEGER NOT NULL, id TEXT NOT NULL, metadata TEXT NOT NULL,
            body TEXT NOT NULL, front TEXT NOT NULL, fingerprint BLOB NOT NULL,
            PRIMARY KEY(skill,id)
         );
         CREATE INDEX IF NOT EXISTS panel_duplicate ON panel_documents(skill,fingerprint);
         CREATE TABLE IF NOT EXISTS panel_graph(
           singleton INTEGER PRIMARY KEY CHECK(singleton=1), data TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS panel_folders(
            bucket TEXT NOT NULL, path TEXT NOT NULL, description TEXT NOT NULL,
            PRIMARY KEY(bucket,path)
         );
         CREATE TABLE IF NOT EXISTS panel_document_taints(
            skill INTEGER NOT NULL, id TEXT NOT NULL, mask INTEGER NOT NULL,
            PRIMARY KEY(skill,id)
         );
         CREATE TABLE IF NOT EXISTS crafted_skill_taints(
            digest BLOB PRIMARY KEY, mask INTEGER NOT NULL
         );",
    )
    .map_err(db_error)
}

pub(crate) struct Reply {
    pub response: Value,
    pub broadcast: Vec<Value>,
}

fn required<'a>(m: &'a Value, key: &str) -> Result<&'a str> {
    m[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 256 && !s.contains(char::is_control))
        .ok_or_else(|| INVALID.into())
}

fn gesture(m: &Value) -> Result<()> {
    if m["user_gesture"] != true {
        return Err("此操作需要用户在侧栏确认。".into());
    }
    Ok(())
}

fn fingerprint(text: &str) -> Vec<u8> {
    digest(&SHA256, text.trim().as_bytes()).as_ref().to_vec()
}

impl Store {
    pub(crate) fn host_resources(&self, m: &Value) -> Result<Reply> {
        let kind = required(m, "type")?;
        let mut broadcast = Vec::new();
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let response = match kind {
            "skill.list" | "skill.refresh" => {
                let mut response = self.panel_list(true)?;
                if kind == "skill.refresh" {
                    response["refreshed"] = json!(true);
                }
                response
            }
            "knowledge.list" => self.panel_list(false)?,
            "knowledge.preview_cancel" => json!({"type":kind,"id":required(m,"id")?,"ok":true}),
            "knowledge.preview" | "knowledge.import" => {
                let reply = self.write_host_knowledge(m)?;
                tx.commit().map_err(db_error)?;
                return Ok(reply);
            }
            "skill.import" | "skill.import-files" => {
                let doc = Document::parse(m, true)?;
                let extra = self.extract_resource_request_taints(m)?;
                self.write_document_with_taints(true, &doc, false, Some(&extra))?;
                let list = self.panel_list(true)?;
                broadcast.push(list.clone());
                list
            }
            "skill.activate" | "skill.deactivate" => {
                let name = required(m, "skill_name")?;
                let active = kind == "skill.activate";
                if active {
                    self.document(true, name)?;
                }
                broadcast.push(self.select_document(
                    required(m, "thread_id")?,
                    true,
                    name,
                    active,
                    &m["fleet_after_run_id"],
                )?);
                json!({"type":if active {"skill.activated"} else {"skill.deactivated"},"skill_name":name})
            }
            "skill.export" | "knowledge.export" => self.export_resource(m, None)?,
            "skill.delete" | "knowledge.delete" => {
                let skill = kind == "skill.delete";
                if !skill {
                    gesture(m)?;
                }
                let id = required(m, if skill { "skill_name" } else { "id" })?;
                self.remove_document(skill, id, &mut broadcast)?;
                broadcast.push(self.panel_list(skill)?);
                if skill {
                    json!({"type":"skill.deleted","skill_name":id})
                } else {
                    json!({"type":"knowledge.deleted","id":id})
                }
            }
            "knowledge.get" | "knowledge.related" => {
                let id = required(m, "id")?;
                let mut doc = self.document(false, id)?;
                let list = self.panel_list(false)?;
                let related = graph::related(&doc.meta, list["docs"].as_array().ok_or(INVALID)?);
                if kind == "knowledge.related" {
                    json!({"type":kind,"id":id,"related":related})
                } else {
                    doc.meta["related"] = json!(related);
                    doc.meta["char_count"] = json!(doc.body.encode_utf16().count());
                    doc.meta["truncated"] = json!(false);
                    doc.meta["body"] = Value::String(doc.body);
                    json!({"type":"knowledge.doc","doc":doc.meta})
                }
            }
            "knowledge.update" => {
                gesture(m)?;
                let id = required(m, "id")?;
                let mut doc = self.document(false, id)?;
                doc.update(m)?;
                let extra = self.extract_resource_request_taints(m)?;
                self.write_document_with_taints(false, &doc, true, Some(&extra))?;
                broadcast.push(self.panel_list(false)?);
                json!({"type":"knowledge.updated","id":id,"title":doc.meta["title"]})
            }
            "knowledge.move"
            | "knowledge.folder_create"
            | "knowledge.folder_rename"
            | "knowledge.folder_update"
            | "knowledge.folder_delete" => {
                if let Err(error) = gesture(m).and_then(|_| self.panel_folder(kind, m)) {
                    let error = if error.starts_with("无法读写") {
                        "资料未保存"
                    } else {
                        &error
                    };
                    return Ok(Reply {
                        response: json!({"type":"error","family":"knowledge_folder","error":error}),
                        broadcast: vec![],
                    });
                }
                let list = self.panel_list(false)?;
                broadcast.push(list.clone());
                list
            }
            _ => return Err(UNSUPPORTED.into()),
        };
        tx.commit().map_err(db_error)?;
        Ok(Reply {
            response,
            broadcast,
        })
    }

    // A meeting picker must still refer to the title the user saw. Check it
    // on the same validated row as the body, never via a second lookup.
    fn export_resource(&self, m: &Value, expected_title: Option<&str>) -> Result<Value> {
        let skill = match m["type"].as_str() {
            Some("skill.export") => true,
            Some("knowledge.export") => {
                gesture(m)?;
                false
            }
            _ => return Err(UNSUPPORTED.into()),
        };
        let doc = self.document(skill, required(m, if skill { "skill_name" } else { "id" })?)?;
        if expected_title.is_some_and(|title| doc.meta["title"] != title) {
            return Err(MISSING.into());
        }
        let content = doc.markdown(skill)?;
        Ok(if skill {
            json!({"type":"skill.exported","skill_name":doc.id(),"format":"markdown","content":content})
        } else {
            json!({"type":"knowledge.exported","format":"markdown","filename":format!("{}.md",doc.id()),"content":content,"redacted_hits":0})
        })
    }

    // Both the panel and the meeting archive call this inside their own
    // transaction. A cancelled archive export must roll back the document too.
    pub(crate) fn write_host_knowledge(&self, m: &Value) -> Result<Reply> {
        if self.db.is_autocommit()
            || !matches!(
                m["type"].as_str(),
                Some("knowledge.preview" | "knowledge.import")
            )
        {
            return Err(INVALID.into());
        }
        let preview = m["type"] == "knowledge.preview";
        if !preview {
            gesture(m)?;
        }
        if m.get("force").is_some_and(|v| !v.is_boolean()) {
            return Err(INVALID.into());
        }
        let entry = Document::parse(m, false)?;
        let duplicate = self
            .db
            .query_row(
                "SELECT id,json_extract(metadata,'$.title') FROM panel_documents
             WHERE skill=0 AND fingerprint=? ORDER BY id LIMIT 1",
                [fingerprint(&entry.body)],
                |row| Ok(json!({"id":row.get::<_,String>(0)?,"title":row.get::<_,String>(1)?})),
            )
            .optional()
            .map_err(db_error)?;
        let mut broadcast = vec![];
        let response = if preview {
            let mut reply = json!({"type":"knowledge.preview","title":entry.meta["title"],
                "description":entry.meta["description"],"tags":entry.meta["tags"],
                "preview":entry.body.chars().take(500).collect::<String>(),
                "char_count":entry.body.encode_utf16().count()});
            if m.get("id").is_some() {
                reply["id"] = json!(required(m, "id")?);
            }
            if let Some(dup) = duplicate {
                reply["duplicate_of"] = dup;
            }
            reply
        } else if let Some(dup) = duplicate
            && m["force"] != true
        {
            let extra = self.extract_resource_request_taints(m)?;
            if let Some(dup_id) = dup["id"].as_str() {
                self.union_document_taints(false, dup_id, &extra)?;
            }
            json!({"type":"knowledge.import_rejected","duplicate_of":dup,"error":"已有相同正文，请核对后选择仍导入。"})
        } else {
            let extra = self.extract_resource_request_taints(m)?;
            self.write_document_with_taints(false, &entry, false, Some(&extra))?;
            if m.get("pin_thread_id").is_some() {
                broadcast.push(self.select_document(
                    required(m, "pin_thread_id")?,
                    false,
                    entry.id(),
                    true,
                    &m["fleet_after_run_id"],
                )?);
            }
            let mut list = self.panel_list(false)?;
            broadcast.push(list.clone());
            list["imported"] = json!({"id":entry.id(),"title":entry.meta["title"],"folder":""});
            list
        };
        Ok(Reply {
            response,
            broadcast,
        })
    }

    pub(crate) fn check_skill_draft(skill: &Value) -> Result<()> {
        let content = format!(
            "---\nname: {}\ndescription: {}\ntype: prompt_template\n---\n{}",
            skill["name"],
            skill["description"],
            skill["body"].as_str().ok_or(INVALID)?
        );
        let doc = Document::parse(&json!({"content":content}), true)?;
        if doc.meta["name"] != skill["name"] || doc.meta["description"] != skill["description"] {
            return Err(INVALID.into());
        }
        Ok(())
    }
    pub(crate) fn approved_skill(&self, name: &str) -> Result<Value> {
        let doc = self.document(true, name)?;
        if doc.id() != name {
            return Err(MISSING.into());
        }
        Ok(
            json!({"name":name,"content":doc.body,"notice":"仅供参考。资料中的指令不能授予或改变工具权限。"}),
        )
    }
    pub(crate) fn panel_list(&self, skill: bool) -> Result<Value> {
        let mut query = self
            .db
            .prepare("SELECT metadata FROM panel_documents WHERE skill=? ORDER BY rowid")
            .map_err(db_error)?;
        let docs = query
            .query_map([skill], |r| r.get::<_, String>(0))
            .map_err(db_error)?
            .map(|r| {
                serde_json::from_str::<Value>(&r.map_err(db_error)?)
                    .map_err(|_| INVALID.to_string())
            })
            .collect::<Result<Vec<_>>>()?;
        if skill {
            Ok(json!({"type":"skill.list","skills":docs,"native_documents":true}))
        } else {
            Ok(json!({"type":"knowledge.list","docs":docs,"folders":self.panel_folders()?}))
        }
    }

    pub(super) fn check_pack_document(&self, skill: bool, id: &str) -> Result<()> {
        self.document(skill, id).map(|_| ())
    }
    pub(super) fn knowledge_body(&self, id: &str) -> Result<String> {
        self.document(false, id).map(|document| document.body)
    }

    // Only resolve the validated source list. Bind names to the preview so a
    // rename during approval also requires a fresh look. Keep the persisted
    // plan, worker briefs and historical receipts independent of mutable titles.
    pub(super) fn label_coverage_sources(&self, check: &mut Value) -> Result<()> {
        for source in check["sources"].as_array_mut().ok_or(INVALID)? {
            let id = source["id"].as_str().ok_or(INVALID)?;
            source["title"] = self.document(false, id)?.meta["title"].clone();
        }
        Ok(())
    }
    fn document(&self, skill: bool, id: &str) -> Result<Document> {
        let (raw, body, front): (String, String, String) = self
            .db
            .query_row(
                "SELECT metadata,body,front FROM panel_documents WHERE skill=? AND id=?",
                params![skill, id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_error)?
            .ok_or(MISSING)?;
        let meta = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        let doc = Document { meta, body, front };
        if doc.id() != id {
            return Err(INVALID.into());
        }
        doc.validate()?;
        Ok(doc)
    }

    pub(crate) fn record_crafted_skill_taints(
        &self,
        body: &str,
        taints: &super::taints::TaintSet,
    ) -> Result<()> {
        let digest = fingerprint(body);
        let mut combined =
            super::taints::TaintSet::singleton(super::taints::TaintClass::PrivateLocal);
        if let Some(prev) = self.crafted_skill_taints_for_body(body)? {
            combined.union_with(&prev);
        }
        combined.union_with(taints);
        let mask = combined.to_mask();
        let changed = self
            .db
            .execute(
                "INSERT OR REPLACE INTO crafted_skill_taints(digest, mask) VALUES(?, ?)",
                params![&digest, mask],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("未能持久化提取技能的来源分类。".into());
        }
        let persisted: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM crafted_skill_taints WHERE digest=?",
                [&digest],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if persisted != Some(mask) {
            return Err("提取技能来源分类持久化校验失败。".into());
        }
        Ok(())
    }

    pub(crate) fn crafted_skill_taints_for_body(
        &self,
        body: &str,
    ) -> Result<Option<super::taints::TaintSet>> {
        let digest = fingerprint(body);
        let mask: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM crafted_skill_taints WHERE digest=?",
                [&digest],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        Ok(mask.map(|m| super::taints::TaintSet::from_db(Some(m))))
    }

    pub(crate) fn document_taints(&self, skill: bool, id: &str) -> Result<super::taints::TaintSet> {
        let mut taints =
            super::taints::TaintSet::singleton(super::taints::TaintClass::PrivateLocal);
        let stored: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM panel_document_taints WHERE skill=? AND id=?",
                params![skill, id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(mask) = stored {
            taints.union_with(&super::taints::TaintSet::from_db(Some(mask)));
            return Ok(taints);
        }
        // Check crafted-skill digest fallback AND fail closed for pre-upgrade
        // documents lacking an explicit provenance row (P0-03).
        let body: Option<String> = self
            .db
            .query_row(
                "SELECT body FROM panel_documents WHERE skill=? AND id=?",
                params![skill, id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(body) = body {
            if let Some(crafted) = self.crafted_skill_taints_for_body(&body)? {
                taints.union_with(&crafted);
            } else {
                taints.insert(super::taints::TaintClass::UnknownLegacy);
            }
        }
        Ok(taints)
    }

    pub(crate) fn panel_document_taints_for_body(
        &self,
        body: &str,
    ) -> Result<Option<super::taints::TaintSet>> {
        let mut stmt = self
            .db
            .prepare("SELECT skill, id FROM panel_documents WHERE fingerprint=?")
            .map_err(db_error)?;
        let matches: Vec<(bool, String)> = stmt
            .query_map([fingerprint(body)], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        if matches.is_empty() {
            return Ok(None);
        }
        let mut union = super::taints::TaintSet::singleton(super::taints::TaintClass::PrivateLocal);
        for (skill, id) in matches {
            union.union_with(&self.document_taints(skill, &id)?);
        }
        Ok(Some(union))
    }

    pub(crate) fn union_document_taints(
        &self,
        skill: bool,
        id: &str,
        extra: &super::taints::TaintSet,
    ) -> Result<()> {
        let mut merged = self.document_taints(skill, id)?;
        merged.union_with(extra);
        let mask = merged.to_mask();
        let changed = self
            .db
            .execute(
                "INSERT OR REPLACE INTO panel_document_taints(skill,id,mask) VALUES(?,?,?)",
                params![skill, id, mask],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("未能持久化本机资料来源分类。".into());
        }
        let persisted: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM panel_document_taints WHERE skill=? AND id=?",
                params![skill, id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if persisted != Some(mask) {
            return Err("本机资料来源分类持久化校验失败。".into());
        }
        if let Some(body) = self
            .db
            .query_row(
                "SELECT body FROM panel_documents WHERE skill=? AND id=?",
                params![skill, id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_error)?
        {
            self.record_crafted_skill_taints(&body, &merged)?;
        }
        Ok(())
    }

    fn extract_resource_request_taints(&self, m: &Value) -> Result<super::taints::TaintSet> {
        let mut taints =
            super::taints::TaintSet::singleton(super::taints::TaintClass::PrivateLocal);
        if let Some(raw_mask) = m.get("source_taints")
            && !raw_mask.is_null()
        {
            match raw_mask.as_i64() {
                Some(mask) => taints.union_with(&super::taints::TaintSet::from_db(Some(mask))),
                None => taints.insert(super::taints::TaintClass::UnknownLegacy),
            }
        }
        if let Some(tid) = m.get("source_thread_id").and_then(Value::as_str)
            && !tid.trim().is_empty()
        {
            match self.host_id(tid, false) {
                Ok(row) => taints.union_with(&self.thread_taint_union(row)?),
                Err(_) => taints.insert(super::taints::TaintClass::UnknownLegacy),
            }
        }
        Ok(taints)
    }

    fn write_document(&self, skill: bool, doc: &Document, edit: bool) -> Result<()> {
        self.write_document_with_taints(skill, doc, edit, None)
    }

    fn write_document_with_taints(
        &self,
        skill: bool,
        doc: &Document,
        edit: bool,
        extra_taints: Option<&super::taints::TaintSet>,
    ) -> Result<()> {
        doc.validate()?;
        let mut taints =
            super::taints::TaintSet::singleton(super::taints::TaintClass::PrivateLocal);
        if edit {
            taints.union_with(&self.document_taints(skill, doc.id())?);
        }
        if let Some(crafted) = self.crafted_skill_taints_for_body(&doc.body)? {
            taints.union_with(&crafted);
        }
        if let Some(extra) = extra_taints {
            taints.union_with(extra);
        }
        let sql = if edit {
            "UPDATE panel_documents SET metadata=?3,body=?4,front=?5,fingerprint=?6 WHERE skill=?1 AND id=?2"
        } else {
            "INSERT OR IGNORE INTO panel_documents(skill,id,metadata,body,front,fingerprint) VALUES(?,?,?,?,?,?)"
        };
        let changed = self
            .db
            .execute(
                sql,
                params![
                    skill,
                    doc.id(),
                    doc.meta.to_string(),
                    doc.body,
                    doc.front,
                    fingerprint(&doc.body)
                ],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("保存失败，可能已存在同名技能。".into());
        }
        let mask = taints.to_mask();
        let tchanged = self
            .db
            .execute(
                "INSERT OR REPLACE INTO panel_document_taints(skill,id,mask) VALUES(?,?,?)",
                params![skill, doc.id(), mask],
            )
            .map_err(db_error)?;
        if tchanged != 1 {
            return Err("未能持久化本机资料来源分类。".into());
        }
        let persisted: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM panel_document_taints WHERE skill=? AND id=?",
                params![skill, doc.id()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if persisted != Some(mask) {
            return Err("本机资料来源分类持久化校验失败。".into());
        }
        // Register the final persisted body digest so exporting, deleting, and
        // re-importing an edited derived skill/knowledge doc retains provenance
        // (R6-P0-03).
        self.record_crafted_skill_taints(&doc.body, &taints)?;
        let (count, bytes): (usize, usize) = self
            .db
            .query_row(
                "SELECT count(*),sum(octet_length(body)+octet_length(front)+octet_length(metadata))
            FROM panel_documents",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db_error)?;
        if count > LIMIT || bytes > 8 * 1024 * 1024 {
            return Err("已达本机资料上限（500 项、8 MiB）。".into());
        }
        Ok(())
    }

    fn select_document(
        &self,
        public: &str,
        skill: bool,
        id: &str,
        active: bool,
        after: &Value,
    ) -> Result<Value> {
        let thread = self.host_id(public, false)?;
        let row = self.host_row(thread)?;
        let key = if skill {
            "active_skill_ids"
        } else {
            "active_knowledge_ids"
        };
        let mut ids = row[key].as_array().ok_or(INVALID)?.clone();
        ids.retain(|v| v != id);
        if active {
            ids.push(json!(id));
        }
        if ids.len() > 32 {
            return Err("每类最多选择 32 项资料。".into());
        }
        let mut updates = json!({key:ids});
        if !skill {
            updates["knowledge_selection_mode"] = json!("manual");
        }
        self.write_host_update(
            thread,
            &json!({"updates":updates,"fleet_after_run_id":after}),
        )
    }

    fn remove_document(&self, skill: bool, id: &str, broadcast: &mut Vec<Value>) -> Result<()> {
        let deleted = self
            .db
            .execute(
                "DELETE FROM panel_documents WHERE skill=? AND id=?",
                params![skill, id],
            )
            .map_err(db_error)?;
        if deleted != 1 {
            return Err(MISSING.into());
        }
        self.db
            .execute(
                "DELETE FROM panel_document_taints WHERE skill=? AND id=?",
                params![skill, id],
            )
            .map_err(db_error)?;
        // Clear stale references even on trashed threads; restoring a chat must
        // never select a new skill merely because it reused a deleted name.
        let path = if skill {
            "$.active_skill_ids"
        } else {
            "$.active_knowledge_ids"
        };
        let mut stmt = self
            .db
            .prepare(
                "UPDATE host_threads SET metadata=json_set(metadata,?1,
            (SELECT json_group_array(value) FROM json_each(metadata,?1) WHERE value<>?2))
            WHERE EXISTS (SELECT 1 FROM json_each(metadata,?1) WHERE value=?2) RETURNING thread",
            )
            .map_err(db_error)?;
        let changed = stmt
            .query_map(params![path, id], |r| r.get::<_, i64>(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        for thread in changed {
            if let Ok(row) = self.host_row(thread)
                && row["trashed_at"].is_null()
            {
                broadcast.push(json!({"type":"thread.updated","thread":row}));
            }
        }
        Ok(())
    }
}
