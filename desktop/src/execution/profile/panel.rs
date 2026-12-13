//! Chrome requests are proposals, never permission to start a server.
//! All mutations are bound to the list the user saw before clicking approve.
use super::*;
#[cfg(test)]
mod tests;
use crate::execution::{unsafe_body, unsafe_text};

const ENABLED: &str = "native-shared-mcp-enabled-v1";
const BAD: &str = "不支持该连接设置，请在桌面的「程序与工具」中管理。";
const SECRET: &str = "请在桌面管理带凭据的连接。扩展不能保存密钥或授予永久信任。";
const CHANGED: &str = "工具连接已变化，请刷新后重新操作。";

pub(crate) fn enabled(db: &Store) -> Result<bool> {
    Ok(match db.get(ENABLED)?.as_deref() {
        None => list(db)?.iter().any(|p| p.shared && p.mode().mcp()),
        Some("1") => true,
        Some("0") => false,
        _ => return Err(INVALID.into()),
    })
}
pub(crate) fn available(db: &Store, entry: &Profile) -> bool {
    !entry.disabled && (!entry.shared || !entry.mode().mcp() || enabled(db).unwrap_or(false))
}

pub(crate) fn shared_workspace(db: &Store, path: &std::path::Path) -> Result<bool> {
    if !path.is_absolute()
        || path.to_str().is_none_or(|p| {
            p.len() > 8192 || unsafe_text(p) || policy::sensitive(&p.to_lowercase())
        })
    {
        return Ok(false);
    }
    Ok(list(db)?.iter().any(|p| {
        p.shared
            && !p.disabled
            && matches!(&p.target,Target::Program{agent:true,root,..} if root==path)
    }))
}

pub(crate) enum Reply {
    Ready(Value),
    Review(Box<Change>),
}
pub(crate) struct Change {
    before: Vec<Profile>,
    global: bool,
    op: Operation,
    pub summary: String,
}
enum Operation {
    Set {
        index: Option<usize>,
        name: String,
        target: Target,
        enabled: bool,
    },
    Toggle(usize, bool),
    Delete(usize),
    Global(bool),
    Share(Vec<usize>),
}

fn only(object: &Value, fields: &[&str]) -> Result<()> {
    if object
        .as_object()
        .is_none_or(|m| m.keys().any(|k| !fields.contains(&k.as_str())))
    {
        return Err(BAD.into());
    }
    Ok(())
}
fn input(v: &Value) -> Result<&str> {
    let s = v
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 2048 && !unsafe_text(s))
        .ok_or(BAD)?;
    if policy::sensitive(&s.to_lowercase()) {
        return Err(SECRET.into());
    }
    Ok(s)
}
fn destination(server: &Value) -> Result<(Target, String)> {
    if server.get("headers").is_some()
        || server.get("env").is_some()
        || server
            .get("trust_level")
            .is_some_and(|v| v != "manual" && v != "first-use")
    {
        return Err(SECRET.into());
    }
    match server["transport"].as_str() {
        Some("http") => {
            only(server, &["transport", "enabled", "trust_level", "url"])?;
            let url = input(&server["url"])?;
            let target = Target::HttpsOrLoopback { url: url.into() };
            let (preview, _) = target.review()?;
            Ok((target, preview))
        }
        Some("stdio") => {
            only(
                server,
                &[
                    "transport",
                    "enabled",
                    "trust_level",
                    "command",
                    "cwd",
                    "args",
                ],
            )?;
            // Do not probe a path chosen by the peer until desktop approval.
            let program = PathBuf::from(input(&server["command"])?);
            let root = PathBuf::from(input(&server["cwd"])?);
            if !program.is_absolute() || !root.is_absolute() {
                return Err("请填写程序和工作目录的完整路径。".into());
            }
            let args = match server.get("args") {
                None => "[]".to_string(),
                Some(args)
                    if args
                        .as_array()
                        .is_some_and(|a| a.len() <= 64 && a.iter().all(|v| input(v).is_ok())) =>
                {
                    args.to_string()
                }
                _ => return Err(BAD.into()),
            };
            if args.len() > 4096 || unsafe_body(&args) {
                return Err(BAD.into());
            }
            let summary = format!(
                "程序  {}\n工作目录  {}\n参数  {args}",
                program.display(),
                root.display()
            );
            Ok((
                Target::Program {
                    agent: false,
                    program,
                    root,
                    args,
                },
                summary,
            ))
        }
        _ => Err(BAD.into()),
    }
}

pub(crate) fn prepare(db: &Store, m: &Value) -> Result<Reply> {
    let kind = m["type"].as_str().ok_or(BAD)?;
    let before = list(db)?;
    let global = enabled(db)?;
    let name = m["name"].as_str().filter(|s| valid_name(s));
    let server = |name: &str| {
        before
            .iter()
            .position(|p| p.mode().mcp() && p.shared && p.name == name)
            .ok_or(BAD)
    };
    let flag = |value: bool| if value { "启用" } else { "停用" };
    let (op, summary) = match kind {
        "mcp.list" | "acp.list" => return public_list(db, kind).map(Reply::Ready),
        "mcp.confirm.revoke" => {
            only(m, &["type", "id", "server", "tool"])?;
            let name = input(&m["server"])?;
            server(name)?;
            let tool = m.get("tool").map(input).transpose()?;
            if tool.is_some_and(|s| !valid_name(s)) {
                return Err(BAD.into());
            }
            // A one-shot native approval has no reusable extension grant.
            return Ok(Reply::Ready(
                json!({"type":"mcp.confirm.revoked","server":name,
                "tool":tool,"session_scope":"current_connection","cached_grants":0}),
            ));
        }
        "mcp.add" | "mcp.update" => {
            let add = kind == "mcp.add";
            let key = if add { "server" } else { "patch" };
            only(m, &["type", "id", "name", key])?;
            let name = name.ok_or(BAD)?;
            let index = if add { None } else { Some(server(name)?) };
            if index.is_some_and(|i| before[i].authenticated()) {
                return Err(SECRET.into());
            }
            let cfg = &m[key];
            let (target, display) = destination(cfg)?;
            let enabled = cfg
                .get("enabled")
                .map_or(Some(true), Value::as_bool)
                .ok_or(BAD)?;
            let summary = format!(
                "{} MCP  {name} · {}\n{display}\n仅保存匿名连接，不启动程序。每次运行仍需桌面确认。",
                if add { "新增" } else { "替换" },
                flag(enabled)
            );
            (
                Operation::Set {
                    index,
                    name: name.to_owned(),
                    target,
                    enabled,
                },
                summary,
            )
        }
        "mcp.toggle_server" => {
            only(m, &["type", "id", "name", "enabled"])?;
            let name = name.ok_or(BAD)?;
            let on = m["enabled"].as_bool().ok_or(BAD)?;
            (
                Operation::Toggle(server(name)?, on),
                format!("{} MCP  {name}\n仅修改连接可用性。", flag(on)),
            )
        }
        "mcp.delete" => {
            only(m, &["type", "id", "name"])?;
            let name = name.ok_or(BAD)?;
            let index = server(name)?;
            if before[index].authenticated() {
                return Err(SECRET.into());
            }
            (
                Operation::Delete(index),
                format!("删除本机 MCP 连接  {name}\n此操作无法撤销。"),
            )
        }
        "mcp.toggle_enabled" => {
            only(m, &["type", "id", "enabled"])?;
            let on = m["enabled"].as_bool().ok_or(BAD)?;
            (
                Operation::Global(on),
                format!(
                    "{}全部已分享的 MCP 连接\n不影响仅本机可见的连接。运行仍需逐次批准。",
                    flag(on)
                ),
            )
        }
        "acp.rediscover" => {
            only(m, &["type", "id"])?;
            // Only recheck explicitly shared profiles. Never expose shell
            // aliases, PATH or a user's unshared software inventory.
            let mut reply = public_list(db, "acp.list")?;
            let agents = reply["agents"].as_array_mut().ok_or(BAD)?;
            for agent in agents.iter_mut() {
                let entry = before.iter().find(|p| p.name == agent["id"]).ok_or(BAD)?;
                agent["enabled"] = json!(entry.prepare(Mode::Agent, "检查可用性", "").is_ok());
            }
            reply["enabled"] = json!(agents.iter().any(|a| a["enabled"] == true));
            reply["scope"] = json!("shared_profiles");
            return Ok(Reply::Ready(reply));
        }
        "acp.adopt_discovered" => {
            only(m, &["type", "id"])?;
            // The safe discovery set is native, user-configured ACP. Secret
            // profiles must be explicitly shared when enrolled in Keychain.
            let indices = before
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.mode() == Mode::Agent && !p.shared && !p.authenticated() && !p.disabled
                })
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            let names = indices
                .iter()
                .map(|&i| before[i].name.as_str())
                .collect::<Vec<_>>()
                .join("、");
            let summary = if names.is_empty() {
                "没有可分享的匿名 ACP 连接。可在桌面选择程序并保存连接。".into()
            } else {
                format!(
                    "向已配对扩展分享以下 ACP 连接名称\n{names}\n扩展可请求运行，程序和任务由你逐次确认。"
                )
            };
            (Operation::Share(indices), summary)
        }
        _ => return Err(BAD.into()),
    };
    Ok(Reply::Review(Box::new(Change {
        before,
        global,
        op,
        summary,
    })))
}

impl Change {
    pub(crate) fn approve(self, db: &Store) -> Result<Value> {
        let mut rows = list(db)?;
        if rows != self.before || enabled(db)? != self.global {
            return Err(CHANGED.into());
        }
        match self.op {
            Operation::Set {
                index,
                name,
                target,
                enabled,
            } => {
                let mut p = Profile::new(&name, target, true, "", "").map_err(|_| BAD)?;
                p.disabled = !enabled;
                if let Some(i) = index {
                    rows[i] = p;
                } else {
                    if rows.len() >= MAX || rows.iter().any(|p| p.name.eq_ignore_ascii_case(&name))
                    {
                        return Err(BAD.into());
                    }
                    rows.push(p);
                }
            }
            Operation::Delete(i) => {
                rows.remove(i);
            }
            Operation::Toggle(i, on) => rows[i].disabled = !on,
            Operation::Global(on) => {
                db.set(ENABLED, if on { "1" } else { "0" })?;
                return public_list(db, "mcp.list");
            }
            Operation::Share(indices) => {
                for &i in &indices {
                    rows[i].shared = true;
                }
                save(db, &rows)?;
                let mut reply = public_list(db, "acp.list")?;
                reply["adopted"] = json!(indices.len());
                return Ok(reply);
            }
        }
        save(db, &rows)?;
        let mut reply = public_list(db, "mcp.list")?;
        reply["type"] = json!("mcp.servers.updated");
        Ok(reply)
    }
}

pub(crate) fn agent(db: &Store, m: &Value) -> Result<(Profile, Prepared)> {
    only(
        m,
        &[
            "type",
            "id",
            "operation_id",
            "agent_id",
            "thread_id",
            "workspace_root",
            "goal",
            "mode",
            "cloud_disclosure_accepted",
            "page_context",
            "page_url",
            "page_title",
            "repo_hint",
        ],
    )?;
    if m["type"] != "acp.ui_start"
        || m["cloud_disclosure_accepted"] != true
        || m.get("mode").is_some_and(|mode| mode != "review_readonly")
    {
        return Err("仅支持明确同意云端披露的单次 ACP 审查。".into());
    }
    let requested = input(&m["agent_id"])?;
    let profile = list(db)?
        .into_iter()
        .find(|p| p.name == requested && p.shared && p.mode() == Mode::Agent && !p.disabled)
        .ok_or(BAD)?;
    let Target::Program { root, .. } = &profile.target else {
        return Err(BAD.into());
    };
    if m["workspace_root"].as_str() != root.to_str() {
        return Err("请使用在桌面保存的工作目录。".into());
    }
    let goal = m["goal"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(BAD)?;
    // No implicit page context is forwarded to the child.
    let prepared = profile.prepare(Mode::Agent, goal, "").map_err(|_| BAD)?;
    Ok((profile, prepared))
}
