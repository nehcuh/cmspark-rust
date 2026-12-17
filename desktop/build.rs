//! Build the native catalog from the checked-in pack manifests.
//! YAML is a compile-time input. Runtime never discovers or executes pack files.
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn read(path: &Path) -> String {
    assert!(path.symlink_metadata().unwrap().is_file());
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // GPUI loads icon group 1. Explorer and the setup wizard use this
        // same binary, including when no Start menu shortcut exists yet.
        println!("cargo:rerun-if-changed=cmspark.rc");
        println!("cargo:rerun-if-changed=assets/cmspark.ico");
        embed_resource::compile("cmspark.rc", embed_resource::NONE)
            .manifest_required()
            .expect("compile the CMspark Windows icon");
    }
    let root = Path::new("assets/packs");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut catalog = Vec::new();
    let mut dirs = fs::read_dir(root)
        .expect("missing built-in pack sources")
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect::<Vec<_>>();
    dirs.sort();
    for dir in dirs {
        assert!(dir.symlink_metadata().unwrap().is_dir());
        let id = dir.file_name().unwrap().to_str().unwrap();
        let mut pack: Value = serde_yaml_ng::from_str(&read(&dir.join("pack.yaml")))
            .unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(pack["schema_version"], 1);
        assert_eq!(pack["id"], id);
        assert!(pack["name"].is_string() && pack["system_prompt_append"].is_string());
        // The native runtime accepts passive, installed L0/L1 documents.
        // Higher capability packs stay listed, with an explicit reason.
        let blocked = !matches!(pack["min_capability"].as_str(), Some("L0" | "L1"))
            || ["requires_modules", "mcp_servers"]
                .iter()
                .any(|k| pack[k].as_array().is_none_or(|xs| !xs.is_empty()))
            || pack["workspace"]["type"]
                .as_str()
                .is_some_and(|t| t != "none")
            || pack["trust"].is_object()
            || pack["board_mode"] == true;
        if blocked {
            pack["apply_blocked"] = json!("此模板需要尚未接入的模块或权限。");
        }
        let mut docs = Vec::new();
        for bucket in ["skills", "knowledge"] {
            for src in pack[bucket].as_array().into_iter().flatten() {
                let name = src
                    .as_str()
                    .unwrap()
                    .strip_prefix(&format!("./{bucket}/"))
                    .unwrap();
                assert!(name.ends_with(".md") && !name.contains(['/', '\\', ':']));
                let folder = dir.join(bucket);
                assert!(folder.symlink_metadata().unwrap().is_dir());
                let body = read(&folder.join(name));
                if !blocked {
                    docs.push(json!({"kind":bucket,"title":name,"body":body}));
                }
            }
        }
        if blocked {
            pack["system_prompt_append"] = json!("");
        }
        pack["materials"] = json!(docs);
        pack["origin"] = json!("builtin");
        pack["editable"] = json!(false);
        if pack["kind"].is_null() {
            pack["kind"] = json!("mission");
        }
        for k in ["suitable_for", "unsuitable_for", "tools_summary_zh"] {
            pack[k] = pack["ui"][k].clone();
        }
        catalog.push(pack);
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(
        out.join("builtin-packs.json"),
        serde_json::to_vec(&catalog).unwrap(),
    )
    .unwrap();
}
