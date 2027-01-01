//! A single fenced proposal is data only. Resolve it against the approved
//! workspace, then recheck every file before applying its exact hunks.
//! No patch programs, fuzzy matching, deletes, mode changes, or command text.
use crate::{
    Result,
    library::{directory::Root, policy},
};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
mod parse;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod private_config;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
mod windows;
use platform::{Stamp, id};
#[cfg(windows)]
use windows as platform;

const LIMIT: usize = 512 * 1024;
const REJECT: &str = "只支持工作区内普通 UTF-8 文本的完整补丁。请检查路径、文件状态和上下文。";
const CHANGED: &str = "工作区或原文件已变化，请重新生成并核对差异。";
const STOP: &str = "已停止。请核对工作区中的实际文件。";

pub(crate) fn workspace_id(path: &Path) -> Option<(u64, u64)> {
    id(&Root::open(path).ok()?).ok()
}

#[derive(Clone)]
pub(crate) struct Draft {
    diff: String,
    edits: Vec<parse::Edit>,
}
pub(crate) struct Review {
    pub preview: String,
    files: Vec<Change>,
    base: PathBuf,
}
struct Change {
    path: PathBuf,
    parent: Root,
    before: Option<(Stamp, String)>,
    after: String,
}

fn content(file: &mut File) -> io::Result<String> {
    let mut text = String::new();
    file.take(LIMIT as u64 + 1).read_to_string(&mut text)?;
    if text.len() > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

impl Draft {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (diff, edits) = parse::parse(text)?;
        Some(Self { diff, edits })
    }
    pub(crate) fn review(self, approved: &super::Prepared, stop: &AtomicBool) -> Result<Review> {
        let super::Route::Local(program) = &approved.route else {
            return Err(REJECT.into());
        };
        let base = &program.root;
        let label = policy::root(base).ok_or(REJECT)?;
        let root = Root::open(base).map_err(|_| REJECT)?;
        let proof = &program.before.1;
        if id(&root).map_err(|_| REJECT)? != (proof.dev, proof.ino) {
            return Err(CHANGED.into());
        }
        let volume = id(&root).map_err(|_| REJECT)?.0;
        let mut files = Vec::new();
        let mut ids = std::collections::HashSet::new();
        for edit in self.edits {
            if stop.load(Ordering::Acquire) {
                return Err(STOP.into());
            }
            let mut path = base.to_owned();
            let mut parent = Root::open(base).map_err(|_| REJECT)?;
            let mut components = edit.path.split('/').peekable();
            while let Some(part) = components.next() {
                #[cfg(windows)]
                if !crate::library::directory::component(part) {
                    return Err(REJECT.into());
                }
                path.push(part);
                if components.peek().is_some() {
                    parent = Root::open(&path).map_err(|_| REJECT)?;
                    if id(&parent).map_err(|_| REJECT)?.0 != volume {
                        return Err(REJECT.into());
                    }
                }
            }
            let before = platform::snapshot(&parent, &path).map_err(|_| REJECT)?;
            if edit.new != before.is_none()
                || before.as_ref().is_some_and(|(s, _)| !ids.insert(s.id))
            {
                return Err(REJECT.into());
            }
            let original = before.as_ref().map_or("", |(_, s)| s.as_str());
            let after = edit.render(original).ok_or(REJECT)?;
            files.push(Change {
                path,
                parent,
                before,
                after,
            });
        }
        if !root.unchanged(base) {
            return Err(CHANGED.into());
        }
        let preview = format!(
            "工作区  {} · {label}\n共 {} 个文件\n\n{}",
            base.display(),
            files.len(),
            self.diff
        );
        Ok(Review {
            preview,
            files,
            base: base.to_owned(),
        })
    }
}

impl Change {
    fn current(&self) -> io::Result<bool> {
        let dir = self.path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let now = Root::open(dir)?;
        Ok(id(&now)? == id(&self.parent)?
            && platform::snapshot(&self.parent, &self.path)? == self.before)
    }
}

impl Review {
    pub(crate) fn reviewed_files(&self) -> String {
        self.files
            .iter()
            .filter_map(|change| change.path.strip_prefix(&self.base).ok()?.to_str())
            .collect::<Vec<_>>()
            .join("、")
    }
    pub(crate) fn apply(self, stop: &AtomicBool) -> Result<usize> {
        for change in &self.files {
            if stop.load(Ordering::Acquire) {
                return Err(STOP.into());
            }
            if !change.parent.unchanged(change.path.parent().ok_or(REJECT)?)
                || !change.current().unwrap_or(false)
            {
                return Err(CHANGED.into());
            }
        }
        for (i, change) in self.files.iter().enumerate() {
            if stop.load(Ordering::Acquire) {
                return Err(format!("已处理 {i} 个文件。{STOP}"));
            }
            if platform::commit(change, stop).is_err() {
                return Err(format!(
                    "已完成 {i} 个文件，后续写入已停止。请检查文件和目录中的 .cmspark-review- 恢复副本。"
                ));
            }
        }
        Ok(self.files.len())
    }
}
#[cfg(test)]
mod tests;
