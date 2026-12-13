use super::{DEVELOPMENT, Evidence, Result, Store, Value, collection, fields, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

fn items<'a>(candidate: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    candidate[key].as_array().into_iter().flatten()
}
fn field(e: &mut Evidence<'_>, name: &str, candidate: &Value) -> Result<Value> {
    let value = &candidate["value"];
    let kind = if collection(name) {
        "collection"
    } else {
        "scalar"
    };
    if value.is_null() {
        return Ok(json!({"type":kind,"state":"missing","reasons":["NO_CANDIDATE"],"sources":[]}));
    }
    let mut reasons = BTreeSet::from(["PILOT_CONTRACT_MISSING"]);
    let mut sources = BTreeMap::new();
    let mut cited = BTreeSet::new();
    let mut state = "unverified";
    let token = !matches!(
        name,
        "requirement.acceptance_criteria"
            | "story.acceptance_criteria"
            | "architecture.impact_note"
    );
    if items(candidate, "citations").next().is_none() {
        reasons.insert("NO_CITATIONS");
    }
    for coverage in [false, true] {
        for c in items(
            candidate,
            if coverage {
                "coverage_citations"
            } else {
                "citations"
            },
        ) {
            let Some(s) = e.source(c)?.filter(|s| s.exact(c)) else {
                reasons.insert("INVALID_OR_UNBOUND_CITATION");
                continue;
            };
            sources.insert(
                c["observation_id"].as_str().unwrap_or_default(),
                s.meta.clone(),
            );
            if s.stale {
                state = "stale";
                reasons.insert("STALE_SOURCE");
            }
            if s.meta["provenance"]["truncated"] == true {
                reasons.insert("BUSINESS_SOURCE_PARTIAL");
            }
            if !s.unchanged {
                reasons.insert("SOURCE_TRANSFORM_UNVERIFIED");
            }
            if !coverage {
                let item = if let Some(i) = c["member_index"].as_u64() {
                    cited.insert(i);
                    &value[i as usize]
                } else {
                    value
                };
                if !s.supports(c, item.as_str().unwrap_or_default(), token) {
                    reasons.insert("UNSUPPORTED_VALUE");
                }
            }
        }
    }
    if let Some(members) = value.as_array() {
        if cited.len() != members.len() {
            reasons.insert("UNCITED_MEMBER");
        }
        if items(candidate, "coverage_citations").next().is_none() {
            reasons.insert("COVERAGE_UNVERIFIED");
        }
    }
    Ok(
        json!({"type":kind,"state":state,"reasons":reasons,"sources":sources.into_values().collect::<Vec<_>>()}),
    )
}
pub(super) fn check(db: &Store, row: i64, draft: &Value) -> Result<Value> {
    let kind = draft["kind"].as_str().unwrap_or_default();
    let (names, rules) = fields(kind)?;
    let mut e = Evidence::new(db, row);
    let mut facts = json!({});
    let mut relations = json!({});
    let mut gaps = vec!["PILOT_CONTRACT_MISSING".to_string()];
    for name in names.split_ascii_whitespace() {
        let value = field(&mut e, name, &draft["fields"][name])?;
        if name != "code.pr_id" || value["state"] != "missing" {
            gaps.push(format!(
                "{name}:{}",
                value["state"].as_str().unwrap_or("unverified")
            ));
        }
        facts[name] = value;
    }
    for rule in rules.split_ascii_whitespace() {
        let mut reason = match rule {
            "story_requirement" => "STORY_SOURCE_UNVERIFIED",
            "criteria_cases" => "CRITERIA_MAPPING_UNVERIFIED",
            _ => "RELATION_UNVERIFIED",
        };
        for c in items(&draft["relations"][rule], "citations") {
            if !e.source(c)?.is_some_and(|s| s.exact(c)) {
                reason = "RELATION_CITATION_UNVERIFIED";
            }
        }
        relations[rule] = json!({"state":"unverified","reasons":[reason]});
        gaps.push(format!("{rule}:unverified"));
    }
    let has_story = draft["story_draft_text"]
        .as_str()
        .is_some_and(|v| !v.trim().is_empty());
    if kind == DEVELOPMENT {
        if !has_story {
            gaps.push("STORY_DRAFT_MISSING".into());
        }
        gaps.push("TESTS_NOT_PASSING".into());
    }
    Ok(
        json!({"draft":draft,"fields":facts,"relations":relations,"ready":false,"gaps":gaps,
       "untrusted":true,"coverage_basis":[],"draft_text_present":has_story,"checked_at":chrono::Utc::now().to_rfc3339()}),
    )
}

/// Escape Markdown delimiters, HTML and line breaks even inside table cells.
pub(in super::super) fn escape(s: &str) -> String {
    let mut output = String::new();
    for c in s.chars() {
        match c {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '\r' | '\n' => output.push_str("<br>"),
            chr if "\\\x60*_{}[]()#+.!|~-:".contains(chr) => {
                output.push('\\');
                output.push(chr);
            }
            _ => output.push(c),
        }
    }
    output
}
pub(super) fn render(view: &Value) -> String {
    let string = |v: &Value| escape(v.as_str().unwrap_or_default());
    let draft = &view["draft"];
    let mut output = format!(
        "# 待复核的材料草稿\n\n{}\n\n草稿编号 {} · 第 {} 版\n\n未绑定可核验的试点契约，不能判定材料齐备。\n\n| 字段 | 候选值 | 核对状态 | 原因 |\n| --- | --- | --- | --- |\n",
        string(&draft["title"]),
        string(&draft["id"]),
        draft["revision"]
    );
    let mut sources = BTreeMap::new();
    for (name, field) in view["fields"].as_object().into_iter().flatten() {
        let value = &draft["fields"][name]["value"];
        let display = if value.is_array() {
            escape(&value.to_string())
        } else {
            string(value)
        };
        let _ = writeln!(
            output,
            "| {} | {} | {} | {} |",
            escape(name),
            display,
            string(&field["state"]),
            escape(&field["reasons"].to_string())
        );
        for s in items(field, "sources") {
            sources.insert(string(&s["observation_id"]), s);
        }
    }
    output.push_str("\n## 关系\n");
    for (name, relation) in view["relations"].as_object().into_iter().flatten() {
        let _ = writeln!(
            output,
            "- {} · {}",
            escape(name),
            escape(&relation["reasons"].to_string())
        );
    }
    if draft["kind"] == DEVELOPMENT {
        let _ = writeln!(
            output,
            "\n## 故事草稿（尚未在平台创建）\n{}",
            string(&draft["story_draft_text"])
        );
    }
    output.push_str("\n## 待处理项\n");
    for gap in items(view, "gaps") {
        let _ = writeln!(output, "- {}", string(gap));
    }
    output.push_str("\n## 已核对文字的来源\n");
    for (id, s) in sources {
        let _ = writeln!(
            output,
            "- {} · {} · {}",
            id,
            string(&s["url"]),
            string(&s["observed_at"])
        );
    }
    output
}
