use super::*;
use crate::{
    inference::Provider,
    meeting::{Preview, Purpose},
    runtime::{LANGUAGES, Model},
};
use std::time::Instant;

impl Workspace {
    fn live_recording(&self) -> Option<u64> {
        if self.studio.quitting || self.page != Page::Meetings {
            return None;
        }
        self.studio
            .runtime
            .recording()
            .filter(|r| r.ready.is_some() && !r.stopping())
            .map(|r| r.id)
    }

    pub(crate) fn update_captions(&self) {
        let Some(captions) = &self.studio.mac.captions else {
            return;
        };
        let endpoint = self
            .live_recording()
            .and_then(|_| self.active_endpoint().ok());
        captions.assist_tick(endpoint, &self.chosen, self.request_usage);
    }

    fn request_assistant(&mut self, purpose: Purpose, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.live_recording() else {
            return;
        };
        let Some(source) = self.studio.mac.captions.clone() else {
            return;
        };
        if self.studio.mac.caption_prompt.is_some() || source.assistance().active {
            return;
        }
        let Some(title) = purpose.title() else { return };
        let Ok(endpoint) = self.active_endpoint() else {
            self.notice = "请在设置中选择本机模型。".into();
            cx.notify();
            return;
        };
        if self.chosen.is_empty() || endpoint.provider() != Provider::Local {
            self.notice = "实时字幕助手仅支持已配置的本机模型。".into();
            cx.notify();
            return;
        }
        let model = Model {
            endpoint,
            name: self.chosen.clone(),
            usage: self.request_usage,
        };
        let detail = format!(
            "会议 #{id} · {title}\n模型  {}\n地址  {}\n仅分批发送确认后新录制的完整字幕片段。不会发送音视频、之前的内容或其他资料。模型结果仅供预览。\n停止录制、离开会议页或关闭助手后停止发送。本机网关仍可能转发，已发送的文字不能撤回。",
            model.name,
            model.endpoint.base()
        );
        let ticket = uuid::Uuid::new_v4();
        self.studio.mac.caption_prompt = Some(ticket);
        self.studio.mac.caption_languages = false;
        let start = Instant::now();
        let answer = w.prompt(
            PromptLevel::Warning,
            "允许本次录制使用字幕助手？",
            Some(&detail),
            &[
                PromptButton::cancel("取消"),
                PromptButton::new("仅限本次录制"),
            ],
            cx,
        );
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let confirmed = answer.await == Ok(1);
            let _ = this.update(cx, |s, cx| {
                if s.studio.mac.caption_prompt != Some(ticket) {
                    return;
                }
                s.studio.mac.caption_prompt = None;
                if !confirmed {
                    s.notice = "已取消，没有发送字幕。".into();
                } else if start.elapsed().as_secs() >= 90
                    || s.live_recording() != Some(id)
                    || !s
                        .studio
                        .mac
                        .captions
                        .as_ref()
                        .is_some_and(|c| c.same(&source))
                    || s.chosen != model.name
                    || s.request_usage != model.usage
                    || !s
                        .active_endpoint()
                        .is_ok_and(|e| model.endpoint.same_connection(&e))
                    || !source.enable(purpose, model)
                {
                    s.notice = "确认已过期或当前录制、字幕、模型已变化，请重新核对。".into();
                } else {
                    s.notice.clear();
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn caption_controls(&self, captions: &Preview, cx: &Context<Self>) -> Div {
        let output = captions.assistance();
        let pending = self.studio.mac.caption_prompt.is_some();
        let local = !self.chosen.is_empty()
            && self
                .active_endpoint()
                .is_ok_and(|e| e.provider() == Provider::Local);
        let mut area = v_flex()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().border);
        if !output.status.is_empty() {
            area = area.child(muted(output.status, cx));
        }
        if output.active {
            return area
                .children(
                    output
                        .results
                        .into_iter()
                        .map(|line| div().text_size(px(14.)).child(line)),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(muted("模型生成 · 仅本次预览", cx))
                        .child(
                            Button::new("captions-revoke")
                                .small()
                                .label("停止并清除助手")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(c) = &s.studio.mac.captions {
                                        c.disable();
                                    }
                                    cx.notify();
                                })),
                        ),
                );
        }
        if !local {
            return area.child(muted(
                "配置本机文本模型后，可在录制期间翻译或提炼要点。",
                cx,
            ));
        }
        area.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("captions-translate")
                        .small()
                        .label("实时翻译")
                        .disabled(pending)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.studio.mac.caption_languages = !s.studio.mac.caption_languages;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("captions-highlights")
                        .small()
                        .label("提炼要点")
                        .disabled(pending)
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.request_assistant(Purpose::Highlights, w, cx)
                        })),
                ),
        )
        .when(self.studio.mac.caption_languages, |v| {
            v.child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(LANGUAGES.iter().enumerate().map(|(index, &lang)| {
                        Button::new(("live-language", index))
                            .small()
                            .ghost()
                            .label(lang)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.request_assistant(Purpose::Translate(index), w, cx)
                            }))
                    })),
            )
        })
    }
}
