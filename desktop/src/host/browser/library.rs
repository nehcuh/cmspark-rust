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
    pub(super) fn run(self, db: &Store, thread: &str, args: &Value) -> crate::Result<Value> {
        let id = db.host_id(thread, false)?;
        let data = match self {
            Self::Fleet => return Err("invalid_command".into()),
            Self::Evidence(op) => op.run(db, thread, args)?,
            Self::Current => db.recall_page(id, args)?,
            Self::Threads => {
                // Workers never appear in host_search_rows. A delegated read also
                // excludes the requesting parent's index entry.
                let (_, owner) = db.board_owner(thread)?;
                recall::threads(&db.host_search_rows()?, &owner, args)?
            }
            Self::Knowledge => {
                let list = db.panel_list(false)?;
                recall::knowledge(list["docs"].as_array().ok_or(INVALID)?, args)?
            }
            Self::Sources => db.browser_sources(thread, args["observation_id"].as_str())?,
            Self::Install | Self::Experience => {
                db.save_reviewed_learning(matches!(self, Self::Install), args)?
            }
            Self::Skill => db.approved_skill(args["name"].as_str().ok_or(INVALID)?)?,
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
