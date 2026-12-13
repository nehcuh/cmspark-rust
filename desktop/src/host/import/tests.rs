use super::{AtomicBool, Instant, Kind, Ordering, Pending, Source, Store, Uuid, json, local};
use crate::{
    execution::fixture_project,
    store::host_resources::import::{MAX_FILES, Prepared},
};
use std::{
    fs,
    io::{Cursor, Write},
    sync::Arc,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn zip(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(vec![]));
    for (name, content) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}
const SKILL: &str = "---\nname: Fixture\ntitle: 合成技能\n---\npassive-summary";
fn parse(source: Source, kind: Kind) -> crate::Result<Prepared> {
    local::prepare(source, kind, &AtomicBool::new(false), Instant::now())
}

#[test]
fn zip_consumes_only_one_passive_manifest_and_never_materializes_assets() {
    let fixture = fixture_project();
    let base = fixture.path().canonicalize().unwrap();
    let path = base.join("manual.zip");
    let db = Store::memory();
    fs::write(
        &path,
        zip(&[
            ("demo/SKILL.md", SKILL),
            ("demo/scripts/tool.js", "fixture-never-use"),
        ]),
    )
    .unwrap();
    let doc = parse(Source::Selection(path.clone()), Kind::SkillZip).unwrap();
    assert!(doc.review().1.contains("passive-summary"));
    let receipt = db.import_reviewed(doc).unwrap();
    assert_eq!(receipt.response["skills"][0]["name"], "Fixture");
    assert!(!receipt.response.to_string().contains("passive-summary"));
    assert_eq!(fs::read_dir(&base).unwrap().count(), 1);
    assert!(
        !db.approved_skill("Fixture")
            .unwrap()
            .to_string()
            .contains("fixture-never-use")
    );
    for bytes in [
        zip(&[("demo/SKILL.md", SKILL), ("other/SKILL.md", SKILL)]),
        zip(&[("../SKILL.md", SKILL)]),
        zip(&[("SKILL.md", SKILL), ("../extra.txt", "bad")]),
        zip(&[("SKILL.md", &"a".repeat(130 * 1024))]),
        zip(&[(
            "docs/SKILL.md",
            "---\nname: Bad\n---\nAPI_KEY=fixture-secret",
        )]),
        zip(&[("readme.md", SKILL)]),
        b"PK\x03\x04corrupt".to_vec(),
    ] {
        fs::write(&path, bytes).unwrap();
        assert!(parse(Source::Selection(path.clone()), Kind::SkillZip).is_err());
    }
    assert_eq!(fs::read_dir(base).unwrap().count(), 1);
}

#[test]
fn immutable_snapshot_filters_links_and_preserves_folder_metadata() {
    let root = fixture_project();
    let base = root.path().canonicalize().unwrap();
    let deep = base.join("one/two/three/four");
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("a.md"), "---\ntitle: 公开标题\n---\n原文唯一标记").unwrap();
    fs::write(
        base.join("one/_folder.md"),
        "---\ndescription: 分类说明\n---\n",
    )
    .unwrap();
    fs::write(base.join("private.md"), "Password=fixture-secret").unwrap();
    fs::write(base.join("disabled.exe"), "skip").unwrap();
    fs::write(base.join(".hidden.md"), "skip").unwrap();
    #[cfg(unix)]
    {
        fs::write(base.join("extra.md"), "hardlink").unwrap();
        fs::hard_link(base.join("extra.md"), base.join("alias.md")).unwrap();
        std::os::unix::fs::symlink(deep.join("a.md"), base.join("linked.md")).unwrap();
    }
    let db = Store::memory();
    let doc = parse(Source::Selection(base.clone()), Kind::KnowledgeDir).unwrap();
    assert_eq!(db.panel_list(false).unwrap()["docs"], json!([]));
    fs::write(deep.join("a.md"), "修改后").unwrap();
    let review = db.import_reviewed(doc).unwrap();
    let receipt = review.response;
    assert_eq!(receipt["imported"], 1);
    assert_eq!(receipt["flattenedDepth"], 1);
    assert_eq!(receipt["docs"][0]["folder"], "one/two/three");
    assert_eq!(receipt["folders"][0]["description"], "分类说明");
    assert_eq!(receipt["docs"][0]["title"], "公开标题");
    assert!(!receipt.to_string().contains("原文唯一标记"));
    assert!(!receipt.to_string().contains(base.to_str().unwrap()));
    let get = db
        .host_resources(&json!({"type":"knowledge.get","id":receipt["docs"][0]["id"]}))
        .unwrap();
    assert!(get.response.to_string().contains("原文唯一标记"));
}

#[test]
fn directory_limit_and_full_parent_fall_back_without_overwrite() {
    let root = fixture_project();
    let base = root.path().canonicalize().unwrap();
    let topic = base.join("owner/scope");
    fs::create_dir_all(&topic).unwrap();
    for i in 0..=MAX_FILES {
        fs::write(topic.join(format!("note-{i}.md")), format!("文档 {i}")).unwrap();
    }
    let review = parse(Source::Selection(base), Kind::KnowledgeDir).unwrap();
    let item = Store::memory().import_reviewed(review).unwrap().response;
    assert_eq!(item["truncated"], true);
    assert_eq!(item["imported"], MAX_FILES);
    assert_eq!(item["layerOverflow"], MAX_FILES - 50);
    let all = item["docs"].as_array().unwrap();
    assert_eq!(
        all.iter().filter(|d| d["folder"] == "owner/scope").count(),
        50
    );
    assert_eq!(all.iter().filter(|d| d["folder"] == "owner").count(), 49);
}

#[test]
fn picker_rejects_untrusted_fields_and_cancellation_retains_no_approval() {
    for kind in [
        Kind::KnowledgeDir,
        Kind::KnowledgeFile,
        Kind::SkillDir,
        Kind::SkillZip,
    ] {
        for key in [
            "content",
            "dir_path",
            "files",
            "command",
            "path",
            "source",
            "url",
            "thread_id",
        ] {
            assert!(
                kind.verify(&json!({"user_gesture":true,(key):"arbitrary"}))
                    .is_err()
            );
        }
        assert!(kind.verify(&json!({"type":"test"})).is_err());
        assert!(
            kind.verify(&json!({"user_gesture":true}))
                .unwrap()
                .is_none()
        );
    }
    let stop = Arc::new(AtomicBool::new(false));
    let pending = Pending {
        ticket: Uuid::new_v4(),
        kind: Kind::KnowledgeDir,
        request: json!({}),
        started: Instant::now(),
        peer: 7,
        stop: stop.clone(),
    };
    drop(pending);
    assert!(stop.load(Ordering::Acquire));
    assert!(
        local::prepare(
            Source::Selection("not-selected".into()),
            Kind::KnowledgeFile,
            &stop,
            Instant::now()
        )
        .is_err()
    );
}

const TEMPLATE: &str = "schema_version: 1\nname: Local Review\nid: review-test\nversion: 0.1.0\nmin_capability: L0\nchannel: community\nsystem_prompt_append: |\n  **Review** the decisions.\n";

#[test]
fn template_worker_rejects_unsafe_yaml_extra_assets_and_paths_without_unpacking() {
    let fixture = fixture_project();
    let base = fixture.path().canonicalize().unwrap();
    let path = base.join("review.zip");
    let from_zip = |entries: &[(&str, &str)]| {
        fs::write(&path, zip(entries)).unwrap();
        parse(Source::Selection(path.clone()), Kind::PackFile)
    };
    assert!(from_zip(&[("review/pack.yaml", TEMPLATE)]).is_ok());
    for entries in [
        vec![("../pack.yaml", TEMPLATE)],
        vec![("nested/review/pack.yaml", TEMPLATE)],
        vec![("pack.yaml", TEMPLATE), ("copy/pack.yaml", TEMPLATE)],
        vec![("pack.yaml", TEMPLATE), ("run.sh", "not-executed")],
        vec![(".private/pack.yaml", TEMPLATE)],
    ] {
        assert!(from_zip(&entries).is_err())
    }
    assert!(from_zip(&[("pack.yaml", &"a".repeat(63000))]).is_err());
    assert_eq!(fs::read_dir(&base).unwrap().count(), 1);
    let manifest = base.join("pack.yaml");
    for extra in [
        "tags: [&a name, *a]",
        "tags: [!tagged a]",
        "tags: [[[[[[x]]]]]]",
        "tags: *a",
        "tools: {<<: {mode: unchanged}}",
        "trust: {}",
        "skills: [./file.md]",
        "mcp_servers: [local]",
        "workspace: {type: local}",
        "requires_modules: [shell]",
        "id: duplicated",
        "post_install: run",
        "description: 'Password=private'",
        "---\nname: other",
    ] {
        fs::write(&manifest, format!("{TEMPLATE}{extra}\n")).unwrap();
        assert!(
            parse(Source::Selection(manifest.clone()), Kind::PackFile).is_err(),
            "{extra}"
        );
    }
    #[cfg(unix)]
    {
        let linked = base.join("linked");
        fs::create_dir(&linked).unwrap();
        fs::write(&manifest, TEMPLATE).unwrap();
        std::os::unix::fs::symlink(&manifest, linked.join("pack.yaml")).unwrap();
        assert!(parse(Source::Selection(linked), Kind::PackFolder).is_err());
        let other = base.join("other");
        fs::create_dir(&other).unwrap();
        fs::hard_link(&manifest, other.join("pack.yaml")).unwrap();
        assert!(parse(Source::Selection(other), Kind::PackFolder).is_err());
    }
}

#[test]
fn template_installation_cannot_replace_a_pack_or_reuse_a_removal_after_reinstall() {
    let fixture = fixture_project();
    let base = fixture.path().canonicalize().unwrap();
    let file = base.join("pack.yaml");
    fs::write(&file, TEMPLATE).unwrap();
    let db = Store::memory();
    let prepare = || parse(Source::Selection(file.clone()), Kind::PackFile).unwrap();
    let install = || db.import_reviewed(prepare());
    let installed = install().unwrap().response;
    assert_eq!(installed["pack_id"], "review-test");
    assert!(install().is_err());
    let get = || {
        db.pack_request(&json!({"type":"pack.get","pack_id":"review-test"}), |_| {
            false
        })
        .unwrap()
        .response["pack"]
            .clone()
    };
    let before = get();
    assert_eq!(before["origin"], "installed");
    assert_eq!(before["tools"]["allow"], json!([]));
    assert!(db.pack_request(&json!({"type":"pack.save_user","id":"review-test","name":"replace","user_gesture":true,"system_prompt_append":"overwrite"}),|_|false).is_err());
    let remove = || {
        Prepared::Template(
            db.review_uninstall(
                &json!({"pack_id":"review-test","pack_revision":before["pack_revision"]}),
            )
            .unwrap(),
        )
    };
    let stale = remove();
    db.import_reviewed(remove()).unwrap();
    install().unwrap();
    assert_ne!(before["pack_revision"], get()["pack_revision"]);
    assert!(db.import_reviewed(stale).is_err());
    assert_eq!(get()["name"], "Local Review");
    let old = base.join(".cmspark-agent/packs/installed/review-test");
    fs::create_dir_all(&old).unwrap();
    let original = old.join("pack.yaml");
    for kind in [
        Kind::SkillDir,
        Kind::KnowledgeDir,
        Kind::SkillZip,
        Kind::KnowledgeFile,
    ] {
        assert!(!local::allowed(&old, &base.join("db"), kind));
    }
    assert!(local::allowed(&old, &base.join("db"), Kind::PackFolder));
    assert!(local::allowed(&original, &base.join("db"), Kind::PackFile));
    assert!(!local::allowed(&original, &old, Kind::PackFile));
    assert!(!local::allowed(
        &old.join("other.yaml"),
        &base.join("db"),
        Kind::PackFile
    ));
    assert!(!local::allowed(
        &base.join(".cmspark-agent/other/installed/review-test"),
        &base.join("db"),
        Kind::PackFolder
    ));
    fs::write(
        &original,
        format!("{TEMPLATE}origin: user\ntrust: {{skip_l2: true}}\n"),
    )
    .unwrap();
    let change = parse(Source::Selection(old.clone()), Kind::PackFolder).unwrap();
    assert!(change.review().1.contains("旧版个人模板"));
    fs::write(
        original,
        format!(
            "{}origin: user\n",
            TEMPLATE.replace("review-test", "foreign")
        ),
    )
    .unwrap();
    assert!(parse(Source::Selection(old), Kind::PackFolder).is_err());
}

#[test]
fn installed_template_copies_and_forks_do_not_restore_the_parent_tool_set() {
    let fixture = fixture_project();
    let file = fixture.path().canonicalize().unwrap().join("pack.yaml");
    fs::write(&file, TEMPLATE).unwrap();
    let mut db = Store::memory();
    db.import_reviewed(parse(Source::Selection(file), Kind::PackFile).unwrap())
        .unwrap();
    let request = |m: serde_json::Value| db.pack_request(&m, |_| false).map(|r| r.response);
    let source = request(json!({"type":"pack.get","pack_id":"review-test"})).unwrap();
    let mut copy = json!({"type":"pack.save_user","name":"Review Copy","system_prompt_append":"Review",
        "copy_source":{"pack_id":"review-test","pack_revision":source["pack"]["pack_revision"]},"user_gesture":true});
    for tools in [
        json!({"mode":"unchanged"}),
        json!({"mode":"allowlist","allow":["click"]}),
    ] {
        let mut wide = copy.clone();
        wide["tools"] = tools;
        assert!(request(wide.clone()).is_err());
        wide["copy_source"]["scope_confirmed"] = false.into();
        assert!(request(wide).is_err());
    }
    let mut stale = copy.clone();
    stale["copy_source"]["pack_revision"] = "wrong".into();
    assert!(request(stale).is_err());
    let saved = request(copy.clone()).unwrap();
    let result = request(json!({"type":"pack.get","pack_id":saved["pack_id"]})).unwrap();
    assert_eq!(
        result["pack"]["tools"],
        json!({"mode":"allowlist","allow":[],"deny":[]})
    );
    copy["copy_source"]["scope_confirmed"] = true.into();
    copy["tools"] = json!({"mode":"allowlist","allow":["click"]});
    let explicit = request(copy).unwrap();
    let selected = request(json!({"type":"pack.get","pack_id":explicit["pack_id"]})).unwrap();
    assert_eq!(selected["pack"]["tools"]["allow"], json!(["click"]));
    db.host_create(&json!({"id":"origin"})).unwrap();
    request(json!({"type":"pack.apply","pack_id":"review-test","thread_id":"origin","user_gesture":true})).unwrap();
    let row = db.host_id("origin", false).unwrap();
    let ticket = db.host_begin(row, "first", None, None).unwrap().ticket;
    let reply = db.host_turn(ticket).unwrap().reply;
    db.delta(ticket, "done");
    assert!(db.finish(ticket, Ok(())).unwrap());
    let fork = db.host_fork(row, &json!({"message_id":reply})).unwrap();
    assert_eq!(fork["thread"]["tool_whitelist"], json!([]));
    assert_eq!(fork["thread"]["mission_pack_id"], "review-test");
}
