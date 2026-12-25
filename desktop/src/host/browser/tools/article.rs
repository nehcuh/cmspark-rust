//! A cross-origin navigation is offered only for visible links between known
//! documentation pages. The model can pick a row, never provide a destination.
use super::{BAD_RECEIPT, Catalog, Request, Row, STALE, Tab, tab_id};
use regex::Regex;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::LazyLock};

// Mirrored by the extension's isolated snapshot. No query, fragment, userinfo,
// port, percent encoding, generic subdomains or redirect endpoints.
static DOCUMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https://(?:developer\.mozilla\.org/(?:en-US|zh-CN)/docs/Web/(?:API|CSS|HTML|JavaScript)(?:/[A-Za-z][A-Za-z0-9_-]{0,62}){1,6}|doc\.rust-lang\.org/book/ch[0-9]{2}-[0-9]{2}-[a-z][a-z0-9-]{0,75}\.html|docs\.python\.org/3/(?:tutorial|library|howto)/[a-z][a-z0-9_]{0,62}\.html)$").unwrap()
});

pub(super) fn document(url: &str) -> bool {
    url.len() <= 192 && DOCUMENT.is_match(url)
}

pub(super) fn bind(row: &mut Row, tab: &Tab, complete: bool) -> Result<(), &'static str> {
    let Some(raw) = row.article_url.as_deref() else {
        return Ok(());
    };
    if !complete
        || !tab.articles
        || !document(raw)
        || row.role != "link"
        || !row.exact_label
        || !row.can_click
        || row.can_type
        || row.ambiguous
        || row.label.trim().is_empty()
        || row.state != "ready"
    {
        return Err(BAD_RECEIPT);
    }
    let origin = url::Url::parse(raw)
        .map_err(|_| BAD_RECEIPT)?
        .origin()
        .ascii_serialization();
    if origin == tab.origin {
        return Err(BAD_RECEIPT);
    }
    row.article_origin = Some(origin);
    Ok(())
}

pub(super) fn receipt(
    req: &Request,
    data: &Value,
    catalog: &Catalog,
    invalidated: &BTreeMap<u64, bool>,
    preexisting_tabs: &std::collections::BTreeSet<u64>,
) -> Result<Value, &'static str> {
    let Some(data_obj) = data.as_object() else {
        return Err(BAD_RECEIPT);
    };
    const ARTICLE_RAW_DATA_KEYS: &[&str] = &[
        "id",
        "tabId",
        "tab_id",
        "target_url",
        "status",
        "locator_kind",
        "opened_background",
        "dispatched",
    ];
    if !data_obj
        .keys()
        .all(|k| ARTICLE_RAW_DATA_KEYS.contains(&k.as_str()))
    {
        return Err(BAD_RECEIPT);
    }
    let id = tab_id(&data["id"]).ok_or(BAD_RECEIPT)?;
    let source = catalog.tabs.get(&req.tab.ok_or(STALE)?).ok_or(STALE)?;
    if !source.articles
        || source.navigation_key != req.navigation_key
        || catalog.tabs.contains_key(&id)
        || catalog.extra_live_tab_ids.contains(&id)
        || preexisting_tabs.contains(&id)
        || invalidated.contains_key(&id)
        || data["locator_kind"] != "snapshot"
        || data["opened_background"] != true
        || data["target_url"] != req.params["target_url"]
        || data["status"] != "complete"
    {
        return Err(BAD_RECEIPT);
    }
    // The address observed by Chrome is not evidence of a successful HTTP
    // response. Do not grant the new tab a claim, identifier or read access.
    Ok(
        json!({"opened_background":true,"address_matched":true,"content_verified":false,
        "refresh_required":true}),
    )
}
