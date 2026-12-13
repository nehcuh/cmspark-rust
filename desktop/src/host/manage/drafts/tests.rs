use super::{Scan, Store, Value, json, output::Plan, tree};

fn corpus(threads: usize, lines: usize, craft: bool) -> Plan {
    let mut db = Store::memory();
    for n in 0..threads {
        let id = format!("synth-{n}");
        db.host_create(&json!({"id":id})).unwrap();
        let row = db.host_id(&id, false).unwrap();
        for _ in 0..lines {
            let run = db.host_begin(row, "请备份 未被引用", None, None).unwrap();
            db.delta(run.ticket, "已经处理");
            assert!(db.finish(run.ticket, Ok(())).unwrap());
        }
    }
    let mut scan = if craft {
        Scan::skill(&db, "synth-0", 0).unwrap()
    } else {
        Scan::history(&db, &json!({})).unwrap()
    };
    while !scan.advance(&db).unwrap() {}
    let mut plan = Plan::new(scan.finish(), !craft, false);
    if craft {
        plan.craft = Some(0);
    }
    plan
}
fn content(plan: &mut Plan) -> Vec<Value> {
    let messages = plan.bounded_messages().unwrap();
    let data = messages[1]["content"].as_str().unwrap();
    assert!(data.len() <= 64 * 1024);
    assert!(!data.contains("synth-"));
    serde_json::from_str(data).unwrap()
}
fn expert(refs: &[Value]) -> String {
    json!({"drafts":[{"name":"归档核对","description":"核对归档","system_prompt_append":"先核对范围，再计算校验和。",
        "tools":{"mode":"all"},"thread_ids":["invented"],"evidence":refs}]}).to_string()
}
fn skill(quote: &str) -> String {
    json!({"name":"备份检查","description":"核对归档","body":"核实范围与备份结果。","quote":quote})
        .to_string()
}
#[test]
fn reduction_only_accepts_evidence_from_the_current_group_and_no_model_ids_or_tools() {
    let mut plan = corpus(224, 1, false);
    assert_eq!(plan.total(), 13);
    let mut seen = vec![];
    while plan.done() < plan.total() {
        let rows = content(&mut plan);
        let refs = if plan.done() < plan.batches() {
            assert!(rows.len() <= 25);
            let evidence = rows
                .iter()
                .map(|r| {
                    let i = r["index"].as_u64().unwrap();
                    seen.push(i);
                    json!({"index":i,"quote":"请备份"})
                })
                .collect::<Vec<_>>();
            assert!(
                plan.consume(&expert(&[
                    json!({"index":(seen[0]+200)%224,"quote":"捏造的原句"})
                ]))
                .is_err()
            );
            evidence
        } else {
            assert!(rows.len() <= 4);
            let mut evidence = rows
                .iter()
                .flat_map(|r| r["evidence"].as_array().unwrap().iter().take(2).cloned())
                .collect::<Vec<_>>();
            assert!(
                plan.consume(&expert(&[json!({"index":199,"quote":"未被引用"})]))
                    .is_err()
            );
            evidence.truncate(8);
            evidence
        };
        if let Some(out) = plan.consume(&expert(&refs)).unwrap() {
            assert_eq!(out["scanned"], 224);
            assert_eq!(out["drafts"][0]["tools"]["allow"], json!([]));
            assert!(!out.to_string().contains("invented"));
            assert!(out["drafts"][0]["thread_ids"].as_array().unwrap().len() >= 2);
        }
    }
    assert_eq!(seen, (0..224).collect::<Vec<_>>());
    assert_eq!(tree::count(1, true), 2);
    assert_eq!(tree::count(1, false), 1);
}
#[test]
fn multi_page_skills_recheck_leaf_and_parent_quotes_and_never_grant_tools() {
    let mut plan = corpus(1, 54, true);
    assert_eq!(plan.total(), 9);
    let mut seen = 0;
    while plan.done() < plan.total() {
        let rows = content(&mut plan);
        if plan.done() < plan.batches() {
            assert!(rows.len() <= 20);
            seen += rows.len();
        } else {
            assert!(rows.len() <= 4);
            assert!(plan.consume(&skill("未被引用")).is_err());
        }
        assert!(plan.consume(&skill("虚构事实")).is_err());
        if let Some(v) = plan.consume(&skill("请备份")).unwrap() {
            assert_eq!(v["evidence"], "请备份");
            assert_eq!(v["auto_saved"], false);
            assert_eq!(v["auto_activated"], false);
        }
    }
    assert_eq!(seen, 108);
}

#[test]
fn quotations_must_not_span_rows_or_treat_redaction_as_evidence() {
    let mut plan = corpus(2, 1, false);
    for q in ["未被引用\n已经处理", "[REDACTED]", "••"] {
        assert!(!super::output::supported_quote(q));
        assert!(
            plan.consume(&expert(&[json!({"index":0,"quote":q})]))
                .is_err()
        );
    }
    let refs = [
        json!({"index":0,"quote":"请备份"}),
        json!({"index":1,"quote":"请备份"}),
    ];
    assert!(plan.consume(&expert(&refs)).unwrap().is_none());
    let result = plan.consume(&expert(&refs)).unwrap().unwrap();
    assert_eq!(
        result["drafts"][0]["evidence"][1]["hint"],
        "来源对话 2 · 摘录"
    );
}
