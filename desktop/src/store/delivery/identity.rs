//! Verify an explicit record number at the location of the quoted text.
//! A request and a delivery can share a number. Even the same kind of
//! record can be renumbered after a restart.
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

// Keep the sentence index and both positions around an ID in sync.
const KINDS: &str = concat!(
    "主窗口?|Mini|迷你窗|对话|会话|助手|请求|交付|试跑|任务|订单|工单|清单|运行|预约|",
    "录音|转写|(?:会议)?文档|笔记"
);

static RECORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)[#＃]\s*[0-9０-９]|[0-9０-９]\s*号|第\s*[一二两三四五六七八九十百零〇0-9０-９]+\s*批|(?:{KINDS})(?:号|编号|ID)?\s*[:：=]?\s*[0-9０-９]"
    )).unwrap()
});

// Preserve the entire sentence including list separators, typing and qualifiers.
// Long records still appear in the original. Do not forward partial assertions.
pub(crate) fn records(source: &str) -> Vec<&str> {
    let mut remaining = 360;
    let mut seen = BTreeSet::new();
    source
        .split(char::is_control)
        .flat_map(|s| s.split("REDACTED"))
        .flat_map(|s| s.split(['。', '；', ';', '！', '？']))
        .map(str::trim)
        .filter(|s| {
            let n = s.chars().count();
            if n > 96 || n > remaining || !RECORD.is_match(s) || !seen.insert(*s) {
                return false;
            }
            remaining -= n;
            true
        })
        .take(12)
        .collect()
}

static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9０-９]+").unwrap());
static BATCH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"第\s*([一二两三四五六七八九十百零〇0-9０-９]+)\s*批|批次\s*[:：]?\s*([0-9０-９]+)")
        .unwrap()
});

fn digits(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '０'..='９' => (b'0' + (c as u32 - '０' as u32) as u8) as char,
            _ => c,
        })
        .collect()
}

fn batch(s: &str) -> String {
    let digit = |x: &str| {
        if x.is_empty() {
            return Some(0);
        }
        if x.chars().count() != 1 {
            return None;
        }
        "零一二三四五六七八九十"
            .chars()
            .position(|c| x.starts_with(c))
    };
    let s = s.replace('两', "二").replace('〇', "零");
    if let Some((a, b)) = s.split_once('十') {
        let tens = if a.is_empty() { Some(1) } else { digit(a) };
        if let (Some(t), Some(u)) = (tens, digit(b)) {
            return (10 * t + u).to_string();
        }
    } else if let Some(n) = digit(&s) {
        return n.to_string();
    }
    digits(&s)
}

fn batches(text: &str) -> impl Iterator<Item = (usize, String)> + '_ {
    BATCH.captures_iter(text).map(|m| {
        (
            m.get(0).unwrap().start(),
            batch(m.get(1).or_else(|| m.get(2)).unwrap().as_str()),
        )
    })
}

// A batch heading can label the immediately following line. Do not
// carry a label from another message or across a redaction.
fn scope(text: &str, start: usize, end: usize) -> Option<String> {
    let suffix = text[end..].trim_start_matches([' ', '　']);
    if suffix.starts_with(['（', '('])
        && let Some((_, n)) = batches(suffix)
            .next()
            .filter(|(i, _)| matches!(suffix[..*i].trim(), "（" | "("))
    {
        return Some(n);
    }
    let left = text[..start].rsplit("REDACTED").next()?;
    let mut lines = left.rsplit(char::is_control);
    let current = lines.next()?;
    if let Some((_, n)) = batches(current).last() {
        return Some(n);
    }
    let heading = lines.next()?.trim();
    if heading.contains('·') {
        return batches(heading)
            .next()
            .filter(|(i, _)| *i == 0)
            .map(|(_, n)| n);
    }
    None
}

// Closest explicit type wins, e.g. “交付的模型请求 #5” is a request.
static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)({KINDS})(?:的?(?:会话|对话))?\s*(?:(?:的)?(?:编号|号码|号|ID))?\s*(?:为|是|[:：=])?\s*(?:第)?$"
    ))
    .unwrap()
});
static SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)^号?\s*的?\s*(?:模型|定时)?({KINDS})")).unwrap());

fn kind(name: &str) -> String {
    match name {
        "主窗口" => "主窗".into(),
        "迷你窗" => "Mini".into(),
        "会话" => "对话".into(),
        "会议文档" => "文档".into(),
        s if s.eq_ignore_ascii_case("mini") => "Mini".into(),
        s => s.into(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Action {
    operation: &'static str,
    negated: bool,
}

// Only direct predicates. In particular do not attribute a verb from a
// preceding sentence or an operation on another object to this record.
fn action(before: &str, after: &str) -> Option<Action> {
    let before = before.trim_end().trim_end_matches("同名").trim_end();
    let after = after
        .trim_start_matches([' ', '：', ':', '」', '”'])
        .trim_start_matches("做了")
        .trim_start_matches("已经")
        .trim_start_matches(['仍', '已', '被', ' ']);
    let negatives = [
        "没有", "尚未", "并未", "不会", "不再", "未能", "未", "不", "没",
    ];
    let negative = negatives.iter().find_map(|n| after.strip_prefix(n));
    let after = negative.unwrap_or(after).trim_start_matches(['被', ' ']);
    let ops = [
        "删除",
        "清理",
        "停止",
        "断开",
        "保持连接",
        "继续",
        "完成",
        "取消",
        "移除",
    ];
    let event = |op, negated| Action {
        operation: if op == "保持连接" { "继续" } else { op },
        negated,
    };
    for op in ops {
        if after.starts_with(op) {
            return Some(event(op, negative.is_some()));
        }
    }
    for op in ops {
        if let Some(prefix) = before.strip_suffix(op) {
            return Some(event(
                op,
                negatives.iter().any(|n| prefix.trim_end().ends_with(n)),
            ));
        }
    }
    None
}

#[derive(Debug)]
struct Record {
    start: usize,
    end: usize,
    id: String,
    kind: Option<String>,
    action: Option<Action>,
    batch: Option<String>,
}

fn objects(text: &str) -> Vec<Record> {
    let mut out: Vec<Record> = vec![];
    let mut list = 0;
    for m in DIGITS.find_iter(text) {
        let prior = out.last().map_or(0, |p| p.end);
        let between = &text[prior..m.start()];
        let left = between
            .rsplit(char::is_control)
            .next()
            .unwrap()
            .rsplit("REDACTED")
            .next()
            .unwrap()
            .trim_end();
        let right = text[m.end()..]
            .split(char::is_control)
            .next()
            .unwrap()
            .split("REDACTED")
            .next()
            .unwrap()
            .trim_start();
        let marked = left.ends_with(['#', '＃']);
        // A numeric prefix of an alphanumeric label is not a record number.
        if text[m.end()..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            continue;
        }
        let head = left.strip_suffix(['#', '＃']).unwrap_or(left).trim_end();
        let prefix = PREFIX.captures(head);
        let numbered = head.ends_with("编号") || head.ends_with("编号为");
        let suffix = (marked || numbered || right.starts_with('号'))
            .then(|| SUFFIX.captures(right))
            .flatten()
            // “#3 的试跑 #4” has two subjects. The trial is #4.
            .filter(|v| {
                let tail = right[v[0].len()..].trim_start();
                !tail.starts_with(['#', '＃']) && !DIGITS.find(tail).is_some_and(|m| m.start() == 0)
            });
        let parallel = !out.is_empty()
            && !between.contains(char::is_control)
            && !between.contains("REDACTED")
            && matches!(head.trim(), "、" | "," | "和" | "及" | "与");
        if !marked {
            if prefix.is_none() && suffix.is_none() && !parallel {
                continue;
            }
            if right.starts_with([
                '次', '份', '个', '项', '条', '件', '批', '步', '/', '时', '点', '年', '月', '日',
                '分', '秒', '%', '％', '段', '页', '字', '篇',
            ]) || right.starts_with("小时")
                || (right.starts_with(['.', ':', '：'])
                    && right.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
            {
                continue;
            }
        }
        if !parallel {
            list = out.len();
        }
        let kind = prefix
            .as_ref()
            .or(suffix.as_ref())
            .map(|v| kind(&v[1]))
            .or_else(|| parallel.then(|| out.last()?.kind.clone()).flatten());
        let before = prefix
            .as_ref()
            .map_or(head, |v| &head[..v.get(0).unwrap().start()]);
        let after = if prefix.is_some() {
            right
        } else {
            suffix
                .as_ref()
                .map_or(right, |v| &right[v.get(0).unwrap().end()..])
        };
        let mut event = action(before, after);
        if parallel {
            if let Some(op) = event {
                for entry in &mut out[list..] {
                    entry.action.get_or_insert(op);
                }
            } else {
                event = out[list].action;
            }
        }
        out.push(Record {
            start: m.start(),
            end: m.end(),
            id: digits(m.as_str()),
            kind,
            action: event,
            batch: scope(text, m.start(), m.end()),
        });
    }
    out
}

fn matches_type(expected: Option<&str>, actual: Option<&str>) -> bool {
    expected.is_none()
        || expected == actual
        || matches!((expected, actual), (Some("对话"), Some("主窗" | "Mini")))
}

// The question and its answer are independent inputs. Matching a valid
// quotation for a different question does not count as answering this one.
pub(crate) fn refers_to_question(question: &str, citations: &[&str]) -> bool {
    let cited: Vec<_> = citations.iter().flat_map(|s| objects(s)).collect();
    objects(question)
        .iter()
        .filter(|r| question[..r.start].trim_end().ends_with(['#', '＃']))
        .all(|expected| {
            let mut same = cited.iter().filter(|r| r.id == expected.id).peekable();
            if same.peek().is_none() {
                return false;
            }
            let mut kinds = same.filter_map(|s| s.kind.as_deref()).peekable();
            kinds.peek().is_none() || kinds.any(|k| matches_type(expected.kind.as_deref(), Some(k)))
        })
}

pub(crate) fn check(source: &str, quote: &str, text: &str) -> Result<(), String> {
    let quote = quote.trim();
    if quote.is_empty() || !source.contains(quote) {
        return Err("引文必须是原件中的连续原话。".into());
    }
    let claims = objects(text);
    let scopes: BTreeSet<_> = batches(text).map(|(_, s)| s).collect();
    if claims.is_empty() && scopes.is_empty() {
        return Ok(());
    }
    let evidence = objects(source);
    let found: BTreeSet<_> = batches(source).map(|(_, s)| s).collect();
    if !scopes.is_subset(&found) {
        return Err("引用的原件无法确认该批次，请按批次分别引用。".into());
    }
    let mut found_full = false;
    // Inspect each occurrence against the original, not the clipped text.
    // A partial match of #17 inside #170 cannot justify (or veto) #17.
    for (offset, _) in source.match_indices(quote) {
        let end = offset + quote.len();
        if evidence
            .iter()
            .any(|r| (r.start < end && r.end > end) || (r.start < offset && r.end > offset))
        {
            continue;
        }
        found_full = true;
        if claims.is_empty()
            && !scopes.iter().all(|b| {
                batches(quote).any(|(_, n)| &n == b)
                    || scope(source, offset, end).as_ref() == Some(b)
            })
        {
            return Err("引文无法确认该批次，请按批次分别引用。".into());
        }
        let refs: Vec<_> = evidence
            .iter()
            .filter(|s| s.start >= offset && s.end <= offset + quote.len())
            .collect();
        for claim in &claims {
            let matches = |r: &Record| {
                claim.id == r.id
                    && matches_type(claim.kind.as_deref(), r.kind.as_deref())
                    && (claim.batch.is_none() || claim.batch == r.batch)
            };
            let same: Vec<_> = refs.iter().copied().filter(|s| matches(s)).collect();
            let wrong_action = claim.action.is_some()
                && !same.iter().any(|s| s.action == claim.action)
                && (same.iter().any(|s| s.action.is_some())
                    || refs.iter().any(|s| s.action == claim.action));
            let ambiguous = claim.kind.is_none()
                && same
                    .iter()
                    .filter_map(|r| r.kind.as_ref())
                    .collect::<BTreeSet<_>>()
                    .len()
                    > 1;
            if same.is_empty() || wrong_action || ambiguous {
                return Err(format!(
                    "引文不能证明{} #{} 对应的批次、对象或操作。请补全包含编号和事件的原话。",
                    claim.kind.as_deref().unwrap_or("记录"),
                    claim.id
                ));
            }
        }
    }
    if !found_full {
        return Err("引文没有包含完整编号。请连同对象及完整编号一起引用。".into());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_request_and_conversation_numbers_are_not_interchangeable() {
        let quote = "主窗口 #10 和 Mini #11。只有模型请求 #2、#4 断开，定时请求 #5 保持连接。交付 #11 已暂停";
        let source = format!("第五批 · 重新核对\n{quote}");
        let accepts = |text| check(&source, quote, text).is_ok();
        assert!(accepts(
            "第5批主窗 #10、Mini #11、交付 #11，模型请求 2、4 断开，定时请求 #5 保持连接"
        ));
        assert!(accepts("交付的模型请求 #5 保持连接"));
        assert!(accepts("第 5 号请求保持连接"));
        assert!(accepts("编号为 5 的请求保持连接"));
        assert!(!accepts("交付 #5"));
        assert!(!accepts("主窗口 #11"));
        assert!(!accepts("请求 #4 保持连接，#5 断开"));
        assert!(!accepts("第5号交付"));
        assert!(!accepts("交付编号是 5"));
        assert!(!accepts("第六批交付 #11"));
        assert!(check(&source, "定时请求 #5 保持连接", "交付 #11").is_err());
    }

    #[test]
    fn meeting_materials_have_distinct_record_numbers() {
        let source = "录音 #1 的转写 #2，会议文档 #3、笔记 #4，请求 #5，交付 #6。";
        assert!(check(source, source, "录音 #1、转写 ＃２、文档 #3、4 号笔记").is_ok());
        assert!(check(source, source, "第 3 号会议文档").is_ok());
        for claim in [
            "录音 #2",
            "转写 #1",
            "文档 #4",
            "笔记 #3",
            "转写 #5",
            "笔记 #6",
        ] {
            assert!(check(source, source, claim).is_err(), "{claim}");
            assert!(!refers_to_question(claim, &[source]), "{claim}");
        }
        let shared = "录音 #1 已删除，转写 #1 未删除。";
        assert!(check(shared, shared, "转写 #1 已删除").is_err());
        assert!(check(shared, shared, "#1 已删除").is_err());
        assert_eq!(
            records("录音 1。转写编号 2。文档 3。笔记 4"),
            ["录音 1", "转写编号 2", "文档 3", "笔记 4"]
        );
    }

    #[test]
    fn a_trial_cannot_acquire_an_action_on_another_record() {
        let source = "删除同名助手 #1，另一个助手 #3 的试跑 #4 保留。清理试跑 #5，不影响 #4。";
        assert!(check(source, source, "#3 的试跑 #4 保留").is_ok());
        assert!(check(source, source, "删除助手 #1，清理试跑 #5，不影响 #4").is_ok());
        for claim in [
            "#5 删除了同名助手 #1",
            "#5 做了删除同名助手 #1 的操作",
            "删除试跑 #5",
            "试跑 #3 保留",
            "助手 #4 保留",
        ] {
            assert!(check(source, source, claim).is_err(), "{claim}");
        }
    }

    #[test]
    fn compare_predicate_and_polarity_for_the_same_number() {
        let source = "请求 #5 未取消，模型请求 #6 已取消。";
        for bad in [
            "请求 #5 已取消",
            "已取消请求 #5",
            "请求 #6 并未取消",
            "请求#6没有被取消",
        ] {
            assert!(check(source, source, bad).is_err(), "{bad}");
        }
        assert!(check(source, source, "请求#5尚未取消，已取消请求#6").is_ok());
        assert!(check("没有取消请求 #1", "请求 #1", "请求 #1 已取消").is_err());
    }

    #[test]
    fn question_needs_its_own_ids_and_explicit_types() {
        let q = "主窗 #5 和交付 #6 怎么样了？";
        assert!(refers_to_question(
            q,
            &["主窗口 ＃５ 已处理", "交付 #6 已中断"]
        ));
        assert!(!refers_to_question(q, &["主窗 #5", "请求 #6"]));
        assert!(!refers_to_question(q, &["主窗 #5", "交付 #60"]));
        assert!(!refers_to_question("请求 #1 呢？", &["请求 #2", "交付 #1"]));
        assert!(refers_to_question("第 2 项是什么？", &["其他"]));
        assert!(refers_to_question("#3 和 #4", &["助手 #3", "试跑 #4"]));
    }

    #[test]
    fn trim_and_bind_the_quote_before_any_checks() {
        let source = "交付 #9，模型请求 #17";
        assert!(check(source, "   ", "复核").is_err());
        assert!(check(source, "缺失正文", "复核").is_err());
        assert!(check(source, "  模型请求 #17  ", "交付 #17").is_err());
        assert!(check(source, "  模型请求 #17  ", "请求 #17").is_ok());
        assert!(check("试跑 #5A", "试跑 #5", "试跑 #5").is_err());
        assert!(check("试跑 #50；试跑 #5", "试跑 #5", "试跑 #5").is_ok());
        assert!(check(source, source, "编号为 17 的交付").is_err());
    }

    #[test]
    fn repeated_short_quotes_must_be_unambiguous_and_numbers_complete() {
        let source = "第一批，请求 #17 已结束。第二批，交付 #17 已结束。另有交付 #170。";
        assert!(check(source, "#17 已结束", "第二批交付 #17 已结束").is_err());
        assert!(check(source, "交付 #17 已结束", "第二批交付 #17 已结束").is_ok());
        assert!(check(source, "交付 #17 已结束", "第一批交付 #17 已结束").is_err());
        assert!(check(source, "交付 #170", "交付 #17").is_err());
        assert!(check("请求 #170", "请求 #17", "请求 #17").is_err());
        assert!(check("请求 #2 继续", "继续", "请求 #2 继续").is_err());
        assert!(check("第八批助手 #5", "助手 #5", "助手 #5（第九批）").is_err());
        assert!(check("第八批\n消息\n助手 #5", "助手 #5", "第八批助手 #5").is_err());
        assert!(check("第八批REDACTED助手 #5", "助手 #5", "第八批助手 #5").is_err());
    }

    #[test]
    fn full_width_numbers_lists_and_nonidentifiers() {
        let source = "📦第十二批主窗 ＃８，试跑 #１２，模型请求 ３、４ 断开，模型请求 ５ 继续。";
        assert!(
            check(
                source,
                source,
                "第12批主窗口 #8，试跑 #12，模型请求 #3、#4 断开，请求 5 继续"
            )
            .is_ok()
        );
        assert!(check(source, source, "试跑 ＃４").is_err());
        assert!(check(source, source, "请求 3、5 断开").is_err());
        for other in [
            "每周交付 2 次",
            "请求 2 个文件",
            "交付 12:30",
            "任务 3/4 步",
            "录音 2 小时",
            "转写 5 段",
            "转写 200 字",
            "文档 6 页",
            "笔记 3 篇",
            "共 42 份",
            "第3批",
        ] {
            assert!(objects(other).is_empty(), "{other}");
        }
    }

    #[test]
    fn index_keeps_whole_deduplicated_sentences_without_crossing_boundaries() {
        let source = format!(
            "请求 #2、#4 断开。请求 #2、#4 断开。试跑 #2REDACTED隐藏\n助手 #3；试跑 #4{}",
            "长".repeat(100)
        );
        assert_eq!(records(&source), ["请求 #2、#4 断开", "试跑 #2", "助手 #3"]);
        let many = (1..=42)
            .map(|n| format!("请求 #{n}"))
            .collect::<Vec<_>>()
            .join("。");
        assert_eq!(records(&many).len(), 12);
    }
}
