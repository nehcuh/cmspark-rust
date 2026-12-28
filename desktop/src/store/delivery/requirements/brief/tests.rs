use super::*;
use crate::store::delivery::requirements::doubts;

fn item(n: usize, text: &str) -> Item {
    Item {
        question: Some(n),
        text: text.into(),
        source: 1,
        quote: "本机和远程的原话不能代替答案".into(),
    }
}

#[test]
fn group_subrequests_without_reassigning_question_numbers() {
    let goal = "先看「单选，哪一个？」说明，选哪种模式，它要怎么查看主窗口？按你选的方式做，要去哪里给谁开什么权限，为什么之前只启动应用时用不着？";
    let qs = answers::questions(goal);
    assert_eq!(qs.len(), 2);
    assert_eq!(asks(qs[0]), ["选哪种模式", "它要怎么查看主窗口"]);
    let check = outline(goal);
    for s in ["选哪种模式", "怎么查看", "什么权限", "为什么", "沿用第1问"] {
        assert!(check.contains(s), "{check}");
    }
    assert_eq!(outline("只问一件事。"), "");
    assert!(outline("能保证截图不出本机吗，发出去再点停止能收回吗？").contains("收回"));
}

#[test]
fn dependencies_have_a_direct_predecessor_and_never_loop() {
    let qs = [
        "选哪种方式？",
        "按你选的接法能停止吗？",
        "还有别的约束吗？",
        "根据第1问选择的模式能改吗？",
        "第1问是什么意思？",
        "按第6问的方式做？",
        "「按你选的方式」这句话是什么意思？",
    ];
    for (i, x) in [None, Some(1), None, Some(1), None, None, None]
        .iter()
        .enumerate()
    {
        assert_eq!(&parent(&qs, i + 1), x, "{}", qs[i]);
    }
    assert!(parent(&qs, 0).is_none());
    assert!(parent(&qs, 8).is_none());
}

#[test]
fn incomplete_choice_affects_only_its_consumer() {
    let qs = ["选什么模式？", "按你选的方式需要哪些权限？", "如何关机？"];
    let rows = [
        item(1, "模式未说明，仍待核实"),
        item(2, "需要写入权限"),
        item(3, "点击关闭"),
    ];
    assert!(dependency_doubts(&qs, &rows, 1).is_empty());
    assert!(dependency_doubts(&qs, &rows, 2)[0].contains("第1问"));
    assert!(dependency_doubts(&qs, &rows, 3).is_empty());
    let rows = [item(1, "选择「预演」"), item(2, "按「后台」模式可直接操作")];
    assert!(!dependency_doubts(&qs, &rows, 2).is_empty());
    let rows = [
        item(1, "选择「预演」"),
        item(2, "请在「系统设置」中授予读取权限"),
    ];
    assert!(dependency_doubts(&qs, &rows, 2).is_empty());
}

#[test]
fn remote_outcome_is_not_a_result_of_the_local_choice() {
    let qs = [
        "接什么服务？",
        "按你选的接法，能保证截图不出本机吗，发出去再点停止能收回吗？",
    ];
    let check = |s: &str| dependency_doubts(&qs, &[item(1, "另接本机图文服务"), item(2, s)], 2);
    assert!(!check("远程服务会收到图片，本机服务也可能向外转发").is_empty());
    for a in [
        "本机服务可能转发，停止无法收回",
        "如果改用远程服务会收到图片",
        "不能断言远程服务会收到图片",
        "本机服务可能转给远程服务",
    ] {
        assert!(check(a).is_empty(), "{a}");
    }
    assert!(
        dependency_doubts(
            &["哪种服务？", "远程会收到什么？"],
            &[item(1, "本机服务"), item(2, "远程服务会收到图片")],
            2
        )
        .is_empty()
    );
}

#[test]
fn initiation_is_scoped_to_the_action() {
    let q = "我能请谁整理图谱，之后会怎样？";
    let s = ["可手动请本机模型整理，之后切换为自动聚类"];
    assert!(
        doubts(q, &["本机模型整理，之后自动聚类"], &s)
            .iter()
            .any(|x| x.contains("手动"))
    );
    assert!(doubts(q, &["手动请本机模型整理，之后自动聚类"], &s).is_empty());
    assert!(doubts("怎样导出？", &["选择导出"], &["确认后读取控件，随后导出"]).is_empty());
}

#[test]
fn local_prerequisites_are_not_inferred_from_the_quote_alone() {
    let q = "选哪种模式，它要怎么查看主窗口？";
    let s = [
        "「预演」可以在确认后读取控件，只展示写入计划",
        "可用动作取决于应用公开的辅助功能控件",
    ];
    let alerts = doubts(q, &["选择预演，读取控件"], &s);
    assert!(alerts.iter().any(|a| a.contains("确认")), "{alerts:?}");
    assert!(alerts.iter().any(|a| a.contains("公开")), "{alerts:?}");
    assert!(doubts(q, &["选择预演", "确认后读取应用公开的控件"], &s).is_empty());
    assert!(doubts("怎么删除？", &["点击删除"], &["确认后读取控件"]).is_empty());
    let q = "能保证截图不出本机吗，发出去再点停止能收回吗？";
    let s = ["本机服务也可能向外转发", "停止不会收回已发送的内容"];
    assert!(
        doubts(q, &["本机服务也可能向外转发，不能保证"], &s)
            .iter()
            .any(|x| x.contains("收回"))
    );
    assert!(doubts(q, &["本机服务不能保证不转发", "停止无法收回"], &s).is_empty());
}

#[test]
fn conditions_may_be_answered_separately_within_the_same_question() {
    let q = "预览选哪种服务，能读取什么？";
    let src = "实测导入成功，指南说明只需预览时请选择本机服务，确认后读取应用公开的控件";
    let mut first = item(1, "只需预览时请选择本机服务。");
    first.quote = "只需预览时请选择本机服务".into();
    let mut then = item(1, "确认后可以读取应用公开的控件。");
    then.quote = "确认后读取应用公开的控件".into();
    assert!(answers::doubts(q, &[&first, &then], &[src]).is_empty());
    then.source = 2;
    assert!(!answers::doubts(q, &[&first, &then], &[src, &then.quote]).is_empty());
    then.source = 1;
    then.text = "读取应用公开的控件。".into();
    assert!(!answers::doubts(q, &[&first, &then], &[src]).is_empty());
}

#[test]
fn joined_confirmation_and_referenced_control_are_checked_in_context() {
    let mut row = item(1, "只需预览时请选择本机服务，确认后可读取应用公开的控件。");
    row.quote = "只需预览时请选择本机服务，确认后读取应用公开的控件".into();
    let src = "实测导入成功，使用指南说明只需预览时请选择本机服务，确认后读取应用公开的控件。";
    assert!(answers::doubts("预览选哪种服务，能读取什么？", &[&row], &[src]).is_empty());
    row.text = "只需预览时选本机服务，可读取控件。".into();
    assert!(!answers::doubts("预览选哪种服务，能读取什么？", &[&row], &[src]).is_empty());
    let source = ["点「最早」打开上年 12 月 22 日交付，核对记录后标为已阅"];
    assert!(
        doubts("按指南点哪个按钮？", &["点「最早」"], &source)
            .iter()
            .any(|x| x.contains("指南"))
    );
    assert!(doubts("实测点哪个按钮？", &["点「最早」"], &source).is_empty());
    let q = "应选哪种模式？";
    let s = ["核对接收方，点「只发文字并翻译」后才发送识别文字"];
    assert!(
        doubts(q, &["选「只发文字并翻译」模式"], &s)
            .iter()
            .any(|x| x.contains("按钮"))
    );
    assert!(doubts(q, &["选择「文字快译」模式，再点「只发文字并翻译」"], &s).is_empty());
    assert!(
        doubts(
            q,
            &["选择「仅预览」模式"],
            &["点击「仅预览」模式后才显示控件"]
        )
        .is_empty()
    );
}

#[test]
fn preserve_the_environment_and_intermediate_steps_of_an_observation() {
    let q = "验收记录中实际在哪个系统开关过登录启动？";
    let s = ["Linux 在隔离目录打开、核对并关闭登录启动"];
    let flags = doubts(q, &["Linux 核对并关闭了登录启动"], &s);
    for term in ["打开", "隔离目录"] {
        assert!(flags.iter().any(|m| m.contains(term)), "{flags:?}");
    }
    assert!(doubts(q, &["Linux 在隔离目录开启、检查并关掉登录启动"], &s).is_empty());
    assert!(doubts("登录启动开关默认是什么状态？", &["关闭"], &s).is_empty());
    let s = ["验收时在测试环境创建、核对并删除订单"];
    assert!(
        doubts("实际如何处理订单？", &["在测试环境创建并删除订单"], &s)
            .iter()
            .any(|s| s.contains("核对"))
    );
    assert!(doubts("实际如何处理账户？", &["创建并删除账户"], &s).is_empty());
}
