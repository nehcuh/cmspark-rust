//! End-to-end grant and browser tests using isolated profiles.

use super::{ClientKind, transport};
use crate::Workspace;
use serde_json::Value;
impl Workspace {
    pub(in crate::host) fn test_issue_assistant(
        &mut self,
        home: &std::path::Path,
        interactive: bool,
    ) -> String {
        let dir =
            crate::data_path(|k| matches!(k, "HOME" | "LOCALAPPDATA").then(|| home.to_path_buf()))
                .unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        if self.host.outbound.server.is_none() {
            self.host.outbound.server =
                Some(transport::Server::start(&dir, self.tx.clone()).unwrap());
        }
        let kind = if interactive {
            ClientKind::Other
        } else {
            ClientKind::Kimi
        };
        let cfg = self
            .host
            .outbound
            .registry
            .issue(
                self.local.as_ref().unwrap(),
                kind,
                interactive,
                &std::env::current_exe().unwrap(),
            )
            .unwrap();
        serde_json::from_str::<Value>(&cfg).unwrap()["mcpServers"]["cmspark"]["env"]["CMSPARK_OUTBOUND_GRANT"].as_str().unwrap().to_string()
    }
}

use super::{Action, Decision, Job, Lease, Phase, Registry, Request, UNKNOWN};
use crate::store::Store;
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[test]
fn failed_installation_cannot_leave_a_live_or_persisted_grant() {
    let db = Store::memory();
    let mut registry = Registry::default();
    let exe = std::env::current_exe().unwrap();
    registry.issue(&db, ClientKind::Kimi, false, &exe).unwrap();
    let refused = registry.provision(&db, ClientKind::Claude, true, &exe, |_| {
        Err("changed".into())
    });
    assert_eq!(refused.unwrap_err(), "changed");
    assert_eq!(registry.grants.len(), 1);
    let saved = Registry::load(&db).unwrap();
    assert_eq!(saved.grants.len(), 1);
    assert_eq!(saved.grants[0].kind, ClientKind::Kimi);
}

fn pending(decision: Option<Decision>) -> (Lease, mpsc::Receiver<crate::Result<Value>>) {
    let (reply, rx) = mpsc::sync_channel(1);
    let session = Uuid::new_v4();
    let until = Instant::now() + Duration::from_secs(5);
    let request = Request {
        grant_hash: "hash".into(),
        session,
        id: "local".into(),
        method: "tools/call".into(),
        params: Value::Null,
        cancel: Default::default(),
        reply,
    };
    let job = Job {
        request,
        op: Action::Navigate,
        args: Value::Null,
        phase: Phase::Execute,
        receiver: async_channel::bounded(1).1,
        decision: Default::default(),
        deadline: until,
    };
    if let Some(d) = decision {
        job.decision.set(d).unwrap()
    }
    (
        Lease {
            peer: 1,
            client: ClientKind::Codex,
            session,
            hash: "hash".into(),
            thread: "mcp-test".into(),
            tab: None,
            until,
            expires: i64::MAX,
            remaining: 10,
            job: Some(job),
        },
        rx,
    )
}

#[gpui_kit::test]
fn only_issued_writes_report_uncertainty_including_pause_and_revoke(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, false);
    cx.update_window(win, |_, _, cx| {
        app.update(cx, |s, cx| {
            for (decision, expected) in [
                (None, "STOPPED_BY_USER"),
                (Some(Decision::Denied), "USER_DENIED"),
                (Some(Decision::Dispatched), UNKNOWN),
            ] {
                let (lease, rx) = pending(decision);
                s.host.outbound.lease = Some(lease);
                s.stop_outbound(cx);
                assert_eq!(rx.try_recv().unwrap().unwrap_err(), expected);
                let audit = s.host.outbound.audit.front().unwrap();
                assert!(audit.contains("navigate"));
                assert_eq!(audit.contains("已拒绝"), decision == Some(Decision::Denied));
                assert_eq!(
                    audit.contains(UNKNOWN),
                    decision == Some(Decision::Dispatched)
                );
            }
            for revoke in [Some(ClientKind::Codex), None] {
                let (lease, rx) = pending(Some(Decision::Dispatched));
                s.host.outbound.lease = Some(lease);
                s.change_outbound(revoke, cx);
                assert_eq!(rx.try_recv().unwrap().unwrap_err(), UNKNOWN);
                assert!(s.host.outbound.notice.contains(UNKNOWN));
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn setup_copy_pause_restart_and_revoke_do_not_grant_browser_access(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, false);
    let dir = crate::store::private_test_dir();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.local = Some(Store::open(dir.path()).unwrap());
            s.page(crate::Page::Settings, w, cx);
            s.host.pair_settings = true;
            s.host.outbound.expanded = true;
            s.host.outbound.adding = Some(ClientKind::Codex);
            s.restore_outbound();
            assert!(!s.host.outbound.available());
        });
        w.render_frame(cx);
        assert!(w.find("outbound-issue").bounds().size.width > gpui_kit::px(0.));
        app.update(cx, |s, cx| s.copy_outbound(ClientKind::Codex, cx));
        let text = cx.read_from_clipboard().and_then(|v| v.text()).unwrap();
        assert!(text.contains("mcp_servers.cmspark"));
        app.update(cx, |s, cx| {
            assert!(s.host.outbound.available());
            assert_eq!(s.host.outbound.clients().len(), 1);
            assert!(!s.host.outbound.clients()[0].1);
            assert!(!s.host.tools && s.host.outbound_peer().is_none());
            s.change_outbound(None, cx);
            s.restore_outbound();
            assert!(s.host.outbound.paused() && !s.host.outbound.available());
            s.change_outbound(None, cx);
            assert!(s.host.outbound.available());
            s.change_outbound(Some(ClientKind::Codex), cx);
            s.restore_outbound();
            assert!(s.host.outbound.clients().is_empty() && !s.host.outbound.available());
        });
    })
    .unwrap();
}
