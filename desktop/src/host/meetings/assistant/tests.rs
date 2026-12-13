use super::*;

#[test]
fn token_scope_expiry_replay_and_cross_lane_rejection() {
    let mut a = Assistant::default();
    let original = json!(a.prepare(MINUTES, "draft".into(), 60).unwrap());
    assert_eq!(a.verify(MINUTES, &original, "wrong", true), Err(STALE));
    assert_eq!(a.verify(EDIT, &original, "draft", true), Err(STALE));
    assert_eq!(a.verify(MINUTES, &original, "draft", true), Ok(0));
    assert_eq!(a.verify(MINUTES, &original, "draft", true), Err(STALE));
    let expired = json!(a.prepare(MINUTES, "draft".into(), 0).unwrap());
    assert_eq!(a.verify(MINUTES, &expired, "draft", true), Err(STALE));
    let key = json!(a.prepare(LIVE, "current".into(), 30).unwrap());
    assert!(a.verify(LIVE, &key, "current", false).is_ok());
    a.cancel(LIVE, &original);
    assert!(a.verify(LIVE, &key, "current", false).is_ok());
    a.cancel(LIVE, &key);
    assert_eq!(a.verify(LIVE, &key, "current", false), Err(STALE));
    a.visual_allowed = true;
    a.review.evidence.push(json!({"frameId":"one"}));
    a.revoke();
    assert!(!a.visual_allowed && a.review.evidence.is_empty() && a.tickets.is_empty());
}

#[test]
fn exact_quotations_only_and_ambiguous_offsets_are_not_invented() {
    let row = json!({"text":"水源保护计划","t0":12.5});
    let request = json!({"transcript":[row],"minutes":"讨论预算"});
    let ask = |source: &str, quote: &str, rows: &[Value]| {
        generation::grounded(
            &json!({"claims":[{"text":"内容","source":source,"quote":quote}]}),
            &request,
            rows,
        )
    };
    let cited = ask("transcript", "保护", std::slice::from_ref(&row)).unwrap();
    assert_eq!(cited["citations"][0]["turn_index"], 0);
    assert_eq!(cited["citations"][0]["time_seconds"], 12.5);
    let ambiguous = ask("transcript", "保护", &[row.clone(), row]).unwrap();
    assert!(ambiguous["citations"][0]["turn_index"].is_null());
    assert!(ask("minutes", "保护", &[]).is_err());
    assert!(ask("transcript", "预算", &[]).is_err());
    assert!(ask("transcript", "保", &[]).is_err());
    assert!(ask("system", "预算", &[]).is_err());
}

#[test]
fn edits_bind_a_single_literal_utf16_range_and_cannot_inject_links() {
    let edit = |before: &str, after: &str| {
        generation::edit(
            &json!({"edits":[{"before":before,"after":after}]}),
            "📒结论 投入 100，投入合理",
            &json!("revision"),
        )
    };
    let proposal = edit("100", "125").unwrap();
    assert_eq!(proposal["matches"][0]["start"], 8);
    assert_eq!(proposal["expected_revision"], "revision");
    assert!(edit("投入", "缩减").is_err());
    assert!(edit("100", "[url](https://example.invalid)").is_err());
    assert!(edit("100", "line\nbreak").is_err());
}

#[test]
fn material_budget_deduplication_and_sensitive_content() {
    let mut notes = Notes::default();
    for _ in 0..2 {
        notes.add("skill", "format", "一次核对").unwrap();
    }
    assert_eq!(notes.labels().len(), 1);
    assert_eq!(notes.add("skill", "a.md", "x\u{202e}y"), Err(BAD));
    assert!(
        notes
            .add("knowledge", "a.md", &"a".repeat(100_001))
            .is_err()
    );
    assert!(
        notes
            .add("skill", "a.md", "-----BEGIN PRIVATE KEY-----")
            .is_err()
    );
    for i in 1..16 {
        notes.add("skill", &format!("{i}.md"), "普通资料").unwrap();
    }
    assert!(notes.add("skill", "a.md", "another").is_err());
    assert_eq!(notes.labels().len(), 16);
}
