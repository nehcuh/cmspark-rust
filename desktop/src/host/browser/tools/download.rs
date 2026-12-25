//! User-confirmed direct text downloads. Arbitrary paths, URLs, history
//! queries and host-wide filename lookups cannot be represented here.
use super::{BAD_RECEIPT, INVALID, Request, STALE, Tab, Uuid, Value, json, safe_text};

pub(super) const DIRECTORIES: [&str; 4] = ["docs", "files", "downloads", "reports"];

#[derive(Clone)]
pub(super) struct Saved {
    ticket: String,
    filename: String,
    basename: String,
    bytes: u64,
}

pub(super) fn simulate_saved(filename: &str) -> Saved {
    Saved {
        ticket: "preflight-simulated".to_owned(),
        filename: filename.to_owned(),
        basename: filename.to_owned(),
        bytes: 1,
    }
}

fn allowed(name: &str) -> bool {
    let Some((stem, "txt" | "csv" | "json" | "md")) = name.rsplit_once('.') else {
        return false;
    };
    (1..=64).contains(&stem.len())
        && stem.as_bytes()[0].is_ascii_alphanumeric()
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && !matches!(
            stem.to_ascii_lowercase().as_str(),
            "con" | "prn" | "aux" | "nul"
        )
        && !(stem.len() == 4
            && matches!(&stem[0..3].to_ascii_lowercase()[..], "com" | "lpt")
            && stem.as_bytes()[3].is_ascii_digit())
}

fn matches_filename(requested: &str, actual: &str) -> bool {
    if requested == actual {
        return true;
    }
    let Some((stem, ext)) = requested.rsplit_once('.') else {
        return false;
    };
    actual
        .strip_prefix(stem)
        .and_then(|suffix| suffix.strip_prefix(" ("))
        .and_then(|suffix| suffix.strip_suffix(ext))
        .and_then(|suffix| suffix.strip_suffix(")."))
        .is_some_and(|n| {
            (1..=6).contains(&n.len())
                && !n.starts_with('0')
                && n.bytes().all(|b| b.is_ascii_digit())
        })
}

impl Request {
    // The second approval keeps the reviewed source, never a URL from the reply.
    pub(in crate::host::browser) fn request_save(&mut self, data: &Value, tab: u64, origin: &str) {
        let filename = data["filename"].as_str().expect("validated filename");
        let directory = self.params.get("sourceDirectory");
        let url = address(origin, directory, filename);
        self.preview = format!(
            "第 2 步 · Chrome 标签页 #{tab}\n将 {url} 保存到 Chrome 下载目录。\nUTF-8 纯文本 · {} 字节 · 重名时自动改名。只将文件名和大小交给本机模型。不会自动打开文件。",
            data["bytes"]
        );
        let mut save = json!({"tabId":tab,"native_download":data["ticket"],"filenameHint":filename,"bytes":data["bytes"]});
        if let Some(dir) = directory {
            save["sourceDirectory"] = dir.clone();
        }
        self.params = save;
    }
}

fn address(origin: &str, directory: Option<&Value>, filename: &str) -> String {
    match directory.and_then(Value::as_str) {
        Some(dir) => format!("{origin}/{dir}/{filename}"),
        None => format!("{origin}/{filename}"),
    }
}

/// Shared deterministic argument validation for `browser_download` and
/// `downloads_find` used by whole-batch preflight before any sibling tool can
/// run (R8-P1-03).
pub(super) fn validate_deterministic(name: &str, params: &Value) -> Result<(), String> {
    let obj = params.as_object().ok_or(INVALID)?;
    if super::tab_id(&params["tabId"]).is_none() {
        return Err(INVALID.into());
    }
    if name == "downloads_find" {
        if obj.len() != 2
            || params["filenameHint"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty() || s.len() > 256 || !safe_text(s))
        {
            return Err(INVALID.into());
        }
        return Ok(());
    }
    let has_dir = obj.contains_key("sourceDirectory");
    if obj.len() != 3 + usize::from(has_dir) {
        return Err(INVALID.into());
    }
    let filename = params["filenameHint"].as_str().ok_or(INVALID)?;
    if !allowed(filename) {
        return Err(
            "请提供普通 .txt、.csv、.json 或 .md 文件名，限英文、数字、下划线和短横线。".into(),
        );
    }
    if let Some(dir) = obj.get("sourceDirectory")
        && !dir.as_str().is_some_and(|s| DIRECTORIES.contains(&s))
    {
        return Err(INVALID.into());
    }
    params["text"]
        .as_str()
        .filter(|s| !s.is_empty() && s.trim() == *s && s.chars().count() <= 80 && safe_text(s))
        .ok_or(INVALID)?;
    Ok(())
}

pub(super) fn preview(name: &str, tab: &Tab, params: &mut Value) -> Result<String, String> {
    if !tab.file {
        return Err("请先列出当前可见的普通 HTTPS 标签页。".into());
    }
    let filename = params["filenameHint"].as_str().ok_or(INVALID)?;
    let origin = &tab.origin;
    if name == "downloads_find" {
        let saved = tab
            .saved
            .as_ref()
            .filter(|f| f.filename == filename || f.basename == filename)
            .ok_or("本次浏览未保存此文件，不会读取其他下载。")?;
        let prompt = format!(
            "只核对本次浏览保存的 {} 是否仍在 Chrome 的下载列表中。只向本机模型返回文件名和大小。",
            saved.basename
        );
        params["filenameHint"] = json!(saved.filename);
        params["saved_download"] = json!(saved.ticket);
        return Ok(prompt);
    }
    if !allowed(filename) {
        return Err(
            "请提供普通 .txt、.csv、.json 或 .md 文件名，限英文、数字、下划线和短横线。".into(),
        );
    }
    let directory = params.get("sourceDirectory");
    if directory.is_some_and(|v| !v.as_str().is_some_and(|s| DIRECTORIES.contains(&s))) {
        return Err(INVALID.into());
    }
    let url = address(origin, directory, filename);
    let text = params["text"]
        .as_str()
        .filter(|s| !s.is_empty() && s.trim() == *s && s.chars().count() <= 80 && safe_text(s))
        .ok_or(INVALID)?;
    Ok(format!(
        "第 1 步 · 检查当前页唯一可见的下载链接 {}，匿名请求 {url}。\n限 256 KiB 的 UTF-8 纯文本，不发送登录凭据，不跟随重定向。此步不会保存文件。",
        json!(text)
    ))
}

pub(super) fn receipt(
    req: &Request,
    tab: &mut Tab,
    id: u64,
    data: &Value,
) -> Result<Value, String> {
    if !tab.file || tab.navigation_key != req.navigation_key || data["tabId"] != id {
        return Err(STALE.into());
    }
    let count = data.as_object().ok_or(BAD_RECEIPT)?.len();
    let ticket = data["ticket"]
        .as_str()
        .filter(|s| {
            Uuid::parse_str(s).is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == *s)
        })
        .ok_or(BAD_RECEIPT)?;
    let filename = req.params["filenameHint"].as_str().ok_or(BAD_RECEIPT)?;
    if req.name == "downloads_find" {
        let saved = tab
            .saved
            .as_ref()
            .filter(|f| f.ticket == ticket && f.filename == filename)
            .ok_or(BAD_RECEIPT)?;
        if count != 3 || req.params["saved_download"] != ticket {
            return Err(BAD_RECEIPT.into());
        }
        let matches = if data["exists"].as_bool().ok_or(BAD_RECEIPT)? {
            vec![json!({"filename":saved.basename,"bytes":saved.bytes,"source":"cache"})]
        } else {
            tab.saved = None;
            vec![]
        };
        return Ok(
            json!({"success":true,"data":{"matches":matches,"count":matches.len(),"search_mode":"current_tab"}}),
        );
    }
    let bytes = data["bytes"]
        .as_u64()
        .filter(|n| (1..=262_144).contains(n))
        .ok_or(BAD_RECEIPT)?;
    if data.get("sourceDirectory") != req.params.get("sourceDirectory") {
        return Err(BAD_RECEIPT.into());
    }
    let count = count - usize::from(data.get("sourceDirectory").is_some());
    if let Some(token) = req.params.get("native_download") {
        let basename = data["filename"]
            .as_str()
            .filter(|s| matches_filename(filename, s))
            .ok_or(BAD_RECEIPT)?;
        let has_nested_dispatched = match data.get("dispatched") {
            Some(v) if v == "browser_download" => true,
            Some(_) => return Err(BAD_RECEIPT.into()),
            None => false,
        };
        let count = count - usize::from(has_nested_dispatched);
        if count != 5
            || token != ticket
            || data["state"] != "completed"
            || req.params["bytes"] != bytes
        {
            return Err(BAD_RECEIPT.into());
        }
        tab.saved = Some(Saved {
            ticket: ticket.into(),
            filename: filename.into(),
            basename: basename.into(),
            bytes,
        });
        return Ok(json!({
            "success": true,
            "dispatched": true,
            "data": {
                "dispatched": "browser_download",
                "filename": basename,
                "bytes": bytes,
                "state": "completed",
                "source": "download",
                "transport": "downloads"
            }
        }));
    }
    if count != 4 || data["filename"] != filename {
        return Err(BAD_RECEIPT.into());
    }
    Ok(data.clone())
}
