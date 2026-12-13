use super::*;
use crate::{
    Store,
    host::wire::fixture::{paired, read},
    store::private_test_dir,
};
use gpui_kit::{AppContext, TestAppContext};
use std::{fs, path::Path};

fn sample(dir: &Path) -> Catalog {
    let first = Catalog::load(dir).unwrap();
    let mut book = first.clone();
    book.enroll(
        PathBuf::from(r"C:\private-fixture\example.exe"),
        "a".repeat(64),
        "c".repeat(64),
    )
    .unwrap();
    book.commit(dir, &first).unwrap();
    Catalog::load(dir).unwrap()
}

#[test]
fn vault_is_bound_to_the_private_store_and_cannot_be_probed_for_unregistered_files() {
    let dir = private_test_dir();
    let other = private_test_dir();
    let mut a = sample(dir.path());
    let listing = a.list("apps.list");
    assert_eq!(listing["platform"], "win32");
    assert_eq!(listing["scope"], "identity_only");
    assert_eq!(listing["entries"][0]["policy"], "manual");
    assert!(!listing.to_string().contains("private-fixture"));
    let copy = dir.path().join(registry::STORE);
    assert!(!String::from_utf8_lossy(&fs::read(&copy).unwrap()).contains("private-fixture"));
    fs::copy(copy, other.path().join(registry::STORE)).unwrap();
    assert!(Catalog::load(other.path()).is_err());
    let first = a.clone();
    a.entries[0].enable(false);
    a.commit(dir.path(), &first).unwrap();
    assert_eq!(a.commit(dir.path(), &first), Err(STALE));
    assert!(
        a.parse(&json!({"type":"apps.check_drift","token":a.entries[0].token}))
            .is_err()
    );
    assert!(matches!(
        a.parse(&json!({"type":"apps.drift_status","token":a.entries[0].token})),
        Ok(Request::Reply(_))
    ));
    for request in [
        json!({"type":"apps.add","kind":"gui","origin":"manual-paste","path":"never-probe","policy":"manual"}),
        json!({"type":"apps.add","kind":"gui","origin":"desktop-picker","policy":"auto"}),
        json!({"type":"apps.add","kind":"gui","origin":"desktop-picker","policy":"manual","exe":{}}),
        json!({"type":"apps.set_policy","token":a.entries[0].token,"policy":"ai"}),
        json!({"type":"apps.window","token":a.entries[0].token,"intent":"open"}),
        json!({"type":"apps.check_drift","token":"win.app.unknown"}),
        json!({"type":"apps.drift_status","token":a.entries[0].token,"path":"never-probe"}),
        json!({"type":"apps.remove","token":a.entries[0].token,"user_gesture":true}),
    ] {
        assert!(a.parse(&request).is_err())
    }
}

#[test]
fn rollback_does_not_clear_a_suspension_or_reuse_an_invalidated_approval() {
    let dir = private_test_dir();
    let mut book = sample(dir.path());
    let old = "a".repeat(64);
    let changed = "d".repeat(64);
    let cert = "c".repeat(64);
    let consent = json!({"type":"apps.reapprove","token":book.entries[0].token,
        "expected_old_sha256":old,"expected_observed_sha256":changed});
    assert!(book.parse(&consent).is_err());
    let entry = &mut book.entries[0];
    assert_eq!(entry.status()["status"], "not_checked");
    assert_eq!(
        entry.inspect(&old, &cert).unwrap().0["status"],
        "matches_pin"
    );
    assert!(entry.inspect(&changed, &"b".repeat(64)).is_err());
    assert_eq!(
        entry.inspect(&changed, &cert).unwrap().0["status"],
        "suspended"
    );
    assert_eq!(entry.inspect(&old, &cert).unwrap().0["status"], "suspended");
    assert!(entry.check_review(&consent, &changed, &cert).is_err());
    entry.inspect(&changed, &cert).unwrap();
    for field in ["expected_old_sha256", "expected_observed_sha256"] {
        let mut invalid = consent.clone();
        invalid[field] = json!("9".repeat(64));
        assert!(entry.reapprove(&invalid, &changed, &cert).is_err());
    }
    assert!(
        entry
            .reapprove(&consent, &changed, &"1".repeat(64))
            .is_err()
    );
    assert!(entry.reapprove(&consent, &old, &cert).is_err());
    entry.enable(false);
    entry.enable(true);
    assert!(entry.check_review(&consent, &changed, &cert).is_err());
    assert_eq!(entry.status()["status"], "review_again");
    entry.inspect(&changed, &cert).unwrap();
    assert!(matches!(
        book.parse(&consent),
        Ok(Request::Action(Action::Approve))
    ));
    assert_eq!(
        book.list("apps.list")["entries"][0]["binary_drift"]["restore_policy"],
        "manual"
    );
    let entry = &mut book.entries[0];
    let result = entry.reapprove(&consent, &changed, &cert).unwrap();
    assert_eq!(result["status"], "reapproved");
    assert_eq!(result["policy"], "manual");
    assert_eq!(entry.pin, changed);
    assert!(entry.reapprove(&consent, &changed, &cert).is_err());
    assert_eq!(entry.status()["status"], "not_checked");
}

#[test]
fn refuses_nonlocal_aliases_untrusted_paths_and_unverified_bytes() {
    for invalid in [
        r"\\server\dir\foo.exe",
        r"\\?\C:\dir\app.exe",
        r"C:\a\..\app.exe",
        r"C:\a\foo.exe:data.exe",
        r"C:\a\NUL.exe",
        r"C:\a\foo.cmd",
        r"C:\a.\app.exe",
        "C:\\a\\\u{202e}app.exe",
    ] {
        assert!(!verify::supported(Path::new(invalid)))
    }
    let dir = private_test_dir();
    let store = private_test_dir();
    let path = dir.path().join("probe.exe");
    fs::write(&path, b"not a program").unwrap();
    let stop = AtomicBool::new(false);
    assert!(verify::measure(path.clone(), dir.path(), &stop).is_err());
    assert!(verify::measure(path.clone(), store.path(), &stop).is_err());
    fs::hard_link(&path, dir.path().join("alias.exe")).unwrap();
    assert!(verify::measure(path.clone(), store.path(), &stop).is_err());
    stop.store(true, Ordering::Release);
    assert!(matches!(
        verify::measure(path, store.path(), &stop),
        Err(STALE)
    ));
}

#[gpui_kit::test]
fn windows_picker_cancel_stale_and_denied_desktop_requests_have_exact_wire_replies(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (server, mut socket, peer, _rx) = paired(dir.path(), false);
    let (window, app) = crate::tests::fixture(cx, false);
    let before = sample(dir.path());
    let token = &before.entries[0].token;
    cx.update_window(window,|_,w,cx|app.update(cx,|s,cx|{
        s.local=Some(Store::open(dir.path()).unwrap());
        s.host.server=Some(server);
        s.host.peers.insert(peer);
        s.host.browser.connect(peer,"tray","not-a-panel");
        let list=json!({"type":"apps.list"});
        assert_eq!(s.identity_request(peer,&list,w,cx).unwrap()["type"],"error");
        s.host.browser.disconnect(peer);
        s.host.browser.connect(peer,"panel","panel");
        assert_eq!(s.identity_request(peer,&list,w,cx).unwrap()["entries"][0]["token"],*token);
        s.handle_host(peer,json!({"type":"apps.add","kind":"gui","origin":"desktop-picker","policy":"manual","id":"cancel"}),w,cx);
    })).unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        None
    });
    cx.run_until_parked();
    let cancelled = read(&mut socket);
    assert_eq!(cancelled["id"], "cancel");
    assert_eq!(cancelled["family"], "apps");
    assert_eq!(cancelled["code"], STALE);
    for id in ["deny", "expire", "approve"] {
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                let m = json!({"type":"apps.remove","id":id,"token":token});
                s.handle_host(peer, m.clone(), w, cx);
                assert_eq!(
                    s.identity_request(peer, &m, w, cx).unwrap()["code"],
                    "APPROVAL_PENDING"
                );
            })
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        if id == "expire" {
            cx.update(|cx| {
                app.update(cx, |s, _| {
                    s.host.identity.as_mut().unwrap().since -= TTL;
                    s.host.expire_identity();
                })
            });
        }
        cx.simulate_prompt_answer(if id == "deny" { "取消" } else { "确认" });
        cx.run_until_parked();
        let response = read(&mut socket);
        assert_eq!(response["id"], id);
        assert_eq!(
            response["type"],
            if id == "approve" {
                "apps.updated"
            } else {
                "error"
            }
        );
        assert_eq!(
            Catalog::load(dir.path()).unwrap().entries.len(),
            usize::from(id != "approve")
        );
    }
}
