//! Local presentation only. The random order is fixed across redraws and
//! never changes which original report a citation or follow-up belongs to.
use super::*;
use crate::ui::studio::box_view;
use uuid::Uuid;

const CHOICES: [&str; 4] = ["更喜欢甲", "更喜欢乙", "相当", "都需返工"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Blind,
    Revealed,
    Full,
}

enum Action {
    Choose(&'static str),
    Reveal,
    Open,
}

#[derive(Clone, Copy)]
pub(super) struct Review {
    id: Uuid,
    choice: Option<&'static str>,
    resumed: bool,
    stage: Stage,
}

impl Review {
    pub(super) fn new(resumed: bool) -> Self {
        Self {
            id: Uuid::new_v4(),
            choice: None,
            resumed,
            stage: Stage::Blind,
        }
    }

    fn order(self) -> [usize; 2] {
        if self.id.as_bytes()[0] & 1 == 0 {
            [0, 3]
        } else {
            [3, 0]
        }
    }

    pub(super) fn full(self) -> bool {
        self.stage == Stage::Full
    }

    fn apply(&mut self, action: Action) {
        match (self.stage, action) {
            (Stage::Blind, Action::Choose(value)) => self.choice = Some(value),
            (Stage::Blind, Action::Reveal) if self.choice.is_some() => self.stage = Stage::Revealed,
            (Stage::Blind, Action::Open) if self.choice.is_none() => self.stage = Stage::Full,
            (Stage::Revealed, Action::Open) => self.stage = Stage::Full,
            _ => {}
        }
    }

    fn feedback(self, report: &Outcome) -> String {
        let (solo, team) = report.comparison_seconds();
        let [first, second] = self.order().map(|i| {
            let seconds = if i == 0 { solo } else { team };
            format!("{} · {seconds:.1} 秒", report.rows[i].title)
        });
        format!(
            "甲 · {first}　乙 · {second}　已选 · {}",
            self.choice.unwrap_or_default()
        )
    }

    pub(super) fn summary(self) -> String {
        let sources = ["单助手", "", "", "小组汇总"];
        let [first, second] = self.order();
        format!(
            "甲 · {}　乙 · {}　{}",
            sources[first],
            sources[second],
            self.choice.unwrap_or("已跳过盲评")
        )
    }
}

impl Workspace {
    fn change_review(&mut self, id: Uuid, action: Action, cx: &mut Context<Self>) {
        let d = &mut self.delivery_editor;
        if d.stop.is_some() || d.partial.is_some() {
            return;
        }
        let Some((_, report)) = &mut d.outcome else {
            return;
        };
        let Some(review) = &mut report.blind else {
            return;
        };
        if review.id != id {
            return;
        }
        review.apply(action);
        d.inspected = None;
        cx.notify();
    }

    pub(super) fn blind_results(
        &self,
        work: &Work,
        report: &Outcome,
        review: Review,
        cx: &Context<Self>,
    ) -> Div {
        let revealed = review.stage == Stage::Revealed;
        let (title, hint) = if revealed {
            (
                "已揭晓分工与耗时",
                "单助手 1 次，小组 3 次。只统计有效请求耗时，结果仅供参考。选择不会保存。",
            )
        } else {
            (
                "先看结果",
                "两份结果已随机排序。请核对原话、遗漏与矛盾。本次选择不会保存，也不会改变分工。",
            )
        };
        let mut card = box_view(cx)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(muted(hint, cx))
            .child(muted(format!("本次要求　{}", work.goal), cx));
        if review.resumed {
            card = card.child(muted("这次补做前已展示过部分结果，评价仅供参考。", cx));
        }
        if let Some(error) = &self.delivery_editor.write_error {
            card = card.child(muted(error.clone(), cx));
        }
        if review.choice.is_none() {
            card =
                card.child(
                    Button::new("blind-skip")
                        .small()
                        .ghost()
                        .label("跳过盲评，查看完整结果")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.change_review(review.id, Action::Open, cx)
                        })),
                );
        }
        for (title, index) in ["结果甲", "结果乙"].into_iter().zip(review.order()) {
            let title = if revealed {
                format!("{title} · {}", report.rows[index].title)
            } else {
                title.to_owned()
            };
            card = card.child(
                v_flex()
                    .gap_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .pt_3()
                    .child(div().font_weight(FontWeight::MEDIUM).child(title))
                    .child(
                        div()
                            .text_size(px(14.))
                            .child(report.rows[index].body.clone()),
                    )
                    .child(self.inspect_answers(work, &report.rows[index], index, false, cx)),
            );
        }
        if revealed {
            // Keep the feedback at the old buttons' location even on long reports.
            return card
                .child(
                    div()
                        .id("blind-feedback")
                        .test_support()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(review.feedback(report)),
                )
                .child(
                    Button::new("blind-full")
                        .small()
                        .primary()
                        .label("查看完整结果并编辑")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.change_review(review.id, Action::Open, cx)
                        })),
                );
        }
        let mut buttons = h_flex().gap_2().flex_wrap();
        for (index, choice) in CHOICES.into_iter().enumerate() {
            buttons = buttons.child(
                Button::new(("blind-choice", index))
                    .small()
                    .label(choice)
                    .when(review.choice == Some(choice), |b| b.primary())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.change_review(review.id, Action::Choose(choice), cx)
                    })),
            );
        }
        card.child(buttons).child(
            Button::new("blind-reveal")
                .small()
                .label("揭晓分工与耗时")
                .disabled(review.choice.is_none())
                .on_click(
                    cx.listener(move |s, _, _, cx| s.change_review(review.id, Action::Reveal, cx)),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, Outcome, Review, Stage};
    use crate::ui::delivery::work::Row;
    use std::time::Duration;
    use uuid::Uuid;

    #[test]
    fn order_maps_only_final_reports_to_the_correct_sources() {
        for (byte, order, sources) in [
            (0, [0, 3], "甲 · 单助手　乙 · 小组汇总"),
            (1, [3, 0], "甲 · 小组汇总　乙 · 单助手"),
        ] {
            let review = Review {
                id: Uuid::from_bytes([byte; 16]),
                ..Review::new(false)
            };
            assert_eq!(review.order(), order);
            assert!(review.summary().starts_with(sources));
        }
    }

    #[test]
    fn reveal_preserves_order_and_choice_and_sums_the_three_team_calls() {
        let report = Outcome {
            rows: ["单助手", "专家一", "专家二", "小组汇总"]
                .into_iter()
                .enumerate()
                .map(|(i, name)| Row {
                    title: name.into(),
                    body: String::new(),
                    duration: Duration::from_secs(i as u64 + 1),
                    items: vec![],
                })
                .collect(),
            ..Outcome::default()
        };
        for (byte, expected) in [
            (0, "甲 · 单助手 · 1.0 秒　乙 · 小组汇总 · 9.0 秒"),
            (1, "甲 · 小组汇总 · 9.0 秒　乙 · 单助手 · 1.0 秒"),
        ] {
            let mut review = Review {
                id: Uuid::from_bytes([byte; 16]),
                ..Review::new(true)
            };
            review.apply(Action::Reveal);
            assert!(review.stage == Stage::Blind);
            review.apply(Action::Choose("更喜欢乙"));
            review.apply(Action::Reveal);
            review.apply(Action::Choose("更喜欢甲"));
            assert!(review.stage == Stage::Revealed);
            assert_eq!(
                review.feedback(&report),
                format!("{expected}　已选 · 更喜欢乙")
            );
            review.apply(Action::Open);
            assert!(review.full());
            assert!(review.summary().contains("更喜欢乙"));
        }
    }

    #[test]
    fn skip_opens_the_full_report_without_recording_a_choice() {
        let mut review = Review::new(false);
        review.apply(Action::Open);
        review.apply(Action::Choose("相当"));
        assert!(review.full());
        assert!(review.choice.is_none());
        assert!(review.summary().contains("已跳过盲评"));
    }
}
