//! Only an ordinary, unchanged file under the reviewed directory may be
//! presented as a read. Never interpret an agent's title as a path or action.
use super::{Value, identifier};
use crate::library::{directory, policy};
use std::{collections::HashSet, path::Path};

pub(super) fn single_read(params: &Value, call: &Value, cwd: &str) -> bool {
    params.as_object().is_some_and(|object| {
        object
            .keys()
            .all(|k| matches!(k.as_str(), "toolCall" | "sessionId" | "options"))
    }) && call.as_object().is_some_and(|object| {
        object.keys().all(|k| {
            matches!(
                k.as_str(),
                "toolCallId" | "title" | "kind" | "status" | "locations" | "rawInput" | "name"
            ) || (k == "content" && kimi_read_description(call, cwd))
        })
    })
}

// Kimi sends the kind on tool_call, then an absolute location and a text
// description on request_permission. The text may only corroborate that
// exact location. It never supplies a missing path or the operation kind.
fn kimi_read_description(call: &Value, cwd: &str) -> bool {
    let Some([item]) = call["content"].as_array().map(Vec::as_slice) else {
        return false;
    };
    let Some([location]) = call["locations"].as_array().map(Vec::as_slice) else {
        return false;
    };
    let Some(path) = location["path"]
        .as_str()
        .filter(|p| Path::new(p).is_absolute())
    else {
        return false;
    };
    let body = &item["content"];
    if call["title"] != "Read"
        || item["type"] != "content"
        || item.as_object().is_none_or(|o| o.len() != 2)
        || body["type"] != "text"
        || body.as_object().is_none_or(|o| o.len() != 2)
    {
        return false;
    }
    let Some(description) = body["text"]
        .as_str()
        .and_then(|s| s.strip_prefix("Requesting approval to Reading "))
        .and_then(|s| relative(cwd, s))
    else {
        return false;
    };
    relative(cwd, path)
        .is_some_and(|location| Target::File(location).same_file(&Target::File(description), cwd))
}

// OpenCode emits the real input on the preceding tool_call(_update).
// Its read permission event contains empty metadata. These placeholders
// never establish a target by themselves and must match the same tool ID.
fn opencode_read_delta(call: &Value) -> bool {
    call["kind"] == "read"
        && call["status"] == "pending"
        && call["title"] == "read"
        && call["rawInput"].as_object().is_some_and(|m| m.is_empty())
        && call["locations"].as_array().is_some_and(|v| v.is_empty())
}

// A permission request can contain just a toolCallId. Keep the structured
// evidence for that ID across deltas. Titles and output text are untrusted.
#[derive(Default)]
pub(super) struct ReadScope {
    name: Option<&'static str>,
    ambiguous: bool,
    file_input: bool,
    pub(super) side_effect: bool,
}

impl ReadScope {
    pub(super) fn merge(&mut self, call: &Value) {
        if call["sessionUpdate"].is_string() {
            self.file_input |= call["kind"] == "read" && call["rawInput"]["filePath"].is_string();
        } else if opencode_read_delta(call) && !self.file_input {
            self.ambiguous = true;
        }
        if !call["name"].is_null() {
            let name = ["read", "Read", "read_file", "ReadFile", "read_text_file"]
                .into_iter()
                .find(|n| call["name"].as_str() == Some(*n));
            self.ambiguous |= name.is_none() || (self.name.is_some() && name != self.name);
            self.name = name;
        }
        if let Some(items) = call["content"].as_array() {
            for item in items {
                match item["type"].as_str() {
                    Some("diff" | "terminal") => self.side_effect = true,
                    Some("content") => {}
                    _ => self.ambiguous = true,
                }
            }
        } else if !call["content"].is_null() {
            self.ambiguous = true;
        }
    }

    pub(super) fn compatible(&self) -> bool {
        !self.ambiguous && !self.side_effect
    }
}

pub(super) fn once(options: &Value) -> Option<String> {
    let mut ids = HashSet::new();
    let mut selected = None;
    for option in options.as_array().filter(|rows| rows.len() <= 16)? {
        let id = identifier(&option["optionId"])?;
        if !ids.insert(id)
            || !option
                .as_object()?
                .keys()
                .all(|k| matches!(k.as_str(), "kind" | "optionId" | "name"))
        {
            return None;
        }
        match option["kind"].as_str()? {
            "allow_once" if selected.is_none() => {
                // The label comes from the agent. Don't show it or interpret
                // a persistent/ambiguous option as a one-off decision.
                if matches!(
                    id,
                    "always"
                        | "allow_always"
                        | "approve_always"
                        | "reject"
                        | "reject_once"
                        | "reject_always"
                ) {
                    return None;
                }
                if let Some(name) = option.get("name")
                    && !(id == "approve_once" && name == "Approve once")
                    && !matches!(
                        name.as_str()?.trim().to_lowercase().as_str(),
                        "allow once"
                            | "allow this time"
                            | "once"
                            | "仅本次允许"
                            | "允许一次"
                            | "仅允许一次"
                            | "本次允许"
                    )
                {
                    return None;
                }
                selected = Some(id.to_owned());
            }
            "reject_once" | "reject_always" | "allow_always" => {}
            _ => return None,
        }
    }
    selected
}

// Read pagination narrows the same file. Do not ignore extra arguments,
// even if a recognized path is present alongside them.
fn input_path(input: &Value, event: bool) -> Option<&str> {
    let args = input.as_object()?;
    if args.len() == 1 {
        let (key, value) = args.iter().next()?;
        return match key.as_str() {
            "path" | "file_path" | "filePath" => value.as_str(),
            "file" | "filename" | "file_name" if event => value.as_str(),
            _ => None,
        };
    }
    let positive = |v: &Value| v.as_u64().is_some_and(|n| n > 0 && n <= u32::MAX as u64);
    if args.contains_key("filePath")
        && args.iter().all(|(k, v)| {
            k == "filePath" || (matches!(k.as_str(), "offset" | "limit") && positive(v))
        })
    {
        return args["filePath"].as_str();
    }
    if args.contains_key("path")
        && args.iter().all(|(k, v)| match k.as_str() {
            "path" => true,
            "line_offset" => v
                .as_i64()
                .is_some_and(|n| n != 0 && i32::try_from(n).is_ok()),
            "column_offset" => {
                (v == 0 || positive(v)) && !input["line_offset"].as_i64().is_some_and(|n| n < 0)
            }
            "n_lines" | "max_chars" => positive(v),
            _ => false,
        })
    {
        return args["path"].as_str();
    }
    None
}

fn relative(cwd: &str, raw: &str) -> Option<String> {
    if raw.len() > 8192 || raw.ends_with(['/', '\\']) {
        return None;
    }
    #[cfg(windows)]
    let (root, value) = (cwd.replace('/', r"\"), raw.replace('/', r"\"));
    #[cfg(windows)]
    let (cwd, raw) = {
        use std::path::{Component, Prefix};
        // Canonical Windows paths use the verbatim disk prefix. Do not
        // normalize a UNC or device namespace into a local relative path.
        fn disk(path: &str) -> Option<&str> {
            let value = Path::new(path);
            match value.components().next() {
                Some(Component::Prefix(p))
                    if matches!(p.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_))
                        && value.is_absolute() =>
                {
                    Some(path.strip_prefix(r"\\?\").unwrap_or(path))
                }
                Some(Component::Prefix(_) | Component::RootDir) => None,
                _ => Some(path),
            }
        }
        (disk(&root)?, disk(&value)?)
    };
    let path = Path::new(raw);
    let local = if path.is_absolute() {
        path.strip_prefix(cwd).ok()?.to_str()?
    } else {
        raw
    };
    #[cfg(windows)]
    let local = local.replace('\\', "/");
    let mut local = &local[..];
    while let Some(rest) = local.strip_prefix("./") {
        local = rest;
    }
    if local.len() > 512
        || local.split('/').count() > 16
        || !local.split('/').all(|name| {
            policy::visible(name)
                && !name.ends_with('.')
                && !name.contains(['*', '?', '<', '>', '|', '"'])
                && !name.chars().any(
                    |c| matches!(c, '\u{061c}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'),
                )
        })
    {
        return None;
    }
    Some(local.to_string())
}

#[derive(PartialEq, Eq)]
pub(super) enum Target {
    Unknown,
    File(String),
    Invalid,
}

#[derive(PartialEq, Eq)]
pub(super) struct Checked {
    pub relative: String,
    #[cfg(unix)]
    stamp: (u64, u64, i64, i64, u64),
    #[cfg(windows)]
    stamp: directory::Stamp,
}

impl Target {
    pub(super) fn same_file(&self, other: &Self, cwd: &str) -> bool {
        let (Self::File(a), Self::File(b)) = (self, other) else {
            return false;
        };
        if a == b {
            return true;
        }
        #[cfg(windows)]
        if a.eq_ignore_ascii_case(b) {
            // A volume can be case-sensitive. Only join alternate spellings
            // after checking both local identities, never by basename.
            return self
                .check(cwd, None)
                .zip(other.check(cwd, None))
                .is_some_and(|(x, y)| x.stamp == y.stamp);
        }
        #[cfg(not(windows))]
        let _ = cwd;
        false
    }
    pub(super) fn merge(&mut self, cwd: &str, call: &Value) {
        if matches!(self, Self::File(_)) && opencode_read_delta(call) {
            return;
        }
        // A location cannot silently override a different path in rawInput,
        // the original tool call, or a subsequent partial update.
        let mut record = |raw: Option<&str>| {
            let Some(path) = raw.and_then(|s| relative(cwd, s)) else {
                *self = Self::Invalid;
                return;
            };
            let next = Self::File(path);
            if matches!(self, Self::Unknown) {
                *self = next;
            } else if !self.same_file(&next, cwd) {
                *self = Self::Invalid;
            }
        };
        // Some agents serialize omitted fields as empty arrays or objects on
        // a progress event. Never erase the known target on such a delta.
        let event = call["sessionUpdate"].is_string();
        if !call["locations"].is_null()
            && !(event && call["locations"].as_array().is_some_and(|v| v.is_empty()))
        {
            record(
                call["locations"]
                    .as_array()
                    .and_then(|items| match items.as_slice() {
                        [one]
                            if one.as_object()?.keys().all(|s| {
                                matches!(s.as_str(), "path" | "line") || (event && s == "_meta")
                            }) =>
                        {
                            one["path"].as_str()
                        }
                        _ => None,
                    }),
            );
        }
        if !call["rawInput"].is_null()
            && !(event && call["rawInput"].as_object().is_some_and(|v| v.is_empty()))
        {
            record(input_path(&call["rawInput"], event));
        }
    }
    pub(super) fn check(&self, cwd: &str, credential: Option<&str>) -> Option<Checked> {
        let Self::File(relative) = self else {
            return None;
        };
        if credential.is_some_and(|key| relative.contains(key))
            || policy::root(Path::new(cwd)).is_none()
        {
            return None;
        }
        let mut path = Path::new(cwd).to_path_buf();
        for part in relative.split('/') {
            path.push(part);
        }
        // Reuse the host's local, regular, single-link, no-symlink open.
        // Do not read file contents or pass the handle to the other process.
        let file = directory::selected(&path, false).ok()?;
        #[cfg(windows)]
        let stamp = directory::stamp(&file).ok()?;
        #[cfg(unix)]
        let stamp = {
            use std::os::unix::fs::MetadataExt;
            let m = file.metadata().ok()?;
            (m.dev(), m.ino(), m.ctime(), m.ctime_nsec(), m.len())
        };
        Some(Checked {
            relative: relative.clone(),
            stamp,
        })
    }
}
