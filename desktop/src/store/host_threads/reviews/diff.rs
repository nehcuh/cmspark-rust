//! Validate unified text only. This parser never resolves a path on disk.
use super::{Result, Value, contract, json};
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};

const INVALID: &str = "UNSUPPORTED_OR_INCOMPLETE_UNIFIED_DIFF";
const MAX: u64 = 9_007_199_254_740_991;
static HUNK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^@@ -([0-9]+)(?:,([0-9]+))? \+([0-9]+)(?:,([0-9]+))? @@.*$").unwrap()
});
static META: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:index [0-9a-f]+\.\.[0-9a-f]+(?: [0-7]{6})?|(?:new|deleted) file mode [0-7]{6})$",
    )
    .unwrap()
});

struct Range {
    next: u64,
    left: u64,
}
impl Range {
    fn parse(h: &regex::Captures<'_>, offset: usize, previous: u64, absent: bool) -> Result<Self> {
        let next = h[offset].parse::<u64>().map_err(|_| INVALID)?;
        let left = h
            .get(offset + 1)
            .map_or("1", |v| v.as_str())
            .parse::<u64>()
            .map_err(|_| INVALID)?;
        if next < previous
            || left > 65536
            || next > MAX - left
            || (left > 0 && (next == 0 || absent))
        {
            return Err(INVALID.into());
        }
        Ok(Self { next, left })
    }
    fn take(&mut self, used: bool) -> Result<Option<u64>> {
        if !used {
            return Ok(None);
        }
        self.left = self.left.checked_sub(1).ok_or(INVALID)?;
        self.next += 1;
        Ok(Some(self.next - 1))
    }
}

pub(super) fn parse(text: &str) -> Result<Vec<Value>> {
    if text.len() > 65536 {
        return Err(INVALID.into());
    }
    let mut rows = text.split_terminator('\n').peekable();
    let mut files = Vec::new();
    let (mut old_names, mut new_names) = (HashSet::new(), HashSet::new());
    let mut count = 0;
    while let Some(header) = rows.next() {
        let (old, new) = header
            .strip_prefix("diff --git a/")
            .and_then(|s| s.rsplit_once(" b/"))
            .ok_or(INVALID)?;
        for name in [old, new] {
            contract::path(&json!(name))?;
        }
        let rename = old != new;
        if files.len() >= 128 {
            return Err(INVALID.into());
        }
        if rename {
            let percent = rows
                .next()
                .and_then(|v| v.strip_prefix("similarity index "))
                .and_then(|v| v.strip_suffix('%'))
                .ok_or(INVALID)?;
            if percent
                .parse::<u8>()
                .ok()
                .filter(|&i| i <= 100)
                .is_none_or(|v| v.to_string() != percent)
                || rows.next().and_then(|v| v.strip_prefix("rename from ")) != Some(old)
                || rows.next().and_then(|v| v.strip_prefix("rename to ")) != Some(new)
            {
                return Err(INVALID.into());
            }
            rows.next_if(|s| s.starts_with("index ") && META.is_match(s));
        } else {
            while rows.next_if(|s| META.is_match(s)).is_some() {}
        }
        let from = match rows.next() {
            Some("--- /dev/null") if !rename => None,
            Some(s) if s.strip_prefix("--- a/") == Some(old) && old_names.insert(old) => Some(old),
            _ => return Err(INVALID.into()),
        };
        let to = match rows.next() {
            Some("+++ /dev/null") if !rename && from.is_some() => None,
            Some(s) if s.strip_prefix("+++ b/") == Some(new) && new_names.insert(new) => Some(new),
            _ => return Err(INVALID.into()),
        };
        let mut changed = false;
        let mut lines = Vec::new();
        let (mut left, mut right) = (0, 0);
        while let Some(header) = rows.next_if(|s| !s.starts_with("diff --git ")) {
            let header = HUNK.captures(header).ok_or(INVALID)?;
            let mut a = Range::parse(&header, 1, left, from.is_none())?;
            let mut b = Range::parse(&header, 3, right, to.is_none())?;
            if a.left + b.left == 0 {
                return Err(INVALID.into());
            }
            while a.left + b.left > 0 {
                count += 1;
                // A pathological list of empty lines must not turn 24 KiB
                // into an unbounded tool result or block the UI thread.
                if count > 2048 {
                    return Err("CODE_REVIEW_CAPACITY".into());
                }
                let line = rows.next().ok_or(INVALID)?;
                let tag = *line.as_bytes().first().ok_or(INVALID)?;
                if !matches!(tag, b' ' | b'+' | b'-') {
                    return Err(INVALID.into());
                }
                let old = a.take(tag != b'+')?;
                let new = b.take(tag != b'-')?;
                changed |= tag != b' ';
                lines.push(json!({"old_line":old,"new_line":new,"text":&line[1..]}));
                rows.next_if_eq(&r"\ No newline at end of file");
            }
            (left, right) = (a.next, b.next);
        }
        if !changed {
            return Err(INVALID.into());
        }
        files.push(json!({"old_path":from,"new_path":to,"lines":lines}));
    }
    if files.is_empty() {
        return Err(INVALID.into());
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::parse;
    const PATCH: &str = "diff --git a/lib.rs b/lib.rs\n--- a/lib.rs\n+++ b/lib.rs\n@@ -2,2 +2,2 @@\n same\n-old\n+new\n";
    #[test]
    fn complete_unified_hunks_have_bounded_line_numbers() {
        let parsed = parse(PATCH).unwrap();
        assert_eq!(parsed[0]["lines"][1]["old_line"], 3);
        assert!(parsed[0]["lines"][1]["new_line"].is_null());
        for input in [
            PATCH.replace("lib.rs", "../demo.rs"),
            PATCH.replace("+new\n", ""),
            PATCH.repeat(2),
            PATCH.replace("+2,2", "+9007199254740991,2"),
            PATCH.replace("-2,2", "-0,2"),
            PATCH.replace("+new", "-new"),
            PATCH.replace("+new", " new"),
            PATCH.to_owned() + "@@ -1 +1 @@\n-before\n+after\n",
        ] {
            assert!(parse(&input).is_err());
        }
    }
}
