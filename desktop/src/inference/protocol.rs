//! Conversion between the workspace's text-only turns and provider wire formats.
//! No tool permissions, remote file references or model side effects are negotiated.
use super::{
    Answer, BAD_RESPONSE, CacheRead, Endpoint, MAX_REPLY, Provider, SERVICE_ERROR, TOO_LARGE,
    valid_model,
};
use serde_json::{Value, json};
use std::collections::HashSet;

const BAD_MESSAGES: &str = "远程模型仅支持按顺序排列的纯文本对话";
const PARTIAL: &str = "模型提前停止，回复可能不完整";
const LIMITED: &str = "已达模型长度上限，回复可能不完整";
const BLOCKED: &str = "模型未提供可用的文字回复，请调整提问";

pub(super) fn gemini_id(model: &str) -> Result<&str, String> {
    let id = model.strip_prefix("models/").unwrap_or(model);
    if !valid_model(id)
        || matches!(id, "." | "..")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
    {
        return Err("Gemini 模型名称无效".into());
    }
    Ok(id)
}

pub(super) fn models(provider: Provider, value: &Value) -> Result<Vec<String>, String> {
    let gemini = provider == Provider::Gemini;
    let items = value[if gemini { "models" } else { "data" }]
        .as_array()
        .ok_or(BAD_RESPONSE)?;
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for item in items {
        let id = if gemini {
            if let Some(methods) = item["supportedGenerationMethods"].as_array()
                && !methods.iter().any(|m| m == "generateContent")
            {
                continue;
            }
            gemini_id(item["name"].as_str().ok_or(BAD_RESPONSE)?)?
        } else {
            item["id"]
                .as_str()
                .filter(|id| valid_model(id))
                .ok_or(BAD_RESPONSE)?
        };
        if seen.insert(id) {
            names.push(id.to_owned());
        }
    }
    Ok(names)
}

impl Endpoint {
    pub(super) fn payload(
        &self,
        model: &str,
        messages: Vec<Value>,
        usage: bool,
    ) -> Result<Value, String> {
        let provider = self.provider();
        if !valid_model(model) {
            return Err("请先选择模型".into());
        }
        if messages.is_empty() {
            return Err("请先输入消息".into());
        }
        let mut system = Vec::new();
        let mut turns = Vec::new();
        if provider != Provider::Local {
            for message in &messages {
                let role = message["role"].as_str().ok_or(BAD_MESSAGES)?;
                let text = message["content"].as_str().ok_or(BAD_MESSAGES)?;
                if message.as_object().is_none_or(|m| m.len() != 2) || text.is_empty() {
                    return Err(BAD_MESSAGES.into());
                }
                match role {
                    "system" if turns.is_empty() => system.push(text),
                    "user" | "assistant" => turns.push((role, text)),
                    _ => return Err(BAD_MESSAGES.into()),
                }
            }
            if turns.last().is_none_or(|(role, _)| *role != "user") {
                return Err(BAD_MESSAGES.into());
            }
        }
        Ok(match provider {
            Provider::Local | Provider::OpenAi => {
                let mut payload = json!({"model":model, "stream":true});
                if usage {
                    payload["stream_options"] = json!({"include_usage":true});
                }
                payload["messages"] = Value::Array(messages);
                payload
            }
            Provider::Responses => {
                let mut payload = json!({"model":model, "stream":true, "store":false});
                payload["input"] = Value::Array(messages);
                payload
            }
            Provider::Anthropic => {
                let mut payload = json!({"model":model,"stream":true,"max_tokens":4096});
                if !system.is_empty() {
                    payload["system"] = Value::String(system.join("\n\n"));
                }
                let count = system.len();
                payload["messages"] = Value::Array(messages.into_iter().skip(count).collect());
                payload
            }
            Provider::Gemini => {
                gemini_id(model)?;
                let mut payload = json!({});
                if !system.is_empty() {
                    payload["systemInstruction"] = json!({"parts":[{"text":system.join("\n\n")}]});
                }
                payload["contents"] = Value::Array(
                    turns
                        .into_iter()
                        .map(|(role, text)| {
                            let role = if role == "assistant" { "model" } else { "user" };
                            json!({"role":role,"parts":[{"text":text}]})
                        })
                        .collect(),
                );
                payload
            }
        })
    }
}

impl CacheRead {
    pub(super) fn checked(input: u64, cached: u64) -> Option<Self> {
        (cached <= input && input < (1 << 53)).then_some(Self { input, cached })
    }

    pub(super) fn responses(usage: &Value) -> Option<Self> {
        if usage["magpie_cache_unknown"] == true {
            return None;
        }
        Self::checked(
            usage["input_tokens"].as_u64()?,
            usage["input_tokens_details"]["cached_tokens"].as_u64()?,
        )
    }

    pub(super) fn gemini(usage: &Value, google_usage: bool) -> Option<Self> {
        if usage["magpie_cache_unknown"] == true {
            return None;
        }
        // Google's GenerateContentResponse.UsageMetadata declares a plain
        // proto3 int32. ProtoJSON may omit its zero value. Compatible gateways
        // sometimes omit all cache accounting, so keep those counts unknown.
        let cached = match &usage["cachedContentTokenCount"] {
            Value::Null if google_usage => 0,
            value => value.as_u64()?,
        };
        Self::checked(usage["promptTokenCount"].as_u64()?, cached)
    }

    // Anthropic reports uncached, newly written and previously read tokens
    // separately. Only reads belong in the numerator. Never guess missing reads.
    pub(super) fn anthropic(usage: &Value) -> Option<Self> {
        if usage["magpie_cache_unknown"] == true {
            return None;
        }
        let cached = usage["cache_read_input_tokens"].as_u64()?;
        let writes = usage
            .get("cache_creation_input_tokens")
            .filter(|value| !value.is_null())
            .map_or(Some(0), Value::as_u64)?;
        let input = usage["input_tokens"]
            .as_u64()?
            .checked_add(writes)?
            .checked_add(cached)?;
        Self::checked(input, cached)
    }
}

#[derive(Default)]
pub(super) struct Claude {
    started: bool,
    block: Option<(u64, bool)>,
    ended: bool,
}

impl Answer {
    pub(super) fn text(
        &mut self,
        value: &str,
        emit: &mut impl FnMut(String),
    ) -> Result<(), String> {
        if value.is_empty() {
            return Ok(());
        }
        if self.stopped {
            return Err(BAD_RESPONSE.into());
        }
        self.bytes += value.len();
        if let Some((limit, message)) = self.text_limit
            && self.bytes > limit
        {
            return Err(message.into());
        }
        if self.bytes > MAX_REPLY {
            return Err(TOO_LARGE.into());
        }
        emit(value.to_owned());
        Ok(())
    }

    pub(super) fn complete_json(
        &mut self,
        v: &Value,
        emit: &mut impl FnMut(String),
    ) -> Result<(), String> {
        match self.provider {
            Provider::OpenAi | Provider::Local => {
                if !v["choices"][0]["message"].is_object() {
                    return Err(BAD_RESPONSE.into());
                }
                self.append(v, emit)?;
            }
            Provider::Responses => self.responses_final(v, emit)?,
            Provider::Anthropic => {
                claude_stop(&v["stop_reason"])?;
                self.cache = CacheRead::anthropic(&v["usage"]);
                for part in v["content"].as_array().ok_or(BAD_RESPONSE)? {
                    self.claude_part(part, emit)?;
                }
            }
            Provider::Gemini => {
                self.gemini(v, emit)?;
                if !self.stopped {
                    return Err(PARTIAL.into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn responses_event(
        &mut self,
        v: &Value,
        emit: &mut impl FnMut(String),
    ) -> Result<bool, String> {
        match v["type"].as_str().ok_or(BAD_RESPONSE)? {
            "response.output_text.delta" => {
                self.text(v["delta"].as_str().ok_or(BAD_RESPONSE)?, emit)?
            }
            "response.completed" => {
                self.responses_final(&v["response"], emit)?;
                return Ok(true);
            }
            "response.incomplete" => return Err(PARTIAL.into()),
            "response.refusal.delta" | "response.refusal.done" => return Err(BLOCKED.into()),
            "response.failed" | "error" => return Err(SERVICE_ERROR.into()),
            "response.function_call_arguments.delta" | "response.function_call_arguments.done" => {
                return Err(PARTIAL.into());
            }
            _ => {} // Metadata, reasoning and duplicate *.done snapshots are not text deltas.
        }
        Ok(false)
    }

    fn responses_final(&mut self, v: &Value, emit: &mut impl FnMut(String)) -> Result<(), String> {
        if v["status"] != "completed" || !v["error"].is_null() || !v["incomplete_details"].is_null()
        {
            return Err(PARTIAL.into());
        }
        self.cache = CacheRead::responses(&v["usage"]);
        let need_text = self.bytes == 0;
        if let Some(items) = v["output"].as_array() {
            for item in items {
                match item["type"].as_str() {
                    Some("reasoning") => continue,
                    Some("message") => {}
                    _ => return Err(PARTIAL.into()),
                }
                if !item["status"].is_null() && item["status"] != "completed" {
                    return Err(PARTIAL.into());
                }
                for part in item["content"].as_array().ok_or(BAD_RESPONSE)? {
                    if part["type"] != "output_text" {
                        return Err(BLOCKED.into());
                    }
                    if need_text {
                        self.text(part["text"].as_str().ok_or(BAD_RESPONSE)?, emit)?;
                    }
                }
            }
        }
        self.stopped = true;
        Ok(())
    }

    fn claude_part(&mut self, v: &Value, emit: &mut impl FnMut(String)) -> Result<bool, String> {
        match v["type"].as_str() {
            Some("text") => {
                self.text(v["text"].as_str().ok_or(BAD_RESPONSE)?, emit)?;
                Ok(true)
            }
            Some("thinking" | "redacted_thinking") => Ok(false),
            _ => Err(PARTIAL.into()),
        }
    }

    pub(super) fn claude_event(
        &mut self,
        v: &Value,
        emit: &mut impl FnMut(String),
    ) -> Result<bool, String> {
        let kind = v["type"].as_str().ok_or(BAD_RESPONSE)?;
        if kind == "ping" {
            return Ok(false);
        }
        if kind == "message_start" && !self.claude.started {
            self.claude.started = true;
            self.cache = CacheRead::anthropic(&v["message"]["usage"]);
            return Ok(false);
        }
        if !self.claude.started {
            return Err(BAD_RESPONSE.into());
        }
        match kind {
            "content_block_start" if !self.claude.ended && self.claude.block.is_none() => {
                let index = v["index"].as_u64().ok_or(BAD_RESPONSE)?;
                let text = self.claude_part(&v["content_block"], emit)?;
                self.claude.block = Some((index, text));
            }
            "content_block_delta" => {
                let (index, visible) = self.claude.block.ok_or(BAD_RESPONSE)?;
                if v["index"] != index {
                    return Err(BAD_RESPONSE.into());
                }
                match v["delta"]["type"].as_str() {
                    Some("text_delta") if visible => {
                        self.text(v["delta"]["text"].as_str().ok_or(BAD_RESPONSE)?, emit)?
                    }
                    Some("thinking_delta" | "signature_delta") if !visible => {}
                    Some("citations_delta") if visible => {}
                    _ => return Err(BAD_RESPONSE.into()),
                }
            }
            "content_block_stop" => {
                let (index, _) = self.claude.block.take().ok_or(BAD_RESPONSE)?;
                if v["index"] != index {
                    return Err(BAD_RESPONSE.into());
                }
            }
            "message_delta" if self.claude.block.is_none() => {
                // Output-only usage updates do not invalidate the initial input snapshot.
                if !v["usage"]["input_tokens"].is_null()
                    || v["usage"]["magpie_cache_unknown"] == true
                {
                    self.cache = CacheRead::anthropic(&v["usage"]);
                }
                if !v["delta"]["stop_reason"].is_null() {
                    claude_stop(&v["delta"]["stop_reason"])?;
                    self.claude.ended = true;
                }
            }
            "message_stop" if self.claude.ended => return Ok(true),
            _ => return Err(BAD_RESPONSE.into()),
        }
        Ok(false)
    }

    pub(super) fn gemini(
        &mut self,
        v: &Value,
        emit: &mut impl FnMut(String),
    ) -> Result<(), String> {
        if !v["promptFeedback"]["blockReason"].is_null() {
            return Err(BLOCKED.into());
        }
        let usage = &v["usageMetadata"];
        if usage.get("promptTokenCount").is_some() || usage["magpie_cache_unknown"] == true {
            self.cache = CacheRead::gemini(usage, self.google_usage);
        }
        let Some(candidate) = v["candidates"].as_array().and_then(|items| items.first()) else {
            return if v["usageMetadata"].is_null() {
                Err(BAD_RESPONSE.into())
            } else {
                Ok(())
            };
        };
        if !candidate["index"].is_null() && candidate["index"] != 0 {
            return Err(BAD_RESPONSE.into());
        }
        let finish = candidate["finishReason"].as_str();
        match finish {
            None | Some("FINISH_REASON_UNSPECIFIED" | "STOP" | "MAX_TOKENS") => {}
            _ => return Err(BLOCKED.into()),
        }
        if let Some(parts) = candidate["content"]["parts"].as_array() {
            for part in parts {
                // Signatures can arrive on their own, including after STOP.
                // Do not mistake a tool or other non-text result for metadata.
                let fields = part.as_object().ok_or(BAD_RESPONSE)?;
                if fields
                    .keys()
                    .any(|field| !matches!(field.as_str(), "text" | "thought" | "thoughtSignature"))
                    || fields.get("thought").is_some_and(|v| !v.is_boolean())
                    || fields
                        .get("thoughtSignature")
                        .is_some_and(|v| !v.is_string())
                {
                    return Err(BAD_RESPONSE.into());
                }
                if part["thought"] == true
                    || (!fields.contains_key("text") && part["thoughtSignature"].is_string())
                {
                    continue;
                }
                self.text(part["text"].as_str().ok_or(BAD_RESPONSE)?, emit)?;
            }
        }
        if finish == Some("MAX_TOKENS") {
            return Err(LIMITED.into());
        }
        self.stopped |= finish == Some("STOP");
        Ok(())
    }
}

fn claude_stop(reason: &Value) -> Result<(), String> {
    match reason.as_str() {
        Some("end_turn" | "stop_sequence") => Ok(()),
        Some("max_tokens" | "model_context_window_exceeded") => Err(LIMITED.into()),
        Some("refusal") => Err(BLOCKED.into()),
        _ => Err(PARTIAL.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implicit_cache_misses_only_apply_to_native_google_proto_usage() {
        for (base, direct) in [
            ("https://generativelanguage.googleapis.com/v1beta", true),
            ("https://generativelanguage.googleapis.com:443/v1", true),
            (
                "https://generativelanguage.googleapis.com.test/v1beta",
                false,
            ),
            ("https://generativelanguage.googleapis.com/proxy", false),
            ("https://generativelanguage.googleapis.com:8443/v1", false),
            ("https://provider.test/v1", false),
        ] {
            let endpoint = Endpoint::confirm_remote(Provider::Gemini, base, "synthetic").unwrap();
            assert_eq!(endpoint.google_usage(), direct);
            for usage in [
                json!({"promptTokenCount":100}),
                json!({"promptTokenCount":100,"cachedContentTokenCount":null}),
            ] {
                assert_eq!(
                    CacheRead::gemini(&usage, direct),
                    direct.then_some(CacheRead {
                        input: 100,
                        cached: 0
                    })
                );
            }
            for invalid in [
                json!({"promptTokenCount":10,"cachedContentTokenCount":12}),
                json!({"promptTokenCount":10,"cachedContentTokenCount":"unknown"}),
                json!({"promptTokenCount":10,"magpie_cache_unknown":true}),
                json!({"cachedContentTokenCount":5}),
            ] {
                assert_eq!(CacheRead::gemini(&invalid, direct), None);
            }
        }
    }

    #[test]
    fn anthropic_null_cache_writes_are_not_missing_cache_reads() {
        let usage = json!({"input_tokens":30,"cache_read_input_tokens":70,"cache_creation_input_tokens":null});
        assert_eq!(
            CacheRead::anthropic(&usage),
            Some(CacheRead {
                input: 100,
                cached: 70
            })
        );
        for invalid in [
            json!({"input_tokens":30,"cache_read_input_tokens":null}),
            json!({"input_tokens":30,"cache_read_input_tokens":10,"cache_creation_input_tokens":-1}),
            json!({"input_tokens":30,"cache_read_input_tokens":0,"magpie_cache_unknown":true}),
            json!({"input_tokens":30,"cache_creation_input_tokens":20}),
        ] {
            assert_eq!(CacheRead::anthropic(&invalid), None);
        }
    }
}
