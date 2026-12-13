//! An opt-in local style index. Never retain note bodies, raw extracts,
//! embedded URLs or executable template syntax in the index.
use super::*;
use crate::library::{Library, policy};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const KEY: &str = "native.markdown-vault.v1";
const INVALID: &str = "笔记库不可用或目录已变化，请重新选择本机目录。";
const MAX: usize = 512 * 1024;
const N: usize = 200;
const KEYS: usize = 72;

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    pub folder: Option<Vault>,
    pub profile: Option<Profile>,
    revision: String,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Vault {
    pub path: PathBuf,
    id: (u64, u64),
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    files: usize,
    limited: bool,
    dated: bool,
    links: bool,
    index: Vec<Note>,
    headings: Vec<String>,
    tags: Vec<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    title: String,
    keys: BTreeSet<u64>,
}

fn safe(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= 64
        && s.trim() == s
        && s.chars().all(|c| c.is_alphanumeric() || " -_·".contains(c))
        && policy::visible(s)
}
fn safe_root(path: &Path) -> bool {
    path.as_os_str().len() <= 4096 && policy::root(path).is_some()
}
fn terms(input: &str) -> BTreeSet<u64> {
    let mut set = BTreeSet::new();
    let mut word = String::new();
    let mut prev = None;
    let hash = |token: &str| {
        let buf = digest(&SHA256, token.as_bytes());
        u64::from_be_bytes(buf.as_ref()[..8].try_into().expect("sha-256"))
    };
    for c in input.to_lowercase().chars().chain([' ']) {
        if c.is_ascii_alphanumeric() {
            word.push(c)
        } else {
            if word.len() > 2 {
                set.insert(hash(&word));
            }
            word.clear();
            if let Some(a) = prev
                && c.is_alphanumeric()
            {
                set.insert(hash(&format!("{a}{c}")));
            }
        }
        prev = (!c.is_ascii() && c.is_alphanumeric()).then_some(c);
        if set.len() >= KEYS {
            break;
        }
    }
    set
}

impl Vault {
    pub fn chosen(path: PathBuf, database: &Path) -> Result<Self> {
        let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        let base = lower(&path);
        let db = lower(database);
        if !safe_root(&path) || base.starts_with(&db) || db.starts_with(&base) {
            return Err(INVALID.into());
        }
        let id = crate::execution::patch::workspace_id(&path).ok_or(INVALID)?;
        Ok(Self { path, id })
    }
    pub fn verify(&self, database: &Path) -> Result<()> {
        let now = Self::chosen(self.path.clone(), database)?;
        if now.id != self.id {
            return Err(INVALID.into());
        }
        Ok(())
    }
    pub fn scan(&self, stop: &AtomicBool) -> Result<Profile> {
        let docs = Library::open_pinned(&self.path, self.id, stop)?;
        let mut profile = Profile {
            limited: docs.limited(),
            ..Default::default()
        };
        let mut dates = 0;
        let mut tags = BTreeMap::new();
        for i in 0..docs.len() {
            if stop.load(Ordering::Acquire) {
                return Err(EXPIRED.into());
            }
            let path = Path::new(docs.title(i));
            let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
                continue;
            };
            if !matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown") {
                continue;
            }
            if profile.files >= N {
                profile.limited = true;
                break;
            }
            profile.files += 1;
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if !safe(name) {
                continue;
            }
            let body = docs.text(i);
            let template = path.iter().any(|s| {
                s.to_str().is_some_and(|t| {
                    matches!(
                        t.to_ascii_lowercase().as_str(),
                        "templates" | "template" | "模板"
                    )
                })
            });
            if template {
                if profile.headings.is_empty() {
                    profile.headings = body
                        .lines()
                        .take(100)
                        .filter_map(|line| line.strip_prefix("## "))
                        .filter(|h| safe(h))
                        .take(6)
                        .map(str::to_owned)
                        .collect();
                }
                continue;
            }
            if name
                .get(..10)
                .is_some_and(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok())
            {
                dates += 1;
            }
            let prefix = body.chars().take(200).collect::<String>();
            if prefix.contains("[[") && prefix.contains("]]") {
                profile.links = true
            }
            if prefix.starts_with("---\n") {
                for row in prefix.lines().skip(1).take_while(|s| s.trim() != "---") {
                    if let Some(raw) = row.strip_prefix("tags:") {
                        for tag in raw.trim().trim_matches(['[', ']']).split([',', ' ']) {
                            let tag = tag.trim_matches(['\'', '"', '#']);
                            if safe(tag) && tag.chars().count() <= 24 {
                                *tags.entry(tag.to_owned()).or_insert(0usize) += 1
                            }
                        }
                    }
                }
            }
            profile.index.push(Note {
                title: name.to_owned(),
                keys: terms(&format!("{name} {prefix}")),
            })
        }
        profile.dated = !profile.index.is_empty() && dates * 2 >= profile.index.len();
        let mut ranked = tags.into_iter().collect::<Vec<_>>();
        ranked.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        profile.tags = ranked
            .into_iter()
            .take(16)
            .map(|(label, _)| label)
            .collect();
        Ok(profile)
    }
}

impl Settings {
    pub fn load(db: &Store) -> Result<Self> {
        let Some(raw) = db.get(KEY)? else {
            return Ok(Self {
                revision: "none".into(),
                ..Default::default()
            });
        };
        if raw.len() > MAX {
            return Err(INVALID.into());
        }
        let value: Self = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        if Uuid::parse_str(&value.revision).is_err()
            || value.folder.as_ref().is_some_and(|v| !safe_root(&v.path))
            || value
                .profile
                .as_ref()
                .is_some_and(|p| value.folder.is_none() || !p.valid())
        {
            return Err(INVALID.into());
        }
        Ok(value)
    }
    pub fn current(&self, db: &Store) -> bool {
        Self::load(db).is_ok_and(|latest| latest.revision == self.revision)
    }
    // Status and removal must still work when a vault was moved or replaced.
    // Do not reuse approved note metadata for a different directory.
    pub fn verify_profile(&self, db: &Store) -> Result<()> {
        if self.profile.is_some() {
            self.folder
                .as_ref()
                .ok_or(INVALID)?
                .verify(db.directory()?)?;
        }
        Ok(())
    }
    pub fn matches(&self, m: &Value) -> bool {
        m["revision"] == self.revision
    }
    pub fn commit(&mut self, db: &Store) -> Result<()> {
        if !self.current(db) {
            return Err(EXPIRED.into());
        }
        if let Some(v) = &self.folder {
            v.verify(db.directory()?)?;
        }
        self.revision = Uuid::new_v4().to_string();
        let raw = serde_json::to_string(self).map_err(|_| INVALID)?;
        if raw.len() > MAX {
            return Err(INVALID.into());
        }
        db.set(KEY, &raw)
    }
    pub fn view(&self, kind: &str) -> Value {
        let p = self.profile.as_ref();
        json!({"type":kind,"ok":true,"native":true,"revision":self.revision,
            "path":self.folder.as_ref().map(|v|&v.path),
            "profile":p.map(|p|json!({"files_sampled":p.files,"limited":p.limited})),
            "files_sampled":p.map_or(0,|p|p.files),"index_count":p.map_or(0,|p|p.index.len()),
            "template_count":usize::from(p.is_some_and(|p|!p.headings.is_empty()))})
    }
}

#[derive(Default)]
pub(super) struct Style {
    pub links: Vec<String>,
    pub headings: Vec<String>,
    pub tags: Vec<String>,
    pub dated: bool,
}
impl Profile {
    fn valid(&self) -> bool {
        self.files <= N
            && self.index.len() <= self.files
            && self.tags.len() <= 16
            && self.headings.len() <= 6
            && self.headings.iter().chain(&self.tags).all(|s| safe(s))
            && self
                .index
                .iter()
                .all(|n| safe(&n.title) && n.keys.len() <= KEYS)
    }
    pub fn for_text(&self, text: &str) -> Style {
        let keys = terms(text);
        let mut scored = self
            .index
            .iter()
            .map(|n| (n.keys.intersection(&keys).count(), &n.title))
            .filter(|(score, _)| *score > 0)
            .collect::<Vec<_>>();
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        let mut links = vec![];
        if self.links {
            for (_, title) in scored {
                if !links.contains(title) {
                    links.push(title.clone())
                }
                if links.len() == 5 {
                    break;
                }
            }
        }
        let lower = text.to_lowercase();
        let tags = self
            .tags
            .iter()
            .filter(|t| lower.contains(&t.to_lowercase()))
            .take(4)
            .cloned()
            .collect();
        Style {
            links,
            headings: self.headings.clone(),
            tags,
            dated: self.dated,
        }
    }
}
