//! The native picker and the paired meeting panel share one passive catalog.
//! IDs stay local. Only explicitly selected entries yield text.
use super::{INVALID, MISSING, Result, Store, Value, document, json};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MinutesEntry {
    pub kind: String,
    pub id: String,
    pub name: String,
}

const TOO_LONG: &str = "会议资料过长，请拆分后重新选择。";

pub(crate) fn minutes_text(raw: &str, markdown: bool) -> Result<&str> {
    if raw.encode_utf16().count() > 140_000 {
        return Err(TOO_LONG.into());
    }
    if raw.chars().any(|c| {
        c.is_control() && !matches!(c, '\n' | '\r' | '\t')
            || matches!(c,'\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) || crate::library::policy::sensitive(&raw.to_lowercase())
    {
        return Err("会议资料含敏感信息或不可见控制字符，请核对后再添加。".into());
    }
    let body = if markdown {
        crate::markdown::split(raw).ok_or(INVALID)?.1
    } else {
        raw
    }
    .trim();
    if body.is_empty() {
        return Err("所选资料没有可用的正文。".into());
    }
    if body.encode_utf16().count() > 100_000 {
        return Err(TOO_LONG.into());
    }
    Ok(body)
}

fn label(value: &str, max: usize) -> Result<()> {
    if value.trim().is_empty() || value.encode_utf16().count() > max {
        return Err(INVALID.into());
    }
    document::label(value, 200)
}

impl Store {
    pub(crate) fn minutes_catalog(&self) -> Result<Vec<MinutesEntry>> {
        let mut rows = Vec::new();
        for (kind, list) in [("skill", "skills"), ("knowledge", "docs")] {
            let response = self
                .host_resources(&json!({"type":format!("{kind}.list")}))?
                .response;
            for doc in response[list].as_array().ok_or(INVALID)? {
                if rows.len() >= 1024 {
                    return Err(TOO_LONG.into());
                }
                let id = super::required(doc, "id")?;
                let name = doc["title"].as_str().ok_or(INVALID)?;
                label(id, 256)?;
                label(name, 255)?;
                rows.push(MinutesEntry {
                    kind: kind.into(),
                    id: id.into(),
                    name: name.into(),
                });
            }
        }
        Ok(rows)
    }

    pub(crate) fn minutes_material(&self, entry: &MinutesEntry) -> Result<Value> {
        label(&entry.name, 255)?;
        label(&entry.id, 256)?;
        let request = match entry.kind.as_str() {
            "skill" => json!({"type":"skill.export","skill_name":entry.id}),
            "knowledge" => json!({"type":"knowledge.export","id":entry.id,"user_gesture":true}),
            _ => return Err(MISSING.into()),
        };
        let response = self.export_resource(&request, Some(&entry.name))?;
        let body = minutes_text(response["content"].as_str().ok_or(INVALID)?, true)?;
        Ok(json!({"kind":entry.kind,"name":entry.name,"text":body}))
    }

    pub(crate) fn minutes_material_with_taints(
        &self,
        entry: &MinutesEntry,
    ) -> Result<(Value, crate::store::taints::TaintSet)> {
        let mut item = self.minutes_material(entry)?;
        let taints = self.document_taints(entry.kind == "skill", &entry.id)?;
        item["source_taints"] = json!(taints.to_mask());
        Ok((item, taints))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import(db: &Store, body: &str) -> MinutesEntry {
        let response = db
            .host_resources(&json!({
                "type":"knowledge.import", "content":body, "title":"项目背景", "user_gesture":true
            }))
            .unwrap()
            .response;
        MinutesEntry {
            id: response["imported"]["id"].as_str().unwrap().into(),
            name: "项目背景".into(),
            kind: "knowledge".into(),
        }
    }

    #[test]
    fn minutes_catalog_shares_passive_documents_and_exports_only_selected_text() {
        let db = Store::memory();
        assert!(db.minutes_catalog().unwrap().is_empty());
        db.host_resources(&json!({"type":"skill.import",
            "content":"---\nname: minutes-check\ntitle: 核对决策\ndescription: LOCAL-ONLY\n---\n列出仍需确认的决策。\n"
        })).unwrap();
        let a = import(&db, "原文 A");
        let b = import(&db, "原文 B");
        let rows = db.minutes_catalog().unwrap();
        assert_eq!(rows.len(), 3);
        assert_ne!(a.id, b.id);
        assert_eq!(&rows[1..], &[a, b]);
        assert_eq!(
            db.minutes_material(&rows[0]).unwrap(),
            json!({
                "kind":"skill","name":"核对决策","text":"列出仍需确认的决策。"
            })
        );
        assert_eq!(
            db.minutes_material(&rows[2]).unwrap(),
            json!({
                "kind":"knowledge","name":"项目背景","text":"原文 B"
            })
        );
        let mut forged = rows[1].clone();
        forged.kind = "skill".into();
        assert!(db.minutes_material(&forged).is_err());
        forged.kind = "other".into();
        assert!(db.minutes_material(&forged).is_err());
        assert!(
            db.host_resources(&json!({"type":"knowledge.export","id":rows[2].id}))
                .is_err()
        );
    }

    #[test]
    fn minutes_material_rejects_changed_titles_missing_rows_and_unsafe_content() {
        let db = Store::memory();
        let row = import(&db, "合成背景");
        db.host_resources(&json!({"type":"knowledge.update","id":row.id,
            "title":"另一个标题","user_gesture":true}))
            .unwrap();
        assert!(db.minutes_material(&row).is_err());
        let current = db.minutes_catalog().unwrap().remove(0);
        assert_eq!(db.minutes_material(&current).unwrap()["name"], "另一个标题");
        db.host_resources(&json!({"type":"knowledge.delete","id":row.id,"user_gesture":true}))
            .unwrap();
        assert!(db.minutes_material(&current).is_err());
        let long = import(&db, &"🚀".repeat(50_001));
        assert!(db.minutes_material(&long).is_err());
        let unsafe_text = import(&db, "标题\u{202e}正文");
        assert!(db.minutes_material(&unsafe_text).is_err());
        db.db
            .execute(
                "UPDATE panel_documents SET body=? WHERE id=?",
                ["-----BEGIN PRIVATE KEY-----", &long.id],
            )
            .unwrap();
        assert!(db.minutes_material(&long).is_err());
        db.db
            .execute(
                "UPDATE panel_documents SET metadata='{}' WHERE id=?",
                [&long.id],
            )
            .unwrap();
        assert!(db.minutes_catalog().is_err());
    }
}
