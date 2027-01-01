use super::*;
use crate::store::speakers::synthetic_file;
use serde_json::json;

#[test]
fn review_pages_span_dates_and_clamp_after_acknowledging_the_oldest() {
    let db = Store::memory();
    let parent = db
        .save_method("青松周报", "不显示正文", &[], false, &[])
        .unwrap();
    let mut ids = vec![];
    for i in 0..13 {
        let job = db.start_job(Kind::Draft, Some(parent), "").unwrap();
        db.finish_job(job.id, "done", "交付").unwrap();
        db.db
            .execute(
                "UPDATE native_jobs SET started=? WHERE id=?",
                params![1_790_000_000 - i * 86400, job.id],
            )
            .unwrap();
        ids.push(job.id);
    }
    let page = db.delivery_page(0).unwrap();
    assert_eq!((page.total, page.pages()), (13, 4));
    let rows: Vec<_> = (0..page.pages())
        .flat_map(|p| db.delivery_page(p).unwrap().entries)
        .collect();
    assert_eq!(rows.iter().map(|e| e.job.id).collect::<Vec<_>>(), ids);
    let earliest = &rows[12];
    assert_eq!(earliest.title, "青松周报");
    assert!(earliest.source.contains(&format!("助手 #{parent}")));
    assert!(db.delivery_pending(earliest.job.id).unwrap());
    db.acknowledge_delivery(&earliest.job).unwrap();
    assert!(!db.delivery_pending(earliest.job.id).unwrap());
    assert!(db.job(earliest.job.id).unwrap().saved());
    let page = db.delivery_page(3).unwrap();
    assert_eq!((page.total, page.page, page.pages()), (12, 2, 3));
}

fn chat(db: &mut Store, q: &str, a: &str) -> Origin {
    let run = db.begin(q, false).unwrap();
    assert!(db.delta(run.ticket, a));
    assert!(db.finish(run.ticket, Ok(())).unwrap());
    Origin::Conversation(db.public_id(db.selected).unwrap())
}
fn batch(db: &Store, id: u64) -> Batch {
    let payload = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    db.delivery_batch(id, payload).unwrap()
}

#[test]
fn saved_comparisons_are_not_schedule_inputs_and_expire_with_their_sources() {
    let mut db = Store::memory();
    let origin = chat(&mut db, "核对事项", "白桦每周五");
    let stack = [
        drafts::Record {
            body: "独立草稿".into(),
            sources: vec![],
            comparison: false,
        },
        drafts::Record {
            body: "手动试跑白桦".into(),
            sources: vec![origin],
            comparison: true,
        },
    ];
    let save = |db: &Store| {
        db.save_edited_method(
            "周报",
            "按日核对",
            &[],
            false,
            &[],
            &crate::store::taints::TaintSet::public(),
            Some(&stack),
        )
    };
    let first = save(&db).unwrap();
    assert_eq!(db.saved_comparison(first).unwrap(), "手动试跑白桦");
    assert_eq!(db.delivery_stack().unwrap(), ["独立草稿"]);
    assert!(db.delivery_method(first).unwrap().unwrap().links.is_empty());
    assert!(!batch(&db, first).0.contains("白桦"));
    db.delete_plan(first, 0).unwrap();
    assert!(!db.has_comparison(first).unwrap());
    let second = save(&db).unwrap();
    db.save_delivery_stack(&stack).unwrap();
    assert_eq!(db.delivery_stack().unwrap().len(), 2);
    db.delete().unwrap();
    assert!(!db.has_comparison(second).unwrap());
    assert_eq!(db.delivery_stack().unwrap(), ["独立草稿"]);
    db.save_delivery_stack(&stack).unwrap();
    assert_eq!(db.delivery_stack().unwrap(), ["独立草稿"]);
    assert!(save(&db).is_err());
    assert_eq!(db.methods().unwrap().len(), 1);
}

#[test]
fn delivery_keeps_multiline_conditions_beyond_the_digest_cap() {
    let mut db = Store::memory();
    let body = format!("{}\n\n前提：先核对原件\n  再确认发出", "说明".repeat(300));
    let source = chat(&mut db, &body, "收到");
    let Origin::Conversation(id) = &source else {
        unreachable!()
    };
    assert!(
        !db.digest_source(id)
            .unwrap()
            .excerpts()
            .contains("核对原件")
    );
    assert_eq!(db.material(source).unwrap().text, format!("{body}\n收到"));
}

#[test]
fn delivery_redacts_full_messages_before_clipping_and_keeps_markers_whole() {
    let mut db = Store::memory();
    let body = format!(
        "{}<document filename=\"private.pdf\">sk-1234567890\npassword=hidden\n后续条件",
        "文".repeat(550)
    );
    let source = chat(&mut db, &body, "收到");
    let text = db.material(source).unwrap().text;
    assert!(text.ends_with("[REDACTED]\n[REDACTED]\n后续条件\n收到"));
    assert!(!text.contains("private.pdf"));
    let body = format!("核对{}sk-1234567890{}", "😀".repeat(894), "文".repeat(45));
    let source = chat(&mut db, "核对条件", &body);
    let text = db.material(source).unwrap().text;
    assert_eq!(text, format!("核对{}\n【已截断】", "😀".repeat(894)));
    assert!(text.encode_utf16().count() <= LIMIT);
    assert!(!evidence::quotable("【已截断】"));
}

#[test]
fn compact_links_keep_their_original_scope_even_after_rolling_updates() {
    let mut db = Store::memory();
    let origin = chat(&mut db, "核对进展", "本周发布");
    let short = db.material(origin.clone()).unwrap();
    assert_eq!(short, db.material_version(origin.clone(), true).unwrap());
    let plan = db
        .save_method("周报", "核对事实", &[short], true, &[])
        .unwrap();
    let mut old = serde_json::to_value(db.delivery_method(plan).unwrap().unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("rolling_preview");
    let method: Method = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(serde_json::to_value(&method).unwrap(), old);
    let body = format!("{}只在新摘录可见", "更新".repeat(320));
    chat(&mut db, &body, "已核对");
    assert!(batch(&db, plan).0.contains("只在新摘录可见"));
    let legacy = db.resolve_method(&method).unwrap().remove(0);
    assert!(!legacy.text.contains("只在新摘录可见"));
    assert_eq!(db.material_for_link(&legacy.link).unwrap(), legacy);
    db.check_materials(std::slice::from_ref(&legacy)).unwrap();
    let fixed = db
        .save_method(
            "固定",
            "核对事实",
            std::slice::from_ref(&legacy),
            false,
            &[],
        )
        .unwrap();
    assert!(!batch(&db, fixed).0.contains("只在新摘录可见"));
    assert!(
        db.save_method("更新", "核对事实", &[legacy], true, &[])
            .is_err()
    );
}

#[test]
fn newest_updates_survive_long_history_in_a_bounded_excerpt() {
    let mut db = Store::memory();
    let mut source = chat(&mut db, &"最初内容".repeat(120), &"旧反馈".repeat(170));
    for i in 1..=4 {
        source = chat(
            &mut db,
            &"查询变化".repeat(120),
            &format!("最近进展第{i}项{}", "正文".repeat(230)),
        );
    }
    let text = db.material(source).unwrap().text;
    assert!(text.contains("最近进展第4项"));
    assert!(!text.contains("最近进展第1项"));
    assert!(text.encode_utf16().count() <= LIMIT);
}

#[test]
fn only_opted_in_updates_and_no_archived_sources() {
    let mut db = Store::memory();
    let origin = chat(&mut db, "复盘研发项目", "昨天通过第一轮评审");
    let card = db.material(origin.clone()).unwrap();
    let saved = |r| {
        db.save_method("周报", "汇总事实", std::slice::from_ref(&card), r, &[])
            .unwrap()
    };
    let frozen = saved(false);
    let rolling = saved(true);
    assert!(
        db.delivery_scope(rolling)
            .unwrap()
            .unwrap()
            .contains("将来的更新")
    );
    assert!(batch(&db, frozen).0.contains("第一轮评审"));
    assert!(
        !db.plan(Some(rolling))
            .unwrap()
            .unwrap()
            .plan
            .goal()
            .contains("昨天")
    );
    assert_eq!(chat(&mut db, "新进度", "通过第二轮评审"), origin);
    assert!(db.validate_delivery_sources(frozen).is_err());
    assert!(batch(&db, rolling).0.contains("第二轮评审"));
    assert!(db.save_method("过期", "旧版", &[card], true, &[]).is_err());
    db.archive(true).unwrap();
    assert!(db.validate_delivery_sources(rolling).is_err());
    assert_eq!(db.methods().unwrap().len(), 2);
    db.delete_plan(frozen, 0).unwrap();
    assert_eq!(db.methods().unwrap().len(), 1);
}

#[test]
fn legacy_single_input_requires_review_of_the_actual_preview() {
    let root = crate::store::private_test_dir();
    let mut db = Store::open(root.path()).unwrap();
    let origin = chat(&mut db, "旧版助手", "无法判断是否是留样");
    let item = db.material(origin.clone()).unwrap();
    let id = db
        .save_method("原助手", "重点摘录", std::slice::from_ref(&item), true, &[])
        .unwrap();
    // A legacy record has the link, but no separate record of input choice.
    db.db
        .execute(
            "INSERT INTO native_schedules(plan,revision,due,token,state)
                  SELECT job,rev,4102444800,'kept-lease','waiting' FROM native_plans WHERE job=?",
            [id],
        )
        .unwrap();
    let selected = db.selected;
    assert!(db.schedules().unwrap()[0].waiting());
    db.db
        .execute("DROP TABLE delivery_input_choices", [])
        .unwrap();
    drop(db);
    let mut db = Store::open(root.path()).unwrap();
    db.select(selected).unwrap();
    // All schedules already require review on restart. Retain the user's appointment.
    let reopened = db.schedules().unwrap();
    assert_eq!(reopened.len(), 1);
    assert_eq!((reopened[0].plan, reopened[0].due), (id, 4102444800));
    assert!(!reopened[0].waiting() && !reopened[0].uncertain());
    let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    assert!(db.delivery_batch(id, batch.clone()).is_err());
    let method = db.delivery_method(id).unwrap().unwrap();
    let preview = db.resolve_method(&method).unwrap();
    chat(&mut db, "补充进展", "本周发布");
    assert!(db.confirm_delivery_inputs(id, &preview).is_err());
    assert!(db.delivery_batch(id, batch.clone()).is_err());
    let preview = db.resolve_method(&method).unwrap();
    db.confirm_delivery_inputs(id, &preview).unwrap();
    assert!(db.delivery_batch(id, batch).unwrap().0.contains("本周发布"));
    assert_eq!(db.methods().unwrap().len(), 1);
    assert!(db.schedules().unwrap() == reopened);
}
#[test]
fn only_requested_minutes_and_acknowledge_does_not_erase_result() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let dir = db.meeting_dir().unwrap();
    let record = |kind, parent, ext: &str, bytes: &[u8]| {
        let doc = db.start_job(kind, parent, ext).unwrap();
        synthetic_file(doc.path(&dir).unwrap(), bytes);
        db.finish_job(doc.id, "done", "完成").unwrap();
        doc.id
    };
    let audio = record(Kind::Microphone, None, "wav", b"audio");
    let transcript = record(Kind::Transcribe, Some(audio), "txt", b"do not include this");
    let note = record(Kind::Minutes, Some(transcript), "md", b"ship on Friday");
    let item = db.material(Origin::Meeting(note)).unwrap();
    assert!(db.material(Origin::Meeting(audio)).is_err());
    let id = db
        .save_method("周会", "核对截止时间", &[item], false, &[])
        .unwrap();
    let payload = batch(&db, id).0;
    assert!(payload.contains("Friday") && !payload.contains("do not include"));
    let pending = db.pending_deliveries().unwrap();
    assert_eq!(pending.len(), 1);
    db.acknowledge_delivery(&pending[0]).unwrap();
    assert!(db.pending_deliveries().unwrap().is_empty());
    let row = db.job(note).unwrap();
    assert!(row.saved());
    std::fs::write(row.path(&dir).unwrap(), "changed").unwrap();
    assert!(db.validate_delivery_sources(id).is_err());
}
#[test]
fn no_automatic_team_for_zero_score_or_invented_names() {
    let db = Store::memory();
    assert_eq!(
        db.propose_experts("xyzzzz987654321", &[]).unwrap()["experts"],
        json!([])
    );
    let explicit = db
        .propose_experts("check", &[json!("expert-qa"), json!("invented")])
        .unwrap();
    assert_eq!(explicit["experts"].as_array().unwrap().len(), 1);
    assert_eq!(explicit["filtered_invented"], json!(["invented"]));
}

#[test]
fn a_model_digest_never_supplies_original_words() {
    let mut db = Store::memory();
    let origin = chat(&mut db, "会议议题", "发布日待确认");
    let Origin::Conversation(id) = &origin else {
        unreachable!()
    };
    let source = db.digest_source(id).unwrap();
    db.commit_digest(
        &source,
        "fixture",
        r#"{"tldr":"虚构发布日期","tags":["review"],"bullets":["已经交付"]}"#,
        || true,
    )
    .unwrap();
    assert!(db.draft_source(id).unwrap().indexed);
    let excerpt = db.material(origin).unwrap();
    assert!(excerpt.text.contains("发布日待确认") && !excerpt.text.contains("虚构发布日期"));
}

#[test]
fn material_without_a_possible_citation_fails_before_billing() {
    let mut db = Store::memory();
    let origin = chat(&mut db, "嗯", "好！");
    assert!(db.material(origin).is_err());
}
