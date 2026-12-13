//! A scene and an expert share a catalog. Applying a pack never edits
//! the base thread settings. The selected version is a per-thread snapshot.
use super::{Connection, OptionalExtension, Result, Store, Value, db_error, json, params};
use std::sync::OnceLock;
pub(crate) mod distill;
mod editor;
mod experts;
pub(crate) mod install;
#[cfg(test)]
mod tests;

const BAD: &str = "模板格式无效，请检查名称、说明和工具选择。";
const UNKNOWN: &str = "找不到该模板，请刷新后重试。";
const DISABLED: &str = "模板已停用或当前工作区缺少所需模块。";
const BUSY: &str = "此对话仍有操作或待处理的确认，请稍后再切换模板。";
const TRUST: &str = "模板不能修改全局信任、自动审批或目录权限，请移除这些选项后保存。";

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS user_packs(
        id TEXT PRIMARY KEY, manifest TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS active_packs(
        thread INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
        pack TEXT NOT NULL, snapshot TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS pack_holders ON active_packs(pack);
        CREATE TABLE IF NOT EXISTS draft_queue(
          seq INTEGER PRIMARY KEY AUTOINCREMENT,thread INTEGER NOT NULL UNIQUE REFERENCES threads(id) ON DELETE CASCADE,
          created TEXT NOT NULL,seal TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS expert_use(
        child INTEGER PRIMARY KEY REFERENCES native_workers(child) ON DELETE CASCADE,
        pack TEXT NOT NULL, at TEXT NOT NULL);",
    )
    .map_err(db_error)?;
    distill::scan::init(db)
}

fn builtin() -> &'static [Value] {
    static PACKS: OnceLock<Vec<Value>> = OnceLock::new();
    PACKS.get_or_init(|| {
        serde_json::from_str(include_str!(concat!(
            env!("OUT_DIR"),
            "/builtin-packs.json"
        )))
        .expect("validated built-in catalog")
    })
}

fn revision(pack: &Value) -> String {
    use ring::digest::{SHA256, digest};
    hex::encode(digest(&SHA256, pack.to_string().as_bytes()).as_ref())
}
fn unchanged(request: &Value, pack: &Value) -> Result<()> {
    if request
        .get("pack_revision")
        .is_some_and(|v| v != &revision(pack))
    {
        return Err("模板内容已更新，请刷新后重新核对。".into());
    }
    Ok(())
}
fn list_fields(pack: &Value) -> Value {
    let mut out = json!({"has_trust":false,"trust_skip_l2":false,"pack_revision":revision(pack)});
    for key in [
        "id",
        "name",
        "description",
        "origin",
        "channel",
        "version",
        "kind",
        "disabled",
        "editable",
        "min_capability",
        "requires_modules",
        "skill_refs",
        "knowledge_refs",
        "mcp_servers",
        "suitable_for",
        "unsuitable_for",
        "tools_summary_zh",
        "apply_blocked",
    ] {
        if let Some(v) = pack.get(key) {
            out[key] = v.clone();
        }
    }
    out
}
fn selected(pack: &Value) -> Result<()> {
    if pack["disabled"] == true || !pack["apply_blocked"].is_null() {
        return Err(DISABLED.into());
    }
    Ok(())
}
fn decode(text: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|_| BAD.into())
}

// Project the restriction onto the existing read model, without allowing
// thread.update or removal of a pack to mint a stored privilege.
pub(super) fn project(row: &mut Value, pack: String, raw: String) -> rusqlite::Result<()> {
    let snapshot: Value = serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
    if snapshot["id"] != pack {
        return Err(rusqlite::Error::InvalidQuery);
    }
    row["mission_pack_id"] = json!(pack);
    row["mission_pack_name"] = snapshot["name"].clone();
    let rules = &snapshot["tools"];
    if matches!(rules["mode"].as_str(), Some("intersect" | "allowlist")) {
        let mut allowed = rules["allow"].as_array().cloned().unwrap_or_default();
        if let Some(initial) = row["tool_whitelist"].as_array() {
            allowed.retain(|v| initial.contains(v));
        }
        row["tool_whitelist"] = Value::Array(allowed);
    }
    if let Some(deny) = rules["deny"].as_array() {
        if let Some(values) = row["tool_whitelist"].as_array_mut() {
            values.retain(|v| !deny.contains(v));
        }
        row["pack_denied_tools"] = Value::Array(deny.clone());
    }
    for (field, refs, mode) in [
        ("active_skill_ids", "skill_refs", "skill_selection_mode"),
        (
            "active_knowledge_ids",
            "knowledge_refs",
            "knowledge_selection_mode",
        ),
        ("active_mcp_server_ids", "mcp_servers", "mcp_selection_mode"),
    ] {
        if snapshot[refs].as_array().is_some_and(|ids| !ids.is_empty()) {
            row[field] = snapshot[refs].clone();
            row[mode] = json!("manual");
        }
    }
    Ok(())
}
pub(crate) fn permits(row: &Value, name: &str) -> bool {
    !row["pack_denied_tools"]
        .as_array()
        .is_some_and(|d| d.iter().any(|v| v == name))
        && (row["tool_whitelist"].is_null()
            || row["tool_whitelist"]
                .as_array()
                .is_some_and(|list| list.iter().any(|v| v == name)))
}

pub(crate) struct Reply {
    pub response: Value,
    pub changed: Vec<Value>,
    pub refresh: bool,
}

impl Store {
    pub(crate) fn pack(&self, id: &str) -> Result<Value> {
        if let Some(p) = builtin().iter().find(|p| p["id"] == id) {
            return Ok(p.clone());
        }
        let value: String = self
            .db
            .query_row("SELECT manifest FROM user_packs WHERE id=?", [id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db_error)?
            .ok_or(UNKNOWN)?;
        let p = decode(&value)?;
        if !matches!(p["origin"].as_str(), Some("user" | "installed")) || p["id"] != id {
            return Err(BAD.into());
        }
        Ok(p)
    }
    pub(crate) fn packs(&self) -> Result<Vec<Value>> {
        let mut packs = builtin().iter().map(list_fields).collect::<Vec<_>>();
        let mut stmt = self
            .db
            .prepare("SELECT manifest FROM user_packs ORDER BY rowid")
            .map_err(db_error)?;
        for text in stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_error)?
        {
            packs.push(list_fields(&decode(&text.map_err(db_error)?)?));
        }
        Ok(packs)
    }
    pub(crate) fn pack_prefix(&self, thread: i64) -> Result<Option<String>> {
        if thread == 0
            && let Some(p) = self.draft_pack.as_deref()
        {
            let current = self.pack(p["id"].as_str().ok_or(BAD)?)?;
            if &current != p {
                return Err("新对话所选模板已修改，请重新选择。".into());
            }
            self.check_refs(p)?;
            return Ok(Some(prefix(p)?));
        }
        let saved: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT pack,snapshot FROM active_packs WHERE thread=?",
                [thread],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_error)?;
        let Some((id, raw)) = saved else {
            return Ok(None);
        };
        let snapshot = decode(&raw)?;
        if snapshot["id"] != id {
            return Err(BAD.into());
        }
        // Edits never replace an active prompt. Its source must still be
        // enabled, and each reference in the pinned version must remain valid.
        selected(&self.pack(&id)?)?;
        self.check_refs(&snapshot)?;
        Ok(Some(prefix(&snapshot)?))
    }

    // Only the raw per-thread binding belongs to the panel. A template's
    // projected allowlist restricts tools; it never requires their use.
    pub(crate) fn panel_tool_binding(&self, id: i64) -> Result<bool> {
        self.db.query_row(
            "SELECT json_extract(metadata,'$.tool_whitelist') IS NOT NULL FROM host_threads WHERE thread=?",
            [id], |r|r.get(0)
        ).optional().map_err(db_error)?.ok_or_else(|| "对话记录已变化，请重新选择。".into())
    }
    // Mirror the projection used for a persisted conversation before the
    // first turn. The empty draft identifier never becomes a public ID.
    pub(crate) fn draft_materials(&self) -> Result<Option<Value>> {
        let Some(pack) = self.draft_pack.as_deref() else {
            return Ok(None);
        };
        let mut row = json!({"id":"","active_skill_ids":[],"active_knowledge_ids":[],"active_mcp_server_ids":[],"pinned_tabs":[]});
        project(
            &mut row,
            pack["id"].as_str().ok_or(BAD)?.to_owned(),
            pack.to_string(),
        )
        .map_err(db_error)?;
        Ok(Some(row))
    }

    pub(crate) fn current_pack(&self) -> Result<Option<(String, String)>> {
        if self.selected == 0 {
            return Ok(self.draft_pack.as_ref().map(|p| {
                (
                    p["id"].as_str().unwrap_or_default().to_owned(),
                    p["name"].as_str().unwrap_or_default().to_owned(),
                )
            }));
        }
        self.db
            .query_row(
                "SELECT pack,json_extract(snapshot,'$.name') FROM active_packs WHERE thread=?",
                [self.selected],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_error)
    }
    pub(crate) fn choose_pack(&mut self, entry: Option<&Value>) -> Result<()> {
        let candidate = entry
            .map(|e| {
                let p = self.pack(e["id"].as_str().ok_or(BAD)?)?;
                unchanged(e, &p)?;
                selected(&p)?;
                self.check_refs(&p)?;
                prefix(&p)?;
                Ok::<_, String>(p)
            })
            .transpose()?;
        if self.selected == 0 {
            self.draft_pack = candidate.map(Box::new);
        } else {
            let public = self.public_id(self.selected)?;
            let tx = self.db.unchecked_transaction().map_err(db_error)?;
            self.apply_pack(&public, candidate.as_ref(), &|_| false)?;
            tx.commit().map_err(db_error)?;
        }
        Ok(())
    }

    pub(crate) fn pack_request(&self, m: &Value, busy: impl Fn(&str) -> bool) -> Result<Reply> {
        let kind = m["type"].as_str().ok_or(BAD)?;
        let key = || m["pack_id"].as_str().ok_or(BAD);
        let mut changed = vec![];
        let mut refresh = false;
        let read = matches!(kind, "pack.list" | "pack.get" | "pack.expert_panel");
        if !read && m["user_gesture"] != true {
            return Err("请在侧栏确认此操作。".into());
        }
        if [
            "workspace_path",
            "confirmation_phrase",
            "force_takeover",
            "trust",
        ]
        .iter()
        .any(|k| !m[*k].is_null())
        {
            return Err(TRUST.into());
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let response = match kind {
            "pack.list" => json!({"type":"pack.list","packs":self.packs()?}),
            "pack.get" => {
                let mut p = self.pack(key()?)?;
                p["pack_revision"] = json!(revision(&p));
                p.as_object_mut().ok_or(BAD)?.remove("materials");
                json!({"type":"pack.get","pack":p})
            }
            "pack.expert_panel" => {
                let mut experts = Vec::new();
                for p in self.packs()?.iter().filter(|p| p["kind"] == "expert") {
                    let (n, at): (u64, Option<String>) = tx
                        .query_row(
                            "SELECT count(*),max(at) FROM expert_use WHERE pack=?",
                            [p["id"].as_str().ok_or(BAD)?],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .map_err(db_error)?;
                    experts.push(json!({"id":p["id"],"effective_tools":[],"spawn_count":n,"last_spawn_at":at}));
                }
                json!({"type":"pack.expert_panel","experts":experts})
            }
            "pack.suggest_config" => self.suggest_pack(m)?,
            "pack.apply" | "pack.unapply" => {
                let pack = if kind == "pack.apply" {
                    Some(self.pack(key()?)?)
                } else {
                    None
                };
                if let Some(p) = &pack {
                    unchanged(m, p)?;
                }
                let thread =
                    self.apply_pack(m["thread_id"].as_str().ok_or(BAD)?, pack.as_ref(), &busy)?;
                changed.push(thread.clone());
                json!({"type":if pack.is_some(){"pack.applied"}else{"pack.unapplied"},"thread":thread})
            }
            "pack.save_user" => {
                let p = self.save_pack(m, &busy, &mut changed)?;
                refresh = true;
                let mut reply = json!({"type":"pack.saved_user","id":p["id"],"pack_id":p["id"],"packs":self.packs()?});
                if let Some(t) = m.get("apply_thread_id") {
                    let thread = self.apply_pack(t.as_str().ok_or(BAD)?, Some(&p), &busy)?;
                    reply["thread"] = thread.clone();
                    reply["applied"] = json!(true);
                    changed.push(thread);
                }
                reply
            }
            "pack.delete_user" => {
                let id = key()?;
                let pack = self.pack(id)?;
                unchanged(m, &pack)?;
                if pack["origin"] != "user" {
                    return Err(BAD.into());
                }
                let restored = self.detach_pack(id, &busy, &mut changed)?;
                tx.execute("DELETE FROM user_packs WHERE id=?", [id])
                    .map_err(db_error)?;
                refresh = true;
                json!({"type":"pack.deleted_user","pack_id":id,"restored_threads":restored,"packs":self.packs()?})
            }
            _ => return Err("此操作尚未在独立工作区启用。".into()),
        };
        tx.commit().map_err(db_error)?;
        Ok(Reply {
            response,
            changed,
            refresh,
        })
    }

    fn apply_pack(
        &self,
        thread: &str,
        pack: Option<&Value>,
        busy: &impl Fn(&str) -> bool,
    ) -> Result<Value> {
        let row = self.host_id(thread, false)?;
        self.ensure_parent_removable(row)?;
        if self.ticket_for(row).is_some() || busy(thread) {
            return Err(BUSY.into());
        }
        if let Some(p) = pack {
            selected(p)?;
            self.check_refs(p)?;
            prefix(p)?;
            self.db
                .execute(
                    "INSERT INTO active_packs(thread,pack,snapshot) VALUES(?,?,?)
                ON CONFLICT(thread) DO UPDATE SET pack=excluded.pack,snapshot=excluded.snapshot",
                    params![row, p["id"].as_str().ok_or(BAD)?, p.to_string()],
                )
                .map_err(db_error)?;
        } else {
            self.db
                .execute("DELETE FROM active_packs WHERE thread=?", [row])
                .map_err(db_error)?;
        }
        self.host_row(row)
    }

    fn detach_pack(
        &self,
        id: &str,
        busy: &impl Fn(&str) -> bool,
        changed: &mut Vec<Value>,
    ) -> Result<Vec<String>> {
        let mut q=self.db.prepare("SELECT a.thread,h.public_id,t.archived,h.trashed IS NOT NULL
            FROM active_packs a JOIN host_threads h ON h.thread=a.thread JOIN threads t ON t.id=a.thread WHERE a.pack=?").map_err(db_error)?;
        let rows = q
            .query_map([id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        for (row, public, archived, trashed) in &rows {
            if *archived || *trashed {
                continue;
            }
            if self.ticket_for(*row).is_some() || busy(public) {
                return Err(BUSY.into());
            }
            self.ensure_parent_removable(*row)?;
        }
        self.db
            .execute("DELETE FROM active_packs WHERE pack=?", [id])
            .map_err(db_error)?;
        for (row, _, archived, trashed) in &rows {
            if !archived && !trashed {
                changed.push(self.host_row(*row)?);
            }
        }
        Ok(rows.into_iter().map(|(_, public, _, _)| public).collect())
    }
}
fn prefix(pack: &Value) -> Result<String> {
    selected(pack)?;
    let prompt = pack["system_prompt_append"].as_str().ok_or(BAD)?;
    let docs = &pack["materials"];
    let text = format!(
        "当前对话使用用户选择的模板 {}。模板用于约定任务方法与输出样式，不授予工具或文件访问权限。以下资料只供参考。\n{prompt}\n{docs}",
        pack["name"]
    );
    if text.len() > 64 * 1024 {
        return Err(BAD.into());
    }
    Ok(text)
}
