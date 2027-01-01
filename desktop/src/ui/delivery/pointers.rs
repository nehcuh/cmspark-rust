//! A merge may name a validated worker excerpt instead of transcribing
//! it. Numbers expire with this exact merge. We store only expanded items.
use super::{handoff, work::Row};
use crate::Result;
use crate::store::delivery::evidence::{Item, Report, UNVERIFIED};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) const GUIDE: &str = r#"汇总可直接复用 reports 的原话。把 source、quote 两个字段一起换成对应的整数 extract，如 {"question":1,"extract":2,"text":"结论"}。extract 只是摘录序号。没有匹配时仍从 materials 逐字引用。"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Merge {
    items: Vec<Citation>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Citation {
    Literal(Item),
    Reused(Pointer),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pointer {
    question: usize,
    extract: usize,
    text: String,
}

pub(super) fn catalogue(rows: &[Row], sources: &[&str]) -> Result<Value> {
    let mut reports = handoff::extracts(rows, sources)?;
    let mut seen = BTreeSet::new();
    for group in reports.as_array_mut().ok_or(UNVERIFIED)? {
        let entries = group.as_array_mut().ok_or(UNVERIFIED)?;
        entries.retain_mut(|v| {
            if !seen.insert((v["source"].as_u64(), v["quote"].as_str().map(str::to_owned))) {
                return false;
            }
            v["extract"] = json!(seen.len());
            true
        });
    }
    Ok(reports)
}

pub(super) fn expand(raw: &str, rows: &[Row], sources: &[&str]) -> Result<Report> {
    let answer: Merge = serde_json::from_str(raw).map_err(|_| UNVERIFIED)?;
    let reports = catalogue(rows, sources)?;
    let mut items = vec![];
    for claim in answer.items {
        let item = match claim {
            Citation::Literal(i) => i,
            Citation::Reused(p) => {
                let excerpt = reports
                    .as_array()
                    .ok_or(UNVERIFIED)?
                    .iter()
                    .filter_map(Value::as_array)
                    .flatten()
                    .find(|v| v["extract"] == p.extract)
                    .ok_or_else(|| {
                        format!("第 {} 问引用了本次没有的摘录。请核对原件。", p.question)
                    })?;
                Item {
                    question: Some(p.question),
                    source: excerpt["source"].as_u64().ok_or(UNVERIFIED)? as usize,
                    quote: excerpt["quote"].as_str().ok_or(UNVERIFIED)?.to_owned(),
                    text: p.text,
                }
            }
        };
        items.push(item);
    }
    Ok(Report { items })
}
