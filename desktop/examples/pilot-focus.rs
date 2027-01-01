//! Offline pilot. Read a JSON array from stdin and write one string per input.
//! Empty strings mean no review candidate was found, never that a reply is correct.
//! No case identifiers, answer keys or extra documents participate in retrieval.
use regex::Regex;
use std::{collections::BTreeSet, io, sync::LazyLock};

type Result<T> = std::result::Result<T, String>;

// Preserve the production module hierarchy so each file can find its own
// children and the same evidence checks run in the offline pilot.
#[path = "../src/store"]
mod store {
    pub(super) mod delivery {
        #[allow(dead_code)]
        pub(crate) mod answers;
        #[allow(dead_code)]
        mod evidence;
        #[allow(dead_code)]
        mod identity;
        #[allow(dead_code)]
        pub(crate) mod operations;
        pub(crate) mod requirements;
    }
}
use store::delivery::{answers, operations, requirements};

// Compile-check the prompt helper alongside the rules without passing the
// model's outline to the offline evaluator.
const _: fn(&str) -> String = requirements::outline;

#[derive(serde::Deserialize)]
struct Request {
    goal: String,
    docs: Vec<String>,
    answer: Option<String>,
}

static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"第[ \t]*([0-9]+)[ \t]*问").unwrap());
static CITE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"【\s*原件\s*([0-9]+)\s*】").unwrap());
static SENTENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r".+?(?:[。！？；;!?]|\.\s|$)").unwrap());
static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{Han}+|(?:--)?[A-Za-z0-9][A-Za-z0-9_-]+").unwrap());

fn numbered(text: &str) -> Vec<(usize, &str)> {
    let mut labels = NUMBER.captures_iter(text).peekable();
    let mut rows = vec![];
    while let Some(label) = labels.next() {
        let start = label.get(0).unwrap().end();
        let end = labels
            .peek()
            .map_or(text.len(), |m| m.get(0).unwrap().start());
        if let Ok(n) = label[1].parse() {
            rows.push((n, text[start..end].trim()));
        }
    }
    rows
}

// Count each adjacent Han pair or case-folded ASCII word/flag once.
fn terms(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for word in WORD.find_iter(text).map(|m| m.as_str()) {
        if word.is_ascii() {
            out.insert(word.to_ascii_lowercase());
        } else {
            for (a, b) in word.chars().zip(word.chars().skip(1)) {
                out.insert(format!("{a}{b}"));
            }
        }
    }
    out
}

// Rank only intact sentences in the cited documents. Require two distinct
// matching terms (or a full CLI flag). Answer hits count twice, question
// hits once. Break ties by answer hits, abstain on any remaining tie.
fn locate<'a>(
    question: &str,
    answer: &str,
    ids: &BTreeSet<usize>,
    docs: &'a [String],
) -> Option<(usize, &'a str)> {
    let q = terms(question);
    let a = terms(answer);
    let mut best = (0, 0);
    let mut found = None;
    for &id in ids {
        let doc = docs.get(id.checked_sub(1)?)?;
        for line in doc.split(char::is_control) {
            for sentence in SENTENCE.find_iter(line).map(|m| m.as_str().trim()) {
                if sentence.contains("REDACTED")
                    || sentence.contains("【已截断】")
                    || sentence.chars().count() > 120
                {
                    continue;
                }
                let words = terms(sentence);
                let hits = words.intersection(&a).count();
                if hits == 0
                    || (words
                        .iter()
                        .filter(|t| a.contains(*t) || q.contains(*t))
                        .count()
                        < 2
                        && !words.intersection(&a).any(|t| t.starts_with("--")))
                {
                    continue;
                }
                let rank = (2 * hits + words.intersection(&q).count(), hits);
                if rank > best {
                    best = rank;
                    found = Some((id, sentence));
                } else if rank == best && found != Some((id, sentence)) {
                    found = None;
                }
            }
        }
    }
    found
}

fn focus(row: &Request) -> String {
    let raw = row.answer.as_deref().unwrap_or("").trim();
    if raw.is_empty() {
        return "未交付答复。".into();
    }
    let mut questions = numbered(&row.goal);
    if questions.is_empty() {
        questions = answers::questions(&row.goal)
            .into_iter()
            .enumerate()
            .map(|(i, q)| (i + 1, q))
            .collect();
    }
    if questions.is_empty() {
        questions.push((1, row.goal.as_str()));
    }
    let mut replies = numbered(raw);
    if replies.is_empty() && questions.len() == 1 {
        replies.push((questions[0].0, raw));
    }
    let mut alerts = vec![];
    let mut uncertain = vec![];
    for (n, question) in questions {
        let parts = replies
            .iter()
            .filter(|(i, _)| *i == n)
            .map(|(_, s)| *s)
            .collect::<Vec<_>>();
        let body = parts.join("\n");
        let answer = CITE.replace_all(&body, " ");
        if !answer.chars().any(char::is_alphanumeric) {
            uncertain.push(format!("第{n}问未找到对应答复，请核对题号。"));
            continue;
        }
        let ids: BTreeSet<usize> = CITE
            .captures_iter(&body)
            .map(|m| m[1].parse().unwrap_or(0))
            .collect();
        if ids.is_empty() || ids.iter().any(|i| !(1..=row.docs.len()).contains(i)) {
            uncertain.push(format!("第{n}问缺少有效的原件编号，请核对引用。"));
            continue;
        }
        let Some((id, sentence)) = locate(question, &answer, &ids, &row.docs) else {
            let refs: String = ids.iter().map(|i| format!("【原件{i}】")).collect();
            uncertain.push(format!("第{n}问无法确定对应原句，请查看{refs}。"));
            continue;
        };
        let source = &row.docs[id - 1];
        let reason = operations::doubt(question, &answer, sentence, source)
            .or_else(|| requirements::check(&answer, sentence, source).err())
            .or_else(|| {
                requirements::doubts(question, &[&answer], &[sentence])
                    .into_iter()
                    .next()
            });
        if let Some(reason) = reason {
            alerts.push(format!("第{n}问 · {reason} 【原件{id}】“{sentence}”"));
        }
    }
    alerts.extend(uncertain);
    alerts.truncate(2);
    if alerts.is_empty() {
        String::new()
    } else {
        format!(
            "候选疑点，仅供复核，不证明答复正确。\n{}",
            alerts.join("\n")
        )
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let input = io::read_to_string(io::stdin().lock())?;
    let rows: Vec<Request> = serde_json::from_str(input.trim_start_matches('\u{feff}'))?;
    let output: Vec<String> = rows.iter().map(focus).collect();
    serde_json::to_writer(io::stdout().lock(), &output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(goal: &str, answer: &str, docs: &[&str]) -> String {
        focus(&Request {
            goal: goal.into(),
            docs: docs.iter().map(|s| s.to_string()).collect(),
            answer: Some(answer.into()),
        })
    }

    #[test]
    fn scope_by_number_and_only_show_the_suspect_sentence() {
        let out = run(
            "重跑时检查什么？谁负责？",
            "第 2 问 由小李负责【原件1】\n第1问 检查目录【原件2】",
            &["由小李负责。重跑时检查目录。", "保密记录。补做时检查目录。"],
        );
        assert!(out.contains("第1问") && out.contains("补做") && out.contains("重跑"));
        assert!(out.contains("【原件2】“补做时检查目录。”"));
        assert!(!out.contains("保密") && !out.contains("小李") && !out.contains("原件1"));
    }

    #[test]
    fn no_excerpt_on_silence_or_ambiguous_support() {
        let q = "选项如何设置？";
        let docs = ["参数 --cache 可选。"];
        assert!(run(q, "", &docs).contains("未交付"));
        assert_eq!(run(q, "--cache 可选【原件1】", &docs), "");
        assert!(run(q, "启用 --cache【原件1】", &docs).contains("可选"));
        let unsure = run(
            q,
            "启用 --cache【原件1】",
            &["甲方 --cache 可选。乙方 --cache 必选。"],
        );
        assert!(unsure.contains("请查看【原件1】"));
        assert!(!unsure.contains("甲方") && !unsure.contains("乙方"));
    }
}
