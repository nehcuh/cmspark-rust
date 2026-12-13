//! Standalone, user-operated browser. It never joins the extension channel,
//! discovers existing tabs, or accepts a program name, selector or script.
//! Keep this object on one worker thread and drop it on cancellation/exit.
mod dom;
mod pipe;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(unix)]
mod worker;
#[cfg(windows)]
#[path = "browser/windows.rs"]
mod worker;

const FLAGS: &[&str] = &[
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-default-apps",
    "--disable-background-networking",
    // Returning to the workbench can cover the entire Chrome window.
    // Keep occlusion from suspending it, but retain document.hidden
    // checks for minimized windows and inactive tabs.
    "--disable-backgrounding-occluded-windows",
    "--disable-component-update",
    "--disable-extensions",
    "--disable-sync",
    "--disable-notifications",
    "--no-startup-window",
];

use pipe::Pipe;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
use url::Url;
pub use worker::run_worker_if_requested;

const CLOSED: &str = "临时浏览器已关闭，请重新打开。";
const INVALID: &str = "请填写完整的 HTTP 或 HTTPS 网页地址，不能包含账号或密码。";
const OTHER_ORIGIN: &str = "已跳转到其他网站，暂不读取。请核对并手动打开目标网址。";
const OPEN_FAILED: &str = "网页未成功打开，请检查地址或网络。";
const HIDDEN: &str = "临时 Chrome 页面不可见，请恢复该窗口并重新读取。";
const STALE: &str = "页面内容或选项已变化，请重新读取后再操作。";
const TIMEOUT: &str = "浏览器响应超时，请核对操作结果。";
const CANCELLED: &str = "已停止浏览器任务。";
const TTL: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub enum Action {
    Navigate(String),
    Read,
    Back,
    Click(u64),
    Fill(u64, String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub url: String,
    pub title: String,
    pub text: String,
    pub elements: Vec<Element>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub id: u64,
    pub label: String,
    pub editable: bool,
}

struct Deadline<'a> {
    until: Instant,
    cancel: &'a AtomicBool,
}

impl<'a> Deadline<'a> {
    fn new(cancel: &'a AtomicBool) -> Self {
        Self {
            until: Instant::now() + Duration::from_secs(15),
            cancel,
        }
    }

    fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Acquire) {
            Err(CANCELLED.into())
        } else if Instant::now() >= self.until {
            Err(TIMEOUT.into())
        } else {
            Ok(())
        }
    }

    fn pause(&self) -> Result<(), String> {
        self.check()?;
        thread::sleep(Duration::from_millis(5));
        Ok(())
    }
}

struct Selection {
    object: String,
    frame: String,
    loader: String,
    expires: Instant,
    // IDs and their capabilities never come from the page.
    elements: Vec<Element>,
}

struct Destination<'a> {
    scope: String,
    loader: Option<&'a str>,
}

pub struct Browser {
    pipe: Pipe,
    session: String,
    scope: String,
    approved: HashSet<String>,
    world: String,
    selection: Option<Selection>,
}

fn address(raw: &str) -> Result<Url, String> {
    let prefix = raw.split_once("://").ok_or(INVALID)?.0;
    if raw.len() > 8192
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || !matches!(prefix.to_ascii_lowercase().as_str(), "http" | "https")
        || raw[prefix.len() + 3..].starts_with('/')
        || raw[prefix.len() + 3..]
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .contains('@')
    {
        return Err(INVALID.into());
    }
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(INVALID.into());
    }
    Ok(url)
}

fn display_address(url: &Url) -> String {
    url[..url::Position::AfterPath].to_owned()
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| STALE.into())
}

impl Browser {
    pub fn open(raw: &str, cancel: &AtomicBool) -> Result<(Self, Snapshot), String> {
        let d = Deadline::new(cancel);
        d.check()?;
        let url = address(raw)?;
        let mut pipe = Pipe::launch()?;
        // Chrome owns an in-memory context tied to our private pipe. The URL
        // stays off argv. No target lookup can select an existing window.
        let created = pipe.request(
            None,
            "Target.createBrowserContext",
            json!({"disposeOnDetach":true}),
            &d,
        )?;
        let context = field(&created, "browserContextId")?;
        pipe.request(
            None,
            "Browser.setDownloadBehavior",
            json!({"behavior":"deny","browserContextId":context}),
            &d,
        )?;
        let tab = pipe.request(
            None,
            "Target.createTarget",
            json!({"url":"about:blank","browserContextId":context,"newWindow":true}),
            &d,
        )?;
        let target = field(&tab, "targetId")?;
        let attached = pipe.request(
            None,
            "Target.attachToTarget",
            json!({"targetId":target,"flatten":true}),
            &d,
        )?;
        let mut browser = Self {
            pipe,
            session: field(&attached, "sessionId")?.to_owned(),
            scope: String::new(),
            approved: HashSet::new(),
            world: format!("cmspark-{}", uuid::Uuid::new_v4()),
            selection: None,
        };
        browser.call("Page.enable", json!({}), &d)?;
        browser.call(
            "Page.setInterceptFileChooserDialog",
            json!({"enabled":true, "cancel":true}),
            &d,
        )?;
        let page = browser.navigate(url, &d).map_err(|e| {
            if e == HIDDEN {
                "启动时临时页面不可见，已关闭该窗口，请重新打开。".to_owned()
            } else {
                e
            }
        })?;
        Ok((browser, page))
    }

    fn call(&mut self, method: &str, params: Value, d: &Deadline<'_>) -> Result<Value, String> {
        self.pipe.request(Some(&self.session), method, params, d)
    }

    pub fn is_alive(&mut self) -> bool {
        self.pipe.alive()
    }

    pub fn execute(&mut self, action: Action, cancel: &AtomicBool) -> Result<Snapshot, String> {
        let d = Deadline::new(cancel);
        let selection = self.selection.take();
        self.pipe.navigation = pipe::Navigation::default();
        d.check()?;
        match action {
            Action::Navigate(raw) => self.navigate(address(&raw)?, &d),
            Action::Read => self.snapshot(None, &d),
            Action::Back => {
                let nav = self.call("Page.getNavigationHistory", json!({}), &d)?;
                let previous = nav["currentIndex"]
                    .as_u64()
                    .and_then(|i| i.checked_sub(1))
                    .ok_or("没有可以返回的网页。")?;
                let entry = &nav["entries"][previous as usize];
                let scope = address(field(entry, "url")?)
                    .map_err(|_| "没有可以返回的网页。")?
                    .origin()
                    .ascii_serialization();
                if !self.approved.contains(&scope) {
                    return Err(OTHER_ORIGIN.into());
                }
                let id = entry["id"].as_i64().ok_or(STALE)?;
                let tree = self.call("Page.getFrameTree", json!({}), &d)?;
                self.pipe
                    .navigation
                    .watch(field(&tree["frameTree"]["frame"], "id")?);
                self.call("Page.navigateToHistoryEntry", json!({"entryId":id}), &d)?;
                self.after_action(Some((id, scope)), &d)
            }
            Action::Click(id) => self.act(selection, id, None, &d),
            Action::Fill(id, value) => self.act(selection, id, Some(value), &d),
        }
    }

    fn navigate(&mut self, url: Url, d: &Deadline<'_>) -> Result<Snapshot, String> {
        let tree = self.call("Page.getFrameTree", json!({}), d)?;
        let main = field(&tree["frameTree"]["frame"], "id")?;
        self.pipe.navigation.watch(main);
        let result = self.call("Page.navigate", json!({"url":url.as_str()}), d)?;
        if result["isDownload"] == true || result["errorText"].is_string() {
            return Err(OPEN_FAILED.into());
        }
        if field(&result, "frameId")? != main {
            return Err(STALE.into());
        }
        let target = Destination {
            scope: url.origin().ascii_serialization(),
            loader: result["loaderId"].as_str(),
        };
        self.snapshot(Some(target), d)
    }

    fn after_action(
        &mut self,
        history: Option<(i64, String)>,
        d: &Deadline<'_>,
    ) -> Result<Snapshot, String> {
        // A plain DOM edit need not navigate at all. Give its immediate page
        // handlers a short observation window. Once Chrome reports a scheduled
        // or in-flight navigation, snapshot waits for the actual loader.
        let settle = Instant::now() + Duration::from_millis(125);
        let target = if let Some((id, scope)) = history {
            loop {
                let nav = self.call("Page.getNavigationHistory", json!({}), d)?;
                let index = nav["currentIndex"].as_u64().ok_or(STALE)? as usize;
                if nav["entries"][index]["id"] == id {
                    // A cancelled history request can leave the old page open.
                    // Bind its destination only once the snapshot sees a commit.
                    break Some(Destination {
                        scope,
                        loader: None,
                    });
                }
                d.pause()?;
            }
        } else {
            while !self.pipe.navigation.changed() && Instant::now() < settle {
                d.pause()?;
                self.call("Page.getFrameTree", json!({}), d)?;
            }
            None
        };
        self.snapshot(target, d)
            .map_err(|e| format!("操作已发出，请核对结果。{e}"))
    }

    fn act(
        &mut self,
        selection: Option<Selection>,
        id: u64,
        value: Option<String>,
        d: &Deadline<'_>,
    ) -> Result<Snapshot, String> {
        let selection = selection
            .filter(|v| Instant::now() < v.expires)
            .ok_or(STALE)?;
        let index = selection
            .elements
            .iter()
            .position(|e| e.id == id && e.editable == value.is_some())
            .ok_or(STALE)?;
        if value
            .as_ref()
            .is_some_and(|v| v.len() > 16384 || v.contains('\0'))
        {
            return Err("填写内容过长或含有非法字符。".into());
        }
        self.pipe.navigation.watch(&selection.frame);
        let tree = self.call("Page.getFrameTree", json!({}), d)?;
        let current = &tree["frameTree"]["frame"];
        if self.pipe.navigation.changed()
            || current["id"] != selection.frame
            || current["loaderId"] != selection.loader
            || Instant::now() >= selection.expires
        {
            return Err(STALE.into());
        }
        let result = self
            .invoke(
                &selection.object,
                json!([{"value":index},{"value":value}]),
                d,
            )
            .map_err(|_| "操作未确认，请核对网页后再试。")?;
        if result == "hidden" {
            return Err(HIDDEN.into());
        }
        if result != true {
            return Err(STALE.into());
        }
        self.after_action(None, d)
    }

    fn invoke(
        &mut self,
        object: &str,
        arguments: Value,
        d: &Deadline<'_>,
    ) -> Result<Value, String> {
        let response = self.call("Runtime.callFunctionOn",json!({
            "objectId":object, "functionDeclaration":"function(...args){ return this(...args) }",
            "arguments":arguments, "returnByValue":true,
        }),d)?;
        if response.get("exceptionDetails").is_some() {
            return Err(STALE.into());
        }
        Ok(response["result"]["value"].clone())
    }

    fn snapshot(
        &mut self,
        mut target: Option<Destination<'_>>,
        d: &Deadline<'_>,
    ) -> Result<Snapshot, String> {
        loop {
            let tree = self.call("Page.getFrameTree", json!({}), d)?;
            let frame = &tree["frameTree"]["frame"];
            let expected = target.as_ref().and_then(|t| t.loader);
            if !self.pipe.navigation.ready(frame, expected)? {
                d.pause()?;
                continue;
            }
            if frame["unreachableUrl"].is_string() {
                return Err(OPEN_FAILED.into());
            }
            // A failed download leaves the previous scope intact. Once a
            // document commits, bind to the user's requested origin, never
            // the URL of an automatic redirect.
            if let Some(target) = target.take() {
                self.scope = target.scope;
            }
            let url = address(field(frame, "url")?)?;
            if self.scope != url.origin().ascii_serialization() {
                return Err(OTHER_ORIGIN.into());
            }
            self.call(
                "Runtime.releaseObjectGroup",
                json!({"objectGroup":self.world}),
                d,
            )?;
            let world = self.call(
                "Page.createIsolatedWorld",
                json!({
                    "frameId":field(frame,"id")?, "worldName":self.world,
                }),
                d,
            )?;
            let reply = self.call(
                "Runtime.callFunctionOn",
                json!({
                    "executionContextId":world["executionContextId"].as_u64().ok_or(STALE)?,
                    "objectGroup":self.world, "functionDeclaration":dom::CAPTURE,
                    "arguments":[{"value":self.scope}],
                }),
                d,
            )?;
            if reply["result"]["value"] == "hidden" {
                return Err(HIDDEN.into());
            }
            if reply["result"]["value"] == "loading" {
                d.pause()?;
                continue;
            }
            let object = field(&reply["result"], "objectId")?;
            let data = self.invoke(object, json!([]), d)?;
            if data == "hidden" {
                return Err(HIDDEN.into());
            }
            if !self.pipe.navigation.ready(frame, None)? {
                d.pause()?;
                continue;
            }
            if data["url"] != display_address(&url) {
                return Err(STALE.into());
            }
            let page = parse_snapshot(data)?;
            d.check()?;
            self.approved.insert(self.scope.clone());
            self.selection = Some(Selection {
                object: object.into(),
                frame: field(frame, "id")?.to_owned(),
                loader: field(frame, "loaderId")?.to_owned(),
                expires: Instant::now() + TTL,
                elements: page.elements.clone(),
            });
            return Ok(page);
        }
    }
}

fn parse_snapshot(data: Value) -> Result<Snapshot, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let text = data["text"].as_str().ok_or(STALE)?;
    let title = data["title"].as_str().ok_or(STALE)?;
    let elements = data["elements"]
        .as_array()
        .filter(|r| r.len() <= 64)
        .ok_or(STALE)?;
    if title.len() > 1024 || text.len() > 65536 {
        return Err(STALE.into());
    }
    let mut page = Snapshot {
        url: display_address(&address(field(&data, "url")?)?),
        title: title.into(),
        text: text.into(),
        truncated: data["truncated"].as_bool().ok_or(STALE)?,
        elements: Vec::with_capacity(elements.len()),
    };
    for row in elements {
        let label = field(row, "label")?;
        if label.len() > 256 {
            return Err(STALE.into());
        }
        let editable = row["editable"].as_bool().ok_or(STALE)?;
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| STALE)?;
        page.elements.push(Element {
            id,
            label: label.into(),
            editable,
        });
    }
    Ok(page)
}
