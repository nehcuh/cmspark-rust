//! Deliberately no merge, overwrite, recursive delete, follow links or
//! copy-on-startup. The only output is a freshly created child. A stopped
//! partial copy remains separate and can never become the default.
use super::*;
use crate::library::{
    directory::{Listing, Root},
    policy,
};
use ring::digest;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path,
};
use zeroize::Zeroizing;

const REJECT: &str =
    "仅能完整复制普通 UTF-8 文本资料（TXT、Markdown）。请移除链接、隐藏项或敏感资料后重试。";
const TOO_LARGE: &str =
    "资料过多。限 8 层、500 个文件、单个 512 KiB、合计 8 MiB。可改为只切换目录。";
const EXISTS: &str = "无法安全新建副本。请核对目录与剩余空间，已有文件未覆盖。";
const STOPPED: &str = "已中止。未切换目录，已写入的独立副本保留在目标位置。";
const MISMATCH: &str = "原件或副本已变化，请重新预检。没有切换目录或删除文件。";
const BOTH: &str = "请为副本选择独立的本机目录，不能使用原目录、子目录或上级目录。";

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    pub files: usize,
    pub bytes: usize,
    hash: [u8; 32],
}
type Data = Zeroizing<Vec<u8>>;
#[derive(Default)]
struct Tree {
    entries: BTreeMap<String, Option<Data>>,
    count: usize,
    bytes: usize,
}
fn running(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        return Err(STOPPED.into());
    }
    Ok(())
}
fn pinned(folder: &Folder) -> Result<Root> {
    folder.check()?;
    let root = Root::open(&folder.path).map_err(|_| CHANGED)?;
    #[cfg(unix)]
    let id = {
        use std::os::unix::fs::MetadataExt;
        let info = root.directory.metadata().map_err(|_| CHANGED)?;
        (info.dev(), info.ino())
    };
    #[cfg(windows)]
    let id = root.id();
    if id != folder.id {
        return Err(CHANGED.into());
    }
    Ok(root)
}
impl Tree {
    fn load(folder: &Folder, stop: &AtomicBool) -> Result<Self> {
        running(stop)?;
        let root = pinned(folder)?;
        let mut tree = Self::default();
        tree.read(&root.directory, "", 0, stop)?;
        if !root.unchanged(&folder.path) {
            return Err(CHANGED.into());
        }
        Ok(tree)
    }
    fn read(&mut self, file: &File, prefix: &str, depth: usize, stop: &AtomicBool) -> Result<()> {
        if depth > 8 {
            return Err(TOO_LARGE.into());
        }
        let mut it = Listing::new(file).map_err(|_| REJECT)?;
        while let Some(entry) = it.next().map_err(|_| REJECT)? {
            running(stop)?;
            if self.entries.len() >= 1024 {
                return Err(TOO_LARGE.into());
            }
            let name = entry.name.to_str().map_err(|_| REJECT)?;
            let child = entry.inspect(file).ok_or(REJECT)?;
            if name == ".DS_Store" && !child.is_directory() {
                continue;
            }
            if !policy::visible(name) {
                return Err(REJECT.into());
            }
            let handle = child.open(file).ok_or(CHANGED)?;
            let key = format!("{prefix}{name}");
            if child.is_directory() {
                if self.entries.insert(key.clone(), None).is_some() {
                    return Err(CHANGED.into());
                }
                self.read(&handle, &format!("{key}/"), depth + 1, stop)?;
            } else {
                if !name.rsplit_once('.').is_some_and(|(_, ext)| {
                    matches!(ext.to_ascii_lowercase().as_str(), "txt" | "md" | "markdown")
                }) {
                    return Err(REJECT.into());
                }
                let len = child.size();
                if len > 512 * 1024 || self.count >= 500 || self.bytes + len > 8 * 1024 * 1024 {
                    return Err(TOO_LARGE.into());
                }
                let mut data = Zeroizing::new(Vec::with_capacity(len));
                (&handle)
                    .take(len as u64 + 1)
                    .read_to_end(&mut data)
                    .map_err(|_| REJECT)?;
                if data.len() != len {
                    return Err(CHANGED.into());
                }
                let text = std::str::from_utf8(&data).map_err(|_| REJECT)?;
                if text.contains('\0') || policy::sensitive(&Zeroizing::new(text.to_lowercase())) {
                    return Err(REJECT.into());
                }
                self.count += 1;
                self.bytes += len;
                if self.entries.insert(key, Some(data)).is_some() {
                    return Err(CHANGED.into());
                }
            }
            if !child.unchanged(file, &handle) {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }
    fn snapshot(&self) -> Snapshot {
        let mut digest = digest::Context::new(&digest::SHA256);
        for (key, data) in &self.entries {
            digest.update(&(key.len() as u64).to_be_bytes());
            digest.update(key.as_bytes());
            digest.update(&[u8::from(data.is_some())]);
            if let Some(data) = data {
                digest.update(&(data.len() as u64).to_be_bytes());
                digest.update(data);
            }
        }
        Snapshot {
            files: self.count,
            bytes: self.bytes,
            hash: digest.finish().as_ref().try_into().expect("SHA256"),
        }
    }
    fn check(&self, plan: &Plan) -> Result<()> {
        if self.snapshot() != plan.snapshot {
            return Err(MISMATCH.into());
        }
        Ok(())
    }
    fn write(self, plan: &Plan, stop: &AtomicBool) -> Result<Folder> {
        running(stop)?;
        let output = create_child(&plan.target, &format!("CMspark-{}", plan.id))?;
        let mut folders = BTreeMap::from([(String::new(), output.clone())]);
        for (key, data) in self.entries {
            running(stop)?;
            let (prefix, name) = key.rsplit_once('/').unwrap_or(("", &key));
            let folder = folders.get(prefix).ok_or(CHANGED)?;
            if let Some(data) = data {
                let root = pinned(folder)?;
                let mut file = create_file(&root, &folder.path, name)?;
                file.write_all(&data)
                    .and_then(|_| file.sync_all())
                    .map_err(|_| EXISTS)?;
                folder.check()?;
            } else {
                let fresh = create_child(folder, name)?;
                folders.insert(key, fresh);
            }
        }
        Ok(output)
    }
}
fn disjoint(source: &Folder, target: &Folder) -> Result<()> {
    fn contains(upper: &Folder, path: &Path) -> bool {
        path.ancestors()
            .any(|p| p == upper.path || crate::execution::patch::workspace_id(p) == Some(upper.id))
    }
    if contains(source, &target.path) || contains(target, &source.path) {
        return Err(BOTH.into());
    }
    Ok(())
}
pub(super) fn prepare(source: Folder, target: Folder, stop: &AtomicBool) -> Result<Plan> {
    running(stop)?;
    disjoint(&source, &target)?;
    target.check()?;
    let snapshot = Tree::load(&source, stop)?.snapshot();
    if snapshot.files == 0 {
        return Err("目录中没有可迁移的文本，请选择只切换目录。".into());
    }
    let plan = Plan {
        id: Uuid::new_v4().to_string(),
        stage: Stage::Copy,
        revision: 1,
        source,
        target,
        output: None,
        snapshot,
    };
    if policy::root(&plan.destination()).is_none() || plan.destination().as_os_str().len() > 4096 {
        return Err(CHANGED.into());
    }
    Ok(plan)
}
pub(super) fn advance(mut plan: Plan, stop: &AtomicBool) -> Result<Plan> {
    running(stop)?;
    disjoint(&plan.source, &plan.target)?;
    plan.target.check()?;
    match plan.stage {
        Stage::Copy => {
            let tree = Tree::load(&plan.source, stop)?;
            tree.check(&plan)?;
            let output = tree.write(&plan, stop)?;
            Tree::load(&output, stop)?.check(&plan)?;
            Tree::load(&plan.source, stop)?.check(&plan)?;
            plan.output = Some(output);
            plan.stage = Stage::Switch;
        }
        Stage::Switch => {
            let output = plan.output.as_ref().ok_or(CHANGED)?;
            Tree::load(&plan.source, stop)?.check(&plan)?;
            Tree::load(output, stop)?.check(&plan)?;
            plan.stage = Stage::Keep;
        }
        Stage::Keep => return Err(EXPIRED.into()),
    }
    running(stop)?;
    plan.revision += 1;
    Ok(plan)
}

pub(super) fn use_builtin(path: PathBuf) -> Result<Folder> {
    if path != builtin()? || policy::root(&path).is_none() {
        return Err(CHANGED.into());
    }
    if let Ok(folder) = Folder::select(path.clone()) {
        return Ok(folder);
    }
    let parent = path.parent().ok_or(CHANGED)?;
    let root = Root::open(parent).map_err(|_| CHANGED)?;
    mkdir(&root, parent, "CMspark-project")?;
    Folder::select(path)
}
fn create_child(parent: &Folder, name: &str) -> Result<Folder> {
    if !policy::visible(name) {
        return Err(REJECT.into());
    }
    let root = pinned(parent)?;
    mkdir(&root, &parent.path, name)?;
    parent.check()?;
    Folder::select(parent.path.join(name))
}

#[cfg(unix)]
fn mkdir(root: &Root, _path: &Path, name: &str) -> Result<()> {
    use std::{ffi::CString, os::fd::AsRawFd};
    let name = CString::new(name).map_err(|_| EXISTS)?;
    // SAFETY: one validated component relative to a live pinned directory.
    if unsafe { libc::mkdirat(root.directory.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
        return Err(EXISTS.into());
    }
    Ok(())
}
#[cfg(unix)]
fn create_file(root: &Root, _path: &Path, name: &str) -> Result<File> {
    use std::{
        ffi::CString,
        os::fd::{AsRawFd, FromRawFd},
    };
    let name = CString::new(name).map_err(|_| EXISTS)?;
    let flags = libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_WRONLY;
    // SAFETY: the parent is pinned, the checked name contains no separator,
    // and a successful exclusive descriptor transfers exactly once.
    let fd = unsafe {
        libc::openat(
            root.directory.as_raw_fd(),
            name.as_ptr(),
            flags,
            0o600 as libc::c_int,
        )
    };
    if fd < 0 {
        return Err(EXISTS.into());
    }
    // SAFETY: a successful openat above returned a new, owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}
#[cfg(windows)]
fn mkdir(root: &Root, path: &Path, name: &str) -> Result<()> {
    // Root pins every ancestor without delete or write sharing. create_dir
    // fails on collision; the ACL helper verifies private output.
    if !root.same_directory(path) || !crate::library::directory::component(name) {
        return Err(CHANGED.into());
    }
    crate::store::migrate::create_private_directory(&path.join(name))
}
#[cfg(windows)]
fn create_file(root: &Root, path: &Path, name: &str) -> Result<File> {
    if !root.same_directory(path) || !crate::library::directory::component(name) {
        return Err(CHANGED.into());
    }
    crate::store::migrate::create_private(&path.join(name))
}
