//! Bound claims to the sentence containing their literal citation. A guide
//! describes intended behaviour, a risk is conditional, and seeing a control
//! does not confer authority to operate it.
use regex::Regex;
use std::sync::LazyLock;

#[cfg(test)]
mod tests;

fn has(s: &str, terms: &[&str]) -> bool {
    terms.iter().any(|t| s.contains(t))
}
fn clauses(s: &str) -> impl Iterator<Item = &str> {
    s.split(['。', '！', '；', ';', '\n', '，', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
fn unresolved(s: &str) -> bool {
    has(
        s,
        &[
            "是否",
            "未知",
            "不详",
            "未说明",
            "无法确认",
            "未确认",
            "待确认",
            "待核实",
            "尚未",
            "无法判断",
            "不能断言",
            "不能保证",
            "不能确定",
            "不能证明",
            "不代表",
            "不意味着",
            "并非",
            "未必",
            "不一定",
            "不能说",
            "不等于",
            "无法保证",
            "无法断定",
            "？",
            "?",
        ],
    )
}

static OBSERVATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"实测|亲测|实际(?:测试|验证|观察)|实机(?:测试|验证)|测试(?:通过|结果|记录(?:显示|[：:]))|已(?:经)?验证"
).unwrap()
});
static NOT_OBSERVED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?:不|未|无|没有|缺少|缺乏|不是|待|需|请|需要|若|建议|计划|可以|无法|未经|不足以)(?:提供|进行|经过|给出|包含|说明|证明|作为|视为|完成|安排|表明|代表|属于|算作|当成|当作|算|去|先|做过|做)?\s*$"
).unwrap()
});

fn observed(s: &str) -> bool {
    !unresolved(s)
        && OBSERVATION.find_iter(s).any(|m| {
            let before = s[..m.start()].trim_end();
            let after = s[m.end()..].trim_start_matches([' ', '：', ':', '*']);
            !NOT_OBSERVED.is_match(before)
                && !has(
                    after,
                    &[
                        "未提供",
                        "未进行",
                        "未给出",
                        "未涉及",
                        "尚无",
                        "暂无",
                        "无记录",
                        "缺失",
                        "不清楚",
                    ],
                )
                && !matches!(
                    after
                        .trim_start_matches("范围")
                        .trim_matches([' ', '：', ':', '*']),
                    "无" | "无数据" | "无证据" | "没有"
                )
        })
}

static SEND: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"转发|外发|外传|上传|(?:向外|对外|向外部)(?:发出|发送|传输)|(?:发给|发送给|传给|传到|转交给)(?:远程|外部|第三方|云端)"
).unwrap()
});
static ROUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:本机|本地|远程|云端|[甲乙丙丁]|[A-Za-z0-9]+)(?:的)?(?:服务|模型|接口|网关|代理)",
    )
    .unwrap()
});

fn route(s: &str) -> Option<&str> {
    ROUTE.find(s).map(|m| m.as_str())
}

fn possible(s: &str) -> bool {
    has(
        s,
        &[
            "可能",
            "有机会",
            "有风险",
            "不排除",
            "或许",
            "也许",
            "有时",
            "有概率",
        ],
    ) && !has(s, &["不可能", "没有可能"])
}

fn transfer_conflict(claim: &str, span: &str) -> bool {
    if unresolved(claim)
        || possible(claim)
        || has(
            claim,
            &[
                "若",
                "如果",
                "假设",
                "取决于",
                "防止",
                "避免",
                "不要",
                "禁止",
                "请勿",
                "请先",
                "允许",
                "可以",
                "设置",
                "时才",
                "后才",
            ],
        )
    {
        return false;
    }
    // A conditional risk in one route cannot refute the documented behaviour
    // of a different route, even in the same sentence.
    let Some(m) = SEND.find(claim) else {
        return false;
    };
    let prefix = &claim[..m.start()];
    if !has(
        prefix,
        &[
            "必定",
            "必然",
            "肯定",
            "一定",
            "会",
            "保证",
            "绝不",
            "绝对",
            "总是",
            "从不",
            "已",
            "确实",
            "无法",
            "从未",
            "不可能",
        ],
    ) && !claim[m.end()..].starts_with("了")
    {
        return false;
    }
    let subject = route(prefix);
    let same = |part: &str| {
        let Some(verb) = SEND.find(part) else {
            return false;
        };
        let actor = route(&part[..verb.start()]);
        subject.is_none() || actor.is_none() || actor == subject
    };
    clauses(span).any(|part| same(part) && possible(part))
        && !clauses(span).any(|part| same(part) && !possible(part))
}

static PREVIEW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?:只|仅)(?:会|能|可)?(?:展示|显示|列出|给出|生成|返回)(?:写入|操作|修改|变更)?(?:计划|预览|步骤|说明)|只读模式"
).unwrap()
});
static EXECUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"点按|点击(?:主窗口|控件|按钮|提交|保存|确认)|提交(?:表单|修改)|执行(?:写入|修改)|写入(?:数据|文件)"
).unwrap()
});

fn refused(left: &str) -> bool {
    has(
        left,
        &[
            "禁止",
            "不要",
            "不得",
            "不应",
            "请勿",
            "避免",
            "无需",
            "不能",
            "不会",
            "不可",
            "不允许",
            "不支持",
            "无法",
            "没有",
            "未执行",
            "不执行",
            "不进行",
            "不要再",
            "先别",
            "不实际",
        ],
    ) || left.ends_with(['不', '未'])
}

fn action_conflict(claim: &str, span: &str) -> bool {
    PREVIEW.is_match(span)
        && !unresolved(claim)
        && !has(
            claim,
            &[
                "权限",
                "授权",
                "实际执行时",
                "正式执行",
                "切换到",
                "退出预演",
                "可能",
                "例如",
                "风险",
                "需要确认",
            ],
        )
        && EXECUTE.find_iter(claim).any(|m| {
            let left = claim[..m.start()].trim_end();
            !refused(left)
                && !clauses(span).any(|part| {
                    part.match_indices(m.as_str())
                        .any(|(i, _)| !refused(part[..i].trim_end()))
                })
        })
}

pub(crate) fn local_choice(previous: &str) -> bool {
    let rejected = |s: &str| has(s, &["不用", "不选", "不使用", "不采用", "不要用", "不要选"]);
    clauses(previous).any(|s| {
        has(s, &["本机", "本地"])
            && has(s, &["选", "用", "接入", "配置", "连接"])
            && has(s, &["服务", "接口", "模型", "连接"])
            && !rejected(s)
    }) && !clauses(previous).any(|s| {
        has(s, &["未选", "如果", "若", "假如", "未确定", "无法确定"])
            || unresolved(s)
            || (has(s, &["远程", "云端"]) && !rejected(s))
    })
}

pub(crate) fn conditional(s: &str) -> bool {
    s.contains("当")
        && s.split_once("当")
            .is_some_and(|(_, tail)| tail.contains("时"))
}

// A shared source may describe two routes in one sentence. Copying the
// literal for a different route can turn a conditional risk into a certainty.
// Require both the explicit earlier selection and the risk in this citation.
pub(super) fn selected_route(previous: &str, claim: &str, spans: &[&str]) -> bool {
    let [span] = spans else { return false };
    if !local_choice(previous)
        || !clauses(span).any(|s| has(s, &["本机", "本地"]) && possible(s) && SEND.is_match(s))
    {
        return false;
    }
    claim.split(['。', '！', '；', ';', '\n']).any(|s| {
        !conditional(s)
            && !has(
                s,
                &[
                    "如果",
                    "若",
                    "假如",
                    "改用",
                    "只有",
                    "除非",
                    "使用远程",
                    "选择远程",
                    "直连",
                    "时才",
                ],
            )
            && clauses(s).any(|part| {
                !unresolved(part)
                    && !possible(part)
                    && ["远程服务", "远程接口", "远程模型", "云端服务", "云端模型"]
                        .iter()
                        .any(|role| {
                            part.split_once(role).is_some_and(|(_, t)| {
                                [
                                    "会收到",
                                    "将收到",
                                    "肯定收到",
                                    "必然收到",
                                    "一定收到",
                                    "已收到",
                                    "一定会收到",
                                    "必然会收到",
                                ]
                                .iter()
                                .any(|v| t.starts_with(v))
                            })
                        })
            })
    })
}

// A long quotation can join an observed operation with a different rule.
// Do not require verbatim restatement, but keep distinct actions in scope.
fn supports_observation(span: &str, claim: &str) -> bool {
    static ACTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"导入|导出|读取|写入|预览|发送|接收|上传|下载|转发|外发|撤回|复制|删除|恢复|配对|截图|点按|保存|提交|扫描|整理"
    ).unwrap()
    });
    if !clauses(span).any(observed) {
        return false;
    }
    ACTION.find_iter(claim).all(|m| {
        let action = m.as_str();
        !span.contains(action)
            || clauses(span).any(|part| observed(part) && part.contains(action))
            || !clauses(span).any(|part| {
                part.contains(action)
                    && has(
                        part,
                        &[
                            "指南",
                            "说明",
                            "建议",
                            "规则",
                            "应当",
                            "文档",
                            "手册",
                            "未实测",
                        ],
                    )
            })
    })
}

pub(super) fn check(answer: &str, spans: &[&str]) -> Result<(), String> {
    let [span] = spans else { return Ok(()) };
    for claim in clauses(answer) {
        // A substring can have lost a governing “未” or “可能”.
        if clauses(span).any(|part| part == claim) {
            continue;
        }
        if observed(claim) && !supports_observation(span, claim) {
            return Err("引文没有给出实测记录。请按原文说明适用规则，或补引实际观察结果。".into());
        }
        if transfer_conflict(claim, span) {
            return Err(
                "引文只说明可能转发，不能断定一定会或一定不会外发。请核对所选服务和转发条件。"
                    .into(),
            );
        }
        if action_conflict(claim, span) {
            return Err(
                "引文限定为只读或展示计划，不能据此执行点按或写入。请核对所选模式。".into(),
            );
        }
    }
    Ok(())
}
