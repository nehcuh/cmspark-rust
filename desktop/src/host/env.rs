//! ADR-019. No process-wide environment changes or value-returning RPCs.
//! A single writer performs IO off the UI thread. All responses are derived
//! from a dedicated public projection, including concurrent panel refreshes.
use gpui_kit::AppContext;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
type Permit = Arc<Mutex<bool>>;
const DENIED: &str = "DESKTOP_APPROVAL_REQUIRED";
use super::{Context, Value, Workspace, json, wire::key};
use ring::{
    aead,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
};
use zeroize::{Zeroize, Zeroizing};

const DATA: &str = "environment-v1";
const IO: &str = "IO_ERROR";
const BAD: &str = "INVALID_PAYLOAD";
const LIMIT: u64 = 7 * 1024 * 1024;
type Checked<T> = std::result::Result<T, &'static str>;

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Variables {
    updated_at: Option<String>,
    vars: BTreeMap<String, String>,
}
impl Drop for Variables {
    fn drop(&mut self) {
        for v in self.vars.values_mut() {
            v.zeroize();
        }
    }
}

fn validate(name: &str) -> Checked<()> {
    if name.len() > 256
        || !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err("INVALID_KEY");
    }
    let upper = name.to_ascii_uppercase();
    if ["CMSPARK_", "DYLD_", "BASH_FUNC_", "LD_"]
        .iter()
        .any(|prefix| upper.starts_with(prefix))
        || matches!(
            upper.as_str(),
            "PATH"
                | "HOME"
                | "USER"
                | "LOGNAME"
                | "SHELL"
                | "TMPDIR"
                | "TEMP"
                | "TMP"
                | "NODE_OPTIONS"
                | "NODE_PATH"
                | "ELECTRON_RUN_AS_NODE"
                | "NODE_ENV"
                | "OPENSSL_CONF"
                | "PYTHONHOME"
                | "PYTHONPATH"
                | "PYTHONSTARTUP"
                | "PYTHONINSPECT"
                | "BASH_ENV"
                | "ENV"
                | "APPDATA"
                | "LOCALAPPDATA"
                | "USERPROFILE"
                | "PROGRAMDATA"
                | "PROGRAMFILES"
                | "SYSTEMROOT"
                | "WINDIR"
                | "NVM_DIR"
                | "WAYLAND_DISPLAY"
                | "DEEPSEEK_API_KEY"
                | "OPENAI_API_KEY"
                | "ANTHROPIC_API_KEY"
                | "GEMINI_API_KEY"
                | "GOOGLE_API_KEY"
                | "ALL_PROXY"
                | "HTTPS_PROXY"
                | "HTTP_PROXY"
                | "NO_PROXY"
                | "SSL_CERT_FILE"
                | "SSL_CERT_DIR"
                | "CURL_CA_BUNDLE"
                | "REQUESTS_CA_BUNDLE"
                | "NODE_EXTRA_CA_CERTS"
                | "__PROTO__"
                | "CONSTRUCTOR"
                | "PROTOTYPE"
        )
    {
        return Err("RESERVED_KEY");
    }
    Ok(())
}

enum Op {
    List,
    Patch(BTreeMap<String, Zeroizing<String>>),
    Delete(Vec<String>),
}
fn parse(m: &mut Value) -> Checked<Op> {
    match m["type"].as_str() {
        Some("user_env.list") => Ok(Op::List),
        Some("user_env.set") => {
            let object = m["vars"].as_object_mut().ok_or(BAD)?;
            if object.len() > 64 {
                return Err("TOO_MANY_KEYS");
            }
            let mut patch = BTreeMap::new();
            for (name, value) in object {
                let Value::String(secret) = value else {
                    return Err(BAD);
                };
                let secret = Zeroizing::new(std::mem::take(secret));
                validate(name)?;
                if secret.contains('\0') {
                    return Err(BAD);
                }
                if secret.encode_utf16().count() > 16384 {
                    return Err("VALUE_TOO_LONG");
                }
                if *secret != "***" {
                    patch.insert(name.clone(), secret);
                }
            }
            Ok(Op::Patch(patch))
        }
        Some("user_env.delete") => {
            let raw = m["keys"]
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= 64)
                .ok_or(BAD)?;
            let keys = raw
                .iter()
                .map(|v| {
                    let s = v.as_str().ok_or(BAD)?;
                    validate(s)?;
                    Ok(s.to_owned())
                })
                .collect::<Checked<_>>()?;
            Ok(Op::Delete(keys))
        }
        _ => Err(BAD),
    }
}

// Keychain identity is bound to the native data directory, separate from
// program credentials. Tests and snapshots never touch any real Keychain.
#[cfg(all(target_os = "macos", not(any(test, feature = "snapshot"))))]
fn master(dir: &Path, create: bool) -> Checked<Zeroizing<Vec<u8>>> {
    use ring::digest::{SHA256, digest};
    use security_framework::passwords::{get_generic_password, set_generic_password};
    const SERVICE: &str = "com.cmspark.native.environment.v1";
    let account = hex::encode(digest(&SHA256, dir.as_os_str().as_encoded_bytes()));
    match get_generic_password(SERVICE, &account) {
        Ok(bytes) => Ok(Zeroizing::new(bytes)),
        Err(e) if create && e.code() == -25300 => {
            let bytes = fresh::<32>()?;
            set_generic_password(SERVICE, &account, bytes.as_ref()).map_err(|_| IO)?;
            Ok(Zeroizing::new(bytes.to_vec()))
        }
        _ => Err(IO),
    }
}
#[cfg(all(target_os = "linux", not(any(test, feature = "snapshot"))))]
fn master(dir: &Path, create: bool) -> Checked<Zeroizing<Vec<u8>>> {
    let account = hex::encode(ring::digest::digest(
        &ring::digest::SHA256,
        dir.as_os_str().as_encoded_bytes(),
    ));
    async_io::block_on(async {
        let service = oo7::Keyring::new().await.map_err(|_| IO)?;
        let attributes = [
            ("application", "com.cmspark.native.environment.v1"),
            ("directory", account.as_str()),
        ];
        let items = service.search_items(&attributes).await.map_err(|_| IO)?;
        match items.as_slice() {
            [item] => Ok(Zeroizing::new(
                item.secret().await.map_err(|_| IO)?.as_bytes().to_vec(),
            )),
            [] if create => {
                let secret = fresh::<32>()?;
                service
                    .create_item(
                        "CMspark Native",
                        &attributes,
                        oo7::Secret::blob(secret.as_slice()),
                        false,
                    )
                    .await
                    .map_err(|_| IO)?;
                Ok(Zeroizing::new(secret.to_vec()))
            }
            _ => Err(IO),
        }
    })
}
#[cfg(any(windows, test, feature = "snapshot"))]
fn master(dir: &Path, create: bool) -> Checked<Zeroizing<Vec<u8>>> {
    // In production this branch is Windows-only. wire::key wraps
    // both the master key and the file in current-user DPAPI.
    const KEY: &str = "environment-key-v1";
    if let Some(bytes) = key::read_named(dir, KEY).map_err(|_| IO)? {
        return Ok(bytes);
    }
    if !create {
        return Err(IO);
    }
    let secret = Zeroizing::new(fresh::<32>()?.to_vec());
    key::save_named(dir, KEY, secret.clone(), false).map_err(|_| IO)?;
    Ok(secret)
}
fn fresh<const N: usize>() -> Checked<Zeroizing<[u8; N]>> {
    let mut bytes = Zeroizing::new([0u8; N]);
    SystemRandom::new().fill(bytes.as_mut()).map_err(|_| IO)?;
    Ok(bytes)
}
fn cipher(dir: &Path, create: bool) -> Checked<aead::LessSafeKey> {
    let bytes = master(dir, create)?;
    aead::UnboundKey::new(&aead::AES_256_GCM, &bytes)
        .map(aead::LessSafeKey::new)
        .map_err(|_| IO)
}
fn read(dir: &Path) -> Checked<Variables> {
    let Some(mut file) = key::read_limited(dir, DATA, LIMIT).map_err(|_| IO)? else {
        return Ok(Variables::default());
    };
    let (prefix, body) = file.split_at_mut_checked(12).ok_or(IO)?;
    let nonce = aead::Nonce::try_assume_unique_for_key(prefix).map_err(|_| IO)?;
    let raw = cipher(dir, false)?
        .open_in_place(nonce, aead::Aad::from(DATA), body)
        .map_err(|_| IO)?;
    serde_json::from_slice(raw).map_err(|_| IO)
}
fn persist(dir: &Path, state: &Variables, permit: &Permit) -> Checked<()> {
    let nonce = fresh::<12>()?;
    let mut body = Zeroizing::new(serde_json::to_vec(state).map_err(|_| IO)?);
    if body.len() + 4096 > LIMIT as usize {
        return Err("VALUE_TOO_LONG");
    }
    cipher(dir, true)?
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(*nonce),
            aead::Aad::from(DATA),
            &mut *body,
        )
        .map_err(|_| IO)?;
    let mut buf = Zeroizing::new(nonce.to_vec());
    buf.extend_from_slice(&body);
    // Keychain work may have blocked while pairing was revoked. Serialize
    // only the final commit against withdrawal, never an OS key prompt.
    let guard = permit.lock().map_err(|_| IO)?;
    if !*guard {
        return Err(DENIED);
    }
    key::save_named(dir, DATA, buf, true).map_err(|_| IO)
}

#[cfg(target_os = "macos")]
pub(crate) fn for_profile(
    dir: &Path,
    name: &str,
) -> std::result::Result<Zeroizing<String>, String> {
    validate(name).map_err(|_| "变量名无效或已保留。")?;
    let mut vars = read(dir).map_err(|_| "无法解锁本机变量。")?;
    vars.vars
        .remove(name)
        .map(Zeroizing::new)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| "本机没有同名且非空的变量。".into())
}

#[cfg(test)]
fn run(dir: &Path, op: Op) -> Checked<Value> {
    run_permitted(dir, op, &Arc::new(Mutex::new(true)))
}
fn run_permitted(dir: &Path, op: Op, permit: &Permit) -> Checked<Value> {
    let mut state = read(dir)?;
    let list = matches!(op, Op::List);
    let mut changed = false;
    match op {
        Op::List => {}
        Op::Delete(keys) => {
            for k in keys {
                if let Some(mut old) = state.vars.remove(&k) {
                    old.zeroize();
                    changed = true;
                }
            }
        }
        Op::Patch(patch) => {
            for (k, mut v) in patch {
                if let Some(mut old) = state.vars.insert(k, std::mem::take(&mut *v)) {
                    old.zeroize();
                }
                changed = true;
            }
        }
    }
    if state.vars.len() > 64 {
        return Err("TOO_MANY_KEYS");
    }
    if changed {
        state.updated_at = Some(chrono::Utc::now().to_rfc3339());
        persist(dir, &state, permit)?;
    }
    let keys: Vec<_> = state
        .vars
        .keys()
        .map(|name| json!({"name":name,"masked":"***"}))
        .collect();
    Ok(
        json!({"type":if list{"user_env.list"}else{"user_env.updated"},"scope":if cfg!(target_os="macos"){"profile_copy"}else{"storage_only"},"count":keys.len(),"keys":keys,"updated_at":state.updated_at}),
    )
}
fn failure(e: &str) -> Value {
    json!({"type":"error","family":"user_env","error":e,"error_code":e})
}

#[derive(Default)]
pub(crate) struct Queue {
    running: bool,
    grant: Option<(u64, Instant, Permit)>,
    epoch: u64,
    pending: VecDeque<(u64, Value, Op)>,
}
impl Queue {
    pub(crate) fn busy(&self) -> bool {
        self.running || !self.pending.is_empty()
    }
    pub(crate) fn enabled(&self, peer: u64) -> bool {
        self.grant
            .as_ref()
            .is_some_and(|(p, t, _)| *p == peer && t.elapsed() < Duration::from_secs(300))
    }
    pub(super) fn revoke(&mut self, only: Option<u64>) {
        self.pending
            .retain(|(p, _, _)| only.is_some_and(|peer| *p != peer));
        if only.is_none() {
            self.epoch = self.epoch.wrapping_add(1);
        }
        if let Some((_, _, permission)) = self
            .grant
            .take_if(|(p, _, _)| only.is_none_or(|peer| peer == *p))
            && let Ok(mut v) = permission.lock()
        {
            *v = false;
        }
    }
    fn permit(&self, peer: u64) -> Option<Permit> {
        self.grant
            .as_ref()
            .filter(|_| self.enabled(peer))
            .map(|(_, _, p)| p.clone())
    }
}
impl Workspace {
    pub(crate) fn toggle_variable_edits(&mut self) {
        if self.host.peers.len() != 1 {
            self.host.env.revoke(None);
            self.host.status = "请只保留一个已配对客户端，再开启变量编辑。".into();
            return;
        }
        let Some(&p) = self.host.peers.iter().next() else {
            return;
        };
        let enable = !self.host.env.enabled(p);
        self.host.env.revoke(None);
        if enable {
            self.host.env.grant = Some((p, Instant::now(), Arc::new(Mutex::new(true))));
        }
        self.host.status = if enable {
            "已允许当前连接编辑本机变量，五分钟后自动关闭。"
        } else {
            "已关闭变量编辑。"
        }
        .into();
    }
    pub(super) fn handle_env(&mut self, peer: u64, m: &mut Value, cx: &mut Context<Self>) {
        if self.studio.quitting || self.host.env.pending.len() >= 8 {
            return self.host.response(peer, m, failure(IO));
        }
        if m["type"] != "user_env.list"
            && (!self.host.env.enabled(peer) || m["user_gesture"] != true)
        {
            return self.host.response(peer, m, failure(DENIED));
        }
        match parse(m) {
            Err(e) => self.host.response(peer, m, failure(e)),
            Ok(op) => {
                let id = m["id"].as_str().filter(|s| s.len() <= 256);
                self.host
                    .env
                    .pending
                    .push_back((peer, json!({"id":id}), op));
                self.pump_env(cx);
            }
        }
    }
    fn pump_env(&mut self, cx: &mut Context<Self>) {
        if self.host.env.running {
            return;
        }
        while let Some((peer, id, op)) = self.host.env.pending.pop_front() {
            if !self.host.active(peer) {
                continue;
            }
            let Some(dir) = self
                .local
                .as_ref()
                .and_then(|db| db.directory().ok())
                .map(Path::to_owned)
            else {
                self.host.response(peer, &id, failure(IO));
                continue;
            };
            let permit = if matches!(op, Op::List) {
                Arc::new(Mutex::new(false))
            } else if let Some(p) = self.host.env.permit(peer) {
                p
            } else {
                self.host.response(peer, &id, failure(DENIED));
                continue;
            };
            let epoch = self.host.env.epoch;
            self.host.env.running = true;
            let task = cx.background_spawn(async move {
                run_permitted(&dir, op, &permit).unwrap_or_else(failure)
            });
            cx.spawn(async move |this, cx| {
                let reply = task.await;
                let _ = this.update(cx, |s, cx| {
                    s.host.env.running = false;
                    if epoch != s.host.env.epoch || !s.host.active(peer) {
                        s.pump_env(cx);
                        return;
                    }
                    if reply["type"] == "user_env.updated" {
                        for &other in &s.host.peers {
                            if other != peer {
                                s.host.send(other, reply.clone());
                            }
                        }
                    }
                    if s.host.active(peer) {
                        s.host.response(peer, &id, reply);
                    }
                    s.pump_env(cx);
                });
            })
            .detach();
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::private_test_dir;
    fn patch(dir: &Path, vars: Value) -> Checked<Value> {
        run(dir, parse(&mut json!({"type":"user_env.set","vars":vars}))?)
    }
    #[test]
    fn sealed_snapshot_no_op_and_rejected_batch_leave_original_value() {
        let dir = private_test_dir();
        let dir = dir.path();
        let empty = run(dir, Op::List).unwrap();
        assert_eq!(empty["count"], 0);
        let secret = "one-synthetic-secret";
        let set = patch(dir, json!({"TOKEN":secret,"BLANK":""})).unwrap();
        let disk = std::fs::read(dir.join(DATA)).unwrap();
        assert!(!disk.windows(secret.len()).any(|w| w == secret.as_bytes()));
        assert_eq!(set["keys"][0], json!({"name":"BLANK","masked":"***"}));
        assert!(!set.to_string().contains(secret));
        assert_eq!(
            set,
            patch(dir, json!({"TOKEN":"***","OTHER":"***"})).unwrap()
        );
        for key in [
            "__proto__",
            "cmSpark_bad",
            "Path",
            "dYLd_TEST",
            "Bash_Func_ab",
            "DEEPSEEK_API_KEY",
        ] {
            assert_eq!(
                patch(dir, json!({"TOKEN":"changed",key:"bad"})),
                Err("RESERVED_KEY")
            );
        }
        assert_eq!(patch(dir, json!({"2abc":false})), Err(BAD));
        assert_eq!(patch(dir, json!({"2abc":"x"})), Err("INVALID_KEY"));
        assert_eq!(
            patch(dir, json!({"TOKEN":"😀".repeat(8193)})),
            Err("VALUE_TOO_LONG")
        );
        assert_eq!(patch(dir, json!({"TOKEN":"\0"})), Err(BAD));
        let extra: serde_json::Map<_, _> =
            (0..63).map(|n| (format!("K{n}"), json!("ok"))).collect();
        assert_eq!(patch(dir, Value::Object(extra)), Err("TOO_MANY_KEYS"));
        assert_eq!(std::fs::read(dir.join(DATA)).unwrap(), disk);
        assert_eq!(read(dir).unwrap().vars["TOKEN"], secret);
        #[cfg(target_os = "macos")]
        {
            assert_eq!(*for_profile(dir, "TOKEN").unwrap(), secret);
            assert!(for_profile(dir, "BLANK").is_err());
        }
        let removed = run(dir, Op::Delete(vec!["TOKEN".into()])).unwrap();
        assert_eq!(removed["count"], 1);
        assert!(!read(dir).unwrap().vars.contains_key("TOKEN"));
    }
    #[test]
    fn damaged_vault_or_lost_key_cannot_reset_secrets() {
        let root = private_test_dir();
        let dir = root.path();
        patch(dir, json!({"TOKEN":"original"})).unwrap();
        let before = std::fs::read(dir.join(DATA)).unwrap();
        let mut changed = before.clone();
        changed[10] ^= 1;
        std::fs::write(dir.join(DATA), &changed).unwrap();
        assert_eq!(patch(dir, json!({"TOKEN":"change"})), Err(IO));
        assert_eq!(std::fs::read(dir.join(DATA)).unwrap(), changed);
        std::fs::write(dir.join(DATA), &before).unwrap();
        std::fs::remove_file(dir.join("environment-key-v1")).unwrap();
        assert_eq!(run(dir, Op::List), Err(IO));
        assert_eq!(patch(dir, json!({"TOKEN":"x"})), Err(IO));
        assert_eq!(std::fs::read(dir.join(DATA)).unwrap(), before);
    }
    #[test]
    fn revoked_writer_cannot_commit_or_replace_an_existing_value() {
        let root = private_test_dir();
        let dir = root.path();
        patch(dir, json!({"TOKEN":"before"})).unwrap();
        let mut queue = Queue {
            grant: Some((4, Instant::now(), Arc::new(Mutex::new(true)))),
            ..Default::default()
        };
        let permit = queue.permit(4).unwrap();
        assert!(queue.permit(5).is_none());
        queue.revoke(Some(4));
        assert_eq!(
            run_permitted(dir, Op::Delete(vec!["TOKEN".into()]), &permit),
            Err(DENIED)
        );
        assert_eq!(read(dir).unwrap().vars["TOKEN"], "before");
    }
    #[test]
    fn large_secrets_use_a_separate_bounded_reader() {
        let root = private_test_dir();
        let dir = root.path();
        let set = patch(dir, json!({"TOKEN":"a".repeat(16_384)})).unwrap();
        assert_eq!(set["count"], 1);
        assert!(key::read_named(dir, DATA).is_err());
        assert_eq!(read(dir).unwrap().vars["TOKEN"].len(), 16384);
    }
}
