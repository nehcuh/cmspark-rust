//! A market question can suggest a source picker, never grant a page read.
//! Only an explicit current-page instruction enters the scoped reader.
use super::Intent;
use regex::Regex;
use std::sync::LazyLock;

const CURRENT: &str = "读取当前网页，";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MarketSource {
    Other,
    Missing,
    Current,
    Address,
    InvalidAddress,
}

fn query(text: &str) -> bool {
    // Match a whole, short question. In particular, quotes, explanations,
    // negations, pasted material and instructions after the question fail.
    static ASK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?ix)^",
            r"(?:麻烦|请问|请|帮我|帮忙|给我|能否|能不能|你|一下|联网|上网|在网上|用浏览器|用chrome)*",
            r"(?P<ask>查看|查询|查查|查|看看|看|分析|总结|了解|告诉我|搜搜|搜索|搜)?",
            r"(?:一下|一眼|下)?[，,]?",
            r"(?:今天|今日|此刻|现在|实时|目前|最新|当前|刚刚)?的?",
            r"(?:a股|港股|美股|沪深两市|沪深股市|股市|上证(?:综指|指数)|沪指|深证成指|深成指|创业板指|沪深300|科创50|恒指|恒生指数|纳指|纳斯达克指数|道指|标普500|大盘指数|大盘)",
            r"(?:今天|今日|此刻|现在|实时|目前|最新|当前|刚刚)?的?",
            r"(?:大盘|指数)?(?:的|最新|实时)?",
            r"(?:运行情况|走势|行情|表现|情况|涨跌幅?|点位|收盘价|成交量|成交额)?",
            r"(?P<question>怎么样|怎样|如何|[涨跌]了(?:多少|没|吗)|(?:报)?多少点了?|涨还是跌|是多少)?",
            r"(?:呢|吗|吧)?[。？！!?]*$"
        )).unwrap()
    });
    static TIME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("今天|今日|此刻|现在|实时|目前|最新|当前|刚刚").unwrap());
    if text.len() > 384 || text.contains(['\n', '\r']) || !TIME.is_match(text) {
        return false;
    }
    let compact = text.replace([' ', '\t', '　'], "");
    ASK.captures(&compact).is_some_and(|matched| {
        matched.name("ask").is_some()
            || compact.ends_with(['？', '?'])
            || matched.name("question").is_some()
    })
}

fn address(text: &str) -> Option<Intent> {
    let (instruction, _) = text.trim().split_once(['，', ','])?;
    Intent::detect(instruction).filter(|i| i.single_read() && i.target.is_some())
}

pub(crate) fn source(raw: &str) -> MarketSource {
    let text = raw.trim();
    if query(text) {
        return MarketSource::Missing;
    }
    let Some((instruction, request)) = text.split_once(['，', ',']) else {
        return MarketSource::Other;
    };
    let task = instruction.strip_prefix("在任务窗口");
    let Some(target) = task.unwrap_or(instruction).trim().strip_prefix("读取") else {
        return MarketSource::Other;
    };
    if !query(request.trim()) {
        return MarketSource::Other;
    }
    let target = target.trim();
    if matches!(target, "当前网页" | "当前页") && task.is_none() {
        MarketSource::Current
    } else if !target.contains("://") {
        MarketSource::Other
    } else if !target.contains(char::is_whitespace) && address(text).is_some() {
        MarketSource::Address
    } else {
        MarketSource::InvalidAddress
    }
}

pub(super) fn intent(text: &str, current: bool) -> crate::Result<Intent> {
    match source(text) {
        MarketSource::Missing if !current => Err("请先指定行情来源。".into()),
        // A question such as “今天大盘怎么样” contains 怎么. Don't let
        // the ordinary explanation heuristic turn the read into Browse.
        MarketSource::Missing | MarketSource::Current => Intent::detect(CURRENT)
            .filter(Intent::single_read)
            .ok_or_else(|| "请明确指定当前行情网页。".to_owned()),
        MarketSource::InvalidAddress => Err("请使用明确的 HTTPS 行情网址。".to_owned()),
        MarketSource::Address => {
            address(text).ok_or_else(|| "请使用明确的 HTTPS 行情网址。".to_owned())
        }
        MarketSource::Other => Ok(Intent::desktop(text)),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Goal, suggests_web};
    use super::*;

    #[test]
    fn market_questions_require_a_source_and_only_prepare_a_current_page_read() {
        for question in [
            "帮我查看下今天大盘运行情况",
            "麻烦帮我查一下今日 A 股大盘走势",
            "今天大盘怎么样？",
            "沪深300现在多少点？",
            "查询上证指数最新点位",
            "帮我联网查今天大盘行情",
            "港股今日表现如何",
            "今天大盘涨了吗？",
            "今天A股跌了吗？",
            "现在沪指多少点了？",
        ] {
            assert!(suggests_web(question), "{question}");
            assert_eq!(source(question), MarketSource::Missing, "{question}");
            assert!(intent(question, false).is_err());
            let plan = intent(question, true).unwrap();
            assert_eq!(plan.goal, Goal::Current);
            assert!(plan.target.is_none() && plan.single_read());
            assert_eq!(
                intent(&format!("{CURRENT}{question}"), false).unwrap().goal,
                Goal::Current
            );
        }
        // The Chrome panel still only recognizes explicit browser intent.
        assert!(
            Intent::panel("帮我查看下今天大盘运行情况", &[], true, false)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn explicit_market_address_uses_existing_target_validation() {
        let text = "读取 https://example.com/market，今天大盘怎么样？";
        assert!(suggests_web(text));
        let plan = intent(text, false).unwrap();
        assert_eq!(plan.goal, Goal::Read);
        assert!(plan.single_read());
        assert_eq!(plan.target.unwrap().address(), "https://example.com/market");
        for text in [
            "读取 https://example.com/market, 今天大盘怎么样？",
            "读取https://example.com/market，今天大盘怎么样？",
            "在任务窗口读取 https://example.com/market，今天大盘怎么样？",
        ] {
            let plan = intent(text, false).unwrap();
            assert!(plan.single_read() && plan.target.is_some());
            assert_eq!(plan.task_window(), text.starts_with("在任务窗口"));
        }
        assert_eq!(
            intent("读取当前网页, 今天大盘怎么样？", false)
                .unwrap()
                .goal,
            Goal::Current
        );
        for text in [
            "读取 http://example.com, 今天大盘怎么样？",
            "读取http://example.com，今天大盘怎么样？",
            "在任务窗口读取 http://example.com，今天大盘怎么样？",
            "读取 http://example.com，今天大盘怎么样？",
            "读取 https://localhost，帮我查看下今天大盘运行情况",
            "读取 https://example.com https://other.com，今天大盘怎么样？",
        ] {
            assert_eq!(source(text), MarketSource::InvalidAddress, "{text}");
            assert!(intent(text, false).is_err());
        }
    }

    #[test]
    fn market_mentions_and_offline_prompts_stay_as_text() {
        for text in [
            "今天大盘涨了。",
            "今天大盘表现",
            "帮我查看下今天大盘鸡的价格",
            "帮我查看下今天大盘运行情况，不用联网",
            "不要查今天大盘",
            "“帮我查看下今天大盘运行情况”",
            "复述：帮我查看下今天大盘运行情况",
            "请解释今天大盘走势的含义",
            "如何查询今天大盘",
            "请根据附件分析今天大盘走势",
            "帮我查昨天大盘行情",
            "帮我查看下今天大盘运行情况\n只需解释这句话",
            "帮我查看下今天的工作进展",
        ] {
            assert!(!suggests_web(text), "{text}");
            assert_eq!(source(text), MarketSource::Other);
        }
    }
}
