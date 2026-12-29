//! Scope hints come from literal phrases in the current document. They
//! identify where to compare, never which verdict to accept. A heading
//! or a number alone is not an authority for the rest of the document.
use super::Finding;
use serde::Serialize;

type Parts<'a> = &'a [(String, &'a str)];

#[derive(Serialize, Debug)]
pub(super) struct Anchor {
    name: String,
    refs: Vec<String>,
    #[serde(skip)]
    kind: Kind,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Permission,
    Row,
    Label,
}

fn row_label(s: &str) -> Option<&str> {
    let (name, _) = s.trim().strip_prefix('|')?.split_once('|')?;
    let name = name.trim().trim_matches(['*', '`']);
    (name.chars().any(char::is_alphanumeric) && (2..=24).contains(&name.chars().count()))
        .then_some(name)
}

// Prefer the longest qualified name shared with the original, e.g. an
// explicit "编辑授权" rather than the more frequent bare word "授权".
pub(super) fn locate(claim: &str, parts: Parts<'_>) -> Vec<Anchor> {
    let mut out: Vec<Anchor> = vec![];
    let mut add = |name: &str, kind: Kind| {
        if out.len() == 5 || out.iter().any(|a| a.name == name) {
            return;
        }
        let refs: Vec<_> = parts
            .iter()
            .filter(|(_, t)| match kind {
                Kind::Row => row_label(t) == Some(name),
                _ => t.contains(name),
            })
            .take(4)
            .map(|(id, _)| id.clone())
            .collect();
        if !refs.is_empty() {
            out.push(Anchor {
                name: name.to_owned(),
                refs,
                kind,
            });
        }
    };
    for (_, part) in parts {
        if let Some(name) = row_label(part)
            && claim.match_indices(name).any(|(at, _)| {
                // A short role name embedded in a longer row label does
                // not refer to both. A separate mention still counts.
                !parts.iter().filter_map(|(_, s)| row_label(s)).any(|long| {
                    long.len() > name.len()
                        && claim
                            .match_indices(long)
                            .any(|(start, _)| start <= at && at + name.len() <= start + long.len())
                })
            })
        {
            add(name, Kind::Row);
        }
    }
    for suffix in ["授权", "权限", "许可", "访问权", "使用权"] {
        for (at, _) in claim.match_indices(suffix) {
            let start = claim[..at]
                .char_indices()
                .rev()
                .take_while(|(_, c)| c.is_alphanumeric())
                .take(12)
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            for &i in start.iter().rev() {
                let name = &claim[i..at + suffix.len()];
                if parts.iter().any(|(_, p)| p.contains(name)) {
                    // A generic pronoun or action is not a named permission.
                    let prefix = &claim[i..at];
                    if ![
                        "重新", "再次", "需要", "必须", "已经", "获得", "授予", "申请", "撤销",
                        "取消", "批准", "删除",
                    ]
                    .iter()
                    .any(|action| prefix.ends_with(action))
                        && !matches!(
                            prefix,
                            "本次" | "这项" | "此项" | "当前" | "已有" | "相关" | "其他" | "单独"
                        )
                    {
                        if prefix.chars().count() > 1 || matches!(prefix, "读" | "写") {
                            add(name, Kind::Permission);
                        }
                    }
                    break;
                }
            }
        }
    }
    // Let a short verbatim action point to its own location, not an
    // adjacent sentence about the lifetime of its authorisation.
    let literal = claim
        .trim()
        .trim_end_matches(['。', '；', '！', '.', ';', '!']);
    if (5..=32).contains(&literal.chars().count()) {
        add(literal, Kind::Label);
    }
    for (left, right) in [('「', '」'), ('“', '”'), ('`', '`')] {
        let mut tail = claim;
        while let Some((_, rest)) = tail.split_once(left)
            && let Some((name, next)) = rest.split_once(right)
        {
            if (2..=32).contains(&name.chars().count()) {
                add(name, Kind::Label);
            }
            tail = next;
        }
    }
    out
}

// No changing one definite answer into its opposite. If the evidence
// is for a different object, display the competing location and ask for
// a check. A row that extends another can be decisive *with* the first.
pub(super) fn verify(finding: &mut Finding, doc: &super::Doc, parts: Parts<'_>) {
    if finding.verdict == "unknown" {
        return;
    }
    for entry in locate(&finding.claim, parts) {
        if match entry.kind {
            Kind::Row => finding
                .quote
                .lines()
                .any(|line| row_label(line) == Some(&entry.name)),
            _ => finding.quote.contains(&entry.name),
        } {
            continue;
        }
        let different = match entry.kind {
            Kind::Label => false,
            Kind::Row => finding.quote.lines().any(|s| row_label(s).is_some()),
            Kind::Permission => {
                finding.quote.contains("授权")
                    || finding.quote.contains("权限")
                    || finding.quote.contains("许可")
                    || finding.quote.contains("访问权")
                    || finding.quote.contains("使用权")
            }
        };
        if !different {
            continue;
        }
        // A continuation in the next chunk of the very same line may
        // inherit its subject. Do not apply the cross-scope rule there.
        if matches!(entry.kind, Kind::Permission)
            && parts.windows(2).any(|pair| {
                !pair[0].1.ends_with(['\n', '\t'])
                    && entry.refs.contains(&pair[0].0)
                    && finding.quote.lines().any(|q| q == pair[1].1.trim())
            })
        {
            continue;
        }
        finding.verdict = "unknown".into();
        finding.reason = format!(
            "引用的是另一处规定，未核实是否适用于「{}」。请对照点名该对象的原文。",
            entry.name
        );
        if let Some((_, original)) = parts.iter().find(|(id, _)| entry.refs.contains(id))
            && finding.quote.lines().count() < 6
            && super::citation(doc, "原文", original.trim(), false).is_ok()
        {
            finding.quote.push('\n');
            finding.quote.push_str(original.trim());
        }
        break;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::fleet::briefs::passages;

    #[test]
    fn separate_permissions_and_adjacent_rows_cannot_substitute_for_one_another() {
        let original = "导出授权在换设备后仍保留。\n访问授权在换设备后失效。";
        let doc = |s: &str| super::super::Doc {
            title: "试验".into(),
            text: s.into(),
            question: String::new(),
            claim: String::new(),
            model: None,
        };
        let parts = passages(3, original);
        for verdict in ["supports", "contradicts"] {
            let mut item = Finding {
                claim: "换设备后，已批准的导出授权仍保留。".into(),
                verdict: verdict.into(),
                reason: "换设备后失效".into(),
                quote: parts[1].1.into(),
            };
            verify(&mut item, &doc(original), &parts);
            assert_eq!(item.verdict, "unknown");
            assert!(item.reason.contains("导出授权"));
            assert_eq!(item.quote.lines().count(), 2);
            item.quote = parts[0].1.trim().into();
            item.verdict = verdict.into();
            verify(&mut item, &doc(original), &parts);
            assert_eq!(item.verdict, verdict);
        }
        let table = passages(2, "| 访客 | 浏览 |\n| 成员 | 另可下载 |");
        let mut row = Finding {
            claim: "访客不能下载。".into(),
            verdict: "contradicts".into(),
            reason: "允许下载".into(),
            quote: table[1].1.into(),
        };
        let table_doc = doc("| 访客 | 浏览 |\n| 成员 | 另可下载 |");
        verify(&mut row, &table_doc, &table);
        assert_eq!(row.verdict, "unknown");
        row.verdict = "supports".into();
        verify(&mut row, &table_doc, &table);
        assert_eq!(row.verdict, "supports");
        assert!(locate("此项授权可保留。", &parts).is_empty());
    }

    #[test]
    fn match_a_role_as_one_name_and_do_not_turn_an_action_into_a_permission() {
        let doc = super::super::Doc {
            title: "角色".into(),
            text: "| 管理员 | 只读 |\n| 超级管理员 | 可下载 |".into(),
            question: String::new(),
            claim: String::new(),
            model: None,
        };
        let parts = passages(1, &doc.text);
        let mut item = Finding {
            claim: "超级管理员可下载。".into(),
            verdict: "supports".into(),
            reason: "可以下载".into(),
            quote: parts[1].1.into(),
        };
        verify(&mut item, &doc, &parts);
        assert_eq!(item.verdict, "supports");
        item.claim = "管理员可下载。".into();
        verify(&mut item, &doc, &parts);
        assert_eq!(item.verdict, "unknown");
        let location = passages(1, "取件要在门口确认。\n取件码隔天过期。");
        let hints = locate("在门口确认。", &location);
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].refs, ["@1.1"]);
        let actions = passages(1, "换设备后需要重新授权。\n删除权限后需再次同意。");
        assert!(locate("删除权限后需要重新授权。", &actions).is_empty());
        assert_eq!(locate("读权限。", &passages(1, "只读权限。")).len(), 1);
    }
}
