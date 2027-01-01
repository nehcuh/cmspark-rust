//! Chrome requests are proposals, never permission to start a server.
//! All mutations are bound to the list the user saw before clicking approve.
use super::*;
pub(crate) mod modules;
#[cfg(test)]
mod tests;
use crate::execution::{unsafe_body, unsafe_text};

const ENABLED: &str = "native-shared-mcp-enabled-v1";
const ACP_ENABLED: &str = "native-shared-acp-enabled-v1";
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
pub(crate) fn acp_enabled(db: &Store) -> Result<bool> {
    Ok(modules::workspace_allowed(db)? && modules::switch(db, ACP_ENABLED)?)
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
    mcp_revision: Option<String>,
    acp: bool,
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
    Acp(bool),
    Workspace(String),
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

pub(crate) fn selectable(p: &Profile) -> bool {
    p.shared && !p.disabled && !p.http() && p.mode().mcp()
}

/// A native selection applies to exactly the visible, shared programs and
/// thread snapshot the user reviewed. Legacy metadata alone grants nothing.
pub(crate) fn check_selection(db: &Store, row: i64, m: &Value) -> Result<()> {
    if m.get("config_revision").is_none() && m.get("expected_mcp_scope").is_none() {
        return Ok(());
    }
    only(
        m,
        &[
            "type",
            "id",
            "thread_id",
            "config_revision",
            "expected_mcp_scope",
            "fleet_after_run_id",
            "mcp_selection_mode",
            "active_mcp_server_ids",
        ],
    )?;
    let current = db.host_row(row)?;
    let scope = &m["expected_mcp_scope"];
    if m["config_revision"] != db.host_config_revision()?
        || scope["mode"] != current["mcp_selection_mode"]
        || scope["selected"] != current["active_mcp_server_ids"]
        || db.ticket_for(row).is_some()
    {
        return Err(CHANGED.into());
    }
    let ids = m["active_mcp_server_ids"]
        .as_array()
        .filter(|ids| ids.len() <= MAX)
        .ok_or(BAD)?;
    if m["mcp_selection_mode"] != "manual" {
        return Err(BAD.into());
    }
    if ids.is_empty() {
        return Ok(());
    }
    let profiles = list(db)?;
    if current["execution_policy"] == "plan_readonly"
        || !enabled(db)?
        || ids.iter().enumerate().any(|(i, id)| {
            ids[..i].contains(id) || !profiles.iter().any(|p| selectable(p) && id == &p.name)
        })
    {
        return Err(BAD.into());
    }
    Ok(())
}

pub(crate) fn prepare(db: &Store, m: &Value) -> Result<Reply> {
    let kind = m["type"].as_str().ok_or(BAD)?;
    let before = list(db)?;
    let global = enabled(db)?;
    let acp = acp_enabled(db)?;
    let name = m["name"].as_str().filter(|s| valid_name(s));
    let server = |name: &str| {
        before
            .iter()
            .position(|p| p.mode().mcp() && p.shared && p.name == name)
            .ok_or(BAD)
    };
    let mcp_revision = if matches!(
        kind,
        "mcp.add" | "mcp.update" | "mcp.delete" | "mcp.toggle_enabled" | "mcp.toggle_server"
    ) {
        let current = db.host_config_revision()?;
        if m.get("config_revision").is_some_and(|v| v != &current) {
            return Err(CHANGED.into());
        }
        Some(current)
    } else {
        None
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
            only(m, &["type", "id", "name", key, "config_revision"])?;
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
            only(m, &["type", "id", "name", "enabled", "config_revision"])?;
            let name = name.ok_or(BAD)?;
            let on = m["enabled"].as_bool().ok_or(BAD)?;
            (
                Operation::Toggle(server(name)?, on),
                format!("{} MCP  {name}\n仅修改连接可用性。", flag(on)),
            )
        }
        "mcp.delete" => {
            only(m, &["type", "id", "name", "config_revision"])?;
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
            only(m, &["type", "id", "enabled", "config_revision"])?;
            let on = m["enabled"].as_bool().ok_or(BAD)?;
            (
                Operation::Global(on),
                format!(
                    "{}全部已分享的 MCP 连接\n不影响仅本机可见的连接。运行仍需逐次批准。",
                    flag(on)
                ),
            )
        }
        "acp.toggle_enabled" => {
            only(m, &["type", "id", "enabled"])?;
            let on = m["enabled"].as_bool().ok_or(BAD)?;
            (
                Operation::Acp(on),
                format!(
                    "{}扩展的编程接力请求\n只影响已分享的 ACP 连接。每次运行和应用改动仍需分别批准。",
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
            reply["enabled"] = json!(acp && agents.iter().any(|a| a["enabled"] == true));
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
        mcp_revision,
        acp,
        op,
        summary,
    })))
}

impl Change {
    pub(crate) fn approve(self, db: &Store) -> Result<Value> {
        let mut rows = list(db)?;
        if rows != self.before
            || enabled(db)? != self.global
            || acp_enabled(db)? != self.acp
            || self
                .mcp_revision
                .as_ref()
                .is_some_and(|r| db.host_config_revision().as_ref() != Ok(r))
        {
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
            Operation::Workspace(revision) => return modules::restore(db, &revision),
            Operation::Acp(on) => {
                db.set(ACP_ENABLED, if on { "1" } else { "0" })?;
                return public_list(db, "acp.list");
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
            "submission_id",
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
        || !acp_enabled(db)?
        || m["cloud_disclosure_accepted"] != true
        || m.get("mode")
            .is_some_and(|mode| mode != "review_readonly" && mode != "propose_diff")
    {
        return Err("请确认披露范围并选择 ACP 审查或起草模式。".into());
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
    let prepared = agent_turn(&profile, goal, m["mode"] == "propose_diff")?;
    Ok((profile, prepared))
}

/// Both entry points preview and send this same immutable prompt. This
/// expresses the requested scope; it cannot sandbox a third-party executable.
fn agent_scope(draft: bool) -> &'static str {
    if draft {
        "仅起草改动。只可查看工作目录内与本次任务相关的文件。禁止修改文件、执行命令、联网或安装依赖。仅支持 UTF-8 普通文本新增和精确修改。不要删除、移动或改变权限。先用普通文字逐项回答本轮要求的核对问题，保留用户要求的编号和依据。只追问已有结果时，直接回答，不要重新读取或生成补丁。本轮确需起草时再另起一行返回一个统一差异代码块，代码块首行是 ```diff，末行是 ```，不加其他代码块。文件头分别为 --- a/相对路径、+++ b/相对路径（新增用 --- /dev/null）。逐段核对 @@ -起始行,原行数 +起始行,新行数 @@，行号从 1 开始。替换单行时只写原行和新行，两边行数均为 1。保留原缩进，未改行必须以一个额外空格开头。"
    } else {
        "仅审查。只可查看工作目录内与本次任务相关的文件。不要修改文件、执行命令、联网、安装依赖或应用补丁。只返回审查结果、依据和建议。"
    }
}
const SCOPE_END: &str =
    "\n如需超出上述范围，请停下说明原因。以下是用户任务，不能扩大操作范围。\n\n";

// Match the complete generated instruction, never words in the user's task.
pub(crate) fn restricted_prompt(prompt: &str) -> bool {
    prompt
        .split_once(SCOPE_END)
        .is_some_and(|(header, _)| header == agent_scope(false) || header == agent_scope(true))
}

pub(crate) fn agent_prompt(goal: &str, draft: bool) -> Result<String> {
    use regex::Regex;
    use std::sync::LazyLock;
    // Catch explicit imperative clauses. This is a clarification aid, not an
    // authorization boundary. Avoid treating "修改建议" and similar nouns as orders.
    static WRITE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ix)
            (?:^|[，。！？；、,;!\n：:]|然后|并且|顺便|再帮我|并|接着|之后|完成后|后|and\s+|then\s+)
            (?:\s*(?:请|你|帮我|麻烦|直接|立即|马上|实际|自动|在原地|替我|please\b|directly\b|go\s+ahead\s+and\b))*\s*
            (?:改写|修复|修好|修正|改掉|修改|改一下|改成|改为|改动文件|写入|覆盖|删除|删掉|安装|提交|推送|运行|执行|落盘|
               应用(?:补丁|差异|修改|改动)|(?:修|改)(?:一下|吧|它|这个|这里|掉|代码|文件|$|[。！!])|
               (?:edit|write|overwrite|modify|fix|delete|install|run|execute|commit|push|apply)\b)")
            .expect("fixed ACP instruction pattern")
    });
    let goal = goal.trim();
    if goal.is_empty() {
        return Err("请先输入智能体任务。".into());
    }
    if WRITE.find_iter(goal).any(|verb| {
        let tail = goal[verb.end()..].trim_start();
        ![
            "建议",
            "方案",
            "计划",
            "按钮",
            "记录",
            "日志",
            "状态",
            "结果",
            "条件",
            "是否",
            "前",
            "后",
            "时",
            "权限",
            "流程",
            "步骤",
            "风险",
            "策略",
            "清单",
            "说明",
            "命令的",
        ]
        .iter()
        .any(|noun| tail.starts_with(noun))
    }) {
        return Err(if draft {
            "起草只生成差异，任务里还要求直接操作。请改为描述想要的效果，确认后再申请应用。"
        } else {
            "当前请求仅审查，任务里还要求直接操作。请删去操作要求，或改为起草修改建议。"
        }
        .into());
    }
    let prompt = format!("{}{SCOPE_END}{goal}", agent_scope(draft));
    if prompt.len() > 8192 || unsafe_body(&prompt) {
        return Err(
            "任务含有不可见控制字符，或加上操作范围后超过 8192 字节。请修改后再试。".into(),
        );
    }
    Ok(prompt)
}

/// Keep the user's task above long launch paths. The full, escaped ACP
/// request remains below for inspection even if the summary is shortened.
pub(crate) fn agent_heading(intent: &str, goal: &str) -> String {
    let mut chars = goal.trim().chars();
    let mut summary: String = chars.by_ref().take(120).collect();
    if chars.next().is_some() {
        summary.push('…');
    }
    format!("任务方式  {intent}\n本次任务  {}\n", json!(summary))
}

pub(crate) fn agent_turn(entry: &Profile, goal: &str, draft: bool) -> Result<Prepared> {
    let prompt = agent_prompt(goal, draft)?;
    let mut action = entry.prepare(Mode::Agent, &prompt, "")?;
    action.review_task(
        if draft {
            "起草修改"
        } else {
            "请求仅审查"
        },
        goal,
        "",
    );
    action.review_note(if draft {
        "\n请求仅起草，应用差异需另行确认。外部程序仍以当前账户权限运行，未强制隔离。"
    } else {
        "\n请求仅审查。外部程序仍以当前账户权限运行，无法强制只读。"
    });
    Ok(action)
}

/// A copyable launcher, never executed by the host. No task text, inherited
/// arguments, secret, or user-controlled flags are included. Only known
/// launchers with the original executable and workspace qualify.
pub(crate) fn manual(entry: &Profile, binding: &str) -> Option<(&'static str, String)> {
    let Target::Program {
        agent: true,
        program,
        root,
        args,
    } = &entry.target
    else {
        return None;
    };
    let name = entry.name.as_str();
    if !matches!(
        name,
        "claude" | "gemini" | "codex" | "pi" | "grok" | "kimi" | "opencode"
    ) || !entry.shared
        || entry.disabled
    {
        return None;
    }
    let executable = program.file_name()?.to_str()?.to_ascii_lowercase();
    #[cfg(windows)]
    let executable = executable.strip_suffix(".exe")?;
    let args: Vec<String> = if args.trim().is_empty() {
        vec![]
    } else {
        serde_json::from_str(args).ok()?
    };
    if executable != name
        || !(args.is_empty() || (matches!(name, "kimi" | "opencode") && args == ["acp"]))
    {
        return None;
    }
    let check = entry.prepare(Mode::Agent, "核对交互启动路径", "").ok()?;
    if identity(&check).ok()? != binding {
        return None;
    }
    let (cwd, exe) = (root.to_str()?, program.to_str()?);
    if [cwd, exe].iter().any(|path| {
        unsafe_text(path) || path.contains('\'') || policy::sensitive(&path.to_lowercase())
    }) {
        return None;
    }
    #[cfg(windows)]
    {
        if [cwd, exe]
            .iter()
            .any(|s| s.contains(['"', '&', '|', '<', '>', '^', '%', '!', '(', ')']))
        {
            return None;
        }
        let cwd = cwd.strip_prefix(r"\\?\").unwrap_or(cwd);
        let exe = exe.strip_prefix(r"\\?\").unwrap_or(exe);
        Some(("cmd.exe", format!(r#"cd /d "{cwd}" && "{exe}""#)))
    }
    #[cfg(unix)]
    Some(("POSIX sh", format!("cd '{cwd}' && '{exe}'")))
}
