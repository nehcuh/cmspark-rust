//! Revoke tool grants independently of the connection and model lifetime.
use super::{Store, inference, json, wire};
use crate::store::private_test_dir;
use gpui_kit::{AppContext, TestAppContext};
use std::sync::atomic::Ordering;

#[gpui_kit::test]
fn remote_selection_retires_local_tools_and_returning_local_requires_new_consent(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (server, _socket, peer, _rx) = wire::fixture::paired(dir.path(), false);
    let (window, app) = crate::tests::fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.toggle_host_tools();
            assert!(!s.host.tools);
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "paired");
            s.toggle_host_tools();
            assert!(s.host.tools);
            // A draft must not retire a live tool grant.
            s.select_provider(inference::Provider::OpenAi, w, cx);
            assert!(s.local_host_tools() && s.host.tools);
            s.apply_test_provider(inference::Provider::OpenAi, w, cx);
            assert!(!s.local_host_tools() && !s.host.tools);
            s.toggle_host_tools();
            assert!(!s.host.tools);
            assert!(s.host.status.contains("本机模型"));
            s.apply_test_provider(inference::Provider::Local, w, cx);
            assert!(s.local_host_tools() && !s.host.tools);
            s.toggle_host_tools();
            assert!(s.host.tools);
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_journal_failure_cannot_resurrect_waiting_calls_or_drop_other_text(cx: &mut TestAppContext) {
    let dir = private_test_dir();
    let (server, _socket, peer, _rx) = wire::fixture::paired(dir.path(), false);
    let (_window, app) = crate::tests::fixture(cx, false);
    let path = dir.path().join("state");
    let db = Store::open(&path).unwrap();
    let failure = rusqlite::Connection::open(path.join("conversations.sqlite3")).unwrap();
    cx.update(|cx| {
        app.update(cx, |s, _| {
            s.local = Some(db);
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "paired");
            s.toggle_host_tools();
            let mut held = vec![];
            for name in ["tool-a", "tool-b", "text"] {
                let db = s.local.as_mut().unwrap();
                db.host_create(&json!({"id":name})).unwrap();
                let row = db.host_id(name, false).unwrap();
                let req = db.host_begin(row, "synthetic", None, None).unwrap();
                s.host.track(db, req.ticket, Some(peer), false);
                let rx = if name != "text" {
                    s.host.live.get_mut(&req.ticket).unwrap().tools_offered = true;
                    let (_, rx) = s
                        .host
                        .browser
                        .dispatch(peer, name, "list_tabs", json!({}))
                        .unwrap();
                    Some(rx)
                } else {
                    None
                };
                held.push((row, req, rx));
            }
            let (text_row, text, _) = held.pop().unwrap();
            s.local.as_mut().unwrap().select(held[0].0).unwrap();
            failure
                .execute_batch(
                    "CREATE TRIGGER no_stop BEFORE UPDATE OF state ON lines WHEN old.state='live'
          BEGIN SELECT RAISE(ABORT,'synthetic write refusal'); END;",
                )
                .unwrap();
            s.toggle_host_tools();
            assert!(!s.host.tools && !s.host.browser.busy());
            assert!(s.host.status.contains("2 项") && s.host.status == s.notice);
            assert_eq!(s.host.live.len(), 1);
            assert!(s.host.live.contains_key(&text.ticket));
            assert!(!text.cancel.load(Ordering::Acquire));
            failure.execute_batch("DROP TRIGGER no_stop").unwrap();
            s.toggle_host_tools();
            assert!(s.host.tools);
            let db = s.local.as_mut().unwrap();
            for (row, req, rx) in held {
                assert!(req.cancel.load(Ordering::Acquire));
                assert!(rx.unwrap().try_recv().unwrap().is_err());
                assert_eq!(db.ticket_for(row), None);
                assert!(!db.delta(req.ticket, "late"));
                assert!(!db.finish(req.ticket, Ok(())).unwrap());
                let history = db.host_history(row).unwrap();
                assert_eq!(history["run_status"], "idle");
                assert_eq!(history["messages"][1]["interrupted"], true);
                db.select(row).unwrap();
                assert_ne!(db.lines.last().unwrap().state, "live");
            }
            assert_eq!(db.ticket_for(text_row), Some(text.ticket));
            db.select(text_row).unwrap();
            assert!(db.delta(text.ticket, "delivered"));
            assert!(db.finish(text.ticket, Ok(())).unwrap());
        })
    });
}

#[gpui_kit::test]
fn disconnect_releases_only_the_replaced_turn(cx: &mut TestAppContext) {
    let dir = private_test_dir();
    let (server, _socket, peer, _rx) = wire::fixture::paired(dir.path(), false);
    let (_window, app) = crate::tests::fixture(cx, false);
    cx.update(|cx| {
        app.update(cx, |s, _| {
            s.host.server = Some(server);
            let next = peer + 1;
            for p in [peer, next] {
                s.host.peers.insert(p);
                s.host.browser.connect(p, "panel", &p.to_string());
            }
            let db = s.local.as_mut().unwrap();
            db.host_create(&json!({"id":"replace"})).unwrap();
            let row = db.host_id("replace", false).unwrap();
            let old = db.host_begin(row, "synthetic", None, None).unwrap();
            s.host.track(db, old.ticket, Some(peer), false);
            s.cache.pending.insert(old.ticket);
            db.stop_thread(row).unwrap();
            let new = db.host_begin(row, "replacement", None, None).unwrap();
            s.host.track(db, new.ticket, Some(next), false);
            s.cache.pending.insert(new.ticket);
            let (_, rx) = s
                .host
                .browser
                .dispatch(next, "replace", "list_tabs", json!({}))
                .unwrap();

            s.notice.clear();
            s.host_disconnected(peer);
            assert!(s.notice.is_empty());
            assert!(!s.host.live.contains_key(&old.ticket));
            assert!(!s.cache.pending.contains(&old.ticket));
            assert!(s.host.peers.contains(&next));
            assert!(s.host.live.contains_key(&new.ticket));
            assert!(s.cache.pending.contains(&new.ticket));
            assert!(s.host.browser.busy() && rx.try_recv().is_err());
            assert!(!new.cancel.load(Ordering::Acquire));
            let db = s.local.as_mut().unwrap();
            assert_eq!(db.ticket_for(row), Some(new.ticket));
            db.select(row).unwrap();
            assert!(db.delta(new.ticket, "delivered"));
            assert!(db.finish(new.ticket, Ok(())).unwrap());

            // The last peer leaves after the database has already gone away.
            s.local.take();
            s.host_disconnected(next);
            assert!(!s.host.live.contains_key(&new.ticket));
            assert!(!s.cache.pending.contains(&new.ticket));
            assert!(!s.host.browser.busy());
        })
    });
}
