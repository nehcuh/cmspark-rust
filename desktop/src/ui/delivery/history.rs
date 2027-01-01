//! A read-only map of what supported each statement. No generated prose,
//! verbatim quotes, answers, receiver, authorization or automatic retry.
//! Retain only the remaining live links when an original is erased.
use super::{MAX_SOURCES, Material, Mode, Origin, Outcome, Store, Work, json};
use crate::store::delivery::{Link, answers, requirements};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct History {
    links: Vec<Link>,
    claims: Vec<Claim>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    team: bool,
    question: usize,
    number: usize,
    parent: Option<usize>,
    source: usize,
    version: String,
    line: usize,
    sentence: Vec<String>,
    answer_digest: String,
    #[serde(skip)]
    answer: Option<String>,
    // Exact subject including a stated build/condition, never just the verb.
    subject: Option<(String, bool)>,
}

fn hash(s: &str) -> String {
    hex::encode(digest(&SHA256, s.as_bytes()).as_ref())
}

fn key(link: &Link) -> String {
    hash(&json!(link).to_string())
}

// Split only at unambiguous citation boundaries. A retained partial quote
// does not suffice when a qualifier in the same sentence was changed.
fn spans(s: &str) -> impl Iterator<Item = &str> {
    s.split(char::is_control)
        .flat_map(|line| line.split("REDACTED"))
        .flat_map(|line| line.split("【已截断】"))
        .flat_map(|line| line.split(['。', '！', '？', ';', '；']))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

// A single build label may qualify the entire excerpt. Explicit local
// labels take precedence. Ambiguous document labels cannot be ignored.
fn versions(text: &str) -> String {
    super::work::versions(text)
        .map(str::to_ascii_lowercase)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(",")
}
fn scoped(scope: &str, span: &str) -> String {
    let explicit = versions(span);
    let v = if explicit.is_empty() {
        scope
    } else {
        &explicit
    };
    hash(&format!("{v}\0{span}"))
}

fn outcome(scope: &str, span: &str) -> Option<(String, bool)> {
    // Do not infer equivalence across sections under different build labels.
    if scope.contains(',') && versions(span).is_empty() {
        return None;
    }
    for (word, pass) in [
        ("未通过", false),
        ("不通过", false),
        ("失败", false),
        ("通过", true),
    ] {
        if let Some(prefix) = span.strip_suffix(word) {
            let name = prefix.trim_end_matches([' ', '：', ':']);
            if name.chars().count() >= 2
                && !name.contains(['，', ',', '、'])
                && !name.ends_with(['能', '会', '应', '可', '须', '没', '未', '不'])
            {
                return Some((scoped(scope, name), pass));
            }
            return None;
        }
    }
    None
}

#[derive(Debug, PartialEq, Copy, Clone)]
enum Status {
    Exact,
    SameSentence,
    Reversed,
    Changed,
    Missing,
    Conflict(usize),
    Premise(usize),
}

impl Status {
    fn affected(self) -> bool {
        !matches!(self, Self::Exact | Self::SameSentence)
    }
}

struct Located<'a> {
    text: Option<&'a str>,
    contrary: Option<&'a str>,
    state: Status,
}

pub(super) fn opposing<'a>(
    sources: &[&'a str],
    source: usize,
    quote: &str,
) -> Option<(usize, &'a str)> {
    let doc = *sources.get(source.checked_sub(1)?)?;
    let spans_found = answers::context(doc, quote);
    let [one] = spans_found.as_slice() else {
        return None;
    };
    let (name, pass) = outcome(
        &versions(doc),
        one.trim_matches(['。', '！', '？', ';', '；']),
    )?;
    sources.iter().enumerate().find_map(|(i, s)| {
        let scope = versions(s);
        spans(s)
            .find(|span| outcome(&scope, span).is_some_and(|(n, p)| n == name && pass != p))
            .map(|span| (i + 1, span))
    })
}

impl History {
    pub(super) fn origins(&self) -> impl Iterator<Item = &Origin> {
        self.links.iter().map(|l| &l.origin)
    }

    pub(super) fn remove(&mut self, origin: &Origin) {
        self.links.retain(|link| &link.origin != origin);
    }

    pub(super) fn capture(work: &Work, report: &Outcome) -> Option<Self> {
        if work.mode != Mode::Compare || report.archived || report.rows.len() != 4 {
            return None;
        }
        let questions = answers::questions(&work.goal);
        let mut claims = Vec::new();
        for index in [0, 3] {
            for (pos, item) in report.rows[index].items.iter().enumerate() {
                let m = work.materials.get(item.source.checked_sub(1)?)?;
                let quote = item.quote.trim();
                let mut hits = m.text.match_indices(quote);
                let (offset, _) = hits.next()?;
                let context = answers::context(&m.text, quote);
                let sentence = match context.as_slice() {
                    [one] if hits.next().is_none() => {
                        Some(one.trim_matches(['。', '！', '？', ';', '；']))
                    }
                    _ => None,
                };
                let question = item.question.unwrap_or(1);
                let scope = versions(&m.text);
                claims.push(Claim {
                    team: index == 3,
                    question,
                    number: pos + 1,
                    parent: requirements::parent(&questions, question),
                    source: item.source,
                    version: key(&m.link),
                    line: 1 + m.text[..offset].matches('\n').count(),
                    sentence: sentence
                        .into_iter()
                        .flat_map(spans)
                        .map(|s| scoped(&scope, s))
                        .collect(),
                    subject: sentence.and_then(|s| outcome(&scope, s)),
                    answer_digest: hash(&item.text),
                    answer: Some(item.text.clone()),
                });
            }
        }
        Some(Self {
            links: work.materials.iter().map(|m| m.link.clone()).collect(),
            claims,
        })
    }

    // Answers are already in the trial checkpoint. Never put a
    // second copy into a receipt that survives permanent deletion.
    pub(super) fn attach(&mut self, team: bool, items: &[crate::store::delivery::evidence::Item]) {
        for claim in self.claims.iter_mut().filter(|c| c.team == team) {
            if let Some(i) = claim.number.checked_sub(1).and_then(|n| items.get(n))
                && i.source == claim.source
                && i.question.unwrap_or(1) == claim.question
                && hash(&i.text) == claim.answer_digest
            {
                claim.answer = Some(i.text.clone());
            }
        }
    }

    fn compare<'a>(&self, docs: &[Option<&'a Material>]) -> Vec<Located<'a>> {
        // Resolve by exact link, never by a position in the newer selection.
        let positions = self.links.iter().map(key).collect::<Vec<_>>();
        let mut facts = Vec::new();
        let mut indexed = Vec::new();
        for (i, doc) in docs.iter().enumerate() {
            let mut parts = vec![];
            if let Some(doc) = doc {
                let scope = versions(&doc.text);
                for span in spans(&doc.text) {
                    if let Some(fact) = outcome(&scope, span) {
                        facts.push((i, fact, span));
                    }
                    parts.push((scoped(&scope, span), span));
                }
            }
            indexed.push(parts);
        }
        let mut found = self
            .claims
            .iter()
            .map(|claim| {
                let Some(i) = positions.iter().position(|k| k == &claim.version) else {
                    return Located {
                        text: None,
                        contrary: None,
                        state: Status::Missing,
                    };
                };
                let Some(doc) = docs.get(i).copied().flatten() else {
                    return Located {
                        text: None,
                        contrary: None,
                        state: Status::Missing,
                    };
                };
                let mut matching = indexed[i]
                    .windows(claim.sentence.len().max(1))
                    .filter(|window| window.iter().map(|(h, _)| h).eq(claim.sentence.iter()));
                let text = matching
                    .next()
                    .and_then(|w| {
                        let first = w.first()?.1;
                        let last = w.last()?.1;
                        let offset = |s: &str| s.as_ptr() as usize - doc.text.as_ptr() as usize;
                        let full = &doc.text[offset(first)..offset(last) + last.len()];
                        (!full.contains("REDACTED")
                            && !full.contains("【已截断】")
                            && !full.contains(char::is_control))
                        .then_some(full)
                    })
                    .filter(|_| matching.next().is_none());
                // Losing an old quote is not itself a conflict. A reversal needs
                // one replacement in the original document and no surviving
                // same-scope support. A missing source never gets substituted.
                let mut counters = facts.iter().filter(|(_, (subject, pass), _)| {
                    claim
                        .subject
                        .as_ref()
                        .is_some_and(|(s, p)| s == subject && p != pass)
                });
                let opposite = counters.next().filter(|(j, _, _)| {
                    text.is_some()
                        || (*j == i
                            && counters.next().is_none()
                            && !facts
                                .iter()
                                .any(|(_, fact, _)| Some(fact) == claim.subject.as_ref()))
                });
                let state = if opposite.is_some() && text.is_none() {
                    Status::Reversed
                } else if let Some((j, _, _)) = opposite {
                    let source = self
                        .claims
                        .iter()
                        .find(|c| c.version == positions[*j])
                        .map_or(j + 1, |c| c.source);
                    Status::Conflict(source)
                } else if doc.link == self.links[i] {
                    Status::Exact
                } else if text.is_some() {
                    Status::SameSentence
                } else {
                    Status::Changed
                };
                Located {
                    text,
                    state,
                    contrary: opposite.map(|(_, _, s)| *s),
                }
            })
            .collect::<Vec<_>>();
        // Explicit dependencies always point backwards within the same
        // answer. An independent peer in the same question is not a child.
        for n in 2..=8 {
            for (i, c) in self
                .claims
                .iter()
                .enumerate()
                .filter(|(_, c)| c.question == n)
            {
                if let Some(p) = c.parent
                    && !found[i].state.affected()
                    && self.claims.iter().zip(&found).any(|(other, l)| {
                        other.team == c.team && other.question == p && l.state.affected()
                    })
                {
                    found[i].state = Status::Premise(p);
                }
            }
        }
        found
    }

    pub(super) fn summary(&self, db: &Store, detached: bool, expanded: bool) -> Option<String> {
        if self.claims.is_empty() || self.links.len() > MAX_SOURCES || self.claims.len() > 16 {
            return None;
        }
        let current = self
            .links
            .iter()
            .map(|link| db.review_link(link))
            .collect::<Vec<_>>();
        let refs = current.iter().map(Option::as_ref).collect::<Vec<_>>();
        let locations = self.compare(&refs);
        if !detached
            && refs
                .iter()
                .zip(&self.links)
                .all(|(m, l)| m.is_some_and(|m| m.link == *l))
        {
            return None;
        }
        let complete = locations.iter().all(|l| l.state != Status::Missing);
        let mut affected = Vec::new();
        let mut kept = Vec::new();
        let mut references = Vec::new();
        let mut editions = std::collections::BTreeMap::<_, std::collections::BTreeSet<_>>::new();
        let mut disputed = false;
        // Identical answers to the same question on both arms need only
        // one review. Similar wording, different evidence or different
        // prerequisites remain independently visible.
        for (index, (c, l)) in self.claims.iter().zip(&locations).enumerate() {
            let peer = self.claims.iter().zip(&locations).find(|(other, status)| {
                c.team != other.team
                    && c.question == other.question
                    && c.answer_digest == other.answer_digest
                    && c.source == other.source
                    && c.version == other.version
                    && c.line == other.line
                    && !c.sentence.is_empty()
                    && c.sentence == other.sentence
                    && status.state == l.state
            });
            if c.team && peer.is_some() {
                continue;
            }
            let kind = if peer.is_some() {
                "两份答复相同"
            } else if c.team {
                "小组"
            } else {
                "单助手"
            };
            let number = if self.claims[..index]
                .iter()
                .any(|x| x.team == c.team && x.question == c.question)
            {
                format!(" · 第 {} 条", c.number)
            } else {
                String::new()
            };
            let label = format!("第 {} 问{number} · {kind}", c.question);
            let reason = match l.state {
                Status::Exact => "原版本仍在".into(),
                Status::SameSentence => "引文所在句未变".into(),
                Status::Reversed => "原记录已被相反结果替换，按新记录修订".into(),
                Status::Changed => "原句有变或无法唯一定位，需补充当前依据".into(),
                Status::Missing => "原件移除或暂不可用，需补证".into(),
                Status::Conflict(source) if source == c.source => {
                    format!("原件 {source} 中有相反记录")
                }
                Status::Conflict(source) => format!("原件 {} 与原件 {source} 冲突", c.source),
                Status::Premise(p) => format!("依赖第 {p} 问，先核对前提"),
            };
            let mut line = format!("{label} · {reason}");
            disputed |= matches!(l.state, Status::Conflict(_));
            if complete
                && (expanded || l.state.affected())
                && let Some(old) = &c.answer
            {
                line.push_str(&format!("\n原答复 · {old}"));
            }
            if l.state == Status::SameSentence {
                editions
                    .entry((c.source, &c.version))
                    .or_default()
                    .insert(c.question);
            }
            if expanded {
                line.push_str(&format!(
                    "\n原件 {} · 原摘录第 {} 行 · 版本 {}",
                    c.source,
                    c.line,
                    c.version.get(..10).unwrap_or("不明")
                ));
                if let Some(text) = l.text {
                    line.push_str(&format!("\n原句「{text}」"));
                }
                if let Some(text) = l.contrary {
                    line.push_str(&format!("\n相反记录「{text}」"));
                }
            }
            if l.state == Status::SameSentence {
                references.push(line);
            } else if l.state.affected() {
                affected.push(line);
            } else {
                kept.push(line);
            }
        }
        let mut result = format!(
            "上次对照 · {} 条需重核，{} 条依据未变\n仅在本机比对，未发送。原句未变仍须留意新增条件。",
            affected.len(),
            kept.len() + references.len()
        );
        if disputed {
            result.push_str("\n先核对适用条件与版本。若仍冲突，保留双方记录，待复测。");
        }
        for line in affected {
            result.push('\n');
            result.push_str(&line);
        }
        if !references.is_empty() {
            result.push_str(&format!(
                "\n{} 条仅出处换版，未自动采用。",
                references.len()
            ));
            for ((source, version), questions) in editions {
                if let Some(current) = self
                    .links
                    .iter()
                    .zip(&refs)
                    .find_map(|(link, m)| (key(link) == *version).then_some(*m).flatten())
                {
                    let list = questions
                        .iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join("、");
                    result.push_str(&format!(
                        "\n第 {list} 问 · 原件 {source} 版本 {} → {}",
                        version.get(..10).unwrap_or("不明"),
                        &key(&current.link)[..10]
                    ));
                }
            }
        }
        if expanded {
            for line in references.into_iter().chain(kept) {
                result.push('\n');
                result.push_str(&line);
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::super::work;
    use super::*;
    use crate::store;
    use crate::store::delivery::evidence::Item;
    use serde_json::Value;

    fn history() -> (Store, History, Vec<Material>) {
        let mut db = Store::memory();
        let mut docs = vec![];
        for (name, text) in [
            ("验收记录", "导入通过。预览通过。"),
            ("使用说明", "仅传文字。"),
        ] {
            db.select(0).unwrap();
            let run = db.begin(name, false).unwrap();
            db.delta(run.ticket, text);
            db.finish(run.ticket, Ok(())).unwrap();
            let id = db.public_id(db.selected).unwrap();
            docs.push(db.material(Origin::Conversation(id)).unwrap());
        }
        let work = Work {
            mode: Mode::Compare,
            name: "对照".into(),
            goal: "哪些通过？根据第一问选什么？如何发送？".into(),
            materials: docs.clone(),
            roles: vec![],
            source_taints: crate::store::taints::TaintSet::public(),
        };
        let row = work::Row {
            title: String::new(),
            body: String::new(),
            duration: Default::default(),
            focus: Default::default(),
            items: [
                (1, 1, "导入通过"),
                (1, 1, "预览通过"),
                (2, 2, "仅传文字"),
                (3, 2, "仅传文字"),
            ]
            .map(|(q, s, t)| Item {
                question: Some(q),
                source: s,
                quote: t.into(),
                text: "独立结论".into(),
            })
            .to_vec(),
        };
        let report = Outcome {
            rows: vec![row; 4],
            ..Default::default()
        };
        let h = History::capture(&work, &report).unwrap();
        (db, h, docs)
    }

    #[test]
    fn only_same_build_and_object_are_counterevidence() {
        assert_eq!(
            opposing(&["r2\n导入通过。\nr3\n导入失败。"], 1, "导入通过"),
            None
        );
        assert_eq!(
            opposing(&["r2\n导入通过。", "r3\n导入失败。"], 1, "导入通过"),
            None
        );
        assert_eq!(
            opposing(&["r2\n导入通过。", "r2\n导出失败。"], 1, "导入通过"),
            None
        );
        assert_eq!(
            opposing(&["r2\n导入通过。", "r2\n导入失败。"], 1, "导入通过"),
            Some((2, "导入失败"))
        );
        assert_eq!(
            opposing(&["导入通过。导入失败。"], 1, "导入通过"),
            Some((1, "导入失败"))
        );
    }

    #[test]
    fn revised_claims_distinguish_replacement_disagreement_and_citation_only() {
        let (mut db, h, mut docs) = history();
        let Origin::Conversation(id) = &docs[0].link.origin else {
            panic!()
        };
        db.select(db.host_id(id, false).unwrap()).unwrap();
        let run = db.begin("补充", false).unwrap();
        db.delta(run.ticket, "导入失败。");
        db.finish(run.ticket, Ok(())).unwrap();
        docs[0] = db.material(docs[0].link.origin.clone()).unwrap();
        let compact = h.summary(&db, false, false).unwrap();
        assert!(compact.contains("1 条仅出处换版"), "{compact}");
        assert!(!compact.contains("引文所在句未变"));
        assert_eq!(compact.matches(" → ").count(), 1);
        assert!(compact.contains("先核对适用条件") && compact.contains("第 2 问"));
        let expanded = h.summary(&db, false, true).unwrap();
        assert!(expanded.contains(&key(&docs[0].link)[..10]));
        assert!(expanded.contains(&key(&h.links[0])[..10]));
        // A replacement and a simultaneous disagreement have different remedies.
        docs[0].text = "导入失败。预览通过。".into();
        let result = h.compare(&[Some(&docs[0]), Some(&docs[1])]);
        assert_eq!(result[0].contrary, Some("导入失败"));
        assert_eq!(result[2].state, Status::Premise(1));
        docs[0].text = "r3\n导入失败。预览通过。".into();
        assert!(
            h.compare(&[Some(&docs[0]), Some(&docs[1])])[0]
                .contrary
                .is_none()
        );
    }

    #[test]
    fn changing_one_sentence_does_not_retire_its_sibling_or_an_unrelated_question() {
        let (mut db, h, docs) = history();
        let previous = docs[0].clone();
        let Origin::Conversation(id) = &previous.link.origin else {
            panic!()
        };
        db.select(db.host_id(id, false).unwrap()).unwrap();
        let run = db.begin("补充", false).unwrap();
        db.delta(run.ticket, "导入失败。");
        db.finish(run.ticket, Ok(())).unwrap();
        let mut m = db.material(previous.link.origin).unwrap();
        let compact = h.summary(&db, false, false).unwrap();
        assert!(compact.contains("2 条需重核，2 条依据未变"));
        assert_eq!(compact.matches("原件 1 中有相反记录").count(), 1);
        assert!(!compact.contains("导入失败"));
        let expanded = h.summary(&db, false, true).unwrap();
        assert!(expanded.contains("相反记录「导入失败」") && expanded.contains("预览通过"));
        let states = |m: &Material| {
            h.compare(&[Some(m), Some(&docs[1])])
                .into_iter()
                .take(4)
                .map(|l| l.state)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            states(&m),
            [
                Status::Conflict(1),
                Status::SameSentence,
                Status::Premise(1),
                Status::Exact
            ]
        );
        m.text = "导入失败。预览通过。".into();
        assert_eq!(states(&m)[0], Status::Reversed);
        m.text = "r3\n导入通过。预览通过。".into();
        assert_eq!(states(&m)[0], Status::Changed);
        m.text = "导入通过前须确认。预览通过。".into();
        assert_eq!(
            states(&m),
            [
                Status::Changed,
                Status::SameSentence,
                Status::Premise(1),
                Status::Exact
            ]
        );
        m.text = "预览通过。".into();
        assert_eq!(states(&m)[0], Status::Changed);
        assert_eq!(h.compare(&[None, Some(&docs[1])])[0].state, Status::Missing);
    }

    #[test]
    fn deletion_keeps_no_generated_or_source_text_and_survives_second_deletion() {
        let (mut db, h, docs) = history();
        let raw = json!({"history":h,"goal":"独立结论","complete":"仅传文字"}).to_string();
        let row = store::delivery::drafts::Record {
            body: raw,
            sources: h.origins().cloned().collect(),
            comparison: true,
        };
        db.save_delivery_stack(&[row]).unwrap();
        db.delete().unwrap();
        let saved = db.delivery_stack().unwrap();
        let [s] = saved.as_slice() else {
            panic!("missing read-only history")
        };
        assert!(!s.contains("独立结论") && !s.contains("仅传文字") && !s.contains("导入通过"));
        let old: Value = serde_json::from_str(s).unwrap();
        let rest: History = serde_json::from_value(old["retained"].clone()).unwrap();
        assert_eq!(rest.links, [docs[0].link.clone()]);
        let status = rest.summary(&db, true, true).unwrap();
        assert!(status.contains("原件移除") && status.contains("预览通过"));
        let Origin::Conversation(id) = &docs[0].link.origin else {
            panic!()
        };
        db.select(db.host_id(id, false).unwrap()).unwrap();
        db.delete().unwrap();
        assert!(db.delivery_stack().unwrap().is_empty());
    }
}
