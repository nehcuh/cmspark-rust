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
