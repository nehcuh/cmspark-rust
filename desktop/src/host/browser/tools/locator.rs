//! Resolve legacy text only within this peer/thread's current complete snapshot.
//! No free-form locator ever reaches the browser. The numbered path still checks
//! capabilities, expiration, one-use consumption, consent and node identity.
use super::{Catalog, INVALID, MAX_INPUT, STALE, Snapshot, safe_text, tab_id};
use serde_json::{Value, json};
use std::time::Instant;

fn single(name: &str) -> bool {
    matches!(
        name,
        "click" | "type" | "get_element_info" | "hover" | "dblclick" | "select_option"
    )
}

pub(super) fn schema(name: &str, fields: &mut Value) -> Option<Value> {
    if !single(name) && !matches!(name, "fill_form" | "drag_and_drop") {
        return None;
    }
    let text = json!({"type":"string","minLength":1,"maxLength":64,
        "description":"优先用快照编号。也可只提供最新完整快照里 exact_label 为 true 且唯一的完整控件名称。大小写和空白必须完全一致。"});
    let number = json!({"type":"integer","minimum":1,"maximum":64});
    let exact = json!({"type":"boolean","enum":[true]});
    fields["snapshot_id"] = json!({"type":"string","format":"uuid"});
    let mut required = vec!["tabId"];
    let variants = match name {
        "fill_form" => {
            required.push("fields");
            fields["fields"] = json!({"type":"array","minItems":1,"maxItems":8,
                "items":{"type":"object","properties":{"element_id":number,"text":text,"clear_first":exact,
                    "value":{"type":"string","minLength":1,"maxLength":MAX_INPUT}},
                    "required":["value"],"additionalProperties":false}});
            json!([
                {"required":["snapshot_id"],"properties":{"fields":{"items":{"required":["element_id"],
                    "not":{"anyOf":[{"required":["text"]},{"required":["clear_first"]}]}}}}},
                {"not":{"required":["snapshot_id"]},"properties":{"fields":{"items":{"required":["text"],
                    "not":{"required":["element_id"]}}}}}
            ])
        }
        "drag_and_drop" => {
            fields["element_id"] = number.clone();
            fields["to_element_id"] = number;
            fields["from_text"] = text.clone();
            fields["to_text"] = text;
            fields["exact"] = exact;
            json!([
                {"required":["snapshot_id","element_id","to_element_id"],
                    "not":{"anyOf":[{"required":["from_text"]},{"required":["to_text"]},{"required":["exact"]}]}},
                {"required":["from_text","to_text"],
                    "not":{"anyOf":[{"required":["snapshot_id"]},{"required":["element_id"]},{"required":["to_element_id"]}]}}
            ])
        }
        _ => {
            fields["element_id"] = number;
            fields["text"] = text;
            if name != "select_option" {
                fields["exact"] = exact;
            }
            if matches!(name, "type" | "select_option") {
                required.push("value");
                let limit = if name == "select_option" {
                    128
                } else {
                    MAX_INPUT
                };
                fields["value"] = json!({"type":"string","minLength":1,"maxLength":limit});
            }
            json!([
                {"required":["snapshot_id","element_id"],"not":{"anyOf":[{"required":["text"]},{"required":["exact"]}]}},
                {"required":["text"],"not":{"anyOf":[{"required":["snapshot_id"]},{"required":["element_id"]}]}}
            ])
        }
    };
    Some(
        json!({"type":"object","properties":fields,"required":required,"additionalProperties":false,"oneOf":variants}),
    )
}

pub(super) fn valid_text_label(label: &Value) -> bool {
    label.as_str().is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.trim() == s
            && safe_text(s)
            && !s.ends_with("...")
            && !s.ends_with('…')
    })
}

/// Shared deterministic locator preflight matching BOTH the numbered snapshot
/// path and the legacy text locator variants normalized by `normalize()`
/// (R8-P1-03). Does not require a live snapshot so valid text locators pass
/// preflight while duplicate fields, extra keys, and malformed labels fail
/// whole-batch before any sibling executes.
pub(super) fn validate_deterministic(
    name: &str,
    obj: &serde_json::Map<String, Value>,
) -> Result<(), &'static str> {
    if tab_id(obj.get("tabId").unwrap_or(&Value::Null)).is_none() {
        return Err(INVALID);
    }
    match name {
        "fill_form" => {
            let fields = obj
                .get("fields")
                .and_then(Value::as_array)
                .filter(|xs| (1..=8).contains(&xs.len()))
                .ok_or(INVALID)?;
            if obj.contains_key("snapshot_id") {
                if obj.len() != 3
                    || obj
                        .get("snapshot_id")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s.trim().is_empty())
                {
                    return Err(INVALID);
                }
                let mut seen = std::collections::HashSet::new();
                for item in fields {
                    let row = item.as_object().filter(|o| o.len() == 2).ok_or(INVALID)?;
                    row.get("element_id")
                        .and_then(Value::as_u64)
                        .filter(|n| (1..=64).contains(n) && seen.insert(*n))
                        .ok_or(INVALID)?;
                    row.get("value")
                        .and_then(Value::as_str)
                        .filter(|s| {
                            !s.trim().is_empty() && safe_text(s) && s.chars().count() <= MAX_INPUT
                        })
                        .ok_or(INVALID)?;
                }
            } else {
                if obj.len() != 2 || obj.contains_key("element_id") || obj.contains_key("exact") {
                    return Err(INVALID);
                }
                let mut seen_text = std::collections::HashSet::new();
                for item in fields {
                    let row = item.as_object().ok_or(INVALID)?;
                    let has_clear = row.contains_key("clear_first");
                    if row.len() != 2 + usize::from(has_clear)
                        || row.contains_key("element_id")
                        || row.get("clear_first").is_some_and(|v| v != true)
                    {
                        return Err(INVALID);
                    }
                    let label = row
                        .get("text")
                        .filter(|v| valid_text_label(v))
                        .ok_or(INVALID)?;
                    let label_str = label.as_str().ok_or(INVALID)?;
                    if !seen_text.insert(label_str) {
                        return Err(INVALID);
                    }
                    row.get("value")
                        .and_then(Value::as_str)
                        .filter(|s| {
                            !s.trim().is_empty() && safe_text(s) && s.chars().count() <= MAX_INPUT
                        })
                        .ok_or(INVALID)?;
                }
            }
            Ok(())
        }
        "click" | "hover" | "dblclick" | "get_element_info" | "type" | "select_option" => {
            let needs_value = matches!(name, "type" | "select_option");
            if obj.contains_key("text") {
                if obj.contains_key("snapshot_id") || obj.contains_key("element_id") {
                    return Err(INVALID);
                }
                let has_exact = obj.contains_key("exact");
                if has_exact
                    && (name == "select_option" || obj.get("exact") != Some(&Value::Bool(true)))
                {
                    return Err(INVALID);
                }
                let expected_len = 2 + usize::from(needs_value) + usize::from(has_exact);
                if obj.len() != expected_len || !valid_text_label(&obj["text"]) {
                    return Err(INVALID);
                }
            } else {
                let expected_len = 3 + usize::from(needs_value);
                if obj.len() != expected_len
                    || obj
                        .get("snapshot_id")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s.trim().is_empty())
                    || obj
                        .get("element_id")
                        .and_then(Value::as_u64)
                        .is_none_or(|n| !(1..=64).contains(&n))
                {
                    return Err(INVALID);
                }
            }
            if name == "type" {
                obj.get("value")
                    .and_then(Value::as_str)
                    .filter(|s| {
                        !s.trim().is_empty() && safe_text(s) && s.chars().count() <= MAX_INPUT
                    })
                    .ok_or(INVALID)?;
            } else if name == "select_option" {
                obj.get("value")
                    .and_then(Value::as_str)
                    .filter(|s| {
                        !s.is_empty()
                            && s.trim() == *s
                            && safe_text(s)
                            && s.encode_utf16().count() <= 128
                    })
                    .ok_or(INVALID)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn unique(snapshot: &Snapshot, label: &Value) -> Result<usize, &'static str> {
    let text = label
        .as_str()
        .filter(|_| valid_text_label(label))
        .ok_or(INVALID)?;
    let mut matches = snapshot.rows.iter().filter(|row| row.label == text);
    let row = matches
        .next()
        .filter(|r| r.exact_label && !r.ambiguous)
        .ok_or(STALE)?;
    if matches.next().is_some() {
        return Err(STALE);
    }
    Ok(row.id)
}

pub(super) fn normalize(
    catalog: Option<&Catalog>,
    name: &str,
    params: &mut Value,
) -> Result<(), &'static str> {
    let legacy = match name {
        "fill_form" => params.get("snapshot_id").is_none(),
        "drag_and_drop" => params.get("from_text").is_some() || params.get("to_text").is_some(),
        "navigate" => catalog.is_some_and(|c| c.outbound.is_some()) && params.get("text").is_some(),
        _ => single(name) && params.get("text").is_some(),
    };
    if !legacy {
        return Ok(());
    }
    let id = tab_id(&params["tabId"]).ok_or(INVALID)?;
    let snapshot = catalog
        .and_then(|c| c.tabs.get(&id))
        .and_then(|t| t.snapshot.as_ref())
        .filter(|s| s.deadline > Instant::now() && !s.partial)
        .ok_or(STALE)?;
    let args = params.as_object_mut().ok_or(INVALID)?;
    if ["snapshot_id", "element_id", "to_element_id"]
        .iter()
        .any(|k| args.contains_key(*k))
        || args
            .remove("exact")
            .is_some_and(|v| matches!(name, "fill_form" | "select_option") || v != true)
    {
        return Err(INVALID);
    }
    if name == "fill_form" {
        let fields = args
            .get_mut("fields")
            .and_then(Value::as_array_mut)
            .filter(|v| (1..=8).contains(&v.len()))
            .ok_or(INVALID)?;
        for field in fields {
            let row = field.as_object_mut().ok_or(INVALID)?;
            if row.contains_key("element_id")
                || row.remove("clear_first").is_some_and(|v| v != true)
            {
                return Err(INVALID);
            }
            let id = unique(snapshot, &row.remove("text").ok_or(INVALID)?)?;
            row.insert("element_id".into(), json!(id));
        }
    } else {
        let key = if name == "drag_and_drop" {
            "from_text"
        } else {
            "text"
        };
        let from = unique(snapshot, &args.remove(key).ok_or(INVALID)?)?;
        args.insert("element_id".into(), json!(from));
        if name == "drag_and_drop" {
            let to = unique(snapshot, &args.remove("to_text").ok_or(INVALID)?)?;
            args.insert("to_element_id".into(), json!(to));
        }
    }
    args.insert("snapshot_id".into(), json!(snapshot.id));
    Ok(())
}
