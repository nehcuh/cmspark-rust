use super::*;
use crate::inference::tests::serve_on;
use std::net::TcpListener;

fn review(db: &Store, id: u64, path: &Path, target: &Model) -> MinutesSource {
    let mut source = MinutesSource::read(path).unwrap();
    source.context = db.minutes_context(id).unwrap();
    source.review_draft(db, id, target).unwrap();
    source
}

fn respond(listener: &TcpListener, section: usize, valid: bool) -> std::thread::JoinHandle<()> {
    serve_on(listener.try_clone().unwrap(), move |socket,_,body|{
        let wire:Value=serde_json::from_slice(&body).unwrap();
        let data:Value=serde_json::from_str(wire["messages"][1]["content"].as_str().unwrap()).unwrap();
        let row=&data["transcript"][0];
        let label=format!("核对第{section}项");
        assert_eq!(row["line"],1);
        assert!(row["text"].as_str().unwrap().ends_with(&label));
        let notes=json!({"extra":"不要保存这项","items":[{
            "point":format!("第{section}项结论"),"line":1,"section":1,
            "quote":if valid {&label} else {"不存在的句子"}
        }]});
        let delta=json!({"choices":[{"delta":{"content":notes.to_string()}}]});
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {delta}\n\ndata: [DONE]\n\n").unwrap();
    }).1
}

fn save(f: &mut Fixture, section: usize) {
    let update = f.receive();
    assert!(matches!(&update,Update::MinutesSection{index,..} if *index==section-1));
    assert!(f.runtime.apply(&f.db, update).unwrap().is_none());
}

#[test]
fn minutes_failure_on_two_only_sends_two_and_three_after_restart_and_new_confirmation() {
    let mut f = Fixture::new();
    let transcript = f.transcript();
    let id = transcript.id;
    let path = f.path(&transcript);
    let text = (1..=3)
        .map(|n| format!("[00:00:00.000] 核对第{n}项\n").repeat(if n == 3 { 1 } else { 350 }))
        .collect::<String>();
    fs::write(&path, &text).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1/", listener.local_addr().unwrap());
    let target = || model(endpoint.clone());
    f.db.set_minutes_template("## 工作").unwrap();
    let first = review(&f.db, id, &path, &target());
    assert_eq!(first.count, 3);
    assert_eq!(first.checked(), 0);
    assert!(f.db.minutes_draft(id).unwrap().is_none());
    let server = respond(&listener, 1, true);
    f.start(Request::Minutes(id, target(), first));
    server.join().unwrap();
    let server = respond(&listener, 2, false);
    save(&mut f, 1);
    let failed = f.finish();
    assert!(!f.path(&failed).exists());
    assert_eq!(failed.state, "error");
    assert!(f.runtime.media_status.contains("第 2 段"));
    server.join().unwrap();
    assert_eq!(f.db.minutes_progress().unwrap()[&id], (failed.id, 1, 3));
    let (_, _, _, payload) = f.db.minutes_draft(id).unwrap().unwrap();
    assert!(
        payload.contains("第1项结论")
            && !payload.contains("不要保存")
            && !payload.contains("不存在")
    );
    let root = f._root.path().to_owned();
    drop(f.db);
    f.db = Store::open(&root).unwrap();
    f.runtime = Runtime::default();
    let source = review(&f.db, id, &path, &target());
    assert_eq!(source.checked(), 1);
    assert!(crate::ui::minutes::disclosure(id, &source).contains("第 2 至 3 段"));
    let mut changed = target();
    changed.name = "another".into();
    assert!(review(&f.db, id, &path, &changed).stale_draft());
    f.db.set_minutes_template("## 其它").unwrap();
    let changed_context = review(&f.db, id, &path, &target());
    assert!(changed_context.stale_draft());
    assert_eq!(changed_context.checked(), 0);
    assert!(
        f.runtime
            .submit(&f.db, &f.tx, Request::Minutes(id, target(), source))
            .is_err()
    );
    f.db.set_minutes_template("## 工作").unwrap();
    fs::write(&path, text.replace("第3项", "第4项")).unwrap();
    assert!(review(&f.db, id, &path, &target()).stale_draft());
    fs::write(&path, &text).unwrap();
    let retry = review(&f.db, id, &path, &target());
    assert_eq!(retry.checked(), 1);
    let server = respond(&listener, 2, true);
    let next = f.start(Request::Minutes(id, target(), retry));
    assert_ne!(failed.id, next);
    assert_eq!(f.db.minutes_progress().unwrap()[&id], (next, 1, 3));
    server.join().unwrap();
    let server = respond(&listener, 3, true);
    save(&mut f, 2);
    save(&mut f, 3);
    server.join().unwrap();
    assert_eq!(f.db.minutes_progress().unwrap()[&id], (next, 3, 3));
    let completed = f.finish();
    assert!(completed.saved());
    let output = fs::read_to_string(f.path(&completed)).unwrap();
    assert_eq!(output.matches("## 工作").count(), 1);
    for n in 1..=3 {
        assert_eq!(output.matches(&format!("第{n}项结论")).count(), 1);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    assert!(f.db.minutes_draft(id).unwrap().is_none());
}

#[test]
fn minutes_verified_but_unacknowledged_never_sends_the_next_section_after_stop() {
    let mut f = Fixture::new();
    let transcript = f.transcript();
    let id = transcript.id;
    let path = f.path(&transcript);
    fs::write(&path, "[00:00:00.000] 核对第1项\n".repeat(351)).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = model(format!("http://{}/v1/", listener.local_addr().unwrap()));
    let approved = review(&f.db, id, &path, &target);
    let server = respond(&listener, 1, true);
    let run = f.start(Request::Minutes(id, target, approved));
    let update = f.receive();
    server.join().unwrap();
    f.runtime.stop(run);
    assert!(f.runtime.apply(&f.db, update).unwrap().is_none());
    assert_eq!(f.finish().state, "stopped");
    assert_eq!(f.db.minutes_progress().unwrap()[&id], (run, 0, 2));
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
