use super::{CHANGED, Scan, Source, Store, fingerprint, json, params};

fn add(db: &Store, id: &str, messages: usize) -> i64 {
    db.host_create(&json!({"id":id,"alias":format!("标题 {id}")}))
        .unwrap();
    let row = db.host_id(id, false).unwrap();
    for i in 0..messages {
        db.db
            .execute(
                "INSERT INTO lines(thread,user,body,state) VALUES(?,?,?,'')",
                params![
                    row,
                    i % 2 == 0,
                    format!("校对步骤 {i} password=private-{i}")
                ],
            )
            .unwrap();
    }
    row
}

fn collect(db: &Store, mut scan: Scan) -> Vec<Source> {
    for _ in 0..1000 {
        if scan.advance(db).unwrap() {
            return scan.finish();
        }
    }
    panic!("keyset cursor must advance");
}

#[test]
fn full_history_does_not_drop_the_oldest_thread_or_long_exclusion_matches() {
    let db = Store::memory();
    let old = add(&db, "old", 106);
    for i in 0..201 {
        add(&db, &format!("synthetic-{i}"), 1);
    }
    let hidden = add(&db, "folder", 1);
    db.db
        .execute(
            "UPDATE host_threads SET metadata='{\"topic_folder\":\"internal\"}' WHERE thread=?",
            [hidden],
        )
        .unwrap();
    let all = collect(&db, Scan::history(&db, &json!({})).unwrap());
    assert_eq!(all.len(), 203);
    assert_eq!(all.last().unwrap().public, "old");
    assert!(all.iter().all(|s| !s.text.contains("private-")));
    let filter = json!({"topic_folders":["internal"],"exclude_keyword":"PRIVATE-61"});
    let selected = collect(&db, Scan::history(&db, &filter).unwrap());
    assert_eq!(selected.len(), 201);
    assert!(selected.iter().all(|s| s.row != old && s.row != hidden));
    assert!(Scan::history(&db, &json!({"topic_folders":true})).is_err());
    assert!(Scan::history(&db, &json!({"only":1})).is_err());
}
#[test]
fn whole_skill_reads_more_than_eighty_excerpts_in_pages_and_rejects_changes() {
    let db = Store::memory();
    let thread = add(&db, "long", 103);
    let groups = collect(&db, Scan::skill(&db, "long", 0).unwrap());
    assert_eq!(groups.len(), 6);
    let excerpts = groups
        .iter()
        .flat_map(|s| serde_json::from_str::<Vec<serde_json::Value>>(&s.text).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(excerpts.len(), 103);
    for (n, p) in excerpts.iter().enumerate() {
        assert_eq!(p["text"], format!("校对步骤 {n} [REDACTED]"));
    }
    let last = collect(&db, Scan::skill(&db, "long", 5).unwrap());
    assert_eq!(last.len(), 1);
    assert!(last[0].text.contains("校对步骤 94 "));
    assert!(!last[0].text.contains("校对步骤 92 "));
    assert!(Scan::skill(&db, "long", 6).is_err());
    let mut in_flight = Scan::skill(&db, "long", 0).unwrap();
    assert!(!in_flight.advance(&db).unwrap());
    db.db
        .execute("INSERT INTO preferences(k,v) VALUES('unrelated','1')", [])
        .unwrap();
    assert!(!in_flight.advance(&db).unwrap());
    db.db
        .execute("UPDATE lines SET body=body WHERE thread=?", [thread])
        .unwrap();
    assert_eq!(in_flight.advance(&db).unwrap_err(), CHANGED);
    db.db.execute("UPDATE lines SET body=zeroblob(1048577) WHERE id=(SELECT min(id) FROM lines WHERE thread=?)",[thread]).unwrap();
    assert!(Scan::skill(&db, "long", 0).unwrap().advance(&db).is_err());
}

#[test]
fn successful_receipts_survive_reopen_are_bounded_and_store_no_quote_or_model() {
    let tmp = crate::store::private_test_dir();
    let key = fingerprint(&json!(["private-model", "private-quote"]));
    {
        let db = Store::open(tmp.path()).unwrap();
        assert!(!db.draft_seen(&key).unwrap());
        db.remember_draft(&key).unwrap();
    }
    let db = Store::open(tmp.path()).unwrap();
    assert!(db.draft_seen(&key).unwrap());
    assert!(
        !db.draft_seen(&fingerprint(&json!(["private-model", "changed"])))
            .unwrap()
    );
    let saved: String = db
        .db
        .query_row("SELECT fingerprint FROM draft_receipts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(saved.len(), 64);
    assert!(!saved.contains("private"));
    for n in 0..512 {
        db.remember_draft(&fingerprint(&json!(n))).unwrap();
    }
    assert!(!db.draft_seen(&key).unwrap());
}
