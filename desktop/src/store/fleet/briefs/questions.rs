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

    pub(super) fn numbered_questions(&self, id: usize, templates: &mut Vec<String>) -> Value {
        Value::Array(
            self.questions(id)
                .into_iter()
                .enumerate()
                .map(|(j, text)| {
                    let id = format!("{}.{}", id + 1, j + 1);
                    templates.push(json!({"id":id,"quote":"编号","answer":"答复"}).to_string());
                    json!({"id":id,"text":text})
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
