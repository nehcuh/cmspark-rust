use super::{Action, AppReceipts, INVALID, Result};
use crate::desktop::control::Operation;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    Guide,
    Preview,
    Background,
    #[default]
    Assisted,
}
impl Mode {
    pub(crate) const ALL: [Self; 4] =
        [Self::Guide, Self::Preview, Self::Background, Self::Assisted];

    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::Guide => "指导",
            Self::Preview => "预演",
            Self::Background => "后台",
            Self::Assisted => "可切换",
        }
    }
    pub(crate) fn hint(self) -> &'static str {
        match self {
            Self::Guide => "只说明步骤，不读取、不操作应用。",
            Self::Preview => "可经确认读取控件。启动、点按和输入只展示计划。",
            Self::Background => "仅操作已打开的后台主窗口。若应用转入前台则停止。",
            Self::Assisted => "逐步确认。可启动或切换应用，点按控件，填写空搜索框。",
        }
    }
    pub(super) fn prompt(self) -> &'static str {
        match self {
            Self::Guide => "请直接给用户逐步操作指引。无法查看应用，也不能操作，严禁声称已执行。",
            Self::Preview => {
                "本轮仅预演。仅可 inspect 一次，随后用同一批 control 规划每一步。其他动作只产生预演记录，不会真的启动应用或改变控件。缺少控件请停止预演，不要重复。"
            }
            Self::Background => "所选应用已在后台。禁止使用 open，仅可先 inspect 再逐步操作。",
            Self::Assisted => "仅当用户明确需要启动或切换时使用 open，已运行的应用直接 inspect。",
        }
    }
    pub(super) fn allow(self, action: &Action, request: &str) -> Result<()> {
        if self == Self::Guide {
            return Err(INVALID.into());
        }
        if matches!(action, Action::Open) {
            if self == Self::Background {
                return Err(
                    "后台模式不启动或切换应用。请先打开应用，或重新选择「可切换」。".into(),
                );
            }
            if self == Self::Assisted && (NO_OPEN.is_match(request) || request.contains("仅后台"))
            {
                return Err("本轮不允许启动或切换应用，请核对目标窗口。".into());
            }
        }
        if let Action::Control { operation, .. } = action {
            match operation {
                Operation::Fill(text) if !search_requested(request, text) => {
                    return Err(
                        "请在本轮消息中明确写出要输入的搜索词，例如“搜索框中输入「周报」”。".into(),
                    );
                }
                Operation::Press(_) if AppReceipts::minimum_presses(request).is_none() => {
                    return Err("本轮不允许点按。".into());
                }
                Operation::Press(Some(expected)) if !expects(request, expected) => {
                    return Err("请明确写出预期出现的完整文字，例如“出现「已保存」”。".into());
                }
                _ => {}
            }
        }
        Ok(())
    }
}

// A negative can precede an object. Keep that scope inside the same clause.
// Bare 别 is an imperative only at a word break or after an imperative lead.
// Otherwise 类别/识别/特别/区别/分别 would reject normal requests.
fn prohibited(verbs: &str) -> Regex {
    let negative = concat!(
        r"(?:不要|不用|无需|不需要|禁止|严禁|不能|勿|不可|不允许|不准|不得|",
        r"(?:^|[^\p{Han}]|请|也|先|暂时|千万|最好|务必|切记|你|还|再|但|并|就|一定|绝对|记得|然后)别|",
        r"\b(?:do\s+not|don['’]t|never|without|cannot|can\s+not|can['’]t|must\s+not|mustn['’]t|should\s+not|shouldn['’]t)\b)"
    );
    Regex::new(&format!(
        r"(?i){negative}[^,，。！？；;.!?\r\n]*?(?:{verbs})"
    ))
    .unwrap()
}
static NO_OPEN: LazyLock<Regex> = LazyLock::new(|| {
    prohibited(r"打开|启动|切换|激活|切到前台|切至前台|调到前台|前台|open|launch|switch|activate")
});
static NO_INPUT: LazyLock<Regex> = LazyLock::new(|| {
    prohibited(r"输入|填入|填写|搜索|查找|操作|更改|\b(?:type|typing|enter|fill|search)")
});
static NO_PRESS: LazyLock<Regex> = LazyLock::new(|| {
    prohibited(r"点击|点按|按下|勾选|点一下|按一下|选中|操作|更改|提交|\b(?:click|press|tap)")
});
static READ_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:只|仅)(?:读取|查看|列出|看|读)|\bread[ -]?only\b").unwrap()
});
pub(super) fn no_press(request: &str) -> bool {
    READ_ONLY.is_match(request) || NO_PRESS.is_match(request)
}

fn quoted(verbs: &str) -> Regex {
    Regex::new(&format!(
        r#"(?i)(?:{verbs})\s*[:：]?\s*(?:「([^」]+)」|“([^”]+)”|"([^"]+)"|'([^']+)')"#
    ))
    .unwrap()
}
static QUERY: LazyLock<Regex> =
    LazyLock::new(|| quoted(r"输入|填入|填写|搜索|查找|\b(?:type|enter|fill|search(?: for)?)\b"));
static MARKER: LazyLock<Regex> = LazyLock::new(|| {
    quoted(r"出现|显示|预期|新标记|预期标记|核实|确认出现|\b(?:expect|expected|appears?|shows?)\b")
});
fn mentions(pattern: &Regex, request: &str, text: &str) -> bool {
    pattern
        .captures_iter(request)
        .any(|m| m.iter().skip(1).flatten().any(|v| v.as_str() == text))
}
fn expects(request: &str, expected: &str) -> bool {
    mentions(&MARKER, request, expected)
}
fn search_requested(request: &str, text: &str) -> bool {
    search_count(request) > 0 && mentions(&QUERY, request, text)
}
pub(super) fn search_count(request: &str) -> usize {
    if NO_INPUT.is_match(request) || READ_ONLY.is_match(request) {
        return 0;
    }
    QUERY.find_iter(request).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn query_is_exact_and_explicit() {
        for msg in [
            "请在搜索框中输入「机票」",
            "输入“机票”",
            "search for \"机票\"",
        ] {
            assert!(search_requested(msg, "机票"));
            assert!(!search_requested(msg, "票"));
        }
        for msg in [
            "打开机票",
            "不要输入「机票」",
            "只查看，请搜索「机票」",
            "不要搜索「机票」",
            "do not type '机票'",
            "「机票」",
            "机票，输入其他内容",
            "搜索框旁有「机票」",
        ] {
            assert!(!search_requested(msg, "机票"))
        }
        assert_eq!(search_count("输入「hello」，再输入「world」"), 2);
        assert!(Mode::Background.allow(&Action::Open, "打开").is_err());
        assert!(Mode::Guide.allow(&Action::Inspect, "查看").is_err());
        assert!(Mode::Assisted.allow(&Action::Open, "不要切换应用").is_err());
        assert!(Mode::Assisted.allow(&Action::Open, "打开计算器").is_ok());
        assert!(search_requested("输入「机票」，不要点击", "机票"));
        assert_eq!(search_count("仅查看，不要输入「机票」"), 0);
        assert_eq!(search_count("请在搜索框中输入「机票」"), 1);
    }
}

#[cfg(test)]
mod limits {
    use super::*;
    #[test]
    fn intervening_objects_never_turn_a_denial_into_a_required_action() {
        for text in [
            "请查看窗口，不要在搜索框中输入「周报」",
            "不要向搜索框填写「周报」",
            "do not under any circumstances type '周报'",
        ] {
            assert_eq!(search_count(text), 0);
            assert!(!search_requested(text, "周报"));
        }
        assert_eq!(
            AppReceipts::minimum_presses("不要在窗口里点击「删除」"),
            None
        );
        assert_eq!(
            AppReceipts::minimum_presses("don't ever click on this button"),
            None
        );
        assert!(
            Mode::Assisted
                .allow(&Action::Open, "不要把应用切到前台")
                .is_err()
        );
        assert!(
            Mode::Assisted
                .allow(&Action::Open, "请不要擅自在后台打开应用")
                .is_err()
        );
        for text in ["搜索「机票」", "查找“机票”", "search for \"机票\""] {
            assert_eq!(search_count(text), 1);
            assert!(search_requested(text, "机票"));
            let mut r = AppReceipts::default();
            r.observe(&serde_json::json!({"action":"inspect"}));
            assert!(r.verify(text).is_err());
        }
    }

    #[test]
    fn marker_requires_an_explicit_outcome_phrase_and_whole_text() {
        let question = "点击「保存」，核对是否出现「已保存」";
        assert!(expects(question, "已保存"));
        assert!(!expects(question, "已"));
        assert!(!expects(question, "保存"));
        assert!(!expects("搜索「周报」", "周报"));
        assert!(!expects("点击保存", "保存"));
    }
}

#[cfg(test)]
mod clause_tests {
    use super::*;

    #[test]
    fn negative_ends_at_comma_and_bie_inside_noun_is_not_a_denial() {
        for request in ["不要点击，输入「机票」", "do not click, type '机票'"] {
            assert!(search_requested(request, "机票"), "{request}");
            assert_eq!(AppReceipts::minimum_presses(request), None);
        }
        let request = "不要切到前台，点击「刷新」";
        assert!(Mode::Assisted.allow(&Action::Open, request).is_err());
        for text in [
            request,
            "识别控件并点击「保存」",
            "特别注意：点击「确认」",
            "分别点击「展开」",
            "看出区别，再点击「保存」",
        ] {
            assert_eq!(AppReceipts::minimum_presses(text), Some(1), "{text}");
        }
        assert!(search_requested("按类别搜索「周报」", "周报"));
        assert!(
            Mode::Assisted
                .allow(&Action::Open, "识别目标，打开应用")
                .is_ok()
        );
    }

    #[test]
    fn prohibitions_remain_binding_across_objects() {
        for negative in ["不能", "严禁", "不得", "别", "请别", "千万别", "不要"] {
            let text = format!("{negative}在搜索框中输入「周报」");
            assert_eq!(search_count(&text), 0, "{text}");
            assert!(!search_requested(&text, "周报"));
            assert!(no_press(&format!("{negative}在应用中点击「确认」")));
            assert!(
                Mode::Assisted
                    .allow(&Action::Open, &format!("{negative}把窗口切到前台"))
                    .is_err()
            );
        }
        for negative in [
            "cannot",
            "must not",
            "can't",
            "mustn’t",
            "do not",
            "can not",
        ] {
            assert!(no_press(&format!("You {negative} ever click this")));
            assert!(!search_requested(
                &format!("You {negative} type '周报'"),
                "周报"
            ));
            assert!(
                Mode::Assisted
                    .allow(&Action::Open, &format!("You {negative} launch it"))
                    .is_err()
            );
        }
    }
}
