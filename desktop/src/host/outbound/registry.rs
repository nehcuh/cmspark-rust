//! The notebook stores only verifier digests. No clipboard, page or model
//! settings are read back when the service is restored.
use crate::{Result, store::Store};
use chrono::Utc;
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::path::Path;
use zeroize::Zeroizing;

const PREF: &str = "outbound-mcp-v1";
const LIFE: i64 = 30 * 24 * 60 * 60;
const INVALID: &str = "外部助手登记信息无效，服务已停用。";

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub(crate) enum ClientKind {
    Codex,
    Claude,
    Kimi,
    Other,
}

impl ClientKind {
    pub(crate) const ALL: [Self; 4] = [Self::Codex, Self::Claude, Self::Kimi, Self::Other];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
            Self::Kimi => "Kimi Code",
            Self::Other => "其他 MCP 客户端",
        }
    }
    pub(super) fn config(self, exe: &Path, token: &str) -> Result<Zeroizing<String>> {
        let exe = exe
            .to_str()
            .filter(|s| !s.chars().any(char::is_control) && exe.is_absolute())
            .ok_or("无法定位桌面程序。")?;
        if self == Self::Codex {
            let quoted = serde_json::to_string(exe).map_err(|_| INVALID)?;
            return Ok(Zeroizing::new(format!(
                "[mcp_servers.cmspark]\ncommand = {quoted}\nargs = [\"mcp-serve\"]\ntool_timeout_sec = 130\n\n[mcp_servers.cmspark.env]\nCMSPARK_OUTBOUND_GRANT = \"{token}\"\n"
            )));
        }
        let config = serde_json::json!({"mcpServers":{"cmspark":{"command":exe,"args":["mcp-serve"],"env":{"CMSPARK_OUTBOUND_GRANT":token}}}});
        serde_json::to_string_pretty(&config)
            .map(Zeroizing::new)
            .map_err(|_| INVALID.into())
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    pub kind: ClientKind,
    pub interactive: bool,
    pub hash: String,
    pub issued: i64,
}

impl Grant {
    pub fn expires(&self) -> i64 {
        self.issued.saturating_add(LIFE)
    }
    pub fn valid(&self) -> bool {
        (self.issued..self.expires()).contains(&Utc::now().timestamp())
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registry {
    pub paused: bool,
    pub grants: Vec<Grant>,
}

impl Registry {
    pub fn load(db: &Store) -> Result<Self> {
        let Some(raw) = db.get(PREF)? else {
            return Ok(Self::default());
        };
        if raw.len() > 4096 {
            return Err(INVALID.into());
        }
        let mut data: Self = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        for (i, g) in data.grants.iter().enumerate() {
            if g.hash.len() != 64
                || !g
                    .hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || data.grants[..i]
                    .iter()
                    .any(|p| p.hash == g.hash || p.kind == g.kind)
            {
                return Err(INVALID.into());
            }
        }
        data.grants.retain(Grant::valid);
        Ok(data)
    }
    pub fn save(&self, db: &Store) -> Result<()> {
        db.set(PREF, &serde_json::to_string(self).map_err(|_| INVALID)?)
    }
    #[cfg(test)]
    pub fn issue(
        &mut self,
        db: &Store,
        kind: ClientKind,
        interactive: bool,
        exe: &Path,
    ) -> Result<Zeroizing<String>> {
        self.provision(db, kind, interactive, exe, |_| Ok(()))
    }

    // Stage only the verifier, without making it effective. If file insertion or copy
    // fails, no grant exists in memory or on disk, even after a restart.
    pub(super) fn provision(
        &mut self,
        db: &Store,
        kind: ClientKind,
        interactive: bool,
        exe: &Path,
        install: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Zeroizing<String>> {
        if self.paused {
            return Err("服务已暂停。".into());
        }
        if self.grants.iter().any(|g| g.kind == kind && g.valid()) {
            return Err("已登记。更换配置前请先撤销旧登记。".into());
        }
        let secret = Zeroizing::new(format!("cmg_{}", crate::host::wire::key::random::<32>()?));
        let config = kind.config(exe, &secret)?;
        install(&config)?;
        self.grants.retain(Grant::valid);
        self.grants.push(Grant {
            kind,
            interactive,
            hash: hex::encode(digest(&SHA256, secret.as_bytes())),
            issued: Utc::now().timestamp(),
        });
        if let Err(e) = self.save(db) {
            self.grants.pop();
            return Err(e);
        }
        Ok(config)
    }
    pub fn get(&self, hash: &str) -> Option<&Grant> {
        if self.paused {
            return None;
        }
        self.grants.iter().find(|g| g.hash == hash && g.valid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_digest_survives_restart_and_pause_cannot_be_bypassed() {
        let db = Store::memory();
        let exe = std::env::current_exe().unwrap();
        let mut reg = Registry::default();
        let config = reg.issue(&db, ClientKind::Claude, false, &exe).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&config).unwrap();
        let token = raw["mcpServers"]["cmspark"]["env"]["CMSPARK_OUTBOUND_GRANT"]
            .as_str()
            .unwrap();
        let key = hex::encode(digest(&SHA256, token.as_bytes()));
        assert!(!db.get(PREF).unwrap().unwrap().contains(token));
        assert!(!Registry::load(&db).unwrap().get(&key).unwrap().interactive);
        assert!(reg.get("cmg_fake").is_none());
        assert!(reg.issue(&db, ClientKind::Claude, true, &exe).is_err());
        reg.paused = true;
        reg.save(&db).unwrap();
        assert!(Registry::load(&db).unwrap().get(&key).is_none());
        reg.paused = false;
        reg.grants[0].issued -= LIFE;
        assert!(reg.get(&key).is_none());
        let text = reg.issue(&db, ClientKind::Codex, true, &exe).unwrap();
        assert!(text.starts_with("[mcp_servers.cmspark]"));
        assert_eq!(reg.grants.len(), 1);
        assert!(Registry::load(&db).unwrap().get(&key).is_none());
        db.set(PREF, "{\"grants\":[],\"paused\":false,\"admin\":true}")
            .unwrap();
        assert!(Registry::load(&db).is_err());
    }
}
