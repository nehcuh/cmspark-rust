//! A dependency refers to an earlier answer, never another item's receipt,
//! materials, authorization or ordinal. Keep the original schema intact.
use super::super::{answers, evidence::Item};
use super::{LazyLock, Regex, flag, has};

#[cfg(test)]
mod tests;

static PREVIOUS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:如果|若|请)?(?:按(?:照)?|根据|基于|沿用|采用|用|依照|针对)",
        r"(?:你(?:所)?(?:选|推荐|建议|确定)|所选|上述|上面|前面|前一问|上一(?:步|问)|",
        r"该(?:方法|模式|方案|选择|服务)|这(?:一|种|个)(?:方法|方式|接法|模式|选择|方案|服务))"
    ))
    .unwrap()
});
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:请)?(?:按(?:照)?|根据|基于|沿用|采用|用|依照|针对)第\s*([1-8一二三四五六七八])\s*问",
    )
    .unwrap()
});

pub(crate) fn parent(questions: &[&str], number: usize) -> Option<usize> {
    let s = questions
        .get(number.checked_sub(1)?)?
        .trim_start_matches(|c: char| {
            c.is_whitespace()
                || c.is_ascii_digit()
                || "①②③④⑤⑥⑦⑧（一二三四五六七八）()、.．-*•".contains(c)
        });
    if let Some(m) = NUMBERED.captures(s) {
        let c = m[1].chars().next()?;
        let n = "一二三四五六七八"
            .chars()
            .position(|x| x == c)
            .map(|i| i + 1)
            .or_else(|| m[1].parse().ok())?;
        return (n < number).then_some(n);
    }
    (number > 1 && PREVIOUS.is_match(s)).then(|| number - 1)
}

// Keep the context and all punctuation in the original brief. This pass
// only makes parallel asks explicit; never split a quotation or decimal.
fn asks(q: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut closing = None;
    let mut ask = false;
    for (i, c) in q.char_indices() {
        if let Some(end) = closing {
            if c == end {
                closing = None
            }
            continue;
        }
        closing = match c {
            '“' => Some('”'),
            '「' => Some('」'),
            '《' => Some('》'),
            '"' | '`' => Some(c),
            _ => None,
        };
        ask |= matches!(c, '哪' | '吗' | '谁' | '几')
            || [
                "什么",
                "怎样",
                "怎么",
                "如何",
                "多久",
                "何时",
                "是否",
                "能否",
                "多少",
                "为何",
                "可否",
                "要不要",
                "会不会",
            ]
            .iter()
            .any(|w| q[i..].starts_with(w));
        if matches!(c, '，' | ',' | '；' | ';' | '。' | '？' | '?' | '\n') {
            if c == ','
                && q[..i].ends_with(|d: char| d.is_ascii_digit())
                && q[i + 1..].starts_with(|d: char| d.is_ascii_digit())
            {
                continue;
            }
            if ask {
                parts.push(q[start..i].trim())
            }
            ask = false;
            start = i + c.len_utf8();
        }
    }
    if ask {
        parts.push(q[start..].trim())
    }
    parts
}

pub(crate) fn outline(goal: &str) -> String {
    let mut qs = answers::questions(goal);
    if qs.is_empty() {
        qs.push(goal)
    }
    let mut lines = Vec::new();
    for (i, q) in qs.iter().enumerate() {
        let n = i + 1;
        let mut checks = Vec::new();
        if let Some(p) = parent(&qs, n) {
            checks.push(format!("沿用第{p}问的选择，前提未定时仅给条件结论"));
        }
        let parts = asks(q);
        if parts.len() > 1 {
            checks.push(format!("分别回答{}", parts.join("、")));
        }
        if !checks.is_empty() {
            lines.push(format!("第{n}问 {}", checks.join("。")));
        }
    }
    lines.join("\n")
}

static CHOICE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:选择|选用|采用|使用|选|按|用)[「“"]([^「」“”"\n]{1,24})[」”"]"#).unwrap()
});

// Restrict this to a clear switch of provider or an explicit named
// selection. A comparison, hypothetical or a new question isn't a switch.
pub(crate) fn dependency_doubts(questions: &[&str], items: &[Item], number: usize) -> Vec<String> {
    let Some(p) = parent(questions, number) else {
        return vec![];
    };
    let answer = |n| {
        items
            .iter()
            .filter(|i| i.question == Some(n))
            .map(|i| i.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let earlier = answer(p);
    let current = answer(number);
    let selected = CHOICE.captures(&earlier);
    let remote = ["远程服务", "远程接口", "云端服务", "远程模型"];
    let local = super::clauses(&earlier).any(|s| {
        has(s, &["本机", "本地"])
            && has(s, &["服务", "接口", "连接", "模型"])
            && !has(
                s,
                &[
                    "未选择",
                    "未确定",
                    "不使用",
                    "不用",
                    "无法确定",
                    "未说明",
                    "不能确定",
                ],
            )
    }) && !has(&earlier, &remote)
        || answers::support::local_choice(&earlier);
    if earlier.is_empty()
        || (selected.is_none()
            && !local
            && has(
                &earlier,
                &[
                    "未说明",
                    "无法确定",
                    "证据不足",
                    "未选定",
                    "待核实",
                    "未明确",
                ],
            ))
    {
        return vec![format!("先核对第{p}问尚未确定的选择，再判断本问是否适用")];
    }
    for sentence in super::clauses(&current) {
        if answers::support::conditional(sentence)
            || has(
                sentence,
                &[
                    "如果",
                    "若",
                    "假如",
                    "改用",
                    "并非",
                    "不能断言",
                    "不代表",
                    "不一定",
                    "并不",
                    "不能说",
                    "不意味着",
                ],
            )
        {
            continue;
        }
        if local
            && remote.iter().any(|role| {
                sentence.split_once(role).is_some_and(|(_, tail)| {
                    [
                        "会收到",
                        "将收到",
                        "必然",
                        "一定",
                        "肯定",
                        "已收到",
                        "直接收到",
                    ]
                    .iter()
                    .any(|x| tail.starts_with(*x))
                })
            })
        {
            return vec![format!(
                "第{p}问选择本机服务，请核对本问是否套用了远程服务的结果"
            )];
        }
        if let (Some(prev), Some(now)) = (&selected, CHOICE.captures(sentence))
            && prev[1] != now[1]
            && !earlier.contains(&now[1])
        {
            return vec![format!("本问的选择与第{p}问不同，请核对适用条件")];
        }
    }
    vec![]
}

// Preserve a recorded action sequence when the user asks what actually
// happened. Suggest a check only for an observed chain with the same object.
fn observation_steps(q: &str, a: &str, s: &str, out: &mut Vec<String>) {
    if !has(
        q,
        &[
            "验收",
            "实际",
            "实测",
            "记录里",
            "记录中",
            "验证了",
            "测试了",
        ],
    ) {
        return;
    }
    static SEQUENCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"((?:[\p{Han}]{2}(?:、|并|然后|再|并且)){1,5}[\p{Han}]{2})([^，,、。；]{2,})")
            .unwrap()
    });
    let actions: &[&[&str]] = &[
        &["打开", "开启", "启用"],
        &["核对", "检查", "验证", "确认", "核验"],
        &["关闭", "关掉", "停用"],
        &["创建", "新建"],
        &["删除", "移除"],
        &["导入"],
        &["导出"],
        &["保存"],
        &["恢复", "还原"],
        &["启动"],
        &["停止"],
    ];
    for found in SEQUENCE.captures_iter(s) {
        if !super::overlap(&found[2], q, "") || !super::overlap(&found[2], a, "") {
            continue;
        }
        let steps: Vec<_> = actions
            .iter()
            .filter(|words| has(&found[1], words))
            .collect();
        if steps.len() < 2 || !steps.iter().any(|words| has(a, words)) {
            continue;
        }
        for scope in ["隔离目录", "测试环境", "沙箱", "临时目录", "隔离环境"] {
            if s[..found.get(1).unwrap().start()].contains(scope) && !a.contains(scope) {
                flag(out, format!("核对验证范围是否仅限于“{scope}”"));
            }
        }
        for words in steps {
            if !has(a, words)
                && let Some(word) = words.iter().find(|w| found[1].contains(**w))
            {
                flag(out, format!("核对实际操作中是否还包含“{word}”"));
            }
        }
    }
}

// Explicitly naming a button as a mode deserves a second look. Keep
// actual selections and clicks separate. The evidence may support both.
fn attribution(q: &str, a: &str, evidence: &[&str], out: &mut Vec<String>) {
    static AS_MODE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"[「“"]([^「」“”"\n]{1,40})[」”"](?:这一|这个|的)?模式"#).unwrap()
    });
    if q.contains("模式") {
        for m in AS_MODE.captures_iter(a) {
            let name = &m[1];
            let cited = |s: &&str| s.contains(name);
            let button = evidence.iter().filter(|s| cited(s)).any(|s| {
                s.split_once(name).is_some_and(|(prefix, tail)| {
                    let prefix = prefix.trim_end_matches(['「', '“', '"']);
                    let tail = tail.trim_start_matches(['」', '”', '"']);
                    ["点", "点击", "按下", "按"]
                        .iter()
                        .any(|v| prefix.ends_with(v))
                        && (tail.starts_with("按钮")
                            || tail.starts_with("后才")
                            || tail.starts_with("后会"))
                })
            });
            if button
                && !evidence
                    .iter()
                    .filter(|s| cited(s))
                    .any(|s| s.contains("模式"))
            {
                flag(
                    out,
                    format!("核对“{name}”是发送或操作按钮，还是要选择的模式"),
                );
            }
        }
    }
    if has(q, &["按指南", "根据指南", "按说明书", "根据使用说明"]) {
        static EVENT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?:\d{1,2}\s*月\s*\d{1,2}\s*日|\d{4}-\d\d-\d\d|本次实测|验收时|此次实测)")
                .unwrap()
        });
        if evidence.iter().any(|s| {
            EVENT.is_match(s)
                && has(s, &["点", "核对", "实测", "验收", "操作"])
                && super::overlap(s, a, "")
                && !s.contains("指南")
        }) {
            flag(
                out,
                "本问要求指南依据，请核对是否只引用了某次操作记录".into(),
            );
        }
    }
}

// Look for an omitted subrequest only when it has its own anchor in this
// question's approved spans. Missing literal overlap is never a hard error.
pub(super) fn missing(q: &str, a: &str, evidence: &[&str], out: &mut Vec<String>) {
    attribution(q, a, evidence, out);
    let parts = asks(q);
    if parts.len() > 1 {
        for part in parts {
            // Counts and direction have their own checks and aliases.
            // Don't mistake "首发" vs "第一次" for a missing ask.
            if super::counts(part).next().is_some() {
                continue;
            }
            let anchored = |text: &str| {
                super::overlap(text, part, "")
                    || [super::RECEIVE, super::SEND]
                        .iter()
                        .any(|group| has(part, group) && has(text, group))
            };
            if evidence.iter().any(|s| super::overlap(s, part, ""))
                && !anchored(a)
                && part.chars().count() <= 36
            {
                flag(out, format!("核对是否已回答“{part}”"));
            }
        }
    }
    for s in evidence.iter().flat_map(|s| super::clauses(s)) {
        if !super::overlap(s, q, a) {
            continue;
        }
        observation_steps(q, a, s, out);
        if let Some((_, action)) = s.split_once("确认后")
            && super::overlap(action.split(['，', ',']).next().unwrap_or(""), q, a)
            && !has(a, &["确认", "批准", "同意"])
        {
            flag(out, "核对是否要先确认再操作".into());
        }
        if let Some((_, scope)) = s.split_once("公开的")
            && !has(a, &["公开", "暴露", "可访问的"])
            && super::overlap(scope, a, "")
        {
            flag(out, "核对原件中的公开范围是否限制了这项操作".into());
        }
        if let Some((_, action)) = s.split_once("手动")
            && super::overlap(action.split(['，', ',']).next().unwrap_or(""), q, a)
            && !has(a, &["手动", "手工", "主动", "自行", "自己", "点击", "手选"])
        {
            flag(out, "核对这一步是否需要手动发起".into());
        }
    }
}
