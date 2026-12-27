use super::*;
use crate::execution::profile;
use uuid::Uuid;

pub(super) fn text(value: &Value, max: usize, required: bool) -> Result<&str> {
    let raw = match value.as_str() {
        Some(s) => s,
        None if value.is_null() && !required => "",
        _ => return Err(BAD.into()),
    };
    let result = raw.trim();
    if (result.is_empty() && required)
        || raw.encode_utf16().count() > max
        || raw.chars().any(|c| {
            (c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        || crate::library::policy::sensitive(&raw.to_lowercase())
    {
        return Err(BAD.into());
    }
    Ok(result)
}
fn ids(value: &Value, max: usize) -> Result<Vec<&str>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let mut list = Vec::new();
    for item in value.as_array().filter(|a| a.len() <= max).ok_or(BAD)? {
        let id = text(item, 256, true)?;
        if id.contains(char::is_control) || list.contains(&id) {
            return Err(BAD.into());
        }
        list.push(id);
    }
    Ok(list)
}

impl Store {
    pub(super) fn check_refs(&self, pack: &Value) -> Result<()> {
        for (k, skill) in [("skill_refs", true), ("knowledge_refs", false)] {
            for id in ids(&pack[k], 32)? {
                self.check_pack_document(skill, id)?;
            }
        }
        let servers = ids(&pack["mcp_servers"], 32)?;
        if !servers.is_empty() {
            let profiles = profile::list(self)?;
            for id in servers {
                if !profiles
                    .iter()
                    .any(|p| p.name == id && p.shared && !p.disabled && p.mode().mcp() && !p.http())
                {
                    return Err("请选择桌面已分享的本机 MCP 连接。".into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_pack_capacity(&self) -> Result<()> {
        let count: i64 = self
            .db
            .query_row("SELECT count(*) FROM user_packs", [], |r| r.get(0))
            .map_err(db_error)?;
        if count >= 128 {
            return Err("个人模板已达到 128 项，请先整理不用的模板。".into());
        }
        Ok(())
    }

    pub(super) fn save_pack(
        &self,
        m: &Value,
        busy: &impl Fn(&str) -> bool,
        changed: &mut Vec<Value>,
    ) -> Result<Value> {
        let keys = [
            "type",
            "id",
            "pack_revision",
            "request_id",
            "copy_source",
            "user_gesture",
            "kind",
            "disabled",
            "name",
            "description",
            "system_prompt_append",
            "skill_ids",
            "knowledge_ids",
            "mcp_server_ids",
            "tools",
            "trust",
            "apply_thread_id",
            "fleet_after_run_id",
            "suitable_for",
            "unsuitable_for",
            "tools_summary_zh",
            "source_taints",
            "source_thread_ids",
        ];
        if m.as_object()
            .is_none_or(|o| o.keys().any(|k| !keys.contains(&k.as_str())))
        {
            return Err(BAD.into());
        }
        let mut p = if let Some(id) = m.get("id") {
            let prior = self.pack(id.as_str().ok_or(BAD)?)?;
            unchanged(m, &prior)?;
            if prior["origin"] != "user" {
                return Err("内置模板只读，请另存副本。".into());
            }
            prior
        } else {
            self.check_pack_capacity()?;
            json!({"id":format!("user-{}",Uuid::new_v4().simple()),"version":"1.0.0","schema_version":1,
                "origin":"user","channel":"community","kind":"mission","editable":true,"min_capability":"L0",
                "requires_modules":[],"materials":[],"disabled":false,"tools":{"mode":"unchanged","allow":[],"deny":[]}})
        };
        p["name"] = json!(text(&m["name"], 100, true)?);
        p["description"] = json!(text(&m["description"], 1000, false)?);
        p["system_prompt_append"] = json!(text(&m["system_prompt_append"], 16000, true)?);
        for key in ["suitable_for", "unsuitable_for", "tools_summary_zh"] {
            if let Some(v) = m.get(key) {
                p[key] = json!(text(v, 500, false)?);
            }
        }
        if let Some(v) = m.get("kind") {
            if v != "mission" && v != "expert" {
                return Err(BAD.into());
            }
            p["kind"] = v.clone();
        }
        if let Some(disabled) = m.get("disabled") {
            if !disabled.is_boolean() {
                return Err(BAD.into());
            }
            p["disabled"] = disabled.clone();
        }
        for (k, wire) in [
            ("skill_refs", "skill_ids"),
            ("knowledge_refs", "knowledge_ids"),
            ("mcp_servers", "mcp_server_ids"),
        ] {
            p[k] = json!(ids(&m[wire], 32)?);
        }
        if let Some(t) = m.get("tools") {
            if !matches!(
                t["mode"].as_str(),
                Some("allowlist" | "intersect" | "unchanged")
            ) || t.as_object().is_none_or(|o| {
                o.keys()
                    .any(|k| !matches!(k.as_str(), "mode" | "allow" | "deny"))
            }) {
                return Err(BAD.into());
            }
            let allow = ids(&t["allow"], 96)?;
            let deny = ids(&t["deny"], 96)?;
            if allow.iter().chain(deny.iter()).any(|id| {
                id.len() > 80 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            }) {
                return Err(BAD.into());
            }
            p["tools"] = json!({"mode":t["mode"],"allow":allow,"deny":deny});
        }
        let mut effective_taints = super::super::taints::TaintSet::singleton(
            super::super::taints::TaintClass::PrivateLocal,
        );
        if m.get("id").is_some() {
            effective_taints.union_with(&Self::pack_manifest_taints(&p));
        }
        if let Some(raw_mask) = m.get("source_taints")
            && !raw_mask.is_null()
        {
            let mask = raw_mask.as_i64().filter(|&v| v >= 0).ok_or(BAD)?;
            effective_taints.union_with(&super::super::taints::TaintSet::from_db(Some(mask)));
        }
        if let Some(raw_threads) = m.get("source_thread_ids")
            && !raw_threads.is_null()
        {
            for tid in ids(raw_threads, 50)? {
                match self.host_id(tid, false) {
                    Ok(row) => effective_taints.union_with(&self.thread_taint_union(row)?),
                    Err(_) => {
                        effective_taints.insert(super::super::taints::TaintClass::UnknownLegacy)
                    }
                }
            }
        }
        if let Some(prompt) = p["system_prompt_append"].as_str()
            && let Some(recorded) = self.lookup_distilled_pack_taints(prompt)?
        {
            effective_taints.union_with(&recorded);
        }
        if let Some(copy) = m.get("copy_source") {
            if m.get("id").is_some()
                || m.get("pack_revision").is_some()
                || copy.as_object().is_none_or(|obj| {
                    obj.keys().any(|k| {
                        !matches!(k.as_str(), "pack_id" | "pack_revision" | "scope_confirmed")
                    })
                })
                || copy.get("scope_confirmed").is_some_and(|v| !v.is_boolean())
            {
                return Err(BAD.into());
            }
            let source = self.pack(copy["pack_id"].as_str().ok_or(BAD)?)?;
            if source["origin"] != "installed" || !copy["pack_revision"].is_string() {
                return Err(BAD.into());
            }
            unchanged(copy, &source)?;
            effective_taints.union_with(&Self::pack_manifest_taints(&source));
            if m.get("tools").is_none() {
                p["tools"] = json!({"mode":"allowlist","allow":[],"deny":[]});
            }
            if copy["scope_confirmed"] != true
                && (p["tools"]["mode"] != "allowlist"
                    || p["tools"]["allow"] != json!([])
                    || ["skill_refs", "knowledge_refs", "mcp_servers"]
                        .iter()
                        .any(|k| p[*k] != json!([])))
            {
                return Err("文本模板副本默认没有工具或关联资料。请单独核对新增范围。".into());
            }
        }
        p["source_taints"] = json!(effective_taints.to_mask());
        self.check_refs(&p)?;
        let id = p["id"].as_str().ok_or(BAD)?;
        let raw = p.to_string();
        if raw.len() > 64 * 1024 {
            return Err(BAD.into());
        }
        if p["disabled"] == true {
            self.detach_pack(id, busy, changed)?;
        }
        self.db
            .execute(
                "INSERT INTO user_packs(id,manifest) VALUES(?,?)
            ON CONFLICT(id) DO UPDATE SET manifest=excluded.manifest",
                params![id, raw],
            )
            .map_err(db_error)?;
        Ok(p)
    }
}
