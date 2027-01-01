use super::*;

fn row(f: &Fixture, id: &str, body: &str) -> Value {
    write(
        f.source.join(format!("threads/{id}.json")),
        json!({"messages":[
        {"id":"u","thread_id":id,"role":"user","content":body,"created_at":AT},
        {"id":"a","thread_id":id,"role":"assistant","content":"not-for-export","created_at":AT}]}),
    );
    json!({"id":id,"alias":format!("secret-title-{id}"),"created_at":AT,"updated_at":AT})
}

fn retry(f: &Fixture, source: &Backup, row: &report::Row) -> Result<Preview> {
    f.db.migration_target(false)?
        .retry(source.clone(), row.scope.clone(), &f.stop)
}

#[test]
fn report_redacts_every_label_and_retry_ignores_unselected_new_files_and_settings() {
    let f = Fixture::new();
    f.confirm(f.plan().unwrap(), false).unwrap();
    let source = f.source.join("threads/index.json");
    let conflict = row(&f, "fixture_thread", "different");
    let added = row(&f, "private_added", "private-output");
    let mut trash = row(&f, "private_trash", "private-body");
    trash["alias"] = json!("旧版白帆");
    trash["trashed_at"] = json!(AT);
    write(&source, json!({"threads":[added,conflict,trash]}));
    let p = f.plan().unwrap();
    let backup = p.source.clone();
    assert_eq!(p.counts.rows[2].local_title(), Some("旧版白帆"));
    let pre = report::redacted(&p.counts.rows, false);
    assert!(pre.contains("待导入") && pre.contains("冲突") && pre.contains("回收站"));
    let done = f.confirm(p, false).unwrap();
    assert_eq!(done.threads, 1);
    assert_eq!(done.conflicts, 1);
    assert_eq!(done.skipped, 1);
    let report = report::redacted(&done.rows, false);
    assert_eq!(done.rows[2].local_title(), Some("旧版白帆"));
    for bad in [
        "private",
        "fixture_thread",
        "secret-title",
        "not-for-export",
        "different",
        "工作例会",
        "旧版白帆",
        "对话正文",
    ] {
        assert!(!report.contains(bad), "{report}");
    }
    assert!(report.contains("已导入") && !report.contains("待导入"));
    let destination = f.source.parent().unwrap().join("清单.txt");
    report::export(&report, &destination, &f.stop).unwrap();
    assert!(report::export("other", &destination, &f.stop).is_err());
    assert_eq!(fs::read_to_string(&destination).unwrap(), report);

    let blocked = retry(&f, &backup, &done.rows[1]).unwrap();
    assert_eq!(blocked.counts.conflicts, 1);
    assert_eq!(blocked.counts.threads, 0);
    drop(blocked);
    let unrelated = row(&f, "other_item", "unselected");
    trash.as_object_mut().unwrap().remove("trashed_at");
    // Row positions moved. The selected origin, never the row number, decides.
    write(&source, json!({"threads":[trash,unrelated,added,conflict]}));
    let selected = retry(&f, &backup, &done.rows[2]).unwrap();
    assert_eq!(selected.counts.rows.len(), 1);
    assert!(selected.counts.rows[0].label().starts_with("对话 #1"));
    assert_eq!(selected.counts.rows[0].local_title(), Some("旧版白帆"));
    assert_eq!(selected.counts.threads, 1);
    assert_eq!(selected.counts.meetings, 0);
    assert!(selected.counts.connection.is_none());
    assert_eq!(f.db.list("", false).unwrap().len(), 2);
    assert_eq!(f.confirm(selected, true).unwrap().threads, 1);
    assert_eq!(f.db.list("", false).unwrap().len(), 3);
    assert!(f.db.get("model").unwrap().is_none());
    assert!(f.db.list("unselected", false).unwrap().is_empty());
    let second = retry(&f, &backup, &done.rows[2]).unwrap();
    assert_eq!((second.counts.duplicates, second.counts.threads), (1, 0));
    f.confirm(second, false).unwrap();
    assert_eq!(f.db.list("", false).unwrap().len(), 3);
    assert_eq!(f.plan().unwrap().counts.threads, 1);
}

#[test]
fn missing_or_sensitive_alias_never_falls_back_to_body_or_id() {
    let f = Fixture::new();
    let rows: Vec<_> = ["", "  ", "id2", "password=private fixture"]
        .iter()
        .enumerate()
        .map(|(n, alias)| {
            let mut item = row(&f, &format!("id{n}"), "不应出现在清单上的正文");
            item["alias"] = json!(alias);
            item
        })
        .collect();
    write(
        f.source.join("threads/index.json"),
        json!({"threads": rows}),
    );
    let p = f.plan().unwrap();
    assert!(p.counts.rows[..4].iter().all(|r| r.local_title().is_none()));
}

#[test]
fn retry_rechecks_source_seal_and_rejects_removed_target() {
    let f = Fixture::new();
    let p = f.plan().unwrap();
    let selected = retry(&f, &p.source, &p.counts.rows[0]).unwrap();
    write(
        f.source.join("threads/fixture_thread.json"),
        messages("changed"),
    );
    assert!(f.confirm(selected, false).is_err());
    f.empty();
    write(f.source.join("threads/index.json"), json!({"threads":[]}));
    assert!(retry(&f, &p.source, &p.counts.rows[0]).is_err());
    f.empty();
}

#[test]
fn membership_retry_requires_both_existing_dependencies_and_writes_only_the_link() {
    let f = Fixture::new();
    let project = "7959cf2e-b139-4463-8f51-aead04034cea";
    let path = f.source.join("projects.json");
    let mut projects = json!({"format_version":1,"revision":3,"projects":[
        {"id":project,"name":"资料汇总","created_at":AT,"updated_at":AT}
    ],"bindings":[{"thread_id":"fixture_thread","thread_created_at":"2022-01-05T00:01:02Z","project_id":project}]});
    write(&path, projects.clone());
    let plan = f.plan().unwrap();
    let backup = plan.source.clone();
    assert!(
        plan.counts
            .rows
            .iter()
            .any(|r| r.local_title() == Some("资料汇总"))
    );
    assert!(!report::redacted(&plan.counts.rows, false).contains("资料汇总"));
    let item = plan
        .counts
        .rows
        .iter()
        .find(|r| r.label().starts_with("分组关系"))
        .unwrap()
        .clone();
    assert_eq!(item.status(false), "跳过");
    let before = retry(&f, &backup, &item).unwrap();
    assert_eq!(
        (
            before.counts.projects,
            before.counts.threads,
            before.counts.memberships
        ),
        (0, 0, 0)
    );
    drop(before);
    f.confirm(plan, false).unwrap();
    projects["bindings"][0]["thread_created_at"] = json!(AT);
    write(&path, projects);
    let valid = retry(&f, &backup, &item).unwrap();
    assert_eq!(
        (
            valid.counts.projects,
            valid.counts.threads,
            valid.counts.memberships
        ),
        (0, 0, 1)
    );
    f.confirm(valid, false).unwrap();
    assert_eq!(f.db.list("", false).unwrap().len(), 1);
    assert!(f.db.host_list(&json!({})).unwrap()["threads"][0]["project_id"].is_string());
    assert_eq!(retry(&f, &backup, &item).unwrap().counts.duplicates, 1);
}

#[test]
fn meeting_retry_does_not_create_an_unselected_owner_or_sibling() {
    let f = Fixture::new();
    let p = f.plan().unwrap();
    let meeting = p
        .counts
        .rows
        .iter()
        .find(|r| r.label().starts_with("会议"))
        .unwrap();
    let selected = retry(&f, &p.source, meeting).unwrap();
    assert_eq!(meeting.local_title(), Some("工作例会"));
    assert_eq!(selected.counts.rows.len(), 1);
    assert_eq!((selected.counts.threads, selected.counts.meetings), (0, 1));
    f.confirm(selected, false).unwrap();
    assert!(f.db.list("", false).unwrap().is_empty());
    assert_eq!(f.db.jobs(true, 10).unwrap().len(), 3);
    let second = retry(&f, &p.source, meeting).unwrap();
    assert_eq!((second.counts.duplicates, second.counts.meetings), (1, 0));
}
