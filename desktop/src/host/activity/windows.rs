//! Session-local fixed windows. The system picker, local confirmation and
//! content filter belong to one paired client. There is no persisted grant.
use super::*;
use crate::meeting::snapshot::{self, Bound};
use gpui_kit::{PromptButton, PromptLevel};
use host_activity::scope::Scope;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime};

const CLOSED: &str = "采集未开启或连接已变化，请重新核对范围。";
const INVALID: &str = "请先在设置中校准并保存聊天范围，然后选择窗口。";
const LIFETIME: Duration = Duration::from_secs(30 * 60);

struct Binding {
    key: String,
    app: String,
    label: String,
    identity: (i32, u32),
    paused: bool,
    window: Arc<std::sync::Mutex<Bound>>,
    status: Value,
}
struct Job {
    flag: Arc<AtomicBool>,
    id: String,
    scan: bool,
    deadline: Instant,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::Release);
    }
}
#[derive(Default)]
pub(in crate::host) struct Session {
    owner: Option<u64>,
    scopes: Vec<Scope>,
    bindings: Vec<Binding>,
    enabled: Option<(Instant, SystemTime)>,
    next: Option<Instant>,
    cursor: usize,
    job: Option<Job>,
    checked: Option<String>,
    saved: Option<String>,
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
fn fail(id: &str, reason: &str) -> Value {
    json!({"type":"activity.result","id":id,"ok":false,"error_code":"WINDOW_UNAVAILABLE","error":reason})
}
fn only(m: &Value, names: &[&str]) -> bool {
    m.as_object().is_some_and(|o| {
        o.keys()
            .all(|k| matches!(k.as_str(), "type" | "id") || names.contains(&k.as_str()))
    })
}
fn sanitized(m: &Value) -> Result<(Value, Option<Vec<Scope>>)> {
    let patch = &m["patch"];
    if patch.get("chat_scopes").is_none() {
        if let Some(apps) = patch.get("allowed_apps") {
            if apps != &json!([]) {
                return Err(INVALID.into());
            }
            return Ok((m.clone(), Some(Vec::new())));
        }
        return Ok((m.clone(), None));
    }
    let scopes = Scope::parse(&patch["chat_scopes"])?;
    if patch["allowed_apps"] != json!(scopes.iter().map(|s| &s.app_id).collect::<Vec<_>>()) {
        return Err(INVALID.into());
    }
    let mut safe = m.clone();
    safe["patch"]
        .as_object_mut()
        .ok_or(INVALID)?
        .remove("chat_scopes");
    safe["patch"]["allowed_apps"] = json!([]);
    Ok((safe, Some(scopes)))
}
impl Session {
    fn start(&mut self) {
        self.enabled = Some((Instant::now(), SystemTime::now()));
        self.next = Some(Instant::now());
    }
    fn running(&self) -> bool {
        self.enabled.is_some_and(|(a, b)| {
            a.elapsed() < LIFETIME && b.elapsed().is_ok_and(|elapsed| elapsed < LIFETIME)
        })
    }
    fn begin(&mut self, peer: u64, id: &str, scan: bool) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.owner = Some(peer);
        self.job = Some(Job {
            flag: flag.clone(),
            id: id.into(),
            scan,
            deadline: Instant::now() + Duration::from_secs(if scan { 60 } else { 90 }),
        });
        flag
    }
    fn finish(&mut self, peer: u64, flag: &Arc<AtomicBool>) -> bool {
        if self.owner != Some(peer) {
            return false;
        }
        let Some(job) = self.job.take_if(|j| Arc::ptr_eq(&j.flag, flag)) else {
            return false;
        };
        !flag.load(Ordering::Acquire) && Instant::now() < job.deadline
    }
    fn pause(&mut self) -> Option<String> {
        self.enabled = None;
        self.next = None;
        self.job
            .take()
            .map(|j| j.id.clone())
            .filter(|s| !s.is_empty())
    }
    pub(in crate::host) fn dropped(&mut self, peer: u64) {
        if self.owner == Some(peer) {
            *self = Self::default();
        }
    }
    fn ready(&self) -> bool {
        self.bindings.iter().any(|b| !b.paused)
    }
    fn confirmation(&self) -> Result<String> {
        if !self.ready() {
            return Err(INVALID.into());
        }
        let mut lines = vec![];
        for b in self.bindings.iter().filter(|b| !b.paused) {
            let scope = self
                .scopes
                .iter()
                .find(|s| s.app_id == b.app)
                .ok_or(INVALID)?;
            lines.push(format!("{} ({})\n{}", b.label, b.app, scope.description()));
        }
        let list = lines.join("\n\n");
        if list.chars().count() > 1050 {
            return Err("本次范围过多，无法在确认框中完整显示。请减少窗口或标题。".into());
        }
        Ok(format!(
            "仅在所选应用位于前台时检查固定窗口。标题匹配才在本机保存内容框与 OCR 文字，配对侧栏可查看。切换应用、标题识别失败或布局变化会跳过。可在桌面随时停止。\n\n{list}"
        ))
    }
    fn install(&mut self, app: &str, key: Option<&str>, window: Bound) -> Result<()> {
        if window.app_id != app
            || self
                .bindings
                .iter()
                .any(|b| Some(&*b.key) != key && b.identity == window.identity)
        {
            return Err("所选应用与校准范围不符，或窗口已绑定。".into());
        }
        let new = Binding {
            key: key
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            app: app.into(),
            label: window.name.clone(),
            identity: window.identity,
            window: Arc::new(std::sync::Mutex::new(window)),
            status: json!({"status":"已绑定，等待开启"}),
            paused: false,
        };
        if let Some(key) = key {
            let entry = self
                .bindings
                .iter_mut()
                .find(|b| b.key == key && b.app == app)
                .ok_or(INVALID)?;
            *entry = new;
        } else if self.bindings.len() < 8 {
            self.bindings.push(new);
        } else {
            return Err(INVALID.into());
        }
        Ok(())
    }
    pub(super) fn describe(&self, state: &mut Value) {
        let cfg = &mut state["config"];
        cfg["chat_scopes"] = json!(self.scopes);
        cfg["allowed_apps"] = json!(self.scopes.iter().map(|s| &s.app_id).collect::<Vec<_>>());
        cfg["fixed_windows"] = json!(
            self.bindings
                .iter()
                .map(|b| json!({"id":b.key,"app_id":b.app,"title":b.label,"paused":b.paused}))
                .collect::<Vec<_>>()
        );
        cfg["enabled"] = json!(self.running());
        let runtime = &mut state["runtime"];
        runtime["fixed_window_status"] = json!(
            self.bindings
                .iter()
                .map(|b| (&b.key, &b.status))
                .collect::<HashMap<_, _>>()
        );
        for key in [
            "supported",
            "chat_scope_supported",
            "fixed_window_supported",
        ] {
            runtime[key] = json!(true);
        }
        runtime["running"] = json!(self.running());
        runtime["scanning"] = json!(self.job.as_ref().is_some_and(|j| j.scan));
        runtime["last_scan_at"] = json!(self.checked);
        runtime["last_success_at"] = json!(self.saved);
        runtime["capture_mode"] = json!("automatic");
        runtime["status"] = json!(if self.running() { "running" } else { "paused" });
        runtime["coverage"] = json!(
            "仅检查前台应用中已固定的窗口。整窗在内存中核验，只保存标题匹配的内容框与本机 OCR。每次开启最长 30 分钟，断开配对即清除绑定，不自动发送给模型。"
        );
    }
}

impl Workspace {
    fn window_valid(&self, peer: u64) -> bool {
        !self.studio.quitting
            && !self.studio.migration.busy()
            && self.host.single_panel() == Some(peer)
            && self.host.browser.panel_surface(peer)
            && host_activity::picker_available()
    }
    pub(in crate::host) fn window_busy(&self) -> bool {
        self.host.activity.importing
            || self.host.activity.preview.is_some()
            || self.host.activity.windows.job.is_some()
            || self.host.meetings.busy()
            || self.studio.runtime.recording().is_some()
            || self.host.mini.transfer.busy()
    }
    pub(crate) fn window_capture_active(&self) -> bool {
        let s = &self.host.activity.windows;
        s.enabled.is_some() || s.job.is_some()
    }
    pub(crate) fn stop_window_capture(&mut self, cx: &mut Context<Self>) {
        let s = &mut self.host.activity.windows;
        if let (Some(peer), Some(id)) = (s.owner, s.pause()) {
            self.host.send(peer, fail(&id, "本次请求已停止。"));
        }
        cx.notify();
    }
    fn window_state(&self, peer: u64, id: &str) -> Value {
        self.local
            .as_ref()
            .map(|db| {
                db.host_activity(&json!({"type":"activity.state","id":id}), || {
                    self.host.active(peer)
                })
            })
            .unwrap_or_else(|| fail(id, CLOSED))
    }
    fn window_reply(&mut self, peer: u64, mut value: Value) {
        if self.host.active(peer) {
            self.describe_activity_model(peer, &mut value);
            self.host.send(peer, value);
        }
    }
    pub(super) fn window_action(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let kind = m["type"].as_str().unwrap_or("");
        if !matches!(
            kind,
            "activity.configure"
                | "activity.bind_window"
                | "activity.pause_window"
                | "activity.unbind_window"
                | "activity.scan"
        ) {
            return false;
        }
        let Some(id) = host_activity::preview_id(m) else {
            return false;
        };
        if !self.window_valid(peer) {
            return false;
        }
        let result = self.change_windows(peer, kind, id, m, w, cx);
        match result {
            Ok(Some(value)) => self.window_reply(peer, value),
            Ok(None) => {}
            Err(e) => self.host.send(peer, fail(id, &e)),
        }
        true
    }
    fn change_windows(
        &mut self,
        peer: u64,
        kind: &str,
        id: &str,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        let enable = kind == "activity.configure" && m["patch"]["enabled"] == true;
        if kind == "activity.configure" && !enable {
            if m["patch"]["enabled"] == false {
                self.stop_window_capture(cx);
            }
            let (safe, scopes) = sanitized(m)?;
            let result = self
                .local
                .as_ref()
                .ok_or(CLOSED)?
                .host_activity(&safe, || self.host.active(peer));
            if result["ok"] == true {
                self.stop_window_capture(cx);
                if let Some(scopes) = scopes {
                    self.host.activity.windows = Session {
                        owner: Some(peer),
                        scopes,
                        ..Default::default()
                    };
                }
            }
            return Ok(Some(result));
        }
        if kind == "activity.scan" {
            if !self.host.activity.windows.running() {
                return Err(CLOSED.into());
            }
            if !only(m, &[]) {
                return Err(INVALID.into());
            }
            self.scan_window(peer, id, cx)?;
            return Ok(None);
        }
        let key = m["binding_id"].as_str();
        if matches!(kind, "activity.unbind_window" | "activity.pause_window") {
            let pause = kind == "activity.pause_window";
            if !(if pause {
                only(m, &["binding_id", "paused"]) && m["paused"].is_boolean()
            } else {
                only(m, &["binding_id"])
            }) {
                return Err(INVALID.into());
            }
            let i = self
                .host
                .activity
                .windows
                .bindings
                .iter()
                .position(|b| Some(b.key.as_str()) == key)
                .ok_or(INVALID)?;
            // Resuming a window always requires a fresh per-session confirmation.
            self.stop_window_capture(cx);
            let session = &mut self.host.activity.windows;
            if pause {
                session.bindings[i].paused = m["paused"] == true;
            } else {
                session.bindings.remove(i);
            }
            return Ok(Some(self.window_state(peer, id)));
        }
        if m["user_gesture"] != true || self.window_busy() {
            return Err(CLOSED.into());
        }
        let revision = m["expected_revision"].as_u64().ok_or(INVALID)?;
        if self.window_state(peer, id)["state"]["revision"] != revision {
            return Err("设置已变化，请刷新后再试。".into());
        }
        let app = m["app_id"].as_str().unwrap_or_default();
        let s = &self.host.activity.windows;
        let (title, detail, button) = if enable {
            if !only(m, &["expected_revision", "patch", "user_gesture"])
                || m["patch"] != json!({"enabled":true})
            {
                return Err(INVALID.into());
            }
            (
                "允许侧栏检查以下窗口 30 分钟？",
                s.confirmation()?,
                "开启采集",
            )
        } else {
            if !only(
                m,
                &["expected_revision", "app_id", "binding_id", "user_gesture"],
            ) || !s.scopes.iter().any(|v| v.app_id == app)
                || if let Some(key) = key {
                    !s.bindings.iter().any(|b| b.key == key && b.app == app)
                } else {
                    m.get("binding_id").is_some() || s.bindings.len() >= 8
                }
            {
                return Err(INVALID.into());
            }
            (
                "为当前连接固定一个窗口？",
                format!(
                    "请在系统选择器中选取 {app} 的一个窗口。重新绑定将暂停采集，开启时需要另行确认。"
                ),
                "选择窗口",
            )
        };
        self.stop_window_capture(cx);
        let flag = self.host.activity.windows.begin(peer, id, false);
        let prompt = w.prompt(
            PromptLevel::Warning,
            title,
            Some(&detail),
            &[PromptButton::cancel("取消"), PromptButton::new(button)],
            cx,
        );
        let deadline = Instant::now() + Duration::from_secs(if enable { 12 } else { 40 });
        let (app, key, id) = (app.to_owned(), key.map(str::to_owned), id.to_owned());
        cx.spawn(async move |this, cx| {
            let approved = desktop_approval!(prompt, cx, flag, deadline);
            let selection = if !approved {
                Err("已取消或确认超时。".into())
            } else if enable {
                Ok(None)
            } else {
                let stop = flag.clone();
                cx.background_executor()
                    .spawn(async move { snapshot::bind(&stop).map(Some) })
                    .await
            };
            let _ = this.update(cx, |s, cx| {
                if !s.host.activity.windows.finish(peer, &flag) {
                    return;
                }
                let state = s.window_state(peer, &id);
                let answer = (|| -> Result<()> {
                    if !s.window_valid(peer)
                        || s.window_busy()
                        || state["state"]["revision"] != revision
                    {
                        return Err(CLOSED.into());
                    }
                    let session = &mut s.host.activity.windows;
                    match selection? {
                        Some(window) => session.install(&app, key.as_deref(), window)?,
                        None if enable && session.ready() && Instant::now() < deadline => {
                            session.start()
                        }
                        None => return Err(CLOSED.into()),
                    }
                    Ok(())
                })();
                s.window_reply(
                    peer,
                    answer.map(|_| state).unwrap_or_else(|e| fail(&id, &e)),
                );
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        Ok(None)
    }
}

impl Workspace {
    pub(in crate::host) fn tick_window_scan(&mut self, cx: &mut Context<Self>) {
        let session = &self.host.activity.windows;
        let Some(peer) = session.owner else { return };
        if !self.window_valid(peer) {
            self.host.activity.windows.dropped(peer);
            cx.notify();
            return;
        }
        let now = Instant::now();
        if session.enabled.is_some() && !session.running()
            || session.job.as_ref().is_some_and(|j| j.deadline <= now)
        {
            self.stop_window_capture(cx);
            return;
        }
        if session.running()
            && !self.window_busy()
            && session.next.is_some_and(|t| t <= now)
            && self.scan_window(peer, "", cx).is_err()
        {
            self.stop_window_capture(cx);
        }
    }
    fn scan_window(&mut self, peer: u64, id: &str, cx: &mut Context<Self>) -> Result<()> {
        if self.window_busy() {
            return Err("采集、识别或会议正在进行，请稍后再试。".into());
        }
        let (revision, interval, language) = self
            .local
            .as_ref()
            .and_then(Store::window_settings)
            .ok_or(CLOSED)?;
        let session = &mut self.host.activity.windows;
        if session.owner != Some(peer) || !session.running() || !session.ready() {
            return Err(CLOSED.into());
        }
        if session.next.is_some_and(|t| t > Instant::now()) {
            return Err("尚未达到设置的最短采集间隔。".into());
        }
        let count = session.bindings.len();
        let index = (0..count)
            .map(|n| (n + session.cursor) % count)
            .find(|&i| !session.bindings[i].paused)
            .ok_or(INVALID)?;
        let b = &session.bindings[index];
        let scope = session
            .scopes
            .iter()
            .find(|s| s.app_id == b.app)
            .cloned()
            .ok_or(INVALID)?;
        let key = b.key.clone();
        let bound = b.window.clone();
        session.cursor = (index + 1) % count;
        session.next = Some(Instant::now() + Duration::from_millis(interval));
        session.checked = Some(now());
        let flag = session.begin(peer, id, true);
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            let (stop, request, binding) = (flag.clone(), id.clone(), key.clone());
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if stop.load(Ordering::Acquire) {
                        return Err(CLOSED.into());
                    }
                    let window = bound.try_lock().map_err(|_| CLOSED)?;
                    let shot = window.sample(&stop)?;
                    scope.prepare(shot, &language, &binding, request, revision)
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if !s.host.activity.windows.finish(peer, &flag) {
                    return;
                }
                let live = || {
                    s.window_valid(peer) && s.host.activity.windows.running() && !s.window_busy()
                };
                let mut reply = match outcome {
                    Ok(prepared) if live() => s
                        .local
                        .as_ref()
                        .map(|db| db.finish_activity_import(prepared, live))
                        .unwrap_or_else(|| fail(&id, CLOSED)),
                    Ok(_) => fail(&id, CLOSED),
                    Err(e) => fail(&id, &e),
                };
                let success = reply["ok"] == true;
                let session = &mut s.host.activity.windows;
                if success {
                    session.saved = Some(now());
                }
                if let Some(b) = session.bindings.iter_mut().find(|b| b.key == key) {
                    b.status["last_checked_at"] = json!(session.checked);
                    b.status["status"] = json!(if success { "已核验" } else { "跳过" });
                    b.status["reason"] = reply["error"].clone();
                    if success {
                        b.status["last_saved_at"] = json!(session.saved);
                    }
                }
                if !id.is_empty() {
                    if reply.get("state").is_none() {
                        reply["state"] = s.window_state(peer, &id)["state"].take();
                    }
                    s.window_reply(peer, reply);
                }
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::{Instant, LIFETIME, Ordering, Session, SystemTime, json, sanitized};
    #[test]
    fn pause_drops_work_and_old_completions_cannot_authorize_a_replacement() {
        let mut session = Session::default();
        assert!(session.confirmation().is_err());
        let first = session.begin(1, "old", false);
        assert!(!session.finish(2, &first));
        assert_eq!(session.pause().as_deref(), Some("old"));
        assert!(first.load(Ordering::Acquire));
        let next = session.begin(1, "new", false);
        assert!(!session.finish(1, &first));
        session.dropped(2);
        assert!(!next.load(Ordering::Acquire));
        session.dropped(1);
        assert!(next.load(Ordering::Acquire));
        assert!(session.owner.is_none());
    }
    #[test]
    fn wall_clock_sleep_and_monotonic_expiry_both_revoke() {
        let mut s = Session::default();
        s.start();
        assert!(s.running());
        s.enabled = Some((Instant::now(), SystemTime::now() - LIFETIME));
        assert!(!s.running());
        s.enabled = Some((Instant::now() - LIFETIME, SystemTime::now()));
        assert!(!s.running());
        s.pause();
        assert!(!s.running());
    }
    #[test]
    fn caller_cannot_supply_an_unscoped_app_or_lower_a_permission_requirement() {
        assert!(sanitized(&json!({"patch":{"allowed_apps":["com.fake"]}})).is_err());
        assert!(
            sanitized(&json!({"patch":{"allowed_apps":[]}}))
                .unwrap()
                .1
                .unwrap()
                .is_empty()
        );
        let mut m = json!({"type":"activity.configure","patch":{"chat_scopes":[],"allowed_apps":["com.fake"]}});
        assert!(sanitized(&m).is_err());
        m["patch"]["allowed_apps"] = json!([]);
        m["patch"]["enabled"] = json!(true);
        let (safe, scopes) = sanitized(&m).unwrap();
        assert!(scopes.unwrap().is_empty());
        assert_eq!(safe["patch"], json!({"allowed_apps":[],"enabled":true}));
    }
}
