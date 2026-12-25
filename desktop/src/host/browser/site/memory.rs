//! Process-local per-thread limits. A settings reset only changes the two
//! aggregated counts. Reopening the page cannot bypass a failed locator.
use super::super::tools::Request;
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) const THRESHOLD: u8 = 4;
const LOCATOR_LIMIT: u8 = 2;
const MAX_ORIGINS: usize = 4096;
const MAX_FROZEN: usize = 4096;

#[derive(Clone, Default)]
pub(in crate::host::browser) struct Memory {
    origins: BTreeMap<(String, String), Failures>,
    frozen: BTreeMap<(String, u64), Freeze>,
}

#[derive(Clone)]
enum Freeze {
    Debugger,
    Origin,
}

#[derive(Clone, Default)]
struct Failures {
    count: u8,
    last: String,
    read: u8,
    locators: BTreeMap<(&'static str, String), u8>,
}
fn observation(name: &str) -> bool {
    matches!(
        name,
        "get_page_text" | "get_visible_page_structure" | "wait_for"
    )
}
fn measured(req: &Request) -> bool {
    req.tab.is_some() && !matches!(req.name, "navigate" | "create_tab" | "close_tab")
}
// All numbered targets are ephemeral. Never keep snapshot identifiers, typed
// values or labels. Only the bounded key and tag enums are durable locators.
fn locator(req: &Request) -> Option<(&'static str, String)> {
    // A caller-selected image class or ID is not a durable locator.
    if req.name == "analyze_image" {
        return Some((req.name, String::new()));
    }
    if req.scope.is_some() {
        return None;
    }
    let key = if req.name == "press_key" {
        "key"
    } else {
        "selector"
    };
    Some((
        req.name,
        req.params[key].as_str().unwrap_or_default().to_owned(),
    ))
}
impl Memory {
    pub(in crate::host::browser) fn forget(&mut self, thread: &str) {
        self.origins.retain(|(id, _), _| id != thread);
        self.frozen.retain(|(id, _), _| id != thread);
    }

    pub(in crate::host::browser) fn check(
        &self,
        thread: &str,
        origin: &str,
        req: &Request,
        isolated_controls: bool,
    ) -> Result<(), String> {
        if !measured(req) {
            return Ok(());
        }
        if let Some(reason) = self.frozen.get(&(thread.to_owned(), req.tab.unwrap())) {
            // An unavailable debugger says nothing about ordinary isolated
            // reads. Never retry the failed action or relax an origin failure.
            let isolated = isolated_controls
                && matches!(
                    req.name,
                    "get_interactive_snapshot"
                        | "get_element_info"
                        | "click"
                        | "type"
                        | "select_option"
                );
            if matches!(reason, Freeze::Origin)
                || req.outbound.is_some()
                || !(observation(req.name) || isolated)
            {
                return Err("当前标签页连接已冻结，请手动检查连接或换一个标签页。".into());
            }
        }
        let state = self.origins.get(&(thread.to_owned(), origin.to_owned()));
        if (state.is_none() && self.origins.len() >= MAX_ORIGINS) || self.frozen.len() >= MAX_FROZEN
        {
            return Err("已达到本次运行的站点限制容量，已停止新操作。".into());
        }
        if let Some(state) = state {
            let count = if observation(req.name) {
                state.read
            } else {
                state.count
            };
            if count >= THRESHOLD {
                return Err(
                    "此对话在该站点连续操作失败，请人工检查后在扩展设置中重置站点失败计数。".into(),
                );
            }
            if locator(req)
                .and_then(|k| state.locators.get(&k))
                .is_some_and(|v| *v >= LOCATOR_LIMIT)
            {
                return Err("此站点相同的定位或操作已多次失败，请换用其他方式。".into());
            }
        }
        Ok(())
    }
    pub(in crate::host::browser) fn thaw(&mut self, thread: &str, tab: u64) {
        self.frozen.remove(&(thread.to_owned(), tab));
    }
    pub(in crate::host::browser) fn record(
        &mut self,
        thread: &str,
        origin: &str,
        req: &Request,
        msg: &Value,
    ) {
        let reply = &msg["result"];
        if !measured(req) || msg.get("error").is_some() || reply["success"] != false {
            return;
        }
        let code = reply["data"]["error_code"].as_str().unwrap_or("");
        match code {
            "CDP_ATTACH_FAILED" | "WRONG_ORIGIN" => {
                let key = (thread.to_owned(), req.tab.unwrap());
                if code == "WRONG_ORIGIN" {
                    self.frozen.insert(key, Freeze::Origin);
                } else {
                    self.frozen.entry(key).or_insert(Freeze::Debugger);
                }
                return;
            }
            "TAB_ID_REQUIRED"
            | "SELECTOR_REQUIRED"
            | "WAIT_CONDITION_REQUIRED"
            | "EVALUATE_AUTH_REQUIRED"
            | "SECURITY_TOKEN_INVALID" => return,
            "SNAPSHOT_SCOPE_REQUIRED"
            | "SNAPSHOT_STALE"
            | "SNAPSHOT_INCOMPLETE"
            | "SNAPSHOT_CAPACITY"
            | "SNAPSHOT_UNSUPPORTED_DOCUMENT"
            | "SNAPSHOT_UNSUPPORTED_CONTROL"
            | "ELEMENT_OCCLUDED"
            | "ELEMENT_AMBIGUOUS"
                if req.scope.is_some() =>
            {
                return;
            }
            _ => (),
        }
        let state = self
            .origins
            .entry((thread.to_owned(), origin.to_owned()))
            .or_default();
        if let Some(key) = locator(req) {
            let count = state.locators.entry(key).or_default();
            *count = count.saturating_add(1);
        }
        if observation(req.name) {
            state.read = state.read.saturating_add(1);
        } else {
            state.count = state.count.saturating_add(1);
            state.last = match code {
                "ELEMENT_NOT_FOUND" | "ELEMENT_AMBIGUOUS" | "SNAPSHOT_FAILED" | "TAB_NOT_FOUND"
                | "WAIT_PROBE_FAILED" | "WAIT_TIMEOUT" => code,
                _ => "UNKNOWN",
            }
            .to_owned();
        }
    }

    pub(super) fn status(
        &mut self,
        thread: &str,
        origin: &str,
        tab: u64,
        reset: bool,
    ) -> (u8, &str, bool, bool) {
        let frozen = self.frozen.contains_key(&(thread.to_owned(), tab));
        let Some(state) = self
            .origins
            .get_mut(&(thread.to_owned(), origin.to_owned()))
        else {
            return (0, "UNKNOWN", false, frozen);
        };
        if reset {
            state.count = 0;
            state.read = 0;
        }
        (
            state.count,
            if state.last.is_empty() {
                "UNKNOWN"
            } else {
                &state.last
            },
            state.locators.values().any(|n| *n >= LOCATOR_LIMIT),
            frozen,
        )
    }
}
