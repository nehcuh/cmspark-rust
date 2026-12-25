//! Provider wire state lives for one approved turn. No remote conversation
//! references, hosted tools, user-provided function frames or text-mode fallback.
use super::{
    BAD_RESPONSE, CacheRead, Endpoint, HashMap, MAX_REPLY, Provider, Reply, TOOL_FAILED, ToolCall,
    Value, add_call, assistant_message, json, parse_reply,
};

pub(super) struct Session {
    provider: Provider,
    google_usage: bool,
    payload: Value,
}

impl Session {
    pub(super) fn new(
        endpoint: &Endpoint,
        model: &str,
        messages: Vec<Value>,
        tools: Vec<Value>,
    ) -> Result<Self, String> {
        // Reuse the text route for system instructions, model validation and
        // generation options. All proposals are requested as a complete JSON body.
        let provider = endpoint.provider();
        let mut payload = endpoint.payload(model, messages, false)?;
        if provider != Provider::Gemini {
            payload["stream"] = json!(false);
        }
        if provider == Provider::Responses {
            payload["include"] = json!(["reasoning.encrypted_content"]);
        }
        payload["tools"] = definitions(provider, tools);
        endpoint.apply_chat_limit(&mut payload);
        endpoint.apply_effort(model, &mut payload);
        Ok(Self {
            provider,
            google_usage: endpoint.google_usage(),
            payload,
        })
    }

    pub(super) fn encode(&mut self, final_only: bool) -> Result<Vec<u8>, String> {
        if final_only {
            self.payload
                .as_object_mut()
                .ok_or(BAD_RESPONSE)?
                .remove("tools");
        }
        serde_json::to_vec(&self.payload).map_err(|_| "无法编码对话".into())
    }

    pub(super) fn usage(&self, value: &Value) -> Option<CacheRead> {
        match self.provider {
            Provider::Local | Provider::OpenAi => CacheRead::parse(&value["usage"]),
            Provider::Responses => CacheRead::responses(&value["usage"]),
            Provider::Anthropic => CacheRead::anthropic(&value["usage"]),
            Provider::Gemini => CacheRead::gemini(&value["usageMetadata"], self.google_usage),
        }
    }

    fn history(&mut self) -> Result<&mut Vec<Value>, String> {
        let key = match self.provider {
            Provider::Gemini => "contents",
            Provider::Responses => "input",
            _ => "messages",
        };
        self.payload[key]
            .as_array_mut()
            .ok_or_else(|| BAD_RESPONSE.into())
    }

    pub(super) fn proposal(
        &mut self,
        value: &Value,
        allowed: &HashMap<String, Option<Value>>,
    ) -> Result<Reply, String> {
        let (reply, records) = match self.provider {
            Provider::Local | Provider::OpenAi => {
                let reply = parse_reply(value, allowed)?;
                let records = vec![assistant_message(reply.content.as_deref(), &reply.calls)];
                (reply, records)
            }
            Provider::Responses => responses(value, allowed)?,
            Provider::Anthropic => anthropic(value, allowed)?,
            Provider::Gemini => gemini(value, allowed)?,
        };
        if !reply.calls.is_empty() {
            self.history()?.extend(records);
        }
        Ok(reply)
    }

    pub(super) fn result(&self, call: ToolCall, data: Value) -> Result<Value, String> {
        let text = serde_json::to_string(&data).map_err(|_| TOOL_FAILED)?;
        if text.len() > MAX_REPLY {
            return Err("工具返回的数据过大".into());
        }
        Ok(match self.provider {
            Provider::Local | Provider::OpenAi => {
                json!({"role":"tool","tool_call_id":call.id,"content":text})
            }
            Provider::Responses => {
                json!({"type":"function_call_output","call_id":call.id,"output":text})
            }
            Provider::Anthropic => {
                json!({"type":"tool_result","tool_use_id":call.id,"content":text,"is_error":data["success"]==false})
            }
            Provider::Gemini => {
                let mut part = json!({"name":call.name,"response":if data.is_object(){data}else{json!({"output":data})}});
                if let Some(id) = call.id {
                    part["id"] = json!(id);
                }
                json!({"functionResponse":part})
            }
        })
    }

    pub(super) fn append_results(
        &mut self,
        results: Vec<Value>,
        image: Option<Value>,
    ) -> Result<(), String> {
        match self.provider {
            Provider::Local | Provider::OpenAi | Provider::Responses => {
                self.history()?.extend(results)
            }
            Provider::Anthropic => self
                .history()?
                .push(json!({"role":"user","content":results})),
            Provider::Gemini => self.history()?.push(json!({"role":"user","parts":results})),
        }
        if let Some(frame) = image {
            if self.provider != Provider::Local {
                return Err(TOOL_FAILED.into());
            }
            self.history()?.push(frame);
        }
        Ok(())
    }

    pub(super) fn append_user_text(&mut self, text: String) -> Result<(), String> {
        let provider = self.provider;
        let history = self.history()?;
        match provider {
            Provider::Local | Provider::OpenAi | Provider::Responses => {
                history.push(json!({"role": "user", "content": text}));
            }
            Provider::Anthropic => {
                if let Some(last) = history.last_mut()
                    && last["role"] == "user"
                    && let Some(arr) = last["content"].as_array_mut()
                {
                    arr.push(json!({"type": "text", "text": text}));
                } else {
                    history.push(json!({
                        "role": "user",
                        "content": [{"type": "text", "text": text}]
                    }));
                }
            }
            Provider::Gemini => {
                if let Some(last) = history.last_mut()
                    && last["role"] == "user"
                    && let Some(arr) = last["parts"].as_array_mut()
                {
                    arr.push(json!({"text": text}));
                } else {
                    history.push(json!({
                        "role": "user",
                        "parts": [{"text": text}]
                    }));
                }
            }
        }
        Ok(())
    }
}

fn definitions(provider: Provider, tools: Vec<Value>) -> Value {
    if matches!(provider, Provider::Local | Provider::OpenAi) {
        return Value::Array(tools);
    }
    let mut declared = Vec::with_capacity(tools.len());
    for tool in tools {
        let f = &tool["function"];
        let mut item = json!({"name":f["name"]});
        if let Some(description) = f.get("description") {
            item["description"] = description.clone()
        }
        let schema = f
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({"type":"object","properties":{}}));
        match provider {
            Provider::Responses => {
                item["type"] = json!("function");
                item["parameters"] = schema;
                // Responses otherwise turns optional fields into required ones.
                item["strict"] = json!(f["strict"] == true);
            }
            Provider::Anthropic => item["input_schema"] = schema,
            Provider::Gemini => item["parametersJsonSchema"] = schema,
            _ => unreachable!(),
        }
        declared.push(item);
    }
    if provider == Provider::Gemini {
        json!([{"functionDeclarations":declared}])
    } else {
        Value::Array(declared)
    }
}

type Proposal = Result<(Reply, Vec<Value>), String>;

fn string(v: &Value) -> Result<&str, String> {
    v.as_str().ok_or_else(|| BAD_RESPONSE.into())
}

fn text(reply: &mut Reply, part: &Value) -> Result<(), String> {
    reply
        .content
        .get_or_insert_with(String::new)
        .push_str(string(part)?);
    Ok(())
}

fn responses(value: &Value, allowed: &HashMap<String, Option<Value>>) -> Proposal {
    if value["status"] != "completed"
        || !value["incomplete_details"].is_null()
        || !value["error"].is_null()
    {
        return Err(BAD_RESPONSE.into());
    }
    let mut reply = Reply::default();
    let mut records = Vec::new();
    for item in value["output"].as_array().ok_or(BAD_RESPONSE)? {
        if !item["status"].is_null() && item["status"] != "completed" {
            return Err(BAD_RESPONSE.into());
        }
        let record = match string(&item["type"])? {
            "reasoning" => {
                // Stateless reasoning may be echoed only to this same endpoint.
                // Never give the model a reference to another stored item.
                let Some(encrypted) = item["encrypted_content"].as_str() else {
                    continue;
                };
                json!({"type":"reasoning","encrypted_content":encrypted,"summary":[]})
            }
            "message" if item["role"] == "assistant" => {
                let mut content = String::new();
                for part in item["content"].as_array().ok_or(BAD_RESPONSE)? {
                    if part["type"] != "output_text" {
                        return Err(BAD_RESPONSE.into());
                    }
                    content.push_str(string(&part["text"])?);
                }
                reply
                    .content
                    .get_or_insert_with(String::new)
                    .push_str(&content);
                let mut message = json!({"role":"assistant","content":content});
                if matches!(item["phase"].as_str(), Some("commentary" | "final_answer")) {
                    message["phase"] = item["phase"].clone();
                }
                message
            }
            "function_call" => {
                let (id, name, args) = (
                    string(&item["call_id"])?,
                    string(&item["name"])?,
                    string(&item["arguments"])?,
                );
                let echo_args = add_call(&mut reply.calls, Some(id), name, args, allowed)?;
                json!({"type":"function_call","call_id":id,"name":name,"arguments":echo_args})
            }
            _ => return Err(BAD_RESPONSE.into()),
        };
        records.push(record);
    }
    Ok((reply, records))
}

fn anthropic(value: &Value, allowed: &HashMap<String, Option<Value>>) -> Proposal {
    if value["role"] != "assistant" || value["type"] != "message" {
        return Err(BAD_RESPONSE.into());
    }
    let mut reply = Reply::default();
    let mut blocks = Vec::new();
    for block in value["content"].as_array().ok_or(BAD_RESPONSE)? {
        let projected = match string(&block["type"])? {
            "text" => {
                text(&mut reply, &block["text"])?;
                json!({"type":"text","text":block["text"]})
            }
            "thinking" => {
                json!({"type":"thinking","thinking":string(&block["thinking"])?,"signature":string(&block["signature"])?})
            }
            "redacted_thinking" => {
                json!({"type":"redacted_thinking","data":string(&block["data"])?})
            }
            "tool_use" if block["caller"].is_null() || block["caller"]["type"] == "direct" => {
                let (id, name) = (string(&block["id"])?, string(&block["name"])?);
                add_call(
                    &mut reply.calls,
                    Some(id),
                    name,
                    &block["input"].to_string(),
                    allowed,
                )?;
                let echo_input = if block["input"].is_object() {
                    block["input"].clone()
                } else {
                    json!({})
                };
                json!({"type":"tool_use","id":id,"name":name,"input":echo_input})
            }
            _ => return Err(BAD_RESPONSE.into()),
        };
        blocks.push(projected);
    }
    match value["stop_reason"].as_str() {
        Some("tool_use") if !reply.calls.is_empty() => {}
        Some("end_turn" | "stop_sequence") if reply.calls.is_empty() => {}
        _ => return Err(BAD_RESPONSE.into()),
    }
    Ok((reply, vec![json!({"role":"assistant","content":blocks})]))
}

fn gemini(value: &Value, allowed: &HashMap<String, Option<Value>>) -> Proposal {
    let [candidate] = value["candidates"]
        .as_array()
        .ok_or(BAD_RESPONSE)?
        .as_slice()
    else {
        return Err(BAD_RESPONSE.into());
    };
    let content = &candidate["content"];
    if !value["promptFeedback"]["blockReason"].is_null()
        || candidate["finishReason"] != "STOP"
        || (!candidate["index"].is_null() && candidate["index"] != 0)
        || content["role"] != "model"
    {
        return Err(BAD_RESPONSE.into());
    }
    let mut reply = Reply::default();
    let parts = content["parts"].as_array().ok_or(BAD_RESPONSE)?;
    let mut echoed_parts = Vec::with_capacity(parts.len());
    for part in parts {
        if part.as_object().ok_or(BAD_RESPONSE)?.keys().any(|k| {
            !matches!(
                k.as_str(),
                "thought" | "thoughtSignature" | "text" | "functionCall"
            )
        }) || part.get("thought").is_some_and(|v| !v.is_boolean())
            || part.get("thoughtSignature").is_some_and(|v| !v.is_string())
        {
            return Err(BAD_RESPONSE.into());
        }
        let mut echoed = part.clone();
        if let Some(call) = part.get("functionCall") {
            if part.get("text").is_some()
                || part["thought"] == true
                || call
                    .as_object()
                    .ok_or(BAD_RESPONSE)?
                    .keys()
                    .any(|k| !matches!(k.as_str(), "name" | "id" | "args"))
            {
                return Err(BAD_RESPONSE.into());
            }
            let id = call.get("id").map(string).transpose()?;
            let args = call
                .get("args")
                .map_or_else(|| "{}".to_owned(), Value::to_string);
            add_call(&mut reply.calls, id, string(&call["name"])?, &args, allowed)?;
            if call.get("args").is_some_and(|v| !v.is_object()) {
                echoed["functionCall"]["args"] = json!({});
            }
        } else if let Some(segment) = part.get("text") {
            if part["thought"] == true {
                string(segment)?;
            } else {
                text(&mut reply, segment)?;
            }
        } else if !part["thoughtSignature"].is_string() {
            return Err(BAD_RESPONSE.into());
        }
        echoed_parts.push(echoed);
    }
    // Keep thought signatures attached to their original parts, including
    // parallel calls. Hidden text is never emitted as the user's answer.
    Ok((reply, vec![json!({"role":"model","parts":echoed_parts})]))
}
