use super::*;
use crate::store::speakers::Document;

fn saved(f: &mut Fixture) -> Arc<Document> {
    let source = f.transcript();
    let archive = f.db.archive_handle().unwrap();
    let stop = AtomicBool::new(false);
    let mut doc = archive.load(source.id, &stop).unwrap();
    doc.edit(1, "签名乙", "已改为周六交付", false).unwrap();
    let revision = archive.save(&doc, &stop).unwrap();
    Arc::new(archive.load(revision, &stop).unwrap())
}

fn translate() -> ReviewAction {
    ReviewAction::Translate {
        line: 1,
        language: 2,
    }
}
fn ask() -> ReviewAction {
    ReviewAction::Ask("哪天交付？".into())
}

fn start(
    f: &mut Fixture,
    doc: &Arc<Document>,
    action: ReviewAction,
    response: Value,
) -> (u64, std::thread::JoinHandle<()>) {
    let translating = matches!(action, ReviewAction::Translate { .. });
    let (base, handler) = serve(move |socket, headers, body| {
        assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(!headers.to_lowercase().contains("authorization:"));
        let data: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(data["model"], "loopback-fixture");
        assert!(data.get("tools").is_none());
        assert_eq!(data["messages"].as_array().unwrap().len(), 2);
        let payload: Value =
            serde_json::from_str(data["messages"][1]["content"].as_str().unwrap()).unwrap();
        if translating {
            assert_eq!(payload, json!({"text":"已改为周六交付","target":"English"}));
        } else {
            assert_eq!(
                payload,
                json!({"question":"哪天交付？","transcript":[
                    {"line":1,"speaker":"","text":"周一检查"},
                    {"line":2,"speaker":"签名乙","text":"已改为周六交付"}
                ]})
            );
        }
        let event = json!({"choices":[{"delta":{"content":response.to_string()}}]});
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {event}\n\ndata: [DONE]\n\n").unwrap();
    });
    let id = f.start(Request::Review(
        model(base),
        ReviewTask {
            doc: doc.clone(),
            action,
        },
    ));
    (id, handler)
}

#[test]
fn saved_revision_is_the_only_material_and_each_result_is_private_and_exportable() {
    let mut f = Fixture::new();
    let doc = saved(&mut f);
    let archive = f.db.archive_handle().unwrap();
    let stop = AtomicBool::new(false);
    for (kind, action, response, expected) in [
        (
            Kind::Translation,
            translate(),
            json!({"translation":"Deliver on Saturday."}),
            "Deliver on Saturday.",
        ),
        (
            Kind::MeetingAnswer,
            ask(),
            json!({"claims":[{"text":"周六","line":2,"quote":"周六交付"}]}),
            "「周六交付」",
        ),
        (
            Kind::MeetingAnswer,
            ask(),
            json!({"claims":[]}),
            "没有足够依据",
        ),
    ] {
        let (id, handler) = start(&mut f, &doc, action, response);
        let job = f.finish();
        assert!(job.saved(), "{}", f.runtime.media_status);
        handler.join().unwrap();
        assert_eq!(job.kind, kind);
        assert_eq!(job.id, id);
        assert_eq!(job.parent, Some(doc.job.id));
        assert!(!job.detail.contains("周六") && !job.detail.contains("交付"));
        let path = f.path(&job);
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        #[cfg(windows)]
        crate::store::migrate::verify_private(&File::open(&path).unwrap()).unwrap();
        let result = archive.load(id, &stop).unwrap();
        let notes = result.notes.as_str();
        assert!(notes.contains(expected));
        assert!(!notes.contains("周五"));
        if !expected.contains("足够") {
            assert!(notes.contains("[00:00:01.200–00:00:02.300]"));
        }
        assert!(result.related.iter().any(|j| j.id == doc.job.id));
        let export = f._root.path().join(format!("result-{id}.md"));
        archive.export(&result, &export, &stop).unwrap();
        assert_eq!(fs::read_to_string(export).unwrap(), notes);
        assert!(f.db.start_job(Kind::MeetingAnswer, Some(id), "md").is_err());
    }
    assert_eq!(
        fs::read_to_string(f.path(&f.db.job(doc.previous.unwrap()).unwrap())).unwrap(),
        TRANSCRIPT
    );
    assert!(
        fs::read_to_string(f.path(&doc.job))
            .unwrap()
            .contains("签名乙：已改为周六交付")
    );
}

#[test]
fn invented_or_misplaced_evidence_rejects_the_whole_response() {
    let mut f = Fixture::new();
    let doc = saved(&mut f);
    let good = json!({"text":"周六","line":2,"quote":"周六交付"});
    for bad in [
        json!({"text":"伪造","line":2,"quote":"周五交付"}),
        json!({"text":"错行","line":1,"quote":"周六交付"}),
        json!({"text":"署名","line":2,"quote":"签名乙"}),
        json!({"text":"时间","line":2,"quote":"00:00:01.200"}),
        json!({"text":"错行","line":0,"quote":"周一检查"}),
        json!({"text":"引文过短","line":1,"quote":"周"}),
        json!({"text":"伪造\n- 标记","line":2,"quote":"周六交付"}),
        json!({"text":"注入","line":2,"quote":"周六交付","command":"click"}),
    ] {
        let (_, handler) = start(&mut f, &doc, ask(), json!({"claims":[good,bad]}));
        let job = f.finish();
        assert_eq!(job.state, "error");
        assert!(!f.path(&job).exists());
        handler.join().unwrap();
    }
    for bad in [
        json!({"translation":""}),
        json!({"translation":"x","extra":"payload"}),
        json!({"translation":"a\nb"}),
    ] {
        let (_, handler) = start(&mut f, &doc, translate(), bad);
        let job = f.finish();
        assert_eq!(job.state, "error");
        assert!(!f.path(&job).exists());
        handler.join().unwrap();
    }
}

#[test]
fn no_send_on_changed_file_unsaved_rows_or_invalid_scope() {
    let mut f = Fixture::new();
    let doc = saved(&mut f);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = || model(format!("http://{}/v1", listener.local_addr().unwrap()));
    for action in [
        ReviewAction::Translate {
            line: 2,
            language: 2,
        },
        ReviewAction::Translate {
            line: 0,
            language: LANGUAGES.len(),
        },
        ReviewAction::Ask("  ".into()),
        ReviewAction::Ask("问".repeat(4001)),
    ] {
        assert!(
            f.runtime
                .submit(
                    &f.db,
                    &f.tx,
                    Request::Review(
                        endpoint(),
                        ReviewTask {
                            doc: doc.clone(),
                            action
                        }
                    )
                )
                .is_err()
        );
    }
    let mut dirty = doc.clone();
    Arc::make_mut(&mut dirty).rows[1].content = "未保存的草稿".into();
    f.start(Request::Review(
        endpoint(),
        ReviewTask {
            doc: dirty,
            action: translate(),
        },
    ));
    assert_eq!(f.finish().state, "error");
    fs::write(f.path(&doc.job), TRANSCRIPT).unwrap();
    f.start(Request::Review(
        endpoint(),
        ReviewTask { doc, action: ask() },
    ));
    assert_eq!(f.finish().state, "error");
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn cancellation_and_source_change_after_response_roll_back_staged_results() {
    for action in [
        "stop",
        "change-model",
        "replace-source",
        "delete-source",
        "revoke-job",
    ] {
        let mut f = Fixture::new();
        let doc = saved(&mut f);
        let (id, handler) = start(
            &mut f,
            &doc,
            translate(),
            json!({"translation":"Saturday."}),
        );
        let queued = f.receive();
        handler.join().unwrap();
        let job = f.db.job(id).unwrap();
        assert!(job.active() && !f.path(&job).exists());
        match action {
            "stop" => f.runtime.stop(id),
            "change-model" => f.runtime.stop_model_jobs(),
            #[cfg(unix)]
            "replace-source" => fs::write(f.path(&doc.job), "changed").unwrap(),
            #[cfg(unix)]
            "delete-source" => fs::remove_file(f.path(&doc.job)).unwrap(),
            #[cfg(windows)]
            "replace-source" | "delete-source" => {
                // The pending response holds the source without write or delete sharing.
                let path = f.path(&doc.job);
                let before = fs::read(&path).unwrap();
                let result = if action == "replace-source" {
                    fs::write(&path, "changed")
                } else {
                    fs::remove_file(&path)
                };
                assert!(result.is_err());
                assert_eq!(fs::read(&path).unwrap(), before);
                f.runtime.stop(id);
            }
            _ => assert!(f.db.finish_job(id, "stopped", "fixture").unwrap()),
        }
        let outcome = f.runtime.apply(&f.db, queued);
        if action == "revoke-job" {
            assert!(outcome.is_err());
        }
        let job = f.db.job(id).unwrap();
        assert_eq!(
            job.state,
            if cfg!(unix) && action.ends_with("source") {
                "error"
            } else {
                "stopped"
            }
        );
        assert!(!f.path(&job).exists());
        assert!(
            !fs::read_dir(f.db.meeting_dir().unwrap()).unwrap().any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".part"))
        );
    }
}

#[test]
fn stopping_pending_question_disconnects_before_reply() {
    let mut f = Fixture::new();
    let doc = saved(&mut f);
    let (sent, ready) = mpsc::channel();
    let (base, handler) = serve(move |socket, _, _| {
        sent.send(()).unwrap();
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    f.start(Request::Review(
        model(base),
        ReviewTask { doc, action: ask() },
    ));
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    f.runtime.stop_model_jobs();
    let stopped = f.finish();
    handler.join().unwrap();
    assert_eq!(stopped.state, "stopped");
    assert!(!f.path(&stopped).exists());
}
