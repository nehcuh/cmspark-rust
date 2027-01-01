//! Profiles remember a destination, never permission to run it. The native
//! Store owns metadata. Secret lookup is bound to an immutable profile and
//! happens only in the worker for the approved operation.
use super::{Mode, Prepared, Route, policy};
use crate::{Result, Store, protocol::valid_credential};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use zeroize::Zeroizing;

pub(crate) mod panel;
#[cfg(test)]
mod tests;
#[cfg(all(windows, test))]
pub(crate) use tests::live_agent::sample as acp_sample;

const KEY: &str = "native-tool-profiles-v1";
const SERVICE: &str = "com.cmspark.native.tool.v1";
const INVALID: &str = "工具连接配置无效，请核对。";
const VAULT: &str = "未能访问系统凭据库中的工具凭据。请核对授权或重新保存连接。";
const MAX: usize = 32;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Target {
    HttpsOrLoopback {
        url: String,
    },
    Program {
        agent: bool,
        program: PathBuf,
        root: PathBuf,
        args: String,
    },
}

impl Target {
    pub(crate) fn review(&self) -> Result<(String, Option<String>)> {
        let check = self.prepare(Mode::List, "", "")?;
        let binding = if matches!(self, Self::Program { .. }) {
            Some(identity(&check)?)
        } else {
            None
        };
        let preview = check.preview;
        let body = preview
            .split_once('\n')
            .map(|(_, body)| body.to_owned())
            .unwrap_or(preview);
        Ok((body, binding))
    }
    fn prepare(&self, mode: Mode, target: &str, data: &str) -> Result<Prepared> {
        match self {
            Self::HttpsOrLoopback { url } => Prepared::http(mode, url, target, data),
            Self::Program {
                program,
                root,
                args,
                ..
            } => Prepared::inspect(mode, program, root, args, target, data),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Auth {
    Anonymous,
    Bearer,
    Environment { name: String, identity: String },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    id: String,
    pub name: String,
    target: Target,
    auth: Auth,
    pub shared: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

fn fingerprint(data: &impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(data).map_err(|_| INVALID)?;
    Ok(hex::encode(digest(&SHA256, &bytes)))
}

pub(crate) fn agent_origin(invocation: &Prepared) -> Option<(String, String)> {
    let Route::Local(program) = &invocation.route else {
        return None;
    };
    if invocation.mode != Mode::Agent {
        return None;
    }
    let name = program.exe.file_name()?.to_string_lossy();
    Some((format!("桌面 · {name}"), program.root.display().to_string()))
}

pub(crate) fn identity(invocation: &Prepared) -> Result<String> {
    let Route::Local(program) = &invocation.route else {
        return Err(INVALID.into());
    };
    fingerprint(&(&program.exe, &program.root, &program.before))
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && !matches!(name, "__proto__" | "constructor" | "prototype")
        && !policy::sensitive(&name.to_lowercase())
}

fn env_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && (name == "API_KEY" || name.ends_with("_TOKEN") || name.ends_with("_API_KEY"))
        && !["DYLD_", "LD_", "BASH_", "NODE_", "PYTHON", "RUBY", "PERL"]
            .iter()
            .any(|p| name.starts_with(p))
}

impl Profile {
    pub(crate) fn targets(&self, target: &Target) -> bool {
        self.target == *target
    }
    /// Configuration only. Never export the vault binding or environment value
    /// to an editor which can change the executable.
    pub(crate) fn agent_config(&self) -> Option<(&std::path::Path, &std::path::Path, &str)> {
        match &self.target {
            Target::Program {
                agent: true,
                program,
                root,
                args,
            } => Some((program, root, args)),
            _ => None,
        }
    }
    pub(crate) fn local_agent_directory(&self) -> Option<&std::path::Path> {
        match &self.target {
            Target::Program {
                agent: true, root, ..
            } => Some(root.as_path()),
            _ => None,
        }
    }

    pub(crate) fn agent_root(&self) -> Option<&str> {
        match &self.target {
            Target::Program {
                agent: true, root, ..
            } if self.shared && !self.disabled => root.to_str(),
            _ => None,
        }
    }
    pub(crate) fn check_review(&self, binding: Option<&str>) -> Result<()> {
        // Anonymous stdio profiles still refer to an executable and working
        // directory. Recheck their identity just like credentialed profiles.
        if matches!(self.target, Target::Program { .. })
            && (binding.is_none()
                || self.target.review()?.1.as_deref() != binding
                || matches!(&self.auth,Auth::Environment{identity,..} if binding!=Some(identity)))
        {
            return Err("程序或工作目录已变化，请重新核对后再保存。".into());
        }
        Ok(())
    }
    pub(crate) fn new(
        name: &str,
        target: Target,
        shared: bool,
        token: &str,
        env: &str,
    ) -> Result<Self> {
        if !valid_name(name) {
            return Err("名称限 1 至 40 位英文字母、数字、短横线或下划线。".into());
        }
        // Reuse the usual destination + argument validation without sending
        // anything. The actual MCP action or ACP prompt is never a preference.
        let checked = target.prepare(Mode::List, "", "")?;
        #[cfg(windows)]
        if token.len()
            > windows_sys::Win32::Security::Credentials::CRED_MAX_CREDENTIAL_BLOB_SIZE as usize
        {
            return Err("Windows 工具凭据最多 2560 字节。".into());
        }
        if !token.is_empty()
            && (!valid_credential(token) || name.contains(token) || checked.preview.contains(token))
        {
            return Err(
                "凭据请只填写在密钥框，限 4096 位可见 ASCII 字符，不能包含双引号或反斜杠。".into(),
            );
        }
        if token.is_empty() && !env.is_empty() {
            return Err("请填写对应密钥，或清空变量名后保存为匿名连接。".into());
        }
        let auth = match &target {
            _ if token.is_empty() => Auth::Anonymous,
            Target::HttpsOrLoopback { url } if url.starts_with("https://") => Auth::Bearer,
            Target::HttpsOrLoopback { .. } => {
                return Err("仅 HTTPS 服务可使用 Bearer 凭据。".into());
            }
            Target::Program { .. } if env_name(env) => Auth::Environment {
                name: env.to_owned(),
                identity: identity(&checked)?,
            },
            Target::Program { .. } => {
                return Err("请填写大写凭据变量名，如 MCP_TOKEN 或 PROVIDER_API_KEY。".into());
            }
        };
        let profile = Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            target,
            auth,
            shared,
            disabled: false,
        };
        if !token.is_empty()
            && serde_json::to_string(&profile)
                .map_err(|_| INVALID)?
                .contains(token)
        {
            return Err("凭据不能出现在本机连接配置里。".into());
        }
        Ok(profile)
    }

    pub(crate) fn mode(&self) -> Mode {
        if matches!(self.target, Target::Program { agent: true, .. }) {
            Mode::Agent
        } else {
            Mode::List
        }
    }

    pub(crate) fn http(&self) -> bool {
        matches!(self.target, Target::HttpsOrLoopback { .. })
    }

    /// Private local ID, regenerated on replacement. Not an authorization.
    pub(crate) fn connection_id(&self) -> &str {
        &self.id
    }

    pub(crate) fn authenticated(&self) -> bool {
        !matches!(self.auth, Auth::Anonymous)
    }

    pub(crate) fn account(&self) -> Result<String> {
        // A disable/re-enable changes availability, never the credential
        // destination or the original keychain reference.
        let mut binding = self.clone();
        binding.disabled = false;
        fingerprint(&binding)
    }

    pub(crate) fn prepare(&self, mode: Mode, target: &str, data: &str) -> Result<Prepared> {
        if self.disabled {
            return Err("连接已停用。".into());
        }
        if mode == Mode::Terminal || mode.mcp() != self.mode().mcp() {
            return Err(INVALID.into());
        }
        let mut prepared = self.target.prepare(mode, target, data)?;
        let (label, variable) = match &self.auth {
            Auth::Anonymous => ("无凭据".to_owned(), None),
            Auth::Bearer if matches!(&self.target,Target::HttpsOrLoopback{url} if url.starts_with("https://")) => {
                ("Bearer · 系统凭据库".into(), None)
            }
            Auth::Environment {
                name,
                identity: enrolled,
            } if env_name(name) && identity(&prepared)? == *enrolled => {
                (format!("环境变量 {name} · 系统凭据库"), Some(name.clone()))
            }
            _ => return Err("连接或程序已变化，请重新保存并授权。".into()),
        };
        prepared.review_note(&format!("\n连接  {} · {label}", self.name));
        prepared.provider = Some(self.account()?);
        if self.authenticated() {
            prepared.credential = Some(Credential {
                account: self.account()?,
                variable,
            });
        }
        Ok(prepared)
    }
}

pub(crate) fn list(db: &Store) -> Result<Vec<Profile>> {
    let Some(raw) = db.get(KEY)? else {
        return Ok(vec![]);
    };
    if raw.len() > 1024 * 1024 {
        return Err(INVALID.into());
    }
    let profiles: Vec<Profile> = serde_json::from_str(&raw).map_err(|_| INVALID)?;
    if profiles.len() > MAX
        || profiles.iter().enumerate().any(|(i, p)| {
            !valid_name(&p.name)
                || uuid::Uuid::parse_str(&p.id).is_err()
                || profiles[..i]
                    .iter()
                    .any(|prior| prior.id == p.id || prior.name.eq_ignore_ascii_case(&p.name))
        })
    {
        return Err(INVALID.into());
    }
    Ok(profiles)
}

pub(crate) fn change(db: &Store, entry: &Profile, remove: bool) -> Result<Vec<Profile>> {
    let mut profiles = list(db)?;
    if remove {
        let at = profiles.iter().position(|p| p == entry).ok_or(INVALID)?;
        profiles.remove(at);
    } else {
        if profiles.len() >= MAX
            || profiles
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(&entry.name))
        {
            return Err("请使用不同的名称，最多保存 32 个连接。".into());
        }
        profiles.push(entry.clone());
    }
    save(db, &profiles)?;
    Ok(profiles)
}

/// Only an explicitly reviewed private, uncredentialed connection can be
/// replaced without touching extension grants or migrating a vault account.
pub(crate) fn replace_local_agent(db: &Store, old: &Profile, new: &Profile) -> Result<()> {
    if old.name != new.name
        || [old, new]
            .iter()
            .any(|p| p.mode() != Mode::Agent || p.shared || p.disabled || p.authenticated())
    {
        return Err("涉及共享或凭据，请使用新名称另存连接。".into());
    }
    db.with_nonblocking_busy_timeout_ref(|db| {
        let tx = db.savepoint("replace_local_agent")?;
        let mut entries = list(db)?;
        let slot = entries
            .iter_mut()
            .find(|p| *p == old)
            .ok_or("连接已变化，未覆盖。请重选助手。")?;
        *slot = new.clone();
        save(db, &entries)?;
        tx.commit()
    })
}

fn save(db: &Store, profiles: &[Profile]) -> Result<()> {
    let text = serde_json::to_string(&profiles).map_err(|_| INVALID)?;
    if text.len() > 1024 * 1024 {
        return Err("工具连接配置超过 1 MiB。".into());
    }
    db.set(KEY, &text)
}

/// Public replies are built by inclusion. No URL, path, arguments, keychain
/// reference, environment, service output or credential may cross this boundary.
pub(crate) fn public_list(db: &Store, kind: &str) -> Result<Value> {
    let entries = list(db).map_err(|_| "tools_unavailable")?;
    let visible = entries.iter().filter(|p| p.shared);
    match kind {
        "mcp.list" => {
            let servers=visible.filter(|p|p.mode().mcp()).map(|p| {
                let mut config=if p.http(){json!({"transport":"http","url":""})}
                    else{json!({"transport":"stdio","command":""})};
                config["enabled"]=json!(!p.disabled);
                config["trust_level"]=json!("manual");
                json!({"name":p.name,"transport":config["transport"],"enabled":!p.disabled,"trust_level":"manual",
                    "connection":{"status":"disconnected","restart_count":0},
                    "capabilities":{"tools":false,"resources":false,"prompts":false},
                    "tools":[],"resources":[],"prompts":[],"config":config})
            }).collect::<Vec<_>>();
            Ok(json!({"type":kind,"servers":servers,"enabled":panel::enabled(db)?}))
        }
        "acp.list" => {
            let agents = visible
                .filter(|p| p.mode() == Mode::Agent)
                .map(|p| {
                    json!({"id":p.name,"display_name":p.name,"enabled":!p.disabled,
                    "profile":"review_readonly","command":"","source":"config"})
                })
                .collect::<Vec<_>>();
            let enabled = panel::acp_enabled(db)? && agents.iter().any(|a| a["enabled"] == true);
            Ok(
                json!({"type":kind,"enabled":enabled,"agents":agents,"native_review":true,"auto_suggest":false}),
            )
        }
        _ => Err("unsupported_operation".into()),
    }
}

pub(super) struct Credential {
    pub(super) account: String,
    pub(super) variable: Option<String>,
}

#[cfg(not(target_os = "macos"))]
mod vault;
#[cfg(target_os = "macos")]
pub(super) fn read(account: &str) -> Result<Zeroizing<String>> {
    if cfg!(any(test, feature = "snapshot")) {
        return Err(VAULT.into());
    }
    let bytes = Zeroizing::new(
        security_framework::passwords::get_generic_password(SERVICE, account).map_err(|_| VAULT)?,
    );
    let text = std::str::from_utf8(&bytes).map_err(|_| VAULT)?;
    if !valid_credential(text) {
        return Err(VAULT.into());
    }
    Ok(Zeroizing::new(text.to_owned()))
}

#[cfg(not(target_os = "macos"))]
pub(super) fn read(account: &str) -> Result<Zeroizing<String>> {
    if cfg!(any(test, feature = "snapshot")) {
        return Err(VAULT.into());
    }
    let bytes = vault::load(account)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| VAULT)?;
    if !valid_credential(text) {
        return Err(VAULT.into());
    }
    Ok(Zeroizing::new(text.to_owned()))
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn write(account: &str, token: Option<&str>) -> Result<()> {
    if cfg!(any(test, feature = "snapshot")) || token.is_some_and(|t| !valid_credential(t)) {
        return Err(VAULT.into());
    }
    vault::change(account, token)
}
#[cfg(target_os = "macos")]
pub(crate) fn write(account: &str, token: Option<&str>) -> Result<()> {
    if cfg!(any(test, feature = "snapshot")) {
        return Err(VAULT.into());
    }
    use security_framework::passwords::{delete_generic_password, set_generic_password};
    match token {
        Some(token) if valid_credential(token) => {
            set_generic_password(SERVICE, account, token.as_bytes()).map_err(|_| VAULT.into())
        }
        None => match delete_generic_password(SERVICE, account) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == -25300 => Ok(()), // errSecItemNotFound
            Err(_) => Err(VAULT.into()),
        },
        _ => Err(VAULT.into()),
    }
}
