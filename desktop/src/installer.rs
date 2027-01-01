//! Explicit per-user replacement of the independent desktop. No elevation,
//! services, network requests or writes to the workspace database.
use crate::{
    Result,
    library::directory::{self, Root},
    updates::Version,
};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[cfg(windows)]
mod dialog;
pub(crate) mod login;
mod platform;
#[cfg(any(windows, test))]
mod setup;
use platform::{EXE, ICON, IMAGE};

const INVALID: &str = "安装路径或文件已变化，请核对本机目录。未识别的文件不会被替换。";
const LOCKED: &str = "请先完全退出 CMspark Native，确认没有其他安装或升级正在执行。";
const FAILED: &str = "无法保存原生应用，请检查可用空间和当前用户目录权限。";
const FORMAT: &str = "io.cmspark.Native/user/1";
const LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Install,
    Rollback,
    Uninstall,
}

// Keep the release label contiguous so the cross-platform packager can
// reject a different or unstamped binary without executing foreign code.
fn version() {
    #[cfg(not(any(debug_assertions, feature = "snapshot")))]
    let _ = std::io::stdout()
        .write_all(concat!("CMspark Native ", env!("CARGO_PKG_VERSION"), "\n").as_bytes());
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    println!("{}", crate::updates::build_label());
}

pub(crate) fn command() {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    #[cfg(windows)]
    if first.as_deref() == Some(std::ffi::OsStr::new("--setup"))
        || (first.is_none() && std::env::current_exe().is_ok_and(|path| setup::is_setup(&path)))
    {
        if args.next().is_some() || cfg!(feature = "snapshot") {
            std::process::exit(2);
        }
        std::process::exit(dialog::run(paths()));
    }
    let action = match first.and_then(|s| s.into_string().ok()).as_deref() {
        Some("--version") => {
            if args.next().is_some() {
                std::process::exit(2);
            }
            version();
            std::process::exit(0);
        }
        Some("--install-user") => Action::Install,
        Some("--rollback-user") => Action::Rollback,
        Some("--uninstall-user") => Action::Uninstall,
        _ => return,
    };
    if args.next().is_some() || cfg!(feature = "snapshot") {
        std::process::exit(2);
    }
    let result = paths().and_then(|p| {
        execute(action, &p)?;
        println!(
            "{}",
            serde_json::json!({"ok":true,"program":p.program(),"menu":p.link,"data":p.data})
        );
        Ok(())
    });
    match result {
        Ok(()) => std::process::exit(0),
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1)
        }
    }
}

fn paths() -> Result<Paths> {
    Paths::new(|k| std::env::var_os(k).map(PathBuf::from))
}

/// Renaming a download must not turn a normal portable launch into an
/// implicit install. The installed image itself cannot replace a running exe.
#[cfg(windows)]
pub(crate) fn portable_source() -> Option<PathBuf> {
    if cfg!(any(test, feature = "snapshot", debug_assertions)) {
        return None;
    }
    let source = std::env::current_exe().ok()?;
    let target = paths().ok()?.program();
    (!source.as_os_str().eq_ignore_ascii_case(target.as_os_str())).then_some(source)
}

#[cfg(windows)]
pub(crate) fn show_wizard() {
    let Some(source) = portable_source() else {
        return;
    };
    // No install arguments, custom targets or inherited command line.
    // The regular wizard independently checks ownership and the idle lock.
    if std::process::Command::new(source)
        .arg("--setup")
        .spawn()
        .is_err()
    {
        dialog::run(Err("无法打开安装向导。请重新运行下载的安装程序。".into()));
    }
}

/// The interactive and unattended entry points use the exact same source,
/// locks, receipts, upgrade rules and ownership checks.
fn execute(action: Action, p: &Paths) -> Result<()> {
    if action != Action::Install
        && let Ok(target) = p.program().canonicalize()
        && std::env::current_exe()
            .and_then(|file| file.canonicalize())
            .ok()
            .as_ref()
            == Some(&target)
    {
        return Err("请从下载的安装程序或解压后的安装包执行回退或卸载。".into());
    }
    let source = if action == Action::Install {
        let version = crate::updates::installed().ok_or(INVALID)?;
        Some((version, platform::image()?))
    } else {
        None
    };
    apply(action, p, source)
}

struct Paths {
    root: PathBuf,
    link: PathBuf,
    data: PathBuf,
    startup: Option<PathBuf>,
}

impl Paths {
    fn new(get: impl Fn(&str) -> Option<PathBuf>) -> Result<Self> {
        let data = crate::data_path(&get).ok_or(INVALID)?;
        let base = data.parent().ok_or(INVALID)?;
        #[cfg(target_os = "linux")]
        let (root, link) = (
            base.join("cmspark-native-app"),
            base.join("applications/io.cmspark.Native.desktop"),
        );
        #[cfg(windows)]
        let (root, link) = (
            base.join("Programs").join("CMspark Native"),
            get("APPDATA")
                .ok_or(INVALID)?
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
                .join("CMspark Native.lnk"),
        );
        for path in [&data, &root, &link] {
            if !path.is_absolute()
                || path
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir))
            {
                return Err(INVALID.into());
            }
        }
        #[cfg(target_os = "linux")]
        let startup = get("XDG_CONFIG_HOME")
            .filter(|p| p.is_absolute())
            .or_else(|| get("HOME").map(|p| p.join(".config")))
            .map(|p| p.join("autostart/io.cmspark.Native.desktop"));
        #[cfg(windows)]
        let startup = link
            .parent()
            .map(|p| p.join("Startup").join("CMspark Native.lnk"));
        Ok(Self {
            root,
            link,
            data,
            startup,
        })
    }
    fn program(&self) -> PathBuf {
        self.root.join(EXE)
    }
    fn icon(&self) -> PathBuf {
        self.root.join(ICON)
    }
    fn receipt(&self) -> PathBuf {
        self.root.join("installed.json")
    }
    fn backup(&self, revision: &Revision) -> PathBuf {
        self.root.join(format!("previous-{}.bin", revision.sha))
    }
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(digest(&SHA256, bytes).as_ref())
}

fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(INVALID.into()),
    }
}

fn read(mut file: File, limit: u64) -> Result<Vec<u8>> {
    let size = file.metadata().map_err(|_| INVALID)?.len();
    if !(1..=limit).contains(&size) {
        return Err(INVALID.into());
    }
    let mut bytes = Vec::with_capacity(size as usize);
    (&mut file)
        .take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 != size {
        return Err(INVALID.into());
    }
    Ok(bytes)
}

fn bytes(path: &Path, limit: u64) -> Result<Vec<u8>> {
    read(
        directory::selected(path, false).map_err(|_| INVALID)?,
        limit,
    )
}

fn verified(path: &Path, expected: &str) -> Result<Vec<u8>> {
    let value = bytes(path, LIMIT)?;
    if sha(&value) != expected {
        return Err(INVALID.into());
    }
    Ok(value)
}

fn remove(path: &Path, expected: &str) -> Result<()> {
    verified(path, expected)?;
    fs::remove_file(path).map_err(|_| FAILED.into())
}

/// All writes use same-directory atomic publication. Never overwrite an
/// unexpected menu entry, a user file, a symlink or another application.
fn publish(path: &Path, body: &[u8], expected: Option<&str>, executable: bool) -> Result<()> {
    let parent = path.parent().ok_or(INVALID)?;
    let root = Root::open(parent).map_err(|_| INVALID)?;
    let mut file = NamedTempFile::new_in(parent).map_err(|_| FAILED)?;
    file.write_all(body).map_err(|_| FAILED)?;
    platform::permissions(file.as_file(), executable)?;
    file.as_file().sync_all().map_err(|_| FAILED)?;
    if !root.same_directory(parent) {
        return Err(INVALID.into());
    }
    if let Some(old) = expected {
        verified(path, old)?;
        file.persist(path).map_err(|_| FAILED)?;
    } else {
        file.persist_noclobber(path).map_err(|_| INVALID)?;
    }
    #[cfg(target_os = "linux")]
    root.directory.sync_all().map_err(|_| FAILED)?;
    Ok(())
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
struct Revision {
    version: String,
    sha: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    format: String,
    current: Revision,
    prior: Option<Revision>,
    next: Option<Revision>,
    icon: String,
    // Transient only. Settled receipts remain readable by earlier versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_icon: Option<String>,
    link: String,
}

impl Receipt {
    fn load(p: &Paths) -> Result<(Self, String)> {
        let data = bytes(&p.receipt(), 8192)?;
        let mut item: Self = serde_json::from_slice(&data).map_err(|_| INVALID)?;
        if item.format != FORMAT
            || hex::decode_to_slice(&item.icon, &mut [0u8; 32]).is_err()
            || item.next_icon.as_ref().is_some_and(|next| {
                item.next.is_some() || *next == item.icon || *next != sha(IMAGE)
            })
            || [&item.prior, &item.next]
                .into_iter()
                .flatten()
                .any(|r| r.sha == item.current.sha)
        {
            return Err(INVALID.into());
        }
        for revision in [Some(&item.current), item.prior.as_ref(), item.next.as_ref()]
            .into_iter()
            .flatten()
        {
            if Version::parse(&revision.version).is_none()
                || hex::decode_to_slice(&revision.sha, &mut [0u8; 32]).is_err()
            {
                return Err(INVALID.into());
            }
        }
        // An interrupted icon replacement can leave the old file or this
        // installer's embedded artwork. Never adopt an unrecorded third file.
        let actual = sha(&bytes(&p.icon(), LIMIT)?);
        if actual != item.icon && item.next_icon.as_ref() != Some(&actual) {
            return Err(INVALID.into());
        }
        item.icon = actual;
        verified(&p.link, &item.link)?;
        if let Some(prior) = &item.prior {
            verified(&p.backup(prior), &prior.sha)?;
        }
        Ok((item, sha(&data)))
    }

    fn save(&self, p: &Paths, old: Option<&str>) -> Result<String> {
        let data = serde_json::to_vec(self).map_err(|_| FAILED)?;
        publish(&p.receipt(), &data, old, false)?;
        Ok(sha(&data))
    }

    fn refresh_icon(&mut self, p: &Paths, receipt: &str) -> Result<()> {
        let next = sha(IMAGE);
        if self.icon == next {
            return Ok(());
        }
        self.next_icon = Some(next.clone());
        let pending = self.save(p, Some(receipt))?;
        publish(&p.icon(), IMAGE, Some(&self.icon), false)?;
        self.icon = next;
        self.next_icon = None;
        self.save(p, Some(&pending))?;
        Ok(())
    }

    // A crash between the receipt update and binary replacement leaves
    // exactly two admissible hashes. Never trust a third file as a revision.
    fn reconcile(&mut self, p: &Paths, receipt: &mut String) -> Result<()> {
        let Some(next) = self.next.take() else {
            return Ok(());
        };
        let actual = sha(&bytes(&p.program(), LIMIT)?);
        let backup = p.backup(&self.current);
        verified(&backup, &self.current.sha)?;
        let obsolete = if actual == next.sha {
            self.prior
                .replace(std::mem::replace(&mut self.current, next))
        } else if actual == self.current.sha {
            Some(self.current.clone())
        } else {
            return Err(INVALID.into());
        };
        *receipt = self.save(p, Some(receipt))?;
        if let Some(old) = obsolete {
            remove(&p.backup(&old), &old.sha)?;
        }
        Ok(())
    }
}

fn initial(p: &Paths, rev: Revision, body: &[u8]) -> Result<()> {
    if [&p.program(), &p.icon(), &p.link]
        .iter()
        .any(|path| exists(path) != Ok(false))
    {
        return Err(INVALID.into());
    }
    let mut owned = Vec::new();
    let result = (|| {
        let mut create = |path: PathBuf, data: &[u8], exe: bool| -> Result<String> {
            publish(&path, data, None, exe)?;
            let hash = sha(data);
            owned.push((path, hash.clone()));
            Ok(hash)
        };
        create(p.program(), body, true)?;
        let icon = create(p.icon(), IMAGE, false)?;
        let link = create(p.link.clone(), &platform::launcher(p)?, false)?;
        Receipt {
            format: FORMAT.into(),
            current: rev,
            prior: None,
            next: None,
            icon,
            next_icon: None,
            link,
        }
        .save(p, None)?;
        Ok(())
    })();
    if result.is_err() {
        for (path, expected) in owned.into_iter().rev() {
            let _ = remove(&path, &expected);
        }
    }
    result
}

fn apply(action: Action, p: &Paths, source: Option<(Version, Vec<u8>)>) -> Result<()> {
    let install = action == Action::Install;
    if !install && !exists(&p.receipt())? {
        return Err("尚未安装 CMspark Native。".into());
    }
    // An installed or portable window may own the same workspace. Do not
    // attempt to stop it or create/open the user's database.
    let lock = p.data.join("native.lock");
    let _idle = if exists(&lock)? {
        let file = directory::selected(&lock, false).map_err(|_| LOCKED)?;
        file.try_lock().map_err(|_| LOCKED)?;
        Some(file)
    } else {
        None
    };
    let root = platform::prepare(&p.root, install, true)?;
    let menu = p.link.parent().ok_or(INVALID)?;
    let launcher = platform::prepare(menu, install, false)?;
    let _exclusive = platform::lock(&p.root)?;
    if !root.same_directory(&p.root) || !launcher.same_directory(menu) {
        return Err(INVALID.into());
    }
    let target = source.map(|(v, body)| {
        (
            Revision {
                version: v.to_string(),
                sha: sha(&body),
            },
            body,
        )
    });
    if !exists(&p.receipt())? {
        let (rev, body) = target.ok_or("未找到由独立版安装的程序。")?;
        return initial(p, rev, &body);
    }
    let (mut item, mut receipt) = Receipt::load(p)?;
    item.reconcile(p, &mut receipt)?;
    let current = verified(&p.program(), &item.current.sha)?;
    if item.next_icon.take().is_some() {
        // load() resolved the accepted icon on disk. Finish that transaction
        // before another operation can change the binary or remove files.
        receipt = item.save(p, Some(&receipt))?;
    }
    let (rev, body) = match action {
        Action::Install => {
            let (rev, body) = target.ok_or(INVALID)?;
            if Version::parse(&rev.version) < Version::parse(&item.current.version) {
                return Err("安装包版本较低。请使用 --rollback-user 回退到上一次安装。".into());
            }
            (rev, body)
        }
        Action::Rollback => {
            let rev = item.prior.clone().ok_or("没有可回退的上一个版本。")?;
            let body = verified(&p.backup(&rev), &rev.sha)?;
            (rev, body)
        }
        Action::Uninstall => {
            let mut files = vec![
                (p.program(), &item.current.sha),
                (p.link.clone(), &item.link),
                (p.icon(), &item.icon),
            ];
            if let Some(old) = &item.prior {
                files.push((p.backup(old), &old.sha));
            }
            files.push((p.receipt(), &receipt));
            #[cfg(windows)]
            for (path, _) in &files {
                platform::can_remove(path)?;
            }
            login::uninstall(p)?;
            for (path, expected) in files {
                remove(&path, expected)?;
            }
            return Ok(());
        }
    };
    if rev.sha != item.current.sha {
        let backup = p.backup(&item.current);
        if exists(&backup)? {
            verified(&backup, &item.current.sha)?;
        } else {
            publish(&backup, &current, None, false)?;
        }
        item.next = Some(rev);
        receipt = item.save(p, Some(&receipt))?;
        publish(&p.program(), &body, Some(&item.current.sha), true)?;
        item.reconcile(p, &mut receipt)?;
    }
    // The launcher keeps a stable path across upgrades and binary rollbacks.
    if install {
        item.refresh_icon(p, &receipt)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
