//! CMspark Native. The authenticated host and the standalone notebook never share storage.
#![cfg_attr(
    all(windows, not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]

#[cfg(feature = "native-runtime")]
mod audio_licenses;
pub mod bridge;
#[cfg(feature = "native-runtime")]
pub mod browser;
pub mod companion;
mod connection;
#[cfg(all(target_os = "macos", feature = "native-runtime"))]
mod desktop;
#[cfg(feature = "native-runtime")]
mod dexter;
#[cfg(feature = "native-runtime")]
mod execution;
#[cfg(feature = "native-runtime")]
mod host;
#[cfg(feature = "native-runtime")]
mod hub;
pub mod inference;
#[cfg(all(feature = "standalone", any(target_os = "linux", windows)))]
mod installer;
#[cfg(feature = "native-runtime")]
mod library;
#[cfg(feature = "native-runtime")]
mod markdown;
#[cfg(feature = "native-runtime")]
pub mod meeting;
#[cfg(feature = "native-runtime")]
mod menu;
#[cfg(feature = "native-runtime")]
mod mini;
#[cfg(feature = "native-runtime")]
mod planner;
#[cfg(feature = "native-runtime")]
mod protocol;
#[cfg(feature = "native-runtime")]
mod runtime;
mod store;
#[cfg(feature = "native-runtime")]
mod studio;
#[cfg(feature = "native-runtime")]
mod tabs;
#[cfg(test)]
mod tests;
#[cfg(feature = "native-runtime")]
pub mod transcription;
mod transport;
mod ui;
mod updates;

use gpui_kit::{
    component::{
        self, ActiveTheme, Theme, ThemeMode,
        input::{InputEvent, InputState, TextareaState},
        message_scroller::MessageScrollerState,
    },
    *,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
    time::Duration,
};
use store::Store;
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, String>;
const DEFAULT_BASE: &str = "http://127.0.0.1:8000/v1";
const HOME: &str = "新对话";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Chat,
    Library,
    Settings,
    Resources,
    Meetings,
    Web,
    Tasks,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    None,
    Models,
    More,
    Rename,
    Delete,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Text,
    #[cfg(feature = "native-runtime")]
    Automatic,
    #[cfg(feature = "native-runtime")]
    Chrome,
    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    App,
}

#[cfg(feature = "native-runtime")]
impl Delivery {
    /// Both desktop composers classify a draft before committing a turn.
    /// A match for an action opens its review controls, never executes it.
    fn suggested(text: &str, automatic: bool) -> Self {
        #[cfg(target_os = "macos")]
        if host::desktop_web::suggests_app(text) {
            return Self::App;
        }
        if automatic && host::research::offline(text) {
            Self::Text
        } else if host::desktop_web::needs_chrome(text, automatic) {
            Self::Chrome
        } else if automatic {
            Self::Automatic
        } else {
            Self::Text
        }
    }
}

enum Prepared {
    Text,
    #[cfg(feature = "native-runtime")]
    Chrome(host::desktop_web::WebTurn),
    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    App(host::apps::control::AppTurn),
}

enum Event {
    #[cfg(feature = "native-runtime")]
    Research(u64, &'static str),
    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    App(Box<host::apps::control::Proposal>),
    #[cfg(feature = "native-runtime")]
    Host(host::wire::Update),
    #[cfg(feature = "native-runtime")]
    Control(host::control::Request),
    #[cfg(feature = "native-runtime")]
    Outbound(Box<host::outbound::Request>),
    #[cfg(feature = "native-runtime")]
    Tool(host::ToolRequest),
    #[cfg(feature = "native-runtime")]
    ToolReceipt(u64, String, store::diagnostics::Outcome),
    #[cfg(feature = "native-runtime")]
    Work(Box<runtime::Update>),
    #[cfg(feature = "native-runtime")]
    Menu(menu::Command),
    #[cfg(feature = "native-runtime")]
    Mini(AnyWindowHandle, mini::Action),
    Models(Arc<std::sync::atomic::AtomicBool>, Result<Vec<String>>),
    Chunk(u64, String),
    Done(u64, Result<Option<inference::CacheRead>>),
    Frame(Value),
    Disconnected,
}
type Transport = (mpsc::Sender<Value>, mpsc::Receiver<Value>);
// Session-only counts for successful, saved local replies on the current connection.
// Discard a pending ticket on a connection change, even if the server replies later.
#[derive(Default)]
struct CacheStats {
    pending: std::collections::HashSet<u64>,
    known: u64,
    unknown: u64,
    input: u128,
    cached: u128,
}

impl CacheStats {
    fn record(&mut self, ticket: u64, read: Option<inference::CacheRead>) {
        if !self.pending.remove(&ticket) {
            return;
        }
        if let Some(read) = read {
            self.known += 1;
            self.input += u128::from(read.input);
            self.cached += u128::from(read.cached);
        } else {
            self.unknown += 1;
        }
    }

    fn description(&self) -> String {
        let total = self.known + self.unknown;
        if total == 0 {
            return "本次连接还没有已保存的回复。".into();
        }
        let coverage = format!("本次连接共 {total} 次回复，{} 次有缓存数据", self.known);
        if self.input == 0 {
            return format!("{coverage}，暂无可计算的输入量。");
        }
        let rate = self.cached as f64 * 100.0 / self.input as f64;
        format!(
            "{coverage}。已复用 {} / {} 输入 token（{rate:.1}%）。",
            self.cached, self.input
        )
    }
}

struct Workspace {
    #[cfg(feature = "native-runtime")]
    host: host::Host,
    #[cfg(feature = "native-runtime")]
    visual_preview: ui::visual_preview::Preview,
    #[cfg(feature = "native-runtime")]
    tabs: tabs::State,
    #[cfg(feature = "native-runtime")]
    studio: studio::Studio,
    #[cfg(feature = "native-runtime")]
    task_models: Option<ui::task_models::Editor>,
    local: Option<Store>,
    client: companion::Companion,
    plain_enter: bool,
    socket: Option<mpsc::Sender<Value>>,
    tx: async_channel::Sender<Event>,
    drafts: HashMap<String, String>,
    rows: Vec<store::Thread>,
    archived: bool,
    page: Page,
    panel: Panel,
    #[cfg(feature = "native-runtime")]
    library_tab: ui::templates::Tab,
    #[cfg(feature = "native-runtime")]
    delivery_editor: ui::delivery::Editor,
    collapsed: bool,
    drawer: bool,
    search: Entity<InputState>,
    title: Entity<InputState>,
    base: Entity<InputState>,
    key: Entity<InputState>,
    model: Entity<InputState>,
    model_query: Entity<InputState>,
    endpoint: String,
    secret: Zeroizing<String>,
    chosen: String,
    request_usage: bool,
    cache: CacheStats,
    models: Vec<String>,
    connection_state: connection::State,
    updates: updates::State,
    connection: String,
    input: Entity<TextareaState>,
    list: Entity<MessageScrollerState>,
    cat: Arc<RenderImage>,
    notice: String,
    _subs: Vec<Subscription>,
    _pump: Task<()>,
    unread_draft: bool,
    disconnected: bool,
    debounce: Option<Task<()>>,
    save: Option<Task<()>>,
}
enum Mode {
    Local(Store),
    Linked(Transport),
    Error(String),
}

/// Workspace is rendered by several windows. WeakEntity::update_in looks
/// up its last viewer, which can be a different or already closed window.
/// Use the exact window that owns this spawn_in, including recording sheets.
fn update_origin<R>(
    owner: &WeakEntity<Workspace>,
    cx: &mut AsyncWindowContext,
    f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
) -> gpui_kit::Result<R> {
    cx.update(|w, app| owner.update(app, |s, cx| f(s, w, cx)))?
}

impl Workspace {
    fn new(mode: Mode, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let (local, socket, err) = match mode {
            Mode::Local(s) => (Some(s), None, String::new()),
            Mode::Linked(t) => (None, Some(t), String::new()),
            Mode::Error(err) => (None, None, err),
        };
        let pref = |k| local.as_ref().and_then(|s| s.get(k).ok().flatten());
        let saved = pref("base").filter(|b| inference::validate_base(b).is_ok());
        let chosen = if saved.is_some() || cfg!(feature = "snapshot") {
            pref("model").unwrap_or_default()
        } else {
            String::new()
        };
        let endpoint = saved.unwrap_or_else(|| DEFAULT_BASE.into());
        let request_usage = pref("request_usage").as_deref() == Some("on");
        let plain_enter = !matches!(
            pref("send_shortcut").as_deref(),
            Some("Ctrl+Enter" | "Cmd+Enter")
        );
        let mut client = companion::Companion::default();
        if let Some(size) = pref("conversation_font_size") {
            client.conversation_font_size = size;
        }
        let input = cx.new(|cx| {
            TextareaState::new(w, cx)
                .auto_grow(2, 7)
                .submit_on_enter(plain_enter)
                .placeholder("输入问题，或粘贴一段材料…")
        });
        let search = cx.new(|cx| {
            InputState::new(w, cx).placeholder(if local.is_some() {
                "搜索标题、内容或 ID"
            } else {
                "搜索对话标题"
            })
        });
        let title = cx.new(|cx| InputState::new(w, cx).placeholder("对话标题"));
        let base = cx.new(|cx| InputState::new(w, cx).default_value(endpoint.clone()));
        let connection_state = connection::State::new(base.read(cx).value());
        let key = cx.new(|cx| {
            InputState::new(w, cx)
                .masked(true)
                .placeholder("服务需要认证时填写")
        });
        let model = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder("输入模型名称，或从下方选择")
                .default_value(chosen.clone())
        });
        let model_query =
            cx.new(|cx| InputState::new(w, cx).placeholder("搜索列表，或输入完整模型 ID"));
        let editor = cx.weak_entity();
        let settings = cx.weak_entity();
        #[allow(unused_mut)]
        let mut subs = vec![
            w.subscribe(&input, cx, move |_, e: &InputEvent, w, cx| {
                let _ = editor.update(cx, |s, cx| {
                    match e {
                        InputEvent::PressEnter {
                            shift: false,
                            secondary,
                        } if *secondary != s.plain_enter
                            && s.page == Page::Chat
                            && s.panel == Panel::None =>
                        {
                            s.submit(false, w, cx)
                        }
                        InputEvent::Change => s.draft_later(cx),
                        _ => {}
                    }
                    cx.notify()
                });
            }),
            cx.subscribe(&search, |s, _, e, cx| {
                if matches!(e, InputEvent::Change) {
                    s.debounce = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(160))
                            .await;
                        let _ = this.update(cx, |s, cx| {
                            s.refresh(cx);
                            cx.notify()
                        });
                    }));
                }
            }),
            cx.subscribe(&key, |s, _, e, cx| {
                if matches!(e, InputEvent::Change) {
                    s.key_changed(cx);
                }
            }),
            cx.observe(&key, |s, _, cx| s.check_key_change(cx)),
            w.observe(&base, cx, move |_, w, cx| {
                let _ = settings.update(cx, |s, cx| s.address_changed(w, cx));
            }),
            cx.subscribe(&model_query, |s, _, e, cx| {
                if s.panel == Panel::Models && matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&title, |s, _, e, cx| {
                if matches!(e, InputEvent::PressEnter { .. }) {
                    s.rename(cx)
                }
            }),
            cx.on_release(|s, cx| {
                let _ = s.stash(cx);
            }),
            cx.on_app_quit(|s, cx| {
                #[cfg(feature = "native-runtime")]
                s.tabs.clear();
                #[cfg(feature = "native-runtime")]
                {
                    s.host.controller = None;
                    if let Some(db) = &s.local {
                        s.host.stop_loops(db, None);
                    }
                    s.host.shutdown_outbound();
                    s.host.close();
                }
                let _ = s.stash(cx);
                if let Some(db) = &mut s.local {
                    let _ = db.stop();
                }
                async {}
            }),
        ];
        let (tx, rx) = async_channel::bounded(256);
        let socket = socket.map(|(send, recv)| {
            let output = tx.clone();
            std::thread::spawn(move || {
                while let Ok(frame) = recv.recv() {
                    if output.send_blocking(Event::Frame(frame)).is_err() {
                        return;
                    }
                }
                let _ = output.send_blocking(Event::Disconnected);
            });
            send
        });
        let pump = cx.spawn_in(w, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let mut batch = vec![event];
                while batch.len() < 128
                    && let Ok(next) = rx.try_recv()
                {
                    batch.push(next);
                }
                if update_origin(&this, cx, |s, w, cx| {
                    for e in batch {
                        s.receive(e, w, cx);
                    }
                    s.sync_list(false, cx);
                    cx.notify();
                })
                .is_err()
                {
                    break;
                }
            }
        });
        let cat = ui::mascot(cx);
        let rows = local.as_ref().map(|s| s.list("", false)).transpose();
        let notice = match &rows {
            Err(e) => e.to_owned(),
            _ => err,
        };
        #[cfg(feature = "native-runtime")]
        let studio = studio::Studio::new(local.as_ref(), &tx, w, cx, &mut subs);
        #[cfg(feature = "native-runtime")]
        let notice = match &studio.startup_error {
            Some(error) if notice.is_empty() => error.clone(),
            _ => notice,
        };
        let standalone = local.is_some() && cfg!(feature = "native-runtime");
        let independent = standalone && cfg!(target_os = "macos");
        let mut app = Self {
            #[cfg(feature = "native-runtime")]
            host: host::Host::new(local.as_ref(), w, cx),
            #[cfg(feature = "native-runtime")]
            visual_preview: ui::visual_preview::Preview::new(local.as_ref(), w, cx),
            #[cfg(feature = "native-runtime")]
            tabs: Default::default(),
            #[cfg(feature = "native-runtime")]
            studio,
            #[cfg(feature = "native-runtime")]
            task_models: None,
            local,
            socket,
            tx,
            client,
            plain_enter,
            drafts: HashMap::new(),
            rows: rows.unwrap_or_default().unwrap_or_default(),
            page: if standalone && flag("--meeting") {
                Page::Meetings
            } else if standalone && flag("--browser") {
                Page::Web
            } else if independent && (flag("--files") || flag("--tools")) {
                Page::Resources
            } else if standalone && flag("--jobs") {
                Page::Tasks
            } else if flag("--settings") || flag("settings") || flag("settings-ui") {
                Page::Settings
            } else if flag("--library") {
                Page::Library
            } else {
                Page::Chat
            },
            panel: Panel::None,
            #[cfg(feature = "native-runtime")]
            library_tab: ui::templates::Tab::Assistants,
            #[cfg(feature = "native-runtime")]
            delivery_editor: ui::delivery::Editor::new(w, cx),
            archived: false,
            collapsed: false,
            drawer: false,
            search,
            title,
            base,
            key,
            model,
            model_query,
            endpoint,
            chosen,
            request_usage,
            cache: CacheStats::default(),
            secret: Default::default(),
            models: vec![],
            connection_state,
            updates: Default::default(),
            connection: String::new(),
            input,
            list: cx.new(|cx| MessageScrollerState::new(0, cx).with_uniform_item_height(px(116.))),
            cat,
            notice,
            _subs: subs,
            _pump: pump,
            unread_draft: false,
            disconnected: false,
            debounce: None,
            save: None,
        };
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        if independent && flag("--tools") {
            app.studio.tools.show = true
        }
        #[cfg(feature = "native-runtime")]
        {
            app.start_activity_watch(cx);
            app.start_control();
            launch_mark("workspace");
        }
        #[cfg(all(feature = "native-runtime", not(feature = "snapshot")))]
        {
            app.restore_host(cx);
            app.restore_mini(w, cx);
        }
        #[cfg(all(feature = "native-runtime", feature = "snapshot"))]
        if flag("--assistant")
            && app.page == Page::Tasks
            && let Some(saved) = &app.studio.plans.active
        {
            app.open_plan(saved.id, w, cx);
        }
        app.load_draft(w, cx);
        app.sync_list(true, cx);
        app
    }
    #[cfg(feature = "native-runtime")]
    fn apply_composer_settings(&mut self, config: &serde_json::Value, cx: &mut Context<Self>) {
        let edit = &config["summoner"];
        if let Some(font) = edit["conversation_font_size"].as_str() {
            self.client.conversation_font_size = font.into();
        }
        if let Some(shortcut) = edit["send_shortcut"].as_str() {
            let plain = shortcut == "Enter";
            if plain != self.plain_enter {
                self.plain_enter = plain;
                self.input
                    .update(cx, |input, cx| input.set_submit_on_enter(plain, cx));
                cx.notify();
            }
        }
    }
    fn linked(&self) -> bool {
        self.socket.is_some()
    }
    fn id(&self) -> String {
        if let Some(db) = &self.local {
            return db.selected.to_string();
        }
        self.client.selected.clone().unwrap_or_default()
    }
    fn active(&self) -> bool {
        self.local
            .as_ref()
            .map_or_else(|| self.client.selected.is_some(), |db| db.selected != 0)
    }
    fn sending(&self) -> bool {
        self.local
            .as_ref()
            .map_or_else(|| self.client.is_sending(), Store::sending)
    }
    fn busy(&self) -> bool {
        self.local
            .as_ref()
            .map_or_else(|| self.client.is_busy(), Store::busy)
    }
    fn count(&self) -> usize {
        self.local
            .as_ref()
            .map_or_else(|| self.client.messages.len(), |s| s.lines.len())
    }
    fn sync_list(&self, reset: bool, cx: &mut Context<Self>) {
        let count = self.count();
        self.list.update(cx, |l, cx| {
            let old = l.item_count();
            if reset || old > count {
                l.reset(count, cx);
                l.scroll_to_end(cx);
            } else if count > old {
                l.append(count - old, cx);
            } else if count > 0 {
                l.remeasure_items(count - 1..count, cx);
            }
        });
    }
    fn draft_later(&mut self, cx: &mut Context<Self>) {
        if self.local.is_some() {
            self.save = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                let _ = this.update(cx, |s, cx| {
                    if let Err(e) = s.stash(cx) {
                        s.notice = e;
                        cx.notify()
                    }
                });
            }));
        }
    }
    fn stash(&mut self, cx: &App) -> Result<()> {
        let text = self.input.read(cx).value();
        if let Some(db) = &self.local {
            if !self.unread_draft {
                db.save_draft(&text)?;
            }
        } else if self.linked() {
            self.drafts.insert(self.id(), text.to_string());
        }
        Ok(())
    }
    fn set_input(&mut self, text: String, w: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| {
            i.set_value(text, w, cx);
            if self.page == Page::Chat {
                i.focus(w, cx);
            }
        });
    }
    fn load_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.save = None;
        self.unread_draft = false;
        let value = if let Some(db) = &self.local {
            db.draft().unwrap_or_else(|e| {
                self.unread_draft = true;
                self.notice = e;
                String::new()
            })
        } else {
            self.drafts.get(&self.id()).cloned().unwrap_or_default()
        };
        self.set_input(value, w, cx);
    }
    fn dispatch(&mut self, frames: Vec<Value>) {
        if let Some(socket) = &self.socket {
            for f in frames {
                if socket.send(f).is_err() {
                    self.notice = "连接已关闭，请从菜单栏重新打开".into();
                    break;
                }
            }
        }
    }
    fn offline(&mut self, cx: &mut Context<Self>) {
        if self.disconnected {
            return;
        }
        if !self.client.online {
            cx.quit();
            return;
        }
        let _ = self.stash(cx);
        self.drafts.retain(|_, d| !d.trim().is_empty());
        self.client.disconnected();
        if self.drafts.is_empty() {
            cx.quit();
            return;
        }
        self.disconnected = true;
        cx.notify();
    }
    fn receive(&mut self, e: Event, w: &mut Window, cx: &mut Context<Self>) {
        match e {
            #[cfg(all(target_os = "macos", feature = "native-runtime"))]
            Event::App(proposal) => self.review_app(*proposal, w, cx),
            #[cfg(feature = "native-runtime")]
            Event::Outbound(request) => self.outbound_request(*request, w, cx),
            #[cfg(feature = "native-runtime")]
            Event::Control(request) => {
                use host::control::Action;
                match request.action() {
                    Some(Action::Stop) => {
                        let ready = self.try_close(cx);
                        request.answer(ready || self.studio.quitting);
                        if ready {
                            cx.quit();
                        } else {
                            menu::raise(w, cx);
                            cx.notify();
                        }
                    }
                    Some(Action::Status) if !self.studio.quitting => request.report(&self.host),
                    Some(action @ (Action::Show | Action::Settings)) if !self.studio.quitting => {
                        menu::raise(w, cx);
                        if action == Action::Settings {
                            self.page(Page::Settings, w, cx);
                        }
                        cx.notify();
                        request.answer(action == Action::Show || self.page == Page::Settings);
                    }
                    _ => request.answer(false),
                }
            }
            #[cfg(feature = "native-runtime")]
            Event::Host(update) => self.host_event(update, w, cx),
            #[cfg(feature = "native-runtime")]
            Event::ToolReceipt(ticket, name, outcome) => {
                if let Some(db) = &self.local {
                    let recorded = db.finish_operation(ticket, &name, outcome);
                    let success = recorded.is_ok() && outcome == store::diagnostics::Outcome::Ok;
                    if let Err(e) = recorded.and(self.host.receipt(db, ticket, &name, success)) {
                        self.notice = e;
                    }
                }
            }
            #[cfg(feature = "native-runtime")]
            Event::Tool(call) => self.dispatch_tool_event(call),
            #[cfg(feature = "native-runtime")]
            Event::Work(e) => self.work_event(*e, w, cx),
            #[cfg(feature = "native-runtime")]
            Event::Mini(owner, action) => self.mini_action(owner, action, w, cx),
            #[cfg(feature = "native-runtime")]
            Event::Menu(command) => {
                #[cfg(target_os = "linux")]
                self.tray_command(command, w, cx);
                #[cfg(not(target_os = "linux"))]
                self.menu_command(command, w, cx);
            }
            Event::Chunk(ticket, data) => {
                if let Some(db) = &mut self.local {
                    db.delta(ticket, &data);
                    #[cfg(feature = "native-runtime")]
                    self.host.token(ticket, data);
                }
            }
            #[cfg(feature = "native-runtime")]
            Event::Research(ticket, stage) => {
                if let Some(status) = self.host.research_status.get_mut(&ticket) {
                    *status = stage;
                }
            }
            Event::Done(ticket, result) => {
                #[cfg(feature = "native-runtime")]
                self.host.research_status.remove(&ticket);
                #[cfg(feature = "native-runtime")]
                let mut next = None;
                if let Some(db) = &mut self.local {
                    let usage = result.as_ref().ok().copied();
                    let finished = db.finish(ticket, result.clone().map(|_| ()));
                    #[cfg(feature = "native-runtime")]
                    {
                        next = self.host.finished(db, ticket, &result, &finished);
                    }
                    match finished {
                        Ok(true) => {
                            if let Some(read) = usage {
                                self.cache.record(ticket, read);
                            }
                        }
                        Ok(false) => {}
                        Err(e) => self.notice = e,
                    }
                    self.cache.pending.remove(&ticket);
                }
                #[cfg(feature = "native-runtime")]
                if let Some(id) = next {
                    self.drain_host(&id, w, cx);
                }
                #[cfg(feature = "native-runtime")]
                self.update_menu();
            }
            Event::Models(request, result) => {
                if !self
                    .connection_state
                    .request
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &request))
                {
                    return;
                }
                self.connection_state.request = None;
                match result {
                    Ok(models) => {
                        self.connection = format!("已连接，找到 {} 个模型", models.len());
                        if self.connection_state.prefill_settings
                            && self.page == Page::Settings
                            && self.panel != Panel::Models
                            && !models.is_empty()
                            && self.model.read(cx).value().trim().is_empty()
                        {
                            self.model
                                .update(cx, |i, cx| i.set_value(models[0].clone(), w, cx));
                        }
                        self.models = models;
                    }
                    Err(e) => {
                        self.models.clear();
                        self.connection = e;
                    }
                }
            }
            Event::Frame(f) => {
                if f["type"] == "desktop.window" {
                    let compact = f["view"] == "compact";
                    self.collapsed = compact;
                    self.drawer = false;
                    self.page(Page::Chat, w, cx);
                    let screen = w
                        .display(cx)
                        .map(|d| d.bounds().size)
                        .unwrap_or_else(|| size(px(1110.), px(760.)));
                    w.resize(if compact {
                        size(px(520.), px(620.))
                    } else {
                        size(
                            px(1110.).min(screen.width * 0.95),
                            px(760.).min(screen.height * 0.88),
                        )
                    });
                    w.activate_window();
                    cx.activate(true);
                    return;
                }
                if f["type"] == "desktop.offline" {
                    self.offline(cx);
                    return;
                }
                let closed = f["type"] == "desktop.close";
                let previous = self.id();
                let out = self.client.receive(f);
                self.dispatch(out);
                if closed {
                    cx.quit();
                    return;
                }
                let next = self.id();
                if next != previous {
                    // The first draft follows the newly allocated server id until its persisted event.
                    if previous.is_empty() && !next.is_empty() {
                        self.drafts.remove("");
                    } else {
                        self.drafts
                            .insert(previous, self.input.read(cx).value().to_string());
                        self.load_draft(w, cx);
                    }
                    self.sync_list(true, cx);
                }
                if let Some((id, body)) = self.client.take_persisted() {
                    if id == next && self.input.read(cx).value().as_ref() == body {
                        self.set_input(String::new(), w, cx);
                    }
                    if self.drafts.get(&id) == Some(&body) {
                        self.drafts.remove(&id);
                    }
                }
                self.archived = self.client.showing_archive;
            }
            Event::Disconnected => self.offline(cx),
        }
    }
    fn refresh(&mut self, cx: &App) {
        let q = self.search.read(cx).value();
        if let Some(db) = &self.local {
            match db.list(&q, self.archived) {
                Ok(rows) => self.rows = rows,
                Err(e) => self.notice = e,
            }
        } else {
            let out = if self.archived {
                self.client.archived(&q)
            } else {
                self.client.search(&q)
            };
            self.dispatch(out);
        }
    }
    fn choose(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "native-runtime")]
        self.delivery_editor.cancel();
        if self.disconnected || self.local.is_none() && !self.linked() {
            return;
        }
        self.notice.clear();
        if let Err(e) = self.stash(cx) {
            self.notice = e;
            return;
        }
        self.choose_stashed(id, w, cx);
    }

    fn choose_stashed(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(db) = &mut self.local {
            if let Err(e) = db.select(id.parse().unwrap_or_default()) {
                self.notice = e;
                return;
            }
        } else if id.is_empty() {
            self.client.deselect();
        } else {
            let out = self.client.open(id);
            self.dispatch(out);
        }
        self.close_panel();
        #[cfg(feature = "native-runtime")]
        {
            self.host.web_draft = None;
            self.studio.cancel_approvals();
            self.studio.plans.cancel_deletion();
        }
        self.page = Page::Chat;
        self.drawer = false;
        self.load_draft(w, cx);
        self.sync_list(true, cx);
        cx.notify();
    }
    fn fresh(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.choose("", w, cx);
        if self.active() || !self.notice.is_empty() {
            return;
        }
        if self.archived || !self.search.read(cx).value().is_empty() {
            self.archived = false;
            self.search.update(cx, |s, cx| s.set_value("", w, cx));
            self.refresh(cx);
        }
    }
    fn archive_list(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.choose("", w, cx);
        if self.active() || !self.notice.is_empty() {
            return;
        }
        self.archived = !self.archived;
        self.search.update(cx, |s, cx| s.set_value("", w, cx));
        self.refresh(cx);
        self.drawer = self.collapsed || w.viewport_size().width < px(820.);
        cx.notify()
    }
    fn close_panel(&mut self) {
        if self.panel == Panel::Models && self.connection_state.request.is_some() {
            self.connection_state.cancel_list();
            self.connection.clear();
        }
        self.panel = Panel::None;
    }

    fn page(&mut self, p: Page, w: &mut Window, cx: &mut Context<Self>) {
        if self.disconnected || self.local.is_none() && !self.linked() {
            return;
        }
        #[cfg(feature = "native-runtime")]
        if p == Page::Tasks {
            self.delivery_editor.focused = None;
        }
        #[cfg(feature = "native-runtime")]
        if self.page != p || (p == Page::Resources && self.studio.tool_settings) {
            self.studio.tool_settings = false;
            self.studio.general_settings = false;
            self.studio.cancel_approvals();
            self.visual_preview.clear();
            self.host.outbound.reset_setup();
            self.host.pair_settings = false;
            self.host.chat_setup = None;
            self.task_models = None;
        }
        if self.page == Page::Resources {
            self.client.close_reader();
        }
        #[cfg(feature = "native-runtime")]
        if self.page != p {
            self.delivery_editor.cancel();
            self.studio.plans.cancel_deletion();
        }
        self.page = p;
        self.close_panel();
        self.drawer = false;
        self.notice.clear();
        if p == Page::Chat {
            self.input.update(cx, |i, cx| i.focus(w, cx));
        }
        #[cfg(all(feature = "native-runtime", not(target_os = "macos")))]
        if p == Page::Resources && self.local.is_some() {
            self.load_profiles();
        }
        if p == Page::Resources && self.linked() {
            let mut out = self.client.refresh();
            out.extend(self.client.browser());
            out.extend(self.client.workspace());
            self.dispatch(out);
        }
        cx.notify()
    }
    fn submit(&mut self, retry: bool, w: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "native-runtime")]
        if !retry && self.local.is_some() && !self.linked() && !self.sending() {
            if self.web_open() {
                self.submit_web(w, cx);
                return;
            }
            #[cfg(target_os = "macos")]
            if self.app_open() {
                self.submit_reviewed(false, w, cx, None, Delivery::App);
                return;
            }
            match Delivery::suggested(&self.input.read(cx).value(), self.host.research_enabled) {
                #[cfg(target_os = "macos")]
                Delivery::App => self.open_app_picker(w, cx),
                Delivery::Chrome => {
                    self.host.web_draft = Some(self.id());
                    self.notice.clear();
                    cx.notify();
                }
                delivery => self.submit_reviewed(false, w, cx, None, delivery),
            }
            return;
        }
        self.submit_reviewed(retry, w, cx, None, Delivery::Text);
    }

    fn submit_reviewed(
        &mut self,
        retry: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
        _approval: Option<&str>,
        delivery: Delivery,
    ) {
        #[cfg(feature = "native-runtime")]
        if self.studio.quitting || self.studio.text_review.is_some() {
            return;
        }
        #[cfg(feature = "native-runtime")]
        if self.studio.migration.busy() {
            self.notice = "导入完成后可继续对话".into();
            cx.notify();
            return;
        }
        #[cfg(feature = "native-runtime")]
        if self
            .local
            .as_ref()
            .and_then(|db| db.public_id(db.selected).ok())
            .is_some_and(|id| self.host.parsing_for(&id))
        {
            self.notice = "此对话正在接收附件，请稍候。".into();
            cx.notify();
            return;
        }
        #[cfg(feature = "native-runtime")]
        if !self.panel_owns_input() {
            self.notice = "此对话正在浮窗中编辑，请先交还侧栏。".into();
            cx.notify();
            return;
        }
        if self.unread_draft
            || self.disconnected
            || (self.busy() && (self.linked() || self.sending()))
            || self.archived
            || self.local.is_none() && !self.linked()
        {
            return;
        }
        self.notice.clear();
        let value = self.input.read(cx).value();
        if value.trim().is_empty() && !retry {
            return;
        }
        #[cfg(feature = "native-runtime")]
        let reference = match self.check_desktop_input().and_then(|materials| {
            if !matches!(delivery, Delivery::Text | Delivery::Automatic) && materials.is_some() {
                return Err(
                    "此对话绑定了待核对的资料，请在原侧栏使用工具，或新建对话。草稿已保留。".into(),
                );
            }
            self.review_text(materials, retry, _approval, w, cx)
        }) {
            Ok(text) => text,
            Err(reason) => {
                self.notice = reason;
                cx.notify();
                return;
            }
        };
        #[cfg(feature = "native-runtime")]
        if self.studio.text_review.is_some() {
            return;
        }
        if self.linked() {
            let frames = if !self.active() {
                self.client.create_and_send(&value)
            } else {
                self.client.send(&value)
            };
            self.dispatch(frames);
        } else if self.chosen.is_empty() {
            self.page(Page::Settings, w, cx);
            self.connection = "先选择模型，你的草稿已保留".into();
        } else {
            let destination = match self.active_endpoint() {
                Ok(dest) => dest,
                Err(e) => {
                    self.notice = e;
                    cx.notify();
                    return;
                }
            };
            let plan: Result<Prepared> = match delivery {
                Delivery::Text => Ok(Prepared::Text),
                #[cfg(feature = "native-runtime")]
                Delivery::Automatic => Ok(Prepared::Text),
                #[cfg(feature = "native-runtime")]
                Delivery::Chrome => self
                    .plan_web_submission(&destination, &value)
                    .map(Prepared::Chrome),
                #[cfg(all(target_os = "macos", feature = "native-runtime"))]
                Delivery::App => self
                    .selected_app()
                    .ok_or_else(|| "请先选择本轮要操作的应用。".to_owned())
                    .and_then(|app| self.app_plan(&destination, app))
                    .map(Prepared::App),
            };
            let plan = match plan {
                Ok(plan) => plan,
                Err(reason) => {
                    self.notice = reason;
                    cx.notify();
                    return;
                }
            };
            #[cfg(feature = "native-runtime")]
            let research = delivery == Delivery::Automatic
                && !retry
                && _approval.is_none()
                && reference.is_none()
                && self.research_permitted();
            let Some(db) = &mut self.local else { return };
            let body = if retry {
                db.lines
                    .iter()
                    .rev()
                    .nth(1)
                    .map(|l| l.body.clone())
                    .unwrap_or_default()
            } else {
                value.to_string()
            };
            let started = match &plan {
                Prepared::Text => db.begin(&body, retry),
                #[cfg(feature = "native-runtime")]
                Prepared::Chrome(_) => db.begin_web(&body),
                #[cfg(all(target_os = "macos", feature = "native-runtime"))]
                Prepared::App(_) => db.begin_app(&body),
            };
            let req = match started {
                Ok(req) => req,
                Err(e) => {
                    self.notice = e;
                    cx.notify();
                    return;
                }
            };
            #[cfg(feature = "native-runtime")]
            let req = req.with_reference(reference.as_deref());
            #[cfg(feature = "native-runtime")]
            {
                self.host.web_draft = None;
                #[cfg(target_os = "macos")]
                {
                    self.studio.mac.app_picker = None;
                }
                self.dispatch_desktop_turn(req, destination, plan, research, retry, Vec::new());
            }
            #[cfg(not(feature = "native-runtime"))]
            self.run_text(
                req.with_local_date(chrono::Local::now().fixed_offset()),
                destination,
            );
            if !retry {
                self.set_input(String::new(), w, cx);
            }
            self.sync_list(false, cx);
            self.list.update(cx, |l, cx| l.scroll_to_end(cx));
            self.search.update(cx, |s, cx| s.set_value("", w, cx));
            self.refresh(cx);
        }
        #[cfg(feature = "native-runtime")]
        self.update_menu();
        cx.notify();
    }
    /// Called after the originating editor has bound the ticket to its own row.
    /// Never resolve a destination or conversation from the foreground selection here.
    #[cfg(feature = "native-runtime")]
    fn dispatch_desktop_turn(
        &mut self,
        req: store::Request,
        destination: inference::Endpoint,
        plan: Prepared,
        research: bool,
        retry: bool,
        pictures: Vec<inference::Picture>,
    ) {
        #[cfg(target_os = "macos")]
        if let Prepared::App(p) = plan {
            self.start_app(req, destination, p);
            return;
        }
        let req = req.with_local_date(chrono::Local::now().fixed_offset());
        if let Prepared::Chrome(p) = plan {
            self.start_web(req, destination, p);
            return;
        }
        if let Some(db) = &self.local {
            self.host.track(db, req.ticket, None, retry);
        }
        if research {
            self.run_research(req, destination);
        } else if pictures.is_empty() {
            self.run_text(req, destination);
        } else {
            self.run_text_as(req, destination, self.chosen.clone(), pictures);
        }
    }
    fn run_text(&mut self, req: store::Request, destination: inference::Endpoint) {
        self.run_text_as(req, destination, self.chosen.clone(), vec![]);
    }
    #[cfg(feature = "native-runtime")]
    fn chat_endpoint(&self, endpoint: inference::Endpoint) -> Result<inference::Endpoint> {
        let Some(db) = &self.local else {
            return Ok(endpoint);
        };
        let limit = db
            .chat_output_limit()
            .map_err(|_| "读取对话输出上限失败，请检查本机设置。")?;
        let (chat, _) = db.reasoning_efforts()?;
        Ok(endpoint.for_chat(limit).with_effort(chat, false))
    }
    #[cfg(feature = "native-runtime")]
    fn auxiliary_effort(&self) -> Result<inference::Effort> {
        self.local
            .as_ref()
            .map_or(Ok(inference::Effort::Low), |db| {
                db.reasoning_efforts().map(|(_, aux)| aux)
            })
    }
    #[cfg(feature = "native-runtime")]
    fn auxiliary_endpoint(&self) -> Result<inference::Endpoint> {
        Ok(self
            .active_endpoint()?
            .with_effort(self.auxiliary_effort()?, true))
    }
    fn run_text_as(
        &mut self,
        req: store::Request,
        destination: inference::Endpoint,
        model: String,
        pictures: Vec<inference::Picture>,
    ) {
        let ticket = req.ticket;
        if model == self.chosen && destination.base() == self.endpoint {
            self.cache.pending.insert(ticket);
        }
        #[cfg(feature = "native-runtime")]
        let destination = self.chat_endpoint(destination);
        let request_usage = self.request_usage;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            #[cfg(feature = "native-runtime")]
            let destination = match destination {
                Ok(endpoint) => endpoint,
                Err(e) => {
                    let _ = tx.send_blocking(Event::Done(ticket, Err(e)));
                    return;
                }
            };
            let result = destination.stream_content(
                &model,
                (req.messages, pictures),
                req.cancel,
                request_usage,
                None,
                |chunk| {
                    let _ = tx.send_blocking(Event::Chunk(ticket, chunk));
                },
            );
            let _ = tx.send_blocking(Event::Done(ticket, result));
        });
    }

    fn stop_selected(&mut self, cx: &mut Context<Self>) {
        #[cfg(feature = "native-runtime")]
        if let Some(public) = self
            .local
            .as_ref()
            .and_then(|db| db.public_id(db.selected).ok())
        {
            self.reap_workers(Some(&public));
        }
        if let Some(db) = &mut self.local {
            #[cfg(feature = "native-runtime")]
            let active = db.ticket_for(db.selected);
            if let Err(e) = db.stop_thread(db.selected) {
                self.notice = e;
            }
            #[cfg(feature = "native-runtime")]
            if let Some(ticket) = active {
                self.cache.pending.remove(&ticket);
                if let Ok(public) = db.public_id(db.selected) {
                    let _ = self.host.stop_progress(db, &public);
                }
                self.host.retire(ticket);
            }
            self.sync_list(false, cx);
            #[cfg(feature = "native-runtime")]
            self.update_menu();
            cx.notify();
        } else {
            self.stop(cx);
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(db) = &mut self.local {
            self.cache.pending.clear();
            if let Err(e) = db.stop() {
                self.notice = e
            }
            #[cfg(feature = "native-runtime")]
            {
                self.host.stop_loops(db, None);
                self.host.retire_all();
            }
        } else {
            let out = self.client.stop();
            self.dispatch(out);
        }
        #[cfg(feature = "native-runtime")]
        self.update_menu();
        self.sync_list(false, cx);
        cx.notify();
    }
    fn rename(&mut self, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value();
        if let Some(db) = &self.local {
            if let Err(e) = db.rename(&title) {
                self.notice = e;
                cx.notify();
                return;
            }
            #[cfg(feature = "native-runtime")]
            self.host.updated(db, db.selected);
            self.refresh(cx);
        } else {
            let out = self.client.rename(&title);
            self.dispatch(out);
        }
        self.close_panel();
        cx.notify();
    }
    fn remove(&mut self, delete: bool, w: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = self.stash(cx) {
            self.notice = e;
            return;
        }
        self.close_panel();
        if let Some(db) = &mut self.local {
            #[cfg(feature = "native-runtime")]
            let (prior, children) = match db.public_id(db.selected).and_then(|id| {
                self.host.ensure_removable(&id)?;
                db.ensure_parent_removable(db.selected)
                    .map_err(|_| "请先在父对话中停止子任务。".to_owned())?;
                Ok((id, db.removal_children(db.selected, delete)?))
            }) {
                Ok(id) => id,
                Err(e) => {
                    self.notice = e;
                    cx.notify();
                    return;
                }
            };
            if let Err(e) = if delete {
                db.delete()
            } else {
                db.archive(!self.archived)
            } {
                self.notice = e;
                cx.notify();
                return;
            }
            #[cfg(feature = "native-runtime")]
            {
                self.host.forget_thread(&prior);
                let mode = if delete {
                    "hard"
                } else if self.archived {
                    "restore"
                } else {
                    "archive"
                };
                self.host.workers_changed(db, children, mode);
                self.host.list_changed(db, prior, mode);
            }
            self.load_draft(w, cx);
            self.refresh(cx);
            self.sync_list(true, cx);
        } else if !delete {
            let out = if self.archived {
                self.client.restore()
            } else {
                self.client.archive()
            };
            self.dispatch(out);
        }
        cx.notify()
    }
}
// Packaged navigation may select a page without starting any work.
fn accepts_flag(name: &str, snapshot: bool, standalone: bool) -> bool {
    snapshot
        || (standalone
            && matches!(
                name,
                "--meeting" | "--jobs" | "--settings" | "settings" | "settings-ui"
            ))
}

fn flag(name: &str) -> bool {
    accepts_flag(
        name,
        cfg!(feature = "snapshot"),
        cfg!(feature = "standalone"),
    ) && std::env::args_os().any(|arg| arg == name)
}

fn data_path(get: impl Fn(&str) -> Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    let dir = |key| get(key).filter(|p| p.is_absolute());
    #[cfg(target_os = "macos")]
    let path = dir("HOME")?.join("Library/Application Support/CMspark Native");
    #[cfg(target_os = "windows")]
    let path = dir("LOCALAPPDATA")
        .or_else(|| dir("APPDATA"))?
        .join("CMspark Native");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let path = dir("XDG_DATA_HOME")
        .or_else(|| dir("HOME").map(|p| p.join(".local/share")))?
        .join("cmspark-native");
    Some(path)
}

fn setup() -> Mode {
    #[cfg(feature = "snapshot")]
    if cfg!(feature = "snapshot") {
        let mut db = Store::memory();
        if !flag("--empty") {
            db.set("model", "Qwen · 本机").unwrap();
            for (q, a) in [
                (
                    "把评审记录整理成行动清单",
                    "**周五前要完成的三件事**\n\n- 设计组补齐窄屏稿，周三评审。\n- 开发组验证登录后的首屏加载时间。\n- 产品组整理反馈，周五一起复盘。",
                ),
                ("整理产品发布会的开场白", "开场白"),
                ("提取访谈里的用户痛点", "用户反馈"),
                ("对比两份供应商报价", "报价对比"),
                ("十二月的工作安排", "计划"),
            ] {
                let req = db.begin(q, false).unwrap();
                db.delta(req.ticket, a);
                db.finish(req.ticket, Ok(())).unwrap();
                if db.selected == 5 {
                    db.pin().unwrap();
                }
                db.select(0).unwrap();
            }
        }
        #[cfg(feature = "native-runtime")]
        if flag("--assistant") && !flag("--empty") {
            let source = store::delivery::Origin::Conversation(db.public_id(1).unwrap());
            let input = db.material(source).unwrap();
            db.save_method(
                "每周项目跟进",
                "核对责任人、交付时间与遗漏事项。",
                &[input],
                false,
                &[],
            )
            .unwrap();
        }
        #[cfg(feature = "native-runtime")]
        if !flag("--empty") && (flag("--recent") || flag("--projects")) {
            for (idx, name) in ["产品设计", "用户研究", "团队协作"].iter().enumerate() {
                let (revision, _) = db.quick_projects().unwrap();
                let (project, _) = db.quick_create_project(name, revision).unwrap();
                let thread = db.public_id([1, 3, 5][idx]).unwrap();
                db.quick_set_project(&thread, Some(&project), revision + 1)
                    .unwrap();
            }
        }
        if flag("--chat") {
            db.select(1).unwrap();
            let r = db.begin("哪些事项还需要确认？", false).unwrap();
            db.delta(
                r.ticket,
                "还有两点需要确认。首屏加载时间的**验收标准**是多少？周五复盘由谁召集？",
            );
            db.finish(r.ticket, Ok(())).unwrap();
        }
        return Mode::Local(db);
    }
    {
        let host = std::env::current_exe()
            .ok()
            .is_some_and(|p| p.file_name().is_some_and(|s| s == "cmspark-desktop"))
            || std::env::args_os().any(|s| s == "--companion");
        if host && !cfg!(feature = "standalone") {
            return Mode::Linked(bridge::start().unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(1)
            }));
        }
        let Some(path) = data_path(|name| std::env::var_os(name).map(std::path::PathBuf::from))
        else {
            return Mode::Error("未找到可用的本机用户数据目录".into());
        };
        let db = Store::open(&path);
        #[cfg(feature = "standalone")]
        if db.is_err() && host::control::raise_existing(&path) {
            std::process::exit(0);
        }
        db.map(Mode::Local).unwrap_or_else(Mode::Error)
    }
}

actions!(
    native,
    [Quit, NewChat, FindChat, Preferences, ToggleSidebar]
);
#[cfg(all(target_os = "macos", feature = "native-runtime"))]
actions!(native, [CloseWorkspace]);

// Optional CI diagnostics only. Never emit paths, user settings or request data.
fn launch_mark(stage: &'static str) {
    if std::env::var_os("CMSPARK_LAUNCH_TRACE").is_some_and(|v| v == "1") {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        eprintln!(
            "desktop init {stage} {}ms",
            START
                .get_or_init(std::time::Instant::now)
                .elapsed()
                .as_millis()
        );
    }
}
fn main() {
    launch_mark("entry");
    #[cfg(all(feature = "standalone", any(target_os = "linux", windows)))]
    installer::command();
    #[cfg(feature = "native-runtime")]
    {
        if std::env::args_os()
            .nth(1)
            .is_some_and(|arg| arg == "--licenses")
        {
            print!("{}", audio_licenses::NOTICES);
            if !cfg!(target_os = "macos") {
                print!("{}", audio_licenses::PORTABLE);
            }
            return;
        }
        host::uploads::worker_entry();
        host::outbound::cli();
        host::control::cli();
    }
    #[cfg(feature = "native-runtime")]
    browser::run_worker_if_requested();
    let mode = setup();
    launch_mark("storage");
    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    if matches!(&mode, Mode::Local(_)) {
        menu::termination::install();
    }
    let application = gpui_kit::application();
    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    application.on_reopen(studio::reopen);
    application
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            launch_mark("application");
            gpui_kit::init(cx);
            launch_mark("components");
            component::set_locale("zh-CN");
            #[cfg(not(feature = "native-runtime"))]
            cx.on_action(|_: &Quit, cx| cx.quit());
            #[cfg(not(target_os = "macos"))]
            cx.bind_keys([
                KeyBinding::new("ctrl-q", Quit, None),
                KeyBinding::new("ctrl-n", NewChat, None),
                KeyBinding::new("ctrl-k", FindChat, None),
                KeyBinding::new("ctrl-,", Preferences, None),
                KeyBinding::new("ctrl-b", ToggleSidebar, None),
            ]);
            #[cfg(target_os = "macos")]
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-n", NewChat, None),
                KeyBinding::new("cmd-k", FindChat, None),
                KeyBinding::new("cmd-,", Preferences, None),
                KeyBinding::new("cmd-b", ToggleSidebar, None),
            ]);
            let snapshot = cfg!(feature = "snapshot");
            let narrow = flag("--narrow");
            let bounds = if narrow {
                size(px(460.), px(500.))
            } else {
                size(px(1110.), px(760.))
            };
            let dark = match &mode {
                Mode::Local(s) => s
                    .get("theme")
                    .ok()
                    .flatten()
                    .map(|s| s == "night")
                    .unwrap_or(cx.theme().is_dark()),
                _ => cx.theme().is_dark(),
            };
            ui::theme(if snapshot { flag("--dark") } else { dark }, cx);
            let options = WindowOptions {
                focus: !snapshot,
                show: !snapshot,
                // Match the Linux launcher's io.cmspark.Native.desktop icon.
                #[cfg(target_os = "linux")]
                app_id: Some("io.cmspark.Native".into()),
                titlebar: Some(TitlebarOptions {
                    title: Some("CMspark".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(19.), px(21.))),
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, bounds, cx))),
                window_min_size: Some(size(px(440.), px(460.))),
                ..Default::default()
            };
            launch_mark("window-request");
            let opened = gpui_kit::open_window(options, cx, move |w, cx| {
                launch_mark("window");
                let main = w.window_handle().window_id();
                cx.on_window_closed(move |cx, closed| {
                    if closed == main {
                        cx.quit()
                    }
                })
                .detach();
                cx.new(|cx| Workspace::new(mode, w, cx))
            });
            cx.spawn(async move |cx| {
                let (_window, _view) = opened.await.expect("无法打开 CMspark");
                launch_mark("ready");
                #[cfg(not(feature = "snapshot"))]
                cx.update(|cx| cx.activate(true));
                #[cfg(feature = "snapshot")]
                {
                    use gpui_kit::test::TestWindowExt;
                    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
                    std::fs::create_dir_all(&path).unwrap();
                    let file = path.join(format!(
                        "native{}.png",
                        std::env::args()
                            .skip(1)
                            .filter(|s| s.starts_with("--")
                                && s.chars().all(|c| c.is_ascii_alphabetic() || c == '-'))
                            .collect::<String>()
                    ));
                    #[cfg(feature = "native-runtime")]
                    if flag("--recent") || flag("--quick") {
                        cx.update(|cx| _view.update(cx, mini::chat::open));
                        for _ in 0..100 {
                            cx.background_executor()
                                .timer(Duration::from_millis(20))
                                .await;
                            if let Some(h) = cx.update(|cx| _view.read(cx).studio.quick.window) {
                                h.update(cx, |_, w, cx| {
                                    w.render_frame(cx);
                                    if flag("--recent") {
                                        w.click("quick-recent", cx);
                                    }
                                })
                                .unwrap();
                                cx.background_executor()
                                    .timer(Duration::from_millis(220))
                                    .await;
                                h.update(cx, |_, w, cx| {
                                    w.render_frame(cx);
                                    if flag("--recent") {
                                        assert!(w.find("quick-recent-list").visible());
                                        if flag("--chat") {
                                            w.click("quick-history-0", cx);
                                            w.render_frame(cx);
                                            assert!(w.find("quick-new").visible());
                                        }
                                    }
                                    if flag("--projects") {
                                        w.click("quick-project", cx);
                                        w.render_frame(cx);
                                        assert!(w.find("quick-project-back").visible());
                                    } else {
                                        assert!(w.find("quick-attach").visible());
                                        assert!(w.find("quick-voice").visible());
                                    }
                                    w.render_to_image().unwrap().save(&file).unwrap();
                                    w.remove_window();
                                })
                                .unwrap();
                                cx.update(|cx| cx.quit());
                                println!("{}", file.display());
                                return;
                            }
                        }
                        panic!("quick chat failed to open");
                    }
                    #[cfg(feature = "native-runtime")]
                    if flag("--mini") {
                        let (tx, _rx) = async_channel::bounded(2);
                        let mini = cx
                            .update(|cx| mini::open(ui::mascot(cx), tx, cx))
                            .await
                            .expect("Mini panel");
                        let target = if flag("--actions") || flag("--shot") {
                            cx.update(|cx| mini::preview(mini, flag("--shot"), cx))
                                .await
                        } else {
                            mini
                        };
                        cx.update_window(target, |_, w, cx| {
                            w.render_frame(cx);
                            w.render_to_image().unwrap().save(&file).unwrap();
                            if target != mini {
                                w.remove_window();
                            }
                        })
                        .unwrap();
                        cx.update(|cx| mini::close(mini, cx));
                        cx.update_window(_window, |_, w, cx| {
                            w.render_frame(cx);
                            cx.quit()
                        })
                        .unwrap();
                        println!("{}", file.display());
                        return;
                    }
                    cx.update_window(_window, |_, w, cx| {
                        w.render_frame(cx);
                        w.render_to_image().unwrap().save(&file).unwrap();
                        println!("{}", file.display());
                        cx.quit()
                    })
                    .unwrap();
                }
            })
            .detach()
        });
}
