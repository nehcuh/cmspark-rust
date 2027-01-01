//! A single local utterance belongs to the compact editor that requested it.
//! The worker is dropped with this window, including during recognition.
use super::*;
use crate::{meeting::QuickDictation, transcription::catalog};
use std::path::PathBuf;

const CHANGED: &str = "对话或听写设置已变化，请重新开始听写。";
const NEED_MODEL: &str = "请在「会议」的「本机语音模型」中登记并选用 Whisper。";

#[derive(PartialEq)]
struct Request {
    thread: String,
    path: PathBuf,
    prefs: catalog::Prefs,
}

pub(super) struct Session {
    id: Uuid,
    input: QuickDictation,
}

impl Session {
    pub(super) fn label(&self) -> &'static str {
        if self.input.transcribing() {
            "本机转写中…"
        } else if self.input.ready() {
            "正在听写"
        } else {
            "准备听写…"
        }
    }

    pub(super) fn can_stop(&self) -> bool {
        self.input.ready() && !self.input.transcribing()
    }
}

impl Overlay {
    fn voice_request(&self, cx: &App) -> Result<Request> {
        if !self.quick || !self.owns(cx) || self.projects.is_some() || self.running(cx) {
            return Err(CHANGED.into());
        }
        let owner = self.workspace.upgrade().ok_or(CHANGED)?;
        let app = owner.read(cx);
        if app.studio.quick.thread != self.thread {
            return Err(CHANGED.into());
        }
        // An existing conversation may have been resumed by another editor.
        // The quick window's own ticket does not cover that writer.
        if !self.thread.is_empty() {
            let db = app.local.as_ref().ok_or(CHANGED)?;
            let row = db.host_id(&self.thread, false).map_err(|_| CHANGED)?;
            if db.ticket_for(row).is_some() {
                return Err("当前对话还在生成，请稍后再听写。".into());
            }
        }
        if !app.can_switch_voice() {
            return Err("请先结束进行中的会议操作或语音授权，再开始听写。".into());
        }
        let voice = &app.studio.voice;
        let path = voice
            .selected()
            .filter(|path| app.studio.speech_model() == Some(path) && voice.registered(path))
            .ok_or(NEED_MODEL)?;
        Ok(Request {
            thread: self.thread.clone(),
            path,
            prefs: voice.prefs(),
        })
    }

    pub(super) fn start_voice(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.waiting
            || self.input_busy()
            || self.projects.is_some()
            || !self.quick
            || !self.owns(cx)
            || self.running(cx)
        {
            return;
        }
        let request = match self.voice_request(cx) {
            Ok(request) => request,
            Err(e) => {
                self.error = e;
                cx.notify();
                return;
            }
        };
        self.error.clear();
        self.waiting = true;
        cx.notify();
        let model = catalog::id(&request.path).unwrap_or("Whisper");
        let answer = w.prompt(
            PromptLevel::Warning,
            "允许本次听写使用麦克风？",
            Some(&format!(
                "使用本机 {model} 识别，最长 60 秒。音频不会保存或上传，文字只会追加到当前草稿。"
            )),
            &[PromptButton::cancel("取消"), PromptButton::new("开始听写")],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let confirmed = answer.await == Ok(1);
            let id = Uuid::new_v4();
            let started = this.update_in(cx, |s, _, cx| {
                s.waiting = false;
                cx.notify();
                if !confirmed || s.input_busy() {
                    return false;
                }
                if s.voice_request(cx).as_ref().ok() != Some(&request) {
                    s.error = CHANGED.into();
                    return false;
                }
                match QuickDictation::start(request.path.clone(), request.prefs) {
                    Ok(input) => {
                        s.voice = Some(Session { id, input });
                        true
                    }
                    Err(e) => {
                        s.error = e;
                        false
                    }
                }
            });
            if !matches!(started, Ok(true)) {
                return;
            }
            let mut label = "";
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let pending = this.update_in(cx, |s, w, cx| {
                    // A cancelled session may already have a replacement.
                    let Some(session) = s.voice.as_ref().filter(|session| session.id == id) else {
                        return false;
                    };
                    if s.voice_request(cx).as_ref().ok() != Some(&request) {
                        s.voice = None;
                        s.error = CHANGED.into();
                        cx.notify();
                        return false;
                    }
                    // Appending replaces the whole field, including an IME preedit.
                    // Leave the result queued until selection or cancellation.
                    if !s.input.read(cx).is_composing()
                        && let Some(result) = session.input.poll()
                    {
                        s.voice = None;
                        match result {
                            Ok(text) => s.append_speech(&request.thread, &text, w, cx),
                            Err(e) => s.error = e,
                        }
                        cx.notify();
                        return false;
                    }
                    let next = session.label();
                    if next != label {
                        label = next;
                        cx.notify();
                    }
                    true
                });
                if !matches!(pending, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn stop_voice(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.voice.as_ref().filter(|session| session.can_stop()) {
            session.input.finish();
            cx.notify();
        }
    }

    pub(super) fn cancel_voice(&mut self, cx: &mut Context<Self>) {
        self.voice = None;
        self.error.clear();
        cx.notify();
    }

    fn append_speech(&mut self, thread: &str, text: &str, w: &mut Window, cx: &mut Context<Self>) {
        let text = text.trim();
        if text.is_empty()
            || !self.quick
            || !self.owns(cx)
            || self.thread != thread
            || self.running(cx)
        {
            return;
        }
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        if owner.read(cx).studio.quick.thread != thread {
            return;
        }
        // Read the live input after recognition, including edits made while speaking.
        let mut draft = self.input.read(cx).value().to_string();
        if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
            draft.push('\n');
        }
        draft.push_str(text);
        self.input.update(cx, |input, cx| {
            input.set_value(draft.clone(), w, cx);
            input.focus(w, cx);
        });
        owner.update(cx, |app, cx| {
            app.studio.quick.edit_draft(draft);
            app.checkpoint_mini_later(cx);
        });
        self.error.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{CHANGED, NEED_MODEL, Overlay};
    use gpui_kit::{AppContext, TestAppContext, base::Root, test::TestWindowExt};
    use serde_json::json;

    #[gpui_kit::test]
    fn quick_dictation_requires_current_model_and_per_use_confirmation(cx: &mut TestAppContext) {
        let (_, app) = crate::tests::fixture(cx, false);
        let dir = crate::store::private_test_dir();
        // A catalog entry with no matching bytes cannot pass offline verification.
        let path = dir.path().join("ggml-small.bin");
        cx.update(|cx| {
            app.update(cx, |s, cx| {
                let catalog = json!({"active":"small","entries":{"small":path}});
                let db = s.local.as_ref().unwrap();
                db.set("native.whisper.catalog.1", &catalog.to_string())
                    .unwrap();
                s.studio.voice.restore(db).unwrap();
                s.studio.choose_speech_model(path);
                s.studio.quick.draft = "草稿".into();
                crate::mini::chat::open(s, cx);
            })
        });
        cx.run_until_parked();
        let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        for answer in ["取消", "开始听写"] {
            cx.update_window(window, |_, w, cx| {
                w.render_frame(cx);
                w.click("quick-voice", cx);
            })
            .unwrap();
            cx.run_until_parked();
            assert!(cx.pending_prompt().unwrap().1.contains("60 秒"));
            if answer == "开始听写" {
                cx.update(|cx| app.update(cx, |s, _| s.studio.replace_speech_model(None)));
            }
            cx.simulate_prompt_answer(answer);
            cx.run_until_parked();
            cx.update_window(window, |_, w, cx| {
                let view = Root::read(w, cx)
                    .view()
                    .clone()
                    .downcast::<Overlay>()
                    .unwrap();
                let s = view.read(cx);
                assert!(s.voice.is_none() && !s.waiting);
                assert_eq!(s.error, if answer == "取消" { "" } else { CHANGED });
                assert_eq!(s.input.read(cx).value().as_str(), "草稿");
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn quick_dictation_appends_to_the_live_draft_and_ignores_stale_results(
        cx: &mut TestAppContext,
    ) {
        let (_, app) = crate::tests::fixture(cx, false);
        cx.update(|cx| app.update(cx, crate::mini::chat::open));
        cx.run_until_parked();
        let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            let editor = Root::read(w, cx)
                .view()
                .clone()
                .downcast::<Overlay>()
                .unwrap();
            editor.update(cx, |s, cx| {
                assert!(s.quick);
                s.start_voice(w, cx);
                assert!(!s.waiting && s.voice.is_none());
                assert_eq!(s.error, NEED_MODEL);
                s.input
                    .update(cx, |input, cx| input.set_value("已有内容", w, cx));
                s.append_speech("", " 第一段 ", w, cx);
                assert_eq!(app.read(cx).studio.quick.draft, "已有内容\n第一段");
                s.input
                    .update(cx, |input, cx| input.set_value("手动编辑 ", w, cx));
                s.append_speech("", "第二段", w, cx);
                s.append_speech("stale", "不得回填", w, cx);
                s.append_speech("", "  ", w, cx);
                assert_eq!(s.input.read(cx).value().as_str(), "手动编辑 第二段");
            });
        })
        .unwrap();
        cx.run_until_parked();
        app.read_with(cx, |s, cx| {
            assert_eq!(s.studio.quick.draft, "手动编辑 第二段");
            assert!(s.studio.quick.thread.is_empty());
            assert!(s.input.read(cx).value().is_empty());
        });
    }
}
