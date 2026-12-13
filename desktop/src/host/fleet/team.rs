//! Each review shows the exact brief that will be sent to a local model.
//! The catalog is checked again inside the same transaction as all workers.
use super::*;
use crate::store::fleet::WorkerSpec;

const SEALED: &str = "reviewed_experts";
fn member(db: &Store, m: &Value, goal: &str, team: bool) -> Result<Value> {
    let id = label(m, "pack_id", 128)?;
    let expert = db.reviewed_expert(id)?;
    let name = expert["name"].as_str().ok_or(INVALID)?;
    let single = |key, max| -> Result<&str> {
        let text = label(m, key, max)?;
        if text.contains('\n') {
            return Err(INVALID.into());
        }
        Ok(text)
    };
    let role = if m.get("role_label").is_some() {
        single("role_label", 60)?
    } else {
        name
    };
    let alias = if m.get("alias").is_some() {
        single("alias", 80)?
    } else {
        role
    };
    let key = if team { "brief" } else { "role_prompt" };
    let detail = if m.get(key).is_some() {
        label(m, key, if team { 2000 } else { 500 })?
    } else {
        ""
    };
    let task = match (goal.is_empty(), detail.is_empty()) {
        (true, true) => return Err(INVALID.into()),
        (true, false) => detail.to_owned(),
        (false, true) => goal.to_owned(),
        _ => format!("{goal}\n分工  {detail}"),
    };
    if task.encode_utf16().count() > 2000 {
        return Err(INVALID.into());
    }
    let advice = expert["instructions"].as_str().ok_or(INVALID)?;
    let prompt = format!(
        "独立文字分析任务，仅有以下材料。没有工具、会话或文件访问权限。请返回分析结果和仍需核实的事项。\n角色  {role}\n{advice}\n任务  {task}"
    );
    Ok(json!({"expert":expert,"label":role,"alias":alias,"task":task,"prompt":prompt}))
}

pub(super) fn prepare(db: &Store, tool: &str, args: &mut Value) -> Result<()> {
    if args.get(SEALED).is_some() {
        return Err(INVALID.into());
    }
    let mut sealed = vec![];
    if tool == "spawn_expert_team" {
        let raw = args["members"]
            .as_array()
            .filter(|xs| (1..=4).contains(&xs.len()))
            .ok_or(INVALID)?;
        let goal = if args.get("goal").is_some() {
            label(args, "goal", 2000)?
        } else {
            ""
        };
        let mut seen = std::collections::HashSet::new();
        for m in raw {
            if m.as_object().is_none_or(|obj| {
                obj.keys()
                    .any(|k| !matches!(k.as_str(), "pack_id" | "role_label" | "brief"))
            }) || !seen.insert(label(m, "pack_id", 128)?)
            {
                return Err(INVALID.into());
            }
            sealed.push(member(db, m, goal, true)?);
        }
    } else if tool == "spawn_worker" && args.get("pack_id").is_some() {
        sealed.push(member(db, args, label(args, "goal", 2000)?, false)?);
    }
    if !sealed.is_empty() {
        args[SEALED] = Value::Array(sealed);
    }
    Ok(())
}

pub(super) fn preview(args: &Value) -> Result<String> {
    let mut lines=vec!["只使用本机模型。批准后将分别发送以下内容，每位专家仅接收自己的任务，不会获得其他对话或工具权限。".to_string()];
    for (i, v) in args[SEALED]
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or(INVALID)?
        .iter()
        .enumerate()
    {
        let alias = v["alias"].as_str().ok_or(INVALID)?;
        let text = v["prompt"].as_str().ok_or(INVALID)?;
        let id = v["expert"]["id"].as_str().ok_or(INVALID)?;
        lines.push(format!("{}. {alias}（{id}）\n{text}", i + 1));
    }
    let text = lines.join("\n\n");
    if text.len() > 128 * 1024 {
        return Err("专家说明太长，请分批委派。".into());
    }
    Ok(text)
}

pub(super) fn specs(args: &Value) -> Result<Vec<WorkerSpec<'_>>> {
    args[SEALED]
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .map(|row| {
            Ok(WorkerSpec {
                index: None,
                expert: Some(&row["expert"]),
                alias: row["alias"].as_str().ok_or(INVALID)?,
                label: row["label"].as_str().ok_or(INVALID)?,
                brief: row["prompt"].as_str().ok_or(INVALID)?,
                goal: row["task"].as_str().ok_or(INVALID)?,
                plan: None,
            })
        })
        .collect()
}

pub(super) fn proposed(args: &Value) -> Result<&[Value]> {
    label(args, "task", 2000)?;
    let Some(list) = args.get("pack_ids") else {
        return Ok(&[]);
    };
    let ids = list
        .as_array()
        .filter(|arr| arr.len() <= 32)
        .ok_or(INVALID)?;
    if ids.iter().any(|id| {
        id.as_str().is_none_or(|s| {
            s.len() > 128
                || s.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
        })
    }) {
        return Err(INVALID.into());
    }
    Ok(ids)
}
