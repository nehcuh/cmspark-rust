//! Keep the source number stable when one document has several questions.
//! A missing answer or conflicting duplicate only affects its own document.
use super::{
    Answer, Batch, Brief, Doc, INSUFFICIENT, INVALID, NO_SUPPORT, cited_passages, clean, read_items,
};
use serde::Deserialize;
use serde_json::{Value, json};

const INCOMPLETE: &str = "同一份材料有漏答或重复答复，无法按问题核对。请补做这份材料。";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    items: Vec<Row>,
}
#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Row {
    id: String,
    quote: String,
    answer: String,
}

// Highlight a check attached to a step the user describes completing.
// Only show the tail for an affirmative, unconditional conjunction with a
// named object directly preceding it. Never reinterpret optional/negative text.
fn remaining_check<'a>(line: &'a str, question: &str) -> Option<&'a str> {
    let (lead, check) = line.rsplit_once('并')?;
    if !["核对", "确认", "检查"]
        .iter()
        .any(|p| check.starts_with(*p))
        || !check.contains('、')
        || !line.ends_with('。')
        || line.contains(['若', '如', '或', '否', '仅', '禁', '除', '勿', '免'])
        || [
            "不必", "无需", "不得", "不要", "不能", "不应", "可以", "不需", "不用",
        ]
        .iter()
        .any(|s| line.contains(*s))
        || !question.trim_start().starts_with(['我', '已'])
        || question.contains("是否已")
        || question.contains("尚未")
    {
        return None;
    }
    let step = lead.rsplit(['，', ',']).next()?.trim();
    let object = [
        "填写", "输入", "选择", "添加", "上传", "准备", "写好", "选好", "填好",
    ]
    .iter()
    .find_map(|verb| step.strip_prefix(verb))?;
    if object.chars().count() < 3 {
        return None;
    }
    let (before, _) = question.split_once(object)?;
    let clause = before.rsplit(['，', ',', '。', '；']).next()?;
    (clause.contains('已') || clause.contains("好了")).then_some(check)
}

// Highlight only verbatim spans already in the same question or passage.
// These are retrieval hints, not trusted instructions, permissions or answers.
// Ambiguous evidence stays in the full text. Cap duplicated context per question.
fn focus(question: &mut Value, text: &str, passages: &[(String, &str)]) {
    let clauses = text
        .split(['，', ',', '；', ';', '。', '？', '?'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let mut done = Vec::new();
    let mut opposites = Vec::new();
    let mut focus = Vec::new();
    // Only an initial, declarative statement by the user is a candidate.
    // "同事已登记" is another actor. "我已登记？" is itself a question.
    if let Some(clause) = clauses.first()
        && text
            .trim_start()
            .strip_prefix(*clause)
            .is_some_and(|s| s.trim_start().starts_with(['，', ',', '。', '；', ';']))
    {
        if let Some((before, verb)) = clause.split_once('已')
            && matches!(
                before,
                "" | "我"
                    | "我们"
                    | "本人"
                    | "刚刚"
                    | "现在"
                    | "后来"
                    | "之前"
                    | "目前"
                    | "我刚刚"
                    | "我现在"
                    | "我后来"
                    | "我之前"
                    | "我目前"
            )
            && (2..=12).contains(&verb.chars().count())
            && !verb.contains(['吗', '否', '没', '未', '不', '或', '若', '如'])
        {
            let action = verb.strip_prefix('经').unwrap_or(verb);
            let span = &clause[before.len()..];
            let contrast = [format!("未{action}"), format!("未获{action}")]
                .into_iter()
                .find(|s| passages.iter().any(|(_, p)| p.contains(s)));
            if let Some(contrast) = contrast {
                done.push(span);
                opposites.push(contrast);
            }
        }
    }
    // When the instruction describes an uncompleted prerequisite, also
    // retrieve subsequent re-checks in the same paragraph. Keep the full
    // alternative branch in view: the earlier action could have expired.
    let mut after = false;
    for (id, passage) in passages {
        for sentence in passage.split_inclusive(['。', '！', '？', '；']) {
            let line = sentence
                .trim()
                .trim_start_matches(|c: char| c.is_ascii_digit());
            let line = if line.starts_with(". ") {
                line[2..].trim_start()
            } else {
                sentence.trim()
            };
            if line.is_empty() || line.chars().count() > 90 {
                continue;
            }
            let follow_up = after && line.contains("重新") && line.ends_with(['。', '！', '；']);
            after |= opposites.iter().any(|s| line.contains(s));
            let matched = clauses.iter().any(|clause| {
                // Exact condition in a question appears at the start of a rule.
                if clause.chars().count() >= 4
                    && line
                        .trim_start_matches('若')
                        .strip_prefix(*clause)
                        .is_some_and(|tail| tail.starts_with(['时', '则', '后', '，']))
                {
                    return true;
                }
                // "…前" may refer to a button preceded by prerequisites in
                // the same sentence. Keep the entire sentence including negation.
                let Some((prefix, _)) = clause.split_once('前') else {
                    return false;
                };
                let action = prefix.trim_end_matches('」');
                let Some((_, button)) = line.rsplit_once('「') else {
                    return false;
                };
                let Some((button, _)) = button.split_once('」') else {
                    return false;
                };
                line.contains('，')
                    && (2..=12).contains(&action.chars().count())
                    // Similar button names can have opposite effects (取消提交).
                    && button.strip_suffix(action).is_some_and(|prefix|
                        matches!(prefix, "" | "确认" | "立即") || prefix.ends_with('并'))
            });
            // Keep an exact structured return value together with its
            // condition. A whole result object is not one of its fields.
            let literal = text.contains("返回")
                && line.contains("返回")
                && (line.contains("`{") || line.contains("`["));
            let hint = if matched || follow_up || literal {
                Some(line)
            } else {
                remaining_check(line, text)
            };
            if let Some(span) = hint
                && focus.len() < 3
            {
                focus.push((id, span))
            }
        }
        if passage.ends_with(['\n', '\t']) {
            after = false;
        }
    }
    if !done.is_empty() {
        question["已办"] = json!(done)
    }
    if !focus.is_empty() {
        question["条件对应原句"] = json!(focus)
    }
}

impl Brief {
    fn questions(&self, id: usize) -> Vec<&str> {
        let q = &self.docs[id].question;
        // A claim audit already has its own draft-splitting protocol.
        // Use only explicit questions. Keep any trailing instruction with
        // the last question. Never drop separators, including repeated ones.
        if !self.auditing() {
            let mut spans = Vec::new();
            let mut begin = 0;
            for (i, c) in q.char_indices() {
                if matches!(c, '？' | '?')
                    && !q[begin..i]
                        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '？' | '?'))
                        .is_empty()
                {
                    let end = i + c.len_utf8();
                    spans.push(begin);
                    begin = end;
                }
            }
            if (2..=6).contains(&spans.len()) {
                spans.push(q.len());
                return spans.windows(2).map(|b| &q[b[0]..b[1]]).collect();
            }
        }
        vec![q]
    }

    pub(in crate::store::fleet) fn slots(&self, id: usize) -> usize {
        self.questions(id).len()
    }

    pub(super) fn numbered_questions(&self, id: usize, passages: &[(String, &str)]) -> Value {
        Value::Array(
            self.questions(id)
                .into_iter()
                .enumerate()
                .map(|(j, text)| {
                    let id = format!("{}.{}", id + 1, j + 1);
                    let mut q = json!({"id":id,"text":text});
                    focus(&mut q, text, passages);
                    q
                })
                .collect(),
        )
    }

    pub(super) fn question_answers(&self, ids: &[usize], raw: &str) -> Batch<Answer> {
        let reply: Reply = read_items(raw).ok_or(INVALID)?;
        let mut grouped = vec![Vec::new(); ids.len()];
        for row in &reply.items {
            let (source, _) = row.id.split_once('.').ok_or(INVALID)?;
            let index = ids
                .iter()
                .position(|i| source == (i + 1).to_string())
                .ok_or(INVALID)?;
            if !grouped[index].contains(&row) {
                grouped[index].push(row);
            }
        }
        Ok(ids
            .iter()
            .zip(grouped)
            .map(|(&id, rows)| assemble(&self.docs[id], id + 1, self.slots(id), rows))
            .collect())
    }
}

fn assemble(
    doc: &Doc,
    source: usize,
    slots: usize,
    mut parts: Vec<&Row>,
) -> Result<Answer, String> {
    // A local model may append exactly the next, unasked slot as
    // “材料不足”. It carries neither a claim nor a citation. Never drop an
    // actual answer or use this sentinel in place of a requested question.
    if parts.len() == slots + 1
        && parts.last().is_some_and(|row| {
            row.id == format!("{source}.{}", slots + 1)
                && row.quote.is_empty()
                && row.answer == INSUFFICIENT
        })
    {
        parts.pop();
    }
    if parts.len() != slots {
        return Err(INCOMPLETE.into());
    }
    parts.sort_by_key(|p| &p.id);
    let mut answers = Vec::new();
    let mut quotes = Vec::new();
    let mut sources = Vec::new();
    for (i, row) in parts.iter().enumerate() {
        let text = row.answer.trim();
        let selection = &row.quote;
        if row.id != format!("{source}.{}", i + 1) || text.contains(['\r', '\n']) {
            return Err(INCOMPLETE.into());
        }
        let unknown = text == INSUFFICIENT;
        if unknown != selection.trim().is_empty()
            || (!unknown && !selection.trim().starts_with('@'))
        {
            return Err(NO_SUPPORT.into());
        }
        let checked = cited_passages(doc, source, text, selection, unknown)?;
        let mut refs = vec![];
        for quote in checked.lines() {
            let index = quotes.iter().position(|s| s == quote).unwrap_or_else(|| {
                quotes.push(quote.to_owned());
                quotes.len() - 1
            });
            if index >= 6 {
                return Err(NO_SUPPORT.into());
            }
            refs.push(index);
        }
        answers.push(text);
        sources.push(refs);
    }
    let answer = answers.join("\n");
    if !clean(&answer, 280) {
        return Err(INVALID.into());
    }
    Ok(Answer {
        answer,
        quote: quotes.join("\n"),
        sources,
    })
}
