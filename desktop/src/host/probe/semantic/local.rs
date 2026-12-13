//! Exact commands stay on the device even if there is no model. In
//! particular profile names are resolved here, never by a model.
use super::*;
use crate::inference::CHAT_OUTPUT_LIMIT_MAX;

pub(super) struct Local {
    pub content: Value,
    pub profile: Option<String>,
}

fn clarify(message: &str) -> Local {
    Local {
        content: json!({"intent":"核对设置","clarification":message,"candidates":[]}),
        profile: None,
    }
}
fn named(db: &Store, name: &str, endpoint: Option<&Endpoint>) -> Result<Local> {
    let m = db.host_config(&json!({"type":"model.center.get"})).response;
    let center = &m["model_center"];
    let name = name
        .trim()
        .trim_matches(['「', '」', '“', '”', '"', '\''])
        .to_lowercase();
    let mut matches = center["profiles"]
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .filter(|p| {
            ["name", "model_name"]
                .iter()
                .any(|k| p[*k].as_str().is_some_and(|s| s.to_lowercase() == name))
        });
    let Some(profile) = matches.next() else {
        return Ok(clarify(
            "没有对应的本机模型方案，请先在「模型与服务」中配置。",
        ));
    };
    if matches.next().is_some() {
        return Ok(clarify("找到多个同名模型。请核对方案名称后重新选择。"));
    }
    let id = profile["id"].as_str().ok_or(INVALID)?;
    if center["chat_profile_id"] == id {
        return Ok(clarify("当前已使用这个模型方案。"));
    }
    let display = |profile: &Value| {
        let name = profile["profile_name"]
            .as_str()
            .or_else(|| profile["name"].as_str())
            .unwrap_or("自定义");
        format!(
            "{name} · {} · {}",
            profile["model_name"].as_str().unwrap_or("-"),
            profile["base_url"].as_str().unwrap_or("-")
        )
    };
    let after = display(profile);
    let before = display(&center["main_model"]);
    if !clean(&after, 900, endpoint) || !clean(&before, 900, endpoint) {
        return Err(INVALID.into());
    }
    let message = "后续默认对话将使用该本机服务。地址或模型变化会撤销原有凭据和授权。";
    Ok(Local {
        profile: Some(id.into()),
        content: json!({"intent":"选择已配置的本机模型","candidates":[
            {"id":"candidate-1","title":"切换默认对话模型","reason":"使用指定的本机方案","tradeoffs":message,
            "changes":[{"id":"change-1","settingId":"model.chatProfile","scope":"companion","section":"model","label":"默认对话模型",
            "reason":"按你提供的名称匹配唯一的已存方案","before":before,"after":after,"prerequisites":[]}]}
        ]}),
    })
}
fn consume<'a>(text: &'a str, words: &[&str]) -> Option<&'a str> {
    words
        .iter()
        .find_map(|word| text.strip_prefix(word))
        .map(str::trim_start)
}
fn strip<'a>(text: &'a str, words: &[&str]) -> &'a str {
    consume(text, words).unwrap_or(text)
}

pub(super) fn command(
    db: &Store,
    config: &Value,
    text: &str,
    endpoint: Option<&Endpoint>,
) -> Result<Option<Local>> {
    let text = text
        .trim()
        .trim_end_matches(['。', '！', '!', '?', '？'])
        .trim();
    let cmd = strip(strip(text, &["请"]), &["把"]);
    let cmd_lower = cmd.to_ascii_lowercase().replace(' ', "");
    if (cmd_lower.starts_with("会议") || cmd_lower.starts_with("纪要"))
        && (cmd.contains("外部") || cmd.contains("模型"))
    {
        return Ok(Some(clarify(
            "请在会议设置分别核对转写与生成纪要的接收方。外部转写可能发送音频，生成纪要可能发送选定的逐字稿。",
        )));
    }
    if let Some(rest) = consume(cmd, &["默认对话", "默认聊天"])
        && let Some(name) = consume(
            strip(rest, &["模型"]),
            &["改成", "改用", "换成", "换用", "调成", "使用", "用"],
        )
    {
        if endpoint.is_some_and(|e| e.provider() != Provider::Local) {
            return Ok(Some(clarify(
                "当前使用已授权的远程服务，请先在桌面设置核对并切回本机模型。",
            )));
        }
        return named(db, strip(name, &["我配好的"]), endpoint).map(Some);
    }
    let settings = strip(strip(cmd, &["默认对话的", "默认对话"]), &["单次"]);
    let (goal, label, key, after, tradeoff) = if let Some(value) = settings.strip_prefix("输出上限")
        && let Some(n) = consume(value, &["调整", "恢复", "设置", "调", "改", "设"])
    {
        let raw = strip(n, &["为", "到", "成"]).to_ascii_lowercase();
        let raw = raw
            .strip_suffix("tokens")
            .or_else(|| raw.strip_suffix("token"))
            .unwrap_or(&raw)
            .trim_end();
        let limit = if raw == "自动" {
            0
        } else if raw.bytes().all(|b| b.is_ascii_digit())
            && let Some(n) = raw
                .parse::<u64>()
                .ok()
                .filter(|n| *n <= CHAT_OUTPUT_LIMIT_MAX)
        {
            n
        } else {
            return Ok(Some(clarify(&format!(
                "请输入 1 至 {CHAT_OUTPUT_LIMIT_MAX} 的整数，或设为自动。"
            ))));
        };
        (
            "设置单次输出上限",
            "使用指定预算",
            "chat.outputLimit",
            json!(limit),
            "上下文和服务端规格仍会限制实际输出。",
        )
    } else if settings.starts_with("思考强度") {
        return Ok(Some(clarify(
            "请在模型与服务中核对当前模型是否支持调整思考强度。",
        )));
    } else if matches!(
        cmd_lower.as_str(),
        "如何开启shell" | "怎么开启shell" | "帮我开启shell" | "开启shell"
    ) {
        (
            "查看本机工具",
            "查看终端与工具权限",
            "shell.provision",
            json!("review"),
            "打开工具设置后仍需在桌面逐次确认，不会执行命令。",
        )
    } else if matches!(
        cmd_lower.as_str(),
        "关闭后台摘要" | "关闭后台对话摘要" | "关闭自动提取要点" | "停止自动提取要点"
    ) {
        (
            "减少自动调用",
            "关闭自动提取要点",
            "history.backgroundDigest",
            json!(false),
            "已有摘要保留，手动提取仍需要本机模型授权。",
        )
    } else {
        return Ok(None);
    };
    let candidate = json!({"intent":goal,"candidates":[{"title":label,"reason":goal,"tradeoffs":tradeoff,
        "changes":[{"settingId":key,"after":after,"reason":label}]}]});
    let content = catalog::validate(config, &candidate.to_string(), endpoint)?;
    Ok(Some(Local {
        content,
        profile: None,
    }))
}
