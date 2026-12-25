//! A desktop-owned quick chat shares the normal transcript and model stream.
//! It never borrows the editor or the extension's overlay lease.
use crate::{Store, Workspace, inference, menu};
use gpui_kit::{AnyWindowHandle, Context};
use uuid::Uuid;

// Only a pending, unsent draft holds bytes. Never persist the expanded file
// content, borrow an extension upload slot or return it as conversation history.
pub(crate) struct Files {
    pub(crate) names: Vec<String>,
    pub(crate) background: String,
    pub(crate) pictures: Vec<inference::Picture>,
    pub(crate) digest: String,
    pub(crate) limits: crate::store::host_config::UploadLimits,
    pub(crate) selection: Uuid,
}

pub(crate) struct Project {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) revision: i64,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) token: Option<Uuid>,
    pub(crate) window: Option<AnyWindowHandle>,
    pub(crate) thread: String,
    pub(crate) draft: String,
    pub(crate) draft_taints: crate::store::taints::TaintSet,
    pub(crate) files: Option<Files>,
    pub(crate) project: Option<Project>,
    pub(crate) last_reply: Option<String>,
    pub(crate) ticket: Option<u64>,
    closed_at: Option<std::time::Instant>,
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
    if let Some(db) = s.local.as_ref() {
        chat.reopen(db);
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
            self.closed_at = Some(std::time::Instant::now());
        }
    }
    fn reopen(&mut self, db: &Store) {
        let Some(closed) = self.closed_at.take() else {
            return;
        };
        if self.thread.is_empty()
            || !self.draft.is_empty()
            || self.files.is_some()
            || self.running(db)
        {
            return;
        }
        let minutes = db.quick_idle();
        if minutes >= 0 && closed.elapsed().as_secs() >= minutes as u64 * 60 {
            self.reset()
        }
    }
    pub(crate) fn reset(&mut self) {
        self.thread.clear();
        if self.draft.is_empty() {
            self.draft_taints = crate::store::taints::TaintSet::public();
        }
        self.project = None;
        self.files = None;
        self.ticket = None;
        self.last_reply = None;
    }
    pub(crate) fn resume(&mut self, thread: String, last: String) {
        self.thread = thread;
        self.project = None;
        self.files = None;
        self.last_reply = Some(last);
        self.ticket = None;
    }
    pub(crate) fn running(&self, db: &Store) -> bool {
        // Pure in-memory check against active `Store::runs` (ZERO SQLite I/O — `R9-P1-01`)
        // so read-blocking SQLite lock contention can never cause Mini Stop to silently no-op,
        // while strictly scoping ownership to `self.ticket` so Mini never hijacks or cancels
        // a foreign turn started from another window on the same thread.
        if self.thread.is_empty() {
            return false;
        }
        let Some(ticket) = self.ticket else {
            return false;
        };
        db.run_thread_for_ticket(ticket).is_some()
            && db
                .run_public_id(ticket)
                .is_none_or(|pub_id| pub_id == self.thread)
    }
}

impl Workspace {
    pub(crate) fn quick_scope(&self, cx: &gpui_kit::App) -> crate::Result<Option<String>> {
        if self.studio.quitting || self.studio.migration.busy() {
            return Err("工作区正在关闭或导入。请稍后再试。".into());
        }
        if self.chosen.is_empty() {
            return Err("请先在主窗口选择模型。".into());
        }
        if self.local.is_none() {
            return Err("请先打开工作区。".into());
        }
        let chat = &self.studio.quick;
        if chat.thread.is_empty() {
            return Ok(None);
        }
        let last = self.quick_tail(&chat.thread, cx)?;
        if Some(&last) != chat.last_reply.as_ref() {
            return Err("对话已在其他窗口更改，请在主窗口继续或新建对话。".into());
        }
        Ok(Some(last))
    }
    pub(crate) fn send_quick(
        &mut self,
        body: &str,
        endpoint: inference::Endpoint,
        delivery: crate::Delivery,
        plan: crate::Prepared,
        explicit_text: bool,
        cx: &mut Context<Self>,
    ) -> crate::Result<()> {
        let has_files = self.studio.quick.files.is_some();
        let mut draft_taints = self.studio.quick.draft_taints.clone();
        if self
            .studio
            .quick
            .files
            .as_ref()
            .is_some_and(|f| !f.pictures.is_empty())
        {
            draft_taints.insert(crate::store::taints::TaintClass::VisualFrames);
        }
        let quick_thread = self.studio.quick.thread.clone();
        let complete_taints = self.compute_context_taints(
            Some(&quick_thread),
            &draft_taints,
            &crate::store::taints::TaintSet::public(),
        );
        let research = matches!(plan, crate::Prepared::PublicResearch)
            || (delivery == crate::Delivery::Automatic
                && matches!(plan, crate::Prepared::Text)
                && !has_files
                && complete_taints.is_public()
                && !crate::host::research::offline(body)
                && self.research_allowed_for(Some(&quick_thread))
                && self
                    .resolve_research_consent(
                        crate::host::research::ResearchSurface::Mini,
                        &endpoint,
                        &self.chosen,
                    )
                    .is_ok());
        // Preserve public admission marker (`public_research: true`) for BOTH Mini public
        // search AND Mini Auto/PublicBrowse direct-URL `IsolatedCdp` browsing (`R5-P2-11`)!
        let isolated_browse = matches!(plan, crate::Prepared::IsolatedCdp(_));
        let effective_delivery =
            if delivery == crate::Delivery::Automatic && !research && !isolated_browse {
                crate::Delivery::Text
            } else {
                delivery
            };
        let text_routing_reason = if explicit_text {
            crate::store::diagnostics::RoutingReason::TextOnlySelected
        } else if has_files || !complete_taints.is_public() {
            crate::store::diagnostics::RoutingReason::PublicResearchNonPublicContext
        } else if crate::host::research::offline(body) {
            crate::store::diagnostics::RoutingReason::PublicResearchOfflineVeto
        } else {
            match self.resolve_research_consent(
                crate::host::research::ResearchSurface::Mini,
                &endpoint,
                &self.chosen,
            ) {
                Ok(_) if !self.research_allowed_for(Some(&quick_thread)) => {
                    crate::store::diagnostics::RoutingReason::PublicResearchNonPublicContext
                }
                Ok(_) => crate::store::diagnostics::RoutingReason::PublicResearchEligible,
                Err(reason) => reason,
            }
        };
        let db = self.local.as_mut().ok_or("对话不可用")?;
        let chat = &mut self.studio.quick;
        // Validate prospective receiver disclosure BEFORE persisting the turn or
        // consuming staged files/draft/project, reusing the exact bounded 32-pair /
        // 192 KiB history selector as `begin_for` (`R24-P2-06`, `R25-P2-01`).
        if !research && !matches!(plan, crate::Prepared::IsolatedCdp(_)) {
            let receiver = crate::store::taints::Receiver::from_endpoint(&endpoint, &self.chosen);
            let display_len = chat.files.as_ref().map_or(body.len(), |f| {
                format!("{}\n📎 {}", body, f.names.join(", ")).len()
            });
            #[cfg(target_os = "macos")]
            let adds_private_local = has_files || effective_delivery == crate::Delivery::App;
            #[cfg(not(target_os = "macos"))]
            let adds_private_local = has_files;
            let thread_row = if chat.thread.is_empty() {
                0
            } else {
                db.host_id(&chat.thread, false)?
            };
            let prospective = db.preview_submit_taints(
                thread_row,
                false,
                false,
                display_len,
                &draft_taints,
                adds_private_local,
            )?;
            let has_pictures = chat.files.as_ref().is_some_and(|f| !f.pictures.is_empty());
            if let Err(reason) = db.check_receiver_disclosure(&receiver, &prospective, has_pictures)
            {
                let (delivery_mode, routing_reason, toolset_version) = match &plan {
                    crate::Prepared::Text => (
                        crate::store::diagnostics::DeliveryMode::Text,
                        text_routing_reason,
                        "none",
                    ),
                    crate::Prepared::PublicResearch => (
                        crate::store::diagnostics::DeliveryMode::PublicResearch,
                        crate::store::diagnostics::RoutingReason::PublicResearchEligible,
                        "research_v2",
                    ),
                    crate::Prepared::IsolatedCdp(_) => (
                        crate::store::diagnostics::DeliveryMode::IsolatedCdp,
                        crate::store::diagnostics::RoutingReason::IsolatedCdpEligible,
                        crate::host::coordinator::TrustDomain::IsolatedCdp.toolset_version(),
                    ),
                    crate::Prepared::Chrome(_, suggested) => (
                        crate::store::diagnostics::DeliveryMode::Chrome,
                        if *suggested {
                            crate::store::diagnostics::RoutingReason::ChromeSuggested
                        } else {
                            crate::store::diagnostics::RoutingReason::ChromeExplicitOrBound
                        },
                        "v1",
                    ),
                    #[cfg(target_os = "macos")]
                    crate::Prepared::App(_) => (
                        crate::store::diagnostics::DeliveryMode::App,
                        crate::store::diagnostics::RoutingReason::AppSelected,
                        "app_v1",
                    ),
                };
                let _ = db.record_diagnostic(
                    None,
                    &crate::store::diagnostics::DiagnosticEvent {
                        entry_surface: crate::store::diagnostics::EntrySurface::Mini,
                        delivery_mode,
                        routing_reason,
                        stage: crate::store::diagnostics::DiagnosticStage::Validation,
                        toolset_version,
                        provider: endpoint.provider().protocol(),
                        round: 0,
                        error_code: "receiver_grant_missing",
                        tool_category: "none",
                        tool_name_for_digest: None,
                    },
                );
                return Err(reason.to_owned());
            }
        }
        let project = chat.project.as_ref().map(|p| (p.id.as_str(), p.revision));
        let files = chat
            .files
            .as_ref()
            .map(|f| (f.names.as_slice(), f.background.as_str(), f.digest.as_str()));
        let (req, turn) = db.begin_quick_turn_with_taint(
            &chat.thread,
            body,
            project,
            files,
            effective_delivery,
            draft_taints,
        )?;
        let pictures = chat.files.take().map(|f| f.pictures).unwrap_or_default();
        let assigned = chat.project.take().is_some();
        chat.thread = turn.thread;
        chat.last_reply = Some(turn.reply);
        chat.ticket = Some(req.ticket);
        chat.draft.clear();
        chat.draft_taints = crate::store::taints::TaintSet::public();
        if assigned {
            self.host.quick_projects_changed(db);
        }
        self.dispatch_desktop_turn(
            req,
            endpoint,
            plan,
            research,
            false,
            pictures,
            crate::host::research::ResearchSurface::Mini,
            text_routing_reason,
        );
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
    fn reopen_respects_idle_without_abandoning_a_draft_or_running_turn() {
        let mut db = Store::memory();
        let mut chat = State::default();
        assert!(!db.set_quick_idle(8));
        assert_eq!(db.quick_idle(), 10);
        let (req, turn) = db.begin_quick("", "摘要").unwrap();
        chat.thread = turn.thread.clone();
        chat.ticket = Some(req.ticket);
        let reopen = |chat: &mut State, db: &Store, seconds| {
            chat.closed_at =
                Some(std::time::Instant::now() - std::time::Duration::from_secs(seconds));
            chat.reopen(db);
        };
        reopen(&mut chat, &db, 720);
        assert_eq!(chat.thread, turn.thread);
        db.delta(req.ticket, "保留");
        db.finish(req.ticket, Ok(())).unwrap();
        reopen(&mut chat, &db, 500);
        assert_eq!(chat.thread, turn.thread);
        assert!(db.set_quick_idle(-1));
        reopen(&mut chat, &db, 3600);
        assert_eq!(chat.thread, turn.thread);
        assert!(db.set_quick_idle(0));
        chat.draft = "未发".into();
        reopen(&mut chat, &db, 20);
        assert_eq!(chat.thread, turn.thread);
        chat.draft.clear();
        reopen(&mut chat, &db, 0);
        assert!(chat.thread.is_empty());
        assert!(db.host_id(&turn.thread, false).is_ok());
    }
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
            assert_eq!(request["messages"][0]["role"], "system");
            assert!(
                request["messages"][0]["content"]
                    .as_str()
                    .unwrap()
                    .contains("设备本地日期")
            );
            assert_eq!(
                request["messages"][1],
                json!({"role":"user","content":"快速提问"})
            );
            assert!(request.get("tools").is_none());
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
