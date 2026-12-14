//! One local directory selection, consumed on a worker. Like desktop/workspace-files.ts,
//! constrain reads by identity and size. No path, open file or permission is retained
//! by the result. Searches and document selection can only see the in-memory snapshot.
use legacy::Scope;
use std::{
    fmt,
    fs::File,
    io::Read,
    path::Path,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use zeroize::Zeroizing;

#[cfg(unix)]
pub(crate) mod directory;
#[cfg(windows)]
#[path = "library/directory_windows.rs"]
pub(crate) mod directory;
mod legacy;
pub(crate) mod policy;
#[cfg(all(test, unix))]
mod tests;
pub(crate) mod workspace;

const MAX_FILE: usize = 512 * 1024;
const MAX_DOCUMENTS: usize = 500;
const MAX_ENTRIES: usize = 4096;
const MAX_DEPTH: usize = 8;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const UNAVAILABLE: &str = "请选择可读取的本机资料目录，不能选择系统目录、隐藏目录或链接";
const CHANGED: &str = "目录已发生变化，请重新选择";
const STOPPED: &str = "已取消读取目录";

struct Document {
    title: String,
    path: String,
    category: &'static str,
    body: Zeroizing<String>,
    search: Zeroizing<String>,
}

pub struct Library {
    name: String,
    legacy: bool,
    documents: Vec<Document>,
    limited: bool,
}

impl fmt::Debug for Library {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Library")
            .field("count", &self.len())
            .field("limited", &self.limited)
            .finish_non_exhaustive()
    }
}

impl Library {
    pub fn open_legacy(path: &Path, stop: &AtomicBool) -> Result<Self, String> {
        check(stop)?;
        let name = policy::legacy_root(path).ok_or(UNAVAILABLE)?;
        Self::snapshot(path, name, Scope::selected(name), None, stop)
    }

    pub fn open(path: &Path, stop: &AtomicBool) -> Result<Self, String> {
        check(stop)?;
        let name = policy::root(path).ok_or(UNAVAILABLE)?;
        Self::snapshot(path, name, Scope::Workspace, None, stop)
    }

    pub fn open_pinned(path: &Path, id: (u64, u64), stop: &AtomicBool) -> Result<Self, String> {
        check(stop)?;
        let name = policy::root(path).ok_or(UNAVAILABLE)?;
        Self::snapshot(path, name, Scope::Workspace, Some(id), stop)
    }

    fn snapshot(
        path: &Path,
        name: &str,
        scope: Scope,
        expected: Option<(u64, u64)>,
        stop: &AtomicBool,
    ) -> Result<Self, String> {
        let root = pinned_root(path, expected)?;
        let mut library = Self {
            name: name.to_owned(),
            legacy: scope != Scope::Workspace,
            documents: Vec::new(),
            limited: false,
        };
        let mut scan = Scan {
            library: &mut library,
            stop,
            entries: 0,
            bytes: 0,
        };
        scan.visit(&root.directory, "", 0, scope)?;
        if !root.unchanged(path) {
            return Err(CHANGED.into());
        }
        library
            .documents
            .sort_unstable_by(|a, b| a.title.cmp(&b.title).then_with(|| a.path.cmp(&b.path)));
        check(stop)?;
        Ok(library)
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn legacy(&self) -> bool {
        self.legacy
    }
    pub fn category(&self, index: usize) -> &'static str {
        self.documents.get(index).map_or("", |doc| doc.category)
    }
    pub fn source(&self, index: usize) -> &str {
        self.documents.get(index).map_or("", |doc| &doc.path)
    }
    pub fn limited(&self) -> bool {
        self.limited
    }
    pub fn len(&self) -> usize {
        self.documents.len()
    }
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    pub fn title(&self, index: usize) -> &str {
        self.documents.get(index).map_or("", |doc| &doc.title)
    }

    pub fn text(&self, index: usize) -> &str {
        self.documents.get(index).map_or("", |doc| &doc.body)
    }

    // Rendered rows must not retain a revoked snapshot, or reuse an index
    // against a different selection when a delayed click arrives.
    pub fn active(current: Option<&Arc<Self>>, shown: &Weak<Self>) -> Option<Arc<Self>> {
        let expected = shown.upgrade()?;
        Arc::ptr_eq(current?, &expected).then_some(expected)
    }

    pub fn resolve(
        active: Option<&Arc<Self>>,
        shown: &Weak<Self>,
        index: usize,
    ) -> Option<Arc<Self>> {
        Self::active(active, shown).filter(|lib| index < lib.len())
    }

    pub fn filter(query: &str) -> (&str, &str) {
        let query = query.trim();
        let (prefix, terms) = query.split_once(char::is_whitespace).unwrap_or((query, ""));
        match prefix.strip_prefix('#') {
            Some(category @ ("知识" | "技能" | "提示词")) => (category, terms.trim_start()),
            _ => ("", query),
        }
    }

    pub fn search(&self, query: &str) -> Vec<usize> {
        let (category, terms) = if self.legacy {
            Self::filter(query)
        } else {
            ("", query.trim())
        };
        let needle = Zeroizing::new(terms.to_lowercase());
        self.documents
            .iter()
            .enumerate()
            .filter(|(_, doc)| {
                (category.is_empty() || category == doc.category)
                    && doc.search.contains(needle.as_str())
            })
            .map(|(i, _)| i)
            .collect()
    }
}

fn pinned_root(path: &Path, expected: Option<(u64, u64)>) -> Result<directory::Root, String> {
    let root = directory::Root::open(path).map_err(|_| UNAVAILABLE)?;
    if let Some(id) = expected {
        #[cfg(unix)]
        let actual = {
            use std::os::unix::fs::MetadataExt;
            let info = root.directory.metadata().map_err(|_| CHANGED)?;
            (info.dev(), info.ino())
        };
        #[cfg(windows)]
        let actual = root.id();
        if actual != id {
            return Err(CHANGED.into());
        }
    }
    Ok(root)
}

fn check(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        Err(STOPPED.into())
    } else {
        Ok(())
    }
}

struct Scan<'a> {
    library: &'a mut Library,
    stop: &'a AtomicBool,
    entries: usize,
    bytes: usize,
}

impl Scan<'_> {
    fn visit(
        &mut self,
        dir: &File,
        prefix: &str,
        depth: usize,
        scope: Scope,
    ) -> Result<(), String> {
        let mut listing = directory::Listing::new(dir).map_err(|_| UNAVAILABLE)?;
        while let Some(entry) = listing.next().map_err(|_| UNAVAILABLE)? {
            check(self.stop)?;
            if self.entries == MAX_ENTRIES || self.library.len() == MAX_DOCUMENTS {
                self.library.limited = true;
                break;
            }
            self.entries += 1;
            let Ok(name) = entry.name.to_str() else {
                self.library.limited = true;
                continue;
            };
            if !scope.accepts(name) {
                continue;
            }
            let app_domain = scope == Scope::Sites && policy::app_domain(name);
            if !app_domain && !policy::visible(name) {
                self.library.limited = true;
                continue;
            }
            let Some(child) = entry.inspect(dir) else {
                self.library.limited = true;
                continue;
            };
            let title = format!("{prefix}{name}");
            if child.is_directory() {
                let Some(next) = scope.folder(name).filter(|_| depth < MAX_DEPTH) else {
                    self.library.limited = true;
                    continue;
                };
                let Some(directory) = child.open(dir) else {
                    self.library.limited = true;
                    continue;
                };
                if app_domain && !directory::excludes_bundle(&directory) {
                    self.library.limited = true;
                    continue;
                }
                self.visit(&directory, &format!("{title}/"), depth + 1, next)?;
                if !child.unchanged(dir, &directory) {
                    return Err(CHANGED.into());
                }
            } else if scope.document(name) {
                let size = child.size();
                if size > MAX_FILE || size > MAX_BYTES - self.bytes {
                    self.library.limited = true;
                    continue;
                }
                // Invalid UTF-8, binary and rejected data count against the same I/O budget.
                self.bytes += size;
                if let Some(document) = read_document(dir, &child, title, scope) {
                    self.library.documents.push(document);
                } else {
                    self.library.limited = true;
                }
            }
        }
        Ok(())
    }
}

fn read_document(
    dir: &File,
    #[cfg(unix)] child: &directory::Child<'_>,
    #[cfg(windows)] child: &directory::Child,
    title: String,
    scope: Scope,
) -> Option<Document> {
    let mut file = child.open(dir)?;
    let size = child.size();
    let mut bytes = Zeroizing::new(vec![0; size]);
    file.read_exact(&mut bytes).ok()?;
    if !child.unchanged(dir, &file) {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return None;
    }
    let mut search = Zeroizing::new(text.to_lowercase());
    if policy::sensitive(&search) {
        return None;
    }
    if scope != Scope::Workspace {
        return legacy::project(scope, title, text);
    }
    search.push('\0');
    search.push_str(&title.to_lowercase());
    Some(Document {
        path: String::new(),
        category: "文件",
        title,
        body: Zeroizing::new(text.to_owned()),
        search,
    })
}
