use super::*;
use std::sync::atomic::AtomicBool;
#[cfg(unix)]
use std::{fs, os::unix::fs::PermissionsExt};

#[cfg(windows)]
pub(super) mod live_agent;

const TOKEN: &str = "sdk-test-only-1095";
fn http(url: &str) -> Target {
    Target::HttpsOrLoopback { url: url.into() }
}
fn dir() -> tempfile::TempDir {
    crate::store::private_test_dir()
}

#[test]
fn vault_id_is_scoped_to_the_exact_profile_and_public_listing_has_no_details() {
    let root = dir();
    let url = "https://example.test/private-path";
    let db = Store::open(root.path()).unwrap();
    let p = Profile::new("calendar", http(url), true, TOKEN, "").unwrap();
    let original = p.account().unwrap();
    change(&db, &p, false).unwrap();
    let prepared = p.prepare(Mode::List, "", "").unwrap();
    assert!(prepared.preview.contains(url) && !prepared.preview.contains(TOKEN));
    let private = Profile::new("hidden", http(url), false, TOKEN, "").unwrap();
    assert!(private.account().unwrap() != original);
    change(&db, &private, false).unwrap();
    assert!(change(&db, &p, false).is_err());
    assert!(!db.get(KEY).unwrap().unwrap().contains(TOKEN));
    drop(db);
    let db = Store::open(root.path()).unwrap();
    let entries = list(&db).unwrap();
    assert!(entries[0] == p && entries[1] == private);
    assert!(entries[0].prepare(Mode::Agent, "x", "").is_err());
    let public = public_list(&db, "mcp.list").unwrap();
    assert_eq!(public["servers"].as_array().unwrap().len(), 1);
    assert_eq!(public["servers"][0]["name"], "calendar");
    assert_eq!(public["servers"][0]["enabled"], true);
    assert_eq!(public["servers"][0]["connection"]["status"], "disconnected");
    assert_eq!(public["servers"][0]["tools"], json!([]));
    for hidden in [
        "hidden",
        TOKEN,
        &original,
        "example.test",
        "private-path",
        "Bearer",
        "credential",
    ] {
        assert!(!public.to_string().contains(hidden));
    }
    assert!(public_list(&db, "mcp.call").is_err());
    let mut moved = p.clone();
    moved.target = http("https://other.test/mcp");
    let failed =
        moved
            .prepare(Mode::List, "", "")
            .unwrap()
            .execute_with(&AtomicBool::new(false), |slot| {
                assert_ne!(slot, original);
                Err("missing".into())
            });
    assert_eq!(failed.unwrap_err(), "missing");
    assert!(change(&db, &moved, true).is_err());
    change(&db, &p, true).unwrap();
    assert_eq!(public_list(&db, "mcp.list").unwrap()["servers"], json!([]));
}

#[test]
fn unsafe_destinations_and_credential_fields_are_rejected() {
    for url in [
        "http://127.0.0.1:8230/mcp",
        "http://outside.test",
        "https://safe.test/path?token=x",
        "https://safe.test/sdk-test-only-1095",
    ] {
        assert!(Profile::new("test", http(url), false, TOKEN, "").is_err());
    }
    for token in [
        "bad\nheader",
        "containing space",
        "\0",
        "a\rb",
        "bad\\slash",
        "bad\"quote",
    ] {
        assert!(Profile::new("test", http("https://safe.test"), false, token, "").is_err());
    }
    for name in [
        "PATH",
        "DYLD_INSERT_LIBRARIES",
        "DYLD_FAKE_TOKEN",
        "LD_PRELOAD",
        "MCP_TOKEN=x",
        "MCP_TOKEN\n",
    ] {
        assert!(!env_name(name));
    }
    assert!(env_name("PROVIDER_API_KEY") && env_name("MCP_TOKEN"));
    let db = Store::memory();
    db.set(KEY, r#"[{"name":"crafted","token":"bad"}]"#)
        .unwrap();
    assert!(public_list(&db, "mcp.list").is_err());
    let p = Profile::new("test", http("https://safe.test"), false, TOKEN, "").unwrap();
    let prepared = p.prepare(Mode::List, "", "").unwrap();
    assert!(
        prepared
            .execute_with(&AtomicBool::new(true), |_| panic!("cancelled lookup"))
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn local_agent_receives_only_selected_variable_and_cannot_echo_it_or_rebind_program() {
    let root = dir();
    let exe = root.path().join("agent");
    let script = r#"#!/bin/sh
set -eu
[ "$FIXTURE_TOKEN" = 'sdk-test-only-1095' ]
[ -z "${CARGO_HOME-}" ]
read -r input
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read -r input
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"test"}}'
read -r input
printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"test","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$FIXTURE_TOKEN"
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#;
    fs::write(&exe, script).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let entry = Profile::new(
        "draft",
        Target::Program {
            agent: true,
            program: exe.clone(),
            root: root.path().to_owned(),
            args: "[]".into(),
        },
        true,
        TOKEN,
        "FIXTURE_TOKEN",
    )
    .unwrap();
    let db = Store::memory();
    change(&db, &entry, false).unwrap();
    let public = public_list(&db, "acp.list").unwrap();
    assert_eq!(public["agents"][0]["id"], "draft");
    for hidden in [TOKEN, "FIXTURE_TOKEN", root.path().to_str().unwrap()] {
        assert!(!public.to_string().contains(hidden));
    }
    assert!(entry.prepare(Mode::Terminal, "", "").is_err());
    assert!(entry.prepare(Mode::List, "", "").is_err());
    let invocation = entry.prepare(Mode::Agent, "task", "").unwrap();
    assert!(invocation.preview.contains("FIXTURE_TOKEN") && !invocation.preview.contains(TOKEN));
    let error = invocation
        .execute_with(&AtomicBool::new(false), |slot| {
            assert_eq!(slot, entry.account().unwrap());
            Ok(Zeroizing::new(TOKEN.into()))
        })
        .unwrap_err();
    assert!(!error.contains(TOKEN) && error.contains("已隐藏响应"));
    let (_, binding) = entry.target.review().unwrap();
    assert!(entry.check_review(binding.as_deref()).is_ok());
    assert!(Profile::new("draft", entry.target.clone(), false, "", "FIXTURE_TOKEN").is_err());
    fs::write(exe, "#!/bin/sh\nexit 2").unwrap();
    assert!(entry.prepare(Mode::Agent, "task", "").is_err());
    let after = Profile::new("draft", entry.target, false, TOKEN, "FIXTURE_TOKEN").unwrap();
    assert!(after.check_review(binding.as_deref()).is_err());
}

#[test]
#[ignore = "run npm test in desktop/tests/integration with the optional SDK test clients"]
fn live_sdks() {
    let node = PathBuf::from(std::env::var_os("CMSPARK_FIXTURE_NODE").unwrap());
    let fixture = PathBuf::from(
        std::env::var_os("CMSPARK_COMPAT_FIXTURES")
            .expect("run npm test in desktop/tests/integration"),
    )
    .join("host-profile.mjs");
    #[cfg(windows)]
    let root = crate::execution::fixture_project();
    #[cfg(unix)]
    let root = dir();
    for (name, mode) in [("mcp", Mode::Call), ("acp", Mode::Agent)] {
        let p = Profile::new(
            name,
            Target::Program {
                agent: mode == Mode::Agent,
                program: node.clone(),
                root: root.path().to_owned(),
                args: json!([fixture, name]).to_string(),
            },
            false,
            TOKEN,
            "FIXTURE_TOKEN",
        )
        .unwrap();
        let link = crate::execution::Conversation::new(&p).unwrap();
        for turn in [0, 1, 2] {
            let goal = ["仅起草返还金额差异", "检查发票格式", "说明刚才的依据"][turn];
            let mut prepared = if mode == Mode::Agent {
                panel::agent_turn(&p, goal, turn == 0).unwrap()
            } else {
                p.prepare(mode, "lookup", "{}").unwrap()
            };
            if turn > 0 {
                link.attach(&mut prepared).unwrap();
            }
            assert!(!prepared.can_confirm(prepared.ticket, 1));
            prepared.created -= std::time::Duration::from_secs(1);
            assert!(prepared.can_confirm(prepared.ticket, 1));
            let text = prepared
                .execute_with(&AtomicBool::new(false), |slot| {
                    assert_eq!(slot, p.account().unwrap());
                    Ok(Zeroizing::new(TOKEN.into()))
                })
                .unwrap();
            assert!(
                text.contains(&format!("{name}-verified-{}", turn.max(1))),
                "{name} {turn}"
            );
            assert!(!text.contains(TOKEN));
            if mode == Mode::Agent {
                let expected = panel::agent_prompt(goal, turn == 0).unwrap();
                let fingerprint = hex::encode(digest(&SHA256, expected.as_bytes()));
                assert!(
                    text.contains(&fingerprint),
                    "different scope or extra materials at ACP receiver"
                );
            }
        }
    }
}
