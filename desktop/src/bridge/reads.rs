//! Each explicit read must select an item from the current Companion projection.
//! Keep only opaque IDs and relative paths. No local filesystem access or edits.
use super::protocol::{exact, lower_hex};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub(super) const DOCUMENT: &str = "desktop.resource.read";
pub(super) const STATE: &str = "desktop.workspace.state";
pub(super) const LIST: &str = "desktop.workspace.list";
pub(super) const FILE: &str = "desktop.workspace.read";
const MAX_BODY: usize = 512 * 1024;

#[derive(Default)]
pub(super) struct ReadViews {
    skills: HashSet<String>,
    knowledge: HashSet<String>,
    document: Option<(String, String)>,
    folder: Option<Folder>,
}

struct Folder {
    thread: String,
    revision: String,
    path: String,
    // true = directory. Unreadable children are never inserted.
    children: HashMap<String, bool>,
    file: Option<String>,
}

impl ReadViews {
    pub fn retire_workspace(&mut self) {
        self.folder = None;
    }

    pub fn workspace_thread(&self) -> Option<&str> {
        self.folder.as_ref().map(|folder| folder.thread.as_str())
    }

    pub fn request(&mut self, method: &str, f: &Value) -> Option<()> {
        match method {
            "skill.list" => self.skills.clear(),
            "knowledge.list" => self.knowledge.clear(),
            DOCUMENT => {
                let kind = f["kind"].as_str()?;
                let id = f["resource_id"].as_str()?;
                let ids = match kind {
                    "skill" => &self.skills,
                    "knowledge" => &self.knowledge,
                    _ => return None,
                };
                if id.is_empty() || !ids.contains(id) {
                    return None;
                }
                self.document = Some((kind.to_owned(), id.to_owned()));
            }
            FILE | LIST => {
                let folder = self.folder.as_mut()?;
                if f["thread_id"] != folder.thread || f["revision"] != folder.revision {
                    return None;
                }
                if method == FILE {
                    let path = f["path"].as_str()?;
                    if folder.children.get(path) != Some(&false) {
                        return None;
                    }
                    folder.file = Some(path.to_owned());
                } else {
                    // Omit path to return to the root. Navigation may ascend an
                    // existing breadcrumb or descend into one listed directory.
                    let path = f["path"].as_str().unwrap_or(".");
                    if path != "."
                        && folder.children.get(path) != Some(&true)
                        && !folder
                            .path
                            .strip_prefix(path)
                            .is_some_and(|s| s.starts_with('/'))
                    {
                        return None;
                    }
                    folder.path = path.to_owned();
                    folder.children.clear();
                    folder.file = None;
                }
            }
            _ => {}
        }
        Some(())
    }

    pub fn project(&mut self, method: &str, f: &mut Value) -> Option<()> {
        match method {
            "skill.list" | "knowledge.list" => {
                let key = if method == "skill.list" {
                    "skills"
                } else {
                    "docs"
                };
                let rows = f[key].as_array()?;
                if rows.len() > 64
                    || !f["truncated"].is_boolean()
                    || !exact(f, &["type", "id", key, "truncated"])
                {
                    return None;
                }
                let mut ids = HashSet::new();
                for row in rows {
                    let keys = ["id", "name", "title", "description"];
                    if !exact(row, &keys) || !keys.iter().all(|k| row[*k].is_string()) {
                        return None;
                    }
                    ids.insert(row["id"].as_str()?.to_owned());
                }
                if method == "skill.list" {
                    self.skills = ids;
                } else {
                    self.knowledge = ids;
                }
            }
            DOCUMENT | FILE | LIST | STATE if !f["ok"].as_bool()? => {
                // Never expose an actor's diagnostics or any unverified body.
                let mut error = json!({"type":f["type"],"id":f["id"],"ok":false});
                if method != DOCUMENT {
                    error["thread_id"] = f["thread_id"].take();
                }
                *f = error;
            }
            DOCUMENT => {
                let (kind, id) = self.document.as_ref()?;
                if f["doc"]["kind"] != *kind || f["doc"]["resource_id"] != *id {
                    return None;
                }
                project_document(f)?;
                self.document = None;
            }
            STATE => {
                let state = &f["state"];
                if !exact(f, &["type", "id", "thread_id", "ok", "state"])
                    || !exact(
                        state,
                        &["module", "activity", "display_name", "bound", "revision"],
                    )
                    || !matches!(
                        state["module"].as_str(),
                        Some("enabled" | "disabled" | "unavailable")
                    )
                    || !matches!(
                        state["activity"].as_str(),
                        Some("idle" | "busy" | "unknown")
                    )
                    || !state["display_name"].is_string()
                    || (state["module"] == "enabled" && !lower_hex(state["revision"].as_str()?, 64))
                    || (state["module"] != "enabled" && !state["revision"].is_null())
                {
                    return None;
                }
                if state["bound"].as_bool()? && state["module"] == "enabled" {
                    self.folder = Some(Folder {
                        thread: f["thread_id"].as_str()?.to_owned(),
                        revision: state["revision"].as_str()?.to_owned(),
                        path: ".".into(),
                        children: HashMap::new(),
                        file: None,
                    });
                }
            }
            FILE | LIST => {
                let folder = self.folder.as_mut()?;
                if f["thread_id"] != folder.thread || f["revision"] != folder.revision {
                    return None;
                }
                if method == FILE {
                    if f["path"] != *folder.file.as_ref()?
                        || !exact(
                            f,
                            &[
                                "type",
                                "id",
                                "thread_id",
                                "ok",
                                "revision",
                                "path",
                                "text",
                                "size",
                                "redacted",
                                "complete",
                            ],
                        )
                        || f["text"].as_str()?.len() > MAX_BODY
                        || f["size"].as_u64()? > MAX_BODY as u64
                        || f["complete"].as_bool()? == f["redacted"].as_bool()?
                    {
                        return None;
                    }
                    folder.file = None;
                } else {
                    folder.children = listed_children(f, &folder.path)?;
                }
            }
            _ => {}
        }
        Some(())
    }
}

fn listed_children(f: &Value, path: &str) -> Option<HashMap<String, bool>> {
    let children = f["entries"].as_array()?;
    if children.len() > 500
        || f["path"] != path
        || !f["truncated"].is_boolean()
        || !exact(
            f,
            &[
                "type",
                "id",
                "thread_id",
                "ok",
                "revision",
                "path",
                "entries",
                "truncated",
            ],
        )
    {
        return None;
    }
    let mut accepted = HashMap::new();
    for entry in children {
        if !exact(entry, &["name", "type", "path", "readable"]) {
            return None;
        }
        let name = entry["name"].as_str()?;
        if !entry["readable"].as_bool()? {
            if !entry["path"].is_null() {
                return None;
            }
            continue;
        }
        let dir = match entry["type"].as_str()? {
            "file" => false,
            "dir" => true,
            _ => return None,
        };
        if matches!(name, "" | "." | "..")
            || name.contains(['/', '\\', '\0'])
            || entry["path"].as_str()?.as_bytes().get(1) == Some(&b':')
        {
            return None;
        }
        let child = if path == "." {
            name.to_owned()
        } else {
            format!("{path}/{name}")
        };
        if entry["path"] != child || accepted.insert(child, dir).is_some() {
            return None;
        }
    }
    Some(accepted)
}

fn project_document(f: &mut Value) -> Option<()> {
    let doc = &f["doc"];
    let complete = doc["complete"].as_bool()?;
    let truncated = doc["truncated"].as_bool()?;
    let redacted = doc["redacted"].as_bool()?;
    // Node's bounded UTF-8 slice can end with a replacement character.
    let limit = if truncated { MAX_BODY + 2 } else { MAX_BODY };
    if complete == (truncated || redacted)
        || doc["text"].as_str()?.len() > limit
        || !doc["builtin"].is_boolean()
        || !["title", "description", "text"]
            .iter()
            .all(|k| doc[*k].is_string())
        || !doc["tags"].as_array()?.iter().all(Value::is_string)
    {
        return None;
    }
    // Strip edit handles, file locations and any future fields. In particular an
    // editable resource still has no write capability in this read-only surface.
    let mut doc = f["doc"].take();
    doc.as_object_mut()?.retain(|k, _| {
        matches!(
            k.as_str(),
            "kind"
                | "resource_id"
                | "title"
                | "description"
                | "tags"
                | "text"
                | "complete"
                | "truncated"
                | "redacted"
                | "builtin"
        )
    });
    *f = json!({"type":f["type"],"id":f["id"],"ok":true});
    f["doc"] = doc;
    Some(())
}
