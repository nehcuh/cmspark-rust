//! BrowserBridge resolves selector presence, not on-screen visibility. Only
//! fixed structural relationships and public UI states can be probed. Neither
//! generated attribute tests nor strings from a page enter this vocabulary.
use super::{BAD_RECEIPT, INVALID, STRUCTURE_TAGS};
use serde_json::{Value, json};

const CONDITIONS: &[(&str, &str)] = &[
    ("main h1", "主标题"),
    ("main article", "正文区的文章"),
    ("article h2", "文章小标题"),
    ("ul li", "无序列表项"),
    ("ol li", "有序列表项"),
    ("table tbody tr", "表格数据行"),
    (r#"[role="row"]"#, "网格行"),
    ("progress", "进度条"),
    (r#"[role="progressbar"]"#, "进度条标记"),
    (r#"[aria-busy="true"]"#, "忙碌标记"),
    (r#"[role="status"]"#, "状态提示"),
    (r#"[role="alert"]"#, "警告提示"),
    (r#"[role="dialog"]"#, "对话框标记"),
    ("dialog[open]", "打开的对话框"),
];

pub(super) fn selectors() -> impl Iterator<Item = &'static str> {
    STRUCTURE_TAGS
        .iter()
        .copied()
        .chain(CONDITIONS.iter().map(|c| c.0))
}

pub(super) fn condition(selector: &Value) -> Result<String, &'static str> {
    let selector = selector.as_str().ok_or(INVALID)?;
    if STRUCTURE_TAGS.contains(&selector) {
        return Ok(format!(" <{selector}> 标签"));
    }
    let (_, label) = CONDITIONS.iter().find(|c| c.0 == selector).ok_or(INVALID)?;
    Ok(format!("{label}（{selector}）"))
}

pub(super) fn presence(params: &Value) -> Value {
    let selector = &params["selector"];
    let field = if selector
        .as_str()
        .is_some_and(|s| STRUCTURE_TAGS.contains(&s))
    {
        "tag"
    } else {
        "selector"
    };
    json!({"present":params["state"]!="hidden",(field):selector,"visibility_verified":false})
}

/// Only a typed selector failure may produce a final explanation. Keep the
/// page, URL, untrusted diagnostic and suggested action out of the transcript.
pub(super) fn failure(params: &Value, result: &Value) -> Result<Value, String> {
    let data = &result["data"];
    let code = data["error_code"].as_str().ok_or(BAD_RECEIPT)?;
    if params.get("selector").is_none()
        || !result["error"]
            .as_str()
            .is_some_and(|s| s.split_once(": ").is_some_and(|(prefix, _)| prefix == code))
    {
        return Err(BAD_RECEIPT.into());
    }
    match code {
        "WAIT_TIMEOUT" => {
            let timeout = params["timeout"].as_u64().ok_or(BAD_RECEIPT)?;
            let elapsed = data["elapsed_ms"].as_u64().ok_or(BAD_RECEIPT)?;
            if data["suggested_action"] != "get_page_text"
                || !matches!(data["probe_channel"].as_str(), Some("cdp" | "scripting"))
                || !(timeout..=15000).contains(&elapsed)
            {
                return Err(BAD_RECEIPT.into());
            }
        }
        "WAIT_PROBE_FAILED" if data["suggested_action"] == "list_tabs" => (),
        _ => return Err(BAD_RECEIPT.into()),
    }
    Ok(json!({"success":false,"error_code":code}))
}
