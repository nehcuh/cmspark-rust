use super::super::{Item, check_operation, doubts};

fn row(quote: &str, text: &str) -> Item {
    Item {
        source: 1,
        question: Some(1),
        quote: quote.to_owned(),
        text: text.to_owned(),
    }
}

#[test]
fn opposite_switch_outcomes_need_the_correct_scope() {
    let q = "关掉主窗口的自动联网，快速对话的联网会跟着关吗？";
    let shared = "确认后两个窗口共用开关";
    let separate = "两个入口独立开关";
    let check = |src: &str, answer: &str| check_operation(&row(src, answer), src, &[q], q);
    for (s, a) in [
        (shared, "快速对话的联网不会跟着关，因为两个窗口共用开关"),
        (
            shared,
            "快速对话的联网不会跟着关，因为两个窗口共用开关。两个入口独立开关时，另一入口不会跟着关。",
        ),
        (shared, "确认后两个窗口共用开关，另一窗口不会跟着关"),
        (separate, "两个入口独立开关，另一入口也会关闭"),
        (separate, "另一个入口会跟着关"),
    ] {
        let err = check(s, a).unwrap_err();
        assert!(err.contains("第 1 问") && err.contains("原件 1"), "{err}");
    }
    for (s, a) in [
        (shared, "确认后两个窗口共用开关，另一窗口会跟着关"),
        (shared, "不能确认另一窗口不会跟着关"),
        (shared, "并非不会跟着关"),
        (shared, "另一窗口本身不会跟着关闭"),
        (shared, "关闭联网，上传任务不会跟着关"),
        (shared, "共用开关时会跟着关，独立开关时不会跟着关"),
        ("不是两个窗口共用开关", "另一个窗口不会跟着关"),
        ("旧版共用开关，新版独立开关", "新版不会跟着关"),
        (separate, "两个入口独立开关，另一个不会跟着关"),
        (separate, "是否会跟着关还不能确定"),
    ] {
        check(s, a).unwrap_or_else(|err| panic!("{a} {err}"))
    }
    for q in [
        "关闭主窗口时，另一窗口会跟着关吗？",
        "关掉一个窗口，另一窗口会跟着关吗？",
    ] {
        assert!(check_operation(&row(shared, "另一窗口不会跟着关"), shared, &[q], q).is_ok());
    }
}

#[test]
fn extra_steps_cannot_make_a_required_activation_disappear() {
    let q = "要预先打开网页吗？";
    let source = "在设置中开启「实时同步」。确认后两个窗口共用开关。选择同步目录，直接提交即可。无需预先打开网页。";
    let answer = row(
        "选择同步目录，直接提交即可",
        "无需预先打开网页，只需选择同步目录，直接提交即可",
    );
    let hint = |item: &Item, doc: &str| doubts(q, &[item], &[doc]).join("");
    let msg = hint(&answer, source);
    assert!(
        msg.contains("步骤可能漏掉前提") && msg.contains("开启「实时同步」"),
        "{msg}"
    );
    let mut also = row("开启「实时同步」", "先开启实时同步");
    assert!(doubts(q, &[&answer, &also], &[source]).is_empty());
    also.question = Some(2);
    assert!(!doubts(q, &[&answer, &also], &[source]).is_empty());
    also.question = Some(1);
    also.source = 2;
    assert!(!doubts(q, &[&answer, &also], &[source, source]).is_empty());
    for sep in ["\n", "REDACTED", "【已截断】"] {
        assert!(hint(&answer, &source.replace("。确认", &format!("。{sep}确认"))).is_empty());
    }
    for text in [
        "无需预先打开网页",
        "不能只需选择同步目录，直接提交即可",
        "开启同步后，选择同步目录提交即可",
    ] {
        assert!(hint(&row(&answer.quote, text), source).is_empty(), "{text}");
    }
    assert!(hint(&answer, &source.replace("开启", "无需开启")).is_empty());
    assert!(hint(&answer, &source.replace("开启", "例如开启")).is_empty());
    assert!(hint(&answer, &source.replace("开启", "可选开启")).is_empty());
    assert!(hint(&answer, &source.replace("开启", "可开启")).is_empty());
}

#[test]
fn guide_procedure_is_not_an_extra_requirement_for_a_narrow_answer() {
    let src = "在主窗口输入框旁开启「自动联网」，或在小猫的快速对话里点「联网」。两个入口独立开关。关闭只停止本入口的公开查询。想跳过本轮联网可选「仅对话」。选择支持工具调用的对话模型，直接提出问题即可。无需配对扩展、预先打开网页或指定来源。";
    let q = "只想做公开查询，是否需要先配对扩展或预先打开网页？";
    let mut a = row(
        "无需配对扩展",
        "只需选择支持工具调用的对话模型并直接提出问题即可",
    );
    assert!(doubts(q, &[&a], &[src]).join("").contains("自动联网"));
    a.text = "不需要。无需配对扩展或预先打开网页。".into();
    assert!(doubts(q, &[&a], &[src]).is_empty());
    a.text = "在所用入口开启联网，选择支持工具调用的对话模型并直接提出问题即可。".into();
    assert!(doubts(q, &[&a], &[src]).is_empty());
    a.text = format!("公开查询不需要配对扩展或预先打开网页。{}", a.text);
    assert!(doubts(q, &[&a], &[src]).is_empty());
    a.text = "无需开启联网，只需选择支持工具调用的对话模型并直接提出问题即可。".into();
    assert!(doubts(q, &[&a], &[src]).join("").contains("自动联网"));
}
