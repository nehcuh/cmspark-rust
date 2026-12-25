use super::{Mode, Origin, Outcome, Page, Store, Value, Work, json};
use crate::tests::fixture;
use gpui_kit::{AppContext, TestAppContext, px, size, test::TestWindowExt};
use std::io::Write;
use std::time::Duration;

fn conversation(db: &mut Store, title: &str, answer: &str) -> Origin {
    db.select(0).unwrap();
    let run = db.begin(title, false).unwrap();
    db.delta(run.ticket, answer);
    db.finish(run.ticket, Ok(())).unwrap();
    Origin::Conversation(db.public_id(db.selected).unwrap())
}

fn comparison() -> Work {
    let mut db = Store::memory();
    let entry = conversation(&mut db, "核对进度", "需求冻结，周五交付。");
    Work {
        mode: Mode::Compare,
        name: "核对".into(),
        goal: "核实截止日".into(),
        materials: vec![db.material(entry).unwrap()],
        roles: vec![
            db.reviewed_expert("expert-project-manager").unwrap(),
            db.reviewed_expert("expert-qa").unwrap(),
        ],
        source_taints: crate::store::taints::TaintSet::singleton(
            crate::store::taints::TaintClass::PrivateLocal,
        ),
    }
}
#[test]
fn comparison_requires_quotes_and_isolates_roles() {
    let w = comparison();
    let mut outcome = Outcome::default();
    let invalid = [
        r#"{"items":[{"source":1,"quote":"虚构日期","text":"误报"}]}"#,
        r#"{"items":[{"source":2,"quote":"周五","text":"串材料"}]}"#,
        r#"{"items":[{"source":0,"quote":"周五","text":"错误编号"}]}"#,
        r#"{"items":[{"source":1,"quote":"周五","text":"有操作"}],"tools":["click"]}"#,
        r#"{"items":[]}"#,
    ];
    for raw in invalid {
        assert!(w.accept(&mut outcome, raw, Duration::ZERO).is_err());
        assert!(outcome.rows.is_empty());
    }
    for i in 0..4 {
        let (_, request) = w.request(&outcome.rows).unwrap();
        assert!(request.get("tools").is_none());
        if i == 1 || i == 2 {
            assert_eq!(request["role"]["name"], w.roles[i - 1]["name"]);
            assert!(
                !request
                    .to_string()
                    .contains(w.roles[2 - i]["instructions"].as_str().unwrap())
            );
        }
        if i < 3 {
            assert!(request.get("reports").is_none());
        } else {
            assert_eq!(request["reports"].as_array().unwrap().len(), 2);
            assert!(!request.to_string().contains("独立草稿0"));
        }
        let raw = json!({"items":[{"source":1,"quote":"周五","text":format!("独立草稿{i}")}]})
            .to_string();
        w.accept(&mut outcome, &raw, Duration::from_secs(1))
            .unwrap();
    }
    assert!(outcome.comparison().contains("3.0 秒"));
    assert!(w.request(&outcome.rows).is_err());
}

#[gpui_kit::test]
fn learn_selected_history_hold_out_an_example_then_save_and_reopen(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    let (base, server) = crate::inference::tests::serve(|socket, _, body| {
        let req: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(req["model"], "test-learner");
        assert!(req.get("tools").is_none());
        let text = req.to_string();
        assert!(
            text.contains("每周五组织复盘")
                && !text.contains("留样材料")
                && !text.contains("其他会话")
        );
        let proposal = json!({"name":"本周回顾","rules":[{"source":1,"quote":"每周五组织复盘","text":"按周汇总事项"}]});
        let reply = json!({"choices":[{"delta":{"content":proposal.to_string()}}]});
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {reply}\n\ndata: [DONE]\n\n").unwrap();
    });
    cx.simulate_window_resize(win, size(px(1100.), px(2100.)));
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.base.update(cx, |v, cx| v.set_value(base, w, cx));
            s.model
                .update(cx, |v, cx| v.set_value("test-learner", w, cx));
            s.settings(true, w, cx);
            if let Some(recv) = s.current_receiver()
                && let Some(db) = s.local.as_ref()
            {
                db.grant_receiver_category(
                    &recv,
                    crate::store::taints::DataCategory::LocalFilesDisclosure,
                )
                .unwrap();
            }
            let db = s.local.as_mut().unwrap();
            let first = conversation(db, "每周五组织复盘", "按模块分类");
            let second = conversation(db, "留样材料", "核对发版");
            let _other = conversation(db, "其他会话", "应当隔离");
            s.add_material(first, w, cx);
            s.add_material(second, w, cx);
        });
        w.render_frame(cx);
        w.click(("reserve", 1usize), cx);
        w.render_frame(cx);
        w.click("learn-assistant", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("确认发送");
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        let s = app.read(cx);
        assert_eq!(
            s.delivery_editor.name.read(cx).value().as_ref(),
            "本周回顾",
            "{}",
            s.notice
        );
        assert_eq!(
            s.delivery_editor.instructions.read(cx).value().as_ref(),
            "按周汇总事项"
        );
        assert!(s.local.as_ref().unwrap().methods().unwrap().is_empty());
        w.render_frame(cx);
        w.click("save-assistant", cx);
        w.render_frame(cx);
        let id = {
            let s = app.read(cx);
            assert!(s.page == Page::Tasks);
            let id = s.studio.plans.active.as_ref().unwrap().id;
            let db = s.local.as_ref().unwrap();
            let m = db.delivery_method(id).unwrap().unwrap();
            let data = db.resolve_method(&m).unwrap();
            assert_eq!(data.len(), 1);
            assert!(data[0].text.contains("留样材料"));
            assert!(db.schedules().unwrap().is_empty());
            id
        };
        app.update(cx, |s, cx| s.page(Page::Library, w, cx));
        w.render_frame(cx);
        w.click(("open-assistant", id as usize), cx);
        assert!(app.read(cx).page == Page::Tasks);
        assert_eq!(app.read(cx).studio.plans.active.as_ref().unwrap().id, id);
    })
    .unwrap();
    server.join().unwrap();
}

#[gpui_kit::test]
fn leaving_or_changing_input_revokes_pending_requests(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, true);
    let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    socket.set_nonblocking(true).unwrap();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.base.update(cx, |v, cx| {
                v.set_value(format!("http://{}/v1", socket.local_addr().unwrap()), w, cx)
            });
            s.model
                .update(cx, |v, cx| v.set_value("test-learner", w, cx));
            s.settings(true, w, cx);
            if let Some(recv) = s.current_receiver()
                && let Some(db) = s.local.as_ref()
            {
                db.grant_receiver_category(
                    &recv,
                    crate::store::taints::DataCategory::LocalFilesDisclosure,
                )
                .unwrap();
            }
            let db = s.local.as_mut().unwrap();
            let id = conversation(db, "整理", "按时间复盘");
            s.add_material(id, w, cx);
            s.try_assistant(Mode::Learn, w, cx);
            s.page(Page::Tasks, w, cx);
            s.page(Page::Library, w, cx)
        });
        w.render_frame(cx);
        assert!(w.find("tab-assistants").visible());
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认发送");
    cx.run_until_parked();
    assert!(socket.accept().is_err());
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.try_assistant(Mode::Learn, w, cx);
            s.delivery_editor.set_method("新方法", "本地改动", w, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认发送");
    cx.run_until_parked();
    assert!(socket.accept().is_err());
}

#[gpui_kit::test]
fn team_trial_is_bounded_isolated_and_saved_only_after_adoption(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for stage in 0..4 {
            crate::inference::tests::serve_on(listener.try_clone().unwrap(),move|socket,_,body|{
                let req: Value=serde_json::from_slice(&body).unwrap();
                assert!(req.get("tools").is_none());
                let data:Value=serde_json::from_str(req["messages"][1]["content"].as_str().unwrap()).unwrap();
                assert_eq!(stage==3,data.get("reports").is_some());
                assert_eq!(matches!(stage,1|2),data.get("role").is_some());
                assert_eq!(data["materials"].as_array().unwrap().len(),1);
                if stage==3 {
                    assert_eq!(data["reports"][0][0]["text"],"核对 1");
                    assert_eq!(data["reports"][1][0]["text"],"核对 2");
                }
                let event=json!({"items":[{"source":1,"quote":"周五交付","text":format!("核对 {stage}")}]});
                let chunk=json!({"choices":[{"delta":{"content":event.to_string()}}]});
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n").unwrap();
            }).1.join().unwrap();
        }
    });
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.base.update(cx, |v, cx| v.set_value(base, w, cx));
            s.model.update(cx, |v, cx| v.set_value("compare", w, cx));
            s.settings(true, w, cx);
            if let Some(recv) = s.current_receiver()
                && let Some(db) = s.local.as_ref()
            {
                db.grant_receiver_category(
                    &recv,
                    crate::store::taints::DataCategory::LocalFilesDisclosure,
                )
                .unwrap();
            }
            let origin = conversation(s.local.as_mut().unwrap(), "本周进度", "周五交付");
            s.add_material(origin, w, cx);
            s.delivery_editor.set_method("周报", "核对进度", w, cx);
            s.delivery_editor.team = vec!["expert-project-manager".into(), "expert-qa".into()];
            s.try_assistant(Mode::Compare, w, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认发送");
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let d = &mut s.delivery_editor;
            assert!(d.stop.is_none());
            assert!(d.outcome.is_some(), "{}", s.notice);
            assert_eq!(d.outcome.as_ref().unwrap().1.rows.len(), 4);
            assert!(!d.current_team(cx));
            d.team_adopted = true;
            assert!(d.current_team(cx));
            s.save_assistant(w, cx);
            let db = s.local.as_ref().unwrap();
            let id = s.studio.plans.active.as_ref().unwrap().id;
            let m = db.delivery_method(id).unwrap().unwrap();
            assert_eq!(m.reviewers, ["expert-project-manager", "expert-qa"]);
            assert!(db.schedules().unwrap().is_empty());
            s.reuse_assistant(id, false, w, cx);
            assert_eq!(s.delivery_editor.team, m.reviewers);
            assert!(s.delivery_editor.inputs().is_empty());
            assert!(!s.delivery_editor.current_team(cx));
        })
    })
    .unwrap();
    server.join().unwrap();
}

#[gpui_kit::test]
fn follow_up_absent_draft_and_inbox_acknowledgement(cx: &mut TestAppContext) {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let make = |kind, parent, ext| {
        let j = if kind == super::Kind::Minutes {
            db.start_job_with_taints(
                kind,
                parent,
                ext,
                &crate::store::taints::TaintSet::singleton(
                    crate::store::taints::TaintClass::PrivateLocal,
                ),
            )
            .unwrap()
        } else {
            db.start_job(kind, parent, ext).unwrap()
        };
        if kind == super::Kind::Minutes {
            crate::store::speakers::synthetic_file(
                j.path(&db.meeting_dir().unwrap()).unwrap(),
                "行动项：周五交付",
            );
        }
        db.finish_job(j.id, "done", "已保存").unwrap();
        j.id
    };
    let audio = make(super::Kind::Import, None, "wav");
    let text = make(super::Kind::Transcribe, Some(audio), "txt");
    let note = make(super::Kind::Minutes, Some(text), "md");
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.local = Some(db);
            s.chosen = "local".into();
            s.reload_jobs(cx);
        });
        w.render_frame(cx);
        w.click("today-review", cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == Page::Tasks);
        w.click(("ack-delivery", note as usize), cx);
        w.render_frame(cx);
        assert!(app.read(cx).studio.inbox.is_empty());
        app.update(cx, |s, cx| {
            s.add_material(Origin::Meeting(note), w, cx);
        });
        w.render_frame(cx);
        w.click("discuss-material", cx);
        w.render_frame(cx);
        let s = app.read(cx);
        assert!(s.page == Page::Chat);
        assert!(s.input.read(cx).value().contains("行动项：周五交付"));
        assert_eq!(s.count(), 0);
        assert!(s.local.as_ref().unwrap().job(note).unwrap().saved());
    })
    .unwrap();
}
