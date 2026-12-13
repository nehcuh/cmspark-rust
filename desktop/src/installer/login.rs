//! Per-user login registration. Only an explicit click in the installed
//! application can create a launcher. Upgrades never recreate a missing one.
use super::*;

const FOREIGN: &str = "登录项已被其他程序修改，请检查启动目录。未修改任何现有启动项。";
const UNAVAILABLE: &str = "请从安装到当前用户的独立应用中设置登录项。";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Off,
    Enabled,
    Unavailable(&'static str),
}

pub(crate) struct Report {
    pub status: Status,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    path: PathBuf,
    sha: String,
}

fn marker(p: &Paths) -> PathBuf {
    p.root.join("login-item.json")
}

fn destination(p: &Paths) -> Result<&Path> {
    p.startup
        .as_deref()
        .filter(|path| {
            path.is_absolute()
                && !path
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
        })
        .ok_or_else(|| INVALID.into())
}

// Treat the current grant only as a receipt, never as an instruction to
// remove a path. Environment changes cannot redirect a previous registration.
fn owned(p: &Paths) -> Result<Option<(String, Option<String>)>> {
    if !exists(&marker(p))? {
        return Ok(None);
    }
    let receipt = bytes(&marker(p), 8192)?;
    let grant: Grant = serde_json::from_slice(&receipt).map_err(|_| FOREIGN)?;
    let path = destination(p)?;
    if grant.path != path || hex::decode_to_slice(&grant.sha, &mut [0u8; 32]).is_err() {
        return Err(FOREIGN.into());
    }
    let login = if exists(path)? {
        platform::prepare(path.parent().ok_or(INVALID)?, false, false)?;
        if sha(&bytes(path, 1024 * 1024)?) != grant.sha {
            return Err(FOREIGN.into());
        }
        Some(grant.sha)
    } else {
        None
    };
    Ok(Some((sha(&receipt), login)))
}

pub(super) fn uninstall(p: &Paths) -> Result<()> {
    if let Some((receipt, login)) = owned(p)? {
        if let Some(hash) = login {
            let path = destination(p)?;
            #[cfg(windows)]
            platform::can_remove(path)?;
            remove(path, &hash)?;
        }
        remove(&marker(p), &receipt)?;
    }
    Ok(())
}

fn read_status(p: &Paths) -> Result<Status> {
    if let Some((_, Some(_))) = owned(p)? {
        return Ok(Status::Enabled);
    }
    if exists(destination(p)?)? {
        return Err(FOREIGN.into());
    }
    Ok(Status::Off)
}

fn change(p: &Paths, clicked: Status) -> Result<()> {
    if read_status(p)? != clicked {
        return Err("登录项状态已变化，请刷新后重试。".into());
    }
    match clicked {
        Status::Unavailable(_) => Err(UNAVAILABLE.into()),
        Status::Enabled => uninstall(p),
        Status::Off => {
            let path = destination(p)?;
            let dir = path.parent().ok_or(INVALID)?;
            let pinned = platform::prepare(dir, true, false)?;
            // Generate a no-argument launcher directly from the verified install
            // root. A user-modified .desktop or .lnk is never copied verbatim.
            let body = platform::launcher(p)?;
            let grant = Grant {
                path: path.into(),
                sha: sha(&body),
            };
            let encoded = serde_json::to_vec(&grant).map_err(|_| INVALID)?;
            if encoded.len() > 8192 || !pinned.same_directory(dir) {
                return Err(INVALID.into());
            }
            let old = owned(p)?;
            if old.as_ref().is_some_and(|(_, hash)| hash.is_some()) {
                return Err(FOREIGN.into());
            }
            // Register ownership before publication. Interruption can leave a
            // harmless, dormant receipt, never an unaccounted launch ticket.
            publish(
                &marker(p),
                &encoded,
                old.as_ref().map(|(hash, _)| hash.as_str()),
                false,
            )?;
            if let Err(e) = publish(path, &body, None, false) {
                if !exists(path)? {
                    remove(&marker(p), &sha(&encoded))?;
                }
                return Err(e);
            }
            Ok(())
        }
    }
}

fn installed(p: &Paths, exe: &Path, loaded: &[u8], clicked: Option<Status>) -> Result<Report> {
    let root = platform::prepare(&p.root, false, true)?;
    let _lock = platform::lock(&p.root)?;
    if !root.same_directory(&p.root) || exe != p.program() {
        return Err(UNAVAILABLE.into());
    }
    let (receipt, _) = Receipt::load(p)?;
    if receipt.next.is_some() || sha(loaded) != receipt.current.sha {
        return Err(UNAVAILABLE.into());
    }
    verified(&p.program(), &receipt.current.sha)?;
    let error = clicked.and_then(|old| change(p, old).err());
    Ok(Report {
        status: read_status(p)?,
        error,
    })
}

pub(crate) fn inspect(clicked: Option<Status>) -> Report {
    let inspect = || -> Result<Report> {
        if cfg!(any(test, feature = "snapshot")) || crate::updates::installed().is_none() {
            return Err(UNAVAILABLE.into());
        }
        let p = Paths::new(|k| std::env::var_os(k).map(PathBuf::from))?;
        let exe = std::env::current_exe().map_err(|_| UNAVAILABLE)?;
        if exe != p.program() {
            return Err(UNAVAILABLE.into());
        }
        installed(&p, &exe, &platform::image()?, clicked)
    };
    inspect().unwrap_or_else(|e| Report {
        status: Status::Unavailable(if e == UNAVAILABLE {
            UNAVAILABLE
        } else {
            FOREIGN
        }),
        error: clicked.map(|_| e),
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixture, install};
    use super::*;

    #[test]
    fn enrollment_requires_the_running_installed_revision_and_a_current_click() {
        let (_tmp, p) = fixture();
        install(&p, "1.0.1", b"first").unwrap();
        let login = destination(&p).unwrap();
        assert!(!login.exists());
        assert!(installed(&p, &p.icon(), b"first", Some(Status::Off)).is_err());
        assert!(installed(&p, &p.program(), b"different", Some(Status::Off)).is_err());
        assert_eq!(
            installed(&p, &p.program(), b"first", None).unwrap().status,
            Status::Off
        );
        assert!(!login.exists() && !marker(&p).exists());
        let report = installed(&p, &p.program(), b"first", Some(Status::Off)).unwrap();
        assert_eq!(report.status, Status::Enabled, "{:?}", report.error);
        let entry = fs::read(login).unwrap();
        #[cfg(target_os = "linux")]
        assert_eq!(entry, platform::launcher(&p).unwrap());
        #[cfg(windows)]
        assert_eq!(&entry[..4], &[76, 0, 0, 0]);
        assert!(
            installed(&p, &p.program(), b"first", Some(Status::Off))
                .unwrap()
                .error
                .is_some()
        );
        install(&p, "1.0.2", b"second").unwrap();
        assert_eq!(fs::read(login).unwrap(), entry);
        assert!(installed(&p, &p.program(), b"first", Some(Status::Enabled)).is_err());
        assert_eq!(
            installed(&p, &p.program(), b"second", Some(Status::Enabled))
                .unwrap()
                .status,
            Status::Off
        );
        assert!(!login.exists() && !marker(&p).exists());
        change(&p, Status::Off).unwrap();
        apply(Action::Uninstall, &p, None).unwrap();
        assert!(!login.exists() && !marker(&p).exists());
    }

    #[test]
    fn deleted_startup_entry_is_not_revived_and_a_foreign_one_is_not_claimed() {
        let (_tmp, p) = fixture();
        install(&p, "1.0.0", b"first").unwrap();
        change(&p, Status::Off).unwrap();
        let path = destination(&p).unwrap();
        fs::remove_file(path).unwrap();
        install(&p, "1.1.0", b"next").unwrap();
        assert_eq!(read_status(&p).unwrap(), Status::Off);
        change(&p, Status::Off).unwrap();
        fs::write(path, b"other launcher").unwrap();
        assert!(change(&p, Status::Enabled).is_err());
        assert!(apply(Action::Uninstall, &p, None).is_err());
        assert_eq!(fs::read(path).unwrap(), b"other launcher");
        assert!(p.program().exists());
        fs::remove_file(marker(&p)).unwrap();
        assert!(change(&p, Status::Off).is_err());
        apply(Action::Uninstall, &p, None).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"other launcher");
    }
}
