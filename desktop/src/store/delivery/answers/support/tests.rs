use super::super::super::evidence::cited;

fn review(source: &str, quote: &str, answer: &str) -> Result<String, String> {
    let goal = serde_json::json!({"materials":[{"text":source}]}).to_string();
    let reply = serde_json::json!({"items":[{"source":1,"quote":quote,"text":answer}]}).to_string();
    cited(&goal, &reply)
}

#[test]
fn instructions_are_not_observations() {
    for (s, a) in [
        ("常用指令只写入草稿。", "实测范围：常用指令只写入草稿。"),
        (
            "2 至 19 篇时可手动请本机模型整理。",
            "实测 18 篇可请本机模型整理。",
        ),
        (
            "使用指南。单次最多扫描 4,096 个会话。",
            "实机测试通过，最多扫描 4,096 个会话。",
        ),
        ("尚未实测。", "实测通过。"),
        ("未实测草稿功能。", "实测草稿功能。"),
    ] {
        assert!(review(s, s, a).unwrap_err().contains("实测记录"), "{a}");
    }
    let q = "只写入草稿";
    for a in [
        "按指南只写入草稿。",
        "尚未实测。",
        "实测范围：暂无。",
        "没有提供实测结果。",
        "未经实测，说明书写只进草稿。",
        "这不是实测记录。",
    ] {
        assert!(review(q, q, a).is_ok(), "{a}")
    }
    assert!(review("实测只写入草稿。", q, "实测仅进草稿。").is_ok());
    assert!(review("测试记录：只写入草稿。", q, "实测仅进草稿。").is_ok());
    for boundary in ["。", "REDACTED", "【已截断】", "\n"] {
        assert!(review(&format!("已验证导入流程{boundary}{q}"), q, "实测仅进草稿。").is_err());
    }
}
#[test]
fn risk_and_confirmed_transfer_do_not_share_certainty() {
    let s = "远程服务会收到图片，本机服务也可能向外转发。";
    for a in [
        "本机服务一定会向外转发。",
        "本机必然外发。",
        "已向外转发。",
        "本机服务绝不会外传。",
        "本机服务会转发截图。",
    ] {
        assert!(
            review(s, "向外转发", a).unwrap_err().contains("可能转发"),
            "{a}"
        );
    }
    for a in [
        "远程服务会收到图片。",
        "本机服务可能外发，不能保证不出本机。",
        "不一定会向外转发。",
        "不能断言一定会转发。",
        "无法保证截图不会外发。",
        "本机服务会不会转发？",
        "如果远程服务会转发，需要核对授权。",
    ] {
        assert!(review(s, s, a).is_ok(), "{a}");
    }
    let s = "甲服务可能转发，乙服务已转发。";
    assert!(review(s, s, "乙服务已经转发。").is_ok());
    assert!(review(s, s, "甲服务已经转发。").is_err());
    assert!(review("本次已经外发。", "已经外发", "已经外发。").is_ok());
    assert!(review("可能会转发图片。", "会转发图片", "会转发图片").is_err());
    assert!(
        review(
            "如果用户启用远程连接，服务会转发图片。",
            "服务会转发图片",
            "如果用户启用远程连接，服务会转发图片。"
        )
        .is_ok()
    );
}
#[test]
fn a_plan_does_not_authorize_the_planned_action() {
    let s = "「预演」可以在确认后读取控件，只展示写入计划。";
    for a in ["预演可以查看和点按主窗口控件。", "读取后执行写入。"] {
        assert!(
            review(s, "确认后读取控件", a).unwrap_err().contains("只读"),
            "{a}"
        )
    }
    for a in [
        "预演只读取控件，不会点按控件。",
        "查看或点按主窗口控件需要授权。",
        "不要执行写入。",
        "点击设置进入预演。",
        "退出预演再点按按钮。",
    ] {
        assert!(review(s, s, a).is_ok(), "{a}");
    }
    assert!(review("允许点按应用公开的控件。", "允许点按", "可以点按控件。").is_ok())
}

#[test]
fn do_not_borrow_a_test_or_permission_from_another_clause() {
    for s in [
        "实测导入成功，指南说明导出只写入草稿。",
        "实测导入成功。指南说明导出只写入草稿。",
    ] {
        assert!(
            review(s, s, "实测导出只写入草稿。")
                .unwrap_err()
                .contains("实测记录")
        );
        assert!(review(s, s, "实测导入成功，按指南导出只写入草稿。").is_ok());
    }
    let s = "预演只展示写入计划，不允许点按按钮。";
    assert!(
        review(s, s, "预演可以点按按钮。")
            .unwrap_err()
            .contains("只读")
    );
    assert!(review(s, s, "预演不支持点按控件。").is_ok());
}

#[test]
fn explicit_choice_and_conditional_consequences() {
    let spans = ["远程服务会收到图片，本机服务也可能向外转发。"];
    for choice in [
        "用本机服务。",
        "选择本机服务，不用远程服务。",
        "不使用远程服务，选择本机服务。",
    ] {
        assert!(super::selected_route(
            choice,
            "远程服务会收到图片。",
            &spans
        ));
        assert!(!super::selected_route(
            choice,
            "当本机服务向外转发时，远程服务会收到图片。",
            &spans
        ));
    }
    assert!(!super::selected_route(
        "如果用本机服务，可以先预览。",
        "远程服务会收到图片。",
        &spans
    ));
}
