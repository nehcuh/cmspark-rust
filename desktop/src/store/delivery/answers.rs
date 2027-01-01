//! A question number is a position in the user's brief. It must never be
//! resolved as a source, a task identifier or a grant.
use super::evidence::Item;
use crate::Result;
use regex::Regex;
use std::sync::LazyLock;

mod conditions;
pub(super) mod support;

pub(crate) const GUIDE: &str = include_str!("answers.txt");

pub(crate) fn schema(count: usize) -> String {
    if count == 0 {
        return r#"只返回 JSON {"items":[{"source":1,"quote":"连续原话","text":"结论"}]}。"#.into();
    }
    let mut items = Vec::new();
    for n in 1..=count {
        items.push(serde_json::json!({"question":n,"source":1,"quote":"连续原话","text":"结论"}));
    }
    let example = serde_json::json!({"items":items});
    format!(
        "只返回 JSON。严格填写以下 {count} 问的答案，每条都要有整数 question。示例中的 source 要改为真实材料序号。一个问题有多处依据时可重复题号。{example}"
    )
}
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*(?:[（(]?[0-9一二三四五六七八九十]+[.．、)）]|[-*•][ \t]+|[①-⑳])")
        .unwrap()
});

// Keep qualifiers in the original goal. Split only clear questions or an
// explicit list. Quotes and query strings can contain punctuation as data.
pub(crate) fn questions(goal: &str) -> Vec<&str> {
    let mut result = Vec::new();
    let mut start = 0;
    let mut closing = None;
    for (i, c) in goal.char_indices() {
        if let Some(end) = closing {
            if c == end {
                closing = None;
            }
            continue;
        }
        closing = match c {
            '“' => Some('”'),
            '「' => Some('」'),
            '"' | '`' => Some(c),
            _ => None,
        };
        if !matches!(c, '？' | '?') {
            continue;
        }
        let end = i + c.len_utf8();
        if c == '?'
            && goal[..i]
                .rsplit(char::is_whitespace)
                .next()
                .is_some_and(|token| token.contains("://"))
        {
            continue;
        }
        let part = goal[start..end].trim();
        if part.chars().any(char::is_alphanumeric) {
            result.push(part);
        }
        start = end;
    }
    let indices = NUMBERED
        .find_iter(goal)
        .map(|m| m.start())
        .collect::<Vec<_>>();
    if indices.len() > result.len() && indices.len() >= 2 {
        result = indices
            .iter()
            .enumerate()
            .map(|(n, &i)| goal[i..indices.get(n + 1).copied().unwrap_or(goal.len())].trim())
            .collect();
    } else if !result.is_empty() {
        let tail = goal[start..].trim();
        if ["请列出", "请说明", "还要", "另请", "并列出", "再核对"]
            .iter()
            .any(|v| tail.starts_with(v))
        {
            result.push(tail);
        }
    }
    // Never require more rows than the protocol allows, or silently drop
    // excess questions. Keep the full free-text goal in that case.
    if !(2..=8).contains(&result.len()) {
        return vec![];
    }
    result
}

// A preamble can narrow every item in a numbered brief. Keep shared
// instructions, never an earlier question or its answer.
pub(crate) fn preamble(goal: &str) -> &str {
    let Some(first) = NUMBERED.find(goal) else {
        return "";
    };
    let heading = goal[..first.start()].trim();
    if heading.contains(['？', '?']) || NUMBERED.find_iter(goal).count() < 2 {
        ""
    } else {
        heading
    }
}

pub(crate) fn organize(items: &mut [Item], questions: &[&str]) -> Result<()> {
    if questions.is_empty() {
        if items.iter().any(|i| i.question.is_some_and(|q| q != 1)) {
            return Err("本次没有分问编号，请按原要求核对。".into());
        }
        return Ok(());
    }
    if items
        .iter()
        .any(|i| !matches!(i.question,Some(q) if (1..=questions.len()).contains(&q)))
    {
        return Err(format!(
            "答案未对应本次的 {} 个问题。请逐问标明题号、结论和原话。",
            questions.len()
        ));
    }
    for (i, q) in questions.iter().enumerate() {
        let number = i + 1;
        let answered = items.iter().any(|row| {
            let t = row
                .text
                .trim()
                .trim_end_matches(['。', '！', '?', '？'])
                .trim();
            row.question == Some(number)
                && !matches!(
                    t,
                    "待确认" | "待核实" | "不详" | "未知" | "见上" | "同上" | "略"
                )
                && t != q.trim_end_matches(['?', '？'])
                && t.chars().any(char::is_alphanumeric)
        });
        if answered {
            let citations = items
                .iter()
                .filter(|i| i.question == Some(number))
                .map(|i| i.quote.as_str())
                .collect::<Vec<_>>();
            if !super::identity::refers_to_question(q, &citations) {
                return Err(format!(
                    "第 {number} 问的引文缺少对应编号，请核对对象和原话。"
                ));
            }
        }
        if !answered {
            return Err(format!(
                "第 {number} 问没有具体回答「{}」。请补充依据，或写清待核实的事项。",
                q.chars().take(45).collect::<String>()
            ));
        }
    }
    items.sort_by_key(|row| row.question);
    Ok(())
}

pub(crate) fn heading(item: &Item, questions: &[&str], previous: Option<usize>) -> String {
    if let Some(n) = item.question
        && previous != Some(n)
        && let Some(q) = n.checked_sub(1).and_then(|i| questions.get(i))
    {
        return format!("第 {n} 问 · {q}\n");
    }
    String::new()
}

// Only use the actual sentence that contains the literal quote. No sentence
// can cross a message boundary, a redaction or an unrelated source.
pub(crate) fn context<'a>(source: &'a str, quote: &str) -> Vec<&'a str> {
    let quote = quote.trim();
    if quote.is_empty() {
        return Vec::new();
    }
    let mut matches = vec![];
    for s in source
        .split(char::is_control)
        .flat_map(|s| s.split("REDACTED"))
        .flat_map(|s| s.split("【已截断】"))
    {
        for (pos, _) in s.match_indices(quote) {
            let delimiters = ['。', '！', '？', ';', '；'];
            let first = if quote.starts_with(delimiters) {
                pos
            } else {
                s[..pos]
                    .rfind(delimiters)
                    .map_or(0, |i| i + s[i..].chars().next().unwrap().len_utf8())
            };
            let end = pos + quote.len();
            let last = if quote.ends_with(delimiters) {
                end
            } else {
                s[end..].find(delimiters).map_or(s.len(), |i| end + i)
            };
            let span = s[first..last].trim();
            if !matches.contains(&span) {
                matches.push(span);
            }
            if matches.len() == 3 {
                return matches;
            }
        }
    }
    matches
}

fn restricted(s: &str) -> bool {
    [
        "只有",
        "除非",
        "仅在",
        "仅限",
        "只收到",
        "仅收到",
        "只发",
        "仅发",
        "仅含",
        "只包含",
        "可取消",
        "可以取消",
        "可选",
        "仅当",
        "限于",
        "才可",
        "才能",
        "才会",
        "必须先",
        "需要先",
        "前提",
        "不得",
        "不可",
        "不能",
        "不会",
        "不含",
        "并非",
        "不代表",
        "不包括",
        "不支持",
        "不允许",
        "否则",
        "例外",
        "如果",
        "取消后",
        "确认后",
        "条件是",
        "之前",
        "之后",
    ]
    .iter()
    .any(|m| s.contains(m))
}

pub(crate) fn check_limits(item: &Item, source: &str) -> Result<()> {
    let q = item.quote.trim();
    let claim = item.text.trim();
    let spans = context(source, q);
    if spans.is_empty() {
        return Ok(());
    }
    let general = [
        "无条件",
        "任何情况下都",
        "始终可以",
        "任何人都",
        "所有情况均",
        "无需任何",
        "一律可以",
        "无论何时都",
        "总是可以",
        "均可直接",
    ];
    if general.iter().any(|s| {
        claim.match_indices(s).any(|(pos, _)| {
            ![
                "不",
                "未",
                "不允许",
                "不支持",
                "并非",
                "不是",
                "并不",
                "不代表",
                "不能",
                "禁止",
                "无法",
                "不可以",
            ]
            .iter()
            .any(|neg| claim[..pos].trim_end().ends_with(neg))
        })
    }) && spans.iter().all(|s| restricted(s) && *s != claim)
    {
        return Err(format!(
            "材料 {} 中的操作有条件，不能据此给出无条件的结论。请把前提和例外一起核对。",
            item.source
        ));
    }
    Ok(())
}

pub(crate) fn limits(item: &Item, source: &str) -> String {
    let spans = context(source, &item.quote);
    // If the same words refer to multiple events, never choose one for the user.
    if spans.len() > 1 && spans.iter().any(|s| restricted(s)) {
        return "\n同一句引文有多个上下文，请核对原件中的条件。".into();
    }
    let Some(&s) = spans.first() else {
        return String::new();
    };
    if !restricted(s) || item.quote.contains(s) || item.text.contains(s) {
        return String::new();
    }
    if s.chars().count() > 240 {
        return "\n原件中还有相关条件，请展开核对。".into();
    }
    format!("\n原件条件 · “{s}”")
}

// A single question can compare two operations. Look only in the same
// unredacted paragraph, using the noun from the question. A match is a
// navigation aid, not a new assertion or a reason to transmit more data.
static PAIR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:两|二|2|２)([份次轮个项条张组笔批种场])([\p{Han}]{2,16})").unwrap()
});

pub(crate) fn related(item: &Item, source: &str, question: &str) -> String {
    let quote = item.quote.trim();
    if quote.is_empty() {
        return String::new();
    }
    let mut paragraphs = source
        .split(char::is_control)
        .flat_map(|line| line.split("REDACTED"))
        .flat_map(|line| line.split("【已截断】"))
        .filter(|p| p.contains(quote));
    let Some(paragraph) = paragraphs.next() else {
        return String::new();
    };
    if paragraphs.next().is_some() {
        return String::new();
    }
    let mut matches = Vec::new();
    for parts in PAIR.captures_iter(question) {
        let unit = &parts[1];
        let subject = parts[2]
            .trim_start_matches("不同的")
            .trim_start_matches("不同");
        if subject.chars().count() < 2 {
            continue;
        }
        let mut noun = subject.chars().take(2).collect::<String>();
        for c in subject.chars().skip(2) {
            let next = format!("{noun}{c}");
            if !paragraph.contains(&next) {
                break;
            }
            noun = next;
        }
        for s in paragraph
            .split(['。', '；', ';', '！', '？'])
            .map(str::trim)
        {
            if s.chars().count() > 140
                || !s.contains(&noun)
                || s.contains(quote)
                || quote.contains(s)
                || item.text.contains(s)
                || matches.contains(&s)
            {
                continue;
            }
            if ["另一", "第一", "第二", "第1", "第2", "上", "下", "前", "后"]
                .iter()
                .any(|prefix| {
                    let marker = format!("{prefix}{unit}");
                    s.split_once(&marker).is_some_and(|(_, tail)| {
                        tail.trim_start_matches(['的', ' ']).starts_with(&noun)
                    })
                })
            {
                matches.push(s);
            }
        }
    }
    matches
        .into_iter()
        .take(2)
        .map(|s| format!("\n同一原件另有记录，请核对是否漏答 · “{s}”"))
        .collect()
}

pub(crate) fn question<'a>(item: &Item, questions: &[&'a str], goal: &'a str) -> &'a str {
    item.question
        .and_then(|n| n.checked_sub(1))
        .and_then(|i| questions.get(i))
        .copied()
        .unwrap_or(goal)
}

pub(crate) fn check_selection(items: &[Item], questions: &[&str], sources: &[&str]) -> Result<()> {
    for item in items {
        let Some(n) = item.question else { continue };
        let Some(prior) = super::requirements::parent(questions, n) else {
            continue;
        };
        let previous = items
            .iter()
            .filter(|r| r.question == Some(prior))
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join("。");
        if support::selected_route(
            &previous,
            &item.text,
            &context(sources[item.source - 1], &item.quote),
        ) {
            return Err(format!(
                "第 {n} 问 · 原件 {} 区分了两种接法。第 {prior} 问选的是本机服务，不能据此断言远程服务一定收到。请保留转发的可能性。",
                item.source
            ));
        }
    }
    Ok(())
}

pub(crate) fn check_operation(
    item: &Item,
    source: &str,
    questions: &[&str],
    goal: &str,
) -> Result<()> {
    let q = question(item, questions, goal);
    let spans = context(source, &item.quote);
    super::operations::check(q, &item.text, &item.quote, source)
        .and_then(|()| support::check(&item.text, &spans))
        .and_then(|()| conditions::check(q, &item.text, &spans))
        .and_then(|()| super::requirements::check(&item.text, &item.quote, source))
        .map_err(|reason| {
            let label = item
                .question
                .map(|n| format!("第 {n} 问 · "))
                .unwrap_or_default();
            format!("{label}原件 {} · {reason}", item.source)
        })
}

// Share evidence only within one question. The literal helps identify
// conditions but never supplies a missing part of the answer itself.
// The model may split one sentence into two literal citations. A condition
// restated in full in a sibling row is not missing from this question.
// Never join across different source positions, questions or permissions.
fn confirmation_covered(row: &Item, rows: &[&Item], span: &str, source: &str) -> bool {
    let Some((before, action)) = span.trim_end_matches('。').rsplit_once(['，', ',']) else {
        return false;
    };
    if restricted(before) || !action.starts_with("确认后") || action.chars().count() <= 3 {
        return false;
    }
    rows.iter().any(|other| {
        other.source == row.source
            && other.question == row.question
            && other.quote.trim_end_matches('。').ends_with(action)
            && context(source, &other.quote).as_slice() == [span]
            && other
                .text
                .trim_end_matches(['。', '！'])
                .rsplit(['，', ','])
                .next()
                .unwrap_or("")
                .trim()
                .replacen("确认后可以", "确认后", 1)
                .replacen("确认后可", "确认后", 1)
                == action
    })
}

pub(crate) fn doubts(q: &str, rows: &[&Item], sources: &[&str]) -> Vec<String> {
    let mut reasons = vec![];
    let mut spans = vec![];
    let mut text = vec![];
    for row in rows {
        let src = sources[row.source - 1];
        let matches = context(src, &row.quote);
        if let Some(reason) = conditions::missing_step(q, row, rows, src) {
            reasons.push(reason);
        }
        let reason = super::operations::doubt(q, &row.text, &row.quote, src)
            .or_else(|| (matches.len() > 1).then(|| "引文对应多处记录，请确认是哪一次".into()));
        if let Some(r) = reason {
            reasons.push(r);
        }
        if let [s] = matches.as_slice() {
            // The short view can hide a complete literal too. Check the
            // answer itself, even if the cited quote contained the proviso.
            if restricted(s)
                && !confirmation_covered(row, rows, s, src)
                && !row.text.contains(*s)
                && (!limits(row, src).is_empty() || !restricted(&row.text))
            {
                reasons.push(if s.chars().count() > 240 {
                    "原句较长，请展开这一问核对适用条件".into()
                } else {
                    "对照原句中的适用条件或例外".into()
                });
            }
            spans.push(*s);
        } else {
            spans.push(row.quote.as_str());
        }
        text.push(row.text.as_str());
    }
    reasons.extend(super::requirements::doubts(q, &text, &spans));
    let mut seen = std::collections::BTreeSet::new();
    reasons.retain(|msg| seen.insert(msg.clone()));
    reasons
}

pub(crate) fn notes(item: &Item, source: &str, questions: &[&str], goal: &str) -> String {
    let q = question(item, questions, goal);
    format!("{}{}", limits(item, source), related(item, source, q))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compare_the_other_record_without_spilling_between_messages() {
        let item = Item {
            question: Some(1),
            source: 1,
            quote: "乙已签收".into(),
            text: "乙已签收".into(),
        };
        let q = "两份不同的样品分别如何处理？";
        let other = "另一份样品需甲复检后才可签收";
        let source = format!("另一个工单无需称重。{other}。乙已签收。");
        assert!(related(&item, &source, q).contains(other));
        assert!(!related(&item, &source, q).contains("称重"));
        assert_eq!(related(&item, &source, "乙是否签收？"), "");
        assert_eq!(related(&item, &source, "两份合同是否签收？"), "");
        for gap in ["\n", "REDACTED"] {
            assert_eq!(related(&item, &format!("{other}。{gap}乙已签收"), q), "");
            assert_eq!(related(&item, &format!("{source}{gap}乙已签收"), q), "");
        }
    }
    #[test]
    fn preserve_quoted_text_and_query_strings_in_the_brief() {
        assert_eq!(questions("谁确认？时间？"), ["谁确认？", "时间？"]);
        assert_eq!(
            questions("“能用？”谁问的？哪个地址 https://x.test/?id=1 有效？"),
            ["“能用？”谁问的？", "哪个地址 https://x.test/?id=1 有效？"]
        );
        assert_eq!(
            questions("分项核实\n1. 检查编号\n2. 核对支付"),
            ["1. 检查编号", "2. 核对支付"]
        );
        assert!(questions("概述结果，注明负责人和时间。").is_empty());
        assert_eq!(questions("启用了吗？请说明例外。").len(), 2);
        assert!(questions(&"测试？".repeat(9)).is_empty());
    }
    #[test]
    fn only_local_context_can_supply_conditions() {
        let item = Item {
            question: None,
            source: 1,
            quote: "下载".into(),
            text: "可以下载".into(),
        };
        let source = "不允许外传。仅当审核通过才能下载。REDACTED不能写入\n取消后不收费。";
        assert_eq!(context(source, &item.quote), ["仅当审核通过才能下载"]);
        assert!(limits(&item, source).contains("仅当审核通过"));
        assert!(!limits(&item, source).contains("外传"));
        let sweeping = Item {
            text: "任何人都能下载".into(),
            ..item.clone()
        };
        assert!(check_limits(&sweeping, source).is_err());
        let refund = Item {
            quote: "不允许无条件退款".into(),
            text: "无条件退款".into(),
            ..item.clone()
        };
        assert!(check_limits(&refund, &refund.quote).is_err());
        assert!(
            check_limits(
                &Item {
                    text: refund.quote.clone(),
                    ..refund.clone()
                },
                &refund.quote
            )
            .is_ok()
        );
        assert_eq!(
            preamble("仅按第二批核对：\n1. 请求 #7\n2. 交付 #7"),
            "仅按第二批核对："
        );
        assert!(
            check_limits(
                &Item {
                    text: "并非任何人都能下载".into(),
                    ..item.clone()
                },
                source
            )
            .is_ok()
        );
        assert!(limits(&item, "只读下载。仅在白天能下载。").contains("多个上下文"));
        assert_eq!(
            context("仅限当日。乙方联系人。", "仅限当日。"),
            ["仅限当日。"]
        );
        assert_eq!(
            context("无关。仅限本人；下一项", "。仅限本人；"),
            ["。仅限本人；"]
        );
    }
}
