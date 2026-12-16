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
                "本轮仅预演。inspect 可申请只读检查，其他动作只会产生预演记录。不要声称已经操作，不要为模拟结果重试。"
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
            if self == Self::Assisted && NO_OPEN.is_match(request) {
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
                Operation::Press(Some(expected)) if !request.contains(expected) => {
                    return Err("要核对的新标记必须出自本轮用户消息。".into());
                }
                _ => {}
            }
        }
        Ok(())
    }
}

static NO_OPEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)(?:不要|不用|无需|不需要|禁止|别|勿|不可|不允许)\s*(?:再|实际|去|自动)?\s*(?:打开|启动|切换|激活|切到前台)|仅后台|(?:do not|don't|never|without)\s+(?:open|launch|switch|activate)"
).unwrap()
});

static QUERY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?i)(?:输入|填入|填写|搜索|查找|\b(?:type|enter|fill|search(?: for)?)\b)\s*[:：]?\s*(?:「([^」]+)」|“([^”]+)”|"([^"]+)"|'([^']+)')"#
).unwrap()
});

static NO_INPUT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)(?:不要|不用|无需|不需要|禁止|别|勿|不可|不允许)\s*(?:再|实际|去|自动)?\s*(?:输入|填入|填写|搜索|查找|操作|更改)|(?:只|仅)(?:读取|查看|列出|看|读)|(?:do not|don't|never|without)\s+(?:type|typing|enter|fill|search)|\bread[ -]?only\b"
).unwrap()
});
fn search_requested(request: &str, text: &str) -> bool {
    !NO_INPUT.is_match(request)
        && QUERY.captures_iter(request).any(|m| {
            m.iter()
                .skip(1)
                .flatten()
                .any(|value| value.as_str() == text)
        })
}
pub(super) fn search_count(request: &str) -> usize {
    if NO_INPUT.is_match(request) {
        return 0;
    }
    QUERY
        .find_iter(request)
        .filter(|m| {
            let matched = m.as_str().to_lowercase();
            ["输入", "填入", "填写", "type", "enter", "fill"]
                .iter()
                .any(|v| matched.starts_with(v))
        })
        .count()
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
