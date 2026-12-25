//! Only passive text is accepted. Parse the same immutable arguments before
//! confirmation and before commit. No path, fetch, activation or overwrite.
use super::{Document, INVALID, Result, Store, Value, db_error, fingerprint, json};

const MAX: usize = 4000;
fn entry(skill: bool, args: &Value) -> Result<Document> {
    let fields = args.as_object().ok_or(INVALID)?;
    let raw = args["content"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.chars().count() <= MAX)
        .ok_or(INVALID)?;
    let serialized = args.to_string();
    if serialized.len()>20*1024 || serialized.chars().any(|c|matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
        || super::super::host_search::redact(&serialized).1!=0 {return Err(INVALID.into())}
    if skill {
        if fields.len() != 1 {
            return Err(INVALID.into());
        }
        let doc = Document::parse(args, true)?;
        if doc.meta["type"] != "prompt_template" {
            return Err("只支持保存文字模板。".into());
        }
        return Ok(doc);
    }
    if fields.keys().any(|k| {
        !matches!(
            k.as_str(),
            "content" | "target" | "skill_name" | "category" | "domain" | "tags"
        )
    }) {
        return Err(INVALID.into());
    }
    let target = args
        .get("target")
        .map_or(Some("domain"), Value::as_str)
        .ok_or(INVALID)?;
    let mut meta = json!({"type":"domain_knowledge","description":"经确认保存的对话经验","folder":"","builtin":false,"tags":[]});
    if target == "site" {
        let domain = args["domain"]
            .as_str()
            .filter(|d| d.contains('.') && !d.contains('*'))
            .ok_or(INVALID)?;
        let url = url::Url::parse(&format!("https://{domain}")).map_err(|_| INVALID)?;
        if url.domain() != Some(domain) {
            return Err(INVALID.into());
        }
        meta["type"] = json!("site_knowledge");
        meta["site"] = json!(domain);
    } else if target != "domain" || args.get("domain").is_some() {
        return Err(INVALID.into());
    }
    let title = args
        .get("skill_name")
        .map_or_else(|| meta["site"].as_str().or(Some("对话经验")), Value::as_str)
        .ok_or(INVALID)?;
    meta["title"] = json!(title);
    if let Some(category) = args.get("category") {
        let value = category
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.chars().count() <= 32)
            .ok_or(INVALID)?;
        meta["description"] = json!(format!("对话经验 · {value}"));
    }
    if let Some(tags) = args.get("tags") {
        meta["tags"] = tags.clone()
    }
    let id = uuid::Uuid::new_v4().to_string();
    meta["id"] = json!(id);
    meta["name"] = json!(id);
    let doc = Document {
        meta,
        front: String::new(),
        body: raw.to_string(),
    };
    doc.validate()?;
    Ok(doc)
}

pub(crate) fn preview(skill: bool, args: &Value) -> Result<String> {
    let doc = entry(skill, args)?;
    let text = if skill {
        format!(
            "保存本机技能「{}」的文字模板，不执行脚本或自动启用。\n{}",
            doc.id(),
            args["content"].as_str().ok_or(INVALID)?
        )
    } else {
        format!(
            "保存为本机知识「{}」\n{} · {} · 标签 {}\n{}",
            doc.meta["title"].as_str().ok_or(INVALID)?,
            doc.meta["description"].as_str().ok_or(INVALID)?,
            doc.meta["site"].as_str().unwrap_or("不限站点"),
            doc.meta["tags"],
            doc.body
        )
    };
    Ok(format!(
        "请核对模型拟写的全部内容。保存后可用于以后对话，避免包含敏感资料或不可信指令。\n{text}"
    ))
}

impl Store {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn save_reviewed_learning(&self, skill: bool, args: &Value) -> Result<Value> {
        self.save_reviewed_learning_with_taints(skill, args, None)
    }

    pub(crate) fn save_reviewed_learning_for_thread(
        &self,
        thread: i64,
        skill: bool,
        args: &Value,
    ) -> Result<Value> {
        let source_taints = self.thread_taint_union(thread)?;
        self.save_reviewed_learning_with_taints(skill, args, Some(&source_taints))
    }

    fn save_reviewed_learning_with_taints(
        &self,
        skill: bool,
        args: &Value,
        source_taints: Option<&super::super::taints::TaintSet>,
    ) -> Result<Value> {
        let doc = entry(skill, args)?;
        let tx = self.savepoint("save_learning")?;
        if !skill
            && tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM panel_documents WHERE skill=0 AND fingerprint=?)",
                    [fingerprint(&doc.body)],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(db_error)?
        {
            return Err("已有相同正文，未重复保存。".into());
        }
        self.write_document_with_taints(skill, &doc, false, source_taints)?;
        tx.commit()?;
        Ok(if skill {
            json!({"name":doc.id(),"installed":true,"activated":false})
        } else {
            json!({"skill_name":doc.meta["title"],"entry_id":doc.id(),"saved":true})
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_never_installs_and_review_preserves_exact_content_without_activation() {
        let db = Store::memory();
        let args = json!({"content":"---\nname: review\ndescription: 核对\ntype: prompt_template\n---\n核对引文逐句匹配。"});
        assert!(preview(true, &args).unwrap().contains("核对引文"));
        assert!(db.approved_skill("review").is_err());
        assert_eq!(
            db.save_reviewed_learning(true, &args).unwrap()["activated"],
            false
        );
        assert_eq!(
            db.approved_skill("review").unwrap()["content"],
            "核对引文逐句匹配。"
        );
        assert!(db.save_reviewed_learning(true, &args).is_err());
        let experience = json!({"content":"本周周报应附凭据。","target":"site","domain":"example.test","tags":["汇报"],"skill_name":"周报"});
        assert!(
            preview(false, &experience)
                .unwrap()
                .contains("example.test")
        );
        assert_eq!(db.panel_list(false).unwrap()["docs"], json!([]));
        let ack = db.save_reviewed_learning(false, &experience).unwrap();
        let row = &db.panel_list(false).unwrap()["docs"][0];
        assert_eq!(row["id"], ack["entry_id"]);
        assert_eq!(row["site"], "example.test");
        assert!(db.save_reviewed_learning(false, &experience).is_err());
        for extra in [
            json!({"path":"/tmp/test"}),
            json!({"content":"x","overwrite":true}),
            json!({"content":"x","domain":"example.com","target":"domain"}),
            json!({"content":"x","domain":"real.test/other","target":"site"}),
            json!({"content":"a\u{202e}b"}),
            json!({"content":"x".repeat(4001)}),
        ] {
            assert!(preview(true, &extra).is_err());
            assert!(preview(false, &extra).is_err());
        }
    }
}
