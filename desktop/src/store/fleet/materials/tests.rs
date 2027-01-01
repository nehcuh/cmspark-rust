use super::*;
use crate::store::taints::DataCategory::LocalFilesDisclosure;

fn pilot() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../docs/design/multi-agent-pilot.json"
    ))
    .unwrap()
}

fn fixture(case: &Value, documents: &Value) -> (Store, i64, Receiver, Vec<String>) {
    fixture_in(Store::memory(), case, documents)
}

fn fixture_in(
    mut db: Store,
    case: &Value,
    documents: &Value,
) -> (Store, i64, Receiver, Vec<String>) {
    db.host_create(&json!({"id":"review-owner"})).unwrap();
    let owner = db.host_id("review-owner", false).unwrap();
    let import = |name: &str| {
        db.host_resources(&json!({"type":"knowledge.import","user_gesture":true,
            "title":name,"content":documents[name].to_string()}))
            .unwrap()
            .response["imported"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let ids = case["allow"]
        .as_array()
        .unwrap()
        .iter()
        .map(|key| import(key.as_str().unwrap()))
        .collect::<Vec<_>>();
    let unrelated = import("other-thread");
    db.host_create(&json!({"id":"other-owner"})).unwrap();
    let other = db.host_id("other-owner", false).unwrap();
    select(&db, other, &json!([unrelated]));
    select(&db, owner, &json!(ids));
    db.host_begin(owner, "核对本次改动的验收材料", None, None)
        .unwrap();
    let receiver = Receiver::new(
        crate::inference::Provider::Local,
        "http://127.0.0.1:8080",
        "test",
    );
    db.grant_receiver_category(&receiver, LocalFilesDisclosure)
        .unwrap();
    (db, owner, receiver, ids)
}

fn select(db: &Store, owner: i64, ids: &Value) {
    db.host_update(
        owner,
        &json!({"updates":{"active_knowledge_ids":ids,
        "knowledge_selection_mode":"manual"}}),
    )
    .unwrap();
}

fn sent(db: &Store, owner: i64) -> MaterialScope {
    let row = db.host_row(owner).unwrap();
    let (context, _, sent) = db
        .host_context_with_materials(&row, &json!({"thread_id":row["id"]}))
        .unwrap();
    let context = context.unwrap().to_string();
    for hidden in ["OTHER-9135", "judgeOnly", "neverShare", "allowedByBranch"] {
        assert!(!context.contains(hidden));
    }
    sent
}

fn bind(db: &Store, owner: i64, receiver: &Receiver) -> Value {
    let scope = sent(db, owner);
    let reviewed = db.coverage_proposal(owner, &scope, receiver).unwrap();
    db.create_coverage(owner, &scope, receiver, &reviewed)
        .unwrap()
}

fn replace(db: &Store, id: &str, doc: &Value) {
    db.host_resources(
        &json!({"type":"knowledge.update","id":id,"body":doc.to_string(),"user_gesture":true}),
    )
    .unwrap();
}

fn delete_document(db: &Store, id: &str) {
    db.host_resources(&json!({"type":"knowledge.delete","id":id,"user_gesture":true}))
        .unwrap();
}

fn local_diff(db: &Store, owner: i64, states: [&str; 2]) -> Value {
    let check = db.current_material_review(owner).unwrap().unwrap();
    assert_eq!(check["status"], "stale_input");
    assert_eq!(check["stale_tasks"], json!(["B", "D"]));
    assert!(check.get("sources").is_none());
    assert_eq!(check["impact"][0]["item"], "checkout");
    assert_eq!(check["impact"][1]["item"], "refund");
    for (i, state) in states.into_iter().enumerate() {
        assert_eq!(check["impact"][i]["state"], state);
    }
    // The local difference is not a tool receipt or a new authority.
    let mut board = db.board(owner).unwrap();
    assert!(board["material_check"].get("impact").is_none());
    db.add_board_impact(owner, &mut board);
    assert_eq!(board["material_check"], check);
    assert!(
        db.board(owner).unwrap()["material_check"]
            .get("impact")
            .is_none()
    );
    assert!(db.board_proposal(owner, &json!({}), true).is_err());
    assert!(db.claim_selection(owner, "A").is_err());
    check
}

#[test]
fn impact_splits_edition_updates_new_conflicts_and_missing_tests() {
    let data = pilot();
    let (db, owner, receiver, ids) = fixture(&data["cases"][1], &data["materials"]);
    bind(&db, owner, &receiver);
    let mut update = data["materials"]["test-2"].clone();
    update["revision"] = json!("t5");
    update["text"] = json!("not in local metadata");
    replace(&db, &ids[2], &update);
    let check = local_diff(&db, owner, ["reference", "reference"]);
    let refs = json!([{"id":ids[2],"revision":"t5"}]);
    assert_eq!(check["impact"][0]["current"]["passed"], refs);
    assert_eq!(check["impact"][0]["current"]["failed"], json!([]));
    assert!(!check.to_string().contains("not in local metadata"));
    assert!(
        !db.board(owner).unwrap()["material_check"]
            .to_string()
            .contains("t5")
    );
    let notice = crate::host::material_notice(&check);
    assert!(notice.contains("仅更新出处") && notice.contains("无需取舍"));
    assert!(notice.contains("t2") && notice.contains("当前通过 · t5"));
    update["failed"] = json!(["refund"]);
    replace(&db, &ids[2], &update);
    let check = local_diff(&db, owner, ["reference", "conflict"]);
    assert_eq!(check["impact"][1]["current"]["passed"], refs);
    assert_eq!(check["impact"][1]["current"]["failed"], refs);
    let notice = crate::host::material_notice(&check);
    assert!(notice.contains("待核实的冲突 1 项") && notice.contains("当前失败 · t5"));
    assert!(notice.find("refund").unwrap() < notice.find("checkout").unwrap());
    assert!(!notice.contains(&ids[2]));
    let mut overlapping = check.clone();
    overlapping["impact"][0]["current"]["passed"][0]["id"] = json!("another");
    let notice = crate::host::material_notice(&overlapping);
    assert!(notice.contains("t5（another）") && notice.contains(&ids[2]));
    replace(&db, &ids[2], &data["materials"]["test-some"]);
    let check = local_diff(&db, owner, ["reference", "lost"]);
    assert_eq!(check["impact"][0]["current"]["passed"][0]["revision"], "t3");
    let notice = crate::host::material_notice(&check);
    assert!(notice.contains("需补证 1 项") && notice.contains("无需取舍"));
}

#[test]
fn impact_retains_open_disputes_and_names_unresolved_gaps() {
    let data = pilot();
    let (db, owner, receiver, ids) = fixture(&data["cases"][4], &data["materials"]);
    bind(&db, owner, &receiver);
    let mut update = data["materials"]["test-2"].clone();
    update["text"] = json!("unrelated edit");
    replace(&db, &ids[2], &update);
    let check = local_diff(&db, owner, ["unchanged", "unchanged"]);
    let notice = crate::host::material_notice(&check);
    assert!(notice.contains("待核实的冲突 1 项") && notice.contains("refund · 仍有冲突"));
    assert!(!notice.contains("判断有变化"));
    let (db, owner, receiver, ids) = fixture(&data["cases"][3], &data["materials"]);
    bind(&db, owner, &receiver);
    let mut update = data["materials"]["test-some"].clone();
    update["text"] = json!("unrelated edit");
    replace(&db, &ids[2], &update);
    let check = local_diff(&db, owner, ["unchanged", "unchanged"]);
    assert!(crate::host::material_notice(&check).contains("refund · 仍需补证"));
}

#[test]
fn impact_is_per_item_even_with_same_revision_and_cannot_reuse_approval() {
    let data = pilot();
    let (mut db, owner, receiver, ids) = fixture(&data["cases"][1], &data["materials"]);
    let plan = bind(&db, owner, &receiver);
    finish_steps(&mut db, owner, &plan, &receiver);
    let old = db.board_proposal(owner, &json!({}), true).unwrap();
    let mut update = data["materials"]["test-2"].clone();
    update["failed"] = json!(["refund"]);
    update["text"] = json!("private correction");
    replace(&db, &ids[2], &update);
    let check = local_diff(&db, owner, ["unchanged", "conflict"]);
    assert_eq!(check["impact"][1]["previous"], "passed");
    assert_eq!(
        check["impact"][1]["evidence"],
        json!([{"id":ids[2],"revision":"t2"}])
    );
    let notice = crate::host::material_notice(&check);
    assert!(notice.contains("refund") && notice.contains("冲突") && notice.contains("checkout"));
    assert!(!notice.contains("private correction"));
    assert!(
        db.complete_board(owner, &json!({"reviewed_board":old}))
            .is_err()
    );
    let current = db.cooperation_status(owner).unwrap();
    for task in current["tasks"].as_array().unwrap() {
        assert_eq!(
            task["accepted"],
            matches!(task["id"].as_str(), Some("A" | "C"))
        );
    }
    update["revision"] = json!("unconfirmed-new");
    update["passed"] = json!(["checkout"]);
    replace(&db, &ids[2], &update);
    let check = local_diff(&db, owner, ["reference", "changed"]);
    assert_eq!(
        check["impact"][1]["current"]["failed"][0]["revision"],
        "unconfirmed-new"
    );
    assert!(
        !db.board(owner)
            .unwrap()
            .to_string()
            .contains("unconfirmed-new")
    );
    update["failed"] = json!([]);
    replace(&db, &ids[2], &update);
    local_diff(&db, owner, ["reference", "lost"]);
    let current = bind(&db, owner, &receiver);
    assert_eq!(current["material_check"]["claims"][1]["verdict"], "missing");
    assert!(current["material_check"].get("impact").is_none());
    replace(&db, &ids[2], &data["materials"]["test-2"]);
    let check = local_diff(&db, owner, ["reference", "changed"]);
    assert_eq!(check["impact"][1]["previous"], "missing");
}

#[test]
fn impact_uses_remaining_evidence_after_removal_and_reopen() {
    let dir = crate::store::private_test_dir();
    let data = pilot();
    let case = json!({"allow":["change-2","rule-1","test-2","test-some"]});
    let (db, owner, receiver, ids) =
        fixture_in(Store::open(dir.path()).unwrap(), &case, &data["materials"]);
    bind(&db, owner, &receiver);
    delete_document(&db, &ids[2]);
    let before = local_diff(&db, owner, ["reference", "lost"]);
    assert!(!before.to_string().contains(&ids[2]));
    assert_eq!(
        before["impact"][0]["evidence"],
        json!([{"id":ids[3],"revision":"t3"}])
    );
    assert_eq!(before["impact"][1]["evidence"], json!([]));
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    assert_eq!(before, local_diff(&db, owner, ["reference", "lost"]));
    delete_document(&db, &ids[3]);
    local_diff(&db, owner, ["lost", "lost"]);
}

#[test]
fn impact_resolution_of_conflict_is_a_change_not_loss_of_all_evidence() {
    let data = pilot();
    let (db, owner, receiver, ids) = fixture(&data["cases"][4], &data["materials"]);
    bind(&db, owner, &receiver);
    delete_document(&db, &ids[3]);
    let check = local_diff(&db, owner, ["unchanged", "changed"]);
    assert_eq!(check["impact"][1]["previous"], "conflict");
    assert!(!check.to_string().contains(&ids[3]));
    let current = bind(&db, owner, &receiver);
    assert_eq!(current["material_check"]["status"], "materials_complete");
    delete_document(&db, &ids[1]);
    let check = db.current_material_review(owner).unwrap().unwrap();
    assert_eq!(check["stale_tasks"], json!(["C", "D"]));
    assert!(check.get("impact").is_none());
}

#[test]
fn impact_unreadable_or_unapproved_cannot_establish_new_evidence() {
    let data = pilot();
    let (db, owner, receiver, ids) = fixture(&data["cases"][4], &data["materials"]);
    bind(&db, owner, &receiver);
    replace(
        &db,
        &ids[3],
        &json!({"kind":"test","text":"do not show this"}),
    );
    let check = local_diff(&db, owner, ["unchanged", "uncertain"]);
    assert!(!check.to_string().contains("do not show this"));
    let old = data["materials"]["test-old"].clone();
    replace(&db, &ids[3], &old);
    local_diff(&db, owner, ["unchanged", "changed"]);
    select(&db, owner, &json!([]));
    let check = db.current_material_review(owner).unwrap().unwrap();
    assert_eq!(check["stale_tasks"], json!(["A", "B", "C", "D"]));
    assert!(check.get("impact").is_none());
    select(&db, owner, &json!(ids));
    db.db.execute("UPDATE native_cooperation SET data=json_remove(data,'$.materials.links') WHERE owner=?",[owner]).unwrap();
    let legacy = db.current_material_review(owner).unwrap().unwrap();
    assert_eq!(legacy["status"], "stale_input");
    assert!(legacy.get("impact").is_none());
    // A fresh explicit approval can establish the missing links.
    bind(&db, owner, &receiver);
    replace(&db, &ids[3], &data["materials"]["test-conflict"]);
    local_diff(&db, owner, ["unchanged", "conflict"]);
}

#[test]
fn impact_matches_the_same_target_and_item_not_the_row_position() {
    let data = pilot();
    let (db, owner, receiver, ids) = fixture(&data["cases"][3], &data["materials"]);
    bind(&db, owner, &receiver);
    let stored: String = db
        .db
        .query_row(
            "SELECT data FROM native_cooperation WHERE owner=?",
            [owner],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!stored.contains("checkout") && !stored.contains("refund"));
    let mut change = data["materials"]["change-2"].clone();
    change["requires"] = json!(["refund", "checkout"]);
    replace(&db, &ids[0], &change);
    let check = db.current_material_review(owner).unwrap().unwrap();
    assert_eq!(check["stale_tasks"], json!(["A", "D"]));
    assert_eq!(check["impact"][0]["item"], "refund");
    assert_eq!(check["impact"][0]["previous"], "missing");
    assert_eq!(check["impact"][1]["previous"], "passed");
    assert!(check.get("item_changes").is_none());
    change["requires"] = json!(["refund", "private-item"]);
    replace(&db, &ids[0], &change);
    let check = db.current_material_review(owner).unwrap().unwrap();
    assert_eq!(check["item_changes"], json!({"added":1,"removed":1}));
    assert_eq!(check["impact"].as_array().unwrap().len(), 1);
    assert_eq!(check["impact"][0]["state"], "unchanged");
    assert!(!check.to_string().contains("private-item"));
    assert!(!check.to_string().contains("checkout"));
    replace(&db, &ids[2], &data["materials"]["test-2"]);
    let check = db.current_material_review(owner).unwrap().unwrap();
    assert_eq!(check["stale_tasks"], json!(["A", "B", "D"]));
    assert_eq!(check["impact"][0]["state"], "changed");
    change["revision"] = json!("r3");
    replace(&db, &ids[0], &change);
    assert!(
        db.current_material_review(owner)
            .unwrap()
            .unwrap()
            .get("impact")
            .is_none()
    );
}

fn finish_steps(db: &mut Store, owner: i64, plan: &Value, receiver: &Receiver) {
    run_steps(
        db,
        owner,
        plan,
        receiver,
        Some("目标 r2\ncheckout 通过\nrefund 通过"),
    )
    .unwrap();
}

fn run_steps(
    db: &mut Store,
    owner: i64,
    plan: &Value,
    receiver: &Receiver,
    summary: Option<&str>,
) -> Result<()> {
    let mut citations = Vec::new();
    for (task, kind) in [
        ("A", "change"),
        ("B", "test"),
        ("C", "policy"),
        ("D", "summary"),
    ] {
        if task == "D" && summary.is_none() {
            break;
        }
        let mut args = db.claim_selection(owner, task).unwrap();
        let (brief, confirm) = db.reviewed_plan_brief(owner, &args).unwrap();
        assert!(confirm);
        args["approved_brief"] = json!(brief);
        args["handoff_receiver"] = json!({"fingerprint":receiver.fingerprint()});
        let worker = db
            .dispatch_worker(owner, task, task, &brief, &brief, Some(&args))
            .unwrap();
        let input = serde_json::to_string(&worker.request.messages).unwrap();
        assert!(!input.contains("OTHER-9135") && !input.contains("judgeOnly"));
        let mut own = vec![];
        for source in plan["material_check"]["sources"].as_array().unwrap() {
            let id = source["id"].as_str().unwrap();
            if source["kind"] == kind {
                assert!(input.contains(id) && input.contains(source["digest"].as_str().unwrap()));
                own.push(format!(
                    "材料 {id} 版本 {}",
                    source["revision"].as_str().unwrap()
                ));
            } else if task != "D" {
                assert!(!input.contains(id));
            }
        }
        if task == "D" {
            assert!(input.contains("逐项回查原件") && input.contains("人工决定"));
            assert!(brief.starts_with("汇总核对范围 · 目标 r2 · 验收项 checkout、refund\n"));
            assert!(brief.contains("\n目标 r2\ncheckout ?\nrefund ?\n材料 "));
            assert!(!input.contains("r2 改动涉及") && !input.contains("构建 r2"));
            for source in plan["material_check"]["sources"].as_array().unwrap() {
                assert!(input.contains(source["digest"].as_str().unwrap()));
            }
            own = citations.clone();
        } else {
            citations.extend(own.clone());
        }
        let mut result = own.join("\n");
        if task == "D" {
            result = format!("{}\n{result}", summary.unwrap());
        }
        db.delta(worker.request.ticket, &result);
        db.finish(worker.request.ticket, Ok(())).unwrap();
        let receipt = db.worker_report(owner, &worker.id, 0, 2000).unwrap();
        let decision = db.review_cooperation(
            owner,
            &json!({"plan_id":plan["id"],"task_id":task,
           "source_version":receipt["task_result"]["source"]["version"],"conflicts":[],
           "criteria":[{"id":"evidence","passed":true,"reason":"核对来源","refs":own}]}),
        )?;
        assert_eq!(decision["accepted"], true);
    }
    Ok(())
}

#[test]
fn rejects_wrong_summary_even_with_every_citation_and_a_positive_review() {
    let data = pilot();
    for (case, summary) in [
        (1, "目标 r1\ncheckout 通过\nrefund 通过"),
        (1, "目标 r2\ncheckout 通过\nrefund 通过\n已批准发布"),
        (1, "目标 r2\ncheckout 通过\ncheckout 通过"),
        (1, "目标 r2\ncheckout 通过"),
        (2, "目标 r2\ncheckout 通过\nrefund 通过"),
        (3, "目标 r2\ncheckout 通过\nrefund 失败"),
        (4, "目标 r2\ncheckout 通过\nrefund 通过"),
    ] {
        let (mut db, owner, receiver, _) = fixture(&data["cases"][case], &data["materials"]);
        let plan = bind(&db, owner, &receiver);
        let error = run_steps(&mut db, owner, &plan, &receiver, Some(summary)).unwrap_err();
        assert!(error.contains("汇总与原件不一致"), "{error}");
        let current = db.cooperation_status(owner).unwrap();
        assert_eq!(current["tasks"][3]["accepted"], false);
        assert_eq!(current["tasks"][3]["decisions"], json!([]));
        assert!(db.board_proposal(owner, &json!({}), true).is_err());
    }
}

#[test]
fn an_old_excerpt_only_approval_cannot_authorize_originals_or_close_a_plan() {
    let data = pilot();
    let (mut db, owner, receiver, _) = fixture(&data["cases"][1], &data["materials"]);
    let plan = bind(&db, owner, &receiver);
    finish_steps(&mut db, owner, &plan, &receiver);
    let approved = db.board_proposal(owner, &json!({}), true).unwrap();
    db.db.execute("UPDATE native_cooperation SET data=json_remove(data,'$.materials.item_review') WHERE owner=?",[owner]).unwrap();
    let status = db.cooperation_status(owner).unwrap();
    assert_eq!(status["material_check"]["status"], "stale_input");
    assert!(
        db.complete_board(owner, &json!({"reviewed_board":approved}))
            .is_err()
    );
    assert!(db.claim_selection(owner, "D").is_err());
    let scope = sent(&db, owner);
    let review = db.coverage_proposal(owner, &scope, &receiver).unwrap();
    assert_eq!(review["recheck_tasks"], json!(["A", "B", "C", "D"]));
    let next = db
        .create_coverage(owner, &scope, &receiver, &review)
        .unwrap();
    assert_eq!(next["tasks"][3]["goal"], SUMMARY_GOAL);
    for task in next["tasks"].as_array().unwrap() {
        assert_eq!(task["accepted"], false);
        assert_eq!(task["next_attempt"], 2);
    }
}

#[test]
fn old_passing_build_and_current_failure_are_distinct_from_missing_evidence() {
    let data = pilot();
    let case = json!({"allow":["change-2", "rule-1", "test-old", "test-conflict"]});
    let (mut db, owner, receiver, ids) = fixture(&case, &data["materials"]);
    let plan = bind(&db, owner, &receiver);
    let claims = &plan["material_check"]["claims"];
    assert_eq!(claims[0]["verdict"], "missing");
    assert_eq!(claims[1]["verdict"], "failed");
    assert_eq!(claims[1]["failed_by"], json!([ids[3]]));
    for row in claims.as_array().unwrap() {
        assert_eq!(row["passed_by"], json!([]));
        assert_eq!(row["excluded_by"], json!([ids[2]]));
    }
    run_steps(
        &mut db,
        owner,
        &plan,
        &receiver,
        Some("目标 r2\nrefund 失败\ncheckout 缺证"),
    )
    .unwrap();
    assert!(db.board_proposal(owner, &json!({}), true).is_err());
}

#[test]
fn summary_dispatch_rechecks_explicit_document_fields_and_receiver() {
    let data = pilot();
    let (mut db, owner, receiver, ids) = fixture(&data["cases"][4], &data["materials"]);
    let plan = bind(&db, owner, &receiver);
    run_steps(&mut db, owner, &plan, &receiver, None).unwrap();
    let mut args = db.claim_selection(owner, "D").unwrap();
    let (brief, confirm) = db.reviewed_plan_brief(owner, &args).unwrap();
    assert!(confirm);
    let rows = brief
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), ids.len());
    for row in &rows {
        let source = &row["source"];
        let doc = &row["document"];
        assert_eq!(source["kind"], doc["kind"]);
        assert_eq!(source["revision"], doc["revision"]);
        assert_eq!(source["tested"], doc["tested"]);
        assert_eq!(doc.get("text").is_some(), source["kind"] == "policy");
        assert!(ids.contains(&source["id"].as_str().unwrap().to_owned()));
        if source["id"] == ids[3] {
            assert_eq!(doc["failed"], json!(["refund"]));
        }
    }
    assert!(!brief.contains("复测失败") && !brief.contains("OTHER-9135"));
    args["approved_brief"] = json!(brief);
    assert!(
        db.dispatch_worker(owner, "D", "D", &brief, &brief, Some(&args))
            .is_err()
    );
    args["handoff_receiver"] = json!({"fingerprint":receiver.fingerprint()});
    let scope = sent(&db, owner);
    db.revoke_receiver_category(&receiver, LocalFilesDisclosure)
        .unwrap();
    assert!(
        db.check_coverage_scope(owner, &scope, Some(&receiver), "spawn_worker", &args)
            .is_err()
    );
    db.grant_receiver_category(&receiver, LocalFilesDisclosure)
        .unwrap();
    let mut changed = data["materials"]["test-conflict"].clone();
    changed["text"] = json!("同一版本的文字更正");
    replace(&db, &ids[3], &changed);
    assert!(
        db.dispatch_worker(owner, "D", "D", &brief, &brief, Some(&args))
            .is_err()
    );
    assert_eq!(db.workers(Some(owner)).unwrap().len(), 3);
    assert_eq!(
        db.cooperation_status(owner).unwrap()["material_check"]["stale_tasks"],
        json!(["B", "D"])
    );
}

#[test]
fn seven_material_cases_use_selected_documents_and_recheck_before_commit() {
    let data = pilot();
    let cases = data["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 7);
    for case in cases {
        let (mut db, owner, receiver, ids) = fixture(case, &data["materials"]);
        let plan = bind(&db, owner, &receiver);
        let expected = &data["judgeOnly"]["expected"][case["id"].as_str().unwrap()];
        assert_eq!(plan["automatic_dispatch"], false);
        assert!(db.workers(Some(owner)).unwrap().is_empty());
        let check = &plan["material_check"];
        assert_eq!(check["release_approved"], false);
        assert!(!check.to_string().contains("OTHER-9135"));
        if case["goal"] == "lookup" {
            assert!(db.current_material_review(owner).unwrap().is_none());
            assert_eq!(check["status"], expected["result"]);
            assert_eq!(check["items"], expected["items"]);
            assert!(db.cooperation_status(owner).unwrap().is_null());
            continue;
        }
        assert_eq!(
            &db.cooperation_status(owner).unwrap()["material_check"],
            check
        );
        assert_eq!(&db.board(owner).unwrap()["material_check"], check);
        let local = db.current_material_review(owner).unwrap().unwrap();
        assert_eq!(local["status"], check["status"]);
        assert!(
            local["sources"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["title"].is_string())
        );
        assert!(!local.to_string().contains("OTHER-9135"));
        if case["beforeCommit"].is_null() {
            assert_eq!(check["status"], expected["result"]);
            for field in ["target", "covered", "missing", "observed", "disputed"] {
                if !expected[field].is_null() {
                    assert_eq!(check[field], expected[field]);
                }
            }
        }
        if check["status"] == "conflict" {
            let refund = &check["claims"][1];
            assert_eq!(refund["item"], "refund");
            assert_eq!(refund["passed_by"], json!([ids[2]]));
            assert_eq!(refund["failed_by"], json!([ids[3]]));
        }
        if check["status"] != "materials_complete" {
            let empty = json!({"empty_complete":true,"empty_complete_reason":"跳过"});
            let error = db.board_proposal(owner, &empty, true).unwrap_err();
            assert_ne!(error, "BOARD_PENDING");
            continue;
        }
        finish_steps(&mut db, owner, &plan, &receiver);
        let mut args = json!({});
        args["reviewed_board"] = db.board_proposal(owner, &args, true).unwrap();
        assert_eq!(
            db.current_material_review(owner).unwrap().as_ref(),
            args.pointer("/reviewed_board/material_check")
        );
        if !case["beforeCommit"].is_null() {
            replace(&db, &ids[0], &data["materials"]["change-3"]);
            assert!(db.complete_board(owner, &args).is_err());
            let current = db.cooperation_status(owner).unwrap();
            assert_eq!(current["material_check"]["status"], expected["result"]);
            assert_eq!(
                current["material_check"]["stale_tasks"],
                expected["invalidate"]
            );
            assert!(!current.to_string().contains("r3 调整"));
            let local = db.current_material_review(owner).unwrap().unwrap();
            assert_eq!(&local, &current["material_check"]);
            assert!(local.get("sources").is_none());
            let notice = crate::host::material_notice(&local);
            assert!(notice.contains("原结论已失效") && notice.contains("变更清单、汇总"));
            assert!(!notice.contains("r3") && !notice.contains("test-2"));
            let updated = bind(&db, owner, &receiver);
            assert_eq!(
                updated["material_check"]["status"],
                expected["afterRecheck"]
            );
            assert_eq!(updated["material_check"]["target"], expected["newTarget"]);
            for task in updated["tasks"].as_array().unwrap() {
                assert_eq!(
                    task["accepted"],
                    matches!(task["id"].as_str(), Some("B" | "C"))
                );
            }
            assert!(db.board_proposal(owner, &json!({}), true).is_err());
        } else {
            assert!(
                db.board_proposal(owner, &json!({"goal_summary":"已批准发布"}), true)
                    .is_err()
            );
            assert!(
                db.board_proposal(owner, &json!({"residual_risks":["r1 也通过"]}), true)
                    .is_err()
            );
            db.complete_board(owner, &args).unwrap();
            let board = db.board(owner).unwrap();
            assert_eq!(board["status"], "completed");
            assert_eq!(
                board["completion"]["goal_summary"],
                "目标 r2 的 2 项验收均有通过记录。发布仍需人工决定。"
            );
        }
    }
}

#[test]
fn a_second_delivery_rechecks_even_identical_inputs_and_cannot_reuse_approvals() {
    let data = pilot();
    let (mut db, owner, receiver, ids) = fixture(&data["cases"][1], &data["materials"]);
    let first_scope = sent(&db, owner);
    let approved = db
        .coverage_proposal(owner, &first_scope, &receiver)
        .unwrap();
    let plan = db
        .create_coverage(owner, &first_scope, &receiver, &approved)
        .unwrap();
    let one = db.fleet_run_id(owner).unwrap().unwrap();
    let previous_attempt = db.claim_selection(owner, "A").unwrap();
    finish_steps(&mut db, owner, &plan, &receiver);
    let first_worker = db.workers(Some(owner)).unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let offer = db
        .followup("review-owner", |v| v.to_string(), None)
        .unwrap();
    let token = offer["offer_id"].as_str().unwrap();
    db.followup("review-owner", |v| v.to_string(), Some(("wait", token)))
        .unwrap();
    let mut close = json!({});
    close["reviewed_board"] = db.board_proposal(owner, &close, true).unwrap();
    db.complete_board(owner, &close).unwrap();
    let parent = db.ticket_for(owner).unwrap();
    db.delta(parent, "S2 第一件完成");
    db.finish(parent, Ok(())).unwrap();
    let terminal = db.board(owner).unwrap();
    let previous = db.host_history(owner).unwrap()["messages"].clone();
    let id = previous[0]["id"].as_str().unwrap();
    let revision = db.board_revision(owner, &terminal);
    db.advance_fleet_run(owner, &revision).unwrap();
    assert_eq!(db.host_history(owner).unwrap()["messages"], previous);
    assert!(db.host_regenerate(owner, id, None).is_err());
    let row = db.host_row(owner).unwrap();
    assert_eq!(row["fleet_after_run_id"], one);
    assert_eq!(row["active_knowledge_ids"], json!([]));
    assert_eq!(row["knowledge_selection_mode"], "manual");
    assert!(
        db.host_context(&row, &json!({"thread_id":row["id"]}))
            .unwrap()
            .is_none()
    );
    assert!(db.current_material_review(owner).unwrap().is_none());
    assert!(db.fleet_artifact_taints(owner).unwrap().is_public());
    assert!(
        db.followup("review-owner", |v| v.to_string(), None)
            .unwrap()
            .is_null()
    );
    let mut select =
        json!({"updates":{"active_knowledge_ids":ids,"knowledge_selection_mode":"manual"}});
    assert!(db.host_update(owner, &select).is_err());
    select["fleet_after_run_id"] = json!(one);
    db.host_update(owner, &select).unwrap();
    let second = db.host_begin(owner, "独立核对第二件", None, None).unwrap();
    let request = json!(second.messages).to_string();
    assert!(!request.contains("S2 第一件完成"));
    assert!(!request.contains("核对本次改动的验收材料"));
    assert!(
        db.coverage_proposal(owner, &first_scope, &receiver)
            .is_err()
    );
    let next_scope = sent(&db, owner);
    assert!(
        db.create_coverage(owner, &next_scope, &receiver, &approved)
            .is_err()
    );
    let next = bind(&db, owner, &receiver);
    assert_ne!(next["plan_id"], plan["plan_id"]);
    assert_eq!(db.board(owner).unwrap()["goal"], "独立核对第二件");
    assert!(db.reviewed_plan_brief(owner, &previous_attempt).is_err());
    assert!(db.worker_report(owner, &first_worker, 0, 200).is_err());
    assert_eq!(next["tasks"][0]["attempts"], json!([]));
    assert_eq!(next["tasks"][0]["accepted"], false);
    finish_steps(&mut db, owner, &next, &receiver);
    assert!(
        db.followup("review-owner", |v| v.to_string(), Some(("wait", token)))
            .is_err()
    );
    assert_eq!(
        db.followup("review-owner", |v| v.to_string(), None)
            .unwrap()["phase"],
        "choose"
    );
    assert!(db.complete_board(owner, &close).is_err());
    let mut next_close = json!({});
    next_close["reviewed_board"] = db.board_proposal(owner, &next_close, true).unwrap();
    db.complete_board(owner, &next_close).unwrap();
    db.delta(second.ticket, "S2 第二件完成");
    db.finish(second.ticket, Ok(())).unwrap();
    let terminal2 = db.board(owner).unwrap();
    assert_ne!(terminal2["run_id"], terminal["run_id"]);
    assert!(db.advance_fleet_run(owner, &revision).is_err());
    db.advance_fleet_run(owner, &db.board_revision(owner, &terminal2))
        .unwrap();
    let history = db.fleet_history(owner).unwrap();
    assert_eq!(history[0]["run_id"], terminal2["run_id"]);
    assert_eq!(history[1]["run_id"], one);
    let first = db.fleet_history_board(owner, &one).unwrap();
    assert_eq!(first["plan_id"], plan["plan_id"]);
    assert_eq!(first["workers"].as_array().unwrap().len(), 4);
    assert_eq!(first["material_check"], terminal["material_check"]);
    assert_eq!(first["completion"], terminal["completion"]);
    assert_eq!(
        db.host_history(owner).unwrap()["messages"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let other = db.host_id("other-owner", false).unwrap();
    assert!(db.fleet_history_board(other, &one).is_err());
    assert_eq!(db.fleet_history(other).unwrap(), json!([]));
}

#[test]
fn actual_turn_scope_receiver_and_same_revision_body_are_revalidated() {
    let data = pilot();
    let (db, owner, receiver, ids) = fixture(&data["cases"][1], &data["materials"]);
    let row = db.host_row(owner).unwrap();
    for selection in [json!([]), json!([ids[0]])] {
        let (_, _, scope) = db
            .host_context_with_materials(
                &row,
                &json!({"thread_id":row["id"],
            "chat_context":{"automatic_knowledge":false,"knowledge_ids":selection}}),
            )
            .unwrap();
        assert!(db.coverage_proposal(owner, &scope, &receiver).is_err());
    }
    let scope = sent(&db, owner);
    let other = db.host_id("other-owner", false).unwrap();
    assert!(db.coverage_proposal(other, &scope, &receiver).is_err());
    let proposal = db.coverage_proposal(owner, &scope, &receiver).unwrap();
    db.revoke_receiver_category(&receiver, LocalFilesDisclosure)
        .unwrap();
    assert!(
        db.create_coverage(owner, &scope, &receiver, &proposal)
            .is_err()
    );
    assert!(db.cooperation_status(owner).unwrap().is_null());
    db.grant_receiver_category(&receiver, LocalFilesDisclosure)
        .unwrap();
    let mut changed = data["materials"]["change-2"].clone();
    changed["text"] = json!("同版本，正文更正");
    replace(&db, &ids[0], &changed);
    assert!(
        db.create_coverage(owner, &scope, &receiver, &proposal)
            .is_err()
    );
    let _plan = bind(&db, owner, &receiver);
    let actual = sent(&db, owner);
    assert!(actual.still_current(&db, owner));
    assert!(!actual.still_current(&db, other));
    assert!(!MaterialScope::default().still_current(&db, owner));
    assert!(
        db.check_coverage_scope(
            owner,
            &actual,
            Some(&receiver),
            "spawn_worker",
            &json!({"goal":"另发全文"})
        )
        .is_err()
    );
    assert!(
        db.check_coverage_scope(
            owner,
            &MaterialScope::default(),
            Some(&receiver),
            "board_read",
            &json!({})
        )
        .is_err()
    );
    assert!(
        db.check_coverage_scope(owner, &actual, Some(&receiver), "board_read", &json!({}))
            .is_ok()
    );
    let args = db.claim_selection(owner, "A").unwrap();
    assert!(db.reviewed_plan_brief(owner, &args).is_ok());
    replace(&db, &ids[0], &data["materials"]["change-2"]);
    assert!(!actual.still_current(&db, owner));
    let replaced = sent(&db, owner);
    assert!(
        db.check_coverage_scope(
            owner,
            &replaced,
            Some(&receiver),
            "cooperation_status",
            &json!({})
        )
        .is_ok()
    );
    assert!(
        db.check_coverage_scope(
            owner,
            &replaced,
            Some(&receiver),
            "board_complete",
            &json!({})
        )
        .is_err()
    );
    assert!(db.reviewed_plan_brief(owner, &args).is_err());
    select(&db, owner, &json!([]));
    assert!(MaterialScope::default().still_current(&db, owner));
    assert!(!replaced.still_current(&db, owner));
    assert_eq!(
        db.cooperation_status(owner).unwrap()["material_check"]["status"],
        "stale_input"
    );
    for mode in ["manual", "auto", "all"] {
        db.host_update(owner, &json!({"updates":{"knowledge_selection_mode":mode}}))
            .unwrap();
        let row = db.host_row(owner).unwrap();
        let (_,_,one_turn) = db.host_context_with_materials(&row,&json!({
            "thread_id":row["id"],"chat_context":{"automatic_knowledge":false,"knowledge_ids":[ids[0]]}
        })).unwrap();
        assert!(one_turn.docs.is_empty());
        assert!(!one_turn.still_current(&db, owner));
        assert!(db.coverage_proposal(owner, &one_turn, &receiver).is_err());
        assert_eq!(
            MaterialScope::default().still_current(&db, owner),
            mode != "all"
        );
    }
    assert!(db.reviewed_plan_brief(owner, &args).is_err());
    for invalid in [
        json!({"material_review":"test_coverage","tasks":[]}),
        json!({"material_review":"test_coverage","passed":true}),
        json!({"material_review":"other"}),
    ] {
        assert!(super::super::validate_cooperation_plan(&invalid).is_err());
    }
}
