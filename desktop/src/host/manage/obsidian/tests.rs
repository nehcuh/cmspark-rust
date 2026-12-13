use super::{AtomicBool, Export, Settings, Store, Style, Vault, json, valid};
use std::fs;

#[test]
fn picks_and_profile_mutations_require_desktop_choice_and_never_accept_a_path() {
    for kind in [
        "obsidian.pick_vault_folder",
        "obsidian.refresh_profile",
        "obsidian.forget",
        "thread.export_obsidian",
    ] {
        let mut m = json!({"type":kind, "id":"notes:request"});
        assert!(!valid(&m));
        m["user_gesture"] = true.into();
        assert!(valid(&m));
        for key in [
            "path",
            "vault",
            "folder",
            "destination",
            "model",
            "markdown",
        ] {
            let mut forged = m.clone();
            forged[key] = "untrusted".into();
            assert!(!valid(&forged));
        }
        m["id"] = "../outside".into();
        assert!(!valid(&m));
    }
    assert!(valid(&json!({"type":"obsidian.status","id":"notes:1"})));
    assert!(!valid(
        &json!({"type":"obsidian.status","id":"notes:1","path":"ignored"})
    ));
}

#[test]
fn only_local_metadata_survives_refresh_and_a_replaced_vault_can_be_forgotten() {
    let data = crate::store::private_test_dir();
    let db = Store::open(data.path()).unwrap();
    let db_dir = db.directory().unwrap();
    let root = crate::execution::fixture_project();
    let parent = root.path().canonicalize().unwrap();
    let folder = parent.join("notes");
    fs::create_dir_all(folder.join("templates")).unwrap();
    let note = "---\ntags: [项目]\n---\n[[主题]]\nprivate-body-must-stay-in-vault";
    fs::write(folder.join("项目计划.md"), note).unwrap();
    fs::write(folder.join(".hidden.md"), "not visible").unwrap();
    fs::write(folder.join("Credentials.md"), "Password=fixture-only").unwrap();
    fs::write(folder.join("未选.txt"), "non-markdown").unwrap();
    fs::write(
        folder.join("templates").join("摘要.md"),
        "## 下一步\n## [[touch]]\n## <% fake %>\n## ![x](link)\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        let outside = parent.join("其他项目.md");
        fs::write(&outside, "private").unwrap();
        std::os::unix::fs::symlink(outside, folder.join("外部项目.md")).unwrap();
    }
    assert!(Vault::chosen(folder.clone(), &folder).is_err());
    assert!(Vault::chosen(folder.clone(), &folder.join("nested")).is_err());
    let vault = Vault::chosen(folder.clone(), db_dir).unwrap();
    let mut settings = Settings::load(&db).unwrap();
    assert!(settings.matches(&json!({"revision":"none"})));
    let mut stale = Settings::load(&db).unwrap();
    settings.folder = Some(vault.clone());
    settings.commit(&db).unwrap();
    assert!(stale.commit(&db).is_err());
    assert!(vault.scan(&AtomicBool::new(true)).is_err());
    settings.profile = Some(vault.scan(&AtomicBool::new(false)).unwrap());
    settings.commit(&db).unwrap();
    let mut saved = Settings::load(&db).unwrap();
    saved.verify_profile(&db).unwrap();
    let status = saved.view("obsidian.status");
    assert_eq!(status["index_count"], 1);
    assert_eq!(status["template_count"], 1);
    assert!(!status.to_string().contains("项目计划"));
    assert!(!saved.matches(&json!({"revision":"none"})));
    let style = saved.profile.as_ref().unwrap().for_text("项目如何推进？");
    assert_eq!(style.links, ["项目计划"]);
    assert_eq!(style.headings, ["下一步"]);
    assert_eq!(style.tags, ["项目"]);
    let raw = serde_json::to_string(&saved).unwrap();
    for secret in [
        "fixture-only",
        "private-body",
        "non-markdown",
        "fake",
        "touch",
        "外部项目",
    ] {
        assert!(!raw.contains(secret));
    }
    let old = parent.join("original");
    fs::rename(&folder, &old).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("other.md"), "new vault").unwrap();
    assert!(vault.scan(&AtomicBool::new(false)).is_err());
    assert!(saved.verify_profile(&db).is_err());
    assert!(saved.commit(&db).is_err());
    saved.folder = None;
    saved.profile = None;
    saved.commit(&db).unwrap();
    assert!(Settings::load(&db).unwrap().folder.is_none());
    assert_eq!(fs::read_to_string(old.join("项目计划.md")).unwrap(), note);
    assert_eq!(
        fs::read_to_string(folder.join("other.md")).unwrap(),
        "new vault"
    );
}

#[test]
fn slices_never_fall_back_to_the_whole_thread_and_contents_cannot_activate_markup() {
    let mut db = Store::memory();
    db.host_create(&json!({"id":"selected","alias":"unrelated-alias"}))
        .unwrap();
    let row = db.host_id("selected", false).unwrap();
    let req = |scope: &str| json!({"thread_id":"selected","scope":scope});
    assert!(Export::load(&db, &req("thread")).is_err());
    for (q, a) in [
        ("first-question", "first-answer"),
        ("second-question", "![](external)\n# heading\n\u{202e}plain"),
        ("Password=fixture-credential", "last-answer"),
    ] {
        let ticket = db.host_begin(row, q, None, None).unwrap().ticket;
        assert!(Export::load(&db, &req("thread")).is_err());
        assert!(!db.delta(ticket, a)); // A panel-only reply never updates the active desktop thread.
        assert!(db.finish(ticket, Ok(())).unwrap());
    }
    let history = db.host_history(row).unwrap();
    let id = |i: usize| history["messages"][i]["id"].clone();
    let mut message = req("single");
    assert!(Export::load(&db, &message).is_err());
    message["anchor_message_id"] = "foreign".into();
    assert!(Export::load(&db, &message).is_err());
    message["anchor_message_id"] = id(3);
    let file = Export::load(&db, &message)
        .unwrap()
        .render(&Style::default(), None)
        .unwrap();
    let markdown = file["content"].as_str().unwrap();
    assert!(markdown.contains("\n    ![](external)\n    # heading\n    plain"));
    assert!(!markdown.contains('\u{202e}'));
    for text in [
        "first-",
        "second-question",
        "last-",
        "unrelated-alias",
        "fixture-credential",
    ] {
        assert!(!file.to_string().contains(text));
    }
    message["scope"] = "qa_pair".into();
    for anchor in [2, 3] {
        message["anchor_message_id"] = id(anchor);
        let doc = Export::load(&db, &message).unwrap();
        assert_eq!(doc.count(), 2);
        let body = doc.render(&Style::default(), None).unwrap().to_string();
        assert!(body.contains("second-question") && body.contains("heading"));
        assert!(!body.contains("first-") && !body.contains("last-"));
    }
    message["scope"] = "thread".into();
    assert!(Export::load(&db, &message).is_err());
    let summary = Export::load(&db, &req("summary")).unwrap();
    assert!(summary.render(&Style::default(), None).is_err());
    assert!(summary.omitted > 0);
    assert!(
        !json!(summary.prompt())
            .to_string()
            .contains("fixture-credential")
    );
    let file = summary
        .render(&Style::default(), Some("Password=fixture-reply"))
        .unwrap();
    assert!(!file.to_string().contains("fixture-"));
    assert!(file["content"].as_str().unwrap().contains("[!quote]-"));
}
