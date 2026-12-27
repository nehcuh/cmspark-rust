//! Local presentation only. The random order is fixed across redraws and
//! never changes which original report a citation or follow-up belongs to.
use super::*;
use crate::ui::studio::box_view;
use uuid::Uuid;

const CHOICES: [&str; 4] = ["更喜欢甲", "更喜欢乙", "相当", "都需返工"];

#[derive(Clone, Copy)]
pub(super) struct Review {
    id: Uuid,
    choice: Option<&'static str>,
    resumed: bool,
    pub(super) revealed: bool,
}

impl Review {
    pub(super) fn new(resumed: bool) -> Self {
        Self {
            id: Uuid::new_v4(),
            choice: None,
            resumed,
            revealed: false,
        }
    }

    fn order(self) -> [usize; 2] {
        if self.id.as_bytes()[0] & 1 == 0 {
            [0, 3]
        } else {
            [3, 0]
        }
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
    fn change_review(&mut self, id: Uuid, choice: Option<&'static str>, cx: &mut Context<Self>) {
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
        if review.id != id || review.revealed {
            return;
        }
        if let Some(value) = choice {
            review.choice = Some(value);
        } else {
            review.revealed = true;
        }
        cx.notify();
    }

    pub(super) fn blind_results(
        &self,
        work: &Work,
        report: &Outcome,
        review: Review,
        cx: &Context<Self>,
    ) -> Div {
        let mut card = box_view(cx)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("先看结果"))
            .child(muted(
                "两份结果已随机排序。请核对原话、遗漏与矛盾。本次选择不会保存，也不会改变分工。",
                cx,
            ))
            .child(muted(format!("本次要求　{}", work.goal), cx));
        if review.resumed {
            card = card.child(muted("这次补做前已展示过部分结果，评价仅供参考。", cx));
        }
        if let Some(error) = &self.delivery_editor.write_error {
            card = card.child(muted(error.clone(), cx));
        }
        if review.choice.is_none() {
            card = card.child(
                Button::new("blind-skip")
                    .small()
                    .ghost()
                    .label("跳过盲评，查看完整结果")
                    .on_click(cx.listener(move |s, _, _, cx| s.change_review(review.id, None, cx))),
            );
        }
        for (title, index) in ["结果甲", "结果乙"].into_iter().zip(review.order()) {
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
                    ),
            );
        }
        let mut buttons = h_flex().gap_2().flex_wrap();
        for (index, choice) in CHOICES.into_iter().enumerate() {
            buttons =
                buttons.child(
                    Button::new(("blind-choice", index))
                        .small()
                        .label(choice)
                        .when(review.choice == Some(choice), |b| b.primary())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.change_review(review.id, Some(choice), cx)
                        })),
                );
        }
        card.child(buttons).child(
            Button::new("blind-reveal")
                .small()
                .label("揭晓分工与耗时")
                .disabled(review.choice.is_none())
                .on_click(cx.listener(move |s, _, _, cx| s.change_review(review.id, None, cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Review;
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
}
