//! Personal MCP discovery is read-only. Never search a project, resolve
//! commands on PATH, expand variables, start a server or import credentials.
use super::Entry;
use crate::{
    execution::profile::Target,
    library::{directory, policy},
};
use serde::de::{Deserializer, Error, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::Read,
    path::Path,
};
use zeroize::Zeroizing;

const LIMIT: u64 = 512 * 1024;
const SERVERS: usize = 64;
const INVALID: &str = "配置含不支持或不明确的字段，请手动配置。";
const DISABLED: &str = "来源中已停用，请先在原应用中核对。";
const MANUAL: &str = "请手动选择本机 MCP 程序和工作目录，并核对参数。";
const URL: &str = "请手动核对服务地址和认证方式，未导入凭据。";
const CLAUDE: &str = "Claude Code";
const CODEX: &str = "Codex";
const CURSOR: &str = "Cursor";

pub(super) fn discover(home: &Path) -> Vec<Entry> {
    let mut entries = Vec::new();
    for (source, relative) in [
        (CLAUDE, ".claude.json"),
        (CODEX, ".codex/config.toml"),
        (CURSOR, ".cursor/mcp.json"),
    ] {
        if let Some(text) = read(&home.join(relative), LIMIT) {
            entries.extend(parse(source, &text).unwrap_or_default());
        }
    }
    entries
}

// Open a bounded, ordinary local file through the same no-link component
// walk used by desktop imports. A changed snapshot contributes no results.
pub(super) fn read(path: &Path, limit: u64) -> Option<Zeroizing<String>> {
    let file = directory::selected(path, false).ok()?;
    let meta = file.metadata().ok()?;
    if !(1..=limit).contains(&meta.len()) {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // Some clients use 0644 for their settings. Discovery does not write
        // these files, but must never trust another user's writable config.
        let parent = directory::Root::open(path.parent()?).ok()?;
        let dir = parent.directory.metadata().ok()?;
        // SAFETY: geteuid has no preconditions.
        let owner = unsafe { libc::geteuid() };
        if meta.uid() != owner
            || dir.uid() != owner
            || dir.mode() & 0o022 != 0
            || meta.mode() & 0o7022 != 0
        {
            return None;
        }
    }
    let mut text = Zeroizing::new(String::with_capacity(meta.len() as usize + 1));
    (&file)
        .take(meta.len() + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 != meta.len() {
        return None;
    }
    let again = directory::selected(path, false).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let stamp = |m: &std::fs::Metadata| {
            (
                m.dev(),
                m.ino(),
                m.len(),
                m.ctime(),
                m.ctime_nsec(),
                m.mtime(),
                m.mtime_nsec(),
            )
        };
        if stamp(&meta) != stamp(&again.metadata().ok()?) {
            return None;
        }
    }
    #[cfg(windows)]
    if directory::stamp(&file).ok()? != directory::stamp(&again).ok()? {
        return None;
    }
    Some(text)
}

// A borrowed view keeps unrelated JSON values, environment maps, arguments
// and headers out of the returned entries. Compare decoded object keys before
// conversion so an escaped duplicate cannot replace a rejected destination.
#[derive(Clone, Copy)]
enum Field<'a> {
    Json(&'a RawValue),
    Toml(&'a toml_edit::Item),
}
type Fields<'a> = BTreeMap<String, Field<'a>>;
struct Object;
impl<'de> Visitor<'de> for Object {
    type Value = Fields<'de>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MCP object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut out = Fields::new();
        while let Some((key, value)) = map.next_entry()? {
            if out.len() == SERVERS || out.insert(key, Field::Json(value)).is_some() {
                return Err(M::Error::custom("ambiguous or oversized MCP object"));
            }
        }
        Ok(out)
    }
}

impl<'a> Field<'a> {
    fn object(self) -> Option<Fields<'a>> {
        match self {
            Field::Json(raw) => serde_json::Deserializer::from_str(raw.get())
                .deserialize_map(Object)
                .ok(),
            Field::Toml(item) => {
                let table = item.as_table_like()?;
                (table.len() <= SERVERS).then(|| {
                    table
                        .iter()
                        .map(|(k, v)| (k.to_owned(), Field::Toml(v)))
                        .collect()
                })
            }
        }
    }

    fn text(self) -> Option<Cow<'a, str>> {
        match self {
            Field::Json(raw) => serde_json::from_str::<&str>(raw.get())
                .map(Cow::Borrowed)
                .or_else(|_| serde_json::from_str(raw.get()))
                .ok(),
            Field::Toml(item) => item.as_str().map(Cow::Borrowed),
        }
    }

    fn flag(self) -> Option<bool> {
        match self {
            Field::Json(raw) => serde_json::from_str(raw.get()).ok(),
            Field::Toml(item) => item.as_bool(),
        }
    }

    fn empty_args(self) -> bool {
        match self {
            Field::Json(raw) => serde_json::from_str::<[(); 0]>(raw.get()).is_ok(),
            Field::Toml(item) => item.as_array().is_some_and(|args| args.is_empty()),
        }
    }
}

// Pasting a remote directory snippet must never reach the stdio discovery
// path (which inspects the local filesystem). Require exactly one URL record.
pub(super) fn pasted_remote(text: &str) -> Option<(String, String)> {
    if text.len() > 4096 || !text.starts_with('{') {
        return None;
    }
    let mut parser = serde_json::Deserializer::from_str(text);
    let root = (&mut parser).deserialize_map(Object).ok()?;
    parser.end().ok()?;
    if root.len() != 1 {
        return None;
    }
    let mut services = root.get("mcpServers")?.object()?;
    if services.len() != 1 {
        return None;
    }
    let (name, value) = services.pop_first()?;
    let mut fields = value.object()?;
    if !safe_name(&name) {
        return None;
    }
    if let Some(kind) = fields.remove("type")
        && !matches!(kind.text()?.as_ref(), "http" | "streamable-http")
    {
        return None;
    }
    let url = fields.remove("url")?.text()?.into_owned();
    fields.is_empty().then_some((name, url))
}

fn parse(source: &'static str, text: &str) -> Option<Vec<Entry>> {
    // Claude Code's project-specific subtrees and other settings are not
    // candidates. In particular never infer a cwd from a project's path.
    #[derive(serde::Deserialize)]
    struct JsonConfig<'a> {
        #[serde(rename = "mcpServers", borrow)]
        servers: &'a RawValue,
    }
    let doc;
    let servers = if source == CODEX {
        doc = toml_edit::ImDocument::parse(text).ok()?;
        Field::Toml(doc.get("mcp_servers")?)
    } else {
        if !text.trim_start().starts_with('{') {
            return None;
        }
        Field::Json(serde_json::from_str::<JsonConfig>(text).ok()?.servers)
    }
    .object()?;
    let mut names = BTreeSet::new();
    if servers
        .keys()
        .any(|k| !names.insert(k.to_ascii_lowercase()))
    {
        return None;
    }
    let entries = servers
        .into_iter()
        .filter(|(name, _)| safe_name(name))
        .map(|(name, raw)| {
            match raw
                .object()
                .ok_or(INVALID)
                .and_then(|fields| classify(source, fields))
            {
                Ok((target, key)) => Entry::mcp(source, name, target, key),
                Err(reason) => Entry::unsupported(source, name, reason),
            }
        })
        .collect();
    Some(entries)
}

fn safe_name(name: &str) -> bool {
    crate::execution::profile::valid_name(name)
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "cmspark" | "__proto__" | "constructor" | "prototype"
        )
        && public_label(name)
}

fn public_label(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    policy::visible(name)
        && ![
            "cmg_",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
            "sk-",
            "xoxb-",
            "xoxp-",
            "glpat-",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        && name.split(['-', '_']).all(|part| {
            part.len() <= 24 && !(part.len() >= 16 && part.bytes().all(|b| b.is_ascii_hexdigit()))
        })
}

type Candidate = Result<(Target, bool), &'static str>;
fn classify(source: &'static str, mut fields: Fields<'_>) -> Candidate {
    if fields
        .remove("enabled")
        .is_some_and(|v| v.flag() != Some(true))
        || fields
            .remove("disabled")
            .is_some_and(|v| v.flag() != Some(false))
    {
        return Err(DISABLED);
    }
    let kind = match fields.remove("type") {
        Some(v) if source != CODEX => Some(v.text().ok_or(INVALID)?),
        Some(_) => return Err(INVALID),
        None => None,
    };
    // Claude Code treats a missing type as stdio. Cursor and Codex use
    // the presence of url to distinguish Streamable HTTP.
    match kind.as_deref() {
        None if source != CLAUDE && fields.contains_key("url") => http(source, fields),
        Some("http" | "streamable-http") => http(source, fields),
        None | Some("stdio") => program(fields),
        _ => Err(INVALID),
    }
}

fn http(source: &'static str, mut fields: Fields<'_>) -> Candidate {
    let url = fields.remove("url").and_then(Field::text).ok_or(URL)?;
    let headers = if source == CODEX {
        "http_headers"
    } else {
        "headers"
    };
    let needs_key = if let Some(value) = fields.remove(headers) {
        let headers = value.object().ok_or(URL)?;
        match headers.len() {
            0 => false,
            1 => {
                let (name, value) = headers.first_key_value().ok_or(URL)?;
                if !name.eq_ignore_ascii_case("authorization")
                    || !value.text().is_some_and(|s| {
                        s.split_once(' ').is_some_and(|(scheme, token)| {
                            scheme.eq_ignore_ascii_case("bearer")
                                && !token.is_empty()
                                && !token.chars().any(char::is_whitespace)
                        })
                    })
                {
                    return Err(URL);
                }
                true
            }
            _ => return Err(URL),
        }
    } else if source == CODEX
        && let Some(variable) = fields.remove("bearer_token_env_var")
    {
        if !variable.text().is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        }) {
            return Err(URL);
        }
        true
    } else {
        false
    };
    if !fields.is_empty() || needs_key && !url.starts_with("https://") {
        return Err(URL);
    }
    // Target::review checks the transport's exact syntax. Further limit
    // automatic reuse to conventional public routes, never private links
    // with per-user path segments, tenant identifiers or signed URLs.
    let rest = url.split_once("://").ok_or(URL)?.1;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    if !matches!(
        path.trim_end_matches('/'),
        "" | "mcp" | "api/mcp" | "v1/mcp" | "v2/mcp" | "api/v1/mcp" | "mcp/v1"
    ) || url.starts_with("https://")
        && !authority
            .split(':')
            .next()
            .unwrap_or("")
            .split('.')
            .all(public_label)
    {
        return Err(URL);
    }
    let target = Target::HttpsOrLoopback {
        url: url.into_owned(),
    };
    target.review().map_err(|_| URL)?;
    Ok((target, needs_key))
}

fn program(mut fields: Fields<'_>) -> Candidate {
    if fields.remove("args").is_some_and(|args| !args.empty_args())
        || fields
            .remove("env")
            .is_some_and(|env| !env.object().is_some_and(|e| e.is_empty()))
    {
        return Err(MANUAL);
    }
    let command = fields
        .remove("command")
        .and_then(Field::text)
        .ok_or(MANUAL)?;
    let cwd = fields.remove("cwd").and_then(Field::text).ok_or(MANUAL)?;
    let exe = Path::new(command.as_ref());
    let root = Path::new(cwd.as_ref());
    // No shell, interpreter, package manager or executable lookup. Require
    // a dedicated MCP binary with an explicit, eligible working directory.
    #[cfg(windows)]
    let name = exe.file_stem();
    #[cfg(unix)]
    let name = exe.file_name();
    let name = name.and_then(|s| s.to_str()).ok_or(MANUAL)?;
    if !fields.is_empty()
        || !exe.is_absolute()
        || policy::root(root).is_none()
        || exe.components().any(|part| matches!(part, std::path::Component::Normal(s) if !s.to_str().is_some_and(policy::visible)))
        || !safe_name(name)
        || !name
            .split(['-', '_'])
            .any(|s| s.eq_ignore_ascii_case("mcp"))
        || [command.as_ref(), cwd.as_ref()]
            .iter()
            .any(|s| s.len() > 2048 || s.contains(['$', '%', '{', '}']))
    {
        return Err(MANUAL);
    }
    let _root = directory::Root::open(root).map_err(|_| MANUAL)?;
    let _program = directory::selected(exe, false).map_err(|_| MANUAL)?;
    let target = Target::Program {
        agent: false,
        program: exe.to_owned(),
        root: root.to_owned(),
        args: "[]".into(),
    };
    target.review().map_err(|_| MANUAL)?;
    Ok((target, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Kind;
    use serde_json::json;
    use std::{fs, path::PathBuf};

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = crate::execution::fixture_project();
        let home = dir.path().canonicalize().unwrap();
        fs::create_dir(home.join(".codex")).unwrap();
        fs::create_dir(home.join(".cursor")).unwrap();
        (dir, home)
    }

    #[test]
    fn fixed_sources_only_and_credentials_stay_out_of_candidates() {
        let (_dir, home) = fixture();
        let raw = r#"{
            "projects": {"/secret/project":{"mcpServers":{"nested":{"url":"https://nested.test/mcp"}}}},
            "mcpServers":{
                "tools":{"type":"streamable-http","url":"https://tools.test/mcp","headers":{"Authorization":"Bearer mock-value"}},
                "cmspark":{"command":"cmspark-native","args":["mcp-serve"]},
                "sk-123456789000":{"command":"npx"},
                "user-token":{"type":"http","url":"https://ignore.test"},
                "a/b":{"type":"http","url":"https://ignore.test"}
            }
        }"#;
        fs::write(home.join(".claude.json"), raw).unwrap();
        fs::write(home.join(".mcp.json"), raw).unwrap();
        fs::write(
            home.join(".codex/config.toml"),
            r#"
            model = 'xyz'
            [mcp_servers.docs]
            url = 'https://docs.test/api/mcp'
            bearer_token_env_var = 'DO_NOT_READ_THIS'
            [mcp_servers.offline]
            enabled = false
            url = 'https://unused.test'
            [profiles.local.mcp_servers.nested]
            url = 'https://unused.test'
        "#,
        )
        .unwrap();
        fs::write(
            home.join(".cursor/mcp.json"),
            r#"{
            "mcpServers":{"local":{"url":"http://127.0.0.1:8444/mcp"}}
        }"#,
        )
        .unwrap();

        let entries = discover(&home);
        assert_eq!(entries.len(), 4);
        for (index, (source, name, url, key)) in [
            (0, (CLAUDE, "tools", "https://tools.test/mcp", true)),
            (1, (CODEX, "docs", "https://docs.test/api/mcp", true)),
            (3, (CURSOR, "local", "http://127.0.0.1:8444/mcp", false)),
        ] {
            let expected = Entry::mcp(
                source,
                name.into(),
                Target::HttpsOrLoopback { url: url.into() },
                key,
            );
            assert!(entries[index] == expected);
        }
        assert!(entries[2] == Entry::unsupported(CODEX, "offline".into(), DISABLED));
        assert_eq!(fs::read_to_string(home.join(".claude.json")).unwrap(), raw);
    }

    #[test]
    fn no_execution_or_silent_downgrade_for_unknown_or_mixed_transports() {
        let payload = json!({"mcpServers":{
            "npx":{"command":"npx","args":["-y","some-untrusted-package"]},
            "launcher":{"command":"uv"},
            "disabled":{"url":"https://example.test","disabled":true},
            "extra":{"url":"https://example.test","other":true},
            "double":{"url":"https://example.test","command":"npx"},
            "args":{"url":"https://example.test","args":["should-never-be-output"]},
            "custom":{"url":"https://example.test","headers":{"X-API-Key":"very-private"}},
            "header":{"url":"https://example.test","headers":{"Authorization":"Basic very-private"}},
            "local":{"url":"http://127.0.0.1:1234","headers":{"Authorization":"Bearer mock"}},
            "envs":{"url":"https://example.test","env":{"EXAMPLE":"value"}},
            "bad":{"url":"https://example.test","type":"sse"},
            "null":{"url":"https://example.test","disabled":null}
        }});
        let entries = parse(CURSOR, &payload.to_string()).unwrap();
        assert_eq!(entries.len(), 12);
        assert!(
            entries
                .iter()
                .all(|e| matches!(e.kind, Kind::Restricted(_)))
        );
        assert!(
            entries
                .iter()
                .any(|e| *e == Entry::unsupported(CURSOR, "npx".into(), MANUAL))
        );
        for url in [
            "http://not-local.test/mcp",
            "http://localhost:4321/mcp",
            "https://a:b@example.test/mcp",
            "https://example.test/?auth=data",
            "https://example.test/mcp#id",
            "https://example.test/account/mcp",
            "https://example.test/ABCDE",
            "https://example.test/%2e/mcp",
            "https://sk-123456789012.example.test/mcp",
        ] {
            let payload = json!({"mcpServers":{"demo":{"url":url}}}).to_string();
            assert!(matches!(
                parse(CURSOR, &payload).unwrap()[0].kind,
                Kind::Restricted(_)
            ));
        }
    }

    #[test]
    fn codex_does_not_discard_policy_or_import_headers() {
        let text = r#"
            [mcp_servers]
            ready = { url = "https://tools.test/mcp", enabled = true }
            authz = { url = "https://tools.test/mcp", http_headers = { authorization = "Bearer mock" } }
            deny = { url = "https://tools.test/mcp", disabled_tools = ["tool"] }
            invoke = { url = "https://tools.test/mcp", http_headers_helper = "untrusted" }
            invalid = { url = "https://tools.test/mcp", bearer_token_env_var = "" }
            extra = { url = "https://tools.test/mcp", http_headers = { authorization = "Bearer mock", id = "other" } }
        "#;
        let entries = parse(CODEX, text).unwrap();
        assert_eq!(entries.len(), 6);
        for item in entries {
            match item.name.as_str() {
                "ready" => assert!(matches!(item.kind, Kind::Mcp(_, false))),
                "authz" => assert!(matches!(item.kind, Kind::Mcp(_, true))),
                _ => assert!(matches!(item.kind, Kind::Restricted(_))),
            }
        }
    }

    #[test]
    fn reject_duplicates_limits_and_linked_settings() {
        for text in [
            r#"[{"demo":{"url":"https://tools.test"}}]"#,
            r#"{"mcpServers":{},"mcp\u0053ervers":{}}"#,
            r#"{"mcpServers":{"a":{},"\u0061":{}}}"#,
            r#"{"mcpServers":{"Alpha":{},"alpha":{}}}"#,
            r#"{"mcpServers":{}}trailing"#,
        ] {
            assert!(parse(CURSOR, text).is_none());
        }
        let duplicate = r#"{"mcpServers":{"a":{"url":"https://a.test","url":"https://b.test"}}}"#;
        assert!(matches!(
            parse(CURSOR, duplicate).unwrap()[0].kind,
            Kind::Restricted(_)
        ));
        assert!(
            parse(
                CODEX,
                "[mcp_servers.one]\nurl='https://a.test'\nurl='https://b.test'"
            )
            .is_none()
        );
        let mut many = json!({"mcpServers":{}});
        for n in 0..=SERVERS {
            many["mcpServers"][format!("demo{n}")] = json!({"url":"https://a.test"});
        }
        assert!(parse(CURSOR, &many.to_string()).is_none());

        let (_dir, home) = fixture();
        let path = home.join(".cursor/mcp.json");
        let text = r#"{"mcpServers":{"good":{"url":"https://a.test"}}}"#;
        fs::write(&path, format!("{text}{}", " ".repeat(LIMIT as usize))).unwrap();
        assert!(discover(&home).is_empty());
        fs::write(&path, text).unwrap();
        assert_eq!(discover(&home).len(), 1);
        let second = home.join("linked.json");
        fs::hard_link(&path, &second).unwrap();
        assert!(discover(&home).is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            fs::remove_file(&path).unwrap();
            symlink(&second, &path).unwrap();
            assert!(discover(&home).is_empty());
            fs::remove_file(&path).unwrap();
            fs::rename(&second, &path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
            assert!(discover(&home).is_empty());
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            let moved = home.join("elsewhere");
            fs::rename(home.join(".cursor"), &moved).unwrap();
            symlink(&moved, home.join(".cursor")).unwrap();
            assert!(discover(&home).is_empty());
        }
    }

    #[test]
    fn stdio_requires_explicit_plain_program_and_directory() {
        let (_dir, home) = fixture();
        let exe = home.join(format!("demo-mcp{}", std::env::consts::EXE_SUFFIX));
        fs::write(&exe, b"synthetic, not executable code").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let plain = json!({"command":exe,"cwd":home,"args":[],"env":{}});
        let check = |server| {
            let text = json!({"mcpServers":{"demo":server}}).to_string();
            parse(CLAUDE, &text).unwrap().remove(0)
        };
        assert!(
            matches!(check(plain.clone()).kind, Kind::Mcp(Target::Program{agent:false,ref args,..},false) if args=="[]")
        );
        for (key, value) in [
            ("command", json!("mcp")),
            ("cwd", json!(".")),
            ("args", json!(null)),
            ("args", json!(["--plain"])),
            ("env", json!({"API_KEY":"private"})),
            ("shell", json!(true)),
        ] {
            let mut server = plain.clone();
            server[key] = value;
            assert!(matches!(check(server).kind, Kind::Restricted(_)));
        }
        fs::hard_link(&exe, home.join("alias")).unwrap();
        assert!(matches!(check(plain).kind, Kind::Restricted(_)));
    }
}
