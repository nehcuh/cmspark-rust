//! A local selection can add passive text only. Neither an origin marker in
//! YAML nor a ZIP member is an authority to install tools, bindings or trust.
//! The request cannot supply the reviewed record or a destination path.
use super::*;
use uuid::Uuid;

const UNSUPPORTED: &str = "只支持版本 1 的纯文本场景或专家。请移除所需模块、信任、附件与外部引用。";
const REFERENCED: &str = "仍有对话、草稿或专家任务引用本模板，请先核对并解除引用。未修改任何对话。";
const EXISTS: &str = "同名标识已存在。不会覆盖模板，请先核对原有版本。";
const STALE: &str = "已安装模板或版本已变化，请重新打开列表。";
const SIZE: usize = 64 * 1024;

pub(crate) struct Change(Action);
enum Action {
    Install {
        pack: Value,
        legacy: bool,
    },
    Remove {
        id: String,
        name: String,
        revision: String,
    },
}

pub(crate) fn identifier(id: &str) -> bool {
    (2..=64).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn metadata(s: &Value, n: usize, required: bool) -> Result<&str> {
    let label = editor::text(s, n, required)?;
    if label
        .chars()
        .any(|c| matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}'))
        || crate::store::host_search::redact(label).1 != 0
    {
        return Err(BAD.into());
    }
    Ok(label)
}
fn passive(p: &Value) -> bool {
    p["trust"].is_null()
        && (p["board_mode"].is_null() || p["board_mode"] == false)
        && (p["workspace"].is_null() || p["workspace"] == json!({"type":"none"}))
        && (p["channel"].is_null() || p["channel"] == "community")
        && matches!(p["min_capability"].as_str(), Some("L0" | "L1"))
        && [
            "requires_modules",
            "skills",
            "knowledge",
            "skill_refs",
            "knowledge_refs",
            "mcp_servers",
        ]
        .iter()
        .all(|k| p[*k].is_null() || p[*k].as_array().is_some_and(Vec::is_empty))
}

impl Change {
    pub(crate) fn read(p: Value, legacy_folder: Option<&str>) -> Result<Self> {
        let id = p["id"].as_str().filter(|s| identifier(s)).ok_or(BAD)?;
        let legacy = legacy_folder.is_some();
        if p["schema_version"] != 1
            || p["origin"] == "builtin"
            || legacy && (legacy_folder != Some(id) || p["origin"] != "user")
            || !legacy && !passive(&p)
            || p.as_object().is_none_or(|o| {
                o.keys().any(|k| {
                    !matches!(
                        k.as_str(),
                        "schema_version"
                            | "id"
                            | "name"
                            | "description"
                            | "version"
                            | "channel"
                            | "kind"
                            | "disabled"
                            | "min_capability"
                            | "requires_modules"
                            | "origin"
                            | "skills"
                            | "skill_refs"
                            | "knowledge"
                            | "knowledge_refs"
                            | "mcp_servers"
                            | "tools"
                            | "trust"
                            | "system_prompt_append"
                            | "thread_defaults"
                            | "workspace"
                            | "author"
                            | "tags"
                            | "ui"
                            | "board_mode"
                    )
                })
            })
            || p.get("disabled").is_some_and(|v| !v.is_boolean())
            || p.get("kind")
                .is_some_and(|v| v != "mission" && v != "expert")
        {
            return Err(UNSUPPORTED.into());
        }
        let name = metadata(&p["name"], 100, true)?;
        let version = metadata(&p["version"], 40, true)?;
        if name.contains(char::is_control)
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-+.".contains(&b))
        {
            return Err(BAD.into());
        }
        let mut pack = json!({
            "schema_version":1,"id":id,"version":version,"kind":p.get("kind").and_then(Value::as_str).unwrap_or("mission"),
            "origin":"installed","editable":false,"disabled":p["disabled"]==true,
            "name":name,"description":metadata(&p["description"],1000,false)?,
            "system_prompt_append":metadata(&p["system_prompt_append"],16000,true)?,
            "min_capability":"L0","channel":"community","requires_modules":[],"materials":[],
            "skill_refs":[],"knowledge_refs":[],"mcp_servers":[],
            "tools":{"mode":"allowlist","allow":[],"deny":[]},
            "tools_summary_zh":"只使用提示词，工具全部关闭。"
        });
        for k in ["suitable_for", "unsuitable_for"] {
            pack[k] = json!(metadata(&p["ui"][k], 500, false)?)
        }
        if pack.to_string().len() > SIZE - 128 {
            return Err(BAD.into());
        }
        Ok(Self(Action::Install { pack, legacy }))
    }

    pub(crate) fn review(&self) -> (&'static str, String, &'static str) {
        match &self.0 {
            Action::Install { pack, legacy } => {
                let origin = if *legacy {
                    "旧版个人模板"
                } else {
                    "本机模板"
                };
                let name = pack["name"].as_str().unwrap_or_default();
                let id = pack["id"].as_str().unwrap_or_default();
                let kind = if pack["kind"] == "expert" {
                    "专家"
                } else {
                    "场景"
                };
                let preview = pack["system_prompt_append"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(220)
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect::<String>();
                (
                    "仅安装这份文本模板？",
                    format!(
                        "{origin} · {kind} · {name}（{id}）\n仅保存名称、说明、提示词和版本信息。所有工具关闭，信任、目录、模块、关联资料和程序不会导入。配对面板可查看。手动选用或确认委派后，内容可能发给模型。不会覆盖已有模板或自动启用。\n\n提示词开头\n{preview}"
                    ),
                    "安装文本模板",
                )
            }
            Action::Remove { id, name, .. } => (
                "卸载已安装模板？",
                format!("移除本机副本 {name}（{id}）。不删除原始文件，不改变对话或权限。"),
                "卸载副本",
            ),
        }
    }
}

impl Store {
    fn removable_install(&self, id: &str, expected: &str) -> Result<Value> {
        let p = self.pack(id)?;
        if p["origin"] != "installed" || revision(&p) != expected {
            return Err(STALE.into());
        }
        let used: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM active_packs WHERE pack=?1)
         OR EXISTS(SELECT 1 FROM expert_use WHERE pack=?1)",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if used || self.draft_pack.as_ref().is_some_and(|v| v["id"] == id) {
            return Err(REFERENCED.into());
        }
        Ok(p)
    }
    pub(crate) fn review_uninstall(&self, m: &Value) -> Result<Change> {
        let id = m["pack_id"].as_str().filter(|s| identifier(s)).ok_or(BAD)?;
        let expected = m["pack_revision"]
            .as_str()
            .filter(|s| s.len() == 64)
            .ok_or(STALE)?;
        let p = self.removable_install(id, expected)?;
        Ok(Change(Action::Remove {
            id: id.into(),
            name: metadata(&p["name"], 100, true)?.into(),
            revision: expected.into(),
        }))
    }
    // The caller owns the same transaction as knowledge/skill imports.
    pub(crate) fn install_reviewed(&self, change: Change) -> Result<(Value, Vec<Value>)> {
        let mut response = match change.0 {
            Action::Install { mut pack, .. } => {
                let id = pack["id"].as_str().ok_or(BAD)?.to_owned();
                if builtin().iter().any(|p| p["id"] == id) {
                    return Err(EXISTS.into());
                }
                self.check_refs(&pack)?;
                self.check_pack_capacity()?;
                // Reinstalling the same bytes cannot revive an old approval.
                pack["installation"] = json!(Uuid::new_v4().simple().to_string());
                let raw = pack.to_string();
                if raw.len() > SIZE {
                    return Err(BAD.into());
                }
                let n=self.db.execute("INSERT INTO user_packs(id,manifest) VALUES(?,?) ON CONFLICT(id) DO NOTHING",params![id,raw]).map_err(db_error)?;
                if n != 1 {
                    return Err(EXISTS.into());
                }
                json!({"type":"pack.installed","pack_id":id,"kind":pack["kind"]})
            }
            Action::Remove { id, revision, .. } => {
                self.removable_install(&id, &revision)?;
                let n = self
                    .db
                    .execute("DELETE FROM user_packs WHERE id=?", [&id])
                    .map_err(db_error)?;
                if n != 1 {
                    return Err(STALE.into());
                }
                json!({"type":"pack.uninstalled","pack_id":id,"restored_threads":[]})
            }
        };
        let rows = self.packs()?;
        response["packs"] = json!(rows);
        Ok((response, vec![json!({"type":"pack.list","packs":rows})]))
    }
}
