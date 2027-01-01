//! Inline verification uses the same approved snapshot as the answer. It
//! doesn't load a newer document or silently send a follow-up.
use super::{work::Row, *};
use crate::store::delivery::answers;
use std::collections::BTreeSet;

pub(super) fn details(work: &Work, row: &Row, number: usize, question: &str) -> (String, String) {
    let mut seen = BTreeSet::new();
    let mut evidence = vec![];
    let scope = answers::preamble(&work.goal);
    let mut draft = "只核对这一问，保留对象、编号和限制条件。".to_owned();
    if !scope.is_empty() {
        draft.push_str(&format!("\n共同要求：{scope}"))
    }
    let questions = answers::questions(&work.goal);
    if let Some(prior) = store::delivery::requirements::parent(&questions, number) {
        // Show the prerequisite locally. A single-question draft must not
        // silently include an answer or citation from a different question.
        let premise = row
            .items
            .iter()
            .filter(|i| i.question == Some(prior))
            .map(|i| format!("{}〔原件 {}〕", i.text, i.source))
            .collect::<Vec<_>>()
            .join("\n");
        evidence.push(format!(
            "先核对第 {prior} 问的前提（待核对的答案）\n{premise}"
        ));
        draft.push_str(&format!(
            "\n本问依赖第 {prior} 问。请先确认所选条件，前提未提供时不要自行假定。"
        ));
    }
    draft.push_str(&format!("\n问题：{question}"));
    for item in row
        .items
        .iter()
        .filter(|item| item.question.unwrap_or(1) == number)
    {
        let source = &work.materials[item.source - 1];
        let quote = item.quote.trim();
        // Carry the same short, unambiguous condition shown next to this
        // citation. Other matches and neighboring sentences stay local.
        draft.push_str(&format!(
            "\n待核对的答复：{}\n原件 {} · “{quote}”",
            item.text, item.source
        ));
        draft.push_str(&answers::limits(item, &source.text));
        for s in answers::context(&source.text, quote) {
            if seen.insert((item.source, s)) {
                evidence.push(format!(
                    "原件 {} · {}\n{s}",
                    item.source,
                    source.link.origin.label()
                ));
            }
        }
    }
    (evidence.join("\n\n"), draft)
}

// Rebuilt only from validated rows, never persisted or sent. The short
// view keeps all answers and shows evidence only where it needs attention.
#[derive(Default, Clone)]
pub(super) struct Focus {
    pub(super) summary: String,
    pub(super) flagged: Vec<(usize, String)>,
    extra: String,
}

impl Focus {
    pub(super) fn new(work: &Work, items: &[store::delivery::evidence::Item], extra: &str) -> Self {
        let mut focus = Self {
            extra: if extra.is_empty() {
                String::new()
            } else {
                "\n\n另有时间或数量可对照，见「展开全部引文」。".to_owned()
            },
            ..Default::default()
        };
        let sources = work
            .materials
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>();
        let questions = answers::questions(&work.goal);
        let mut summary = vec![];
        let grouped = !questions.is_empty();
        for n in 1..=questions.len().max(1) {
            let q = questions.get(n - 1).copied().unwrap_or(&work.goal);
            let rows = items
                .iter()
                .filter(|i| i.question.unwrap_or(1) == n)
                .collect::<Vec<_>>();
            let mut alerts = answers::doubts(q, &rows, &sources);
            alerts.extend(store::delivery::requirements::dependency_doubts(
                &questions, items, n,
            ));
            let mut evidence = vec![];
            let mut lines = vec![];
            let mut neighbors = vec![];
            for item in rows {
                let s = item.source;
                let doc = sources[s - 1];
                if let Some((other, counter)) = history::opposing(&sources, s, &item.quote) {
                    let alert = "同一项有相反记录，先核对适用条件。仍不一致时保留两条，待复测";
                    if !alerts.iter().any(|a| a == alert) {
                        alerts.push(alert.into());
                    }
                    let note = format!("原件 {other} · “{counter}”");
                    if !evidence.contains(&note) {
                        evidence.push(note);
                    }
                }
                let more = answers::related(item, doc, q);
                if !more.is_empty() && !neighbors.contains(&more) {
                    neighbors.push(more);
                }
                let spans = answers::context(doc, &item.quote);
                let literal = match spans.as_slice() {
                    [one] if one.chars().count() <= 240 => *one,
                    _ => item.quote.trim(),
                };
                let note = format!("原件 {s} · “{literal}”");
                if !evidence.contains(&note) {
                    evidence.push(note);
                }
                lines.push(format!("{}〔原件 {s}〕", item.text.trim()));
            }
            if !neighbors.is_empty() {
                alerts.push("对照同一原件的另一条记录".into());
            }
            let title = if grouped {
                format!("第 {n} 问 · {q}\n")
            } else {
                String::new()
            };
            let answer = format!("{title}{}", lines.join("\n"));
            if alerts.is_empty() {
                summary.push(answer);
            } else {
                let issue = format!(
                    "{answer}\n疑点 · {}\n{}{}",
                    alerts.join("；"),
                    evidence.join("\n"),
                    neighbors.join("")
                );
                focus.flagged.push((n, issue.clone()));
                summary.push(issue);
            }
        }
        focus.summary = summary.join("\n\n");
        focus
    }

    pub(super) fn display(&self, only: bool) -> String {
        let body = if only {
            self.flagged
                .iter()
                .map(|(_, issue)| issue.as_str())
                .collect::<Vec<_>>()
                .join("\n\n")
        } else {
            self.summary.clone()
        };
        if only {
            body
        } else {
            format!("{body}{}", self.extra)
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum View {
    #[default]
    Answers,
    Issues,
    Full,
}

impl Workspace {
    pub(super) fn inspect_answers(
        &self,
        work: &Work,
        row: &Row,
        slot: usize,
        can_discuss: bool,
        cx: &Context<Self>,
    ) -> Div {
        let mut panel = v_flex().gap_2();
        let mut actions = h_flex().gap_1().flex_wrap();
        let mut selected = None;
        let questions = answers::questions(&work.goal);
        let grouped = !questions.is_empty() && row.items.iter().all(|i| i.question.is_some());
        let count = if grouped { questions.len() } else { 1 };
        let focus = &row.focus;
        let mut toolbar = h_flex().gap_1().flex_wrap();
        let view = self.delivery_editor.review_views[slot];
        let all = view == View::Full;
        let only = view == View::Issues;
        let count_issues = focus.flagged.len();
        let hint = if count_issues > 0 {
            let labels = focus
                .flagged
                .iter()
                .map(|(n, _)| n.to_string())
                .collect::<Vec<_>>()
                .join("、");
            if grouped {
                format!("优先核对第 {labels} 问")
            } else {
                "有条件或操作需要核对".to_owned()
            }
        } else {
            "未标出明显疑点，仍可能有遗漏".to_owned()
        };
        toolbar = toolbar.child(muted(hint, cx));
        if count_issues > 0 && count_issues < count {
            toolbar = toolbar.child(
                Button::new(("focus-issues", slot))
                    .small()
                    .label(if only {
                        "显示所有回答"
                    } else {
                        "只看疑点"
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.delivery_editor.inspected = None;
                        s.delivery_editor.review_views[slot] =
                            if only { View::Answers } else { View::Issues };
                        cx.notify();
                    })),
            );
        }
        toolbar = toolbar.child(
            Button::new(("focus-all", slot))
                .small()
                .label(if all {
                    "收起全部引文"
                } else {
                    "展开全部引文"
                })
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.delivery_editor.inspected = None;
                    s.delivery_editor.review_views[slot] =
                        if all { View::Answers } else { View::Full };
                    cx.notify();
                })),
        );
        let text = if all {
            row.body.clone()
        } else {
            focus.display(only)
        };
        panel = panel
            .child(toolbar)
            .child(div().text_size(px(14.)).child(text));
        for n in 1..=count {
            if only && !focus.flagged.iter().any(|(k, _)| *k == n) {
                continue;
            }
            let open = self.delivery_editor.inspected == Some((slot, n));
            let label = match (open, grouped) {
                (true, _) => "收起原话".to_owned(),
                (_, true) => format!("第 {n} 问依据"),
                _ => "查看引文上下文".to_owned(),
            };
            if open {
                selected = Some(n)
            }
            actions = actions.child(
                Button::new(("inspect-answer", slot * 10 + n))
                    .small()
                    .label(label)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.delivery_editor.inspected = (!open).then_some((slot, n));
                        cx.notify();
                    })),
            );
        }
        panel = panel.child(actions);
        if let Some(n) = selected {
            let question = if grouped {
                questions[n - 1]
            } else {
                work.goal.as_str()
            };
            let (text, draft) = details(work, row, n, question);
            panel = panel.child(muted(format!("本次摘录 · {question}\n{text}"), cx));
            if can_discuss && grouped {
                let inputs = work.materials.clone();
                let taints = work.source_taints.clone();
                panel = panel.child(
                    Button::new(("discuss-question", slot * 10 + n))
                        .small()
                        .label(format!("带第 {n} 问及原件条件到新对话"))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.discuss_material_with_taints(
                                draft.clone(),
                                &inputs,
                                Some(taints.clone()),
                                w,
                                cx,
                            )
                        })),
                );
            }
        }
        panel
    }
}
