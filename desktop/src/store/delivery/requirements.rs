//! A missing qualifier is a reason to inspect a particular answer, not proof
//! of an error. These checks operate on one question's approved excerpts only.
use regex::Regex;
use std::sync::LazyLock;

mod brief;
pub(crate) use brief::{dependency_doubts, outline, parent};

fn has(text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| text.contains(w))
}

fn clauses(text: &str) -> impl Iterator<Item = &str> {
    text.split(['。', '！', '？', '；', ';', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn denied(before: &str) -> bool {
    let left = before.trim_end_matches([' ', '“', '「', '‘', '"']);
    [
        "不",
        "非",
        "未",
        "没",
        "不是",
        "并非",
        "不一定",
        "不代表",
        "不能说",
        "无法证明",
        "不能认为",
        "不能断言",
        "未说明",
        "未证明",
        "不意味着",
        "不能推断",
        "不可推断",
        "无法断定",
        "没有说",
        "没有说明",
        "没有证明",
        "不应说",
    ]
    .iter()
    .any(|neg| left.ends_with(neg))
}

fn affirmative(s: &str, cues: &[&str]) -> bool {
    cues.iter()
        .any(|cue| s.match_indices(cue).any(|(i, _)| !denied(&s[..i])))
}

fn optional(s: &str) -> bool {
    s.match_indices("可选").any(|(pos, marker)| {
        !denied(&s[..pos]) && !s[pos + marker.len()..].starts_with(['择', '取', '中'])
    }) || affirmative(
        s,
        &[
            "可取消",
            "可以取消",
            "允许取消",
            "能取消",
            "可关闭",
            "可不选",
            "可不填",
            "可跳过",
            "可去掉",
            "不是必填",
            "并非必填",
            "非必选",
            "不强制",
            "非强制",
            "不是必选",
            "无需勾选",
            "无需启用",
        ],
    )
}

// Require the restrictive reading to be explicit. “仅在文档中看到” or
// “只介绍了一个示例” scopes a report, not the action itself.
static RULE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"唯一(?:的)?(?:条件|要求|前提|方式)|",
        r"(?:仅当|只有|仅在)[^。！？；\n]{1,160}?才(?:会|能|可|允许|提供|出现|提示|显示|支持)|",
        r"(?:所有|全部|每个)[\p{Han}a-zA-Z0-9 ]{0,16}?(?:都|均)?(?:必须|需要|要求|强制)"
    ))
    .unwrap()
});

fn asserts_rule(s: &str) -> bool {
    RULE.find_iter(s).any(|m| {
        !denied(&s[..m.start()])
            && !has(
                m.as_str(),
                &[
                    "不需要",
                    "不要求",
                    "不强制",
                    "无须",
                    "无需",
                    "不用",
                    "不必",
                    "并非",
                    "不是",
                ],
            )
            && !has(
                m.as_str(),
                &["文档中", "原件中", "示例中", "材料中", "例子中", "本例中"],
            )
    })
}

fn example(source: &str, span: &str) -> bool {
    if has(
        span,
        &["示例", "例如", "举例", "比如", "举个例子", "以此为例"],
    ) {
        return true;
    }
    // Product excerpts sometimes keep the example marker on their title
    // line. Never import a marker across a message, omitted text or a
    // duplicate occurrence.
    let mut locations = source.match_indices(span);
    let Some((pos, _)) = locations.next() else {
        return false;
    };
    if locations.next().is_some() {
        return false;
    }
    source[..pos].strip_suffix('\n').is_some_and(|line| {
        let title = line.trim_end_matches('\r');
        !title.contains(['\n', '\r'])
            && !title.contains("REDACTED")
            && !title.contains("【已截断】")
            && title.chars().count() <= 60
            && title.contains('·')
            && title.trim_end().ends_with("示例")
    })
}

// Only allow a hard disagreement about an optional switch if both claims
// identify precisely the same switch, including its full name.
static SWITCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"--[a-zA-Z][a-zA-Z0-9_-]*").unwrap());

fn switch_claim(s: &str) -> Option<&str> {
    let mut flags = SWITCH.find_iter(s);
    let flag = flags.next()?;
    flags.next().is_none().then_some(flag.as_str())
}

pub(crate) fn check(answer: &str, quote: &str, source: &str) -> Result<(), String> {
    let spans = super::answers::context(source, quote);
    let [span] = spans.as_slice() else {
        return Ok(());
    };
    if span.contains(answer.trim()) {
        return Ok(());
    }
    if example(source, span)
        && !asserts_rule(span)
        && !has(
            span,
            &[
                "仅限",
                "仅支持",
                "必须",
                "唯一",
                "除非",
                "只适用",
                "仅当",
                "仅在",
                "只有",
                "一律",
                "均须",
                "仅允许",
            ],
        )
        && answer.split(['。', '；', ';', '\n']).any(|c| {
            asserts_rule(c)
                && overlap(c, "", span)
                && !has(
                    c,
                    &[
                        "无法判断",
                        "不能确定",
                        "无法确定",
                        "待核实",
                        "是否",
                        "未必",
                        "不能得出",
                        "未给出",
                        "?",
                        "？",
                        "不能证明",
                        "没说",
                        "不能据此",
                        "尚不清楚",
                        "不能断定",
                        "无法推断",
                    ],
                )
        })
    {
        return Err("引文举的是例子，无法证明这是唯一条件或通用要求。请核对适用范围。".into());
    }
    for claim in answer.split(['，', ',', '。', '；', ';', '\n']) {
        let Some(flag) = switch_claim(claim) else {
            continue;
        };
        if !has(
            claim,
            &[
                "是否",
                "吗",
                "？",
                "?",
                "未说明",
                "不能确认",
                "不能确定",
                "不能据此",
            ],
        ) && affirmative(
            claim,
            &[
                "必须勾选",
                "必须启用",
                "必选项",
                "不可取消",
                "不能取消",
                "强制开启",
            ],
        ) && !optional(claim)
            && span
                .split(['，', ',', '。', '；', ';'])
                .any(|part| switch_claim(part) == Some(flag) && optional(part))
        {
            return Err("同一参数在原文可选，答复却说必须启用。请核对是否允许取消。".into());
        }
    }
    Ok(())
}

const RECEIVE: &[&str] = &["收到", "接收", "看见", "见到", "拿到"];
const SEND: &[&str] = &[
    "发送",
    "发出",
    "发起",
    "发了",
    "发请求",
    "提交",
    "传给",
    "传递",
];
const INCLUDE: &[&str] = &[
    "含", "携带", "带上", "带了", "附带", "附上", "带有", "只带", "仅带",
];

static ONLY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:仅仅?|只|唯独)(?:会|能|可|允许|有)?(收到|接收|看见|见到|拿到|发送|发出|发起|发了|发请求|提交|传给|传递|包含|含|带|附|携带)").unwrap()
});

fn exclusive(s: &str, group: &[&str]) -> bool {
    ONLY.captures_iter(s).any(|m| {
        let pos = m.get(0).unwrap().start();
        let verb = m[1].trim_start_matches('包');
        !denied(&s[..pos]) && group.iter().any(|name| name.contains(verb))
    }) || (has(s, group)
        && has(
            s,
            &[
                "没有其他",
                "没有其它",
                "再无其他",
                "除此之外没有",
                "仅限",
                "仅有",
            ],
        ))
}

static COUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"第?\s*([0-9０-９]+|[一二两三四五六七八九十]+)\s*[次遍]").unwrap()
});

// Keep ordinals distinct from cardinality. The second request is not two
// requests, nor is the first step evidence that a step happened only once.
fn number(n: &str) -> String {
    let digits: String = n
        .chars()
        .map(|c| match c {
            '０'..='９' => (b'0' + (c as u32 - '０' as u32) as u8) as char,
            '两' => '2',
            _ => "零一二三四五六七八九"
                .chars()
                .position(|d| c == d)
                .and_then(|i| char::from_digit(i as u32, 10))
                .unwrap_or(c),
        })
        .collect();
    if let Some((tens, units)) = digits.split_once('十') {
        return format!(
            "{}{}",
            if tens.is_empty() { "1" } else { tens },
            if units.is_empty() { "0" } else { units }
        );
    }
    digits
}

fn counts(s: &str) -> impl Iterator<Item = (bool, String, &str)> {
    COUNT.captures_iter(s).filter_map(|m| {
        let span = m.get(0)?;
        if s[span.end()..].starts_with('性')
            || s[..span.start()].ends_with(['上', '下', '每', '前', '后'])
        {
            return None;
        }
        let label = span.as_str().trim();
        Some((label.starts_with('第'), number(&m[1]), label))
    })
}

// Keep a qualifier tied to a subject common to the excerpt and the
// question or answer. Ignore incidental sentence fragments.
fn overlap(s: &str, q: &str, a: &str) -> bool {
    s.char_indices()
        .zip(s.char_indices().skip(1))
        .any(|((start, x), (end, y))| {
            if !x.is_alphanumeric() || !y.is_alphanumeric() {
                return false;
            }
            let pair = &s[start..end + y.len_utf8()];
            !matches!(
                pair,
                "一次"
                    | "第一"
                    | "第二"
                    | "已经"
                    | "可以"
                    | "需要"
                    | "之后"
                    | "进行"
                    | "重新"
                    | "这个"
                    | "当前"
            ) && (q.contains(pair) || a.contains(pair))
        })
}

const CONFIRM: &[&str] = &[
    "再次确认",
    "重新确认",
    "再确认",
    "再次核对",
    "重新核对",
    "再核对",
    "二次确认",
    "重确认",
];
const EXPIRED: &[&str] = &["超时", "过期", "失效", "到期", "逾期"];

fn flag(out: &mut Vec<String>, message: String) {
    if out.len() < 3 && !out.contains(&message) {
        out.push(message);
    }
}

// One row's “可取消” does not answer a sibling row. Bind a qualifier
// to its exact switch, or to a short named subject from the question.
fn optional_gap(q: &str, a: &str, s: &str) -> Option<String> {
    let parts = |c| matches!(c, '，' | ',' | '。' | '；' | ';' | '\n');
    for part in s.split(parts).filter(|p| optional(p)) {
        let subject = switch_claim(part).or_else(|| {
            let pos = part.find(['可', '能', '允'])?;
            let name = part[..pos].trim().trim_end_matches(['均', '都']);
            ((2..=10).contains(&name.chars().count()) && q.contains(name)).then_some(name)
        });
        let Some(name) = subject else {
            if !optional(a) {
                return Some("是否可选或可以取消".into());
            }
            continue;
        };
        if a.split(parts).any(|reply| {
            optional(reply)
                && (if name.starts_with("--") {
                    SWITCH.find_iter(reply).any(|flag| flag.as_str() == name)
                } else {
                    reply.contains(name)
                } || has(reply, &["两者都", "两者均", "全部都", "二者均", "两项都"]))
        }) {
            continue;
        }
        // A separate anonymous row can still complete a single answer.
        if optional(a) && !q.contains(['和', '与', '、']) && SWITCH.find_iter(a).count() < 2 {
            continue;
        }
        let label = if name.chars().count() <= 24 {
            name
        } else {
            "该选项"
        };
        return Some(format!("“{label}”是否可选或可以取消"));
    }
    None
}

fn inspect(q: &str, a: &str, s: &str, out: &mut Vec<String>) {
    if !overlap(s, q, a) {
        return;
    }
    let mut add = |msg| flag(out, msg);
    if let Some(reason) = optional_gap(q, a, s) {
        add(reason);
    }
    if has(s, CONFIRM) {
        if has(s, EXPIRED)
            && has(q, &["等", "秒", "过期", "超时", "失效", "到期"])
            && (!has(a, CONFIRM) || !has(a, EXPIRED) && !a.contains('秒'))
        {
            add("核对过期后是否需要再次确认".into());
        } else if !has(a, CONFIRM) {
            add("核对是否需要再次确认".into());
        }
    }
    let relevant_order = has(
        q,
        &[
            "哪次",
            "第几",
            "几次",
            "为何",
            "为什么",
            "原因",
            "中止",
            "停止",
            "失败",
        ],
    );
    for (ordinal, n, label) in counts(s) {
        if ordinal && !relevant_order {
            continue;
        }
        // “共四次，第四次失败” is a single point to inspect when
        // the question is about the failure and not total attempts.
        if !ordinal
            && relevant_order
            && !has(q, &["几次", "多少次"])
            && counts(s).any(|(o, x, _)| o && x == n)
        {
            continue;
        }
        if !counts(a).any(|(o, x, _)| o == ordinal && x == n)
            && !(n == "1" && !ordinal && has(a, &["单次", "不重复", "不再重复"]))
            && label.chars().count() <= 8
        {
            add(format!("核对原文中的“{label}”"));
        }
    }
    for (group, msg) in [
        (RECEIVE, "核对是否只收到列出的内容"),
        (SEND, "核对是否只发出列出的内容"),
        (INCLUDE, "核对是否只包含列出的内容"),
    ] {
        if exclusive(s, group) && !exclusive(a, group) && (has(q, group) || has(a, group)) {
            add(msg.into());
        }
    }
}

// For conjunctions keep the adjacent words only if the same words occur
// in this question's sources. Never invent the missing value or copy details
// of an unrelated excerpt into a warning.
fn pair(q: &str, a: &str, evidence: &[&str], out: &mut Vec<String>) {
    let present = |word: &str| evidence.iter().any(|s| s.contains(word));
    for (i, sep) in q.match_indices(['和', '与', '、']) {
        let before = &q[..i];
        let after = &q[i + sep.len()..];
        let Some(left) = before
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_alphanumeric())
            .skip(1)
            .take(9)
            .map(|(j, _)| &before[j..])
            .take_while(|s| present(s))
            .last()
        else {
            continue;
        };
        let Some(right) = after
            .char_indices()
            .take_while(|(_, c)| c.is_alphanumeric())
            .skip(1)
            .take(9)
            .map(|(j, c)| &after[..j + c.len_utf8()])
            .take_while(|s| present(s))
            .last()
        else {
            continue;
        };
        let left = left.rsplit(['的', '后', '了', '时']).next().unwrap_or("");
        let right = right.trim_end_matches(['的', '后', '了', '时']);
        if left.chars().count() < 2 || right.chars().count() < 2 {
            continue;
        }
        let mentioned = |name: &str| {
            a.contains(name)
                || match name {
                    "正文" | "原文" => has(a, &["正文", "原文", "全文"]),
                    "历史" => has(a, &["此前对话", "过往消息"]),
                    _ => false,
                }
        };
        let missing = match (mentioned(left), mentioned(right)) {
            (true, false) => right,
            (false, true) => left,
            _ => continue,
        };
        flag(out, format!("核对是否还需回答“{missing}”"));
    }
}

static WHICH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:哪几|第几|多少|几)([段行单笔轮组条个份项张页])").unwrap());
static QUANTITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[0-9０-９一二两三四五六七八九十百]\s*(?:个)?([段行单笔轮组条个份项张页])").unwrap()
});

// A record of the outcome is not an instruction for reproducing it.
// Only suggest a closer look: keyboard shortcuts or contextual shorthand
// may still be sufficient, and names need not match literally.
fn requested_action(q: &str, a: &str, out: &mut Vec<String>) {
    // “导入结果如何” asks for an outcome. Keep a second request in
    // the same question, and do not suppress “导入结果如何保存”.
    let how = has(q, &["哪里点", "点哪里", "在哪儿点", "在哪点", "从哪里"])
        || ["如何", "怎么"].iter().any(|word| {
            q.match_indices(word).any(|(pos, matched)| {
                let before = q[..pos].trim_end();
                let rest = q[pos + matched.len()..].trim_start();
                let rest = if matched == "怎么" {
                    rest.strip_prefix('样').unwrap_or(rest)
                } else {
                    rest
                };
                let rest = rest.trim_start_matches(['呢', '了', '啊']).trim_start();
                let outcome = ["结果", "状态", "效果", "情况", "进展", "表现"]
                    .iter()
                    .any(|s| before.ends_with(s));
                !outcome
                    || !(rest.is_empty()
                        || rest.starts_with(['，', ',', '。', '？', '?', '！', '；', ';']))
            })
        });
    if how
        && has(
            q,
            &[
                "去掉", "删", "移除", "取消", "转入", "切换", "导入", "导出", "保存", "清空",
                "恢复", "撤销", "打开", "开启", "重做", "重试", "补做",
            ],
        )
        && !has(
            a,
            &[
                "点",
                "按",
                "选择",
                "选中",
                "键",
                "右上",
                "左上",
                "旁",
                "菜单",
                "设置",
                "入口",
                "→",
                "拖",
                "滑",
                "快捷",
                "×",
                "自动",
                "无法",
                "不能",
                "不支持",
                "未说明",
                "待核实",
                "没有提供",
            ],
        )
    {
        flag(out, "只写了操作或结果，请核对具体入口和步骤".into());
    }
    // A later destination or button is not the object of the first step.
    let target = ["，再", "，然后", "，随后", "，接着", "。再", "后再", "后点"]
        .iter()
        .filter_map(|sep| a.split_once(sep).map(|(first, _)| first))
        .min_by_key(|s| s.len())
        .unwrap_or(a);
    if has(
        q,
        &[
            "处理哪份",
            "处理哪边",
            "保留哪份",
            "保留哪边",
            "改哪份",
            "删除哪份",
        ],
    ) && !has(
        target,
        &[
            "主窗",
            "主界面",
            "侧栏",
            "对话框",
            "标签页",
            "子窗",
            "当前",
            "本地",
            "远端",
            "已有",
            "原有",
            "两份",
            "双方",
            "两边",
            "各自",
            "先前",
            "旧",
            "新",
            "第",
            "甲",
            "乙",
            "左",
            "右",
            "未说明",
            "待核实",
            "无法",
        ],
    ) && !target.to_ascii_lowercase().contains("mini")
    {
        flag(out, "请核对具体指哪一份或哪一边".into());
    }
    if has(q, &["何时", "什么时候", "哪一步", "什么操作", "什么动作"])
        && has(q, &["计数", "次数增加", "生效", "算一次"])
        && !has(
            a,
            &[
                "发送",
                "发出",
                "发起",
                "送达",
                "收到请求",
                "确认后",
                "批准后",
                "完成后",
                "提交",
                "执行",
                "保存后",
                "重启",
                "触发",
                "开始时",
                "生效时",
                "未说明",
                "待核实",
                "无法",
            ],
        )
    {
        flag(out, "请核对触发变化的实际动作".into());
    }
}

pub(crate) fn doubts(question: &str, answers: &[&str], evidence: &[&str]) -> Vec<String> {
    let answer = answers.join("\n");
    let mut out = Vec::new();
    requested_action(question, &answer, &mut out);
    pair(question, &answer, evidence, &mut out);
    for ask in WHICH.captures_iter(question) {
        let unit = &ask[1];
        let quantified = |s: &str| QUANTITY.captures_iter(s).any(|m| &m[1] == unit);
        if !quantified(&answer) && evidence.iter().any(|s| quantified(s)) {
            flag(&mut out, format!("核对“{}”的具体数量或编号", &ask[0]));
        }
    }
    for s in evidence.iter().flat_map(|text| clauses(text)) {
        inspect(question, &answer, s, &mut out);
        if out.len() == 3 {
            break;
        }
    }
    brief::missing(question, &answer, evidence, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_for_an_outcome_does_not_require_a_walkthrough() {
        for q in [
            "导入结果如何？",
            "导入状态怎么样？",
            "导入的效果如何，是否成功？",
        ] {
            let mut out = vec![];
            requested_action(q, "导入通过", &mut out);
            assert!(out.is_empty(), "{q} {out:?}");
        }
        for q in [
            "导入结果如何，怎么重试？",
            "导入结果如何保存？",
            "如何导入？",
        ] {
            let mut out = vec![];
            requested_action(q, "导入通过", &mut out);
            assert!(!out.is_empty(), "{q}");
        }
    }

    #[test]
    fn instructions_must_explain_the_action_as_well_as_the_result() {
        for (q, a, b) in [
            ("如何移除一份附件？", "移除附件即可", "按附件旁的移除键"),
            ("冲突时先处理哪边？", "先处理冲突", "先处理主窗里的草稿"),
            (
                "应先处理哪份？",
                "先处理冲突，再点在主窗口继续",
                "先处理主窗草稿，再点在主窗口继续",
            ),
            ("计数何时增加？", "到第三次增加", "实际发出时增加"),
        ] {
            assert!(!doubts(q, &[a], &[a]).is_empty());
            assert!(doubts(q, &[b], &[b]).is_empty());
        }
    }

    #[test]
    fn examples_do_not_establish_a_rule() {
        let s = "使用说明 · 扫描示例\n在甲店扫码时，表单提示使用新版本";
        let q = "扫码时，表单提示使用新版本";
        assert!(check("只有甲店扫码才会提示使用新版本", q, s).is_err());
        assert!(check("所有门店扫码都要求使用新版本", q, s).is_err());
        for text in [
            "该示例中甲店扫码时会提示使用新版本",
            "并非所有门店扫码都要求使用新版本",
            "不能据此认定只有甲店扫码才会提示",
            "仅在文档中看到甲店扫码才会提示",
            "只有甲店扫码才会提示吗？",
        ] {
            assert!(check(text, q, s).is_ok(), "{text}");
        }
        let rule = "只有甲店扫码才会提示使用新版本";
        for src in [
            "例如在甲店扫码时，表单提示使用新版本，但仅限甲店",
            "点击示例。\n扫码时，表单提示使用新版本",
            "甲店 · 扫描示例\nREDACTED扫码时，表单提示使用新版本",
            "例如在甲店扫码时，表单提示使用新版本。乙店通知扫码时，表单提示使用新版本",
        ] {
            assert!(check(rule, q, src).is_ok(), "{src}");
        }
    }

    #[test]
    fn non_mandatory_switch_is_checked_by_full_name() {
        let s = "示例中提供可取消的 `--archive` 参数";
        assert!(check("必须启用 --archive", "--archive", s).is_err());
        assert!(check("必须启用 --archive-id", "--archive", s).is_ok());
        assert!(check("并非必须启用 --archive", "--archive", s).is_ok());
        assert!(check("启用 --archive", "--archive", s).is_ok());
        assert_eq!(
            doubts("--archive 能用吗？", &["支持 --archive"], &[s]).len(),
            1
        );
        assert!(
            doubts(
                "--archive 能用吗？",
                &["支持 --archive", "该参数不是必填"],
                &[s]
            )
            .is_empty()
        );
        assert!(
            doubts(
                "--archive 能用吗？",
                &["支持 --archive"],
                &["--archive 不可取消"]
            )
            .is_empty()
        );
    }

    #[test]
    fn one_subject_does_not_supply_a_siblings_qualifier() {
        let q = "压缩和归档各自能否取消？";
        let src = ["压缩可取消", "归档可取消"];
        let hints = doubts(q, &["启用压缩", "归档可以取消"], &src);
        assert_eq!(hints, ["“压缩”是否可选或可以取消"]);
        assert!(doubts(q, &["压缩可以取消", "归档可选"], &src).is_empty());
        assert!(doubts(q, &["压缩和归档都可取消"], &src).is_empty());
        let flags = ["可选 --one", "可选 --one-more"];
        assert_eq!(
            doubts(
                "选项各有什么限制？",
                &["提供 --one", "--one-more 可选"],
                &flags
            ),
            ["“--one”是否可选或可以取消"]
        );
    }

    #[test]
    fn distinguish_send_from_receive_and_independent_conditions() {
        let q = "发了什么，收到什么？";
        let src = ["只发出申请，收到回执", "仅收到签收材料"];
        let a = ["仅发送申请，收到签收材料"];
        let hints = doubts(q, &a, &src);
        assert_eq!(hints, ["核对是否只收到列出的内容"]);
        assert!(doubts(q, &["只发了申请", "仅接收签收材料"], &src).is_empty());
        assert!(doubts(q, &["只发了申请", "收到签收材料，没有其他材料"], &src).is_empty());
        assert!(doubts(q, &["收到签收材料"], &["不只收到签收材料"]).is_empty());
        assert!(doubts("归档如何操作？", &["先选目录"], &src).is_empty());
    }

    #[test]
    fn order_frequency_and_resubmission_are_separate() {
        let q = "第一次附了什么，第二次还附吗？";
        let src = ["第一次仅见申请正文一次，第二次不附申请正文"];
        assert!(
            doubts(q, &["第一次有申请正文，第二次没有"], &src)
                .iter()
                .any(|s| s.contains("一次"))
        );
        assert!(doubts(q, &["首发只收到申请正文１次，后续不带"], &src).is_empty());
        assert!(doubts("处理了几次？", &["处理了2遍"], &["处理了两次"]).is_empty());
        assert!(
            doubts("处理了几次？", &["处理了2遍"], &["第二次处理失败"])
                .iter()
                .any(|s| s.contains("第二次"))
        );
        let q = "改参数和等待后分别怎么做？";
        let src = ["改参数和过期都要求再次确认"];
        assert!(
            doubts(q, &["改参数要再次确认"], &src)
                .iter()
                .any(|s| s.contains("过期"))
        );
        assert!(doubts(q, &["改参数、超时都得重新核对"], &src).is_empty());
    }

    #[test]
    fn questions_with_multiple_parts_can_be_covered_by_separate_rows() {
        let q = "取消后表单和脚本标记怎样了？";
        let src = ["取消后表单保留，脚本未生成启动标记"];
        assert!(
            doubts(q, &["表单保留"], &src)
                .iter()
                .any(|s| s.contains("脚本"))
        );
        assert!(doubts(q, &["表单保留", "未生成脚本标记"], &src).is_empty());
        let q = "如何续做，实测补了哪几段？";
        assert!(
            doubts(q, &["点继续"], &["共三段，补了第二段"])
                .iter()
                .any(|s| s.contains("几段"))
        );
        assert!(doubts(q, &["点继续，补了第2段"], &["共三段，补了第二段"]).is_empty());
        let noisy = "首次提交一次，再次提交两次，第三轮提交三次，第四轮提交四次";
        assert_eq!(doubts("提交次数？", &["已提交"], &[noisy, noisy]).len(), 3);
    }
}
