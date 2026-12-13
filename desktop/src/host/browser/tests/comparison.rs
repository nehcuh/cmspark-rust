use super::{Value, execute, fixture, json, list, prepare, receipt};
use crate::store::Store;

#[test]
fn only_the_acknowledged_comparison_is_bound_to_the_original_chat_and_manifest() {
    let db = Store::memory();
    for id in ["a", "b"] {
        db.host_create(&json!({"id":id})).unwrap();
    }
    let mut b = fixture();
    list(&mut b, "a");
    let args = json!({"tabId":4,"review_comparison":true});
    assert!(b.dispatch(1, "a", "get_page_text", args.clone()).is_err());
    let (base, head) = ("a".repeat(40), "b".repeat(40));
    let path = format!("/owner/repo/compare/{base}..{head}");
    let url = format!("https://github.com{path}");
    let (approval, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    let call = execute(&mut b, &approval);
    b.handle(
        1,
        &receipt(
            &call,
            json!([{"id":4,"url":url,"navigation_key":"f".repeat(64),"active":true}]),
        ),
    );
    rx.try_recv().unwrap().unwrap();
    let data = json!({"review_comparison":true,"text":"changed one line","threats_removed":[],
        "provenance":{"channel":"isolated","schema_version":1,"truncated":false,
            "scope":{"kind":"document"},"capture_status":"eligible","frame":"top",
            "target":{"tab_id":4,"navigation_key":"f".repeat(64),"path":path,"origin":"https://github.com","url":url}},
        "codeComparison":{"repository":"https://github.com/owner/repo","base":base,"head":head,
            "schema_version":1,"adapter":"github_compare_two_dot.v1","semantics":"two_dot_trees",
            "diff_text":"diff --git a/a.md b/a.md\n--- a/a.md\n+++ b/a.md\n@@ -1 +1 @@\n-old\n+new\n",
            "file_count":1,"manifest":[{"old_path":"a.md","new_path":"a.md","additions":1,"deletions":1}],
            "additions":1,"deletions":1}});
    let mut submit = |params: Value, sample: Value| {
        let (approval, rx) = prepare(&mut b, "a", "get_page_text", params.clone());
        if params.get("review_comparison").is_some() {
            assert!(approval["full_preview"].as_str().unwrap().contains(&url));
            assert!(
                approval["full_preview"]
                    .as_str()
                    .unwrap()
                    .contains("24 KiB")
            );
        }
        let call = execute(&mut b, &approval);
        b.handle_with_store(1, &receipt(&call, sample), Some(&db));
        rx.try_recv().unwrap().map(|v| v["data"].clone())
    };
    let ordinary = submit(json!({"tabId":4}), data.clone()).unwrap();
    assert!(!ordinary.to_string().contains("comparison"));
    for pointer in [
        "/codeComparison/head",
        "/codeComparison/file_count",
        "/codeComparison/manifest/0/new_path",
        "/codeComparison/manifest/0/additions",
        "/codeComparison/semantics",
        "/codeComparison/additions",
        "/provenance/target/url",
        "/provenance/channel",
        "/provenance/truncated",
        "/review_comparison",
        "/threats_removed",
    ] {
        let mut sample = data.clone();
        *sample.pointer_mut(pointer).unwrap() = json!("invalid");
        assert!(submit(args.clone(), sample).is_err(), "{pointer}");
    }
    for payload in ["x".repeat(24576), "password=synthetic-secret".into()] {
        let mut sample = data.clone();
        sample["text"] = json!(payload);
        assert!(submit(args.clone(), sample).is_err());
    }
    let page = submit(args, data).unwrap();
    assert_eq!(page["comparison_adapter"], "github_compare_two_dot.v1");
    assert_eq!(page["comparison_observation_id"], page["observation_id"]);
    assert!(!page.to_string().contains("diff_text"));
    let mut scope = json!({"request_id":"fixture","repository":"https://github.com/owner/repo","base":base,"head":head,
        "comparison_observation_id":ordinary["observation_id"]});
    assert!(db.create_review("a", &scope).is_err());
    scope["comparison_observation_id"] = page["observation_id"].clone();
    assert!(db.create_review("b", &scope).is_err());
    scope["head"] = json!("d".repeat(40));
    assert!(db.create_review("a", &scope).is_err());
    scope["head"] = json!(head);
    let intro = db.create_review("a", &scope).unwrap();
    assert_eq!(intro["files"], json!([]));
    let read = db
        .read_review("a", &json!({"review_id":intro["review_id"]}))
        .unwrap();
    assert_eq!(read["coverage"], "complete");
    assert_eq!(read["comparison_digest"], page["comparison_digest"]);
    assert_eq!(read["comparison_semantics"], "two_dot_trees");
    assert_eq!(read["files"][0]["new_path"], "a.md");
    assert_eq!(read["review_ready"], false);
}
