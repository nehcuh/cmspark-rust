use super::super::{LANGUAGES, suggested_language, translation_message};
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use zeroize::Zeroizing;

fn request(bytes: &[u8]) -> Value {
    let body: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(body["model"], "image-translator");
    assert_eq!(body["messages"].as_array().unwrap().len(), 2);
    assert!(body.get("tools").is_none());
    assert!(!body.to_string().contains("data:image"));
    serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap()
}

fn respond(socket: &mut std::net::TcpStream, text: &str) {
    let frame = json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":"stop"}]});
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {frame}\n\n"
    )
    .unwrap();
}

#[test]
fn screenshot_credentials_and_images_never_reach_the_quick_model() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1/", listener.local_addr().unwrap());
    for mut payload in [
        json!({"text":"example sk-abcdefghijk"}),
        json!({"text":"visible configured-secret"}),
        json!({"text":"hello","image_base64":"forbidden"}),
    ] {
        payload["language"] = json!("简体中文");
        let model = crate::runtime::Model {
            name: "fixture".into(),
            endpoint: crate::inference::Endpoint::local(&base, "configured-secret").unwrap(),
            usage: false,
        };
        let err = crate::host::mini::execute(
            payload,
            "quick",
            Some(model),
            None,
            Arc::default(),
            Default::default(),
        )
        .unwrap_err();
        assert!(!err.contains("abcdefghijk") && !err.contains("configured-secret"));
    }
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn suggests_a_target_and_explains_untranslated_layout_results() {
    for (text, language) in [
        ("重要更新提示：请核对 SHA256 文件", "English"),
        ("Install updates before continuing.", "简体中文"),
        ("更新を確認してください", "简体中文"),
    ] {
        assert_eq!(LANGUAGES[suggested_language(text)], language);
    }
    for status in ["no_match", "unreadable", "mixed"] {
        assert!(translation_message(&json!({"translation":{"status":status}})).is_some());
    }
}

#[gpui_kit::test]
fn preview_and_stop_never_send_an_image_or_apply_stale_ocr(cx: &mut TestAppContext) {
    let (base, server) = crate::inference::tests::serve(|socket, _, bytes| {
        assert_eq!(
            request(&bytes),
            json!({"text":"Upgrade 42","target":"简体中文"})
        );
        respond(socket, "升级 42");
    });
    let png = crate::store::host_activity::MiniTodo::fixture(0, "")
        .png()
        .to_vec();
    let (window, tool) = open_translation(cx, base, png);
    window
        .update(cx, |_, w, cx| {
            assert!(tool.read(cx).quick);
            if tool.read(cx).stop.is_some() {
                w.click("mini-run", cx);
                w.render_frame(cx);
            }
            tool.update(cx, |s, cx| {
                assert!(s.stop.is_none());
                s.error.clear();
                s.recognized = Some(Zeroizing::new("Upgrade 42".into()));
                cx.notify();
            });
            w.render_frame(cx);
            w.click("mini-layout", cx);
            w.render_frame(cx);
            w.click("mini-quick", cx);
            w.render_frame(cx);
            assert!(tool.read(cx).quick && tool.read(cx).stop.is_none());
            assert!(tool.read(cx).output.is_empty());
            // A click queued for an older receiver cannot send to a new one.
            tool.update(cx, |s, cx| {
                let revision = s.target_revision;
                s.sync_target(cx);
                s.run_clicked("quick", revision, None, cx);
                cx.notify();
            });
            assert!(tool.read(cx).stop.is_none());
            w.render_frame(cx);
            w.click("mini-run", cx);
        })
        .unwrap();
    wait(cx, &tool);
    assert_eq!(tool.read_with(cx, |s, _| s.output.clone()), "升级 42");
    server.join().unwrap();
}

#[gpui_kit::test]
#[ignore = "set CMSPARK_TEST_TRANSLATION_PNG to a local text screenshot, uses real Vision and a loopback stub"]
fn vision_preview_to_text_only_request(cx: &mut TestAppContext) {
    let png = std::fs::read(std::env::var_os("CMSPARK_TEST_TRANSLATION_PNG").unwrap()).unwrap();
    let sent = Arc::new(AtomicBool::new(false));
    let flag = sent.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let (base, server) = crate::inference::tests::serve(move |socket, _, bytes| {
        flag.store(true, Ordering::Release);
        let payload = request(&bytes);
        let text = payload["text"].as_str().unwrap();
        eprintln!(
            "local stub request: {} bytes, target {}",
            bytes.len(),
            payload["target"]
        );
        let result = std::env::var("CMSPARK_TEST_TRANSLATION_REPLY")
            .unwrap_or_else(|_| format!("Example {text}"));
        respond(socket, &result);
        tx.send((payload, result)).unwrap();
    });
    let started = Instant::now();
    let (window, tool) = open_translation(cx, base, png);
    wait(cx, &tool);
    assert!(!sent.load(Ordering::Acquire));
    let (source, target) = tool.read_with(cx, |s, _| {
        (s.recognized.clone().unwrap(), LANGUAGES[s.destination])
    });
    assert!(!source.trim().is_empty());
    eprintln!(
        "open + local Vision preview: {:?}, {} chars, {} lines",
        started.elapsed(),
        source.chars().count(),
        source.lines().count()
    );
    let start = Instant::now();
    window
        .update(cx, |_, w, cx| {
            w.render_frame(cx);
            w.click("mini-run", cx);
        })
        .unwrap();
    wait(cx, &tool);
    server.join().unwrap();
    let (payload, expected) = rx.recv().unwrap();
    assert!(payload == json!({"target":target,"text":source.as_str()}));
    assert!(tool.read_with(cx, |s, _| s.output == expected));
    eprintln!(
        "click through loopback stub + validation: {:?}",
        start.elapsed()
    );
}
