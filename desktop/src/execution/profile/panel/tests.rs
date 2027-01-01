use super::*;
#[cfg(unix)]
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn acp_scope_is_present_in_each_turn_and_clarifies_direct_actions() {
    for draft in [false, true] {
        for conflict in [
            "直接修",
            "请直接修改文件",
            "帮我直接改一下",
            "审查后直接修复",
            "Check it and then delete test.py",
            "Please apply the patch",
        ] {
            assert!(agent_prompt(conflict, draft).is_err(), "{conflict}");
        }
        for goal in [
            "修改方案是否可行？",
            "执行计划有哪些漏洞",
            "删除按钮是否可见",
            "修复建议有哪些",
            "请不要直接修复",
            "审查导出，给出修改建议。",
            "Review this and do not fix it.",
        ] {
            let prompt = agent_prompt(goal, draft).unwrap();
            assert!(prompt.ends_with(goal));
            assert!(prompt.contains("执行命令、联网"));
            assert_eq!(prompt.starts_with("仅审查"), !draft);
            assert_eq!(prompt.contains("统一差异"), draft);
            assert_eq!(prompt.contains("不要重新读取或生成补丁"), draft);
            assert!(restricted_prompt(&prompt));
        }
    }
}

fn review(db: &Store, m: Value) -> Box<Change> {
    let Reply::Review(change) = prepare(db, &m).unwrap() else {
        panic!("must wait for desktop consent")
    };
    change
}
fn add() -> Value {
    json!({"type":"mcp.add","name":"schedule","server":{
    "transport":"http","url":"https://example.test/mcp","enabled":true,"trust_level":"first-use"}})
}

#[test]
fn exact_mcp_server_form_requires_approval_without_binding_wider_authority() {
    let db = Store::memory();
    assert!(!enabled(&db).unwrap());
    let c = review(&db, add());
    assert!(c.summary.contains("https://example.test/mcp"));
    assert!(list(&db).unwrap().is_empty());
    let reply = c.approve(&db).unwrap();
    assert!(enabled(&db).unwrap());
    assert_eq!(reply["type"], "mcp.servers.updated");
    assert_eq!(reply["servers"][0]["config"]["trust_level"], "manual");
    assert_eq!(reply["servers"][0]["connection"]["status"], "disconnected");
    assert!(!reply.to_string().contains("example.test"));
    let stale = review(&db, json!({"type":"mcp.delete","name":"schedule"}));
    let toggle = review(
        &db,
        json!({"type":"mcp.toggle_server","name":"schedule","enabled":false}),
    );
    assert_eq!(toggle.approve(&db).unwrap()["servers"][0]["enabled"], false);
    assert!(stale.approve(&db).is_err());
    let p = list(&db).unwrap().remove(0);
    assert!(p.prepare(Mode::List, "", "").is_err());
    let change = review(
        &db,
        json!({"type":"mcp.update","name":"schedule","patch":{
        "transport":"http","enabled":true,"url":"https://other.test/mcp","trust_level":"manual"}}),
    );
    change.approve(&db).unwrap();
    let p = list(&db).unwrap().remove(0);
    assert!(
        p.prepare(Mode::List, "", "")
            .unwrap()
            .preview
            .contains("https://other.test/mcp")
    );
    let revoke = json!({"type":"mcp.confirm.revoke","server":"schedule"});
    let Reply::Ready(answer) = prepare(&db, &revoke).unwrap() else {
        panic!()
    };
    assert_eq!(answer["session_scope"], "current_connection");
    assert_eq!(answer["cached_grants"], 0);
    let global = review(&db, json!({"type":"mcp.toggle_enabled","enabled":false}));
    assert!(available(&db, &p));
    global.approve(&db).unwrap();
    assert!(!available(&db, &p));
    let drop = review(&db, json!({"type":"mcp.delete","name":"schedule"}));
    drop.approve(&db).unwrap();
    assert!(list(&db).unwrap().is_empty());
}

#[test]
fn no_secret_transfer_trust_promotion_private_server_probe_or_foreign_grant() {
    let db = Store::memory();
    let target = Target::HttpsOrLoopback {
        url: "https://safe.test/mcp".into(),
    };
    let p = Profile::new("schedule", target.clone(), true, "keychain-secret", "").unwrap();
    change(&db, &p, false).unwrap();
    let hidden = Profile::new("hidden", target, false, "", "").unwrap();
    change(&db, &hidden, false).unwrap();
    for m in [
        json!({"type":"mcp.delete","name":"schedule"}),
        json!({"type":"mcp.toggle_server","name":"hidden","enabled":true}),
        json!({"type":"mcp.update","name":"schedule","patch":add()["server"]}),
        json!({"type":"mcp.confirm.revoke","server":"schedule","session_id":"foreign"}),
        json!({"type":"mcp.confirm.revoke","server":"schedule","session":null}),
        json!({"type":"mcp.add","name":"run","server":{"transport":"stdio","command":"node","cwd":"/tmp"}}),
        json!({"type":"mcp.add","name":"run","server":{"transport":"stdio","command":"/bin/sh","cwd":"/tmp","env":{"API_KEY":"fixture-secret"}}}),
        json!({"type":"mcp.toggle_enabled","enabled":true,"extra":null}),
        json!({"type":"mcp.call","server":"schedule"}),
    ] {
        assert!(prepare(&db, &m).is_err());
    }
    for (field, v) in [
        ("trust_level", json!("trusted")),
        ("headers", json!({"Authorization":"Bearer fixture-secret"})),
        ("security_capabilities", json!(["exec"])),
        ("url", json!("http://outside.test")),
    ] {
        let mut m = add();
        m["server"][field] = v;
        assert!(prepare(&db, &m).is_err());
    }
    let c = review(
        &db,
        json!({"type":"mcp.toggle_server","name":"schedule","enabled":false}),
    );
    c.approve(&db).unwrap();
    let changed = list(&db).unwrap().remove(0);
    assert_eq!(changed.account().unwrap(), p.account().unwrap());
    assert!(changed.authenticated() && changed.disabled);
    assert!(!db.get(KEY).unwrap().unwrap().contains("keychain-secret"));
    assert!(
        !public_list(&db, "mcp.list")
            .unwrap()
            .to_string()
            .contains("hidden")
    );
}

#[cfg(unix)]
#[test]
fn panel_program_saves_never_launch_and_acp_only_uses_exact_enrolled_workspace() {
    let tmp = tempfile::Builder::new()
        .prefix("acp-panel-")
        .tempdir_in(if cfg!(target_os = "macos") {
            "/private/tmp"
        } else {
            "/tmp"
        })
        .unwrap();
    let exe = tmp.path().join("agent");
    fs::write(&exe, "#!/bin/sh\ntouch launched\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let db = Store::memory();
    let cfg = json!({"type":"mcp.add","name":"local","server":{"transport":"stdio",
        "command":exe,"args":["run"],"cwd":tmp.path(),"enabled":true,"trust_level":"manual"}});
    let reply = review(&db, cfg).approve(&db).unwrap();
    assert!(!reply.to_string().contains(tmp.path().to_str().unwrap()));
    let entry = Profile::new(
        "agent",
        Target::Program {
            root: tmp.path().into(),
            program: exe.clone(),
            args: "[]".into(),
            agent: true,
        },
        false,
        "",
        "",
    )
    .unwrap();
    change(&db, &entry, false).unwrap();
    let ask = json!({"type":"acp.ui_start","thread_id":"T","agent_id":"agent","workspace_root":tmp.path(),
        "goal":"Review README","mode":"review_readonly","cloud_disclosure_accepted":true,
        "page_context":"HIDDEN_METADATA","page_url":"https://private.test"});
    assert!(agent(&db, &ask).is_err());
    let share = review(&db, json!({"type":"acp.adopt_discovered"}));
    assert!(agent(&db, &ask).is_err());
    assert_eq!(share.approve(&db).unwrap()["adopted"], 1);
    let disable = review(&db, json!({"type":"acp.toggle_enabled","enabled":false}));
    assert!(agent(&db, &ask).is_ok());
    let reply = disable.approve(&db).unwrap();
    assert_eq!(reply["native_review"], true);
    assert_eq!(reply["enabled"], false);
    assert_eq!(reply["agents"][0]["command"], "");
    assert!(agent(&db, &ask).is_err());
    let Reply::Ready(answer) = prepare(&db, &json!({"type":"acp.rediscover"})).unwrap() else {
        panic!()
    };
    assert_eq!(answer["enabled"], false);
    let enable = review(&db, json!({"type":"acp.toggle_enabled","enabled":true}));
    assert!(agent(&db, &ask).is_err());
    assert_eq!(enable.approve(&db).unwrap()["enabled"], true);
    let (_, preview) = agent(&db, &ask).unwrap();
    assert!(
        preview.preview.contains(tmp.path().to_str().unwrap())
            && preview.preview.contains("Review README")
    );
    assert!(!preview.preview.contains("HIDDEN_METADATA"));
    for (k, v) in [
        ("workspace_root", json!("/tmp")),
        ("cloud_disclosure_accepted", json!(false)),
        ("mode", json!("auto_apply")),
        ("command", json!("/other")),
        ("session_id", json!("foreign")),
        ("agent_id", json!("local")),
    ] {
        let mut bad = ask.clone();
        bad[k] = v;
        assert!(agent(&db, &bad).is_err());
    }
    assert!(!tmp.path().join("launched").exists());
    fs::remove_file(exe).unwrap();
    let Reply::Ready(answer) = prepare(&db, &json!({"type":"acp.rediscover"})).unwrap() else {
        panic!()
    };
    assert_eq!(answer["enabled"], false);
    assert!(!answer.to_string().contains(tmp.path().to_str().unwrap()));
}

#[test]
fn workspace_module_profile_receipt_never_creates_grants_or_accepts_legacy_policy_patches() {
    let db = Store::memory();
    let snapshot =
        json!({"type":"modules.list","id":"modules-list-7","profile_receipt_protocol":1});
    let Reply::Ready(before) = modules::request(&db, &snapshot).unwrap() else {
        panic!()
    };
    assert_eq!(before["type"], "modules.profile.snapshot");
    assert_eq!(before["shell_provision"], "unavailable");
    for name in ["appsec", "shell", "netsec", "devsec-workspace"] {
        assert_eq!(before["modules"][name]["enabled"], false);
        assert_eq!(before["modules"][name]["available"], false);
        assert!(
            modules::request(
                &db,
                &json!({"type":"modules.set_enabled","module":name,"enabled":true})
            )
            .is_err()
        );
    }
    for msg in [
        json!({"type":"modules.set_profile","profile":"enterprise"}),
        json!({"type":"modules.set_profile","profile":"community","profile_receipt_protocol":1,"config_revision":"stale"}),
        json!({"type":"modules.list","profile_receipt_protocol":2}),
        json!({"type":"modules.list","thread_id":"unrelated"}),
        json!({"type":"modules.update","module":"devsec-workspace","patch":{"enabled":true}}),
        json!({"type":"modules.update","module":"netsec","patch":{"require_task_auth":false}}),
        json!({"type":"modules.set_enabled","module":"devsec-workspace","enabled":false,"by":"admin"}),
    ] {
        assert!(modules::request(&db, &msg).is_err());
    }
    let Reply::Ready(reply) = modules::request(&db,&json!({
        "type":"modules.set_profile","profile":"community","profile_receipt_protocol":1,"config_revision":before["config_revision"]
    })).unwrap() else {panic!()};
    assert_eq!(reply["type"], "modules.profile.result");
    assert_eq!(reply["modules_disabled"], json!([]));
    assert_eq!(reply["modules"], before["modules"]);
    assert_eq!(reply["config_revision"], before["config_revision"]);
    assert_eq!(reply["capability_profile"], "community");
}

#[test]
fn mcp_global_revision_and_conflicts_preserve_the_actual_config_and_reject_aba() {
    let db = Store::memory();
    review(&db, add()).approve(&db).unwrap();
    let before = db.host_config_revision().unwrap();
    let request = json!({"type":"mcp.delete","name":"schedule","config_revision":before});
    let pending = review(&db, request.clone());
    for enabled in [false, true] {
        let change = review(&db, json!({"type":"mcp.toggle_enabled","enabled":enabled}));
        change.approve(&db).unwrap();
        assert_ne!(db.host_config_revision().unwrap(), before);
        let conflict = db
            .host_config(&json!({"type":"config.set","config_revision":before,"config":{}}))
            .response;
        assert_eq!(conflict["type"], "config.conflict");
        assert_eq!(conflict["config"]["mcp"]["enabled"], enabled);
        assert_eq!(conflict["config"]["mcp"], json!({"enabled":enabled}));
        assert!(prepare(&db, &request).is_err());
    }
    assert!(pending.approve(&db).is_err());
    assert_eq!(list(&db).unwrap().len(), 1);
}
