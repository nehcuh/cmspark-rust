//! A true quotation about one action can be a false answer about another.
//! Check only locally identifiable alternatives. Unrelated steps can coexist
//! (e.g. previewing a change before saving it).
use regex::{Regex, RegexSet};
use std::sync::LazyLock;

// Family, display name and equivalent wording. A generic “改成…” doesn't
// identify what changed, so never infer a particular template or document.
type Action = (&'static str, &'static str, &'static str);
const ACTIONS: &[Action] = &[
    (
        "编辑",
        "更改",
        r"(?:换|更改|修改|变更|调整|切换|替换)(?:本场|通用|默认)?(?:模板|设置|配置|方案)|(?:模板|设置|配置|方案)(?:变更|更换|切换)|改为|改成|换成|切换为",
    ),
    (
        "编辑",
        "保存",
        r"保存(?:至|到)?(?:本场|本次|当前|会议|配置|设置|方案|模板|并生成)|保存[时后前」”]",
    ),
    (
        "运行",
        "重跑",
        r"重跑|重新运行|全部重做|全部重试|从头(?:重做|运行)",
    ),
    ("运行", "补做", r"补做|补跑|只补|仅补|只重试失败|仅重试失败"),
    (
        "资料",
        "清除选择",
        r"(?:取消|清除|清空)(?:本次|当前|所有)?(?:勾选|选择|选中项|引用)",
    ),
    (
        "资料",
        "撤销授权",
        r"(?:撤销|取消|收回|撤回|关闭)(?:原|该|数据|本次)?(?:授权|权限)|撤权",
    ),
    (
        "发送",
        "首次发送",
        r"首发|首次发送|首轮发送|第一次发送|第[1一]轮发",
    ),
    (
        "发送",
        "追问",
        r"追问|再次提问|后续提问|第二次发送|第[2二]轮发",
    ),
    ("文件", "导出", r"导出"),
    ("文件", "导入", r"导入"),
    ("记录", "归档", r"归档(?:对话|记录|会话|[时后前」”])"),
    ("记录", "删除", r"删除(?:对话|记录|会话|[时后前」”])"),
    ("程序", "预览", r"预览(?:启动配置|配置|参数|[时后前」”])"),
    ("程序", "启动", r"启动(?:程序|服务|脚本|[时后前」”])"),
];
static ACTIONS_IN: LazyLock<RegexSet> =
    LazyLock::new(|| RegexSet::new(ACTIONS.iter().map(|a| a.2)).unwrap());
static DENIED: LazyLock<Regex> = LazyLock::new(|| {
    let actions = ACTIONS.iter().map(|a| a.2).collect::<Vec<_>>().join("|");
    Regex::new(&format!(
        r"(?:不|未|无须|没|不用|禁止|不必)(?:再|能|会|可|得|曾|执行|自动|单独|主动|允许|触发|影响){{0,3}}(?:{actions})"
    ))
    .unwrap()
});
static CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:点击?|按下|选择)\s*[「“]([^」”\n]{1,28})[」”]").unwrap());

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Unknown,
    One(Action),
    Several,
}

fn scope(text: &str) -> Scope {
    let matches = ACTIONS_IN.matches(text);
    // In “导入时，请核对导出文件的格式” the export describes the file.
    // Leave that noun phrase out so the explicit trigger can own the check.
    let mut indices = matches.iter().filter(|&i| {
        let (family, name, _) = ACTIONS[i];
        family != "文件"
            || text.match_indices(name).any(|(pos, _)| {
                let tail = text[pos + name.len()..].trim_start();
                !tail.starts_with("文件的") && !tail.starts_with("的文件")
            })
    });
    match (indices.next(), indices.next()) {
        (None, _) => Scope::Unknown,
        (Some(i), None) => Scope::One(ACTIONS[i]),
        _ => Scope::Several,
    }
}

fn contrast(text: &str) -> bool {
    [
        "而非",
        "而是",
        "并非",
        "不是",
        "不应",
        "不要",
        "不需",
        "无需",
        "没有",
        "并未",
        "尚未",
        "不代表",
        "不同于",
        "不适用",
        "不能",
        "无法",
        "未说明",
        "不确定",
        "待核实",
        "缺少依据",
    ]
    .iter()
    .any(|marker| text.contains(marker))
        || DENIED.is_match(text)
}

// Look left, never borrowing a later operation or crossing a record boundary.
// In “导出时只需甲，导入时需要乙” it is the second trigger that owns 乙.
const BOUNDARY: [char; 6] = ['。', '；', ';', '！', '？', '|'];

fn owner(span: &str, quote: &str) -> Scope {
    if quote.contains(BOUNDARY) || contrast(quote) || scope(quote) == Scope::Several {
        return Scope::Several;
    }
    // Keep the left edge of the citation attached to the original clause:
    // “未” or half of a button label may be just outside the quotation.
    for clause in span.rsplit(['，', ',']).take(3) {
        let action = scope(clause);
        if action != Scope::Unknown {
            return if contrast(clause) {
                Scope::Several
            } else {
                action
            };
        }
    }
    Scope::Unknown
}

fn button(text: &str) -> Option<&str> {
    let mut buttons = CONTROL.captures_iter(text);
    let first = buttons.next()?.get(1)?.as_str().trim();
    buttons.next().is_none().then_some(first)
}

enum Finding {
    Conflict(String),
    Review(String),
}

fn assess(question: &str, answer: &str, quote: &str, source: &str) -> Option<Finding> {
    let literal = quote.trim();
    let quote = literal.trim_end_matches(BOUNDARY);
    if quote.is_empty() || contrast(answer) {
        return None;
    }
    // A row with an explicit subject can address one side of a comparison.
    // Do not guess which action an elliptical reply to several questions means.
    let asked = if question.matches(['？', '?']).count() > 1 || contrast(question) {
        Scope::Several
    } else {
        scope(question)
    };
    let stated = scope(answer);
    let expected = if stated == Scope::Unknown {
        asked
    } else {
        stated
    };
    let control = button(question);
    if expected == Scope::Several || (expected == Scope::Unknown && control.is_none()) {
        return None;
    }
    let mut owners = Vec::new();
    let mut other_button = false;
    for paragraph in source
        .split(char::is_control)
        .flat_map(|s| s.split("REDACTED"))
        .flat_map(|s| s.split("【已截断】"))
    {
        for (pos, _) in paragraph.match_indices(literal) {
            let prefix = paragraph[..pos].rsplit(BOUNDARY).next()?;
            let span = &paragraph[pos - prefix.len()..pos + quote.len()];
            let found = owner(span, quote);
            if !owners.contains(&found) {
                owners.push(found);
            }
            if let Some(wanted) = control
                && let Some(actual) = button(span)
                && wanted != actual
                && (found != expected || expected == Scope::Unknown)
            {
                other_button = true;
            }
        }
    }
    if owners.is_empty() {
        return None;
    }
    if let Scope::One((family, name, _)) = expected {
        for &found in &owners {
            if let Scope::One((group, other, _)) = found
                && family == group
                && found != expected
            {
                if owners.len() > 1 {
                    return Some(Finding::Review(format!(
                        "相同引文出现在不同操作下，请核对「{name}」对应的位置。"
                    )));
                }
                return Some(Finding::Conflict(format!(
                    "引文对应「{other}」，无法证明「{name}」的结果。请核对触发操作。"
                )));
            }
        }
        if let Scope::One((group, target, _)) = asked
            && family == group
            && asked != expected
        {
            return Some(Finding::Review(format!(
                "需核对「{target}」，答复写的是「{name}」。"
            )));
        }
    }
    other_button.then(|| Finding::Review("问题和引文中的按钮名称不同，请核对触发操作。".into()))
}

pub(crate) fn check(question: &str, answer: &str, quote: &str, source: &str) -> Result<(), String> {
    match assess(question, answer, quote, source) {
        Some(Finding::Conflict(reason)) => Err(reason),
        _ => Ok(()),
    }
}

pub(crate) fn doubt(question: &str, answer: &str, quote: &str, source: &str) -> Option<String> {
    assess(question, answer, quote, source).map(|finding| match finding {
        Finding::Review(reason) | Finding::Conflict(reason) => reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_a_meeting_cannot_supply_the_checks_for_switching_templates() {
        let source = "点「保存本场并生成…」会先保存，再核对接收模型、分段数和所选材料。后续修改通用模板不会覆盖已保存的本场设置。";
        let q = "若改成决策评审，要确认什么，从哪段重做？";
        let a = "要确认接收模型、分段数和所选材料";
        let quote = "接收模型、分段数和所选材料";
        let reason = check(q, a, quote, source).unwrap_err();
        assert!(reason.contains("保存") && reason.contains("更改"));
        assert_eq!(doubt(q, a, quote, source), Some(reason));
        assert!(check("更换模板时确认什么？", a, quote, source).is_err());
        assert!(doubt("保存本次会议要确认什么？", a, quote, source).is_none());
        assert!(check(q, "从第一段开始", "替换旧稿", "更改模板时，需替换旧稿").is_ok());
    }

    #[test]
    fn file_modifier_does_not_override_an_explicit_trigger() {
        let q = "导入时要核对什么？";
        let a = "导入时核对文件的格式";
        let s = "导入时，请核对导出文件的格式";
        assert_eq!(doubt(q, a, "文件的格式", s), None);
        assert!(check(q, a, "文件的格式", s).is_ok());
        assert!(check("导出时要核对什么？", "核对文件的格式", "文件的格式", s).is_err());
        let distinct = "导入时检查甲，导出时检查乙";
        assert!(check(q, "检查乙", "检查乙", distinct).is_err());
        assert!(check(q, "检查甲", "检查甲", distinct).is_ok());
    }

    #[test]
    fn local_owner_beats_another_step_in_the_same_file() {
        let s = "重新运行时检查甲，补做时检查乙。";
        assert!(check("补跑时检查什么？", "检查甲", "检查甲", s).is_err());
        assert!(doubt("只重试失败项检查什么？", "检查乙", "检查乙", s).is_none());
        let q = "重跑和补做各检查什么？";
        assert!(check(q, "重跑时检查乙", "检查乙", s).is_err());
        assert!(check(q, "补做时检查乙", "检查乙", s).is_ok());
        assert!(check(q, "检查乙", "检查乙", s).is_ok());
        assert!(check(q, "重跑检查甲，补做检查乙", "检查乙", s).is_ok());
    }

    #[test]
    fn ambiguous_repeated_evidence_never_silently_chooses_an_event() {
        let s = "首次发送时检查正文。追问时检查正文。";
        let q = "首发检查哪些内容？";
        assert!(check(q, "检查正文", "检查正文", s).is_ok());
        assert!(
            doubt(q, "检查正文", "检查正文", s)
                .unwrap()
                .contains("不同操作")
        );
        assert!(doubt(q, "检查正文", "首次发送时检查正文", s).is_none());
        assert!(check(q, "检查正文", "追问时检查正文。", s).is_err());
    }

    #[test]
    fn no_cross_record_inference_or_negative_attribution() {
        let q = "撤权后会怎样？";
        let quote = "保留问题";
        for boundary in ["。", "；", "\n", "REDACTED", "【已截断】", "|"] {
            let source = format!("清除选择后{boundary}保留问题");
            assert_eq!(doubt(q, quote, quote, &source), None);
        }
        let s = "清除本次选择后保留问题。";
        assert!(check(q, quote, quote, s).is_err());
        assert!(check(q, "清空选择后保留问题，撤权未说明", quote, s).is_ok());
        assert!(check("不是撤权，清空选择后呢？", quote, quote, s).is_ok());
        assert!(check("清空选择后会怎样？", "不会自动撤销授权", quote, s).is_ok());
        assert!(
            check(
                "归档后会怎样？",
                "未执行删除对话操作",
                "归档后",
                "归档后仍保留。"
            )
            .is_ok()
        );
        assert!(check(q, quote, quote, "无需清除本次选择就能保留问题").is_ok());
    }

    #[test]
    fn unrecognized_button_names_only_prompt_review() {
        let s = "点「预览」后显示目录。";
        let q = "点「校验」后显示什么？";
        assert!(check(q, "目录", "显示目录", s).is_ok());
        assert!(doubt(q, "目录", "显示目录", s).unwrap().contains("按钮"));
        assert!(doubt("点「预览」会怎样？", "目录", "显示目录", s).is_none());
    }

    #[test]
    fn preserve_boundaries_at_the_start_and_end_of_clipped_quotes() {
        let q = "重跑时检查什么？";
        assert!(check(q, "检查甲", "补做时检查甲", "未补做时检查甲。").is_ok());
        assert!(check(q, "检查甲", "做时检查甲", "补做时检查甲。").is_err());
        let s = "重跑时检查甲，材料齐全。补做时检查甲。";
        assert!(check(q, "检查甲", "检查甲。", s).is_err());
        assert!(check(q, "检查甲", "检查甲，", s).is_ok());
        assert!(check(q, "检查甲", "检查甲", s).is_ok());
    }

    #[test]
    fn related_steps_are_not_automatically_the_same_event() {
        let s = "点「预览启动配置」时显示目录，启动程序后显示版本。";
        assert!(check("启动服务后显示什么？", "显示目录", "显示目录", s).is_err());
        assert!(check("启动服务后显示什么？", "显示版本", "显示版本", s).is_ok());
        assert!(doubt("保存配置后显示什么？", "显示版本", "显示版本", s).is_none());
    }
}
