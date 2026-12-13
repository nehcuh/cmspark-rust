use super::*;
use crate::library::policy;
use std::collections::HashSet;

#[derive(Clone)]
pub(super) struct Edit {
    pub(super) path: String,
    pub(super) new: bool,
    hunks: Vec<Hunk>,
}
#[derive(Clone)]
struct Hunk {
    old: usize,
    new: usize,
    lines: Vec<String>,
}
fn range(s: &str, sign: char) -> Option<(usize, usize)> {
    let raw = s.strip_prefix(sign)?;
    let (offset, n) = raw.split_once(',').unwrap_or((raw, "1"));
    let offset = offset.parse::<usize>().ok()?;
    let n = n.parse::<usize>().ok()?;
    let at = if n == 0 {
        offset
    } else {
        offset.checked_sub(1)?
    };
    Some((at, n))
}
fn parse_hunk(lines: &mut std::iter::Peekable<std::str::Lines<'_>>) -> Option<Hunk> {
    let (header, _) = lines.next()?.strip_prefix("@@ ")?.split_once(" @@")?;
    let (a, b) = header.split_once(' ')?;
    let (old, mut before) = range(a, '-')?;
    let (new, mut after) = range(b, '+')?;
    let mut content = vec![];
    let mut changed = false;
    while before != 0 || after != 0 {
        let line = lines.next()?;
        match line.as_bytes().first()? {
            b'-' => {
                before = before.checked_sub(1)?;
                changed = true;
            }
            b'+' => {
                after = after.checked_sub(1)?;
                changed = true;
            }
            b' ' => {
                before = before.checked_sub(1)?;
                after = after.checked_sub(1)?;
            }
            _ => return None,
        }
        content.push(line.to_owned());
    }
    changed.then_some(Hunk {
        old,
        new,
        lines: content,
    })
}
fn ordinary(path: &str) -> bool {
    path.len() <= 512
        && path.split('/').count() <= 16
        && !path.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.to_lowercase().as_str(),
                "exe" | "cmd" | "bat" | "com" | "dll" | "lnk" | "url" | "scr"
            )
        })
        && path.split('/').all(|component| {
            policy::visible(component)
                && !component.ends_with('.')
                && !component.contains(['"', '*', '?', '<', '>', '|'])
                && !component.eq_ignore_ascii_case("desktop.ini")
        })
}
pub(super) fn parse(input: &str) -> Option<(String, Vec<Edit>)> {
    let block = input.replace("\r\n", "\n");
    let mut regions = block.split("```");
    let before = regions.next()?;
    let diff = regions.next()?.strip_prefix("diff\n")?;
    let after = regions.next()?;
    if regions.next().is_some()
        || (!before.is_empty() && !before.ends_with('\n'))
        || (!after.is_empty() && !after.starts_with('\n'))
        || !diff.ends_with('\n')
        || diff.len() > 64 * 1024
        || diff.contains(['\r', '\u{2028}', '\u{2029}'])
        || super::super::unsafe_body(diff)
        || policy::sensitive(&diff.to_lowercase())
        || diff.lines().count() > 2048
        || diff.lines().any(|line| line.len() > 4096)
    {
        return None;
    }
    let mut lines = diff.lines().peekable();
    let mut paths = HashSet::new();
    let mut edits = vec![];
    while lines.peek().is_some() {
        if edits.len() >= 8 {
            return None;
        }
        let git = lines.next_if(|s| s.starts_with("diff --git "));
        let added = lines.next_if_eq(&"new file mode 100644").is_some();
        if let Some(index) = lines.next_if(|s| s.starts_with("index ")) {
            let index = index.strip_prefix("index ")?;
            let (a, b) = index
                .strip_suffix(" 100644")
                .unwrap_or(index)
                .split_once("..")?;
            if ![a, b]
                .iter()
                .all(|v| (4..=64).contains(&v.len()) && v.bytes().all(|c| c.is_ascii_hexdigit()))
            {
                return None;
            }
        }
        let old = lines.next()?.strip_prefix("--- ")?;
        let target = lines.next()?.strip_prefix("+++ ")?;
        let new = old == "/dev/null";
        let path = target.strip_prefix("b/").unwrap_or(target);
        if !ordinary(path)
            || !paths.insert(path.to_lowercase())
            || added && !new
            || (!new
                && !((old == target && target == path)
                    || (old == format!("a/{path}") && target == format!("b/{path}"))))
            || git.is_some_and(|line| line != format!("diff --git a/{path} b/{path}"))
        {
            return None;
        }
        let mut hunks = Vec::new();
        while lines.peek().is_some_and(|line| line.starts_with("@@ ")) {
            hunks.push(parse_hunk(&mut lines)?);
        }
        if hunks.is_empty() || new && hunks.len() != 1 {
            return None;
        }
        edits.push(Edit {
            path: path.into(),
            new,
            hunks,
        });
    }
    (!edits.is_empty()).then(|| (diff.to_owned(), edits))
}

impl Edit {
    pub(super) fn render(&self, original: &str) -> Option<String> {
        if original.contains('\0') || !original.is_empty() && !original.ends_with('\n') {
            return None;
        }
        let crlf = original.contains("\r\n");
        if crlf && original.replace("\r\n", "").contains(['\n', '\r'])
            || !crlf && original.contains('\r')
        {
            return None;
        }
        let lines: Vec<_> = original.lines().collect();
        let mut index = 0;
        let mut out = vec![];
        for h in &self.hunks {
            out.extend_from_slice(lines.get(index..h.old)?);
            if out.len() != h.new {
                return None;
            }
            index = h.old;
            for line in &h.lines {
                let raw = &line[1..];
                if !line.starts_with('+') {
                    if lines.get(index)? != &raw {
                        return None;
                    }
                    index += 1;
                }
                if !line.starts_with('-') {
                    out.push(raw);
                }
            }
            if !self.new && index == h.old {
                return None;
            }
        }
        out.extend_from_slice(lines.get(index..)?);
        if out.is_empty() {
            return None;
        }
        let end = if crlf { "\r\n" } else { "\n" };
        let rendered = out.join(end) + end;
        (rendered != original && rendered.len() <= LIMIT).then_some(rendered)
    }
}
