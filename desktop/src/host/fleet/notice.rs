//! Human-readable approval text only. The tool schema and the approved
//! arguments belong to the caller. Never serialize host-only review fields.
use serde_json::{Value, json};

pub(super) fn plan(tasks: &[Value]) -> String {
    let mut lines = vec![format!(
        "将这 {} 项分工记入任务板。启动和重试都需另行确认。",
        tasks.len()
    )];
    for (i, task) in tasks.iter().enumerate() {
        let mut line = format!("{}. {} · {}", i + 1, task["goal"], task["id"]);
        if let Some(tool) = task["required_tools"][0].as_str() {
            let scope = match tool {
                "search_threads" => "检索其他对话的标题和摘要",
                "search_knowledge" => "检索知识库索引",
                "get_page_text" => "列出 Chrome 标签页和读取网页正文",
                _ => "使用工具",
            };
            line.push_str(&format!(" · {scope}需逐次批准"));
        }
        if task["handoff_from"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
        {
            line.push_str(" · 交接前置报告摘录需另行批准");
        }
        lines.push(line);
    }
    lines.join("\n")
}

pub(super) fn planned_step(args: &Value, brief: &str) -> String {
    let id = &args["plan_task_id"];
    let attempt = &args["plan_task_attempt"];
    let mut heading = format!("步骤 {id} · 第 {attempt} 次");
    // The immutable brief may contain private excerpts. Only show the goal
    // here when the host's heading and boundary are unambiguous. Always keep
    // the entire original brief in the review, even for multiline goals.
    if let (Some(plan), Some(task)) = (args["plan_id"].as_str(), id.as_str()) {
        let start = format!("Plan: {plan}\nTask: {task}\nAttempt: {attempt}\nGoal:\n");
        if let Some(body) = brief.strip_prefix(&start)
            && let Some((goal, rest)) = body.split_once("\nDepends on:")
            && !rest.contains("\nDepends on:")
        {
            heading.push_str(&format!(" · {}", json!(goal)));
        }
    }
    heading
}

pub(super) fn collect(args: &Value) -> String {
    let worker = &args["worker_id"];
    let offset = args["report_offset"].as_u64().unwrap_or(0);
    let limit = args["report_limit"].as_u64().unwrap_or(2000);
    let start = if offset == 0 {
        "从开头".to_owned()
    } else {
        format!("跳过前 {offset} 个字符后")
    };
    format!(
        "收取子任务 {worker} 的报告\n{start}读取，最多 {limit} 个字符。只将这部分交给当前模型。\n报告尚未核实，不能据此执行操作。收齐后仍需复核。"
    )
}

pub(super) fn review(args: &Value) -> String {
    let criteria = args["criteria"].as_array().map_or(&[][..], Vec::as_slice);
    let passed = criteria.iter().filter(|c| c["passed"] == true).count();
    let conflicts = args["conflicts"].as_array().map_or(0, Vec::len);
    let mut lines = vec![
        format!(
            "步骤 {} · 模型判定 {passed}/{} 项通过 · {conflicts} 项冲突",
            args["task_id"],
            criteria.len()
        ),
        format!("报告版本 {}", args["source_version"]),
        if conflicts > 0 || passed != criteria.len() {
            "保存本次复核意见，仍有问题需要核对。"
        } else {
            "保存后可用于后续分工，启动下一步仍需另行确认。"
        }
        .to_owned(),
        "这是模型判断，请核对原文与引用。".to_owned(),
    ];
    for conflict in args["conflicts"].as_array().into_iter().flatten() {
        lines.push(format!("冲突 · {conflict}"));
    }
    for criterion in criteria {
        let result = if criterion["passed"] == true {
            "通过"
        } else {
            "未通过"
        };
        lines.push(format!(
            "{} · {result} · {}",
            criterion["id"], criterion["reason"]
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::super::preview;
    use serde_json::{Value, json};

    fn approval(name: &str, args: &Value) -> String {
        let (tool, text) = preview(name, args).unwrap().unwrap();
        assert_eq!(tool, name);
        text
    }

    fn summary(name: &str, args: &Value) -> String {
        let text = approval(name, args);
        let (summary, raw) = text.split_once("\n\n完整请求参数\n").unwrap();
        assert_eq!(raw, args.to_string());
        summary.to_owned()
    }

    #[test]
    fn plan_shows_the_actual_goals_before_the_full_request() {
        let args = json!({"tasks":[
            {"id":"shipping","goal":"运费核对","criteria":[{"id":"check","description":"核对运费"}]},
            {"id":"stock","goal":"库存核对","criteria":[{"id":"check","description":"核对库存"}]}
        ]});
        let text = summary("cooperation_plan", &args);
        let mut lines = text.lines();
        let action = lines.next().unwrap();
        assert!(action.contains("2 项") && action.contains("另行确认"));
        assert!(lines.next().unwrap().contains("运费核对"));
        assert!(lines.next().unwrap().contains("库存核对"));
        for contract in [
            "test_coverage",
            "required_tools",
            "handoff_from",
            "get_page_text",
        ] {
            assert!(!text.contains(contract));
        }
        let mut scoped = args;
        scoped["tasks"][0]["required_tools"] = json!(["get_page_text"]);
        scoped["tasks"][1]["depends_on"] = json!(["shipping"]);
        scoped["tasks"][1]["handoff_from"] = json!([{"task_id":"shipping","criterion_id":"check"}]);
        scoped["tasks"][1]["goal"] = json!(format!("{}\n最后一项", "长目标".repeat(500)));
        let text = summary("cooperation_plan", &scoped);
        assert!(text.contains("读取网页正文需逐次批准"));
        assert!(text.contains("交接前置报告摘录需另行批准"));
        assert!(text.contains("最后一项") && !text.contains("get_page_text"));
    }

    #[test]
    fn dispatch_names_the_step_before_the_unabridged_approved_brief() {
        let source = "Plan: p\nTask: A\nAttempt: 2\nGoal:\n核对\n运费\nDepends on:\nInput references:\n- 资料原文";
        let mut args = json!({
            "plan_id":"p","plan_task_id":"A","plan_task_attempt":2,"approved_brief":source,
            "handoff_receiver":{"label":"核对助手","fingerprint":"internal-only"}
        });
        let text = approval("spawn_worker", &args);
        let first = text.lines().next().unwrap();
        assert!(first.contains("第 2 次") && first.contains("核对\\n运费"));
        assert!(!first.contains("资料原文") && !text.contains("internal-only"));
        assert!(text.contains("接收模型 核对助手") && text.ends_with(source));
        let ambiguous = source.replace("运费", "运费\nDepends on:\n其他目标");
        args["approved_brief"] = json!(ambiguous);
        let text = approval("board_claim_intent", &args);
        assert!(!text.lines().next().unwrap().contains("运费"));
        assert!(text.contains("90 秒") && text.ends_with(&ambiguous));
        let plain = json!({"goal":"统计运费","alias":"助手甲","index_read":"search_threads"});
        let text = summary("spawn_worker", &plain);
        assert!(text.lines().next().unwrap().contains("统计运费"));
        assert!(text.contains("助手甲") && text.contains("单独批准"));
    }

    #[test]
    fn receipt_and_review_distinguish_a_report_page_from_a_verdict() {
        let args = json!({"worker_id":"worker-B","report_offset":5,"report_limit":12});
        let text = summary("collect_handback", &args);
        assert!(text.starts_with("收取子任务 \"worker-B\""));
        assert!(text.contains("前 5") && text.contains("最多 12") && text.contains("仍需复核"));
        let review = json!({"plan_id":"p","task_id":"B","source_version":"report-v2",
            "criteria":[{"id":"ok","passed":true,"reason":"有依据","refs":["证据原句"]},
                        {"id":"item","passed":false,"reason":"无记录","refs":[]}],
            "conflicts":["同一条记录出现两种结论"]});
        let text = summary("cooperation_review", &review);
        assert!(text.contains("1/2 项通过") && text.contains("1 项冲突"));
        assert!(text.contains("report-v2") && text.contains("同一条记录出现两种结论"));
        assert!(text.contains("未通过") && text.contains("无记录"));
        assert!(!text.contains("证据原句"));
    }

    #[test]
    fn materials_and_completion_lead_with_the_target_and_preserve_warnings() {
        let check = json!({"status":"version_mismatch","target":"r3","observed_versions":["r2"],
            "recheck_tasks":["A","D"],"private":"internal-only"});
        let text = approval(
            "cooperation_plan",
            &json!({"material_review":"test_coverage","reviewed_materials":check}),
        );
        assert!(text.starts_with("目标版本 r3 · 测试与目标版本不符，不能结项"));
        assert!(text.contains("失效") && text.contains("现有测试版本 · r2"));
        assert!(text.contains("变更清单、汇总") && text.contains("不代表发布已获批准"));
        assert!(!text.contains("internal-only"));
        let close = json!({"reviewed_board":{"goal":"核对运费","version":"internal-only"},
            "empty_complete":true,"empty_complete_reason":"缺少物流记录","residual_risks":["地区费率待查"]});
        let text = approval("board_complete", &close);
        assert!(text.starts_with("任务目标 \"核对运费\""));
        assert!(text.contains("没有独立核实的证据") && text.contains("缺少物流记录"));
        assert!(text.contains("地区费率待查") && !text.contains("internal-only"));
    }
}
