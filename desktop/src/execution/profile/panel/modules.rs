//! The legacy workspace switch applies to already shared ACP profiles. It is
//! an additional gate, never a directory permission or a provider of tools.
use super::{
    ACP_ENABLED, Change, Mode, Operation, Reply, Result, Store, Value, acp_enabled, enabled, json,
    list, only,
};

const WORKSPACE: &str = "native-shared-workspace-enabled-v1";
const UNAVAILABLE: &str = "module not available: 独立版不提供该能力或设置。";
const STALE: &str = "工作区设置已变化，请刷新后重新操作。";
const INVALID: &str = "模块请求参数无效。";

pub(super) fn switch(db: &Store, key: &str) -> Result<bool> {
    match db.get(key)?.as_deref() {
        None | Some("1") => Ok(true),
        Some("0") => Ok(false),
        _ => Err(INVALID.into()),
    }
}

pub(super) fn workspace_allowed(db: &Store) -> Result<bool> {
    switch(db, WORKSPACE)
}

fn available(db: &Store) -> Result<bool> {
    Ok(switch(db, ACP_ENABLED)?
        && list(db)?
            .iter()
            .any(|p| p.shared && !p.disabled && p.mode() == Mode::Agent))
}

pub(crate) fn snapshot(db: &Store, kind: &str) -> Result<Value> {
    let ready = available(db)?;
    let active = ready && workspace_allowed(db)?;
    let unsupported = json!({"available":false,"enabled":false});
    Ok(json!({
        "type":kind, "capability_profile":"community", "shell_provision":"unavailable",
        "config_revision":db.host_config_revision()?,
        "modules":{
            "appsec":unsupported, "shell":unsupported,
            "netsec":{"available":false,"enabled":false,"target_allowlist":[],"require_task_auth":true},
            "devsec-workspace":{"available":ready,"enabled":active},
        }
    }))
}

pub(super) fn restore(db: &Store, revision: &str) -> Result<Value> {
    if revision != db.host_config_revision()? || !available(db)? || workspace_allowed(db)? {
        return Err(STALE.into());
    }
    db.set(WORKSPACE, "1")?;
    snapshot(db, "modules.updated")
}

pub(crate) fn request(db: &Store, m: &Value) -> Result<Reply> {
    let kind = m["type"].as_str().ok_or(INVALID)?;
    if m.get("id").is_some_and(|v| {
        !v.as_str().is_some_and(|s| {
            (1..=128).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":_-".contains(&b))
        })
    }) {
        return Err(INVALID.into());
    }
    let receipt = match m.get("profile_receipt_protocol") {
        None => false,
        Some(v) if v.as_u64() == Some(1) => true,
        _ => return Err("PROFILE_RECEIPT_PROTOCOL_INVALID".into()),
    };
    match kind {
        "modules.list" | "modules.set_profile" => {
            let change = kind == "modules.set_profile";
            if change {
                only(
                    m,
                    &[
                        "type",
                        "id",
                        "profile",
                        "profile_receipt_protocol",
                        "config_revision",
                    ],
                )?;
                if m["profile"] != "community" {
                    return Err("独立版仅支持 community，无法开启企业能力。".into());
                }
                if (receipt || m.get("config_revision").is_some())
                    && m["config_revision"] != db.host_config_revision()?
                {
                    return Err("PROFILE_REVISION_INVALID".into());
                }
            } else {
                only(m, &["type", "id", "profile_receipt_protocol"])?;
            }
            let reply = match (receipt, change) {
                (true, false) => "modules.profile.snapshot",
                (true, true) => "modules.profile.result",
                (false, false) => "modules.list",
                (false, true) => "modules.updated",
            };
            let mut frame = snapshot(db, reply)?;
            if receipt {
                frame["profile_receipt_protocol"] = json!(1);
            }
            if change {
                frame["modules_disabled"] = json!([]);
            }
            Ok(Reply::Ready(frame))
        }
        "modules.set_enabled" => {
            only(m, &["type", "id", "module", "enabled", "config_revision"])?;
            if m["module"] != "devsec-workspace" {
                return Err(UNAVAILABLE.into());
            }
            let on = m["enabled"].as_bool().ok_or(INVALID)?;
            let revision = db.host_config_revision()?;
            if m.get("config_revision").is_some_and(|v| *v != revision) {
                return Err(STALE.into());
            }
            if !on {
                // A disable is also a veto of a still-pending restore.
                db.set(WORKSPACE, "0")?;
                return snapshot(db, "modules.updated").map(Reply::Ready);
            }
            if !available(db)? {
                return Err("module not available: 请先在桌面分享并启用 ACP 连接。".into());
            }
            if workspace_allowed(db)? {
                return snapshot(db, "modules.updated").map(Reply::Ready);
            }
            Ok(Reply::Review(Box::new(Change {
                before:list(db)?, global:enabled(db)?, acp:acp_enabled(db)?, mcp_revision:None,
                op:Operation::Workspace(revision),
                summary:"恢复 Chrome 对已分享 ACP 连接的工作区请求？\n影响所有已配对对话。不会重新开启旧会话或恢复目录选择，每次运行和应用改动仍需在桌面单独确认。".into(),
            })))
        }
        // Legacy patches configure shell and network scanning. The workspace
        // module has no editable command policy, path or allowlist.
        "modules.update" => Err(UNAVAILABLE.into()),
        _ => Err(INVALID.into()),
    }
}
