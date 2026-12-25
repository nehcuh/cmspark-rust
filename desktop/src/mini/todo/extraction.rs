//! A single OCR draft stays in the review window. Authorize the exact
//! recipient before sending, and never move the image into the model job.
use super::*;
use crate::{runtime::Model, store::host_activity::extract::Draft};
use gpui_kit::component::Sizable;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Extraction {
    model: Model,
    revision: String,
    stage: Stage,
    // Restore the manual draft on revocation, without overwriting later edits.
    applied: Option<(String, String)>,
}

enum Stage {
    Manual,
    Confirm,
    Running(Arc<AtomicBool>),
    Review(Vec<Draft>),
}
impl Drop for Stage {
    fn drop(&mut self) {
        if let Self::Running(stop) = self {
            stop.store(true, Ordering::Release);
        }
    }
}

impl Review {
    // Check on workspace changes, again on every privileged click, and once
    // more before showing a reply. The revision also covers A -> B -> A.
    pub(super) fn refresh_receiver(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((draft, _)) = &self.draft else {
            return false;
        };
        if draft.text().trim().is_empty() {
            return false;
        }
        let target = self
            .workspace
            .upgrade()
            .and_then(|owner| owner.read(cx).todo_receiver(true));
        match (&self.extraction, &target) {
            (None, None) => return false,
            (Some(old), Some((model, revision)))
                if old.revision == *revision && old.model.same_target(model) =>
            {
                return false;
            }
            _ => {}
        }
        let mut revoked = false;
        if let Some(previous) = self.extraction.take() {
            revoked = !matches!(previous.stage, Stage::Manual) || previous.applied.is_some();
            if let Some((selected, manual)) = previous.applied
                && self.title.read(cx).value().as_str() == selected
            {
                self.title
                    .update(cx, |input, cx| input.set_value(manual, w, cx));
            }
        }
        self.extraction = target.map(|(model, revision)| Extraction {
            model,
            revision,
            stage: Stage::Manual,
            applied: None,
        });
        if revoked {
            self.error = "模型设置已变化，本次提取已失效。请重新核对标题。".into();
        }
        cx.notify();
        revoked
    }

    fn send_ocr(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        if self.refresh_receiver(w, cx) {
            return Ok(());
        }
        let (Some(target), Some((draft, _))) = (&mut self.extraction, &self.draft) else {
            return Ok(());
        };
        if !matches!(target.stage, Stage::Confirm) {
            return Ok(());
        }
        let owner = self.workspace.upgrade().ok_or("工作区已关闭。")?;
        let messages = draft.extraction_messages()?;
        if owner.read(cx).todo_contains_key(draft.text()) {
            return Err("识别文字含有疑似密钥，未发送。请手动填写标题。".into());
        }
        let (worker, stop) = owner.update(cx, |s, _| s.mini_model_worker())?;
        let endpoint = target.model.endpoint.clone();
        let model = target.model.name.clone();
        target.stage = Stage::Running(stop.clone());
        self.error.clear();
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let flag = stop.clone();
            let response = cx
                .background_executor()
                .spawn(async move {
                    let _worker = worker;
                    let mut reply = String::new();
                    endpoint
                        .stream_with_text_limit(
                            &model,
                            messages,
                            flag,
                            false,
                            Some((16384, "提取结果过长。")),
                            |part| reply.push_str(&part),
                        )
                        .map(|_| reply)
                })
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                if s.refresh_receiver(w, cx) || !s.live(cx) {
                    return;
                }
                if stop.load(Ordering::Acquire) {
                    if let Some(target) = &mut s.extraction
                        && matches!(&target.stage, Stage::Running(flag) if Arc::ptr_eq(flag, &stop))
                    {
                        target.stage = Stage::Confirm;
                        s.error = "已取消，或授权已撤销。".into();
                        cx.notify();
                    }
                    return;
                }
                let (Some(target), Some((draft, _))) = (&mut s.extraction, &s.draft) else {
                    return;
                };
                if !matches!(&target.stage, Stage::Running(flag) if Arc::ptr_eq(flag,&stop)) {
                    return;
                }
                let suggestions = response
                    .ok()
                    .filter(|raw| {
                        s.workspace
                            .upgrade()
                            .is_some_and(|owner| !owner.read(cx).todo_contains_key(raw))
                    })
                    .and_then(|raw| draft.suggestions(&raw).ok());
                target.stage = match suggestions {
                    Some(items) => Stage::Review(items),
                    None => {
                        s.error = "未取得可核对的建议，可重试或手动填写标题。".into();
                        Stage::Manual
                    }
                };
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }

    fn apply_title(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.refresh_receiver(w, cx) {
            return;
        }
        let Some(target) = &mut self.extraction else {
            return;
        };
        let Stage::Review(items) = &target.stage else {
            return;
        };
        let Some(item) = items.get(index) else { return };
        let current = self.title.read(cx).value().to_string();
        let manual = target
            .applied
            .take()
            .filter(|(previous, _)| *previous == current)
            .map(|(_, manual)| manual)
            .unwrap_or(current);
        target.applied = Some((item.title.clone(), manual));
        self.title.update(cx, |input, cx| {
            input.set_value(item.title.clone(), w, cx);
            input.focus(w, cx);
        });
        target.stage = Stage::Manual;
        self.error.clear();
        cx.notify();
    }

    pub(super) fn extraction_button(&self, cx: &Context<Self>) -> AnyElement {
        let Some(target) = &self.extraction else {
            return div()
                .text_size(px(12.))
                .text_color(cx.theme().muted_foreground)
                .child("手动核对 · 本机保存")
                .into_any_element();
        };
        let label = match &target.stage {
            Stage::Manual => "用本机模型提取",
            Stage::Running(_) => "停止提取",
            _ => "返回截图",
        };
        Button::new("mini-todo-extract")
            .small()
            .ghost()
            .label(label)
            .on_click(cx.listener(|s, _, w, cx| {
                if s.refresh_receiver(w, cx) {
                    return;
                }
                if let Some(target) = &mut s.extraction {
                    target.stage = if matches!(target.stage, Stage::Manual) {
                        Stage::Confirm
                    } else {
                        Stage::Manual
                    };
                    s.error.clear();
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    pub(super) fn extraction_panel(&self, text: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let target = self.extraction.as_ref()?;
        let muted = cx.theme().muted_foreground;
        let panel = v_flex().flex_1().min_h_0().gap_2();
        let scroll = v_flex()
            .id("mini-todo-ocr-review")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_2();
        let receiver = format!("{} · {}", target.model.name, target.model.endpoint.base());
        Some(
            match &target.stage {
                Stage::Manual => return None,
                Stage::Confirm => panel
                    .child("仅发送下方识别文字，不发送截图或编辑的标题。")
                    .child(div().text_size(px(12.)).text_color(muted).child(receiver))
                    .child(scroll.child(text.to_owned()))
                    .child(
                        Button::new("mini-todo-send")
                            .small()
                            .label("确认发送文字并提取一次")
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Err(error) = s.send_ocr(w, cx) {
                                    s.error = error;
                                    cx.notify();
                                }
                            })),
                    ),
                Stage::Running(_) => panel
                    .justify_center()
                    .child("正在提取待办建议…")
                    .child(div().text_size(px(12.)).text_color(muted).child(receiver)),
                Stage::Review(items) if items.is_empty() => panel
                    .justify_center()
                    .child("没有找到明确的待办，可手动填写标题。"),
                Stage::Review(items) => {
                    panel
                        .child("请核对原文。选用标题后仍需手动保存。")
                        .child(scroll.children(items.iter().enumerate().map(|(i, item)| {
                            v_flex()
                                .flex_shrink_0()
                                .gap_1()
                                .rounded(px(8.))
                                .bg(cx.theme().muted)
                                .p_2()
                                .child(item.title.clone())
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(muted)
                                        .child(format!("{} ·「{}」", item.owner, item.quote)),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("mini-todo-use-{i}")))
                                        .small()
                                        .label("选用标题")
                                        .on_click(
                                            cx.listener(move |s, _, w, cx| s.apply_title(i, w, cx)),
                                        ),
                                )
                        })))
                }
            }
            .into_any_element(),
        )
    }
}
