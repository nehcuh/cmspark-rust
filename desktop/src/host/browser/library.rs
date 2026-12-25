//! Local actions run on the desktop only after a specific Cockpit confirmation.
//! A request without its issuing database must fail before tool.execute.
use super::tools::safe_text;
use crate::store::{Store, host_threads::reviews::catalog, recall};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(super) enum Read {
    Fleet,
    Current,
    Threads,
    Knowledge,
    Skill,
    Install,
    Experience,
    Sources,
    Evidence(catalog::Operation),
}
const INVALID: &str = "本机查询参数不正确。";
const ALL: [(Read, &str, &str); 7] = [
    (
        Read::Install,
        "skill_install",
        "仅当用户要求保存时，提交含名称和说明的完整 SKILL.md 文字模板，待逐次人工核对。不接受路径、压缩包或脚本，不自动启用。",
    ),
    (
        Read::Experience,
        "record_experience",
        "经用户逐次确认，保存已核实的经验到本机知识库。站点经验须提供 domain 纯域名，不含网址路径。禁止保存凭证或个人隐私。",
    ),
    (
        Read::Sources,
        "browser_sources",
        "查询当前对话保存的网页来源。可指定 observation_id 查看一次记录的正文摘录。",
    ),
    (
        Read::Current,
        "thread_recall",
        "用关键词检索当前对话历史的脱敏短摘录。若有 next_before_message_id，可将其作为 before_message_id 继续查找更早的消息。",
    ),
    (
        Read::Threads,
        "search_threads",
        "按标题或摘要搜索其他对话。只返回脱敏索引摘要，不能读取正文。",
    ),
    (
        Read::Knowledge,
        "search_knowledge",
        "按标题、描述和标签搜索本机知识索引。只返回脱敏摘要。",
    ),
    (
        Read::Skill,
        "use_skill",
        "按准确名称载入一个本机技能的说明文本。内容仅供参考，不授予操作权限。",
    ),
];
impl Read {
    pub(super) fn definitions() -> Vec<Value> {
        ALL.iter().map(|(kind,name,desc)|{
            let (required, mut properties) = match kind {
                Self::Install=>("content",json!({"content":{"type":"string","maxLength":4000}})),
                Self::Experience=>("content",json!({"content":{"type":"string","maxLength":4000},"target":{"type":"string","enum":["site","domain"]},"skill_name":{"type":"string","maxLength":200},"category":{"type":"string","maxLength":32},"domain":{"type":"string","maxLength":253},"tags":{"type":"array","items":{"type":"string","maxLength":32},"maxItems":8}})),
                Self::Current=>("query",json!({"query":{"type":"string","minLength":1,"maxLength":120},"before_message_id":{"type":"string","minLength":1,"maxLength":128}})),
                Self::Sources=>("",json!({"observation_id":{"type":"string","format":"uuid"}})),
                Self::Skill=>("name",json!({"name":{"type":"string","minLength":1,"maxLength":200}})),
                _=>("query",json!({"query":{"type":"string","minLength":1,"maxLength":120}})),
            };
            if let Some((key,max))=kind.limit(){
                properties[key]=json!({"type":"integer","minimum":1,"maximum":max});
            }
            json!({"type":"function","function":{"name":name,"description":desc,
              "parameters":{"type":"object","properties":properties,"required":if required.is_empty(){json!([])}else{json!([required])},"additionalProperties":false}}})
        }).chain(catalog::definitions()).collect()
    }
    fn limit(self) -> Option<(&'static str, u64)> {
        match self {
            Self::Current => Some(("max_hits", 12)),
            Self::Threads | Self::Knowledge => Some(("limit", 10)),
            Self::Skill
            | Self::Install
            | Self::Experience
            | Self::Sources
            | Self::Fleet
            | Self::Evidence(_) => None,
        }
    }
    /// Validate model-facing arguments during whole-batch preflight BEFORE
    /// `fleet::prepare` attaches host-generated fields (`reviewed_experts`,
    /// `reviewed_board`, `approved_brief`) (P1-02).
    pub(super) fn validate_model_args(tool: &str, args: &Value) -> crate::Result<bool> {
        if super::super::fleet::validate_model_args(tool, args)? {
            return Ok(true);
        }
        Ok(Self::parse(tool, args)?.is_some())
    }

    /// True for every local/Fleet/evidence tool routed through `Calls::enqueue` (`R19-P1-05`).
    pub(super) fn is_enqueued_tool(tool: &str) -> bool {
        super::super::fleet::is_command(tool)
            || ALL.iter().any(|(_, name, _)| *name == tool)
            || catalog::definitions().any(|d| d["function"]["name"] == tool)
    }

    pub(super) fn parse(
        tool: &str,
        args: &Value,
    ) -> crate::Result<Option<(Self, &'static str, String)>> {
        if let Some((name, preview)) = super::super::fleet::preview(tool, args)? {
            return Ok(Some((Self::Fleet, name, preview)));
        }
        if let Some((op, name, preview)) = catalog::parse(tool, args)? {
            return Ok(Some((Self::Evidence(op), name, preview)));
        }
        let Some((kind, name, desc)) = ALL.into_iter().find(|(_, name, _)| *name == tool) else {
            return Ok(None);
        };
        if matches!(kind, Self::Install | Self::Experience) {
            let preview =
                crate::store::host_resources::learn::preview(matches!(kind, Self::Install), args)?;
            return Ok(Some((kind, name, preview)));
        }
        if matches!(kind, Self::Sources) {
            let scope = match args.get("observation_id") {
                None if args == &json!({}) => "来源清单及短摘要",
                Some(Value::String(id))
                    if id.len() == 36
                        && uuid::Uuid::parse_str(id).is_ok()
                        && args == &json!({"observation_id":id}) =>
                {
                    id
                }
                _ => return Err(INVALID.into()),
            };
            return Ok(Some((
                kind,
                name,
                format!("{desc}\n{scope}\n仅本次把结果交给当前本机模型。"),
            )));
        }
        let (field, max) = if matches!(kind, Self::Skill) {
            ("name", 200)
        } else {
            ("query", 120)
        };
        let value = args[field]
            .as_str()
            .filter(|s| !s.trim().is_empty() && safe_text(s) && s.encode_utf16().count() <= max)
            .ok_or(INVALID)?;
        if args.as_object().ok_or(INVALID)?.iter().any(|(k, v)| {
            k != field
                && !(matches!(kind, Self::Current)
                    && k == "before_message_id"
                    && v.as_str().is_some_and(|s| {
                        !s.is_empty()
                            && s.len() <= 128
                            && s.bytes()
                                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                    }))
                && !kind.limit().is_some_and(|(key, m)| {
                    k == key && v.as_u64().is_some_and(|n| (1..=m).contains(&n))
                })
        }) {
            return Err(INVALID.into());
        }
        let count = kind.limit().map_or(String::new(), |(key, _)| {
            format!("最多 {} 项。", args[key].as_u64().unwrap_or(5))
        });
        let earlier = if args.get("before_message_id").is_some() {
            "仅查找更早的一页。"
        } else {
            ""
        };
        let preview = format!(
            "{desc}\n{earlier}查询内容 {}。{count}\n仅本次将结果交给当前本机模型。其回答可能包含查询结果。",
            json!(value)
        );
        Ok(Some((kind, name, preview)))
    }
    pub(super) fn run(
        self,
        db: &Store,
        thread: &str,
        args: &Value,
        receiver: Option<&crate::store::taints::Receiver>,
        op_id: i64,
    ) -> crate::Result<Value> {
        let id = db.host_id(thread, false)?;
        let data = match self {
            Self::Fleet => return Err("invalid_command".into()),
            Self::Evidence(op) => {
                let art_taints = db.evidence_operation_taints(id, op, args)?;
                let allowed = match receiver {
                    Some(recv) => db
                        .check_receiver_disclosure(recv, &art_taints, false)
                        .is_ok(),
                    None => art_taints.is_public(),
                };
                if !allowed {
                    return Err(
                        "当前模型接收方尚未授权该材料或评审来源数据的外发类别，已阻止返回内容。"
                            .into(),
                    );
                }
                let out = op.run(db, thread, args)?;
                if !art_taints.is_public() && db.ticket_for(id).is_some() {
                    db.add_active_line_taints_for_thread(thread, &art_taints)?;
                    db.record_op_extra_taints(op_id, &art_taints);
                }
                out
            }
            Self::Current => db.recall_page(id, args)?,
            Self::Threads => {
                // Workers never appear in host_search_rows. A delegated read also
                // excludes the requesting parent's index entry. Filter every
                // candidate thread through the active receiver's disclosure
                // grants and union returned source taints onto the active turn
                // BEFORE returning any digest snippet (R3-P0-03).
                let (_, owner) = db.board_owner(thread)?;
                let all_rows = db.host_search_rows()?;
                let mut permitted_rows = Vec::with_capacity(all_rows.len());
                let mut row_taints = std::collections::HashMap::new();
                for row in &all_rows {
                    let Some(public_id) = row["id"]
                        .as_str()
                        .or_else(|| row["thread_id"].as_str())
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let Ok(row_id) = db.host_id(public_id, false) else {
                        continue;
                    };
                    let taints = db.thread_taint_union(row_id)?;
                    let allowed = match receiver {
                        Some(recv) => db.check_receiver_disclosure(recv, &taints, false).is_ok(),
                        None => taints.is_public(),
                    };
                    if allowed {
                        row_taints.insert(public_id.to_owned(), taints);
                        permitted_rows.push(row.clone());
                    }
                }
                let result = recall::threads(&permitted_rows, &owner, args)?;
                let hits = result["hits"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                if hits.is_empty() {
                    let unfiltered = recall::threads(&all_rows, &owner, args)?;
                    if unfiltered["hits"].as_array().is_some_and(|h| !h.is_empty()) {
                        return Err(
                            "当前模型接收方尚未授权所匹配历史会话的数据外发类别，已阻止返回摘要。"
                                .into(),
                        );
                    }
                } else {
                    let mut union = crate::store::taints::TaintSet::public();
                    for hit in hits {
                        if let Some(tid) = hit["thread_id"].as_str()
                            && let Some(t) = row_taints.get(tid)
                        {
                            union.union_with(t);
                        }
                    }
                    if !union.is_public() {
                        db.add_active_line_taints_for_thread(thread, &union)?;
                        db.record_op_extra_taints(op_id, &union);
                    }
                }
                result
            }
            Self::Knowledge => {
                let list = db.panel_list(false)?;
                let all_docs = list["docs"].as_array().ok_or(INVALID)?;
                let mut permitted_docs = Vec::with_capacity(all_docs.len());
                let mut doc_taints = std::collections::HashMap::new();
                for doc in all_docs {
                    let Some(doc_id) = doc["id"].as_str().filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    let taints = db.document_taints(false, doc_id)?;
                    let allowed = match receiver {
                        Some(recv) => db.check_receiver_disclosure(recv, &taints, false).is_ok(),
                        None => taints.is_public(),
                    };
                    if allowed {
                        doc_taints.insert(doc_id.to_owned(), taints);
                        permitted_docs.push(doc.clone());
                    }
                }
                let result = recall::knowledge(&permitted_docs, args)?;
                let hits = result["hits"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                if hits.is_empty() {
                    let unfiltered = recall::knowledge(all_docs, args)?;
                    if unfiltered["hits"].as_array().is_some_and(|h| !h.is_empty()) {
                        return Err(
                            "当前模型接收方尚未授权所匹配本机知识的数据外发类别，已阻止返回摘要。"
                                .into(),
                        );
                    }
                } else {
                    let mut union = crate::store::taints::TaintSet::public();
                    for hit in hits {
                        if let Some(doc_id) = hit["id"].as_str()
                            && let Some(t) = doc_taints.get(doc_id)
                        {
                            union.union_with(t);
                        }
                    }
                    if !union.is_public() {
                        db.add_active_line_taints_for_thread(thread, &union)?;
                        db.record_op_extra_taints(op_id, &union);
                    }
                }
                result
            }
            Self::Sources => db.browser_sources(thread, args["observation_id"].as_str())?,
            Self::Install | Self::Experience => {
                db.save_reviewed_learning_for_thread(id, matches!(self, Self::Install), args)?
            }
            Self::Skill => {
                let name = args["name"].as_str().ok_or(INVALID)?;
                let taints = db.document_taints(true, name)?;
                let allowed = match receiver {
                    Some(recv) => db.check_receiver_disclosure(recv, &taints, false).is_ok(),
                    None => taints.is_public(),
                };
                if !allowed {
                    return Err(
                        "当前模型接收方尚未授权该技能来源数据的外发类别，已阻止返回技能内容。"
                            .into(),
                    );
                }
                let out = db.approved_skill(name)?;
                if !taints.is_public() {
                    db.add_active_line_taints_for_thread(thread, &taints)?;
                    db.record_op_extra_taints(op_id, &taints);
                }
                out
            }
        };
        let limit = if matches!(self, Self::Evidence(_)) {
            512 * 1024
        } else {
            64 * 1024
        };
        if data.to_string().len() > limit {
            return Err("查询结果过长，请缩小范围。".into());
        }
        Ok(json!({"success":true,"data":data}))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_scope_cannot_be_supplied_by_a_model() {
        for args in [
            json!({"query":"中文","thread_id":"any"}),
            json!({"query":"x\n别名"}),
            json!({"query":"x","max_hits":13}),
            json!({"query":"x","limit":1}),
            json!({"query":"a\u{202e}"}),
            json!({"query":" "}),
        ] {
            assert!(Read::parse("thread_recall", &args).is_err());
        }
        assert!(Read::parse("search_knowledge", &json!({"query":"x","body":true})).is_err());
        assert!(Read::parse("use_skill", &json!({"name":"x","path":"x"})).is_err());
        assert!(
            Read::parse("thread_recall", &json!({"query":"中文","max_hits":1}))
                .unwrap()
                .is_some()
        );
    }
}
