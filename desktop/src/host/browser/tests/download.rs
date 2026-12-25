use super::*;

fn page() -> Browser {
    let mut b = fixture();
    let (q, rx) = prepare(&mut b, "page", "list_tabs", json!({}));
    let call = execute(&mut b, &q);
    let rows = json!([{"id":8,"url":"https://example.test/a","navigation_key":"e".repeat(64),"active":true,"direct_text":true}]);
    assert!(b.handle(1, &receipt(&call, rows)).is_empty());
    rx.try_recv().unwrap().unwrap();
    b
}
fn args() -> Value {
    json!({"tabId":8,"text":"Save","filenameHint":"report.txt"})
}
fn find() -> Value {
    json!({"tabId":8,"filenameHint":"report.txt"})
}

#[test]
fn direct_link_cannot_supply_its_own_path_target_url_or_file_receipt() {
    let mut b = page();
    for name in [
        "CON.txt",
        "AUX.md",
        "con.json",
        "com4.csv",
        "docs/a.txt",
        "file.exe.md",
        "data.csv?x",
        "report.json#",
        "AUX.txt",
        "lpt0.txt",
        "x.js",
        "x.txt.htm",
        "..",
        "../doc.txt",
        r"c:\dir\a.txt",
        "x.txt:ads",
        ".env",
        "a\u{202e}.txt",
    ] {
        let mut p = args();
        p["filenameHint"] = json!(name);
        assert!(b.dispatch(1, "page", "browser_download", p).is_err());
    }
    for k in [
        "path",
        "selector",
        "url",
        "native_download",
        "saved_download",
        "downloadPath",
        "force_redownload",
        "__downloadBusyPreAcquired",
    ] {
        let mut p = args();
        p[k] = json!("x");
        assert!(b.dispatch(1, "page", "browser_download", p).is_err());
    }
    assert!(b.dispatch(1, "page", "download", args()).is_err());
    for dir in [
        json!("../docs"),
        json!("docs/"),
        json!("docs%2f.."),
        json!("api"),
        json!(""),
        Value::Null,
        json!(["docs"]),
    ] {
        let mut p = args();
        p["sourceDirectory"] = dir;
        assert!(b.dispatch(1, "page", "browser_download", p).is_err());
    }
    assert!(b.dispatch(1, "page", "downloads_find", find()).is_err());
}

#[test]
fn download_source_is_fixed_at_both_approvals_and_never_becomes_a_local_path() {
    for (dir, ext) in [
        ("docs", "txt"),
        ("downloads", "json"),
        ("reports", "csv"),
        ("files", "md"),
    ] {
        for mode in ["fetch_dir", "save_dir", "changed_extension", "ok"] {
            let mut b = page();
            let filename = format!("report.{ext}");
            let url = format!("https://example.test/{dir}/{filename}");
            let mut p = args();
            p["sourceDirectory"] = json!(dir);
            p["filenameHint"] = json!(filename);
            let (q, rx) = prepare(&mut b, "page", "browser_download", p);
            assert!(q["full_preview"].as_str().unwrap().contains(&url));
            let call = execute(&mut b, &q);
            assert_eq!(call["params"]["filenameHint"], filename);
            let mut result = json!({"tabId":8,"filename":filename,"sourceDirectory":dir,"bytes":100,"ticket":Uuid::new_v4().to_string()});
            if mode == "fetch_dir" {
                result.as_object_mut().unwrap().remove("sourceDirectory");
                assert!(b.handle(1, &receipt(&call, result)).is_empty());
                assert!(rx.try_recv().unwrap().is_err());
                continue;
            }
            let next = reply(&mut b, 1, receipt(&call, result.clone()));
            assert!(next["full_preview"].as_str().unwrap().contains(&url));
            let save = execute(&mut b, &next);
            assert_eq!(save["params"]["sourceDirectory"], dir);
            result["state"] = json!("completed");
            result["filename"] = json!(format!("report (1).{ext}"));
            result["dispatched"] = json!("browser_download");
            if mode == "save_dir" {
                result["sourceDirectory"] = json!("wrong");
            }
            if mode == "changed_extension" {
                result["filename"] = json!("report (1).html");
            }
            assert!(b.handle(1, &scroll_receipt(&save, result)).is_empty());
            let ack = rx.try_recv().unwrap();
            if mode == "ok" {
                let response = ack.unwrap();
                assert_eq!(response["dispatched"], true);
                assert_eq!(response["data"]["dispatched"], "browser_download");
                assert_eq!(response["data"]["filename"], format!("report (1).{ext}"));
                assert!(response["data"].get("sourceDirectory").is_none());
            } else {
                assert!(ack.is_err());
            }
        }
    }
}

#[test]
fn download_requires_two_distinct_decisions_and_exact_matching_completion() {
    for mode in [
        "deny",
        "navigate",
        "tamper",
        "missing_dispatch",
        "root_state_conflict",
        "root_bytes_conflict",
        "root_filename_conflict",
        "root_ticket_conflict",
        "enclosing_outcome_unknown",
        "enclosing_dispatched_false",
        "enclosing_state_interrupted",
        "ok",
    ] {
        let mut b = page();
        let (q, rx) = prepare(&mut b, "page", "browser_download", args());
        let call = execute(&mut b, &q);
        assert_eq!(call["params"], args());
        let ticket = Uuid::new_v4().to_string();
        let mut data = json!({"tabId":8,"filename":"report.txt","bytes":100,"ticket":ticket});
        let next = reply(&mut b, 1, receipt(&call, data.clone()));
        assert_ne!(next["confirmation_id"], q["confirmation_id"]);
        assert!(next["full_preview"].as_str().unwrap().contains("100 字节"));
        assert!(b.handle(1, &approve(&q)).is_empty());
        assert!(b.handle(2, &approve(&next)).is_empty());
        if mode == "deny" {
            let mut denial = approve(&next);
            denial["approved"] = json!(false);
            assert_eq!(reply(&mut b, 1, denial)["approved"], false);
            assert_eq!(rx.try_recv().unwrap().unwrap()["error_code"], "user_denied");
        } else if mode == "navigate" {
            b.handle(1, &json!({"type":"tab.navigated","tabId":8}));
            assert!(b.handle(1, &approve(&next)).is_empty());
            assert!(rx.try_recv().unwrap().is_err());
        } else {
            let publish = execute(&mut b, &next);
            assert_eq!(publish["params"]["native_download"], ticket);
            data["state"] = json!("completed");
            if mode == "tamper" {
                data["bytes"] = json!(101);
            }
            let mut wire = if mode == "missing_dispatch" {
                receipt(&publish, data)
            } else {
                data["dispatched"] = json!("browser_download");
                scroll_receipt(&publish, data)
            };
            match mode {
                "root_state_conflict" => wire["result"]["state"] = json!("interrupted"),
                "root_bytes_conflict" => wire["result"]["bytes"] = json!(999),
                "root_filename_conflict" => wire["result"]["filename"] = json!("other.txt"),
                "root_ticket_conflict" => {
                    wire["result"]["ticket"] = json!(Uuid::new_v4().to_string())
                }
                "enclosing_outcome_unknown" => wire["outcome_unknown"] = json!(true),
                "enclosing_dispatched_false" => wire["dispatched"] = json!(false),
                "enclosing_state_interrupted" => wire["state"] = json!("interrupted"),
                _ => {}
            }
            assert!(b.handle(1, &wire).is_empty());
            let result = rx.try_recv().unwrap();
            if mode == "ok" {
                let ok_val = result.unwrap();
                assert_eq!(ok_val["dispatched"], true);
                assert_eq!(ok_val["data"]["dispatched"], "browser_download");
                assert!(!ok_val.to_string().contains(&ticket));
                let (confirm, query) = prepare(&mut b, "page", "downloads_find", find());
                let lookup = execute(&mut b, &confirm);
                assert_eq!(lookup["params"]["saved_download"], ticket);
                b.handle(
                    1,
                    &receipt(&lookup, json!({"tabId":8,"ticket":ticket,"exists":false})),
                );
                assert_eq!(query.try_recv().unwrap().unwrap()["data"]["count"], 0);
            } else {
                assert!(
                    result.is_err(),
                    "mode={mode} MUST fail closed without recording tab.saved"
                );
            }
        }
        assert!(b.dispatch(1, "page", "downloads_find", find()).is_err());
    }
}
