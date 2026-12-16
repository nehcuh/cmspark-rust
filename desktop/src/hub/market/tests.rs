use super::*;
use crate::hub::Kind;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use serde_json::json;

#[test]
fn source_validation_keeps_secrets_and_opaque_locations_out_of_search() {
    assert_eq!(
        source(true, "https://github.com/anthropics/skills/").unwrap(),
        EXAMPLE
    );
    assert_eq!(source(true, "https://skills.sh").unwrap(), SKILLS);
    assert_eq!(source(false, REGISTRY).unwrap(), REGISTRY);
    for bad in [
        "https://site.local/v0.1/servers",
        "https://example.org/a/../v0.1/servers",
        "https://127.0.0.1/v0.1/servers",
        "https://user@example.org/v0.1/servers",
        "https://public.example.org:8000/v0.1/servers",
        "https://example.org/secret?token=/v0.1/servers",
        "https://github.com/../skills",
        "..",
        "org/repo/..",
        "org/.git",
        "org/ghp_00000000000000000000",
    ] {
        assert!(source(false, bad).is_err(), "{bad}");
        assert!(source(true, bad).is_err(), "{bad}");
    }
    let stop = AtomicBool::new(true);
    for invalid in [
        "https://mcp.so/server/listing",
        "https://service.test/mcp?key=12",
        "https://api.local/mcp",
        "http://127.0.0.1:8010/",
        "Bearer abcd",
        "sk-12345678",
    ] {
        let Err(e) = search(false, REGISTRY, invalid, &stop) else {
            panic!()
        };
        assert!(!e.contains("取消"));
    }
    assert!(matches!(search(true,EXAMPLE,"",&stop),Err(e) if e.contains("取消")));
}

#[test]
fn registry_only_returns_compatible_current_destinations_without_auth_or_execution() {
    let row = json!({
        "server":{"name":"io.github.sample/demo","description":"Example",
            "remotes":[{"type":"streamable-http","url":"https://service.example.org/mcp"}]},
        "_meta":{"io.modelcontextprotocol.registry/official":{"status":"active","isLatest":true}}
    });
    let mut values = vec![row.clone(), row.clone()];
    for (index, change) in [
        ("/server/remotes/0/type", json!("sse")),
        (
            "/_meta/io.modelcontextprotocol.registry~1official/status",
            json!("deprecated"),
        ),
        (
            "/_meta/io.modelcontextprotocol.registry~1official/isLatest",
            json!(false),
        ),
        ("/server/name", json!("io.github.sample/demo\u{202e}bar")),
        ("/server/remotes/0/url", json!("https://10.1.2.3/mcp")),
        (
            "/server/remotes/0/url",
            json!("https://example.org/{apiKey}/mcp"),
        ),
        ("/server/remotes/0/url", json!("http://127.0.0.1:8001/")),
        (
            "/server/remotes/0/url",
            json!("https://example.org/path?token=test"),
        ),
        ("/_meta", json!(null)),
    ]
    .into_iter()
    .enumerate()
    {
        let (path, value) = change;
        let mut bad = row.clone();
        bad["server"]["remotes"][0]["url"] =
            json!(format!("https://service.example.org/mcp{index}"));
        *bad.pointer_mut(path).unwrap() = value;
        values.push(bad);
    }
    for (key, value) in [
        ("headers", json!([{"name":"Authorization"}])),
        ("variables", json!({"name":"input"})),
    ] {
        let mut bad = row.clone();
        bad["server"]["remotes"][0]["url"] = json!("https://vendor.example.org/mcp");
        bad["server"]["remotes"][0][key] = value;
        values.push(bad);
    }
    let offers = registry::parse(json!({"servers":values}).to_string().as_bytes(), None).unwrap();
    assert_eq!(offers.len(), 1);
    assert_eq!(
        offers[0].card(),
        (
            "io.github.sample/demo",
            "https://service.example.org/mcp",
            "Example"
        )
    );
    let (entry, _) = offers
        .into_iter()
        .next()
        .unwrap()
        .preview(&AtomicBool::new(false))
        .unwrap();
    assert!(matches!(
        entry.kind,
        Kind::Mcp(
            crate::execution::profile::Target::HttpsOrLoopback { .. },
            false
        )
    ));
    assert!(registry::parse(br#"{"servers":[],"servers":[]}"#, None).is_err());
}

const FILESYSTEM: &str = "@modelcontextprotocol/server-filesystem";

fn filesystem_row() -> serde_json::Value {
    json!({
        "server": {
            "name":"io.github.modelcontextprotocol/server-filesystem",
            "version":"2.4.3",
            "description":"Read, write, search and edit files, with access limited to allowed directories or client Roots",
            "packages":[{
                "registryType":"npm",
                "identifier":FILESYSTEM,
                "version":"2.4.3",
                "transport":{"type":"stdio"},
                "packageArguments":[{
                    "description":"A directory the server may read and write. Repeat for each directory to allow.",
                    "isRequired":true, "format":"filepath", "type":"positional",
                    "isRepeated":true, "valueHint":"allowed_directory"
                }]
            }]
        },
        "_meta":{"io.modelcontextprotocol.registry/official":{"status":"active","isLatest":true}}
    })
}

#[test]
fn scoped_npm_query_sends_only_the_slug_to_the_selected_registry() {
    assert_eq!(scoped_package(FILESYSTEM), Some("server-filesystem"));
    assert_eq!(
        keywords(false, FILESYSTEM).unwrap(),
        ("server-filesystem", Some(FILESYSTEM))
    );
    assert_eq!(
        keywords(false, "file search").unwrap(),
        ("file search", None)
    );
    assert!(keywords(true, FILESYSTEM).is_err());
    let stop = AtomicBool::new(true);
    for source in [REGISTRY, "https://example.org/v0.1/servers"] {
        assert!(matches!(search(false, source, FILESYSTEM, &stop), Err(e) if e.contains("取消")));
    }
    assert!(matches!(search(false, MCP_SO, FILESYSTEM, &stop), Err(e) if e.contains("mcp.so")));
    for invalid in [
        "@/pkg",
        "@scope/",
        "@scope//pkg",
        "@scope/.hidden",
        "@scope/../pkg",
        "@scope/name@latest",
        "@scope/--help",
        "@scope/pkg /Users/example/Work",
        "@scope/pkg?token=secret",
        "@scope/pkg\u{202e}hidden",
        "@scope/sk-12345678",
        "npx -y @scope/pkg",
        "npm install sample-mcp",
        "pnpm add sample-mcp",
        "bunx sample-mcp",
        "/Users",
        "name@example.org",
    ] {
        assert!(scoped_package(invalid).is_none(), "{invalid}");
        assert!(keywords(false, invalid).is_err(), "{invalid}");
    }
    assert!(keywords(false, &format!("@scope/{}", "a-b-".repeat(19))).is_err());
}

#[test]
fn exact_npm_results_exclude_similar_names_other_scopes_and_sibling_remotes() {
    let mut row = filesystem_row();
    let mut similar = row.clone();
    similar["server"]["packages"][0]["identifier"] = json!("@agent-infra/mcp-server-filesystem");
    let mut other = row.clone();
    other["server"]["packages"][0]["identifier"] = json!("@different/server-filesystem");
    row["server"]["remotes"] = json!([{"type":"streamable-http","url":"https://example.org/mcp"}]);
    let data = json!({"servers":[similar, other, row, row]}).to_string();
    let offers = registry::parse(data.as_bytes(), Some(FILESYSTEM)).unwrap();
    assert_eq!(offers.len(), 1);
    assert_eq!(
        offers[0].card(),
        (
            FILESYSTEM,
            "io.github.modelcontextprotocol/server-filesystem",
            row["server"]["description"].as_str().unwrap()
        )
    );
    assert!(matches!(&offers[0],Offer::Npm { version, .. } if version == "2.4.3"));
    assert!(offers[0].clone().preview(&AtomicBool::new(false)).is_err());
    assert_eq!(registry::parse(data.as_bytes(), None).unwrap().len(), 4);
}

#[test]
fn packages_are_inert_even_when_the_registry_supplies_a_launcher_or_private_arguments() {
    let mut row = filesystem_row();
    row["server"]["description"] = json!("npx do-not-run");
    let package = &mut row["server"]["packages"][0];
    package["runtimeHint"] = json!("/tmp/unsafe");
    package["runtimeArguments"] = json!([{"value":"--invoke"}]);
    package["environmentVariables"] = json!([{"name":"TOKEN","value":"do-not-display"}]);
    let data = json!({"servers":[row]}).to_string();
    let offers = registry::parse(data.as_bytes(), None).unwrap();
    assert_eq!(offers.len(), 1);
    assert_eq!(
        offers[0].card(),
        (
            FILESYSTEM,
            "io.github.modelcontextprotocol/server-filesystem",
            ""
        )
    );
    assert!(offers[0].clone().preview(&AtomicBool::new(false)).is_err());
}

#[test]
fn unrecognized_packages_do_not_discard_other_packages_or_web_services() {
    let row = filesystem_row();
    let mut web = row.clone();
    web["server"]["packages"] = json!({"schema":"other"});
    web["server"]["remotes"] = json!([{"type":"streamable-http","url":"https://example.org/mcp"}]);
    let mut local = row.clone();
    local["server"]["packages"] = json!([
        null, {"registryType":"oci","transport":"other"},
        {"registryType":"npm","identifier":"sample-mcp","version":"1.2.3-beta.1","transport":{"type":"stdio"}}
    ]);
    let mut rows = vec![web, local];
    for (key, value) in [
        ("/server/packages/0/registryType", json!("pypi")),
        ("/server/packages/0/transport/type", json!("sse")),
        ("/server/packages/0/version", json!("latest --shell")),
        ("/server/packages/0/identifier", json!("@scope/file\ncmd")),
        ("/server/name", json!("org/bad\u{202e}name")),
        (
            "/_meta/io.modelcontextprotocol.registry~1official/status",
            json!("deprecated"),
        ),
        (
            "/_meta/io.modelcontextprotocol.registry~1official/isLatest",
            json!(false),
        ),
    ] {
        let mut bad = row.clone();
        *bad.pointer_mut(key).unwrap() = value;
        rows.push(bad);
    }
    let data = json!({"servers":rows}).to_string();
    let offers = registry::parse(data.as_bytes(), None).unwrap();
    assert_eq!(offers.len(), 2);
    assert!(matches!(&offers[0], Offer::Service { .. }));
    assert_eq!(offers[1].card().0, "sample-mcp");
}

#[test]
fn index_results_are_names_only_and_git_tree_excludes_scripts_links_and_unbounded_blobs() {
    let hit = json!({"source":"org/repo","skillId":"report","url":"https://ignored.example.org"});
    let hits = json!({"skills":[hit,hit,{"source":"other/repo/..","skillId":"bad"},{"source":"org/repo","skillId":".."}]});
    let rows = repository::parse_hits(hits.to_string().as_bytes()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].card(), ("report", "org/repo", ""));
    let file = json!({"mode":"100644","path":"docs/report/SKILL.md","size":300,"type":"blob","sha":"a".repeat(40)});
    let mut nodes = vec![file.clone()];
    for (field, value) in [
        ("mode", json!("120000")),
        ("mode", json!("100755")),
        ("size", json!(32769)),
        ("path", json!("../SKILL.md")),
        ("path", json!(".hidden/report/SKILL.md")),
        ("sha", json!("../ref")),
        ("type", json!("commit")),
        ("path", json!("run.sh")),
    ] {
        let mut bad = file.clone();
        bad[field] = value;
        nodes.push(bad);
    }
    let data = json!({"truncated":false,"tree":nodes});
    let entries = repository::parse_tree("org/repo", data.to_string().as_bytes()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "report");
    assert!(repository::parse_tree("org/repo", br#"{"truncated":true,"tree":[]}"#).is_err());
}

#[test]
fn git_skill_preview_pins_the_reviewed_text_and_reuses_the_local_skill_policy() {
    fn git(text: &str) -> (String, serde_json::Value) {
        let sha = hex::encode(digest(
            &SHA1_FOR_LEGACY_USE_ONLY,
            format!("blob {}\0{text}", text.len()).as_bytes(),
        ));
        let blob = json!({"sha":sha,"encoding":"base64","content":STANDARD.encode(text)});
        (sha, blob)
    }
    let text = "---\nname: report\ndescription: Weekly report\n---\nReview weekly metrics";
    let (sha, mut blob) = git(text);
    let entry = repository::parse_blob(&sha, blob.to_string().as_bytes()).unwrap();
    assert!(matches!(entry.kind,Kind::Skill(ref body) if body==text));
    assert!(repository::parse_blob(&"a".repeat(40), blob.to_string().as_bytes()).is_err());
    blob["content"] = json!(STANDARD.encode(text.replace("metrics", "data")));
    assert!(repository::parse_blob(&sha, blob.to_string().as_bytes()).is_err());
    for bad in [
        "\n\x60\x60\x60bash\necho test\n\x60\x60\x60",
        "\n![load](https://example.org/file)",
        "\nBearer credential",
    ] {
        let (sha, blob) = git(&format!("{text}{bad}"));
        assert!(repository::parse_blob(&sha, blob.to_string().as_bytes()).is_err());
    }
}

#[test]
fn mcp_so_paste_is_local_and_rejects_credentials_commands_and_ambiguous_configuration() {
    let stop = AtomicBool::new(true);
    assert_eq!(source(false, "https://mcp.so").unwrap(), MCP_SO);
    let offer = search(
        false,
        MCP_SO,
        r#"{"mcpServers":{"Example":{"type":"http","url":"https://demo.example.org/api/mcp"}}}"#,
        &stop,
    )
    .unwrap()
    .remove(0);
    let (entry, origin) = offer.preview(&stop).unwrap();
    assert_eq!(entry.name, "Example");
    assert_eq!(origin, "demo.example.org");
    for input in [
        r#"{"mcpServers":{"n":{"url":"https://test.org","type":"sse"}}}"#,
        r#"{"mcpServers":{"n":{"url":"https://test.org","headers":{"Authorization":"value"}}}}"#,
        r#"{"mcpServers":{"n":{"url":"https://test.org","url":"https://another.org"}}}"#,
        r#"{"mcpServers":{"n":{"url":"https://test.org"},"n":{"url":"https://another.org"}}}"#,
        r#"{"mcpServers":{"n":{"url":"http://127.0.0.1:80"}}}"#,
        r#"{"mcpServers":{"n":{"command":"cmd","args":[]}}}"#,
        r#"{"mcpServers":{"n":{"url":"https://test.org"}},"extra":"field"}"#,
    ] {
        assert!(search(false, MCP_SO, input, &stop).is_err());
    }
}

#[test]
fn incompatible_and_oversized_search_responses_never_reach_the_catalog() {
    use crate::transport::{TlsTarget, fixture};
    use std::io::{BufRead, BufReader, Write};

    for (status, media, limit, accepted) in [
        ("200 OK", "application/json; charset=utf-8", 16, true),
        ("200 OK", "application/json", 4, false),
        ("200 OK", "text/plain", 16, false),
        ("301 Moved Permanently", "application/json", 16, false),
        ("403 Forbidden", "application/json", 16, false),
    ] {
        let (peer, server) = fixture::tls("registry.modelcontextprotocol.io", move |mut socket| {
            let mut req = String::new();
            let mut reader = BufReader::new(&mut socket);
            while !req.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut req).unwrap(), 0);
            }
            assert!(req.starts_with("GET /v0.1/servers?search=name HTTP/1.1\r\n"));
            let req = req.to_ascii_lowercase();
            assert!(req.contains("host: registry.modelcontextprotocol.io\r\n"));
            for header in ["cookie", "authorization", "api-key", "bearer "] {
                assert!(!req.contains(header));
            }
            let data = r#"{"servers":[]}"#;
            write!(socket,"HTTP/1.1 {status}\r\nContent-Type: {media}\r\nLocation: https://ignored.example.org/\r\nContent-Length: {}\r\n\r\n{data}",data.len()).unwrap();
            socket.flush().unwrap();
        });
        let mut target = TlsTarget::new("registry.modelcontextprotocol.io".into(), 443);
        target.fixture = Some(peer);
        let result = catalog::download(
            target,
            "/v0.1/servers?search=name",
            limit,
            false,
            &AtomicBool::new(false),
        );
        server.join().unwrap();
        assert_eq!(result.is_ok(), accepted, "{status} {media}");
    }
}
