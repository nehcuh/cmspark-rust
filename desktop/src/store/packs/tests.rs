use super::*;
fn action(db: &Store, args: Value) -> Value {
    db.pack_request(&args, |_| false).unwrap().response
}
#[test]
fn builtin_uses_canonical_materials_and_cannot_expand_scope() {
    let mut db = Store::memory();
    db.host_create(&json!({"id":"t"})).unwrap();
    let t = db.host_id("t", false).unwrap();
    db.host_update(
        t,
        &json!({"updates":{"tool_whitelist":["click","list_tabs"]}}),
    )
    .unwrap();
    let args = json!({"type":"pack.apply","thread_id":"t","pack_id":"expert-architect","user_gesture":true});
    assert!(db.pack_request(&args, |_| true).is_err());
    let applied = action(&db, args.clone());
    assert_eq!(applied["thread"]["tool_whitelist"], json!(["list_tabs"]));
    assert!(!permits(&applied["thread"], "click"));
    let req = db.host_begin(t, "核对", None, None).unwrap();
    assert!(
        req.messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("architect-deliverable.md")
    );
    assert!(db.pack_request(&args, |_| false).is_err());
    db.stop_thread(t).unwrap();
    let mut forged = args.clone();
    forged["pack_id"] = json!("netsec-port-survey");
    assert!(db.pack_request(&forged, |_| false).is_err());
    forged = args;
    forged["trust"] = json!({"skip_l2":true});
    assert!(db.pack_request(&forged, |_| false).is_err());
    let original = action(
        &db,
        json!({"type":"pack.unapply","thread_id":"t","user_gesture":true}),
    );
    assert_eq!(
        original["thread"]["tool_whitelist"],
        json!(["click", "list_tabs"])
    );
    assert!(db.pack_prefix(t).unwrap().is_none());
}
#[test]
fn an_existing_prompt_requires_an_enabled_source_and_live_references() {
    let db = Store::memory();
    db.host_create(&json!({"id":"t"})).unwrap();
    let t = db.host_id("t", false).unwrap();
    let p = action(
        &db,
        json!({"type":"pack.save_user","user_gesture":true,
        "name":"摘要","system_prompt_append":"先列决策","apply_thread_id":"t"}),
    );
    let id = p["pack_id"].as_str().unwrap();
    assert!(db.pack_prefix(t).unwrap().is_some());
    db.db.execute("UPDATE user_packs SET manifest=json_set(manifest,'$.disabled',json('true')) WHERE id=?",[id]).unwrap();
    assert!(db.pack_prefix(t).is_err());
    db.db.execute("UPDATE user_packs SET manifest=json_set(manifest,'$.disabled',json('false')) WHERE id=?",[id]).unwrap();
    db.db.execute("UPDATE active_packs SET snapshot=json_set(snapshot,'$.skill_refs',json_array('gone')) WHERE thread=?",[t]).unwrap();
    assert!(db.pack_prefix(t).is_err());
    db.db.execute("UPDATE active_packs SET snapshot=json_set(snapshot,'$.skill_refs',json_array(),'$.id','other') WHERE thread=?",[t]).unwrap();
    assert!(db.pack_prefix(t).is_err());
    assert!(db.panel_tool_binding(-1).is_err());
}

#[test]
fn save_is_atomic_and_new_version_does_not_mutate_active_prompt() {
    let db = Store::memory();
    db.host_create(&json!({"id":"t"})).unwrap();
    let t = db.host_id("t", false).unwrap();
    let mut save = json!({"type":"pack.save_user","user_gesture":true,"name":"排版","kind":"mission",
        "system_prompt_append":"按时间整理","apply_thread_id":"t","tools":{"mode":"unchanged","deny":["click"]}});
    let initial = db.packs().unwrap().len();
    assert!(db.pack_request(&save, |_| true).is_err());
    assert_eq!(db.packs().unwrap().len(), initial);
    let first = action(&db, save.clone());
    assert_eq!(first["applied"], true);
    assert!(!permits(&first["thread"], "click"));
    save.as_object_mut().unwrap().remove("apply_thread_id");
    save["id"] = first["pack_id"].clone();
    save["system_prompt_append"] = json!("标题加粗");
    action(&db, save.clone());
    assert!(db.pack_prefix(t).unwrap().unwrap().contains("按时间整理"));
    let mut missing = save.clone();
    missing["skill_ids"] = json!(["missing"]);
    assert!(db.pack_request(&missing, |_| false).is_err());
    let delete = json!({"type":"pack.delete_user","pack_id":first["pack_id"],"user_gesture":true});
    assert!(db.pack_request(&delete, |_| true).is_err());
    assert!(db.pack_prefix(t).unwrap().is_some());
    assert_eq!(action(&db, delete)["restored_threads"], json!(["t"]));
    assert!(db.pack_prefix(t).unwrap().is_none());
}

#[test]
fn first_desktop_turn_applies_exactly_the_selected_version_with_no_empty_thread_on_failure() {
    let mut db = Store::memory();
    let args = json!({"type":"pack.save_user","user_gesture":true,"name":"工作简报","system_prompt_append":"先列决策"});
    let first = action(&db, args.clone());
    let old = first["packs"].as_array().unwrap().last().unwrap();
    db.choose_pack(Some(old)).unwrap();
    assert!(db.begin("", false).is_err());
    assert_eq!(db.selected, 0);
    assert_eq!(db.current_pack().unwrap().unwrap().1, "工作简报");
    let mut edit = args;
    edit["id"] = old["id"].clone();
    edit["pack_revision"] = old["pack_revision"].clone();
    edit["system_prompt_append"] = json!("列出风险");
    let next = action(&db, edit.clone());
    assert!(db.pack_request(&edit, |_| false).is_err());
    assert!(db.choose_pack(Some(old)).is_err());
    assert!(db.begin("更新", false).is_err());
    assert_eq!(db.host_list(&json!({})).unwrap()["threads"], json!([]));
    let new = next["packs"].as_array().unwrap().last().unwrap();
    db.choose_pack(Some(new)).unwrap();
    let first = db.begin("更新", false).unwrap();
    assert!(
        first.messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("列出风险")
    );
    assert!(db.choose_pack(None).is_err());
    let selected = db.selected;
    assert!(db.draft_pack.is_none());
    db.stop_thread(selected).unwrap();
    db.select(0).unwrap();
    assert!(db.current_pack().unwrap().is_none());
    db.select(selected).unwrap();
    assert_eq!(db.current_pack().unwrap().unwrap().1, "工作简报");
    let stale = json!({"type":"pack.apply","pack_id":old["id"],"user_gesture":true,"thread_id":db.public_id(selected).unwrap(),"pack_revision":old["pack_revision"]});
    assert!(db.pack_request(&stale, |_| false).is_err());
    db.choose_pack(None).unwrap();
    assert!(db.pack_prefix(selected).unwrap().is_none());
}
