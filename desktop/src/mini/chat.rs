//! A desktop-owned quick chat shares the normal transcript and model stream.
//! It never borrows the editor or the extension's overlay lease.
use crate::{Store, Workspace, inference, menu};
use gpui_kit::{AnyWindowHandle, Context};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct State {
    pub(crate) token: Option<Uuid>,
    pub(crate) window: Option<AnyWindowHandle>,
    pub(crate) thread: String,
    pub(crate) draft: String,
    last_reply: Option<String>,
    ticket: Option<u64>,
}

pub(crate) fn open(s: &mut Workspace, cx: &mut Context<Workspace>) {
    if s.studio.quitting || s.local.is_none() {
        return;
    }
    let chat = &mut s.studio.quick;
    if let Some(handle) = chat.window.take() {
        if handle.update(cx, |_, w, cx| menu::raise(w, cx)).is_ok() {
            chat.window = Some(handle);
            return;
        }
    } else if chat.token.is_some() {
        return; // GPUI is still opening the first window.
    }
    let token = Uuid::new_v4();
    chat.token = Some(token);
    let thread = chat.thread.clone();
    s.open_compact_chat(token, thread, true, cx);
}

impl State {
    pub(crate) fn release(&mut self, token: Uuid) {
        if self.token == Some(token) {
            self.window = None;
            self.token = None;
        }
    }
    pub(crate) fn reset(&mut self) {
        self.thread.clear();
        self.ticket = None;
        self.last_reply = None;
    }
    pub(crate) fn running(&self, db: &Store) -> bool {
        !self.thread.is_empty()
            && self.ticket.is_some_and(|ticket| {
                db.host_id(&self.thread, false)
                    .ok()
                    .and_then(|id| db.ticket_for(id))
                    == Some(ticket)
            })
    }
}

impl Workspace {
    pub(crate) fn quick_scope(&self) -> crate::Result<Option<String>> {
        if self.studio.quitting || self.studio.migration.busy() {
            return Err("工作区正在关闭或导入。请稍后再试。".into());
        }
        if self.chosen.is_empty() {
            return Err("请先在主窗口选择模型。".into());
        }
        let db = self.local.as_ref().ok_or("请先打开工作区。")?;
        let chat = &self.studio.quick;
        if chat.thread.is_empty() {
            return Ok(None);
        }
        self.host.ensure_removable(&chat.thread)?;
        let row = db
            .host_id(&chat.thread, false)
            .map_err(|_| "对话已移除，请新建对话。")?;
        if db.ticket_for(row).is_some() {
            return Err("本轮仍在生成，请稍候。".into());
        }
        // A concurrent edit or a newly bound template changes the request.
        // Never append to a different revision under the old window's prompt.
        let last = db.last_message_id(row)?;
        if last != chat.last_reply || db.pack_prefix(row)?.is_some() {
            return Err("对话已在其他窗口更改，请在主窗口继续或新建对话。".into());
        }
        Ok(last)
    }
    pub(crate) fn send_quick(
        &mut self,
        body: &str,
        endpoint: inference::Endpoint,
        cx: &mut Context<Self>,
    ) -> crate::Result<()> {
        let db = self.local.as_mut().ok_or("对话不可用")?;
        let chat = &mut self.studio.quick;
        let (req, turn) = db.begin_quick(&chat.thread, body)?;
        chat.thread = turn.thread;
        chat.last_reply = Some(turn.reply);
        chat.ticket = Some(req.ticket);
        chat.draft.clear();
        self.host.track(db, req.ticket, None, false);
        self.run_text(req, endpoint);
        self.refresh(cx);
        self.update_menu();
        cx.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
    use serde_json::{Value, json};

    #[test]
    fn isolated_creation_keeps_the_workspace_template_and_both_drafts() {
        let mut db = Store::memory();
        let packs = db.packs().unwrap();
        let pack = packs
            .iter()
            .find(|p| p["id"] == "expert-architect")
            .unwrap();
        db.choose_pack(Some(pack)).unwrap();
        db.save_draft("主窗口草稿").unwrap();
        assert!(db.begin_quick("", " ").is_err());
        assert!(db.list("", false).unwrap().is_empty());
        let (first, turn) = db.begin_quick("", "独立提问").unwrap();
        assert_eq!(db.selected, 0);
        assert_eq!(db.draft().unwrap(), "主窗口草稿");
        assert!(db.current_pack().unwrap().is_some());
        assert!(db.pack_prefix(turn.row).unwrap().is_none());
        assert_eq!(
            first.messages,
            vec![json!({"role":"user","content":"独立提问"})]
        );
        assert!(!db.delta(first.ticket, "独立回答"));
        assert!(db.finish(first.ticket, Ok(())).unwrap());
        db.select(turn.row).unwrap();
        db.save_draft("从主窗口继续").unwrap();
        let (second, next) = db.begin_quick(&turn.thread, "追问").unwrap();
        assert_eq!(turn.thread, next.thread);
        assert_eq!(second.messages.len(), 3);
        assert_eq!(second.messages[1]["content"], "独立回答");
        assert_eq!(db.draft().unwrap(), "从主窗口继续");
        db.stop_thread(next.row).unwrap();
        db.archive(true).unwrap();
        assert!(db.begin_quick(&turn.thread, "不能误发").is_err());
        assert!(db.current_pack().unwrap().is_some());
        assert_eq!(db.draft().unwrap(), "主窗口草稿");
    }

    #[gpui_kit::test]
    fn stop_and_new_chat_release_only_the_quick_turn(cx: &mut TestAppContext) {
        use std::sync::atomic::Ordering;
        let (_, app) = crate::tests::fixture(cx, false);
        let trap = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (main, quick, row) = cx.update(|cx| {
            app.update(cx, |s, cx| {
                s.endpoint = format!("http://{}/v1", trap.local_addr().unwrap());
                s.connection_state = crate::connection::State::new(s.endpoint.clone().into());
                s.chosen = "fixture".to_owned();
                let db = s.local.as_mut().unwrap();
                let main = db.begin("主窗口", false).unwrap();
                let (quick, turn) = db.begin_quick("", "小窗").unwrap();
                s.studio.quick.thread = turn.thread;
                s.studio.quick.last_reply = Some(turn.reply);
                s.studio.quick.ticket = Some(quick.ticket);
                s.cache.pending.insert(quick.ticket);
                open(s, cx);
                (main, quick, turn.row)
            })
        });
        cx.run_until_parked();
        let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.click("overlay-input", cx);
            w.input("下一条", cx);
            w.press("enter", cx);
            assert!(!quick.cancel.load(Ordering::Acquire));
            w.click("overlay-send", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(quick.cancel.load(Ordering::Acquire));
        let new = cx.update(|cx| {
            app.update(cx, |s, _| {
                assert_eq!(s.studio.quick.draft, "下一条");
                assert!(!s.cache.pending.contains(&quick.ticket));
                let db = s.local.as_mut().unwrap();
                db.host_begin(row, "其他窗口的新任务", None, None).unwrap()
            })
        });
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.click("overlay-send", cx);
            w.render_frame(cx);
            w.click("quick-new", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(!main.cancel.load(Ordering::Acquire));
        assert!(!new.cancel.load(Ordering::Acquire));
        app.read_with(cx, |s, _| {
            assert_eq!(s.studio.quick.draft, "下一条");
            assert!(s.studio.quick.thread.is_empty());
            assert_eq!(s.local.as_ref().unwrap().ticket_for(row), Some(new.ticket));
        });
    }

    #[gpui_kit::test]
    fn unpaired_window_reopens_and_streams_without_switching_the_main_editor(
        cx: &mut TestAppContext,
    ) {
        use std::{
            io::Write,
            time::{Duration, Instant},
        };
        let (main, app) = crate::tests::fixture(cx, false);
        let (base, server) = crate::inference::tests::serve(|socket, _, bytes| {
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                request["messages"],
                json!([{"role":"user","content":"快速提问"}])
            );
            assert_eq!(request["model"], "local-test");
            socket.write_all("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"真实回复\"}}]}\n\ndata: [DONE]\n\n".as_bytes()).unwrap();
        });
        let (tx, rx) = async_channel::bounded(16);
        let main_tx = cx
            .update_window(main, |_, w, cx| {
                app.update(cx, |s, cx| {
                    assert!(s.host.server.is_none());
                    s.base.update(cx, |b, cx| b.set_value(base, w, cx));
                    s.model.update(cx, |m, cx| m.set_value("local-test", w, cx));
                    s.settings(true, w, cx);
                    s.set_input("主窗口草稿".into(), w, cx);
                    let original = std::mem::replace(&mut s.tx, tx);
                    open(s, cx);
                    open(s, cx);
                    original
                })
            })
            .unwrap();
        cx.run_until_parked();
        let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        assert_eq!(cx.windows().len(), 2);
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find("quick-welcome").visible());
            w.click("overlay-input", cx);
            w.input("快速提问", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            app.update(cx, |s, cx| {
                assert_eq!(s.studio.quick.draft, "快速提问");
                open(s, cx);
                assert_eq!(s.studio.quick.window, Some(window));
            })
        });
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.click("overlay-return", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.windows(), vec![main]);
        cx.update(|cx| app.update(cx, open));
        cx.run_until_parked();
        let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.click("overlay-send", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(app.read_with(cx, |s, _| s.busy()));
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.read_with(cx, |s, _| s.busy()) {
            while let Ok(event) = rx.try_recv() {
                main_tx.try_send(event).unwrap();
            }
            cx.run_until_parked();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        server.join().unwrap();
        app.read_with(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            let id = db.host_id(&s.studio.quick.thread, false).unwrap();
            assert_eq!(
                db.host_history(id).unwrap()["messages"][1]["content"],
                "真实回复"
            );
            assert_eq!(db.selected, 0);
            assert_eq!(s.input.read(cx).value().as_ref(), "主窗口草稿");
            assert!(s.studio.quick.draft.is_empty());
            assert!(s.panel_owns_input());
            assert!(s.host.server.is_none());
        });
    }
}
