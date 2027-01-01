//! Capability policy, four-mode routing (`自动` / `公开浏览` / `当前页` / `仅对话`),
//! strict `BTreeSet<TaintClass>` union disclosure enforcement, and prompt-injection
//! boundary checks (`docs/ROADMAP.md` §§3.1, 3.3, 3.6, §4 Phase 2B).

use crate::{
    browser::proxy::EgressPolicy,
    host::{
        desktop_web,
        research::{self, ResearchConsent, ResearchSurface, SearchProvider},
        web_intent::Intent,
    },
    store::{
        Store,
        taints::{DataCategory, Receiver, ReceiverGrants, TaintClass, TaintSet},
    },
};
use std::collections::BTreeSet;
use url::Url;

/// Three composer choices and a per-message Chrome route.
///
/// Mode semantics:
/// - `Auto` (`自动`): Public research & isolated headless browser as needed; NEVER silently
///   escalates into logged-in Chrome (asks before touching logged-in Chrome or pauses on login wall).
/// - `PublicBrowse` (`公开浏览`): Anonymous public research & isolated headless browser only
///   (`taints == ∅` strictly enforced; NEVER touches logged-in Chrome).
/// - `MyChrome` (`当前页`): Explicitly selected/authorized logged-in Chrome tabs only
///   (immediately unions `LoggedInChrome` taint; requires receiver disclosure grants).
/// - `ChatOnly` (`仅对话`): No web tools (model connection still operates per user config;
///   never mislabeled as "离线").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum TaskMode {
    #[default]
    Auto,
    PublicBrowse,
    MyChrome,
    ChatOnly,
}

impl TaskMode {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::PublicBrowse => "public_browse",
            Self::MyChrome => "my_chrome",
            Self::ChatOnly => "chat_only",
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn from_id(raw: &str) -> Option<Self> {
        match raw {
            "auto" => Some(Self::Auto),
            "public_browse" => Some(Self::PublicBrowse),
            "my_chrome" => Some(Self::MyChrome),
            "chat_only" => Some(Self::ChatOnly),
            _ => None,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::PublicBrowse => "查公开资料",
            Self::MyChrome => "当前页",
            Self::ChatOnly => "仅对话",
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn description(self) -> &'static str {
        match self {
            Self::Auto => "按需进行公开搜索或独立公开浏览；涉及已登录 Chrome 页面前先请示确认。",
            Self::PublicBrowse => {
                "仅使用匿名公开研究与独立无头浏览器，不读取已登录 Chrome 或本地私密资料。"
            }
            Self::MyChrome => "仅操作你明确选定或授权的 Chrome 标签页，高风险操作逐次确认。",
            Self::ChatOnly => "不使用任何网页工具，仅按当前模型配置直接对话。",
        }
    }
}

/// Concrete execution trust domain computed exclusively by the Rust host.
/// Tools from different domains are NEVER merged into one model toolset (`docs/ROADMAP.md` §3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TrustDomain {
    ChatOnly,
    PublicResearch,
    IsolatedCdp,
    LoggedInChrome,
    /// Sidepanel local-only tool runs (workspace/library/fleet/MCP without Chrome browser tools).
    LocalTools,
}

impl TrustDomain {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::ChatOnly => "chat_only",
            Self::PublicResearch => "public_research",
            Self::IsolatedCdp => "isolated_cdp",
            Self::LoggedInChrome => "logged_in_chrome",
            Self::LocalTools => "local_tools",
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::ChatOnly => "仅对话",
            Self::PublicResearch => "公开研究",
            Self::IsolatedCdp => "独立浏览器",
            Self::LoggedInChrome => "已连接的 Chrome",
            Self::LocalTools => "本机工具",
        }
    }

    pub(crate) const fn toolset_version(self) -> &'static str {
        match self {
            Self::ChatOnly => "none",
            Self::PublicResearch => "research_v2",
            Self::IsolatedCdp => "isolated_cdp_v1",
            Self::LoggedInChrome => "chrome_v2",
            Self::LocalTools => "local_v1",
        }
    }

    /// Tools allowed exclusively inside this trust domain.
    pub(crate) fn permits_tool(self, tool_name: &str) -> bool {
        match self {
            Self::ChatOnly => false,
            Self::PublicResearch => matches!(tool_name, "web_search" | "web_read"),
            Self::IsolatedCdp => matches!(
                tool_name,
                "isolated_open"
                    | "isolated_read"
                    | "isolated_scroll"
                    | "isolated_click"
                    | "isolated_fill"
                    | "isolated_press_enter"
                    | "isolated_back"
                    | "isolated_wait_for"
                    | "isolated_extract_text"
            ),
            Self::LoggedInChrome => {
                !Self::PublicResearch.permits_tool(tool_name)
                    && !Self::IsolatedCdp.permits_tool(tool_name)
                    && crate::host::browser_tool_allowed_in_chrome_domain(tool_name)
            }
            Self::LocalTools => {
                !Self::PublicResearch.permits_tool(tool_name)
                    && !Self::IsolatedCdp.permits_tool(tool_name)
                    && !crate::host::browser_tool_allowed_in_chrome_domain(tool_name)
            }
        }
    }
}

/// Sanitized, validated inputs used by `CapabilityPolicy::decide` to pick an exact
/// trust domain without ever relying on untrusted page content or model outputs.
#[derive(Clone, Debug)]
pub(crate) struct RouteInput<'a> {
    pub(crate) mode: TaskMode,
    pub(crate) surface: ResearchSurface,
    pub(crate) prompt: &'a str,
    pub(crate) receiver: &'a Receiver,
    pub(crate) receiver_grants: &'a ReceiverGrants,
    pub(crate) research_consent: &'a ResearchConsent,
    pub(crate) context_taints: &'a TaintSet,
    pub(crate) has_non_public_materials: bool,
    pub(crate) chrome_connected: bool,
    pub(crate) chrome_authorized: bool,
    pub(crate) isolated_cdp_available: bool,
}

/// Authoritative routing outcome produced by `CapabilityPolicy::decide`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RouteDecision {
    /// Proceed directly in the computed trust domain with its exclusive toolset.
    Execute {
        domain: TrustDomain,
        /// Optional validated initial public HTTPS URL for `TrustDomain::IsolatedCdp`.
        initial_public_url: Option<String>,
        /// Authorized public search providers for `TrustDomain::PublicResearch`.
        search_providers: Vec<SearchProvider>,
        /// Explicit proxy compatibility flag for `TrustDomain::PublicResearch`.
        proxy_compat: bool,
        /// Human-readable reason explaining why this domain was chosen.
        reason: &'static str,
    },
    /// Stop before dispatching: user explicitly requested an action that requires
    /// escalating to `当前页` (NEVER silently escalate from `自动` or `公开浏览`!).
    RequireChromeEscalation {
        reason: String,
        suggested_display_url: Option<String>,
    },
    /// Fail closed before dispatching (e.g., tainted context in `公开浏览`, missing
    /// receiver disclosure grant, offline veto in `公开浏览`, or missing Chrome auth).
    Deny { code: &'static str, reason: String },
}

/// Validated, safe handoff descriptor for `Open URL in Browser` (`docs/ROADMAP.md` §4 Phase 2B).
/// Guarantees the URL is a public `https://` URL without userinfo, control chars, or
/// private/loopback/metadata IP targets before exposing it to the UI/system browser.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct OpenUrlHandoff {
    pub(crate) task_id: String,
    pub(crate) task_generation: u64,
    pub(crate) validated_https_url: String,
    pub(crate) display_url: String,
    pub(crate) requires_user_action: bool,
}

/// Strictly validate a URL for isolated public browsing or `Open URL in Browser` handoff.
/// Rejects non-HTTPS schemes, userinfo, control chars, private/loopback/metadata IPs, and
/// internal/reserved hostnames via `EgressPolicy::Public` (unless explicitly overridden in tests).
pub(crate) fn validate_public_https_url(
    raw: &str,
    egress: &EgressPolicy,
) -> Result<(Url, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 || trimmed.chars().any(char::is_control) {
        return Err("网址格式无效或长度超限，已拒绝打开。".into());
    }
    let parsed = Url::parse(trimmed).map_err(|_| "请提供完整的公开 HTTPS 网址。".to_owned())?;
    let allow_test_http = {
        #[cfg(test)]
        {
            matches!(egress, EgressPolicy::TestLoopback { .. })
        }
        #[cfg(not(test))]
        {
            false
        }
    };
    if parsed.scheme() != "https" && !(allow_test_http && parsed.scheme() == "http") {
        return Err("公开浏览与浏览器交接仅允许 HTTPS 公开网址，已拒绝非安全协议。".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("网址包含账号或密码凭据，已拒绝打开。".into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "网址缺少有效主机名，已拒绝打开。".to_owned())?;
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "网址缺少有效端口，已拒绝打开。".to_owned())?;
    // Pure, zero-blocking anti-SSRF syntax/IP/reserved-host check here (never blocks
    // UI/routing threads on DNS); live DNS resolution + pinned resolved-IP SSRF enforcement
    // runs inside Layer 2 (`LocalFilteringProxy`) & Layer 3 (`CDP Fetch`) before network egress.
    egress.validate_host_syntax(host, port)?;
    let display = sanitize_display_url(&parsed);
    Ok((parsed, display))
}

/// Redact a parsed URL into a safe `display_url` (`origin + sanitized_path`, stripping
/// query strings, fragments, userinfo, and masking high-entropy path tokens via the
/// repository's canonical research path sanitizer — `R10-P1-11`).
pub(crate) fn sanitize_display_url(url: &Url) -> String {
    let origin = url.origin().ascii_serialization();
    if origin == "null" {
        return "about:blank".into();
    }
    let masked = crate::host::research::redact_display_path(url.path());
    format!("{origin}{masked}")
}

/// Redact an arbitrary URL string for display/evidence storage; preserves
/// internal non-network labels (`about:blank`, `local-tool/...`, `chrome-session`)
/// and fails closed to `"invalid-url"` for any other non-http(s) or unparseable URL.
pub(crate) fn sanitize_display_url_str(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "about:blank" || trimmed.starts_with("local-tool/") || trimmed == "chrome-session"
    {
        return trimmed.to_owned();
    }
    match Url::parse(trimmed) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => sanitize_display_url(&u),
        _ => "invalid-url".into(),
    }
}

// The Chrome action parser only accepts domains. A public IPv4 URL can be
// opened in the isolated browser without granting access to a personal tab.
fn isolated_ipv4(prompt: &str) -> Option<String> {
    let rest = crate::host::web_intent::open_destination(prompt)?;
    let raw = rest.split_ascii_whitespace().next()?;
    if raw.len() > 512 || rest.matches("://").count() != 1 {
        return None;
    }
    let address = raw.strip_prefix("https://")?.split('/').next()?;
    let ip = address.parse::<std::net::Ipv4Addr>().ok()?;
    if ip.to_string() != address
        || !raw["https://".len()..]
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._~-".contains(&c))
    {
        return None;
    }
    let (url, _) = validate_public_https_url(raw, &EgressPolicy::Public).ok()?;
    (url.as_str() == raw || url.as_str() == format!("{raw}/")).then(|| url.into())
}

#[cfg(test)]
#[test]
fn isolated_ipv4_uses_the_public_gate_without_personal_chrome() {
    let prompt = "打开 https://8.8.8.8/robots.txt 并阅读正文";
    assert_eq!(
        explicit_public_browse_url(prompt).as_deref(),
        Some("https://8.8.8.8/robots.txt")
    );
    assert!(!prompt_requires_logged_in_chrome(prompt));
    for bad in [
        "127.0.0.1",
        "198.18.0.95",
        "10.0.0.1",
        "169.254.169.254",
        "8.8.8.8:443",
        "8.8.8.8/?q=1",
        "8.8.8.8/../secret",
        "8.8.8.8/ https://example.com",
    ] {
        assert!(explicit_public_browse_url(&format!("打开 https://{bad}")).is_none());
    }
}

/// Extract an explicit public HTTPS target URL from the current user turn (ONLY when
/// the user explicitly asks to open/browse a public page, never from history or web content).
pub(crate) fn explicit_public_browse_url(prompt: &str) -> Option<String> {
    let intent = Intent::detect(prompt)?;
    let Some(target) = intent.target.as_ref() else {
        return isolated_ipv4(prompt);
    };
    let raw = target.address();
    // Sites that are intrinsically personal/logged-in account spaces (e.g. X bookmarks)
    // are NOT routed to anonymous isolated browsing.
    if is_logged_in_account_target(raw) {
        return None;
    }
    validate_public_https_url(raw, &EgressPolicy::Public)
        .ok()
        .map(|(u, _)| u.into())
}

fn is_logged_in_account_target(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("x.com/i/bookmarks") || lower.contains("twitter.com/i/bookmarks")
}

/// Detect whether the current prompt explicitly refers to the user's logged-in Chrome
/// browser state (current open tab, listing open tabs, bookmarks, personal account pages).
pub(crate) fn prompt_requires_logged_in_chrome(prompt: &str) -> bool {
    let Some(intent) = Intent::detect(prompt) else {
        return false;
    };
    if let Some(target) = intent.target.as_ref()
        && is_logged_in_account_target(target.address())
    {
        return true;
    }
    // Requests explicitly targeting current/open Chrome tabs or listing tabs (without a
    // standalone public HTTPS URL) require the user's logged-in Chrome session.
    intent.target.is_none()
        && isolated_ipv4(prompt).is_none()
        && desktop_web::needs_chrome(prompt, true)
}

/// Detect whether the prompt asks for interactive public page browsing (scrolling, clicking,
/// opening a specific public URL) rather than simple static search/read.
pub(crate) fn prompt_prefers_isolated_cdp(prompt: &str) -> Option<String> {
    explicit_public_browse_url(prompt)
}

fn public_consent_hint(surface: ResearchSurface) -> &'static str {
    match surface {
        ResearchSurface::Main => {
            "请在输入框下方开启「自动联网」（窄窗显示「联网」），核对后再发送。"
        }
        ResearchSurface::Mini => "请在小窗点「联网」，核对后再发送。",
        ResearchSurface::Sidepanel => "请在桌面端「浏览器扩展」中开启「侧栏公开研究」。",
    }
}

/// Unified host-side Capability Policy engine (`docs/ROADMAP.md` §§3.1, 3.3).
pub(crate) struct CapabilityPolicy;

impl CapabilityPolicy {
    /// Check every `TaintClass` independently against `receiver_grants`.
    /// Never collapses `PrivateLocal` and `LoggedInChrome` into a scalar severity.
    pub(crate) fn check_taint_disclosure(
        receiver: &Receiver,
        grants: &ReceiverGrants,
        taints: &TaintSet,
    ) -> Result<(), String> {
        grants.permits_taints(receiver, taints).map_err(|missing| {
            let label = match missing {
                TaintClass::PrivateLocal => DataCategory::LocalFilesDisclosure.label(),
                TaintClass::LoggedInChrome => DataCategory::LoggedInChromeRead.label(),
                TaintClass::TabMetadata => DataCategory::TabMetadataDisclosure.label(),
                TaintClass::VisualFrames => DataCategory::VisualFrames.label(),
                TaintClass::UnknownLegacy => {
                    "历史未分类上下文外发（需同时授权本地资料与已登录网页外发）"
                }
            };
            format!(
                "当前模型（{}）尚未获得「{}」外发授权，已拒绝发送。请在设置中单独授权或切换模式。",
                receiver.model, label
            )
        })
    }

    /// Compute the taint union of conversation inputs and collected task evidences:
    /// `taints(reply) = ⋃ taints(inputs) ∪ ⋃ taints(evidences)` (`docs/ROADMAP.md` §3.3.B).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn union_taints<'a>(
        input_taints: &TaintSet,
        evidence_taints: impl IntoIterator<Item = &'a TaintSet>,
    ) -> TaintSet {
        let mut combined = input_taints.clone();
        for ev in evidence_taints {
            combined.union_with(ev);
        }
        combined
    }

    /// Verify that a `PublicResearch` or `IsolatedCdp` turn has strictly zero taint
    /// (`taints == ∅`) and no non-public materials (attachments, pinned knowledge, etc.).
    pub(crate) fn ensure_public_zero_taint(
        context_taints: &TaintSet,
        has_non_public_materials: bool,
    ) -> Result<(), &'static str> {
        if has_non_public_materials || !context_taints.is_public() {
            return Err(
                "当前对话包含本地资料、已登录网页内容或历史未分类上下文，公开浏览与公开研究仅允许在无私密上下文时运行。",
            );
        }
        Ok(())
    }

    /// Compute the authoritative trust domain for a turn given user mode, receiver grants,
    /// research consent, context taints, and explicit prompt intent.
    pub(crate) fn decide(input: &RouteInput<'_>) -> RouteDecision {
        // 1. `仅对话` (`ChatOnly`): ZERO web tools. Model connection still operates per user
        //    configuration; check disclosure for any existing taints independently.
        if input.mode == TaskMode::ChatOnly {
            if let Err(reason) = Self::check_taint_disclosure(
                input.receiver,
                input.receiver_grants,
                input.context_taints,
            ) {
                return RouteDecision::Deny {
                    code: "receiver_grant_missing",
                    reason,
                };
            }
            return RouteDecision::Execute {
                domain: TrustDomain::ChatOnly,
                initial_public_url: None,
                search_providers: Vec::new(),
                proxy_compat: false,
                reason: "仅对话模式：不使用任何网页工具。",
            };
        }

        // 2. `当前页` (`MyChrome`): Explicitly authorized logged-in Chrome only.
        if input.mode == TaskMode::MyChrome {
            if !input.chrome_connected {
                return RouteDecision::Deny {
                    code: "chrome_not_connected",
                    reason: "未连接已配对的 Chrome 扩展，请先在「能力 → 浏览器扩展」完成配对并打开侧栏。".into(),
                };
            }
            if !input.chrome_authorized {
                return RouteDecision::Deny {
                    code: "chrome_not_authorized",
                    reason: "当前模型尚未获准使用 Chrome 网页工具，请先授权或改用「查公开资料」。"
                        .into(),
                };
            }
            // Enforce receiver disclosure for existing context taints AND prospective
            // `LoggedInChrome` disclosure up front before launching Chrome tools.
            let mut prospective = input.context_taints.clone();
            prospective.insert(TaintClass::LoggedInChrome);
            if let Err(reason) =
                Self::check_taint_disclosure(input.receiver, input.receiver_grants, &prospective)
            {
                return RouteDecision::Deny {
                    code: "receiver_grant_missing",
                    reason,
                };
            }
            return RouteDecision::Execute {
                domain: TrustDomain::LoggedInChrome,
                initial_public_url: None,
                search_providers: Vec::new(),
                proxy_compat: false,
                reason: "已选择本轮使用「当前页」，并完成连接与接收方外发授权校验。",
            };
        }

        let offline_veto = research::offline(input.prompt);

        // 3. `公开浏览` (`PublicBrowse`): Strictly anonymous public research / isolated CDP only.
        //    NEVER escalates into logged-in Chrome; NEVER runs on tainted/non-public contexts.
        if input.mode == TaskMode::PublicBrowse {
            if offline_veto {
                return RouteDecision::Deny {
                    code: "offline_veto",
                    reason: "本轮消息明确要求不联网，已按要求拒绝公开浏览。如需纯文本对话请切换到「仅对话」。".into(),
                };
            }
            if let Err(reason) =
                Self::ensure_public_zero_taint(input.context_taints, input.has_non_public_materials)
            {
                return RouteDecision::Deny {
                    code: "non_public_context",
                    reason: reason.into(),
                };
            }
            if prompt_requires_logged_in_chrome(input.prompt) {
                if crate::host::web_intent::open_destination(input.prompt).is_some_and(|s| {
                    s.starts_with("https://") && explicit_public_browse_url(input.prompt).is_none()
                }) && !is_logged_in_account_target(input.prompt)
                {
                    return RouteDecision::Deny {
                        code: "unsupported_public_url",
                        reason: "无法直接打开这个网址。请只提供一个公开 HTTPS 地址，去掉参数、锚点和端口号，或选择「仅对话」。".into(),
                    };
                }
                return RouteDecision::RequireChromeEscalation {
                    reason: "该请求涉及你当前已打开或需要登录的 Chrome 标签页。「查公开资料」不会访问你的 Chrome 登录态，可在 Chrome 侧栏继续，或点「当前页」核对目标标签页。".into(),
                    suggested_display_url: None,
                };
            }
            if !input
                .receiver_grants
                .permits_category(input.receiver, DataCategory::PublicResearch)
            {
                return RouteDecision::Deny {
                    code: "public_research_receiver_ungranted",
                    reason: format!(
                        "当前模型（{}）尚未获准查询公开网页。{}",
                        input.receiver.model,
                        public_consent_hint(input.surface)
                    ),
                };
            }
            if let Some(public_url) = prompt_prefers_isolated_cdp(input.prompt) {
                if !Self::surface_allows_isolated_cdp(
                    input.research_consent,
                    input.surface,
                    input.receiver,
                ) {
                    return RouteDecision::Deny {
                        code: "surface_not_consented",
                        reason: format!(
                            "当前入口尚未开启公开浏览。{}",
                            public_consent_hint(input.surface)
                        ),
                    };
                }
                if !input.isolated_cdp_available {
                    return RouteDecision::Deny {
                        code: "isolated_cdp_unavailable",
                        reason:
                            "当前环境无法保证独立无头浏览器的持续出口隔离，已拒绝启动独立浏览。"
                                .into(),
                    };
                }
                return RouteDecision::Execute {
                    domain: TrustDomain::IsolatedCdp,
                    initial_public_url: Some(public_url),
                    search_providers: Vec::new(),
                    proxy_compat: false,
                    reason: "公开浏览模式：使用独立隔离的无头浏览器访问指定公开 HTTPS 页面。",
                };
            }
            match input
                .research_consent
                .providers_for(input.surface, input.receiver)
            {
                Ok((providers, proxy_compat)) => {
                    return RouteDecision::Execute {
                        domain: TrustDomain::PublicResearch,
                        initial_public_url: None,
                        search_providers: providers,
                        proxy_compat,
                        reason: "公开浏览模式：使用匿名公开研究检索与核验公开来源。",
                    };
                }
                Err(_) => {
                    let reason = if !Self::surface_allows_isolated_cdp(
                        input.research_consent,
                        input.surface,
                        input.receiver,
                    ) {
                        format!(
                            "当前入口尚未开启公开搜索。{}",
                            public_consent_hint(input.surface)
                        )
                    } else if input.isolated_cdp_available
                        && input.surface != ResearchSurface::Sidepanel
                    {
                        "当前仅允许直连公开网址。请提供要打开的公开 HTTPS 网址，或在「浏览器扩展」中授权搜索商。".into()
                    } else {
                        "尚未授权公开搜索。请在桌面端「浏览器扩展」中授权搜索商。".into()
                    };
                    return RouteDecision::Deny {
                        code: if input.isolated_cdp_available {
                            "search_provider_not_consented"
                        } else {
                            "public_research_disabled"
                        },
                        reason,
                    };
                }
            }
        }

        // 4. `自动` (`Auto`):
        //    - Explicit offline veto -> `ChatOnly` (after taint check)
        //    - Explicit Chrome-bound prompt -> `RequireChromeEscalation` (NEVER silently escalate!)
        //    - Non-public context / attachments -> `ChatOnly` (after taint check; never leak into public engines!)
        //    - Explicit public HTTPS URL + zero taint + receiver grant + isolated CDP available -> `IsolatedCdp`
        //    - Public research consented + zero taint -> `PublicResearch`
        //    - Otherwise -> `ChatOnly` (after taint check)
        if offline_veto {
            if let Err(reason) = Self::check_taint_disclosure(
                input.receiver,
                input.receiver_grants,
                input.context_taints,
            ) {
                return RouteDecision::Deny {
                    code: "receiver_grant_missing",
                    reason,
                };
            }
            return RouteDecision::Execute {
                domain: TrustDomain::ChatOnly,
                initial_public_url: None,
                search_providers: Vec::new(),
                proxy_compat: false,
                reason: "自动模式：检测到不联网指令，本轮仅直接对话。",
            };
        }

        if prompt_requires_logged_in_chrome(input.prompt) {
            return RouteDecision::RequireChromeEscalation {
                reason: "该请求涉及你的 Chrome 标签页或登录态页面。「自动」模式不会静默读取已登录 Chrome，可在 Chrome 侧栏继续，或点「当前页」核对目标标签页。".into(),
                suggested_display_url: None,
            };
        }

        let public_zero_taint =
            Self::ensure_public_zero_taint(input.context_taints, input.has_non_public_materials)
                .is_ok();

        if public_zero_taint
            && input
                .receiver_grants
                .permits_category(input.receiver, DataCategory::PublicResearch)
        {
            if let Some(public_url) = prompt_prefers_isolated_cdp(input.prompt)
                && input.isolated_cdp_available
                && Self::surface_allows_isolated_cdp(
                    input.research_consent,
                    input.surface,
                    input.receiver,
                )
            {
                return RouteDecision::Execute {
                    domain: TrustDomain::IsolatedCdp,
                    initial_public_url: Some(public_url),
                    search_providers: Vec::new(),
                    proxy_compat: false,
                    reason: "自动模式：检测到公开 HTTPS 网址且上下文零污点，路由至独立无头浏览器。",
                };
            }
            if let Ok((providers, proxy_compat)) = input
                .research_consent
                .providers_for(input.surface, input.receiver)
            {
                return RouteDecision::Execute {
                    domain: TrustDomain::PublicResearch,
                    initial_public_url: None,
                    search_providers: providers,
                    proxy_compat,
                    reason: "自动模式：上下文零污点且已授权公开研究，按需检索公开资料。",
                };
            }
        }

        // Fallback to `ChatOnly` — still strictly enforcing taint disclosure for `input.receiver`!
        if let Err(reason) = Self::check_taint_disclosure(
            input.receiver,
            input.receiver_grants,
            input.context_taints,
        ) {
            return RouteDecision::Deny {
                code: "receiver_grant_missing",
                reason,
            };
        }
        RouteDecision::Execute {
            domain: TrustDomain::ChatOnly,
            initial_public_url: None,
            search_providers: Vec::new(),
            proxy_compat: false,
            reason: "自动模式：本轮直接对话（无公开研究授权或存在本地上下文）。",
        }
    }

    /// Convenience helper building `ReceiverGrants` directly from SQLite `Store`
    /// for live production checks.
    pub(crate) fn load_receiver_grants(db: &Store, receiver: &Receiver) -> ReceiverGrants {
        db.receiver_grants(receiver).unwrap_or_default()
    }

    /// Surface-level authorization check for `TrustDomain::IsolatedCdp` (`R3-P0-01`):
    /// requires the originating surface (`Main`/`Mini`/`Sidepanel`) to be enabled on
    /// the current `Receiver` fingerprint, while keeping search-provider authorization
    /// independent from direct public URL browsing.
    pub(crate) fn surface_allows_isolated_cdp(
        consent: &ResearchConsent,
        surface: ResearchSurface,
        receiver: &Receiver,
    ) -> bool {
        consent.v2
            && consent.receiver_fingerprint.as_deref() == Some(receiver.fingerprint().as_str())
            && consent.surfaces.contains(&surface)
    }

    /// Execution-time action-level capability policy for `TrustDomain::IsolatedCdp`
    /// (`docs/ROADMAP.md` §3.3, `R3-P0-02`): requires positive DOM-derived classification
    /// of low-risk public navigation/search controls and fails CLOSED on general forms,
    /// arbitrary `<textarea>`, POST submissions, or transactional buttons.
    pub(crate) fn authorize_isolated_action(
        action: &crate::browser::Action,
        last_snapshot: Option<&crate::browser::Snapshot>,
    ) -> Result<(), String> {
        use crate::browser::{Action, ElementActionScope};
        match action {
            Action::Navigate(_)
            | Action::Read
            | Action::Back
            | Action::Scroll { .. }
            | Action::WaitFor { .. }
            | Action::ExtractText { .. } => Ok(()),
            Action::Click(id) => {
                let Some(el) = last_snapshot.and_then(|s| s.elements.iter().find(|e| e.id == *id))
                else {
                    return Err("目标控件不在最新核验快照中，已拒绝自动点击。".into());
                };
                if matches!(
                    el.action_scope,
                    ElementActionScope::PublicNavClick | ElementActionScope::PublicSearchSubmit
                ) {
                    Ok(())
                } else {
                    Err("该页面控件不属于「独立公开浏览」允许的低风险公开导航或检索提交范围，已拒绝自动点击。".into())
                }
            }
            Action::Fill(id, _) => {
                let Some(el) = last_snapshot.and_then(|s| s.elements.iter().find(|e| e.id == *id))
                else {
                    return Err("目标输入框不在最新核验快照中，已拒绝自动填写。".into());
                };
                if el.editable && el.action_scope == ElementActionScope::PublicSearchInput {
                    Ok(())
                } else {
                    Err("该输入框未通过低风险公开搜索/筛选白名单核验，独立无头浏览器禁止自动填写一般表单或留言框。".into())
                }
            }
            Action::PressEnter(id) => {
                let Some(el) = last_snapshot.and_then(|s| s.elements.iter().find(|e| e.id == *id))
                else {
                    return Err("目标输入框不在最新核验快照中，已拒绝自动提交。".into());
                };
                if el.editable && el.action_scope == ElementActionScope::PublicSearchInput {
                    Ok(())
                } else {
                    Err("该输入框不属于低风险公开 GET 检索表单，已拒绝自动回车提交。".into())
                }
            }
        }
    }

    /// Authoritatively filter a Sidepanel tool catalog and derive its matching
    /// `TrustDomain` + initial domain taints from the EXACT retained catalog (`P1-05`).
    /// Never allows `PublicResearch` (`web_search`/`web_read`) or `IsolatedCdp` (`isolated_*`)
    /// tools to mix into Sidepanel catalogs.
    pub(crate) fn filter_and_classify_panel_tools(
        mut tools: Vec<serde_json::Value>,
    ) -> (Vec<serde_json::Value>, TrustDomain, TaintSet) {
        tools.retain(|v| {
            v["function"]["name"].as_str().is_some_and(|name| {
                !TrustDomain::PublicResearch.permits_tool(name)
                    && !TrustDomain::IsolatedCdp.permits_tool(name)
            })
        });
        if tools.is_empty() {
            return (tools, TrustDomain::ChatOnly, TaintSet::public());
        }
        let mut has_chrome = false;
        let mut has_local = false;
        for tool in &tools {
            let Some(name) = tool["function"]["name"].as_str() else {
                continue;
            };
            if TrustDomain::LoggedInChrome.permits_tool(name) {
                has_chrome = true;
            } else {
                has_local = true;
            }
        }
        let mut domain_taints = TaintSet::public();
        if has_chrome {
            domain_taints.insert(TaintClass::LoggedInChrome);
        }
        if has_local {
            domain_taints.insert(TaintClass::PrivateLocal);
        }
        let domain = if has_chrome {
            TrustDomain::LoggedInChrome
        } else {
            TrustDomain::LocalTools
        };
        (tools, domain, domain_taints)
    }

    /// Return the exact list of tool names exposed for a trust domain (`P1-05`).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn allowed_tool_names(domain: TrustDomain) -> BTreeSet<String> {
        match domain {
            TrustDomain::ChatOnly => BTreeSet::new(),
            TrustDomain::PublicResearch => ["web_search", "web_read"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            TrustDomain::IsolatedCdp => [
                "isolated_open",
                "isolated_read",
                "isolated_scroll",
                "isolated_click",
                "isolated_fill",
                "isolated_press_enter",
                "isolated_back",
                "isolated_wait_for",
                "isolated_extract_text",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            TrustDomain::LoggedInChrome => crate::host::chrome_domain_tool_names(),
            TrustDomain::LocalTools => crate::host::local_domain_tool_names(),
        }
    }
}
