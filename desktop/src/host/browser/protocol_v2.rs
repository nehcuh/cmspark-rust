//! Phase 1B cross-end protocol v2 primitives:
//! - v1-compatible bidirectional capability negotiation (`client.capabilities`)
//! - URL three-representation separation (`requested_url` / `display_url` / `navigation_key`)
//! - Action-granularity cruise classification (`ActionClass`)
//! - Single-use TTL-bounded cryptographic `approval_handle` registry
//! - Single-tab explicit authorization grant (`browser.tab.authorize`)
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(crate) const HOST_V2_CAPS: &[&str] = &[
    "receipt_v2",
    "activate_link_v2",
    "param_nav_v2",
    "focused_enter_v2",
    "partial_snapshot_v2",
    "single_tab_auth_v2",
    "action_class_v2",
    "cruise_scope_v1",
    "desktop_confirm_v2",
];

pub(crate) const CAP_RECEIPT_V2: &str = "receipt_v2";
pub(crate) const CAP_ACTIVATE_LINK_V2: &str = "activate_link_v2";
pub(crate) const CAP_PARAM_NAV_V2: &str = "param_nav_v2";
pub(crate) const CAP_FOCUSED_ENTER_V2: &str = "focused_enter_v2";
pub(crate) const CAP_PARTIAL_SNAPSHOT_V2: &str = "partial_snapshot_v2";
pub(crate) const CAP_SINGLE_TAB_AUTH_V2: &str = "single_tab_auth_v2";
pub(crate) const CAP_ACTION_CLASS_V2: &str = "action_class_v2";
pub(crate) const CAP_CRUISE_SCOPE_V1: &str = "cruise_scope_v1";
#[allow(dead_code)]
pub(crate) const CAP_DESKTOP_CONFIRM_V2: &str = "desktop_confirm_v2";

const APPROVAL_TTL: Duration = Duration::from_secs(60);
const MAX_APPROVAL_HANDLES: usize = 256;
pub(crate) const SINGLE_TAB_AUTH_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PeerCapabilities {
    negotiated: bool,
    caps: BTreeSet<String>,
}

impl PeerCapabilities {
    pub(crate) fn negotiate(client_caps: &[String]) -> Self {
        let host_set: BTreeSet<&str> = HOST_V2_CAPS.iter().copied().collect();
        let caps: BTreeSet<String> = client_caps
            .iter()
            .filter(|c| host_set.contains(c.as_str()))
            .cloned()
            .collect();
        let negotiated = caps.contains(CAP_RECEIPT_V2);
        Self { negotiated, caps }
    }

    /// Fail-closed v2 gate: every v2 feature requires BOTH `receipt_v2` AND the
    /// specific capability bit negotiated on the current live peer connection.
    pub(crate) fn supports(&self, cap: &str) -> bool {
        self.negotiated && self.caps.contains(CAP_RECEIPT_V2) && self.caps.contains(cap)
    }

    pub(crate) fn negotiated_list(&self) -> Vec<String> {
        self.caps.iter().cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn full_v2_for_test() -> Self {
        let caps = HOST_V2_CAPS.iter().map(|s| (*s).to_owned()).collect();
        Self {
            negotiated: true,
            caps,
        }
    }
}

pub(crate) fn parse_client_capabilities(msg: &Value) -> Result<Vec<String>, String> {
    let Some(obj) = msg.as_object() else {
        return Err("invalid_capabilities".into());
    };
    // Accept only {type, id?, caps} (strict closed field allowlist).
    if !obj
        .keys()
        .all(|k| matches!(k.as_str(), "type" | "id" | "caps"))
    {
        return Err("invalid_capabilities".into());
    }
    let Some(list) = obj.get("caps").and_then(Value::as_array) else {
        return Err("invalid_capabilities".into());
    };
    if list.len() > 64 {
        return Err("invalid_capabilities".into());
    }
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let Some(s) = item.as_str() else {
            return Err("invalid_capabilities".into());
        };
        if s.is_empty()
            || s.len() > 64
            || !s
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err("invalid_capabilities".into());
        }
        out.push(s.to_owned());
    }
    Ok(out)
}

pub(crate) fn capabilities_ok_reply(caps: &PeerCapabilities) -> Value {
    json!({
        "type": "client.capabilities.ok",
        "protocol_v2": caps.supports(CAP_RECEIPT_V2),
        "negotiated": caps.negotiated_list(),
        "host_caps": HOST_V2_CAPS,
    })
}

/// Action-granularity classification per `docs/ROADMAP.md §3.3C`:
/// Only `ScrollAndRead` and verified `SameOriginLinkFollow` are eligible for
/// bounded-site auto-cruise. `hover`, `dblclick`, `drag_and_drop`, `close_tab`,
/// and any unclassified tool default-deny auto-cruise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActionClass {
    ScrollAndRead,
    SameOriginLinkFollow,
    NavigationNewUrl,
    InputEdit,
    SubmitOrCommit,
    ExternalProtocolOrDownload,
    UnclassifiedDenyAutoCruise,
}

impl ActionClass {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::ScrollAndRead => "只读与滚动",
            Self::SameOriginLinkFollow => "同站链接跳转",
            Self::NavigationNewUrl => "打开新地址 / 带参导航",
            Self::InputEdit => "表单输入编辑",
            Self::SubmitOrCommit => "点击 / 提交操作",
            Self::ExternalProtocolOrDownload => "外站协议 / 下载",
            Self::UnclassifiedDenyAutoCruise => "受限交互（需逐次确认）",
        }
    }

    pub(crate) const fn wire(self) -> &'static str {
        match self {
            Self::ScrollAndRead => "ScrollAndRead",
            Self::SameOriginLinkFollow => "SameOriginLinkFollow",
            Self::NavigationNewUrl => "NavigationNewUrl",
            Self::InputEdit => "InputEdit",
            Self::SubmitOrCommit => "SubmitOrCommit",
            Self::ExternalProtocolOrDownload => "ExternalProtocolOrDownload",
            Self::UnclassifiedDenyAutoCruise => "UnclassifiedDenyAutoCruise",
        }
    }
}

/// Three-representation URL separation (`docs/ROADMAP.md §3.4(2)`):
/// - `requested_url`: exact canonical execution target (internal only, never logged in ordinary history)
/// - `display_url`: sanitized `origin + redacted_pathname` (query/fragment/userinfo removed, high-entropy path tokens masked)
/// - `navigation_key`: worker-HMAC over `(tabId, true URL, documentGeneration)`
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BrowserUrlTriplet {
    pub(crate) requested_url: String,
    pub(crate) display_url: String,
    pub(crate) origin: String,
    pub(crate) has_query: bool,
    pub(crate) navigation_key: Option<String>,
}

fn is_uuid_str(seg: &str) -> bool {
    seg.len() == 36
        && seg.as_bytes()[8] == b'-'
        && seg.as_bytes()[13] == b'-'
        && seg.as_bytes()[18] == b'-'
        && seg.as_bytes()[23] == b'-'
        && seg
            .bytes()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
}

fn is_high_entropy_segment(seg: &str) -> bool {
    let lower = seg.to_ascii_lowercase();
    let candidate = [".html", ".htm", ".md", ".txt", ".json", ".csv", ".xml"]
        .iter()
        .find_map(|ext| lower.ends_with(ext).then(|| &seg[..seg.len() - ext.len()]))
        .unwrap_or(seg);
    if candidate.len() < 16 {
        return false;
    }
    if is_uuid_str(candidate) || candidate.bytes().all(|b| b.is_ascii_hexdigit()) {
        return true;
    }
    let token_chars = candidate
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'));
    if !token_chars {
        return false;
    }
    let dots = candidate.bytes().filter(|&b| b == b'.').count();
    if dots >= 2 && candidate.len() >= 24 && candidate.split('.').all(|part| !part.is_empty()) {
        return true;
    }
    let uppercase = candidate.bytes().filter(|b| b.is_ascii_uppercase()).count();
    let lowercase = candidate.bytes().filter(|b| b.is_ascii_lowercase()).count();
    let digits = candidate.bytes().filter(|b| b.is_ascii_digit()).count();
    if candidate.len() >= 20
        && (uppercase > 0 || lowercase > 0)
        && digits > 0
        && ((uppercase >= 3 && digits >= 2)
            || (!candidate.contains('-') && digits >= 4)
            || digits >= 8)
    {
        return true;
    }
    if candidate.len() >= 24
        && !candidate.contains('-')
        && !candidate.contains('_')
        && uppercase >= 6
        && lowercase >= 6
    {
        return true;
    }
    false
}

/// Produce a redacted `display_url` (`origin + redacted_pathname`) with userinfo,
/// query, fragment stripped and high-entropy path tokens replaced by `[redacted]`.
pub(crate) fn redact_display_url(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    if origin == "null" {
        return None;
    }
    let path = url.path();
    let mut out = String::with_capacity(origin.len() + path.len() + 16);
    out.push_str(&origin);
    if path.is_empty() || path == "/" {
        out.push('/');
        return Some(out);
    }
    for (idx, seg) in path.split('/').enumerate() {
        if idx > 0 {
            out.push('/');
        }
        if !seg.is_empty() && is_high_entropy_segment(seg) {
            out.push_str("[redacted]");
        } else {
            out.push_str(seg);
        }
    }
    Some(out)
}

/// Parse a controlled parameterized `http`/`https` URL (allowing query/fragment
/// when `param_nav_v2` is negotiated, strictly forbidding userinfo and control chars).
pub(crate) fn parse_controlled_nav_url(
    raw: &str,
    require_https: bool,
) -> Result<BrowserUrlTriplet, &'static str> {
    const INVALID: &str = "网页操作参数无效。";
    if raw.is_empty() || raw.len() > 2048 || raw.chars().any(char::is_control) {
        return Err(INVALID);
    }
    let url = url::Url::parse(raw).map_err(|_| INVALID)?;
    let scheme_ok = if require_https {
        url.scheme() == "https"
    } else {
        matches!(url.scheme(), "http" | "https")
    };
    if !scheme_ok
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
    {
        return Err(INVALID);
    }
    let origin = url.origin().ascii_serialization();
    if origin == "null" {
        return Err(INVALID);
    }
    let display_url = redact_display_url(url.as_str()).ok_or(INVALID)?;
    Ok(BrowserUrlTriplet {
        requested_url: url.as_str().to_owned(),
        display_url,
        origin,
        has_query: url.query().is_some() || url.fragment().is_some(),
        navigation_key: None,
    })
}

/// Single-use cryptographic approval handle binding (`docs/ROADMAP.md §3.4(3)-(4)`).
#[derive(Clone, Debug)]
pub(crate) struct BoundApproval {
    pub(crate) peer: u64,
    pub(crate) thread: String,
    pub(crate) tab: u64,
    pub(crate) navigation_key: String,
    pub(crate) snapshot_id: String,
    pub(crate) element_id: u64,
    pub(crate) action: String,
    pub(crate) target_sha256: String,
    pub(crate) ext_binding: String,
    pub(crate) effective_submit_digest: Option<String>,
    pub(crate) expires_at: Instant,
}

#[derive(Debug)]
pub(crate) struct ApprovalCheck<'a> {
    pub(crate) peer: u64,
    pub(crate) thread: &'a str,
    pub(crate) tab: u64,
    pub(crate) navigation_key: &'a str,
    pub(crate) snapshot_id: &'a str,
    pub(crate) element_id: u64,
    pub(crate) action: &'a str,
    pub(crate) target_sha256: &'a str,
    pub(crate) ext_binding: &'a str,
    pub(crate) effective_submit_digest: Option<&'a str>,
}

#[derive(Default)]
pub(crate) struct ApprovalHandleStore {
    entries: BTreeMap<String, BoundApproval>,
}

impl ApprovalHandleStore {
    pub(crate) fn reap(&mut self, now: Instant) {
        self.entries.retain(|_, v| v.expires_at > now);
    }

    pub(crate) fn mint(&mut self, mut binding: BoundApproval) -> String {
        let now = Instant::now();
        self.reap(now);
        if self.entries.len() >= MAX_APPROVAL_HANDLES
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.expires_at)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        binding.expires_at = binding.expires_at.min(now + APPROVAL_TTL);
        let handle = format!("ah-{}", Uuid::new_v4().simple());
        self.entries.insert(handle.clone(), binding);
        handle
    }

    /// Atomically remove and verify a single-use `approval_handle`.
    /// Any second use, expiry, or single-field mismatch fails closed (`false`).
    pub(crate) fn consume(&mut self, handle: &str, check: &ApprovalCheck<'_>) -> bool {
        let now = Instant::now();
        self.reap(now);
        let Some(entry) = self.entries.remove(handle) else {
            return false;
        };
        entry.expires_at > now
            && entry.peer == check.peer
            && entry.thread == check.thread
            && entry.tab == check.tab
            && entry.navigation_key == check.navigation_key
            && entry.snapshot_id == check.snapshot_id
            && entry.element_id == check.element_id
            && entry.action == check.action
            && entry.target_sha256 == check.target_sha256
            && entry.ext_binding == check.ext_binding
            && entry.effective_submit_digest.as_deref() == check.effective_submit_digest
    }

    pub(crate) fn clear_peer(&mut self, peer: u64) {
        self.entries.retain(|_, v| v.peer != peer);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Explicit single-tab authorization grant sent via `browser.tab.authorize`
/// (removes mandatory `list_tabs` dependency per `docs/ROADMAP.md §3.3B(5)`).
#[derive(Clone, Debug)]
pub(crate) struct SingleTabGrant {
    pub(crate) peer: u64,
    pub(crate) tab_id: u64,
    pub(crate) origin: String,
    pub(crate) path: String,
    pub(crate) display_url: String,
    pub(crate) navigation_key: String,
    pub(crate) isolated_controls: bool,
    pub(crate) horizontal_scroll: bool,
    pub(crate) picture: bool,
    pub(crate) direct_text: bool,
    pub(crate) expires_at: Instant,
}

impl SingleTabGrant {
    pub(crate) fn parse(peer: u64, msg: &Value) -> Result<Self, String> {
        let tab_id = msg["tab_id"]
            .as_u64()
            .filter(|&id| id > 0)
            .ok_or("单标签授权缺少有效标签页编号。")?;
        let raw_url = msg["display_url"]
            .as_str()
            .or_else(|| msg["url"].as_str())
            .ok_or("单标签授权缺少有效页面地址。")?;
        let parsed = url::Url::parse(raw_url).map_err(|_| "单标签授权地址无效。")?;
        if !matches!(parsed.scheme(), "http" | "https")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err("仅支持授权普通 HTTP/HTTPS 网页标签。".into());
        }
        let origin = parsed.origin().ascii_serialization();
        let display_url = redact_display_url(parsed.as_str()).ok_or("单标签授权地址无效。")?;
        let path = match msg.get("path").and_then(Value::as_str) {
            Some(p)
                if p.starts_with('/')
                    && p.len() <= 2048
                    && !p.contains('?')
                    && !p.contains('#')
                    && !p.chars().any(char::is_control) =>
            {
                p.to_owned()
            }
            Some(_) => return Err("单标签授权路径无效。".into()),
            None => parsed.path().to_owned(),
        };
        let navigation_key = msg["navigation_key"]
            .as_str()
            .filter(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("单标签授权缺少有效的页面绑定指纹。")?
            .to_owned();
        Ok(Self {
            peer,
            tab_id,
            origin,
            path,
            display_url,
            navigation_key,
            isolated_controls: msg["isolated_controls"].as_bool().unwrap_or(true),
            horizontal_scroll: msg["horizontal_scroll"].as_bool().unwrap_or(true),
            picture: msg["picture_review"].as_bool().unwrap_or(false),
            direct_text: msg["direct_text"].as_bool().unwrap_or(false),
            expires_at: Instant::now() + SINGLE_TAB_AUTH_TTL,
        })
    }

    pub(crate) fn is_live(&self, peer: u64, now: Instant) -> bool {
        self.peer == peer && self.expires_at > now
    }
}
