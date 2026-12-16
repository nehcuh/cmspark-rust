//! Literal support for each claim, independent of the model that proposed it.
use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Item {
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
            || q.chars().count() > 140
            || q.contains("REDACTED")
            || !m.contains(q)
            || q.chars().any(char::is_control)
            || text.is_empty()
            || text.chars().count() > 280
            || text.chars().any(char::is_control)
            || !keys.insert(text)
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
    let report: Report = serde_json::from_str(raw).map_err(|_| UNVERIFIED)?;
    validate(&report.items, &refs)?;
    coverage(&report.items, refs.len())?;
    Ok(report
        .items
        .into_iter()
        .map(|i| {
            format!(
                "{}\n材料 {} · “{}”",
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
