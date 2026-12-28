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
        for n in 1..=count {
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
