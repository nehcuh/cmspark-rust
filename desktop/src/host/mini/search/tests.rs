use super::{Cursor, Request, Store, Value, Version, json, passages, render};

fn request(db: &Store, m: Value) -> Result<Value, String> {
    match Request::parse(&m)? {
        Request::Read {
            matcher,
            thread,
            id,
        } => render::read(matcher, passages::read(db, thread.as_deref(), &id)?),
        Request::List(mut search) => {
            let mut cursor = Cursor::new(db, search.matcher.full)?;
            while let Some(batch) = cursor.next(db)? {
                if search.feed(batch) {
                    break;
                }
            }
            Ok(search.page())
        }
    }
}

fn add(db: &Store, title: &str, body: &str) -> String {
    db.host_resources(&json!({"type":"knowledge.import","user_gesture":true,"content":body,"title":title,"tags":["fixture"]}))
        .unwrap().response["imported"]["id"].as_str().unwrap().to_owned()
}
fn turn(db: &mut Store, id: &str, text: &str) -> String {
    let row = db.host_id(id, false).unwrap();
    let run = db.host_begin(row, text, None, None).unwrap();
    db.delta(run.ticket, "回执");
    assert!(db.finish(run.ticket, Ok(())).unwrap());
    let messages = db.host_history(row).unwrap();
    let list = messages["messages"].as_array().unwrap();
    list[list.len() - 2]["id"].as_str().unwrap().to_owned()
}

#[test]
fn interleave_pages_stop_on_stale_anchor_and_revalidate_the_exact_source() {
    let mut db = Store::memory();
    db.host_create(&json!({"id":"mini","alias":"标题 password=hidden"}))
        .unwrap();
    db.host_create(&json!({"id":"other"})).unwrap();
    for n in 0..70 {
        turn(&mut db, "mini", &format!("needle {n} password=hidden"));
    }
    let doc = add(&db, "资料", "🔎 这是 NEEDLE 命中位置");
    let search = json!({"op":"search","query":"needle","scope":"passages","offset":0});
    let first = request(&db, search.clone()).unwrap();
    assert_eq!(first["hits"].as_array().unwrap().len(), 25);
    assert_eq!(first["hits"][0]["id"], doc);
    assert_eq!(first["hits"][1]["kind"], "message");
    assert!(first["hits"][1]["snippet"].as_str().unwrap().contains("69"));
    assert!(!first.to_string().contains("hidden"));
    let mut second = search.clone();
    second["offset"] = json!(25);
    second["anchor"] = first["anchor"].clone();
    let page = request(&db, second.clone()).unwrap();
    assert_eq!(page["hits"].as_array().unwrap().len(), 25);
    let mut third = second.clone();
    third["offset"] = json!(50);
    third["anchor"] = page["anchor"].clone();
    let last = request(&db, third).unwrap();
    assert_eq!(last["hits"].as_array().unwrap().len(), 21);
    assert_eq!(last["has_more"], false);
    let mut open = json!({"op":"read","scope":"passages","kind":"message","query":"needle","thread_id":"mini","message_id":first["hits"][1]["message_id"]});
    let preview = request(&db, open.clone()).unwrap();
    assert!(!preview.to_string().contains("hidden"));
    assert_eq!(preview["doc"]["role"], "user");
    open["thread_id"] = json!("other");
    assert!(request(&db, open.clone()).is_err());
    open["thread_id"] = json!("mini");
    open["query"] = json!("hidden");
    assert!(request(&db, open).is_err());
    let version = Version::at(&db).unwrap();
    turn(&mut db, "mini", "needle new");
    assert!(version.check(&db).is_err());
    assert_eq!(request(&db, second).unwrap()["stale"], true);
    let find_doc =
        json!({"op":"read","scope":"passages","kind":"knowledge","query":"needle","doc_id":doc});
    assert_eq!(
        request(&db, find_doc.clone()).unwrap()["doc"]["highlight"],
        json!({"start":6,"length":6})
    );
    db.host_resources(&json!({"type":"knowledge.delete","id":doc,"user_gesture":true}))
        .unwrap();
    assert!(request(&db, find_doc).is_err());
}

#[test]
fn metadata_stays_separate_from_body_and_pinyin_and_emoji_work() {
    let db = Store::memory();
    let id = add(&db, "微博", "淡色 🔎 [a+b]*");
    let metadata = request(&db, json!({"op":"search","query":" \n WB \t"})).unwrap();
    assert_eq!(metadata["hits"][0]["id"], id);
    assert!(metadata["hits"][0].get("body").is_none());
    assert_eq!(
        request(&db, json!({"op":"search","query":"淡色"})).unwrap()["hits"],
        json!([])
    );
    for (query, field) in [("WB", "标题"), ("fixture", "标签")] {
        let reply = request(
            &db,
            json!({"op":"read","query":query,"kind":"knowledge","scope":"passages","doc_id":id}),
        )
        .unwrap();
        assert_eq!(reply["doc"]["matched_field"]["label"], field);
    }
    let shot = request(
        &db,
        json!({"op":"read","query":"🔎 [a+b]*","kind":"knowledge","scope":"passages","doc_id":id}),
    )
    .unwrap();
    assert_eq!(shot["doc"]["highlight"], json!({"start":3,"length":9}));
    for bad in [
        json!({"op":"search","scope":"passages","query":"a","offset":-1}),
        json!({"op":"search","scope":"passages","query":"a","offset":0.5}),
        json!({"op":"search","scope":"passages","query":"a","offset":5000000}),
        json!({"op":"read","kind":"knowledge","scope":"passages","doc_id":id}),
        json!({"op":"read","kind":"knowledge","scope":"passages","doc_id":id,"query":"微博","path":"private"}),
        json!({"op":"read","doc_id":id,"thread_id":"other"}),
        json!({"op":"read","doc_id":id,"scope":"local"}),
        json!({"op":"search","query":" "}),
    ] {
        assert!(request(&db, bad).is_err());
    }
}
