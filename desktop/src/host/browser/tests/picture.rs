use super::*;

fn setup() -> Browser {
    let mut b = fixture();
    let (q, rx) = prepare(&mut b, "pic", "list_tabs", json!({}));
    let c = execute(&mut b, &q);
    let mut rows = vec![];
    for (i, (prefix, active, review)) in [
        ("https://ex.test", true, true),
        ("http://ex.test", true, true),
        ("https://ex.test", false, true),
        ("https://ex.test", true, false),
        ("https://ex.test/?secret", true, true),
    ]
    .into_iter()
    .enumerate()
    {
        rows.push(json!({"id":i+1,"url":prefix,"navigation_key":"a".repeat(64),"active":active,"picture_review":review}));
    }
    assert!(b.handle(1, &receipt(&c, json!(rows))).is_empty());
    let listed = rx.try_recv().unwrap().unwrap().to_string();
    assert!(!listed.contains("secret") && !listed.contains("navigation_key"));
    b
}

fn args() -> Value {
    json!({"tabId":1,"__receiver":["frame","http://127.0.0.1:8000/v1"]})
}
fn challenge(b: &mut Browser) -> (Value, Value, ResultRx) {
    let (q, rx) = prepare(b, "pic", "screenshot", args());
    let call = execute(b, &q);
    assert_eq!(call["params"], json!({"tabId":1}));
    let mut image = Vec::new();
    use image::ImageEncoder;
    image::codecs::png::PngEncoder::new(&mut image)
        .write_image(&[0; 12], 2, 2, image::ExtendedColorType::Rgb8)
        .unwrap();
    let sha256 = hex::encode(ring::digest::digest(&ring::digest::SHA256, &image));
    use base64::Engine;
    let png = base64::engine::general_purpose::STANDARD.encode(image);
    let ticket = Uuid::new_v4().to_string();
    let again = reply(
        b,
        1,
        receipt(
            &call,
            json!({"tabId":1,"width":2,"height":2,"ticket":ticket,"sha256":sha256}),
        ),
    );
    assert_eq!(again["type"], "security.confirmation.request");
    assert_eq!(again["require_image_review"], true);
    assert_eq!(again["native_preview"], ticket);
    assert_ne!(again["confirmation_id"], q["confirmation_id"]);
    assert!(again["full_preview"].as_str().unwrap().contains("frame"));
    assert!(!again.to_string().contains(&png));
    assert!(rx.try_recv().is_err());
    (again, json!({"tabId":1,"ticket":ticket,"png":png}), rx)
}

#[test]
fn rejects_inactive_insecure_legacy_or_unlisted_tabs_and_unapproved_parameters() {
    let mut b = setup();
    for tab in 2..=6 {
        let mut data = args();
        data["tabId"] = json!(tab);
        assert!(b.dispatch(1, "pic", "screenshot", data).is_err());
    }
    for extra in [
        json!({"selector":"div"}),
        json!({"prompt":"x\ny"}),
        json!({"native_preview":"ticket"}),
        json!({"__receiver":["frame","https://ex.test/v1"]}),
    ] {
        let mut data = args();
        data.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(b.dispatch(1, "pic", "screenshot", data).is_err());
    }
    for selector in [
        "*",
        "img[href]",
        "img:nth-child(1)",
        "img,button",
        "img.secret#two",
        "script",
        "img#",
    ] {
        let mut data = args();
        data["selector"] = json!(selector);
        assert!(b.dispatch(1, "pic", "analyze_image", data).is_err());
    }
    assert!(b.dispatch(1, "pic", "analyze_image_fetch", args()).is_err());
    let mut data = args();
    data["selector"] = json!("img.chart");
    let (req, _rx) = prepare(&mut b, "pic", "analyze_image", data);
    assert!(req["full_preview"].as_str().unwrap().contains("img.chart"));
    assert_eq!(
        execute(&mut b, &req)["params"],
        json!({"tabId":1,"selector":"img.chart"})
    );
}

#[test]
fn proof_needs_separate_same_peer_review_and_never_survives_navigation() {
    for mode in ["revoke", "unread", "deny", "mismatch", "altered", "ok"] {
        let mut b = setup();
        let (q, mut img, rx) = challenge(&mut b);
        let mut approval = approve(&q);
        approval["image_reviewed"] = json!(mode != "unread");
        assert!(b.handle(2, &approval).is_empty());
        if mode == "revoke" {
            let expired = reply(&mut b, 1, json!({"type":"tab.navigated","tabId":1}));
            assert_eq!(expired["type"], "security.confirmation.expired");
            assert!(b.handle(1, &approval).is_empty());
            assert!(rx.try_recv().unwrap().is_err());
            continue;
        }
        if mode == "deny" || mode == "unread" {
            approval["approved"] = json!(mode != "deny");
            assert_eq!(reply(&mut b, 1, approval)["approved"], false);
            let result = rx.try_recv().unwrap();
            if mode == "deny" {
                assert_eq!(result.unwrap()["error_code"], "user_denied");
            } else {
                assert!(result.is_err());
            }
            continue;
        }
        let release = reply(&mut b, 1, approval.clone());
        assert_eq!(release["params"]["native_preview"], img["ticket"]);
        assert!(b.handle(1, &approval).is_empty());
        if mode == "mismatch" {
            img["ticket"] = json!(Uuid::new_v4().to_string())
        }
        if mode == "altered" {
            img["png"] = json!("AA==")
        }
        assert!(b.handle(1, &receipt(&release, img.clone())).is_empty());
        let result = rx.try_recv().unwrap();
        if mode == "ok" {
            let r = result.unwrap();
            assert_eq!(r["reviewed_png"], img["png"]);
            assert!(!r["data"].to_string().contains("ticket"));
        } else {
            assert!(result.is_err());
        }
    }
}
