//! Cross-check only what the answer actually asserts. A contradiction with
//! a single explicit rule can stop a draft. A step elsewhere in the paragraph
//! may depend on context, so expose its wording locally as a hint only.
use super::{Item, LazyLock, Regex};

#[cfg(test)]
mod tests;

fn any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

static RULE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:确认后|启用后)?(?:这)?两个?(?:窗口|入口|界面|端)",
        r"(?:均|都)?(?:(共用|共享)(?:同一个?|一个)?|(?:各自)?独立(?:的)?)开关[。；;！]?$"
    ))
    .unwrap()
});

static TARGET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:(?:另一个|另一|另|第二个)(?:窗口|入口|界面|端)|另一个|另一边|另一端)?",
        r"((?:[\p{Han}a-zA-Z0-9]{1,12}的)?[\p{Han}a-zA-Z0-9]{2,12})?$"
    ))
    .unwrap()
});

static EFFECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(不会|会|也会|也不会|不会再|也|不)(?:一同|随之|同步|一起|跟着|自动)?(?:关掉|关闭|关|停用)$").unwrap()
});

static CLOSE_WINDOW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:关掉|关闭|停用)[^，,。；？]{0,12}?(?:窗口|程序|设备|应用|软件)(?:本身)?(?:后|时|了|[，,。；？]|$)").unwrap()
});

// Do not infer an effect on a different action such as closing a window,
// stopping a download or shutting down a device. Require a propagation
// question and the answer's explicit scope to match that question.
pub(super) fn check(question: &str, answer: &str, spans: &[&str]) -> Result<(), String> {
    let [span] = spans else { return Ok(()) };
    let Some(rule) = RULE.captures(span) else {
        return Ok(());
    };
    let shared = rule.get(1).is_some();
    if !any(question, &["关掉", "关闭", "停用"])
        || CLOSE_WINDOW.is_match(question)
        || !any(
            question,
            &[
                "跟着", "一起", "一同", "同步", "另一", "也会", "影响", "随之",
            ],
        )
    {
        return Ok(());
    }
    // A comparison may contain two valid opposite conclusions. Inspect
    // a branch only if its own sentence states which rule it applies.
    let mixed = any(answer, &["共用", "共享"]) && any(answer, &["独立", "分开"]);
    for sentence in answer.split(['。', '；', ';', '！', '\n']) {
        let joint = any(sentence, &["共用", "共享"]);
        let separate = any(sentence, &["独立", "分开"]);
        if mixed && (joint == separate || joint != shared) {
            continue;
        }
        if any(
            sentence,
            &[
                "是否",
                "吗",
                "？",
                "?",
                "并非",
                "未必",
                "不一定",
                "不能",
                "不代表",
                "无法判断",
                "无法确定",
                "未确认",
                "不是",
                "不适用",
                "反例",
                "错误示例",
                "尚未",
                "不确定",
                "不意味着",
                "所说的",
                "不等于",
                "不应",
                "可能",
            ],
        ) {
            continue;
        }
        for clause in sentence.split(['，', ',']).map(str::trim) {
            let Some(effect) = EFFECT.captures(clause) else {
                continue;
            };
            let subject = &clause[..effect.get(0).unwrap().start()];
            let Some(target) = TARGET.captures(subject) else {
                continue;
            };
            if let Some(named) = target.get(1) {
                let noun = named.as_str();
                if !question.contains(noun)
                    || any(
                        noun,
                        &["本身", "任务", "设备", "程序", "申请", "文件", "记录"],
                    )
                    || noun.ends_with("窗口")
                    || noun.ends_with("入口")
                    || noun.ends_with("界面")
                {
                    continue;
                }
            }
            if subject.is_empty() && !any(clause, &["随之", "一起", "跟着", "一同", "同步", "也"])
            {
                continue;
            }
            if shared == effect[1].contains('不') {
                let result = if shared {
                    "共用开关时两边会一同关闭"
                } else {
                    "独立开关时关闭一边不会让另一边一同关闭"
                };
                return Err(format!("原文“{span}”。{result}，答复把影响范围说反了。"));
            }
        }
    }
    Ok(())
}

static ACTIVATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:开启|启用|打开)\s*[「“"]([^」”"\n]{2,18})[」”"]"#).unwrap());

static ACTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"提出问题|提问|提交|保存|导出|发送|上传|下载|扫描|预览|搜索|查询|同步").unwrap()
});

fn sufficient(text: &str) -> bool {
    text.split(['。', '；', ';', '\n']).any(|s| {
        any(s, &["只需", "仅需", "就够", "就能", "即可", "就可以"])
            && !any(
                s,
                &[
                    "不是",
                    "并非",
                    "不能",
                    "不一定",
                    "无法",
                    "未必",
                    "不代表",
                    "不意味着",
                    "是否",
                    "？",
                    "?",
                ],
            )
            && ACTION.is_match(s)
    })
}

fn covers(text: &str, name: &str) -> bool {
    let mut labels = [
        name,
        &name[name.char_indices().rev().nth(1).map_or(0, |(i, _)| i)..],
    ]
    .into_iter();
    labels.any(|label| {
        text.match_indices(label).any(|(i, _)| {
            // A prior "无需配对" must not negate a later “开启…” step.
            let before = text[..i]
                .rsplit(['。', '，', ',', '；', ';', '！', '？', '\n'])
                .next()
                .unwrap_or_default()
                .trim_end_matches([' ', '「', '“', '"']);
            ["开启", "启用", "打开", "点", "点击", "已开", "先开"]
                .iter()
                .any(|v| {
                    before.strip_suffix(v).is_some_and(|p| {
                        !any(
                            p,
                            &["不用", "无需", "不必", "不需要", "别", "未", "不要", "没有"],
                        )
                    })
                })
        })
    })
}

// Look within one unredacted paragraph only. Require a unique quoted control
// and a matching terminal action. A model's extra "only ... is needed" can
// go beyond the narrow yes/no question even if the literal is correct.
pub(super) fn missing_step(
    question: &str,
    row: &Item,
    rows: &[&Item],
    source: &str,
) -> Option<String> {
    if !sufficient(&row.text) {
        return None;
    }
    let mut fragments = source
        .split(char::is_control)
        .flat_map(|s| s.split("REDACTED"))
        .flat_map(|s| s.split("【已截断】"))
        .filter(|s| s.contains(row.quote.trim()));
    let paragraph = fragments.next()?;
    if fragments.next().is_some() || paragraph.matches(row.quote.trim()).count() != 1 {
        return None;
    }
    let mut enabled = ACTIVATION.captures_iter(paragraph);
    let step = enabled.next()?;
    let control = &step[1];
    let end = step.get(0)?.end();
    let start = step.get(0)?.start();
    let before = paragraph[..start]
        .rsplit(['。', '；', ';', '！', '？'])
        .next()?;
    if enabled.next().is_some()
        || before.chars().count() > 36
        || before.trim_end().ends_with('可')
        || any(
            before,
            &[
                "无需", "无须", "可选", "取消", "禁止", "可能", "例如", "可以", "未", "不", "别",
                "建议", "如果", "假设", "若",
            ],
        )
        || covers(question, control) && any(question, &["已经", "已开", "已启", "开启后", "打开后"])
        || rows.iter().any(|i| {
            i.question == row.question && i.source == row.source && covers(&i.text, control)
        })
    {
        return None;
    }
    let follows = paragraph[end..]
        .split(['。', '；', ';', '！', '？'])
        .take(6)
        .any(|s| {
            any(s, &["即可", "就能", "就可以", "才能", "才可", "后可"])
                && ACTION.find_iter(s).any(|m| match m.as_str() {
                    "提出问题" | "提问" => any(&row.text, &["提问", "提出问题"]),
                    action => row.text.contains(action),
                })
        });
    if !follows {
        return None;
    }
    let prefix = format!("{before}{}", &paragraph[start..end]);
    Some(format!(
        "步骤可能漏掉前提。原件 {} 还写有“{prefix}”，请补上适用条件或删去多余步骤",
        row.source
    ))
}
