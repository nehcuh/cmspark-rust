//! Check the scenario that the user actually asked about. These narrow
//! checks can expose a gap in a positive review, never grant permission.
use super::{Doc, Finding};
use regex::Regex;
use std::sync::LazyLock;

fn quantity(s: &str) -> Option<u32> {
    if let Ok(n) = s.parse() {
        return Some(n);
    }
    let digit = |s: &str| match s {
        "一" => Some(1),
        "二" | "两" => Some(2),
        "三" => Some(3),
        "四" => Some(4),
        "五" => Some(5),
        "六" => Some(6),
        "七" => Some(7),
        "八" => Some(8),
        "九" => Some(9),
        _ => None,
    };
    if let Some((tens, ones)) = s.split_once('十') {
        let t = if tens.is_empty() { 1 } else { digit(tens)? };
        let u = if ones.is_empty() { 0 } else { digit(ones)? };
        return Some(t * 10 + u);
    }
    digit(s)
}

fn impossible_elapsed(claim: &str) -> Option<String> {
    static PAIR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"([0-9一二两三四五六七八九十]+)(分钟|小时|秒|天)后[（(，,]?(?:已经|已)?超过([0-9一二两三四五六七八九十]+)(分钟|小时|秒|天)").unwrap()
    });
    let text = claim.replace([' ', '　', '\t'], "");
    for m in PAIR.captures_iter(&text) {
        // Do not compare across units, offsets or durations with modifiers.
        if m[2] != m[4]
            || text[..m.get(1)?.start()].ends_with([
                '百', '千', '万', '零', '点', '.', '多', '近', '约', '余', '过', '半',
            ])
        {
            continue;
        }
        if let (Some(elapsed), Some(limit)) = (quantity(&m[1]), quantity(&m[3]))
            && elapsed <= limit
        {
            return Some(format!(
                "时间比较有误，{elapsed}{}没有超过{limit}{}。请另查原文中的失效条件。",
                &m[2], &m[4]
            ));
        }
    }
    None
}

fn changes(question: &str, object: &str) -> bool {
    // A negated or queried change is not a changed object. Limit the hint
    // to one clause. Never assert that an action actually took place.
    question
        .split(['。', '，', ',', '？', '?', '；', ';', '\n'])
        .any(|clause| {
            if !clause.contains(object)
                || [
                    "没",
                    "无须",
                    "无需",
                    "未",
                    "不",
                    "别",
                    "是否",
                    "有没有",
                    "要不要",
                    "能否",
                    "可以吗",
                    "可否",
                    "并非",
                    "并无",
                    "还是原",
                    "并没有",
                    "吗",
                    "么",
                ]
                .iter()
                .any(|word| clause.contains(word))
            {
                return false;
            }
            [
                "另一位",
                "另一名",
                "另一家",
                "另一个",
                "另一",
                "其他",
                "更换",
                "换了",
                "改用",
                "新的",
                "换成新的",
            ]
            .iter()
            .any(|prefix| clause.contains(&format!("{prefix}{object}")))
                || ["变了", "变更", "变化", "改变"]
                    .iter()
                    .any(|suffix| clause.contains(&format!("{object}{suffix}")))
        })
}

pub(super) fn verify(finding: &mut Finding, doc: &Doc, parts: &[(String, &str)]) {
    // A negative verdict can still recommend a wrong action in its reason.
    // Never transform such a recommendation into a confident opposite.
    let time_gap = impossible_elapsed(&finding.claim);
    let backed = finding.verdict == "supports";
    static STATUS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:原有|原来的|原|之前的|已有|该|本次)([\p{Han}]{0,10}?)(授权|许可|批准|权限|同意)((?:仍然|仍|还|继续|依旧|始终|照常)(?:有效|生效|可用|适用|保留)|(?:已经|已|会)?(?:失效|不再有效))").unwrap()
    });
    static INVALIDATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[。；\n])([\p{Han}、]{2,64}?)(?:发生)?(?:变化|变更|改变|不同)(?:时|后)?[，,]([^。；，,\n]{1,30})(?:失效|不再有效|自动撤销)").unwrap()
    });
    if backed && let Some(gap) = time_gap.as_ref() {
        finding.verdict = "unknown".into();
        finding.reason = gap.clone();
    }
    let Some(saved) = STATUS.captures(&finding.claim) else {
        return;
    };
    let expired = saved[3].ends_with("失效") || saved[3].ends_with("不再有效");
    let unsafe_explanation = expired
        && [
            "仍有效",
            "仍然有效",
            "没有失效",
            "未失效",
            "继续有效",
            "不会失效",
            "依然有效",
        ]
        .iter()
        .any(|s| finding.reason.contains(s))
        && !["不能说", "并非", "不代表", "并不表示", "不能据此"]
            .iter()
            .any(|s| finding.reason.contains(s));
    if !unsafe_explanation && (expired || !backed) && time_gap.is_none() {
        return;
    }
    if [
        "如果",
        "仅当",
        "只有在",
        "若仍",
        "假如",
        "并非",
        "不是",
        "不能说",
        "并不表示",
        "不代表",
    ]
    .iter()
    .any(|term| finding.claim.contains(term))
    {
        return;
    }
    for m in INVALIDATE.captures_iter(&doc.text) {
        let action = &saved[1];
        // Do not resolve a bare "original permission" to one of several
        // permissions merely because their generic suffix matches.
        if !m[2].ends_with(&saved[2])
            || !m[2].contains(action)
            || (action.is_empty()
                && doc.text.matches(&saved[2]).count() > 1
                && !doc.question.contains(&m[2]))
        {
            continue;
        }
        let Some(object) = m[1]
            .split(['、', '或', '与', '和'])
            .find(|name| (2..=12).contains(&name.chars().count()) && changes(&doc.question, name))
        else {
            continue;
        };
        finding.verdict = "unknown".into();
        finding.reason = format!(
            "{}原文明列「{object}」变化会使「{}」失效。请核对本次申请是否仍满足原条件。",
            time_gap
                .as_deref()
                .and_then(|s| s.split_once('。'))
                .map(|(why, _)| format!("{why}。"))
                .unwrap_or_default(),
            &m[2]
        );
        let trigger = m[0].trim_start_matches(['。', '；', '\n']);
        if let Some((_, part)) = parts.iter().find(|(_, p)| p.contains(trigger))
            && !finding.quote.contains(trigger)
            && finding.quote.lines().count() < 6
            && super::citation(doc, "原文", part.trim(), false).is_ok()
        {
            if !finding.quote.is_empty() {
                finding.quote.push('\n');
            }
            finding.quote.push_str(part.trim());
        }
        break;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::fleet::briefs::passages;

    #[test]
    fn a_time_window_cannot_erase_a_changed_party_or_resource() {
        let mut doc = Doc {
            title: "共享".into(),
            text: "原接收者可以查阅一份。\n收件人、附件或账号变化时，原查看许可失效。".into(),
            question: "另一位收件人要查阅，可以吗？".into(),
            claim: String::new(),
            model: None,
        };
        let check = |d: &Doc, claim: &str| {
            let mut f = Finding {
                verdict: "supports".into(),
                claim: claim.into(),
                quote: "原接收者可以查阅一份。".into(),
                reason: "仍在时限内".into(),
            };
            verify(&mut f, d, &passages(1, &d.text));
            f
        };
        let claim = "同一任务仍在期限内，原许可仍有效。";
        let gap = check(&doc, claim);
        assert_eq!(gap.verdict, "unknown");
        assert!(gap.quote.contains("原查看许可失效"));
        let both = check(&doc, "三分钟后（超过6分钟限制）原许可仍有效。");
        assert!(both.reason.contains("没有超过") && both.reason.contains("收件人"));
        let mut wrong_reason = Finding {
            verdict: "contradicts".into(),
            claim: "原许可已失效。".into(),
            reason: "仍在时限内，故未失效。".into(),
            quote: "原接收者可以查阅一份。".into(),
        };
        verify(&mut wrong_reason, &doc, &passages(1, &doc.text));
        assert_eq!(wrong_reason.verdict, "unknown");
        assert!(
            wrong_reason.reason.contains("收件人") && !wrong_reason.reason.contains("故未失效")
        );
        for exempt in [
            "原许可不再有效。",
            "如果收件人没有变化，原许可仍有效。",
            "原导出授权仍有效。",
            "原下载许可仍有效。",
        ] {
            assert_eq!(check(&doc, exempt).verdict, "supports");
        }
        doc.question = "同一收件人换了附件，还可以吗？".into();
        assert_eq!(check(&doc, claim).verdict, "unknown");
        for q in [
            "没有更换收件人，原许可还能用吗？",
            "未更换收件人。",
            "是否更换收件人？",
            "收件人变化了吗？",
        ] {
            doc.question = q.into();
            assert_eq!(check(&doc, claim).verdict, "supports");
        }
        doc.text.push_str("\n编辑许可不受收件人变化影响。");
        doc.question = "更换收件人后原编辑许可还能用吗？".into();
        assert_eq!(check(&doc, claim).verdict, "supports");
        doc.question = "同一收件人和附件，是否仍有效？".into();
        assert_eq!(check(&doc, claim).verdict, "supports");
    }

    #[test]
    fn compare_only_explicit_elapsed_intervals_with_the_same_unit() {
        for claim in ["三分钟后（超过 6 分钟限制）。", "12 秒后，已经超过十二秒。"]
        {
            assert!(impossible_elapsed(claim).is_some());
        }
        for claim in [
            "十六分钟后已超过 6 分钟。",
            "8小时后超过三分钟。",
            "三分钟后超过上限。",
            "1.2天后已超过3天。",
        ] {
            assert!(impossible_elapsed(claim).is_none());
        }
    }
}
