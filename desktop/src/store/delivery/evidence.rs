//! Literal support for each claim, independent of the model that proposed it.
use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Item {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<usize>,
    pub source: usize,
    pub quote: String,
    pub text: String,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Report {
    pub items: Vec<Item>,
}
pub(crate) const UNVERIFIED: &str = "模型没有给出可逐条核对的来源，已停止。请核对材料或更换模型。";

const QUOTE_LIMIT: usize = 140;

// Neither a span of the redaction marker nor parts of two different
// messages constitute a source. Use the same units at selection and review.
fn fragments(text: &str) -> impl Iterator<Item = &str> {
    text.split(char::is_control)
        .flat_map(|line| line.split("REDACTED"))
        .flat_map(|line| line.split("【已截断】"))
}
pub(super) fn quotable(text: &str) -> bool {
    fragments(text).any(|part| {
        let mut previous = None;
        for (index, c) in part.chars().enumerate() {
            if c.is_alphanumeric() {
                if previous.is_some_and(|p: usize| index - p < QUOTE_LIMIT) {
                    return true;
                }
                previous = Some(index);
            }
        }
        false
    })
}

pub(crate) fn validate(items: &[Item], materials: &[&str]) -> Result<()> {
    if !(1..=8).contains(&items.len()) {
        return Err(UNVERIFIED.into());
    }
    let mut keys = BTreeSet::new();
    for i in items {
        let text = i.text.trim();
        let q = i.quote.trim();
        let m = i
            .source
            .checked_sub(1)
            .and_then(|n| materials.get(n))
            .ok_or(UNVERIFIED)?;
        if q.chars().filter(|c| c.is_alphanumeric()).count() < 2
            || q.chars().count() > QUOTE_LIMIT
            || !fragments(m).any(|part| part.contains(q))
            || i.quote.chars().any(char::is_control)
            || text.is_empty()
            || text.chars().count() > 280
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
            || !keys.insert((i.question, i.source, q, text))
        {
            return Err(UNVERIFIED.into());
        }
    }
    Ok(())
}

pub(crate) fn coverage(items: &[Item], count: usize) -> Result<()> {
    if (1..=count).any(|n| !items.iter().any(|i| i.source == n)) {
        return Err("部分材料没有对应的引文，交付不完整。".into());
    }
    Ok(())
}
pub(crate) fn cited(goal: &str, raw: &str) -> Result<String> {
    let packet: serde_json::Value = serde_json::from_str(goal).map_err(|_| UNVERIFIED)?;
    let materials = packet["materials"].as_array().ok_or(UNVERIFIED)?;
    let refs = materials
        .iter()
        .map(|m| m["text"].as_str().ok_or(UNVERIFIED))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut report: Report = serde_json::from_str(raw).map_err(|_| UNVERIFIED)?;
    validate(&report.items, &refs)?;
    coverage(&report.items, refs.len())?;
    let goal = packet["instruction"].as_str().unwrap_or("");
    let questions = super::answers::questions(goal);
    super::answers::organize(&mut report.items, &questions)?;
    super::answers::check_selection(&report.items, &questions, &refs)?;
    for i in &report.items {
        let source = refs[i.source - 1];
        super::identity::check(source, &i.quote, &i.text)
            .map_err(|e| format!("材料 {} · {e}", i.source))?;
        super::answers::check_limits(i, source)?;
        super::answers::check_operation(i, source, &questions, goal)?;
    }
    let mut prev = None;
    Ok(report
        .items
        .iter()
        .enumerate()
        .map(|(idx, i)| {
            let mut heading = super::answers::heading(i, &questions, prev);
            if prev != i.question || idx == 0 {
                let same = report
                    .items
                    .iter()
                    .filter(|r| r.question == i.question)
                    .collect::<Vec<_>>();
                let q = super::answers::question(i, &questions, goal);
                let mut alerts = super::answers::doubts(q, &same, &refs);
                alerts.extend(super::requirements::dependency_doubts(
                    &questions,
                    &report.items,
                    i.question.unwrap_or(1),
                ));
                if !alerts.is_empty() {
                    heading.push_str(&format!("请核对 · {}\n", alerts.join("；")));
                }
            }
            prev = i.question;
            let limit = super::answers::notes(i, refs[i.source - 1], &questions, goal);
            format!(
                "{heading}{}\n材料 {} · “{}”{limit}",
                i.text.trim(),
                i.source,
                i.quote.trim()
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n"))
}
#[test]
fn no_partial_or_cross_document_claims() {
    let goal = r#"{"materials":[{"text":"项目已上线"},{"text":"周五交付"}]}"#;
    let first = serde_json::json!({"source":1,"quote":"已上线","text":"状态已更新"});
    let second = serde_json::json!({"source":2,"quote":"周五","text":"周五交付"});
    assert!(cited(goal, &serde_json::json!({"items":[first]}).to_string()).is_err());
    assert!(
        cited(
            goal,
            &serde_json::json!({"items":[first,second]}).to_string()
        )
        .unwrap()
        .contains("材料 2 · “周五”")
    );
    let wrong = serde_json::json!({"source":2,"quote":"已上线","text":"张冠李戴"});
    assert!(
        cited(
            goal,
            &serde_json::json!({"items":[first,wrong]}).to_string()
        )
        .is_err()
    );
}

#[test]
fn eligibility_matches_the_single_line_quote_budget_and_masks_placeholders() {
    assert!(!quotable("好！\n[REDACTED]\n。"));
    assert!(!quotable("X\nY"));
    assert!(quotable("A[REDACTED]B\n周报"));
    assert!(!quotable(&format!("一{}二", " ".repeat(139))));
    assert!(quotable(&format!("一{}二", " ".repeat(138))));
    let item = Item {
        question: None,
        source: 1,
        quote: "RED".into(),
        text: "待确认".into(),
    };
    assert!(validate(&[item], &["[REDACTED] 正文"]).is_err());
}

#[test]
fn multiple_sources_may_support_the_same_multiline_conclusion() {
    let goal = r#"{"materials":[{"text":"周报一"},{"text":"周报二"}]}"#;
    let item = serde_json::json!({"source":1,"quote":"周报一","text":"时间\n待确认"});
    let other = serde_json::json!({"source":2,"quote":"周报二","text":"时间\n待确认"});
    let report = serde_json::json!({"items":[item,other]});
    assert_eq!(
        cited(goal, &report.to_string())
            .unwrap()
            .matches("待确认")
            .count(),
        2
    );
    assert!(
        cited(
            goal,
            &serde_json::json!({"items":[item,other,item]}).to_string()
        )
        .is_err()
    );
}

#[test]
fn saved_delivery_rechecks_identity_questions_and_qualifiers() {
    let goal = r#"{"instruction":"哪个请求继续？什么时候可提交？","materials":[{"text":"请求 #9 继续。交付 #11 已暂停。只有核对后才可提交。"}]}"#;
    let run = |id: &str| {
        cited(
            goal,
            &serde_json::json!({"items":[
                {"question":2,"source":1,"quote":"可提交","text":"核对后可提交"},
                {"question":1,"source":1,"quote":"请求 #9 继续","text":id}
            ]})
            .to_string(),
        )
    };
    let body = run("请求 #9 继续").unwrap();
    assert!(body.starts_with("第 1 问") && body.contains("第 2 问"));
    assert!(body.contains("只有核对后才可提交"));
    assert!(run("交付 #9 继续").is_err());
}
