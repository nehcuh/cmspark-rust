use crate::{Store, Workspace};
use gpui_kit::TestAppContext;
use serde_json::{Value, json};

fn import(db: &Store, title: &str, body: &str) -> String {
    db.host_resources(&json!({"type":"knowledge.import","user_gesture":true,
        "title":title,"content":body}))
        .unwrap()
        .response["imported"]["id"]
        .as_str()
        .unwrap()
        .into()
}
fn setup(s: &mut Workspace) -> (String, String) {
    s.chosen = "local-test".into();
    s.local
        .as_ref()
        .unwrap()
        .grant_receiver_category(
            &s.current_receiver().unwrap(),
            crate::store::taints::DataCategory::LocalFilesDisclosure,
        )
        .unwrap();
    s.host.browser.connect(1, "panel", "a");
    s.host.browser.connect(2, "panel", "b");
    let db = s.local.as_ref().unwrap();
    let made = db.host_create(&json!({"type":"thread.create"})).unwrap();
    let thread = made["thread"]["id"].as_str().unwrap().to_owned();
    let id = import(db, "核对行程", "PRIVATE_BODY");
    import(db, "页内说明", "---\nsite: docs.example\n---\nPRIVATE_SITE");
    (thread, id)
}
fn query(thread: &str) -> Value {
    json!({"type":"knowledge.match_context","thread_id":thread,"message":"核对行程","user_gesture":true})
}

#[gpui_kit::test]
fn missing_disclosure_keeps_matches_and_requires_recheck_after_grant(cx: &mut TestAppContext) {
    use crate::store::taints::DataCategory::LocalFilesDisclosure;
    let (_, app) = crate::tests::fixture(cx, false);
    cx.update(|cx| {
        app.update(cx, |s, _| {
            let (thread, _) = setup(s);
            let dest = s.current_receiver().unwrap();
            s.local
                .as_ref()
                .unwrap()
                .revoke_receiver_category(&dest, LocalFilesDisclosure)
                .unwrap();
            let mut search = query(&thread);
            let first = s.match_context(1, &search).unwrap();
            assert_eq!(first["disclosure_required"], true);
            assert!(
                first["disclosure_hint"]
                    .as_str()
                    .unwrap()
                    .contains("本机文件外发")
            );
            assert!(!first.to_string().contains("PRIVATE"));
            assert_eq!(first["choices"].as_array().unwrap().len(), 1);
            search["previous_token"] = first["token"].clone();
            s.local
                .as_ref()
                .unwrap()
                .grant_receiver_category(&dest, LocalFilesDisclosure)
                .unwrap();
            let fresh = s.match_context(1, &search).unwrap();
            assert_eq!(fresh["previous"]["positions"], json!([0]));
            assert!(fresh["disclosure_required"].is_null());
            s.local
                .as_ref()
                .unwrap()
                .revoke_receiver_category(&dest, LocalFilesDisclosure)
                .unwrap();
            assert!(
                s.consume_context(1, &select(&fresh))
                    .unwrap_err()
                    .contains("本机文件外发")
            );
            let blocked = s.match_context(1, &search).unwrap();
            s.local
                .as_ref()
                .unwrap()
                .grant_receiver_category(&dest, LocalFilesDisclosure)
                .unwrap();
            assert!(
                s.consume_context(1, &select(&blocked))
                    .unwrap_err()
                    .contains("重新核对")
            );
        })
    });
}

#[gpui_kit::test]
fn recheck_retains_only_unchanged_choices_and_spends_the_original_review(cx: &mut TestAppContext) {
    let (_, app) = crate::tests::fixture(cx, false);
    cx.update(|cx| {
        app.update(cx, |s, _| {
            let (thread, id) = setup(s);
            let mut search = query(&thread);
            let mut prior = s.match_context(1, &search).unwrap();
            assert_eq!(prior["recheck"], true);
            for case in ["same", "expired", "question", "modified", "unknown"] {
                search["previous_token"] = prior["token"].clone();
                match case {
                    "expired" => s.host.context_reviews.get_mut(&1).unwrap().created -= std::time::Duration::from_secs(91),
                    "question" => search["message"] = json!("请核对行程"),
                    "modified" => {
                        s.local.as_ref().unwrap().host_resources(&json!({"type":"knowledge.update","id":id,"user_gesture":true,"body":"PRIVATE_NEW"})).unwrap();
                    }
                    "unknown" => search["previous_token"] = json!("unknown"),
                    _ => {}
                }
                let reply = s.match_context(1, &search).unwrap();
                let compared = &reply["previous"];
                let positions = match case {
                    "modified" => json!([null]),
                    "unknown" => json!([]),
                    _ => json!([0]),
                };
                assert_eq!(compared["positions"], positions, "{case}");
                assert_eq!(compared["reason"] == "", matches!(case, "same" | "modified"));
                assert!(!reply.to_string().contains("PRIVATE"));
                prior = reply;
            }
            let _ = s.match_context(1, &search).unwrap();
            assert!(s.consume_context(1, &select(&prior)).is_err());
        })
    });
}
fn select(m: &Value) -> Value {
    json!({"type":"chat.create","thread_id":m["thread_id"],"message":"核对行程",
        "context_review":{"token":m["token"],"selected":[0]}})
}

#[gpui_kit::test]
fn context_matches_are_metadata_only_and_admit_one_selected_source_for_one_turn(
    cx: &mut TestAppContext,
) {
    let (_, app) = crate::tests::fixture(cx, false);
    cx.update(|cx| {
        app.update(cx, |s, _| {
            let (thread, id) = setup(s);
            let mut search = query(&thread);
            search["user_gesture"] = json!(false);
            assert!(s.match_context(1, &search).is_err());
            search["user_gesture"] = json!(true);
            let mut opening = search.clone();
            opening["requested_site"] = json!(true);
            opening["hostname"] = json!("docs.example");
            opening["message"] = json!("打开 GitHub");
            let response = s.match_context(1, &opening).unwrap();
            assert_eq!(response["hostname"], "github.com");
            assert!(!response.to_string().contains("PRIVATE"));
            opening["message"] = json!("怎么打开 GitHub");
            assert!(s.match_context(1, &opening).unwrap()["hostname"].is_null());
            for host in [
                "docs.example.attacker",
                "attacker.docs.example",
                "unknown.example",
                "docs.example",
            ] {
                search["hostname"] = json!(host);
                let response = s.match_context(1, &search).unwrap();
                assert!(!response.to_string().contains("PRIVATE"));
                assert_eq!(
                    response["choices"].as_array().unwrap().len(),
                    if host == "docs.example" { 2 } else { 1 }
                );
            }
            let response = s.match_context(1, &query(&thread)).unwrap();
            let send = select(&response);
            assert_eq!(response["choices"][0]["name"], id);
            assert!(s.consume_context(2, &send).is_err());
            let frame = s.consume_context(1, &send).unwrap();
            assert!(s.consume_context(1, &send).is_err());
            let db = s.local.as_ref().unwrap();
            let row = db.host_row(db.host_id(&thread, false).unwrap()).unwrap();
            let output = db.host_context(&row, &frame).unwrap().unwrap().to_string();
            assert!(output.contains("PRIVATE_BODY") && !output.contains("PRIVATE_SITE"));
            assert!(
                db.host_context(&row, &json!({"thread_id":thread}))
                    .unwrap()
                    .is_none()
            );
        })
    });
}

#[gpui_kit::test]
fn context_review_is_bound_to_question_model_document_revision_lease_and_time(
    cx: &mut TestAppContext,
) {
    let (_, app) = crate::tests::fixture(cx, false);
    cx.update(|cx|app.update(cx,|s,_|{
        let(thread,id)=setup(s);
        for case in ["question","model","duplicate","empty","unknown","expired","lease","document"] {
            let reply=s.match_context(1,&query(&thread)).unwrap();
            let mut send=select(&reply);
            match case {
                "question"=>send["message"]=json!("核对行程二"),
                "model"=>s.chosen="different-local".into(),
                "duplicate"=>send["context_review"]["selected"]=json!([0,0]),
                "empty"=>send["context_review"]["selected"]=json!([]),
                "unknown"=>send["context_review"]["selected"]=json!([8]),
                "expired"=>s.host.context_reviews.get_mut(&1).unwrap().created-=std::time::Duration::from_secs(91),
                "lease"=>{s.host.browser.take_overlay(&thread).unwrap();s.host.browser.disconnect(0);},
                "document"=>{s.local.as_ref().unwrap().host_resources(&json!({"type":"knowledge.update","id":id,"user_gesture":true,"body":"PRIVATE_NEW"})).unwrap();},
                _=>unreachable!()
            }
            assert!(s.consume_context(1,&send).is_err(),"{case}");
            assert!(s.consume_context(1,&select(&reply)).is_err());
        }
    }));
}
