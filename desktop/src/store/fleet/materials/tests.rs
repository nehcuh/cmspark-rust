use super::*;
use crate::store::taints::DataCategory::LocalFilesDisclosure;

fn pilot() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../docs/design/multi-agent-pilot.json"
    ))
    .unwrap()
}

fn fixture(case: &Value, documents: &Value) -> (Store, i64, Receiver, Vec<String>) {
    let mut db = Store::memory();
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

fn finish_steps(db: &mut Store, owner: i64, plan: &Value, receiver: &Receiver) {
    let mut citations = Vec::new();
    for (task, kind) in [
        ("A", "change"),
        ("B", "test"),
        ("C", "policy"),
        ("D", "summary"),
    ] {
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
            assert!(!input.contains("复测失败") && !input.contains("人工决定"));
            own = citations.clone();
        } else {
            citations.extend(own.clone());
        }
        let result = own.join("。");
        db.delta(worker.request.ticket, &result);
        db.finish(worker.request.ticket, Ok(())).unwrap();
        let receipt = db.worker_report(owner, &worker.id, 0, 2000).unwrap();
        db.review_cooperation(
            owner,
            &json!({"plan_id":plan["id"],"task_id":task,
           "source_version":receipt["task_result"]["source"]["version"],"conflicts":[],
           "criteria":[{"id":"evidence","passed":true,"reason":"核对来源","refs":own}]}),
        )
        .unwrap();
    }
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
            db.complete_board(owner, &args).unwrap();
            assert_eq!(db.board(owner).unwrap()["status"], "completed");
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
    assert_eq!(
        db.cooperation_status(owner).unwrap()["material_check"]["status"],
        "stale_input"
    );
    assert!(db.reviewed_plan_brief(owner, &args).is_err());
    for invalid in [
        json!({"material_review":"test_coverage","tasks":[]}),
        json!({"material_review":"test_coverage","passed":true}),
        json!({"material_review":"other"}),
    ] {
        assert!(super::super::validate_cooperation_plan(&invalid).is_err());
    }
}
