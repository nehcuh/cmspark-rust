use super::*;
use crate::execution::profile;

const KEY: &str = "native-tool-profiles-v1";
const FINGERPRINT: &str = "reviewed-executable-and-directory";

// Only exercise saved records. These fictional paths are never executed.
fn agent(name: &str) -> profile::Profile {
    serde_json::from_value(json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "name": name, "shared": true, "auth": "Anonymous",
        "target": { "Program": {
            "agent": true, "program": "sample", "root": "alpha", "args": "[]"
        }}
    }))
    .unwrap()
}

#[test]
fn desktop_trust_is_scoped_to_project_connection_and_verified_program_across_restart() {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let a = db.quick_create_project("校对", 0).unwrap().0;
    let b = db.quick_create_project("交付", 1).unwrap().0;
    let kimi = agent("kimi");
    let oc = agent("opencode");
    profile::change(&db, &kimi, false).unwrap();
    let chrome = profile::public_list(&db, "acp.list").unwrap();
    let id = kimi.connection_id();
    db.set_acp_trust(&a, id, FINGERPRINT, Some("read")).unwrap();
    assert_eq!(profile::public_list(&db, "acp.list").unwrap(), chrome);
    profile::change(&db, &oc, false).unwrap();
    db.set_acp_trust(&b, id, FINGERPRINT, Some("auto")).unwrap();
    drop(db);

    let db = Store::open(dir.path()).unwrap();
    let get = |project, conn| db.acp_trust(project, conn, FINGERPRINT).unwrap();
    assert_eq!(get(&a, id).as_deref(), Some("read"));
    assert_eq!(get(&b, id).as_deref(), Some("auto"));
    assert_eq!(get("", id), None);
    assert_eq!(get(&a, oc.connection_id()), None);
    assert_eq!(db.acp_trust(&a, id, "other-program").unwrap(), None);

    db.set_acp_trust(&a, id, FINGERPRINT, Some("never"))
        .unwrap();
    assert_eq!(get(&a, id).as_deref(), Some("never"));
    db.set_acp_trust(&a, id, "", None).unwrap();
    assert_eq!(get(&a, id), None);
    assert_eq!(get(&b, id).as_deref(), Some("auto"));
}

#[test]
fn archiving_or_deleting_the_project_retires_trust() {
    let db = Store::memory();
    let a = db.quick_create_project("校对", 0).unwrap().0;
    let profile = agent("kimi");
    profile::change(&db, &profile, false).unwrap();
    let id = profile.connection_id();
    let grant = || db.set_acp_trust(&a, id, FINGERPRINT, Some("read"));
    grant().unwrap();
    db.db
        .execute("UPDATE projects SET archived_at='today' WHERE id=?", [&a])
        .unwrap();
    assert!(grant().is_err());
    db.db
        .execute("UPDATE projects SET archived_at=NULL WHERE id=?", [&a])
        .unwrap();
    assert_eq!(db.acp_trust(&a, id, FINGERPRINT).unwrap(), None);
    grant().unwrap();
    db.db
        .execute("DELETE FROM projects WHERE id=?", [&a])
        .unwrap();
    assert!(grant().is_err());
    let new = db.quick_create_project("校对", 1).unwrap().0;
    assert_eq!(db.acp_trust(&new, id, FINGERPRINT).unwrap(), None);
    assert_eq!(
        db.db
            .query_row("SELECT COUNT(*) FROM acp_project_trust", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn edits_disables_and_removals_cannot_revive_old_trust_even_if_undone() {
    let db = Store::memory();
    let a = db.quick_create_project("校对", 0).unwrap().0;
    let profile = agent("kimi");
    let id = profile.connection_id();
    let grant = || db.set_acp_trust(&a, id, FINGERPRINT, Some("auto"));
    assert!(grant().is_err());
    profile::change(&db, &profile, false).unwrap();
    let old = db.get(KEY).unwrap().unwrap();
    for path in [
        "/0/disabled",
        "/0/target/Program/args",
        "/0/target/Program/agent",
    ] {
        grant().unwrap();
        let mut edited: Value = serde_json::from_str(&old).unwrap();
        edited[0]["disabled"] = json!(false);
        *edited.pointer_mut(path).unwrap() = match path {
            "/0/disabled" => json!(true),
            "/0/target/Program/agent" => json!(false),
            _ => json!("[\"--changed\"]"),
        };
        db.set(KEY, &edited.to_string()).unwrap();
        assert_eq!(db.acp_trust(&a, id, FINGERPRINT).unwrap(), None);
        if path != "/0/target/Program/args" {
            assert!(grant().is_err());
        }
        db.set(KEY, &old).unwrap();
        assert_eq!(db.acp_trust(&a, id, FINGERPRINT).unwrap(), None);
    }
    grant().unwrap();
    profile::change(&db, &profile, true).unwrap();
    profile::change(&db, &profile, false).unwrap();
    assert_eq!(db.acp_trust(&a, id, FINGERPRINT).unwrap(), None);
    assert!(db.set_acp_trust("", id, FINGERPRINT, Some("read")).is_err());
    assert!(db.set_acp_trust(&a, id, "", Some("read")).is_err());
    assert!(
        db.set_acp_trust(&a, id, FINGERPRINT, Some("other"))
            .is_err()
    );
}

#[test]
fn failed_profile_edits_roll_back_and_failed_revocation_is_reported() {
    let db = Store::memory();
    let a = db.quick_create_project("校对", 0).unwrap().0;
    let profile = agent("kimi");
    let id = profile.connection_id();
    profile::change(&db, &profile, false).unwrap();
    db.set_acp_trust(&a, id, FINGERPRINT, Some("read")).unwrap();
    {
        let _rollback = db.savepoint("test_replace").unwrap();
        profile::change(&db, &profile, true).unwrap();
        assert_eq!(db.acp_trust(&a, id, FINGERPRINT).unwrap(), None);
    }
    let read = || db.acp_trust(&a, id, FINGERPRINT).unwrap();
    assert_eq!(read().as_deref(), Some("read"));
    db.db
        .execute_batch(
            "CREATE TEMP TRIGGER ignore_revoke BEFORE DELETE ON acp_project_trust
         BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    assert!(db.set_acp_trust(&a, id, "", None).is_err());
    assert_eq!(read().as_deref(), Some("read"));
    db.db.execute_batch("DROP TRIGGER ignore_revoke").unwrap();
    db.set_acp_trust(&a, id, "", None).unwrap();
    assert_eq!(read(), None);
}
