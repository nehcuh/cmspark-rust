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
fn dependent_claims_use_the_selected_route_without_copying_other_answers() {
    let mut w = comparison();
    w.goal = "选哪种服务？按上述选择，截图一定会发到外面吗？".into();
    w.materials[0].text = "请配置本机服务。本机服务也可能向外转发图片。".into();
    let good = json!({"items":[
        {"question":1,"source":1,"quote":"请配置本机服务","text":"选择本机服务"},
        {"question":2,"source":1,"quote":"本机服务也可能向外转发图片","text":"可能向外转发图片，无法确定是否发生。"}
    ]});
    let mut out = Outcome::default();
    for n in 0..4 {
        let (_, data) = w.request(&out.rows).unwrap();
        if n == 0 || n == 3 {
            let check = data["check"].as_str().unwrap();
            assert!(check.contains("沿用第1问") && check.contains("指南只说明规则"));
            for wrong in ["实测范围：本机服务向外转发图片", "本机服务一定向外转发图片"]
            {
                let mut bad = good.clone();
                bad["items"][1]["text"] = json!(wrong);
                let error = w
                    .accept(&mut out, &bad.to_string(), Duration::ZERO)
                    .unwrap_err();
                assert!(error.contains("第 2 问"), "{error}");
                assert_eq!(out.rows.len(), n);
            }
        } else {
            assert!(data.get("check").is_none());
        }
        w.accept(&mut out, &good.to_string(), Duration::ZERO)
            .unwrap();
    }
    let (shown, draft) =
        super::inspect::details(&w, &out.rows[3], 2, "按上述选择，截图一定会发到外面吗？");
    assert!(shown.contains("选择本机服务") && shown.contains("第 1 问"));
    assert!(draft.contains("依赖第 1 问") && !draft.contains("选择本机服务"));
    let mut conflict = out.rows[3].items.clone();
    conflict[1].text = "远程服务会收到图片".into();
    let refs = [w.materials[0].text.as_str()];
    let questions = crate::store::delivery::answers::questions(&w.goal);
    let check =
        |items: &[_]| crate::store::delivery::answers::check_selection(items, &questions, &refs);
    assert!(check(&conflict).unwrap_err().contains("第 2 问"));
    let mut comparison = conflict.clone();
    comparison[1].text = "如果改用远程服务，远程服务会收到图片。".into();
    assert!(check(&comparison).is_ok());
    let focus = super::inspect::Focus::new(&w, &conflict, "");
    assert!(
        focus
            .flagged
            .iter()
            .any(|(n, msg)| *n == 2 && msg.contains("第1问"))
    );
}

#[test]
fn branch_assumptions_stay_out_of_the_merge_and_missing_events_remain_visible() {
    let mut w = comparison();
    w.materials[0].text = "试跑 08:12:04；正式执行 08:31:09，失败 3 件。".into();
    let mut out = Outcome::default();
    let response = |text: &str| {
        json!({"items":[{"source":1,"quote":"试跑 08:12:04","text":text}]}).to_string()
    };
    let good = response("试跑 08:12:04");
    let guess = response("资料未提及正式执行");
    for packet in [&good, &guess, &guess] {
        w.accept(&mut out, packet, Duration::ZERO).unwrap();
    }
    let (_, data) = w.request(&out.rows).unwrap();
    assert!(!data.to_string().contains("资料未提及正式执行"));
    assert_eq!(
        data["reports"][0][0],
        json!({"source":1,"quote":"试跑 08:12:04"})
    );
    assert_eq!(
        data["values"][0]["values"],
        json!(["08:12:04", "08:31:09", "3 件"])
    );
    for bad in [
        &guess,
        &response("试跑 08:31:09"),
        &response("试跑 08:12:05"),
        &response("失败 4 件"),
    ] {
        assert!(w.accept(&mut out, bad, Duration::ZERO).is_err());
        assert_eq!(out.rows.len(), 3);
    }
    w.accept(&mut out, &good, Duration::ZERO).unwrap();
    assert_eq!(out.rows[0].body, out.rows[3].body);
    assert!(out.rows[3].body.contains("正式执行 08:31:09，失败 3 件"));
    assert_eq!(out.rows[3].body.matches("正式执行").count(), 1);
}

#[test]
fn facts_stay_attached_to_their_event_and_do_not_span_redactions() {
    let mut w = comparison();
    w.materials[0].text = "发货 12 件；退回 2 件；REDACTED收货 9:00\n备注".into();
    let mut out = Outcome::default();
    let report =
        |text: &str| json!({"items":[{"source":1,"quote":"退回 2 件","text":text}]}).to_string();
    assert!(
        w.accept(&mut out, &report("退回 12 件"), Duration::ZERO)
            .is_err()
    );
    w.accept(&mut out, &report("退回2件"), Duration::ZERO)
        .unwrap();
    let body = &out.rows[0].body;
    assert!(body.contains("发货 12 件") && body.contains("收货 9:00"));
    assert!(!body.contains("REDACTED") && !body.contains("备注"));
}

#[test]
fn quantity_formatting_and_permission_negation_preserve_meaning() {
    let mut w = comparison();
    w.materials[0].text = "发货 1,200件。退回两件。授权不持续有效。".into();
    let accepts = |q: &str, t: &str| {
        let raw = json!({"items":[{"source":1,"quote":q,"text":t}]}).to_string();
        w.accept(&mut Outcome::default(), &raw, Duration::ZERO)
            .is_ok()
    };
    assert!(accepts("发货 1,200件", "发货1200件"));
    assert!(!accepts("发货 1,200件", "发货200件"));
    assert!(!accepts("200件", "发货200件"));
    assert!(accepts("退回两件", "退回2件"));
    assert!(!accepts("退回两件", "退回三件"));
    assert!(!accepts("授权不持续有效", "授权持续有效"));
}

#[test]
fn record_labels_cannot_be_borrowed_from_other_sources_or_events() {
    use crate::store::delivery::evidence::Item;
    let sources = [
        "回放中替换原件，旧审批失效。",
        "x7 保持材料不变。x8 替换原件。x70 另行复核。X7 另一个任务。",
    ];
    let check = |source, quote: &str, text: &str| {
        super::handoff::check(
            &[Item {
                question: None,
                source,
                quote: quote.into(),
                text: text.into(),
            }],
            &sources,
        )
    };
    assert!(
        check(1, "替换原件", "x7 替换原件")
            .unwrap_err()
            .contains("x7")
    );
    assert!(check(2, "替换原件", "x7 替换原件").is_err());
    assert!(check(2, "x70 另行复核", "x7 另行复核").is_err());
    assert!(check(2, "X7 另一个任务", "x7 另一个任务").is_err());
    assert!(check(2, "保持材料不变", "x7 保持材料不变").is_ok());
    assert!(check(1, "替换原件", "回放时替换原件").is_ok());
    assert!(check(2, "x8 替换原件", "x8 替换原件").is_ok());
}

#[test]
fn a_short_quote_cannot_hide_negation_or_borrow_an_unrelated_count() {
    let mut w = comparison();
    w.materials[0].text = "发货 12 件；退回 2 件。结算未通过。".into();
    let report =
        |q: &str, text: &str| json!({"items":[{"source":1,"quote":q,"text":text}]}).to_string();
    let mut out = Outcome::default();
    for bad in [
        report("退回", "退回 12 件"),
        report("通过", "结算通过"),
        report("结算", "结算通过"),
    ] {
        assert!(w.accept(&mut out, &bad, Duration::ZERO).is_err());
    }
    w.accept(&mut out, &report("退回", "退回 2 件"), Duration::ZERO)
        .unwrap();
    assert!(
        w.accept(&mut out, &report("通过", "结算通过"), Duration::ZERO)
            .is_err()
    );
    w.accept(
        &mut out,
        &report("结算未通过", "结算未通过"),
        Duration::ZERO,
    )
    .unwrap();
}

#[test]
fn opposite_results_with_explicit_context_and_repeated_quantities_remain_distinct() {
    let mut w = comparison();
    w.materials[0].text = "昨日，结算失败。今日，结算通过。发货 2 件；退回 2 件。".into();
    let mut out = Outcome::default();
    let items = ["昨日，结算失败", "今日，结算通过", "发货 2 件"]
        .map(|s| json!({"source":1,"quote":s,"text":s}));
    let report = json!({"items":items});
    w.accept(&mut out, &report.to_string(), Duration::ZERO)
        .unwrap();
    assert!(out.rows[0].body.contains("退回 2 件"));
}

#[test]
fn contradictory_conclusions_stop_before_display_without_collapsing_scopes() {
    let mut w = comparison();
    w.materials[0].text = "授权会保留。结算通过。r1 退款失败。r2 退款通过。".into();
    let accepts = |q: &str, text: &str| {
        let raw = json!({"items":[{"source":1,"quote":q,"text":text}]}).to_string();
        w.accept(&mut Outcome::default(), &raw, Duration::ZERO)
            .is_ok()
    };
    assert!(!accepts("授权会保留", "授权会保留，授权仅本次有效"));
    assert!(!accepts("授权会保留", "授权仅本次有效"));
    assert!(accepts("授权会保留", "授权会保留，不等于只授权一次"));
    assert!(!accepts("结算通过", "结算失败"));
    assert!(!accepts("授权会保留", "结算通过；结算失败"));
    assert!(accepts("结算通过", "结算通过；退款失败"));
    assert!(accepts("授权会保留", "文件授权会保留，网页授权仅本次有效"));
    assert!(accepts("授权会保留", "授权仅限一次操作，授权会保留"));
    let raw = json!({"items":[{"source":1,"quote":"r1 退款失败","text":"r1 退款失败"},
                            {"source":1,"quote":"r2 退款通过","text":"r2 退款通过"}]})
    .to_string();
    w.accept(&mut Outcome::default(), &raw, Duration::ZERO)
        .unwrap();
}

#[test]
fn versions_must_agree_with_the_quoted_evidence_in_the_same_excerpt() {
    let mut work = comparison();
    work.materials[0].text = "r12 结算通过\nr13 结算失败\nv1.2-v1.3 退款通过".into();
    let accepts = |q: &str, text: &str| {
        let response = json!({"items":[{"source":1,"quote":q,"text":text}]}).to_string();
        work.accept(&mut Outcome::default(), &response, Duration::ZERO)
            .is_ok()
    };
    assert!(!accepts("r12 结算通过", "r13 结算通过"));
    assert!(!accepts("结算通过", "R13 结算通过"));
    assert!(!accepts("r12 结算通过", "r12-r13 结算通过"));
    assert!(!accepts("结算通过", "r14-r15 结算通过"));
    assert!(!accepts("v1.2-v1.3 退款通过", "v1.2-v1.4 退款通过"));
    assert!(accepts("r13 结算失败", "R13 结算失败"));
    assert!(accepts("退款通过", "v1.2-v1.3 退款通过"));
    assert!(accepts("结算通过", "r12 结算通过"));
    assert!(accepts("结算通过", "该记录结算通过"));
}

#[test]
fn merge_rechecks_actual_sources_and_rejects_versions_from_another_excerpt() {
    let mut work = comparison();
    work.materials[0].text = "r12 结算通过，未测退款".into();
    let mut previous = Outcome::default();
    let response = |v: &str| {
        json!({"items":[{"source":1,"quote":"结算通过","text":format!("{v} 的结算通过")}]})
            .to_string()
    };
    for _ in 0..3 {
        work.accept(&mut previous, &response("r12"), Duration::ZERO)
            .unwrap();
    }
    let (_, packet) = work.request(&previous.rows).unwrap();
    assert_eq!(packet["materials"][0]["text"], "r12 结算通过，未测退款");
    assert!(packet["check"].as_str().unwrap().contains("逐项回查原件"));
    assert_eq!(
        packet["materials"][0]["excerpt_id"].as_str().unwrap().len(),
        12
    );
    assert!(
        work.accept(&mut previous, &response("r1"), Duration::ZERO)
            .is_err()
    );
    assert_eq!(previous.rows.len(), 3);
    previous.rows[2].items[0].quote = "退款通过".into();
    assert!(work.request(&previous.rows).is_err());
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
    assert!(outcome.comparison().contains("请求次数不同，结果仅供参考"));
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
        // The held-out excerpt must never become the future input. Opt in to
        // the other excerpt separately, before deriving the method.
        assert!(w.find(("future-input", 0usize)).visible());
        w.click(("future-input", 0usize), cx);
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
        // Changing A to trial-only after learning must not silently retain
        // learned rules derived from A. Returning restores the full draft.
        w.click(("reserve", 0usize), cx);
        w.render_frame(cx);
        let copy = &app.read(cx).delivery_editor;
        assert!(copy.instructions.read(cx).value().is_empty());
        assert!(copy.future_inputs().is_empty());
        assert_eq!(copy.trial_inputs().len(), 2);
        w.click("restore-assistant-draft", cx);
        w.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .delivery_editor
                .instructions
                .read(cx)
                .value()
                .as_ref(),
            "按周汇总事项"
        );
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
            assert!(data[0].text.contains("每周五组织复盘"));
            assert!(!data[0].text.contains("留样材料"));
            assert!(db.schedules().unwrap().is_empty());
            id
        };
        app.update(cx, |s, cx| s.page(Page::Library, w, cx));
        w.render_frame(cx);
        w.click(("open-assistant", id as usize), cx);
        assert!(app.read(cx).page == Page::Tasks);
        assert_eq!(app.read(cx).studio.plans.active.as_ref().unwrap().id, id);
        w.render_frame(cx);
        w.click("preview-sources", cx);
        let s = app.read(cx);
        let (_, preview) = s.delivery_editor.preview.as_ref().unwrap();
        assert_eq!(preview.len(), 1);
        assert!(preview[0].text.contains("每周五组织复盘"));
        let db = s.local.as_ref().unwrap();
        let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
        let payload = db.delivery_batch(id, batch).unwrap().0;
        assert!(payload.contains("每周五组织复盘"));
        assert!(!payload.contains("留样材料") && !payload.contains("其他会话"));
    })
    .unwrap();
    server.join().unwrap();
}

#[gpui_kit::test]
fn reserving_material_does_not_silently_choose_another_input(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, size(px(1100.), px(2100.)));
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let a = conversation(db, "用于归纳", "每周例会");
            let b = conversation(db, "仅供试跑", "留样原文");
            s.add_material(a, w, cx);
            s.add_material(b, w, cx);
            s.delivery_editor.set_method("周报", "核对事项", w, cx);
        });
        w.render_frame(cx);
        w.click(("reserve", 1usize), cx);
        w.render_frame(cx);
        w.click("save-assistant", cx);
        let s = app.read(cx);
        let db = s.local.as_ref().unwrap();
        let id = s.studio.plans.active.as_ref().unwrap().id;
        let method = db.delivery_method(id).unwrap().unwrap();
        assert!(method.links.is_empty(), "保存方法时没有选择以后运行的材料");
        let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
        let payload = db.delivery_batch(id, batch).unwrap().0;
        assert!(!payload.contains("用于归纳") && !payload.contains("留样原文"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_assistants_preserves_unsaved_input_on_return_and_load_failure(
    cx: &mut TestAppContext,
) {
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, size(px(1100.), px(2100.)));
    cx.update_window(win, |_, w, cx| {
        let id = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let draft = conversation(db, "正在编辑", "保留这份摘录");
            let old = conversation(db, "旧助手", "将要归档的材料");
            let saved = db
                .save_method(
                    "已保存",
                    "旧版方法",
                    &[db.material(old).unwrap()],
                    false,
                    &[],
                )
                .unwrap();
            db.archive(true).unwrap();
            s.add_material(draft, w, cx);
            s.delivery_editor
                .set_method("草稿", "尚未保存的方法", w, cx);
            saved
        });
        w.render_frame(cx);
        w.click(("future-input", 0usize), cx);
        w.render_frame(cx);
        w.click(("reuse-assistant", id as usize), cx);
        w.render_frame(cx);
        assert_eq!(
            app.read(cx).delivery_editor.name.read(cx).value().as_ref(),
            "已保存"
        );
        w.click("restore-assistant-draft", cx);
        w.render_frame(cx);
        let d = &app.read(cx).delivery_editor;
        assert_eq!(d.name.read(cx).value().as_ref(), "草稿");
        assert_eq!(d.future_inputs().len(), 1);
        w.click(("open-assistant", id as usize), cx);
        w.render_frame(cx);
        w.click("edit-assistant", cx);
        let s = app.read(cx);
        assert!(s.page == Page::Tasks);
        assert!(s.notice.contains("材料"));
        let d = &s.delivery_editor;
        assert_eq!(d.name.read(cx).value().as_ref(), "草稿");
        assert_eq!(d.instructions.read(cx).value().as_ref(), "尚未保存的方法");
        assert!(d.future_inputs()[0].text.contains("保留这份摘录"));
        assert_eq!(s.local.as_ref().unwrap().methods().unwrap().len(), 1);

        // Saving a separate copy also restores the draft, including its
        // future inputs. Neither copy inherits the other's input selection.
        app.update(cx, |s, cx| s.page(Page::Library, w, cx));
        w.render_frame(cx);
        w.click(("reuse-assistant", id as usize), cx);
        w.render_frame(cx);
        w.click("save-assistant", cx);
        let s = app.read(cx);
        assert!(s.page == Page::Tasks);
        let copy = s.studio.plans.active.as_ref().unwrap().id;
        assert_ne!(id, copy);
        let db = s.local.as_ref().unwrap();
        assert!(db.delivery_method(copy).unwrap().unwrap().links.is_empty());
        assert_eq!(db.methods().unwrap().len(), 2);
        let d = &s.delivery_editor;
        assert_eq!(d.name.read(cx).value().as_ref(), "草稿");
        assert!(d.future_inputs()[0].text.contains("保留这份摘录"));
        assert!(d.drafts.is_empty());
    })
    .unwrap();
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
            let db = s.local.as_mut().unwrap();
            let id = conversation(db, "整理", "按时间复盘");
            s.add_material(id, w, cx);
        });
    })
    .unwrap();
    for answer in ["取消", "确认授权"] {
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| s.try_assistant(Mode::Learn, w, cx));
        })
        .unwrap();
        cx.run_until_parked();
        assert!(app.read_with(cx, |s, _| s.host.research_prompt.is_some()));
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            assert!(s.page == Page::Library);
            assert_eq!(s.delivery_editor.materials.len(), 1);
            assert!(s.delivery_editor.stop.is_none());
            assert!(s.host.research_prompt.is_none());
            assert!(s.notice.contains(if answer == "取消" {
                "未授权"
            } else {
                "尚未发送"
            }));
        });
        assert!(socket.accept().is_err());
    }
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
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
    cx.simulate_window_resize(win, size(px(1120.), px(3000.)));
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        // A rejected summary must not force the user to pay for the three
        // valid responses again. The fifth request must contain both reports.
        for stage in 0..5 {
            crate::inference::tests::serve_on(listener.try_clone().unwrap(),move|socket,_,body|{
                let req: Value=serde_json::from_slice(&body).unwrap();
                assert!(req.get("tools").is_none());
                let data:Value=serde_json::from_str(req["messages"][1]["content"].as_str().unwrap()).unwrap();
                assert_eq!(stage>=3,data.get("reports").is_some());
                assert_eq!(matches!(stage,1|2),data.get("role").is_some());
                assert_eq!(data["materials"].as_array().unwrap().len(),1);
                if stage>=3 {
                    for report in data["reports"].as_array().unwrap() {
                        assert_eq!(report[0],json!({"source":1,"quote":"周五交付"}));
                    }
                }
                let quote = if stage==3 { "捏造引文" } else { "周五交付" };
                let event=json!({"items":[{"source":1,"quote":quote,"text":format!("核对 {stage}")}]});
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
        });
        w.render_frame(cx);
        w.click("team-open", cx);
        let packs = app.read(cx).local.as_ref().unwrap().packs().unwrap();
        for tag in ["expert-project-manager", "expert-qa"] {
            let i = packs.iter().position(|p| p["id"] == tag).unwrap();
            w.render_frame(cx);
            w.click(("choose-team", i), cx);
        }
        w.render_frame(cx);
        w.click("run-team", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认发送");
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let raw = s.local.as_ref().unwrap().delivery_stack().unwrap();
            assert_eq!(raw.len(), 1);
            assert!(!raw[0].contains("127.0.0.1"));
            assert!(!raw[0].contains("本周进度"));
            assert!(!raw[0].contains("捏造引文"));
            s.delivery_editor = super::Editor::new(w, cx);
            s.restore_delivery(w, cx);
            let d = &s.delivery_editor;
            assert!(d.stop.is_none());
            assert_eq!(d.partial.as_ref().unwrap().1.rows.len(), 3);
            // A duplicate "update excerpt" must not restart all four calls.
            s.add_material(d.materials[0].link.origin.clone(), w, cx);
            assert_eq!(s.delivery_editor.partial.as_ref().unwrap().1.rows.len(), 3);
        });
        w.render_frame(cx);
        assert!(w.find(("discuss-review", 0usize)).visible());
        assert!(w.try_find("blind-reveal").is_none());
        let resume = w.find("continue-team").bounds();
        let restart = w.find("run-team").bounds();
        assert!(resume.top() < restart.top() || resume.right() <= restart.left());
        w.click("continue-team", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("取消");
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("save-assistant", cx);
        w.render_frame(cx);
        w.click("open-comparison", cx);
        w.render_frame(cx);
        app.update(cx, |s, cx| {
            assert!(s.delivery_editor.comparison_copy);
            let target = s.delivery_editor.partial.as_ref().unwrap().2.clone();
            s.delivery_editor.partial.as_mut().unwrap().2 = "changed-model".into();
            s.run_assistant(Mode::Compare, true, w, cx);
            assert!(s.delivery_editor.stop.is_none());
            assert!(s.notice.contains("模型已变化"));
            s.delivery_editor.partial.as_mut().unwrap().2 = target;
        });
        w.render_frame(cx);
        w.click("continue-team", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认发送");
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert!(!app.read(cx).delivery_editor.current_team(cx));
        assert!(w.try_find("retain-team").is_none());
        assert!(w.try_find(("discuss-review", 0usize)).is_none());
        assert!(w.try_find(("reviewer-detail", 0usize)).is_none());
        assert!(w.find("blind-reveal").disabled().unwrap_or(false));
        assert!(w.find("blind-skip").visible());
        let before = app
            .read(cx)
            .delivery_editor
            .records(cx)
            .unwrap()
            .pop()
            .unwrap()
            .body;
        for (i, label) in ["更喜欢甲", "更喜欢乙", "相当", "都需返工"]
            .into_iter()
            .enumerate()
        {
            w.click(("blind-choice", i), cx);
            w.render_frame(cx);
            let d = &app.read(cx).delivery_editor;
            let review = d.outcome.as_ref().unwrap().1.blind.unwrap();
            assert!(review.summary().contains(label));
            assert!(!review.full());
            assert!(!d.current_team(cx));
            assert!(!w.find("blind-reveal").disabled().unwrap_or(false));
        }
        let reveal = w.find("blind-reveal").bounds();
        w.click("blind-reveal", cx);
        w.render_frame(cx);
        let d = &app.read(cx).delivery_editor;
        assert_eq!(before, d.records(cx).unwrap().pop().unwrap().body);
        assert!(!d.outcome.as_ref().unwrap().1.blind.unwrap().full());
        assert!(!d.current_team(cx));
        assert!(w.try_find("blind-reveal").is_none());
        assert!(w.try_find("retain-team").is_none());
        assert!(w.find("blind-feedback").visible());
        assert!(w.find("blind-feedback").bounds().top() <= reveal.bottom());
        w.click("blind-full", cx);
        w.render_frame(cx);
        assert!(w.try_find("blind-feedback").is_none());
        assert!(w.find(("discuss-review", 0usize)).visible());
        assert!(w.find("retain-team").bounds().top() < w.find("run-team").bounds().top());
        w.click("retain-team", cx);
        w.render_frame(cx);
        w.click("run-team", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("取消");
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        let d = &app.read(cx).delivery_editor;
        assert!(d.stop.is_none());
        assert!(d.current_team(cx));
        let rows = &d.outcome.as_ref().unwrap().1.rows;
        assert_eq!(rows.len(), 4);
        assert!(rows[3].body.contains("核对 4"));
        w.render_frame(cx);
        w.click("save-assistant", cx);
        app.update(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            let id = s.studio.plans.active.as_ref().unwrap().id;
            let m = db.delivery_method(id).unwrap().unwrap();
            assert_eq!(m.reviewers, ["expert-project-manager", "expert-qa"]);
            assert!(db.schedules().unwrap().is_empty());
            assert!(db.delivery_stack().unwrap().is_empty());
            assert!(db.has_comparison(id).unwrap());
            s.open_comparison(id, w, cx);
            assert_eq!(s.delivery_editor.outcome.as_ref().unwrap().1.rows.len(), 4);
            assert!(
                s.delivery_editor
                    .outcome
                    .as_ref()
                    .unwrap()
                    .1
                    .blind
                    .is_none()
            );
            assert!(!s.delivery_editor.current_team(cx));
            assert!(s.delivery_editor.comparison_copy);
            s.reuse_assistant(id, false, w, cx);
            assert_eq!(s.delivery_editor.team, m.reviewers);
            assert!(s.delivery_editor.trial_inputs().is_empty());
            assert!(!s.delivery_editor.current_team(cx));
        })
    })
    .unwrap();
    server.join().unwrap();
}

#[gpui_kit::test]
fn editor_typing_is_recovered_without_saving_an_assistant(cx: &mut TestAppContext) {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let (win, app) = crate::tests::fixture_with_store(cx, db, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Library, w, cx);
            s.library_tab = super::Tab::Assistants;
            s.delivery_editor.name.update(cx, |n, cx| n.focus(w, cx));
        });
        w.render_frame(cx);
        w.input("每周核对", cx);
        let instructions = app.read(cx).delivery_editor.instructions.clone();
        instructions.update(cx, |i, cx| i.focus(w, cx));
        w.render_frame(cx);
        w.input("检查本周起草内容", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            assert_eq!(s.local.as_ref().unwrap().delivery_stack().unwrap().len(), 1);
            s.delivery_editor = super::Editor::new(w, cx);
            s.restore_delivery(w, cx);
            assert_eq!(s.delivery_editor.name.read(cx).value().as_ref(), "每周核对");
            assert_eq!(
                s.delivery_editor.instructions.read(cx).value().as_ref(),
                "检查本周起草内容"
            );
            assert!(s.local.as_ref().unwrap().methods().unwrap().is_empty());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn changed_holdout_keeps_manual_edits_and_learning_origin_guard(cx: &mut TestAppContext) {
    use crate::store::taints::{TaintClass, TaintSet};
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let a = conversation(db, "归纳材料", "按周核对");
            let b = conversation(db, "试跑材料", "周五发布");
            s.add_material(a.clone(), w, cx);
            s.add_material(b.clone(), w, cx);
            let d = &mut s.delivery_editor;
            d.before_learning = Some(super::BeforeLearning {
                name: "归纳前".into(),
                goal: "原方法".into(),
                taints: 0,
                sources: vec![a.clone()],
            });
            d.instruction_taints = TaintSet::singleton(TaintClass::PrivateLocal);
            d.set_method("手改标题", "新增按模块核对", w, cx);
            d.trial_only.push(b);
            d.future.push(a.clone());
            s.delivery_checkpoint(cx);
            let db = s.local.as_mut().unwrap();
            let run = db.begin("补充修订", false).unwrap();
            db.delta(run.ticket, "改为周一");
            db.finish(run.ticket, Ok(())).unwrap();
            s.delivery_editor = super::Editor::new(w, cx);
            s.restore_delivery(w, cx);
            let d = &s.delivery_editor;
            assert_eq!(d.name.read(cx).value().as_ref(), "手改标题");
            assert_eq!(d.instructions.read(cx).value().as_ref(), "新增按模块核对");
            assert!(d.instruction_taints.contains(TaintClass::PrivateLocal));
            assert!(d.materials.is_empty() && d.trial_only.is_empty() && d.future.is_empty());
            assert!(d.learned_from(&a));
            s.add_material(a.clone(), w, cx);
            s.delivery_editor.toggle_trial_only(&a, w, cx);
            assert_eq!(
                s.delivery_editor.instructions.read(cx).value().as_ref(),
                "原方法"
            );
            assert!(s.delivery_editor.restore_draft());
            assert_eq!(
                s.delivery_editor.instructions.read(cx).value().as_ref(),
                "新增按模块核对"
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn deleted_source_warns_and_skips_only_its_draft_even_on_exit(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let source = conversation(db, "归纳来源", "旧引文");
            let id = db.save_method("副本", "核对清单", &[], false, &[]).unwrap();
            s.delivery_editor
                .set_method("独立原稿", "保留我的文字", w, cx);
            s.reuse_assistant(id, false, w, cx);
            s.add_material(source.clone(), w, cx);
            s.delivery_editor.before_learning = Some(super::BeforeLearning {
                name: "原名".into(),
                goal: "原方法".into(),
                taints: 0,
                sources: vec![source],
            });
            s.delivery_checkpoint(cx);
            s.local.as_mut().unwrap().delete().unwrap();
            let d = &mut s.delivery_editor;
            d.materials.clear();
            d.set_method("新标题", "修改后的旧引文", w, cx);
            s.delivery_checkpoint(cx);
            assert!(
                s.delivery_editor
                    .write_error
                    .as_ref()
                    .is_some_and(|note| note.contains("已删除") && note.contains("未保存"))
            );
            s.flush_delivery(cx).unwrap();
            s.save_assistant(w, cx);
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.methods().unwrap().len(), 1);
            let stack = db.delivery_stack().unwrap();
            assert_eq!(stack.len(), 1);
            assert!(stack[0].contains("独立原稿") && !stack[0].contains("旧引文"));
            s.delivery_editor = super::Editor::new(w, cx);
            s.restore_delivery(w, cx);
            assert_eq!(s.delivery_editor.name.read(cx).value().as_ref(), "独立原稿");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn editor_stack_reopens_with_holdout_and_clears_only_the_discarded_copy(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, size(px(1120.), px(2600.)));
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let a = conversation(db, "正式材料", "松柏每周三");
            let b = conversation(db, "试跑样本", "白桦每周五");
            let id = db.save_method("副本", "核对下周", &[], false, &[]).unwrap();
            s.add_material(a.clone(), w, cx);
            s.add_material(b.clone(), w, cx);
            let d = &mut s.delivery_editor;
            d.set_method("原稿", "核对进度", w, cx);
            d.future.push(a);
            d.trial_only.push(b);
            d.rolling = true;
            s.reuse_assistant(id, false, w, cx);
            assert_eq!(s.local.as_ref().unwrap().delivery_stack().unwrap().len(), 2);
            s.delivery_editor = super::Editor::new(w, cx);
            s.restore_delivery(w, cx);
            assert_eq!(s.delivery_editor.name.read(cx).value().as_ref(), "副本");
        });
        w.render_frame(cx);
        w.click("restore-assistant-draft", cx);
        app.update(cx, |s, cx| {
            assert_eq!(s.local.as_ref().unwrap().delivery_stack().unwrap().len(), 1);
            s.delivery_editor = super::Editor::new(w, cx);
            s.restore_delivery(w, cx);
            let d = &s.delivery_editor;
            assert_eq!(d.name.read(cx).value().as_ref(), "原稿");
            assert!(d.rolling && d.drafts.is_empty());
            assert!(d.future_inputs()[0].text.contains("松柏"));
            assert!(d.trial_inputs()[0].text.contains("白桦"));
            // Updating the holdout cannot silently substitute the future input.
            let db = s.local.as_mut().unwrap();
            let run = db.begin("补充修订", false).unwrap();
            db.delta(run.ticket, "改为每周一");
            db.finish(run.ticket, Ok(())).unwrap();
            s.delivery_editor = super::Editor::new(w, cx);
            s.restore_delivery(w, cx);
            let d = &s.delivery_editor;
            assert!(d.future_inputs().is_empty() && d.trial_inputs().is_empty());
            assert!(!d.rolling);
            assert!(d.restored.as_ref().unwrap().contains("重新选择用途"));
        });
        w.render_frame(cx);
        w.click("clear-assistant", cx);
        assert!(
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .delivery_stack()
                .unwrap()
                .is_empty()
        );
    })
    .unwrap();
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

#[test]
fn comparison_errors_identify_the_stage_and_the_retry_option() {
    let notice =
        super::work::Mode::Compare.failed_step(3, "已达模型长度上限，回复可能不完整".to_owned());
    assert!(notice.contains("小组汇总") && notice.contains("任务模型"));
    assert!(
        super::work::Mode::Compare
            .failed_step(1, "引文缺少对象".into())
            .contains("第一位专家 · 引文缺少对象")
    );
}

#[test]
fn final_answers_require_a_concrete_response_to_each_question() {
    let mut w = comparison();
    w.goal = "谁能领取？提交有什么前提？".into();
    w.materials[0].text = "值班人领取。只有复核通过才可提交。".into();
    let a = json!({"question":1,"source":1,"quote":"值班人领取","text":"值班人领取"});
    let b = json!({"question":2,"source":1,"quote":"可提交","text":"复核通过后才可提交"});
    let mut out = Outcome::default();
    let answer = |items: Vec<Value>| json!({"items":items}).to_string();
    assert_eq!(
        w.request(&[]).unwrap().1["questions"],
        json!(["谁能领取？", "提交有什么前提？"])
    );
    let prompt = w.request(&[]).unwrap().0;
    assert!(prompt.contains(r#""question":1"#) && prompt.contains(r#""question":2"#));
    let legacy = json!({"source":1,"quote":"可提交","text":"复核通过后才可提交"});
    let old = answer(vec![legacy.clone()]);
    assert!(w.accept(&mut out, &old, Duration::ZERO).is_err());
    let mut previous = Outcome::default();
    w.accept_row(&mut previous, &old, Duration::ZERO, true)
        .unwrap();
    assert!(previous.rows[0].body.contains("旧结果"));
    let good = answer(vec![b.clone(), a.clone()]);
    for raw in [&good, &old, &old] {
        w.accept(&mut out, raw, Duration::ZERO).unwrap();
    }
    assert!(
        w.accept(&mut out, &answer(vec![a.clone()]), Duration::ZERO)
            .unwrap_err()
            .contains("第 2 问")
    );
    for bad in [
        json!("提交有什么前提？"),
        json!("待核实"),
        json!("无条件提交"),
    ] {
        let mut second = b.clone();
        second["text"] = bad;
        assert!(
            w.accept(&mut out, &answer(vec![a.clone(), second]), Duration::ZERO)
                .is_err()
        );
        assert_eq!(out.rows.len(), 3);
    }
    w.accept(&mut out, &good, Duration::ZERO).unwrap();
    assert_eq!(out.rows[0].body, out.rows[3].body);
    assert!(
        out.rows[3].body.starts_with("第 1 问")
            && out.rows[3].body.contains("只有复核通过才可提交")
    );
    let (context, draft) = super::inspect::details(&w, &out.rows[3], 2, "提交有什么前提？");
    assert!(!context.contains("值班人") && !draft.contains("领取"));
    assert!(context.contains("复核通过") && draft.contains("原件条件 · “只有复核通过才可提交”"));
    w.materials[0].text.push_str("仅限当日可提交。");
    let (_, ambiguous) = super::inspect::details(&w, &out.rows[3], 2, "提交有什么前提？");
    assert!(ambiguous.contains("多个上下文") && !ambiguous.contains("仅限当日"));
}

#[test]
fn an_old_short_citation_is_kept_for_reading_only() {
    let mut w = comparison();
    w.materials[0].text = "请求 #7 已取消。".into();
    let old = json!({"items":[{"source":1,"quote":"已取消","text":"请求 #7 已取消"}]}).to_string();
    let mut out = Outcome::default();
    assert!(w.accept(&mut out, &old, Duration::ZERO).is_err());
    w.accept_row(&mut out, &old, Duration::ZERO, true).unwrap();
    assert!(out.archived && out.rows[0].body.contains("仅供查阅"));
}

#[test]
fn relabeling_the_same_quote_does_not_answer_a_different_request() {
    let mut w = comparison();
    w.materials[0].text = "请求 #1 已取消。请求 #2 未取消。".into();
    w.goal = "请求 #1 是否取消？请求 #2 是否取消？".into();
    let first = json!({"question":1,"source":1,"quote":"请求 #1 已取消","text":"请求 #1 已取消"});
    let mut second = first.clone();
    second["question"] = json!(2);
    let run = |s: Value| {
        w.accept(
            &mut Outcome::default(),
            &json!({"items":[first,s]}).to_string(),
            Duration::ZERO,
        )
    };
    assert!(run(second).unwrap_err().contains("第 2 问"));
    assert!(
        run(json!({"question":2,"source":1,"quote":"请求 #2 未取消","text":"请求 #2 未取消"}))
            .is_ok()
    );
}

#[test]
fn compact_merge_reuses_only_current_validated_literals_and_keeps_the_scope() {
    let mut w = comparison();
    w.goal = "谁领取？补做发了哪些请求？".into();
    w.materials[0].text = "甲负责领取。补做只发出一份请求。".into();
    let first = json!({"question":1,"source":1,"quote":"甲负责领取","text":"甲负责领取"});
    let second = json!({"question":2,"source":1,"quote":"一份请求","text":"补做发出一份请求"});
    let raw = json!({"items":[first,second]}).to_string();
    let mut out = Outcome::default();
    for _ in 0..3 {
        w.accept(&mut out, &raw, Duration::ZERO).unwrap()
    }
    let (policy, request) = w.request(&out.rows).unwrap();
    assert!(policy.contains("extract"));
    assert_eq!(request["reports"][0][1]["extract"], 2);
    assert_eq!(request["reports"][1], json!([]));
    assert_eq!(request["reports"][0][1].as_object().unwrap().len(), 3);
    for wrong in [
        json!({"question":2,"extract":0,"text":"已发送"}),
        json!({"question":2,"extract":3,"text":"已发送"}),
        json!({"question":2,"extract":2,"source":1,"quote":"甲负责领取","text":"已发送"}),
    ] {
        let attempted = json!({"items":[first,wrong]}).to_string();
        assert!(w.accept(&mut out, &attempted, Duration::ZERO).is_err());
        assert_eq!(out.rows.len(), 3);
    }
    let merge =
        json!({"items":[first,{"question":2,"extract":2,"text":"补做发出一份请求"}]}).to_string();
    assert!(
        w.accept(&mut Outcome::default(), &merge, Duration::ZERO)
            .is_err()
    );
    w.accept(&mut out, &merge, Duration::ZERO).unwrap();
    let row = &out.rows[3];
    assert_eq!(row.items[1].quote, "一份请求");
    assert_eq!(row.body, out.rows[0].body);
    assert_eq!(row.focus.flagged.len(), 1);
    assert_eq!(row.focus.flagged[0].0, 2);
    assert!(row.focus.flagged[0].1.contains("补做只发出一份请求"));
    assert!(!row.focus.flagged[0].1.contains("甲负责领取"));
    assert!(!row.focus.summary.contains("摘录 "));
    assert!(!row.focus.display(true).contains("甲负责领取"));
    let (_, draft) = super::inspect::details(&w, row, 2, "补做发了哪些请求？");
    assert!(draft.contains("补做只发出一份请求") && !draft.contains("甲负责领取"));
}

#[test]
fn wrong_operation_is_rejected_in_both_delivery_paths_and_old_work_is_read_only() {
    let mut w = comparison();
    w.goal = "更换模板时确认什么？谁领取？".into();
    w.materials[0].text =
        "保存本场并生成时核对接收模型和材料。更换模板前确认替换旧稿。甲负责领取。".into();
    let wrong=json!({"items":[{"source":1,"question":1,"quote":"接收模型和材料","text":"核对接收模型和材料"},{"source":1,"question":2,"quote":"甲负责领取","text":"甲负责领取"}]}).to_string();
    let mut out = Outcome::default();
    assert!(
        w.accept(&mut out, &wrong, Duration::ZERO)
            .unwrap_err()
            .contains("第 1 问")
    );
    let packet =
        json!({"instruction":w.goal,"materials":[{"text":w.materials[0].text}]}).to_string();
    assert!(
        crate::store::delivery::evidence::cited(&packet, &wrong)
            .unwrap_err()
            .contains("第 1 问")
    );
    w.accept_row(&mut out, &wrong, Duration::ZERO, true)
        .unwrap();
    assert!(out.archived);
    assert!(out.rows[0].focus.summary.is_empty());
}

#[test]
fn short_view_never_buries_access_restrictions_even_on_a_complete_literal() {
    let mut w = comparison();
    w.goal = "谁能下载？谁领取？".into();
    w.materials[0].text = "仅限管理员下载。甲负责领取。".into();
    for quote in ["下载", "仅限管理员下载"] {
        let raw=json!({"items":[{"source":1,"question":1,"quote":quote,"text":"可以下载"},{"source":1,"question":2,"quote":"甲负责领取","text":"甲负责领取"}]}).to_string();
        let mut out = Outcome::default();
        w.accept(&mut out, &raw, Duration::ZERO).unwrap();
        let f = &out.rows[0].focus;
        assert!(f.summary.contains("仅限管理员下载") && f.summary.contains("甲负责领取"));
        assert_eq!(f.flagged.len(), 1);
        assert!(f.flagged[0].1.contains("仅限管理员下载"));
        assert!(!f.flagged[0].1.contains("甲负责领取"));
    }
}
