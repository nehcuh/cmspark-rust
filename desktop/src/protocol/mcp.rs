use super::*;
const DIFFERENT: &str = "服务未提供此项目，或参数与目录声明不符。请重新查询目录。";

// Do not resolve external schema references or run server-provided code.
// Reject unsupported constraints rather than implying a full schema check.
pub(crate) fn accepts(schema: &Value, v: &Value) -> bool {
    let Some(keys) = schema.as_object() else {
        return schema == true;
    };
    if !keys.keys().all(|k| {
        matches!(
            k.as_str(),
            "type"
                | "enum"
                | "const"
                | "title"
                | "description"
                | "default"
                | "examples"
                | "$schema"
                | "properties"
                | "required"
                | "items"
                | "additionalProperties"
                | "annotations"
        )
    }) {
        return false;
    }
    if let Some(values) = schema.get("enum")
        && !values.as_array().is_some_and(|a| a.contains(v))
    {
        return false;
    }
    if let Some(exact) = schema.get("const")
        && exact != v
    {
        return false;
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("string") => v.is_string(),
        Some("number") => v.is_number(),
        Some("integer") => v.is_i64() || v.is_u64(),
        Some("boolean") => v.is_boolean(),
        Some("null") => v.is_null(),
        Some("array") => v.as_array().is_some_and(|a| {
            schema
                .get("items")
                .is_none_or(|s| a.iter().all(|x| accepts(s, x)))
        }),
        Some("object") => {
            let Some(obj) = v.as_object() else {
                return false;
            };
            if let Some(req) = schema.get("required")
                && !req.as_array().is_some_and(|a| {
                    a.iter()
                        .all(|key| key.as_str().is_some_and(|k| obj.contains_key(k)))
                })
            {
                return false;
            }
            if schema.get("properties").is_some_and(|p| !p.is_object()) {
                return false;
            }
            obj.iter()
                .all(|(k, val)| match schema["properties"].get(k) {
                    Some(rule) => accepts(rule, val),
                    None => schema
                        .get("additionalProperties")
                        .is_none_or(|rule| accepts(rule, val)),
                })
        }
        None => {
            schema.get("type").is_none()
                && keys.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "enum" | "const" | "description" | "title" | "default" | "examples"
                    )
                })
        }
        _ => false,
    }
}
pub(crate) fn prompt_args(item: &Value, args: &Value) -> bool {
    let Some(values) = args.as_object() else {
        return false;
    };
    let Some(arr) = item.get("arguments") else {
        return values.is_empty();
    };
    let Some(arr) = arr.as_array() else {
        return false;
    };
    arr.iter().all(|arg| {
        arg["name"]
            .as_str()
            .is_some_and(|k| arg["required"] != true || values.contains_key(k))
    }) && values
        .iter()
        .all(|(key, val)| val.is_string() && arr.iter().any(|a| a["name"] == *key))
}
/// Only metadata visible to the approving user participates in a model
/// operation. Omit private server metadata, icons, and unrelated fields.
pub(crate) fn public_item(item: &Value) -> Value {
    let mut visible = json!({});
    for field in [
        "name",
        "title",
        "description",
        "uri",
        "mimeType",
        "inputSchema",
        "arguments",
    ] {
        if let Some(v) = item.get(field) {
            visible[field] = v.clone();
        }
    }
    visible
}

impl<T: Transport> Client<'_, T> {
    fn catalog(&mut self, cap: &str) -> Result<Vec<Value>> {
        let mut output = Vec::new();
        let mut params = json!({});
        let mut seen = std::collections::HashSet::new();
        for _ in 0..32 {
            let batch = self.request(&format!("{cap}/list"), params, None)?;
            let list = batch[cap].as_array().ok_or(BAD)?;
            if output.len() + list.len() > 1024 {
                return Err(LIMIT.into());
            }
            let field = if cap == "resources" { "uri" } else { "name" };
            for item in list {
                let key = item[field].as_str().filter(|s| !s.is_empty()).ok_or(BAD)?;
                if !seen.insert(key.to_owned()) {
                    return Err(BAD.into());
                }
                output.push(item.clone())
            }
            let Some(cursor) = batch.get("nextCursor") else {
                return Ok(output);
            };
            let value = cursor
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4096)
                .ok_or(BAD)?;
            params = json!({"cursor":value});
        }
        Err(LIMIT.into())
    }
    fn initialize_mcp(&mut self) -> Result<[bool; 3]> {
        let info=self.request("initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"CMspark","version":version()}}),None)?;
        if !matches!(
            info["protocolVersion"].as_str(),
            Some("2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05")
        ) || !info["capabilities"].is_object()
        {
            return Err("MCP 版本或功能协商失败".into());
        }
        self.link
            .negotiated(info["protocolVersion"].as_str().ok_or(BAD)?)?;
        self.link
            .send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(["tools", "resources", "prompts"].map(|cap| info["capabilities"][cap].is_object()))
    }
    pub(super) fn mcp(&mut self, op: Operation) -> Result<String> {
        let (op, approved) = match op {
            Operation::McpReviewed { entry, op } => (*op, Some(entry)),
            op => (op, None),
        };
        let caps = match self.context.established {
            Some(Established::Mcp(caps)) => caps,
            Some(_) => return Err(BAD.into()),
            None => {
                let caps = self.initialize_mcp()?;
                self.context.established = Some(Established::Mcp(caps));
                caps
            }
        };
        let available = |cap: &str| match cap {
            "tools" => caps[0],
            "resources" => caps[1],
            "prompts" => caps[2],
            _ => false,
        };
        let cap = match op {
            Operation::McpList => {
                let mut all = json!({});
                for k in ["tools", "resources", "prompts"] {
                    if available(k) {
                        all[k] = Value::Array(self.catalog(k)?)
                    }
                }
                if all == json!({}) {
                    return Err("此服务未提供目录。".into());
                }
                return serde_json::to_string_pretty(&all).map_err(|_| BAD.into());
            }
            Operation::McpCall { .. } => "tools",
            Operation::McpRead { .. } => "resources",
            Operation::McpPrompt { .. } => "prompts",
            Operation::AcpPrompt { .. } | Operation::McpReviewed { .. } => return Err(BAD.into()),
        };
        if !available(cap) {
            return Err(DIFFERENT.into());
        }
        let mut items = self.catalog(cap)?;
        if let Some(approved) = approved {
            items.retain(|item| public_item(item) == approved);
        }
        let result = match op {
            Operation::McpCall { name, arguments } => {
                if !arguments.is_object()
                    || !items.iter().any(|item| {
                        item["name"] == name
                            && item["inputSchema"]["type"] == "object"
                            && accepts(&item["inputSchema"], &arguments)
                    })
                {
                    return Err(DIFFERENT.into());
                }
                let r = self.request(
                    "tools/call",
                    json!({"name":name,"arguments":arguments}),
                    None,
                )?;
                if r.get("isError").is_some_and(|e| e != false) {
                    return Err("MCP 工具报告执行失败，请核对实际结果。".into());
                }
                if !r["content"].is_array() {
                    return Err(BAD.into());
                }
                r
            }
            Operation::McpRead { uri } => {
                if !items.iter().any(|item| item["uri"] == uri) {
                    return Err(DIFFERENT.into());
                }
                let r = self.request("resources/read", json!({"uri":uri}), None)?;
                if !r["contents"].as_array().is_some_and(|a| {
                    !a.is_empty()
                        && a.iter()
                            .all(|entry| entry["uri"] == uri && entry["text"].is_string())
                }) {
                    return Err("此资源未返回匹配的纯文本。".into());
                }
                r
            }
            Operation::McpPrompt { name, arguments } => {
                if !items
                    .iter()
                    .any(|item| item["name"] == name && prompt_args(item, &arguments))
                {
                    return Err(DIFFERENT.into());
                }
                let r = self.request(
                    "prompts/get",
                    json!({"name":name,"arguments":arguments}),
                    None,
                )?;
                if !r["messages"].is_array() {
                    return Err(BAD.into());
                }
                r
            }
            _ => return Err(BAD.into()),
        };
        serde_json::to_string_pretty(&result).map_err(|_| BAD.into())
    }
}
