//! Static, anonymous HTML only. Never execute a document or follow its
//! scripts, base URL, embedded resources or refresh instructions.
use html5ever::{Attribute, parse_document, tendril::TendrilSink};
use markup5ever_rcdom::{NodeData, RcDom};
use url::Url;

/// Parse and format only trusted, well-formed calendar/timestamp representations.
/// Rejects arbitrary strings (including embedded URLs, query parameters, or prompts)
/// from untrusted `<meta name="date">` / `<time datetime>` attributes.
pub(super) fn parse_trusted_timestamp(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.contains("://") {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.format("%Y-%m-%d %H:%M %:z").to_string());
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.format("%Y-%m-%d %H:%M %:z").to_string());
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S %z",
        "%Y-%m-%d %H:%M %z",
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%dT%H:%M%z",
    ] {
        if let Ok(dt) = chrono::DateTime::parse_from_str(trimmed, fmt) {
            return Some(dt.format("%Y-%m-%d %H:%M %:z").to_string());
        }
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y/%m/%d %H:%M:%S",
        "%Y/%m/%d %H:%M",
    ] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(dt.format("%Y-%m-%d %H:%M").to_string());
        }
    }
    for fmt in ["%Y-%m-%d", "%Y/%m/%d", "%Y年%m月%d日"] {
        if let Ok(d) = chrono::NaiveDate::parse_from_str(trimmed, fmt) {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    None
}

fn attr<'a>(attrs: &'a [Attribute], key: &str) -> &'a str {
    attrs
        .iter()
        .find(|a| a.name.local.as_ref() == key)
        .map_or("", |a| a.value.as_ref())
}

const OMIT: &[&str] = &[
    "script", "style", "noscript", "template", "iframe", "object", "embed", "svg", "canvas",
    "form", "input", "button", "textarea", "select", "option", "nav", "footer", "aside", "dialog",
];
const HIDDEN: &[&str] = &[
    "hidden",
    "d-none",
    "sr-only",
    "visually-hidden",
    "ad",
    "ads",
    "advertisement",
    "sponsored",
    "result--ad",
    "result--sponsored",
    "result--ad--small",
    "b_ad",
    "b_adTop",
    "b_adBottom",
    "b_adSlug",
];
const BLOCKS: &[&str] = &[
    "p",
    "div",
    "li",
    "br",
    "tr",
    "th",
    "td",
    "section",
    "main",
    "article",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "pre",
    "blockquote",
    "dl",
    "dt",
    "dd",
];

fn skip(tag: &str, attrs: &[Attribute]) -> bool {
    if OMIT.contains(&tag)
        || attrs.iter().any(|a| {
            matches!(
                a.name.local.as_ref(),
                "hidden" | "inert" | "contenteditable"
            )
        })
        || attr(attrs, "aria-hidden")
            .trim()
            .eq_ignore_ascii_case("true")
        || matches!(
            attr(attrs, "role"),
            "navigation" | "banner" | "form" | "textbox" | "search"
        )
        || attr(attrs, "rel")
            .split_ascii_whitespace()
            .any(|v| v.eq_ignore_ascii_case("sponsored"))
        || attr(attrs, "class")
            .split_ascii_whitespace()
            .any(|v| HIDDEN.contains(&v))
    {
        return true;
    }
    attr(attrs, "style").split(';').any(|pair| {
        let Some((key, value)) = pair.split_once(':') else {
            return false;
        };
        let value = value.split('!').next().unwrap_or("").trim();
        (key.trim().eq_ignore_ascii_case("display") && value.eq_ignore_ascii_case("none"))
            || (key.trim().eq_ignore_ascii_case("visibility")
                && (value.eq_ignore_ascii_case("hidden") || value.eq_ignore_ascii_case("collapse")))
            || (key.trim().eq_ignore_ascii_case("opacity") && value == "0")
    })
}

fn valid_https_destination(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
}

fn is_ddg_host(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("duckduckgo.com" | "www.duckduckgo.com" | "html.duckduckgo.com")
    )
}

fn is_bing_host(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("bing.com" | "www.bing.com" | "cn.bing.com")
    ) || url
        .host_str()
        .is_some_and(|h| h.ends_with(".bing.com") || h.ends_with(".bing.net"))
}

// Only unwrap DuckDuckGo's own result redirect. Never fetch the wrapper,
// interpret a lookalike site's parameters, or decode an address twice.
fn destination(href: &str) -> Option<String> {
    if href.len() > 8192 || href.contains(['\\', '\r', '\n', '\t']) {
        return None;
    }
    let link = if href.starts_with("//duckduckgo.com/") || href.starts_with("/l/?") {
        Url::parse("https://duckduckgo.com/")
            .ok()?
            .join(href)
            .ok()?
    } else {
        Url::parse(href).ok()?
    };
    if !valid_https_destination(&link) {
        return None;
    }
    if !is_ddg_host(&link) {
        return href.starts_with("https://").then(|| href.to_owned());
    }
    if link.path() != "/l/" {
        return None;
    }
    let mut targets = link.query_pairs().filter(|(k, _)| k == "uddg");
    let raw = targets.next()?.1.into_owned();
    let target = Url::parse(&raw).ok()?;
    (targets.next().is_none()
        && raw.starts_with("https://")
        && valid_https_destination(&target)
        && !is_ddg_host(&target))
    .then_some(raw)
}

// Accept direct HTTPS organic links from Bing or safely unwrap a single-pass
// Bing `/ck/a?...&u=a1<base64url>` redirect target.
fn bing_destination(href: &str) -> Option<String> {
    use base64::Engine as _;
    if href.len() > 8192 || href.contains(['\\', '\r', '\n', '\t']) {
        return None;
    }
    let link = if href.starts_with("/ck/a?") {
        Url::parse("https://www.bing.com/").ok()?.join(href).ok()?
    } else {
        Url::parse(href).ok()?
    };
    if !valid_https_destination(&link) {
        return None;
    }
    if !is_bing_host(&link) {
        return href.starts_with("https://").then(|| href.to_owned());
    }
    if link.path() != "/ck/a" {
        return None;
    }
    let mut targets = link.query_pairs().filter(|(k, _)| k == "u");
    let encoded = targets.next()?.1.into_owned();
    if targets.next().is_some() {
        return None;
    }
    let payload = encoded.strip_prefix("a1")?;
    if payload.is_empty() || payload.len() > 4096 {
        return None;
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let raw = String::from_utf8(bytes).ok()?;
    let target = Url::parse(&raw).ok()?;
    (raw.starts_with("https://")
        && valid_https_destination(&target)
        && !is_bing_host(&target)
        && !is_ddg_host(&target))
    .then_some(raw)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseMode {
    Article,
    DdgSearch,
    BingSearch,
}

#[derive(Default, Clone, Copy)]
struct Scope {
    primary: bool,
    title: bool,
    result: bool,
    heading: bool,
    link: Option<usize>,
}

#[derive(Default)]
struct Page {
    title: String,
    primary: String,
    body: String,
    published: Option<String>,
    links: Vec<(String, String)>,
}

impl Page {
    fn buffer(&mut self, scope: Scope) -> &mut String {
        if scope.title {
            &mut self.title
        } else if scope.primary {
            &mut self.primary
        } else {
            &mut self.body
        }
    }
}

fn parse(body: &str, mode: ParseMode) -> Page {
    let mut page = Page::default();
    // Bound both input bytes (2.5 MiB post-charset ceiling) and markup density before building a DOM.
    if body.len() > 2560 * 1024 || body.match_indices('<').nth(65_536).is_some() {
        return page;
    }
    let dom = parse_document(RcDom::default(), Default::default()).one(body);
    // RcDom drops whole subtrees iteratively. Keep its root alive while
    // the work list visits descendants, even in adversarially deep HTML.
    let mut pending = vec![(Some(dom.document.clone()), Scope::default())];
    while let Some((node, mut scope)) = pending.pop() {
        // An end-of-block marker prevents adjacent text and numbers from
        // merging when an inline span follows a paragraph or a table cell.
        let Some(node) = node else {
            page.buffer(scope).push(' ');
            continue;
        };
        match &node.data {
            NodeData::Element { name, attrs, .. } => {
                let attrs = attrs.borrow();
                let tag = name.local.as_ref();
                if skip(tag, &attrs) {
                    continue;
                }
                match mode {
                    ParseMode::DdgSearch => {
                        let mut classes = attr(&attrs, "class").split_ascii_whitespace();
                        scope.result |= classes.clone().any(|c| c == "result");
                        if scope.result
                            && tag == "a"
                            && classes.any(|c| c == "result__a")
                            && page.links.len() < 32
                            && let Some(url) = destination(attr(&attrs, "href"))
                        {
                            scope.link = Some(page.links.len());
                            page.links.push((String::new(), url));
                        }
                    }
                    ParseMode::BingSearch => {
                        let classes = attr(&attrs, "class");
                        if tag == "li" && classes.split_ascii_whitespace().any(|c| c == "b_algo") {
                            scope.result = true;
                        }
                        if scope.result && tag == "h2" {
                            scope.heading = true;
                        }
                        if scope.result
                            && scope.heading
                            && tag == "a"
                            && page.links.len() < 32
                            && let Some(url) = bing_destination(attr(&attrs, "href"))
                        {
                            scope.link = Some(page.links.len());
                            page.links.push((String::new(), url));
                        }
                    }
                    ParseMode::Article => {
                        if page.published.is_none() {
                            if tag == "meta" {
                                let prop = attr(&attrs, "property").to_ascii_lowercase();
                                let meta_name = attr(&attrs, "name").to_ascii_lowercase();
                                if matches!(
                                    prop.as_str(),
                                    "article:published_time"
                                        | "article:modified_time"
                                        | "og:updated_time"
                                ) || matches!(
                                    meta_name.as_str(),
                                    "pubdate"
                                        | "publishdate"
                                        | "publish_date"
                                        | "date"
                                        | "dc.date"
                                        | "dc.date.issued"
                                ) {
                                    let val = clean(attr(&attrs, "content"), 64);
                                    if let Some(parsed) = parse_trusted_timestamp(&val) {
                                        page.published = Some(parsed);
                                    }
                                }
                            } else if tag == "time" {
                                let val = clean(attr(&attrs, "datetime"), 64);
                                if let Some(parsed) = parse_trusted_timestamp(&val) {
                                    page.published = Some(parsed);
                                }
                            }
                        }
                        scope.title |= tag == "title";
                        scope.primary |=
                            matches!(tag, "main" | "article") || attr(&attrs, "role") == "main";
                        if BLOCKS.contains(&tag) {
                            page.buffer(scope).push(' ');
                            pending.push((None, scope));
                        }
                    }
                }
            }
            NodeData::Text { contents } => {
                let text = contents.borrow();
                if let Some(i) = scope.link {
                    page.links[i].0.push_str(&text);
                } else if mode == ParseMode::Article {
                    page.buffer(scope).push_str(&text);
                }
            }
            _ => {}
        }
        pending.extend(
            node.children
                .borrow()
                .iter()
                .rev()
                .map(|child| (Some(child.clone()), scope)),
        );
    }
    page
}

fn contains_http_scheme_ascii_ci(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 7 {
        return false;
    }
    for i in 0..=bytes.len() - 7 {
        if bytes[i].eq_ignore_ascii_case(&b'h')
            && (bytes[i..]
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
                || bytes[i..]
                    .get(..8)
                    .is_some_and(|p| p.eq_ignore_ascii_case(b"https://")))
        {
            return true;
        }
    }
    false
}

fn clean(text: &str, limit: usize) -> String {
    // Normalize whitespace/control characters across the full extracted text BEFORE
    // sanitizing embedded URLs and BEFORE truncating to `limit` characters so closing
    // quotes/delimiters on an embedded URL near the truncation boundary are NEVER
    // chopped off before query/fragment stripping (`R60-F06`).
    let mut space = false;
    let mut collapsed = String::with_capacity(text.len().min(limit.saturating_mul(4) + 256));
    for c in text.chars() {
        if c.is_whitespace()
            || c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            space = true;
            continue;
        }
        if space && !collapsed.is_empty() {
            collapsed.push(' ');
        }
        space = false;
        collapsed.push(c);
    }
    let sanitized = if contains_http_scheme_ascii_ci(&collapsed) {
        super::net::sanitize_embedded_urls(&collapsed)
    } else {
        collapsed
    };
    let mut out = String::with_capacity(sanitized.len().min(limit * 4));
    for (idx, c) in sanitized.chars().enumerate() {
        if idx == limit {
            break;
        }
        out.push(c);
    }
    out
}

pub(super) fn results(body: &str) -> Vec<(String, String)> {
    collect_links(parse(body, ParseMode::DdgSearch).links)
}

pub(super) fn bing_results(body: &str) -> Vec<(String, String)> {
    collect_links(parse(body, ParseMode::BingSearch).links)
}

fn collect_links(links: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut seen = std::collections::HashSet::new();
    links
        .into_iter()
        .filter_map(|(title, url)| {
            let title = clean(&title, 160);
            (!title.is_empty() && seen.insert(url.clone())).then_some((title, url))
        })
        .collect()
}

pub(super) fn article_with_meta(body: &str) -> Option<(String, String, Option<String>)> {
    let page = parse(body, ParseMode::Article);
    let mut text = clean(&page.primary, 8000);
    if text.is_empty() {
        text = clean(&page.body, 8000);
    }
    (!text.is_empty()).then(|| (clean(&page.title, 160), text, page.published))
}

#[cfg(test)]
pub(super) fn article(body: &str) -> Option<(String, String)> {
    article_with_meta(body).map(|(title, text, _)| (title, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_organic_result_titles_and_unwraps_only_ddg_links() {
        let html = r#"
        <a class="result__a" href="https://ignored.com/">unrelated</a>
        <div class="result result--ad"><a class="result__a" href="https://ad.com/">ad</a></div>
        <div class="result" hidden><a class="result__a" href="https://hidden.com/">hidden</a></div>
        <div class="result results_links results_links_deep web-result">
          <h2 class="result__title"><a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Frust%2Dlang.org%2F&amp;rut=abc">Rust <b>语言</b> &amp; 中文</a></h2>
          <a class="result__snippet" href="https://ignored.com/">snippet</a>
          <a class="result__a" href="https://rust-lang.org/">duplicate</a>
          <a class="result__a" href="/l/?uddg=https%3A%2F%2Fexample.org%2Fa%2520b">实体&#20363;</a>
          <a class="result__a" href="https://example.org/direct">直接地址</a>
          <a class="result__a" href="/l/?uddg=http%3A%2F%2Fexample.org">unencrypted</a>
          <a class="result__a" href="/l/?uddg=https://one.org/&amp;uddg=https://two.org/">conflict</a>
          <a class="result__a" href="https://duckduckgo.com/y.js?ad=abc">ad</a>
          <a class="result__a" href="https://example.org/" rel="sponsored">paid</a>
        </div>"#;
        assert_eq!(
            results(html),
            vec![
                ("Rust 语言 & 中文".into(), "https://rust-lang.org/".into()),
                ("实体例".into(), "https://example.org/a%20b".into()),
                ("直接地址".into(), "https://example.org/direct".into()),
            ]
        );
    }

    #[test]
    fn article_uses_semantic_body_excluding_hidden_and_form_contents() {
        let body = r#"<title>测试 &amp; 报告</title><body>菜单
        <main><article><h1>今日</h1><p>中<b>文</b> &lt; 42</p>
        <div style="display : NONE !important">hidden</div>
        <form><div>secret</div></form><script>alert(5)</script><style>body{}</style>
        <span aria-hidden="true">hidden</span><nav>其他</nav><aside>推广</aside>
        <p>正文&nbsp;结束</p></article></main><footer>footer</footer>"#;
        assert_eq!(
            article(body),
            Some(("测试 & 报告".into(), "今日 中文 < 42 正文 结束".into()))
        );
        assert_eq!(
            article("<main></main><p>回退</p>"),
            Some(("".into(), "回退".into()))
        );
        assert!(article("<title>标题</title><div hidden>隐藏</div>").is_none());
        assert_eq!(
            article("<article><p>35</p>2026年</article>").unwrap().1,
            "35 2026年"
        );
    }

    #[test]
    fn deep_nodes_and_character_limits() {
        let html = format!(
            "<title>{}</title><body>{}{}",
            "题".repeat(180),
            "<div>".repeat(2048),
            "文".repeat(8100)
        );
        let (title, text) = article(&html).unwrap();
        assert_eq!(title, "题".repeat(160));
        assert_eq!(text, "文".repeat(8000));
    }
}
