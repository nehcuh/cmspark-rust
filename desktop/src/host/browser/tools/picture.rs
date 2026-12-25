//! The original user-approved viewport never leaves Chrome until the second
//! confirmation. Only a short-lived handle, dimensions and digest travel first.
use super::{BAD_RECEIPT, INVALID, Uuid, Value, json, safe_text, valid_key};
use ring::digest::{SHA256, digest};

pub(in crate::host::browser) struct Review {
    goal: String,
    target: String,
    pub(in crate::host::browser) proof: Option<Value>,
}

fn selector(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("img") else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some(name) = rest.strip_prefix(['#', '.']) else {
        return false;
    };
    name.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn valid_prompt(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|p| !p.trim().is_empty() && safe_text(p) && p.chars().count() <= 256)
}

pub(super) fn validate_deterministic(name: &str, params: &Value) -> Result<(), &'static str> {
    let obj = params.as_object().ok_or(INVALID)?;
    if super::tab_id(&params["tabId"]).is_none() {
        return Err(INVALID);
    }
    let allowed: &[&str] = if name == "analyze_image" {
        &["tabId", "selector", "prompt"]
    } else {
        &["tabId", "prompt"]
    };
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(INVALID);
    }
    if let Some(prompt) = obj.get("prompt")
        && !valid_prompt(prompt)
    {
        return Err(INVALID);
    }
    if name == "analyze_image"
        && obj
            .get("selector")
            .and_then(Value::as_str)
            .is_none_or(|s| !selector(s))
    {
        return Err(INVALID);
    }
    Ok(())
}

impl Review {
    pub(super) fn new(name: &str, params: &mut Value) -> Result<Self, String> {
        let fields = params.as_object_mut().ok_or(INVALID)?;
        let receiver = fields.remove("__receiver").ok_or(INVALID)?;
        let model = receiver[0]
            .as_str()
            .filter(|m| !m.is_empty() && m.len() <= 512 && safe_text(m))
            .ok_or(INVALID)?;
        let base = receiver[1]
            .as_str()
            .filter(|s| crate::inference::validate_base(s).is_ok() && safe_text(s))
            .ok_or(INVALID)?;
        let target = format!("本机模型 {} · {}", json!(model), base);
        let prompt = match fields.remove("prompt") {
            None => String::new(),
            Some(v) => format!(
                "\n模型请求核对 {}",
                json!(
                    v.as_str()
                        .filter(|p| !p.trim().is_empty()
                            && safe_text(p)
                            && p.chars().count() <= 256)
                        .ok_or(INVALID)?
                )
            ),
        };
        let goal = if name == "analyze_image" {
            let s = fields
                .get("selector")
                .and_then(Value::as_str)
                .filter(|s| selector(s))
                .ok_or(INVALID)?;
            format!("当前视口中的图片 {s}{prompt}")
        } else {
            format!("当前可见网页{prompt}")
        };
        Ok(Self {
            goal,
            target,
            proof: None,
        })
    }
    pub(super) fn initial(&self) -> String {
        format!(
            "第 1 步 · 仅在 Chrome 内截取{}，待你查看。\n此步不会把图片交给模型。含有账号、验证码或其他敏感资料时请拒绝。",
            self.goal
        )
    }
    pub(in crate::host::browser) fn review(
        &mut self,
        data: Value,
        tab: u64,
        origin: &str,
    ) -> String {
        let text = format!(
            "第 2 步 · Chrome 标签页 #{tab} · {origin}\n{}\n仅把这张 {} × {} 的图片交给{}，回答当前问题后停止工具调用。\n请核对整张图。如含有任何敏感资料请拒绝。回答会保留在对话里。",
            self.goal, data["width"], data["height"], self.target
        );
        self.proof = Some(data);
        text
    }
    pub(super) fn check(&self, tab: u64, data: &Value) -> Result<Value, String> {
        let count = data.as_object().ok_or(BAD_RECEIPT)?.len();
        if data["tabId"] != tab {
            return Err(BAD_RECEIPT.into());
        }
        if let Some(proof) = &self.proof {
            if count != 3 || data["ticket"] != proof["ticket"] {
                return Err(BAD_RECEIPT.into());
            }
            let encoded = data["png"]
                .as_str()
                .filter(|s| s.len() <= 275_000)
                .ok_or(BAD_RECEIPT)?;
            let bytes = crate::store::host_activity::checked_png(encoded).ok_or(BAD_RECEIPT)?;
            if bytes.len() > 200 * 1024
                || hex::encode(digest(&SHA256, &bytes).as_ref()) != proof["sha256"]
                || bytes[16..20]
                    != (proof["width"].as_u64().ok_or(BAD_RECEIPT)? as u32).to_be_bytes()
                || bytes[20..24]
                    != (proof["height"].as_u64().ok_or(BAD_RECEIPT)? as u32).to_be_bytes()
            {
                return Err(BAD_RECEIPT.into());
            }
            return Ok(json!({"success":true,"reviewed_png":encoded,"data":{
                "tabId":tab, "width":proof["width"],"height":proof["height"],"reviewed":true}}));
        }
        if count != 5
            || !data["sha256"].as_str().is_some_and(valid_key)
            || !data["ticket"].as_str().is_some_and(|s| {
                Uuid::parse_str(s).is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == s)
            })
            || !["width", "height"]
                .iter()
                .all(|k| data[k].as_u64().is_some_and(|n| (1..=2048).contains(&n)))
        {
            return Err(BAD_RECEIPT.into());
        }
        Ok(data.clone())
    }
}
