use super::*;
use crate::store::speakers::synthetic_file;
use serde_json::json;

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
