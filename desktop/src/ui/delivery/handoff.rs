//! Only literal evidence from a selected source may cross a handoff. Never
//! promote "I did not see X" in a branch into a finding about all sources.
use super::work::Row;
use crate::Result;
use crate::store::delivery::evidence::{Item, validate};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::LazyLock;

pub(super) const GUIDE: &str = include_str!("claims.txt");
static ANCHOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(include_str!("anchors.txt").trim()).unwrap());

fn located(text: &str) -> impl Iterator<Item = (usize, &str)> {
    ANCHOR.find_iter(text).filter_map(|m| {
        let left = &text[..m.start()];
        let right = &text[m.end()..];
        // Never read a suffix of a longer number as an independent clock.
        if left.ends_with(|c: char| c.is_ascii_digit())
            || right.starts_with(|c: char| c.is_ascii_digit())
        {
            return None;
        }
        Some((m.start(), m.as_str()))
    })
}
fn anchors(text: &str) -> impl Iterator<Item = &str> {
    located(text).map(|(_, value)| value)
}
fn dimension(s: &str) -> &str {
    if s.contains([':', '：']) {
        "clock"
    } else if s.contains(['月', '-', '/']) {
        "date"
    } else {
        s.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ' ' | '　'))
    }
}
fn stamp(s: &str) -> String {
    s.replace('：', ":").replace([' ', '　'], "")
}

pub(super) fn inventory(sources: &[&str]) -> Value {
    let mut out = vec![];
    for (i, source) in sources.iter().enumerate() {
        let mut seen = BTreeSet::new();
        let facts = anchors(source)
            .filter(|x| seen.insert(*x))
            .take(24)
            .collect::<Vec<_>>();
        if !facts.is_empty() {
            out.push(json!({"source":i+1,"values":facts}));
        }
    }
    json!(out)
}

pub(super) fn extracts(rows: &[Row], sources: &[&str]) -> Result<Value> {
    let mut reports = Vec::new();
    for row in rows {
        validate(&row.items, sources)?;
        let mut seen = BTreeSet::new();
        let mut evidence = Vec::new();
        for item in &row.items {
            let quote = item.quote.trim();
            if seen.insert((item.source, quote)) {
                // A validated quote does not validate the worker's commentary.
                evidence.push(json!({"source":item.source,"quote":quote}));
            }
        }
        reports.push(evidence);
    }
    Ok(json!(reports))
}

fn unsupported_gap(text: &str) -> bool {
    [
        "未提及",
        "没有提及",
        "资料未说明",
        "材料未说明",
        "资料没有说明",
        "材料没有说明",
        "均未说明",
        "未提供任何",
        "没有任何记录",
        "完全没有记录",
        "无从判断",
        "未明确说明",
        "未给出任何",
        "缺少相关资料",
        "未见任何",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

// Deliberately narrow. Match an explicit state only for the same named
// subject. Don't equate a forecast with an event or a historical result
// with the current one.
fn status(clause: &str) -> Option<(&str, &'static str, bool)> {
    for (yes, no, kind) in [
        ("通过", "未通过", "检查"),
        ("通过", "失败", "检查"),
        ("已执行", "未执行", "执行"),
        ("已发送", "未发送", "发送"),
        ("已完成", "未完成", "完成"),
        ("已保留", "未保留", "保留"),
        ("会保留", "不会保留", "保留"),
        ("已授权", "未授权", "授权"),
        ("已撤销", "未撤销", "撤销"),
        ("可用", "不可用", "可用"),
    ] {
        for (suffix, positive) in [(no, false), (yes, true)] {
            if let Some(name) = clause.strip_suffix(suffix) {
                let name = name.trim_matches([' ', '：', ':', '“', '”']);
                if !name.is_empty() && !name.ends_with(['不', '未', '没']) {
                    return Some((name, kind, positive));
                }
            }
        }
    }
    None
}
fn clauses(s: &str) -> impl Iterator<Item = &str> {
    s.split(['。', '，', '；', ';', ',', '\n', '！'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

// Key by the qualified permission. “文件授权” and “网页授权” can have
// different lifetimes. A question, a correction or a negation is not a grant.
fn grant_state(part: &str) -> Option<(&str, bool)> {
    if [
        "此前",
        "旧版",
        "原来",
        "曾经",
        "改为",
        "若",
        "假如",
        "是否",
        "？",
        "?",
        "不是",
        "不等于",
        "并非",
        "并不",
        "不只",
        "不限",
        "不代表",
        "不意味着",
    ]
    .iter()
    .any(|s| part.contains(s))
    {
        return None;
    }
    let (offset, subject) = ["授权", "许可", "权限"]
        .iter()
        .filter_map(|s| part.find(s).map(|i| (i, *s)))
        .min()?;
    let (name, tail) = part.split_at(offset + subject.len());
    let single = [
        "仅本次有效",
        "只对本次有效",
        "仅限本次",
        "仅限一次",
        "只生效一次",
        "只授权一次",
        "不会保留",
        "仅对本轮有效",
        "仅本轮有效",
    ]
    .iter()
    .any(|s| tail.contains(s));
    let keep = [
        "会保留",
        "仍有效",
        "持续有效",
        "继续有效",
        "长期有效",
        "跨对话有效",
        "持续保留",
    ]
    .iter()
    .any(|s| tail.contains(s))
        && !tail.contains("不会保留")
        && !tail.contains("不再");
    (single || keep).then_some((name, !single))
}

fn recorded(token: &str) -> bool {
    token.starts_with(|c: char| c.is_ascii_digit())
}

pub(super) fn check(items: &[Item], sources: &[&str]) -> Result<()> {
    let mut states = std::collections::BTreeMap::new();
    for item in items {
        let source = sources[item.source - 1]; // caller checked the index and literal quote
        let q = item.quote.trim();
        for part in clauses(&item.text) {
            if unsupported_gap(part) && !q.contains(part) {
                return Err(format!(
                    "材料 {} 的局部摘录不能证明所有资料都缺证。请逐份核对，并把无法确定的事项单列为待核实。",
                    item.source
                ));
            }
            if let Some((name, state)) = grant_state(part) {
                if states
                    .insert((name, "有效期"), state)
                    .is_some_and(|x| x != state)
                    || clauses(q)
                        .filter_map(grant_state)
                        .any(|(n, s)| n == name && s != state)
                {
                    return Err(
                        "授权的持续范围前后不一致。请区分单次操作和授权有效期，逐项引用原话。"
                            .into(),
                    );
                }
            }
            if let Some((name, kind, state)) = status(part) {
                let prior = states.insert((name, kind), state);
                let reverse = clauses(q)
                    .filter_map(status)
                    .any(|(n, k, s)| n == name && k == kind && s != state);
                if reverse || prior.is_some_and(|x| x != state) {
                    return Err(format!(
                        "“{}”有相反的{}结论。请分开标明对象、时间或版本，并引用双方原话。",
                        name, kind
                    ));
                }
            }
        }
        for token in anchors(&item.text).filter(|t| recorded(t)) {
            let matches = |s: &str| anchors(s).any(|a| stamp(a) == stamp(token));
            if !matches(source)
                || (anchors(q).any(|x| dimension(x) == dimension(token)) && !matches(q))
            {
                return Err(format!(
                    "材料 {} 的原话与 {} 对不上。请核对事件、时间或数量后重试。",
                    item.source, token
                ));
            }
        }
    }
    Ok(())
}

// Do not rewrite an answer to make it look correct. Show omitted evidence
// separately, with the same source for both arms. Rebuilt on reopen and
// included when the user chooses to discuss a result.
pub(super) fn omitted(items: &[Item], sources: &[&str]) -> Vec<(usize, String)> {
    let mut extra = Vec::new();
    for (i, source) in sources.iter().enumerate() {
        let rows = items
            .iter()
            .filter(|x| x.source == i + 1)
            .collect::<Vec<_>>();
        let mut unique = BTreeSet::new();
        for line in source
            .split(char::is_control)
            .flat_map(|s| s.split("REDACTED"))
        {
            for sentence in line.split(['。', '；', ';']).map(str::trim) {
                if sentence.is_empty() || !unique.insert(sentence) {
                    continue;
                }
                // Preserve exact event times as well as quantity breakdowns
                // in the selected excerpt. Do not synthesize new claims.
                let mut end = 0;
                for (start, a) in located(sentence).filter(|(_, a)| recorded(a)) {
                    if rows.iter().any(|r| {
                        anchors(&r.text)
                            .chain(anchors(&r.quote))
                            .any(|x| stamp(x) == stamp(a))
                    }) {
                        continue;
                    }
                    if start < end {
                        continue;
                    }
                    let left = sentence[..start]
                        .char_indices()
                        .rev()
                        .nth(43)
                        .map_or(0, |(i, _)| i);
                    let tail = &sentence[start..];
                    end = start + tail.char_indices().nth(96).map_or(tail.len(), |(i, _)| i);
                    extra.push((i + 1, sentence[left..end].to_owned()));
                    if extra.len() == 12 {
                        return extra;
                    }
                }
            }
        }
    }
    extra
}
