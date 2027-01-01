//! CMspark Native. The authenticated host and the standalone notebook never share storage.
#![cfg_attr(
    all(windows, not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]

#[cfg(feature = "native-runtime")]
mod acp;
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
mod ime;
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
    Tasks,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    None,
    Models,
    #[cfg(feature = "native-runtime")]
    Projects,
    #[cfg(feature = "native-runtime")]
    Agents,
    More,
    Rename,
    Delete,
    #[cfg(feature = "native-runtime")]
    Trash,
    #[cfg(feature = "native-runtime")]
    UndoTrash,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Text,
    #[cfg(feature = "native-runtime")]
    Automatic,
    #[cfg(feature = "native-runtime")]
    PublicBrowse,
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
    PublicResearch(Option<Box<host::research::Checkpoint>>),
    #[cfg(feature = "native-runtime")]
    IsolatedCdp(Option<String>),
    #[cfg(feature = "native-runtime")]
    Chrome(host::desktop_web::WebTurn, bool),
    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    App(host::apps::control::AppTurn),
}

enum Event {
    #[cfg(feature = "native-runtime")]
    Research(u64, &'static str),
    #[cfg(feature = "native-runtime")]
    ResearchFrame(u64, u64, Value),
    #[cfg(feature = "native-runtime")]
    Task(u64, host::coordinator::TaskEvent),
    #[cfg(feature = "native-runtime")]
    TaskControlError {
        task_id: String,
        task_generation: u64,
        message: String,
    },
    #[cfg(feature = "native-runtime")]
    HumanViewUpdated,
    #[cfg(feature = "native-runtime")]
    StopTaskReconcile {
        task_id: String,
        task_generation: u64,
        ticket: Option<u64>,
        thread_row: Option<i64>,
        cleanup_error: Option<String>,
        attempt: u8,
    },
    #[cfg(feature = "native-runtime")]
    DoneRetry {
        ticket: u64,
        result: Result<Option<inference::CacheRead>>,
        attempt: u8,
    },
    #[cfg(feature = "native-runtime")]
    DrainHostRetry {
        thread_id: String,
        attempt: u8,
    },
    #[cfg(feature = "native-runtime")]
    #[cfg_attr(not(test), allow(dead_code))]
    FlushDeferredSettlements {
        attempt: u8,
    },
    #[cfg(feature = "native-runtime")]
    Diagnostic(Option<u64>, store::diagnostics::DiagnosticEvent),
    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    App(Box<host::apps::control::Proposal>),
    #[cfg(feature = "native-runtime")]
    Host(host::wire::Update),
    #[cfg(feature = "native-runtime")]
    Control(host::control::Request),
    #[cfg(feature = "native-runtime")]
    Outbound(Box<host::outbound::Request>),
    #[cfg(feature = "native-runtime")]
    PreflightBatch(host::PreflightBatchRequest),
    #[cfg(feature = "native-runtime")]
    RecheckDisclosure(host::RecheckDisclosureRequest),
    #[cfg(feature = "native-runtime")]
    Tool(host::ToolRequest),
    #[cfg(feature = "native-runtime")]
    IsolatedOpStart(
        u64,
        String,
        Arc<std::sync::Mutex<host::coordinator::runtime::IsolatedStartClaim>>,
        mpsc::Sender<Result<i64>>,
    ),
    #[cfg(feature = "native-runtime")]
    IsolatedOpStartRetry {
        ticket: u64,
        tool: String,
        claim: Arc<std::sync::Mutex<host::coordinator::runtime::IsolatedStartClaim>>,
        reply: mpsc::Sender<Result<i64>>,
        attempt: u8,
    },
    #[cfg(feature = "native-runtime")]
    ToolReceipt(u64, String, store::diagnostics::Outcome, Option<i64>),
    #[cfg(feature = "native-runtime")]
    Work(Box<runtime::Update>),
    #[cfg(feature = "native-runtime")]
    Menu(menu::Command),
    #[cfg(feature = "native-runtime")]
    MiniModelSettings,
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

pub(crate) const QUEUE_OVERFLOW_OUTPUT_LOSS: &str = "界面事件队列拥堵导致部分输出丢失，请重试。";

pub(crate) struct SettlementEnvelope {
    pub(crate) ticket: u64,
    pub(crate) expected_primary: u64,
    pub(crate) event: Event,
}

#[cfg(feature = "native-runtime")]
const TASK_EVENT_TICKET_BIT: u64 = 1u64 << 63;

fn primary_ticket_of(ev: &Event) -> Option<u64> {
    match ev {
        Event::Chunk(t, _) => Some(*t),
        #[cfg(feature = "native-runtime")]
        Event::ToolReceipt(t, ..) | Event::ResearchFrame(t, ..) => Some(*t),
        #[cfg(feature = "native-runtime")]
        Event::Task(t, _) => Some(*t | TASK_EVENT_TICKET_BIT),
        _ => None,
    }
}

fn done_ticket_of(ev: &Event) -> Option<u64> {
    match ev {
        Event::Done(t, _) => Some(*t),
        #[cfg(feature = "native-runtime")]
        Event::Task(t, host::coordinator::TaskEvent::StreamEnded { .. }) => {
            Some(*t | TASK_EVENT_TICKET_BIT)
        }
        _ => None,
    }
}

/// Sequence-aware per-ticket settlement scheduler shared by `Workspace`'s pump
/// and multi-worker adversarial ordering tests (R8-P1-01): guarantees every
/// worker's fallback `ToolReceipt`/`Done` runs strictly AFTER all earlier
/// primary `Chunk`/`ResearchFrame`/`ToolReceipt` events for that same ticket,
/// while releasing already-ready tickets immediately even under continuous
/// primary queue pressure from other tickets.
#[derive(Default)]
pub(crate) struct SettlementScheduler {
    received_primary: HashMap<u64, u64>,
    held: Vec<SettlementEnvelope>,
}

impl SettlementScheduler {
    pub(crate) fn push_settlement(&mut self, env: SettlementEnvelope) {
        self.held.push(env);
    }

    pub(crate) fn on_primary(&mut self, ev: Event, out: &mut Vec<Event>) {
        let primary_ticket = primary_ticket_of(&ev);
        let done_ticket = done_ticket_of(&ev);
        out.push(ev);
        if let Some(t) = primary_ticket {
            *self.received_primary.entry(t).or_default() += 1;
        }
        if let Some(t) = done_ticket {
            self.received_primary.remove(&t);
        }
        self.release_ready(out);
    }

    pub(crate) fn release_ready(&mut self, out: &mut Vec<Event>) {
        let mut blocked_tickets = std::collections::HashSet::new();
        let mut remaining = Vec::with_capacity(self.held.len());
        for env in std::mem::take(&mut self.held) {
            if blocked_tickets.contains(&env.ticket) {
                remaining.push(env);
                continue;
            }
            let seen = self.received_primary.get(&env.ticket).copied().unwrap_or(0);
            if seen >= env.expected_primary {
                if let Some(t) = done_ticket_of(&env.event) {
                    self.received_primary.remove(&t);
                }
                out.push(env.event);
            } else {
                blocked_tickets.insert(env.ticket);
                remaining.push(env);
            }
        }
        self.held = remaining;
    }

    #[cfg(test)]
    pub(crate) fn held_len(&self) -> usize {
        self.held.len()
    }

    #[cfg(test)]
    pub(crate) fn tracked_primary_len(&self) -> usize {
        self.received_primary.len()
    }
}

/// Guaranteed causal terminal/settlement delivery (`Event::Done`,
/// `Event::ToolReceipt`, `Event::ResearchFrame` tool results): attempts the
/// primary bounded FIFO queue first (preserving causal order and test swaps),
/// and if the primary queue remains saturated past `deadline` (or an earlier
/// settlement for this ticket already used fallback), delivers onto the
/// unbounded settlement channel stamped with `primary_sent` so `pump` never
/// executes it before earlier primary events for the same ticket (R8-P1-01).
pub(crate) fn send_guaranteed_settlement(
    primary: &async_channel::Sender<Event>,
    settlement: &async_channel::Sender<SettlementEnvelope>,
    ticket: u64,
    primary_sent: &std::cell::Cell<u64>,
    used_fallback: &std::cell::Cell<bool>,
    mut msg: Event,
    deadline: std::time::Instant,
) -> std::result::Result<(), &'static str> {
    if used_fallback.get() {
        return settlement
            .try_send(SettlementEnvelope {
                ticket,
                expected_primary: primary_sent.get(),
                event: msg,
            })
            .map_err(|_| "窗口已关闭");
    }
    loop {
        match primary.try_send(msg) {
            Ok(()) => {
                primary_sent.set(primary_sent.get().saturating_add(1));
                return Ok(());
            }
            Err(async_channel::TrySendError::Closed(returned)) => {
                used_fallback.set(true);
                return settlement
                    .try_send(SettlementEnvelope {
                        ticket,
                        expected_primary: primary_sent.get(),
                        event: returned,
                    })
                    .map_err(|_| "窗口已关闭");
            }
            Err(async_channel::TrySendError::Full(returned)) => {
                let now = std::time::Instant::now();
                if now >= deadline {
                    used_fallback.set(true);
                    return settlement
                        .try_send(SettlementEnvelope {
                            ticket,
                            expected_primary: primary_sent.get(),
                            event: returned,
                        })
                        .map_err(|_| "窗口已关闭");
                }
                msg = returned;
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(remaining.min(std::time::Duration::from_millis(5)));
            }
        }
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
    #[cfg(feature = "native-runtime")]
    takeover_input: Entity<InputState>,
    #[cfg(feature = "native-runtime")]
    takeover_input_owner: Option<(String, u64)>,
    #[cfg(feature = "native-runtime")]
    takeover_viewport_bounds: Arc<std::sync::Mutex<Option<gpui_kit::Bounds<gpui_kit::Pixels>>>>,
    deferred_flush_scheduled: bool,
    deferred_flush_task: Option<Task<()>>,
    #[cfg(feature = "native-runtime")]
    reply_checkpoint: Option<Task<()>>,
    #[cfg(test)]
    pub(crate) quit_accepted_for_test: bool,
    local: Option<Store>,
    client: companion::Companion,
    plain_enter: bool,
    socket: Option<mpsc::Sender<Value>>,
    tx: async_channel::Sender<Event>,
    settlement_tx: async_channel::Sender<SettlementEnvelope>,
    drafts: HashMap<String, String>,
    rows: Vec<store::Thread>,
    archived: bool,
    #[cfg(feature = "native-runtime")]
    trash: ui::recycle::Trash,
    page: Page,
    panel: Panel,
    #[cfg(feature = "native-runtime")]
    library_tab: ui::templates::Tab,
    #[cfg(feature = "native-runtime")]
    delivery_editor: ui::delivery::Editor,
    collapsed: bool,
    drawer: bool,
    hide_meetings_sidebar: bool,
    history_view: ui::history_view::State,
    #[cfg(feature = "native-runtime")]
    evidence_drawer_target: Option<ui::evidence_drawer::DrawerTarget>,
    #[cfg(feature = "native-runtime")]
    evidence_drawer_dismissed: Option<(String, u64)>,
    #[cfg(feature = "native-runtime")]
    evidence_preview_opt_in: Option<(String, u64)>,
    #[cfg(feature = "native-runtime")]
    evidence_sources_expanded: Option<String>,
    #[cfg(feature = "native-runtime")]
    inline_steps_collapsed: std::collections::HashSet<String>,
    search: Entity<InputState>,
    history_find: Option<ui::history::Find>,
    title: Entity<InputState>,
    base: Entity<InputState>,
    key: Entity<InputState>,
    model: Entity<InputState>,
    model_query: Entity<InputState>,
    #[cfg(feature = "native-runtime")]
    project_picker: Option<ui::composer_projects::Picker>,
    #[cfg(feature = "native-runtime")]
    filtered_project: Option<(i64, String)>,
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
    focus_handle: FocusHandle,
    tasks_scroll: gpui_kit::ScrollHandle,
    list: Entity<MessageScrollerState>,
    cat: Arc<RenderImage>,
    notice: String,
    _subs: Vec<Subscription>,
    _pump: Task<()>,
    unread_draft: bool,
    draft_taints: store::taints::TaintSet,
    disconnected: bool,
    committed_search: gpui_kit::SharedString,
    debounce: Option<Task<()>>,
    save: Option<Task<()>>,
}
enum Mode {
    Local(Box<Store>),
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
            Mode::Local(s) => (Some(*s), None, String::new()),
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
        let hide_meetings_sidebar = pref("hide_meetings_sidebar").as_deref() == Some("on");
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
        let mut connection_state = connection::State::new(base.read(cx).value());
        // Only the saved loopback connection qualifies for on-demand discovery.
        connection_state.discover_on_open = local.is_some() && !chosen.is_empty();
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
        #[cfg(feature = "native-runtime")]
        let takeover_input =
            cx.new(|cx| InputState::new(w, cx).placeholder("在接管的隔离目标中输入文本…"));
        let editor = cx.weak_entity();
        let settings = cx.weak_entity();
        let picker = cx.weak_entity();
        #[allow(unused_mut)]
        let mut subs = vec![
            ime::protect(&input, cx),
            ime::observe(&input, cx),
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
                        InputEvent::Change => {
                            if s.notice == ime::FINISH {
                                s.notice.clear();
                            }
                            s.draft_later(cx);
                        }
                        _ => {}
                    }
                    cx.notify()
                });
            }),
            cx.subscribe(&search, |s, field, e, cx| {
                if matches!(e, InputEvent::Change) {
                    let input = field.read(cx);
                    if input.is_composing() {
                        return;
                    }
                    s.committed_search = input.value();
                    s.history_find = None;
                    // Committed local edits can run on the next UI turn. The
                    // store narrows a growing phrase to previous candidates.
                    // Replacing this task coalesces edits queued in one turn.
                    let immediate = s.local.is_some();
                    s.debounce = Some(cx.spawn(async move |this, cx| {
                        if !immediate {
                            cx.background_executor()
                                .timer(Duration::from_millis(160))
                                .await;
                        }
                        let _ = this.update(cx, |s, cx| {
                            s.debounce = None;
                            if s.local.is_none() || s.history_query_pending(cx) {
                                s.refresh(cx);
                            }
                            cx.notify()
                        });
                    }));
                    cx.notify();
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
            w.subscribe(&model_query, cx, move |_, e: &InputEvent, w, cx| {
                let _ = picker.update(cx, |s, cx| {
                    if s.panel != Panel::Models {
                        return;
                    }
                    match e {
                        InputEvent::Change => cx.notify(),
                        InputEvent::PressEnter {
                            shift: false,
                            secondary: false,
                        } => s.confirm_model_query(w, cx),
                        _ => {}
                    }
                });
            }),
            cx.subscribe(&title, |s, _, e, cx| {
                if matches!(e, InputEvent::PressEnter { .. }) {
                    s.rename(cx)
                }
            }),
            cx.on_release(|s, cx| {
                #[cfg(feature = "native-runtime")]
                s.host.coordinator.clear_event_sinks();
                let _ = s.stash(cx);
                #[cfg(feature = "native-runtime")]
                s.stash_mini_on_teardown();
            }),
            cx.on_app_quit(|s, cx| {
                s.perform_app_quit_cleanup(cx);
                async {}
            }),
        ];
        let (tx, rx) = async_channel::bounded(256);
        let (settlement_tx, settlement_rx) = async_channel::unbounded::<SettlementEnvelope>();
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
            let mut scheduler = SettlementScheduler::default();
            loop {
                let mut batch = Vec::new();
                while let Ok(env) = settlement_rx.try_recv() {
                    scheduler.push_settlement(env);
                }
                scheduler.release_ready(&mut batch);
                while batch.len() < 128
                    && let Ok(ev) = rx.try_recv()
                {
                    while let Ok(env) = settlement_rx.try_recv() {
                        scheduler.push_settlement(env);
                    }
                    scheduler.on_primary(ev, &mut batch);
                }
                if batch.is_empty() {
                    let mut p = std::pin::pin!(rx.recv());
                    let mut s = std::pin::pin!(settlement_rx.recv());
                    let mut p_closed = false;
                    let mut s_closed = false;
                    enum Next {
                        Primary(Event),
                        Settlement(SettlementEnvelope),
                        Closed,
                    }
                    let next = std::future::poll_fn(|cx| {
                        use std::future::Future;
                        use std::task::Poll;
                        if !p_closed {
                            match p.as_mut().poll(cx) {
                                Poll::Ready(Ok(e)) => return Poll::Ready(Next::Primary(e)),
                                Poll::Ready(Err(_)) => p_closed = true,
                                Poll::Pending => {}
                            }
                        }
                        if !s_closed {
                            match s.as_mut().poll(cx) {
                                Poll::Ready(Ok(env)) => {
                                    return Poll::Ready(Next::Settlement(env));
                                }
                                Poll::Ready(Err(_)) => s_closed = true,
                                Poll::Pending => {}
                            }
                        }
                        if p_closed && s_closed {
                            Poll::Ready(Next::Closed)
                        } else {
                            Poll::Pending
                        }
                    })
                    .await;
                    match next {
                        Next::Primary(ev) => {
                            while let Ok(env) = settlement_rx.try_recv() {
                                scheduler.push_settlement(env);
                            }
                            scheduler.on_primary(ev, &mut batch);
                        }
                        Next::Settlement(env) => {
                            scheduler.push_settlement(env);
                            while let Ok(more) = settlement_rx.try_recv() {
                                scheduler.push_settlement(more);
                            }
                            scheduler.release_ready(&mut batch);
                            while batch.len() < 128
                                && let Ok(ev) = rx.try_recv()
                            {
                                scheduler.on_primary(ev, &mut batch);
                            }
                        }
                        Next::Closed => break,
                    }
                    while batch.len() < 128
                        && let Ok(ev) = rx.try_recv()
                    {
                        while let Ok(env) = settlement_rx.try_recv() {
                            scheduler.push_settlement(env);
                        }
                        scheduler.on_primary(ev, &mut batch);
                    }
                }
                if batch.is_empty() {
                    continue;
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
        let rows = rows.unwrap_or_default().unwrap_or_default();
        let history_view = ui::history_view::State::new(pref("history_view").as_deref(), &rows);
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
            host: host::Host::new(local.as_ref()),
            #[cfg(feature = "native-runtime")]
            visual_preview: ui::visual_preview::Preview::new(local.as_ref(), w, cx),
            #[cfg(feature = "native-runtime")]
            tabs: Default::default(),
            #[cfg(feature = "native-runtime")]
            studio,
            #[cfg(feature = "native-runtime")]
            task_models: None,
            #[cfg(feature = "native-runtime")]
            takeover_input,
            #[cfg(feature = "native-runtime")]
            takeover_input_owner: None,
            #[cfg(feature = "native-runtime")]
            takeover_viewport_bounds: Arc::new(std::sync::Mutex::new(None)),
            deferred_flush_scheduled: false,
            deferred_flush_task: None,
            #[cfg(feature = "native-runtime")]
            reply_checkpoint: None,
            #[cfg(test)]
            quit_accepted_for_test: false,
            local,
            socket,
            tx,
            settlement_tx,
            client,
            plain_enter,
            drafts: HashMap::new(),
            rows,
            history_view,
            page: if standalone && flag("--meeting") {
                Page::Meetings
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
            #[cfg(feature = "native-runtime")]
            trash: ui::recycle::Trash::default(),
            collapsed: false,
            drawer: false,
            hide_meetings_sidebar,
            #[cfg(feature = "native-runtime")]
            evidence_drawer_target: None,
            #[cfg(feature = "native-runtime")]
            evidence_drawer_dismissed: None,
            #[cfg(feature = "native-runtime")]
            evidence_preview_opt_in: None,
            #[cfg(feature = "native-runtime")]
            evidence_sources_expanded: None,
            #[cfg(feature = "native-runtime")]
            inline_steps_collapsed: std::collections::HashSet::new(),
            search,
            history_find: None,
            title,
            base,
            key,
            model,
            model_query,
            #[cfg(feature = "native-runtime")]
            project_picker: None,
            #[cfg(feature = "native-runtime")]
            filtered_project: None,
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
            focus_handle: cx.focus_handle().tab_stop(false),
            tasks_scroll: gpui_kit::ScrollHandle::new(),
            list: cx.new(|cx| MessageScrollerState::new(0, cx).with_uniform_item_height(px(116.))),
            cat,
            notice,
            _subs: subs,
            _pump: pump,
            unread_draft: false,
            draft_taints: store::taints::TaintSet::public(),
            disconnected: false,
            committed_search: Default::default(),
            debounce: None,
            save: None,
        };
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        if independent && flag("--tools") {
            app.studio.tools.show = true
        }
        #[cfg(feature = "native-runtime")]
        if standalone && flag("--browser") {
            app.host.task_mode = host::coordinator::TaskMode::PublicBrowse;
        }
        #[cfg(feature = "native-runtime")]
        {
            app.sync_research_flags_and_schedule(cx);
            app.ensure_deferred_flush_if_needed(cx);
            app.start_activity_watch(cx);
            app.start_control();
            launch_mark("workspace");
        }
        #[cfg(all(feature = "native-runtime", not(feature = "snapshot")))]
        {
            app.restore_host(cx);
            app.restore_mini(w, cx);
            app.restore_delivery(w, cx);
        }
        #[cfg(all(feature = "native-runtime", feature = "snapshot"))]
        if flag("--assistant")
            && app.page == Page::Tasks
            && let Some(saved) = &app.studio.plans.active
        {
            app.open_plan(saved.id, w, cx);
        }
        #[cfg(not(feature = "native-runtime"))]
        {
            let owner = cx.entity().downgrade();
            w.on_window_should_close(cx, move |_, cx| {
                owner
                    .update(cx, |s, cx| s.try_close_without_native_runtime(cx))
                    .unwrap_or(true)
            });
            let owner_quit = cx.entity().downgrade();
            let main_handle = w.window_handle();
            App::on_action(cx, move |_: &Quit, cx| {
                let owner = owner_quit.clone();
                cx.defer(move |cx| {
                    let allow = main_handle
                        .update(cx, |_, _, cx| {
                            owner
                                .update(cx, |s, cx| s.try_close_without_native_runtime(cx))
                                .unwrap_or(true)
                        })
                        .unwrap_or(true);
                    if allow {
                        cx.quit();
                    }
                });
            });
            app.ensure_deferred_flush_if_needed(cx);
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
    #[cfg(feature = "native-runtime")]
    pub(crate) fn has_active_model_work(&self) -> bool {
        self.busy()
            || self.studio.runtime.has_model_jobs()
            || self.host.meetings.assistant_busy()
            || self.host.has_auxiliary_model_work()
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
    #[cfg(feature = "native-runtime")]
    fn checkpoint_replies_later(&mut self, cx: &mut Context<Self>) {
        if self.reply_checkpoint.is_some() {
            return;
        }
        // A single timer shared by every stream. New tokens never postpone it,
        // and a stalled stream still gets a checkpoint after its last token.
        self.reply_checkpoint = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let retry = this.update(cx, |s, cx| {
                    if !s.studio.quitting
                        && let Some(db) = &mut s.local
                    {
                        match db.checkpoint_replies() {
                            Ok(true) => return true,
                            Err(_) if s.notice.is_empty() => {
                                s.notice =
                                    "暂时无法保存生成中的回复，意外退出可能丢失部分内容。".into();
                                cx.notify();
                            }
                            _ => {}
                        }
                    }
                    s.reply_checkpoint = None;
                    false
                });
                if !matches!(retry, Ok(true)) {
                    break;
                }
            }
        }));
    }
    fn draft_later(&mut self, cx: &mut Context<Self>) {
        if self.local.is_some() && !self.input.read(cx).is_composing() {
            // Change is emitted only for committed text. Keep its cheap rope
            // snapshot in case the next composition begins before the timer.
            let committed = self.input.read(cx).text().clone();
            self.save = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                let _ = this.update(cx, |s, cx| {
                    let saved = if s.input.read(cx).is_composing() {
                        s.stash_text(&committed.to_string())
                    } else {
                        s.stash(cx)
                    };
                    if let Err(e) = saved {
                        s.notice = e;
                        cx.notify()
                    }
                });
            }));
        }
    }
    fn stash(&mut self, cx: &App) -> Result<()> {
        if self.input.read(cx).is_composing() {
            return Err(ime::FINISH.into());
        }
        self.stash_text(&self.input.read(cx).value())
    }
    fn stash_text(&mut self, text: &str) -> Result<()> {
        // NEVER clear `self.draft_taints` merely because the live editor is
        // temporarily empty: the GPUI undo stack still holds prior private text
        // until `set_input` (calling `set_value` -> `undo_manager.clear()`) or
        // `load_draft` explicitly resets the editor (R3-P0-01).
        if let Some(db) = &self.local {
            if !self.unread_draft {
                #[cfg(feature = "native-runtime")]
                let background = self.background_web_selected();
                #[cfg(not(feature = "native-runtime"))]
                let background = false;
                db.save_editor_draft(text, &self.draft_taints, background)?;
            }
        } else if self.linked() {
            self.drafts.insert(self.id(), text.to_string());
        }
        Ok(())
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn mark_draft_taints(&mut self, taints: &store::taints::TaintSet) {
        if taints.is_public() {
            return;
        }
        self.draft_taints.union_with(taints);
        if let Some(db) = &self.local
            && let Err(e) = db.mark_draft_taints_for(db.selected, &self.draft_taints)
        {
            self.notice = e;
        }
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn mark_draft_private(&mut self) {
        self.mark_draft_taints(&store::taints::TaintSet::singleton(
            store::taints::TaintClass::PrivateLocal,
        ));
    }
    fn set_input(&mut self, text: String, w: &mut Window, cx: &mut Context<Self>) {
        self.save = None;
        if text.is_empty() {
            self.draft_taints = store::taints::TaintSet::public();
        }
        self.input.update(cx, |i, cx| {
            i.set_value(text, w, cx);
            if self.page == Page::Chat {
                i.focus(w, cx);
            }
        });
    }
    // set_value leaves a multiline input at the start. Only move to the end
    // on restoration or explicit append, never when refocusing a live draft.
    fn reveal_draft_end(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            use component::input::RopeExt;
            let end = input.text().offset_to_position(input.text().len());
            input.set_cursor_position(end, w, cx);
            // The previous layout may belong to a different conversation.
            // GPUI clamps this offset to the wrapped content on the next layout.
            input.set_scroll_y_f64(f64::from(f32::MIN), cx);
        });
    }
    fn load_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.save = None;
        self.unread_draft = false;
        let (value, background) = if let Some(db) = &self.local {
            db.draft_and_window().unwrap_or_else(|e| {
                self.unread_draft = true;
                self.notice = e;
                (String::new(), false)
            })
        } else {
            (
                self.drafts.get(&self.id()).cloned().unwrap_or_default(),
                false,
            )
        };
        let empty = value.is_empty();
        self.set_input(value, w, cx);
        #[cfg(feature = "native-runtime")]
        if background && !empty && !self.linked() {
            self.select_background_window();
        }
        #[cfg(not(feature = "native-runtime"))]
        let _ = background;
        if !empty {
            self.reveal_draft_end(w, cx);
        }
        self.draft_taints = if empty {
            store::taints::TaintSet::public()
        } else if let Some(db) = &self.local {
            db.draft_taints()
                .unwrap_or_else(|_| store::taints::TaintSet::unknown_legacy())
        } else {
            store::taints::TaintSet::public()
        };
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
    pub(crate) fn receive(&mut self, e: Event, w: &mut Window, cx: &mut Context<Self>) {
        // Run the non-blocking disconnect cancellation sweep before ANY event
        // (including `Event::Diagnostic`, `Event::ToolReceipt`, `Event::Chunk`,
        // `Event::Done`, or `Event::Host`) can enter SQLite contention (`R17-P1-06`).
        #[cfg(feature = "native-runtime")]
        if !self.studio.quitting {
            self.sweep_disconnected_cancels(None);
        }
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
            Event::IsolatedOpStart(ticket, tool, claim, reply) => {
                self.handle_isolated_op_start(ticket, tool, claim, reply, 0, cx);
            }
            #[cfg(feature = "native-runtime")]
            Event::IsolatedOpStartRetry {
                ticket,
                tool,
                claim,
                reply,
                attempt,
            } => {
                self.handle_isolated_op_start(ticket, tool, claim, reply, attempt, cx);
            }
            #[cfg(feature = "native-runtime")]
            Event::ToolReceipt(ticket, name, outcome, op_id) => {
                // If Stop already won the `IsolatedOpLedger` transition and claimed
                // `UncertainClaimed` before the worker published a verified outcome,
                // preserve durable uncertainty unless `NotDispatched` mathematically proves
                // the operation never crossed the browser boundary (`R5-P1-02`).
                let effective_outcome = match op_id {
                    Some(id)
                        if outcome != store::diagnostics::Outcome::NotDispatched
                            && self.host.op_ledger.is_uncertain_claimed(id) =>
                    {
                        store::diagnostics::Outcome::Unknown
                    }
                    _ => outcome,
                };
                if let Some(id) = op_id
                    && effective_outcome != store::diagnostics::Outcome::Unknown
                {
                    self.host.op_ledger.remove_op(id);
                }
                let mut extra_taints = None;
                let mut schedule_deferred_flush = false;
                if let Some(db) = &mut self.local {
                    if let Some(id) = op_id {
                        extra_taints = db.take_op_extra_taints(id);
                    }
                    let recorded = match op_id {
                        Some(id) => {
                            let res = db.with_nonblocking_busy_timeout(|db| {
                                db.finish_operation_by_id(id, ticket, &name, effective_outcome)
                            });
                            if res.is_err()
                                && effective_outcome != store::diagnostics::Outcome::Unknown
                            {
                                db.defer_verified_settlement(id, &name, effective_outcome);
                                schedule_deferred_flush = true;
                            }
                            res
                        }
                        None => Ok(()),
                    };
                    if let Some(id) = op_id
                        && effective_outcome == store::diagnostics::Outcome::Unknown
                        && recorded.is_ok()
                    {
                        // Durable `operation_uncertain` is now persisted in SQLite,
                        // so removing the in-memory `UncertainClaimed` guard is safe (`R8-P0-05`).
                        self.host.op_ledger.remove_op(id);
                    }
                    let mut retain_op_task_mapping = false;
                    if recorded.is_ok()
                        && effective_outcome == store::diagnostics::Outcome::NotDispatched
                        && let Some(id) = op_id
                    {
                        match db.with_nonblocking_busy_timeout(|db| {
                            db.refresh_after_not_dispatched_reconcile(id)
                        }) {
                            Ok(Some((_line, false))) => {
                                if let Some(tid) = self.host.op_coordinator_task(id).or_else(|| {
                                    self.host.ticket_coordinator_tasks.get(&ticket).cloned()
                                }) {
                                    self.host
                                        .coordinator
                                        .clear_outcome_unknown_if_reconciled(&tid);
                                }
                            }
                            Ok(Some((_, true))) | Ok(None) => {}
                            Err(_) => {
                                // Transient SQLite read contention (`R9-P1-02`): requeue the
                                // committed `NotDispatched` op_id and keep its immutable
                                // `op_id -> task_id` mapping until refresh succeeds!
                                db.requeue_committed_deferred_not_dispatched(id);
                                retain_op_task_mapping = true;
                                schedule_deferred_flush = true;
                            }
                        }
                    }
                    if recorded.is_ok()
                        && !retain_op_task_mapping
                        && let Some(id) = op_id
                    {
                        self.host.remove_op_coordinator_task(id);
                    }
                    let success =
                        recorded.is_ok() && effective_outcome == store::diagnostics::Outcome::Ok;
                    let receipt_res = db.with_nonblocking_busy_timeout(|db| {
                        self.host.receipt(db, ticket, &name, success)
                    });
                    if let Err(e) = recorded.and(receipt_res) {
                        self.notice = e;
                    }
                }
                self.reconcile_committed_deferred_not_dispatched(cx);
                if schedule_deferred_flush {
                    self.schedule_deferred_settlement_flush(0, cx);
                }
                self.host.settle_coordinator_tool_receipt(
                    ticket,
                    &name,
                    effective_outcome,
                    op_id,
                    extra_taints,
                );
            }
            #[cfg(feature = "native-runtime")]
            Event::TaskControlError {
                task_id,
                task_generation,
                message,
            } => {
                self.host.coordinator.record_control_error(
                    &task_id,
                    Some(task_generation),
                    message.clone(),
                );
                // Display control error in global notice ONLY when BOTH the originating task
                // AND its exact generation are currently selected (`R5-P2-06`, `R6-P2-03`)!
                if self
                    .selected_isolated_task_view()
                    .is_some_and(|v| v.task_id == task_id && v.task_generation == task_generation)
                {
                    self.notice = message;
                }
                cx.notify();
            }
            #[cfg(feature = "native-runtime")]
            Event::HumanViewUpdated => {
                cx.notify();
            }
            #[cfg(feature = "native-runtime")]
            Event::StopTaskReconcile {
                task_id,
                task_generation,
                ticket,
                thread_row,
                cleanup_error,
                attempt,
            } => {
                let mut retry_needed = false;
                if let (Some(db), Some(tk)) = (self.local.as_mut(), ticket) {
                    let row = thread_row.or_else(|| {
                        db.active_ticket_threads()
                            .into_iter()
                            .find_map(|(t, r)| (t == tk).then_some(r))
                    });
                    if let Some(row) = row {
                        let line_id = db.line_for_ticket(tk);
                        let mark_failed = db.with_nonblocking_busy_timeout(|db| {
                            self.host.reconcile_isolated_ops_for_stop(db, Some(tk))
                        });
                        match db.try_finish_nonblocking_outcome(tk, Err("已停止生成".into())) {
                            Ok(outcome) => {
                                if outcome.committed() {
                                    let uncertain = mark_failed
                                        || matches!(
                                            outcome,
                                            store::FinishOutcome::CommittedOutcomeUnknown
                                        )
                                        || self.host.op_ledger.has_uncertain_for_ticket(tk);
                                    let authoritative_target =
                                        db.with_nonblocking_busy_timeout(|db| {
                                            let target = if uncertain {
                                                line_id.and_then(|line| {
                                                    db.uncertain_operation_target_result(line).ok()
                                                })
                                            } else {
                                                None
                                            };
                                            if let Ok(public) = db.public_id(row) {
                                                let _ = self.host.stop_progress(db, &public);
                                            }
                                            target
                                        });
                                    self.cache.pending.remove(&tk);
                                    if mark_failed {
                                        // Durable uncertainty write failed -> preserve in-memory
                                        // `UncertainClaimed` guard (`R8-P0-05`).
                                        self.host.op_ledger.clear_settled_for_ticket(tk);
                                    } else {
                                        self.host.op_ledger.clear_ticket(tk);
                                    }
                                    self.host.retire_uncertain_with_target(
                                        tk,
                                        uncertain,
                                        authoritative_target,
                                    );
                                    self.sync_list(false, cx);
                                    self.update_menu();
                                } else {
                                    // Predecessor ticket was already settled earlier (e.g. by
                                    // `Event::Done`): NEVER call `stop_progress` on `row`,
                                    // which could now belong to a successor task (`R6-P1-08`)!
                                    self.cache.pending.remove(&tk);
                                    self.host.op_ledger.clear_settled_for_ticket(tk);
                                }
                            }
                            Err(store::NonblockingFinishError::Busy(_)) if attempt < 120 => {
                                // Active run retained untouched in `Store::runs` & zero
                                // false quarantine; retry off-thread (`R6-P1-05`)!
                                retry_needed = true;
                            }
                            Err(store::NonblockingFinishError::Busy(e)) => {
                                // Retry window exhausted on transient contention (`R11-P1-04`):
                                // queue durable `PendingTerminalRepair` instead of stranding a
                                // zero-mutation `'live'` row permanently quarantined!
                                let pub_opt = db.run_public_id(tk).map(str::to_owned);
                                let has_in_flight_ext = pub_opt
                                    .as_deref()
                                    .is_some_and(|p| self.host.in_flight_side_effect(p).is_some());
                                let expected_loop_gen = pub_opt
                                    .as_deref()
                                    .and_then(|p| self.host.take_loop_generation_for_stop(p));
                                let has_uncertain = mark_failed
                                    || has_in_flight_ext
                                    || line_id.is_some_and(|line| {
                                        db.has_dispatched_or_uncertain_for_line_nonblocking(line)
                                    })
                                    || self.host.op_ledger.has_uncertain_for_ticket(tk);
                                let coord_tid =
                                    (!task_id.is_empty()).then_some(task_id.clone()).or_else(
                                        || self.host.ticket_coordinator_tasks.get(&tk).cloned(),
                                    );
                                db.queue_terminal_repair_for_busy_stop(
                                    tk,
                                    coord_tid,
                                    expected_loop_gen,
                                );
                                self.cache.pending.remove(&tk);
                                self.host.research_status.remove(&tk);
                                // Preserve Stop-claimed `UncertainClaimed` entries in `op_ledger`
                                // so a late `Ok` receipt can NEVER overwrite an unresolved op (`R8-P0-05`)!
                                self.host.op_ledger.clear_settled_for_ticket(tk);
                                self.host
                                    .retire_uncertain_with_target(tk, has_uncertain, None);
                                if !task_id.is_empty() {
                                    self.host.coordinator.record_control_error(
                                        &task_id,
                                        Some(task_generation),
                                        e.clone(),
                                    );
                                }
                                if task_id.is_empty()
                                    || self.selected_isolated_task_view().is_some_and(|v| {
                                        v.task_id == task_id && v.task_generation == task_generation
                                    })
                                {
                                    self.notice = e;
                                }
                                self.sync_list(false, cx);
                                self.update_menu();
                            }
                            Err(store::NonblockingFinishError::Fatal(e)) => {
                                db.retire_failed_finish_ticket(tk);
                                self.cache.pending.remove(&tk);
                                // Exhausted SQLite retries -> MUST preserve Stop-claimed
                                // `UncertainClaimed` entries in `op_ledger` so a late `Ok`
                                // receipt can NEVER overwrite an unresolved op (`R8-P0-05`)!
                                self.host.op_ledger.clear_settled_for_ticket(tk);
                                self.host.retire_uncertain_with_target(tk, true, None);
                                if !task_id.is_empty() {
                                    self.host.coordinator.record_control_error(
                                        &task_id,
                                        Some(task_generation),
                                        e.clone(),
                                    );
                                }
                                if task_id.is_empty()
                                    || self.selected_isolated_task_view().is_some_and(|v| {
                                        v.task_id == task_id && v.task_generation == task_generation
                                    })
                                {
                                    self.notice = e;
                                }
                                self.sync_list(false, cx);
                                self.update_menu();
                            }
                        }
                    } else {
                        db.with_nonblocking_busy_timeout(|db| {
                            self.host.flush_verified_isolated_ops(db, Some(tk));
                        });
                        self.host.op_ledger.clear_settled_for_ticket(tk);
                    }
                }
                self.reconcile_committed_deferred_not_dispatched(cx);
                self.ensure_deferred_flush_if_needed(cx);
                if retry_needed {
                    let settlement_tx = self.settlement_tx.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(25));
                        let _ = settlement_tx.try_send(SettlementEnvelope {
                            ticket: 0,
                            expected_primary: 0,
                            event: Event::StopTaskReconcile {
                                task_id,
                                task_generation,
                                ticket,
                                thread_row,
                                cleanup_error,
                                attempt: attempt.saturating_add(1),
                            },
                        });
                    });
                } else if let Some(err) = cleanup_error {
                    self.host.coordinator.record_control_error(
                        &task_id,
                        Some(task_generation),
                        err.clone(),
                    );
                    if self.selected_isolated_task_view().is_some_and(|v| {
                        v.task_id == task_id && v.task_generation == task_generation
                    }) {
                        self.notice = err;
                    }
                }
                cx.notify();
            }
            #[cfg(feature = "native-runtime")]
            Event::DoneRetry {
                ticket,
                result,
                attempt,
            } => {
                self.settle_done_event(ticket, result, attempt, w, cx);
            }
            #[cfg(feature = "native-runtime")]
            Event::DrainHostRetry { thread_id, attempt } => {
                self.drain_host_with_attempt(&thread_id, attempt, w, cx);
            }
            #[cfg(feature = "native-runtime")]
            Event::FlushDeferredSettlements { attempt } => {
                self.run_deferred_settlement_flush(attempt, cx);
            }
            #[cfg(feature = "native-runtime")]
            Event::PreflightBatch(req) => self.preflight_batch_event(req),
            #[cfg(feature = "native-runtime")]
            Event::RecheckDisclosure(req) => self.recheck_disclosure_event(req),
            #[cfg(feature = "native-runtime")]
            Event::Tool(call) => {
                self.dispatch_tool_event(call);
                cx.notify();
            }
            #[cfg(feature = "native-runtime")]
            Event::Work(e) => self.work_event(*e, w, cx),
            #[cfg(feature = "native-runtime")]
            Event::Mini(owner, action) => self.mini_action(owner, action, w, cx),
            #[cfg(feature = "native-runtime")]
            Event::MiniModelSettings => self.mini_model_settings(w, cx),
            #[cfg(feature = "native-runtime")]
            Event::Menu(command) => {
                #[cfg(target_os = "linux")]
                self.tray_command(command, w, cx);
                #[cfg(not(target_os = "linux"))]
                self.menu_command(command, w, cx);
            }
            Event::Chunk(ticket, data) => {
                if let Some(db) = &mut self.local {
                    // Only buffer/broadcast tokens accepted by an uncancelled live run (`R17-P2-04`).
                    let _accepted = db.delta_active(ticket, &data);
                    #[cfg(feature = "native-runtime")]
                    if _accepted {
                        self.host.token(ticket, data);
                        self.checkpoint_replies_later(cx);
                    }
                }
            }
            #[cfg(feature = "native-runtime")]
            Event::Research(ticket, stage) => {
                if let Some(status) = self.host.research_status.get_mut(&ticket) {
                    *status = stage;
                }
            }
            #[cfg(feature = "native-runtime")]
            Event::ResearchFrame(ticket, peer, frame) => {
                if self.host.research_status.contains_key(&ticket)
                    && self.host.owns_live_peer(ticket, peer)
                    && self.host.active(peer)
                {
                    self.host.send(peer, frame);
                }
            }
            #[cfg(feature = "native-runtime")]
            Event::Task(_, task_ev) => {
                // Pure in-memory selected-thread identity (`R10-P1-04`): ZERO SQLite I/O
                // during cancellation-triggered task event delivery!
                let selected_public = self
                    .local
                    .as_ref()
                    .and_then(|db| db.selected_public_id_cached());
                let belongs_to_selected = self
                    .host
                    .coordinator
                    .thread_id_for_task(task_ev.task_id())
                    .is_some_and(|tid| selected_public == Some(tid.as_str()));
                if belongs_to_selected {
                    match task_ev {
                        host::coordinator::TaskEvent::OutcomeUnknownLatched { reason, .. } => {
                            self.notice = reason;
                        }
                        host::coordinator::TaskEvent::TaskDestroyed {
                            cleanup_error: Some(err),
                            ..
                        } => {
                            self.notice = format!("隔离浏览器清理异常：{err}");
                        }
                        _ => {}
                    }
                }
                cx.notify();
            }
            #[cfg(feature = "native-runtime")]
            Event::Diagnostic(ticket, event) => {
                if let Some(db) = &mut self.local {
                    db.record_diagnostic_nonblocking(ticket, &event);
                }
            }
            Event::Done(ticket, result) => {
                self.settle_done_event(ticket, result, 0, w, cx);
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
                        self.connection = if self.connection_state.prefill_settings {
                            format!("已找到 {} 个模型，现用连接未更改。", models.len())
                        } else if self.panel == Panel::Models && !models.is_empty() {
                            String::new()
                        } else {
                            format!("已连接，找到 {} 个模型", models.len())
                        };
                        if self.connection_state.prefill_settings
                            && self.page == Page::Settings
                            && self.panel != Panel::Models
                            && !models.is_empty()
                            && self.model.read(cx).value().trim().is_empty()
                        {
                            self.model
                                .update(cx, |i, cx| i.set_value(models[0].clone(), w, cx));
                        }
                        self.connection_state.discover_on_open = false;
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
    // GPUI includes the marked text in value() before the IME commits it.
    // A background refresh must use the same query as the visible hits.
    fn history_query(&self, cx: &App) -> gpui_kit::SharedString {
        let input = self.search.read(cx);
        if input.is_composing() {
            self.committed_search.clone()
        } else {
            input.value()
        }
    }
    fn refresh(&mut self, cx: &App) {
        let q = self.history_query(cx);
        if let Some(db) = &self.local {
            match db.list(&q, self.archived) {
                Ok(rows) => {
                    self.history_view
                        .sync(&rows, db.selected, self.archived, &q);
                    self.rows = rows;
                    #[cfg(feature = "native-runtime")]
                    self.sync_filtered_project();
                }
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

    #[cfg(feature = "native-runtime")]
    pub(crate) fn refresh_nonblocking(&mut self, cx: &App) {
        let q = self.history_query(cx);
        if let Some(db) = &self.local
            && let Ok(rows) = db.with_nonblocking_busy_timeout_ref(|db| db.list(&q, self.archived))
        {
            self.history_view
                .sync(&rows, db.selected, self.archived, &q);
            self.rows = rows;
            self.sync_filtered_project();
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
            self.clear_page_review();
            self.evidence_drawer_target = None;
            self.evidence_preview_opt_in = None;
            self.evidence_sources_expanded = None;
            self.studio.cancel_approvals();
            self.studio.plans.cancel_deletion();
        }
        if self.page == Page::Settings {
            self.discard_connection_draft(w, cx);
        }
        self.page = Page::Chat;
        self.drawer = false;
        self.history_find = None;
        #[cfg(feature = "native-runtime")]
        self.sync_filtered_project();
        self.load_draft(w, cx);
        self.sync_list(true, cx);
        cx.notify();
    }
    fn fresh(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.choose("", w, cx);
        if self.active() || !self.notice.is_empty() {
            return;
        }
        self.history_view.leave_focus();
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
        if self.archived {
            w.focus(&self.focus_handle, cx);
        } else if self.page == Page::Chat {
            self.input.update(cx, |i, cx| i.focus(w, cx));
        }
        cx.notify()
    }
    fn close_panel(&mut self) {
        #[cfg(feature = "native-runtime")]
        {
            self.project_picker = None;
            self.studio.tools.dismiss_agent_menu();
            self.host.pair_visible_until = None;
        }
        if self.panel == Panel::Models && self.connection_state.request.is_some() {
            self.connection_state.cancel_list();
            self.connection.clear();
        }
        self.panel = Panel::None;
    }

    /// Decoupled transient approval & form-state revocation (`docs/ROADMAP.md` §4 Phase 3B):
    /// cancels pending approvals, previews, setup drawers, and review editors independently
    /// of specific `Page` enum variants.
    pub(crate) fn revoke_transient_approvals(&mut self) {
        #[cfg(feature = "native-runtime")]
        {
            self.studio.cancel_approvals();
            self.visual_preview.clear();
            self.host.outbound.reset_setup();
            self.host.pair_settings = false;
            self.host.chat_setup = None;
            self.task_models = None;
            self.delivery_editor.cancel();
            self.studio.plans.cancel_deletion();
        }
    }

    /// Decoupled resource-reader teardown (`docs/ROADMAP.md` §4 Phase 3B): releases active
    /// linked workspace file readers independently of `Page` navigation details.
    fn release_resource_readers(&mut self) {
        self.client.close_reader();
    }

    /// Explicit view-context transition boundary (`docs/ROADMAP.md` §4 Phase 3B): cleanly
    /// decouples approval revocation and resource-reader cleanup from `Page` variant checks.
    fn leave_view_context(&mut self, leaving: Page, entering: Page) {
        #[cfg(feature = "native-runtime")]
        if entering == Page::Tasks {
            self.delivery_editor.focused = None;
        }
        let leaving_tool_settings = {
            #[cfg(feature = "native-runtime")]
            {
                entering == Page::Resources && self.studio.tool_settings
            }
            #[cfg(not(feature = "native-runtime"))]
            {
                false
            }
        };
        if leaving != entering || leaving_tool_settings {
            #[cfg(feature = "native-runtime")]
            {
                self.studio.tool_settings = false;
                self.studio.general_settings = false;
            }
            self.revoke_transient_approvals();
        }
        if leaving == Page::Resources {
            self.release_resource_readers();
        }
    }

    fn page(&mut self, p: Page, w: &mut Window, cx: &mut Context<Self>) {
        if self.disconnected || self.local.is_none() && !self.linked() {
            return;
        }
        let leaving = self.page;
        #[cfg(feature = "native-runtime")]
        {
            self.host.review_legacy_grants = false;
        }
        if leaving == Page::Settings && p != Page::Settings {
            self.discard_connection_draft(w, cx);
        }
        self.leave_view_context(leaving, p);
        if p == Page::Tasks {
            self.tasks_scroll.set_offset(Default::default());
        }
        self.page = p;
        self.close_panel();
        if p == Page::Settings && self.local.is_some() {
            self.begin_connection_draft();
        }
        self.drawer = false;
        self.notice.clear();
        if p == Page::Chat && !self.archived {
            self.input.update(cx, |i, cx| i.focus(w, cx));
        } else if self.input.focus_handle(cx).is_focused(w) || w.focused(cx).is_none() {
            // Rescue focus onto the workspace frame when leaving Chat or viewing archives
            // so unmounting the composer textarea never orphans keyboard focus (`P1-05`, `P1-C`).
            w.focus(&self.focus_handle, cx);
        }
        #[cfg(feature = "native-runtime")]
        if p == Page::Resources && self.local.is_some() {
            self.bind_agent_draft(w, cx);
            #[cfg(not(target_os = "macos"))]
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
        if !retry && self.input.read(cx).is_composing() {
            self.notice = ime::FINISH.into();
            cx.notify();
            return;
        }
        #[cfg(feature = "native-runtime")]
        if !retry && self.local.is_some() && !self.linked() && !self.sending() {
            if self.has_main_files()
                && self.host.task_mode == host::coordinator::TaskMode::Auto
                && !self.web_open()
            {
                #[cfg(target_os = "macos")]
                if self.app_open() {
                    self.notice = "操作应用前请移除附件。".into();
                    cx.notify();
                    return;
                }
                self.submit_reviewed_with_origin(false, w, cx, None, Delivery::Text, true);
                return;
            }
            match self.host.task_mode {
                host::coordinator::TaskMode::ChatOnly => {
                    self.clear_page_review();
                    self.submit_reviewed_with_origin(false, w, cx, None, Delivery::Text, true);
                }
                host::coordinator::TaskMode::PublicBrowse => {
                    self.clear_page_review();
                    self.submit_reviewed_with_origin(
                        false,
                        w,
                        cx,
                        None,
                        Delivery::PublicBrowse,
                        false,
                    );
                }
                host::coordinator::TaskMode::MyChrome => {
                    if self.web_open() {
                        self.submit_web(w, cx);
                    } else {
                        self.host.web_draft = Some((self.id(), false));
                        self.notice.clear();
                        cx.notify();
                    }
                }
                host::coordinator::TaskMode::Auto => {
                    let draft_text = self.input.read(cx).value();
                    // Reevaluate explicit offline veto BEFORE reusing any stale Chrome review
                    // (`R3-P1-06`, `P1-01`), matching `CapabilityPolicy::decide` verbatim!
                    if host::research::offline(&draft_text) {
                        self.clear_page_review();
                        self.submit_reviewed_with_origin(
                            false,
                            w,
                            cx,
                            None,
                            Delivery::Automatic,
                            false,
                        );
                        return;
                    }
                    if self.web_open() {
                        self.submit_web(w, cx);
                        return;
                    }
                    #[cfg(target_os = "macos")]
                    if self.app_open() {
                        self.submit_reviewed(false, w, cx, None, Delivery::App);
                        return;
                    }
                    if host::coordinator::policy::prompt_requires_logged_in_chrome(&draft_text) {
                        self.host.web_draft = Some((self.id(), true));
                        self.notice.clear();
                        cx.notify();
                        return;
                    }
                    #[cfg(target_os = "macos")]
                    if Delivery::suggested(&draft_text, self.host.research_enabled) == Delivery::App
                    {
                        self.open_app_picker(w, cx);
                        return;
                    }
                    self.submit_reviewed_with_origin(
                        false,
                        w,
                        cx,
                        None,
                        Delivery::Automatic,
                        false,
                    );
                }
            }
            return;
        }
        self.submit_reviewed_with_origin(retry, w, cx, None, Delivery::Text, retry);
    }

    #[cfg(feature = "native-runtime")]
    fn submit_reviewed(
        &mut self,
        retry: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
        _approval: Option<&str>,
        delivery: Delivery,
    ) {
        let explicit_text = delivery == Delivery::Text && !retry && _approval.is_none();
        self.submit_reviewed_with_origin(retry, w, cx, _approval, delivery, explicit_text);
    }

    fn submit_reviewed_with_origin(
        &mut self,
        retry: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
        _approval: Option<&str>,
        delivery: Delivery,
        #[cfg_attr(not(feature = "native-runtime"), allow(unused_variables))] explicit_text: bool,
    ) {
        self.submit_attempt(retry, w, cx, _approval, delivery, explicit_text, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_attempt(
        &mut self,
        retry: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
        _approval: Option<&str>,
        delivery: Delivery,
        #[cfg_attr(not(feature = "native-runtime"), allow(unused_variables))] explicit_text: bool,
        _resume_line: Option<(i64, bool)>,
    ) {
        if !retry && self.input.read(cx).is_composing() {
            self.notice = ime::FINISH.into();
            cx.notify();
            return;
        }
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
        #[cfg(feature = "native-runtime")]
        if !retry && !self.linked() && self.local.is_some() {
            if self.studio.edits.picking.is_some() {
                self.notice = "附件仍在读取，请稍后再发送。".into();
                cx.notify();
                return;
            }
            if self
                .local
                .as_ref()
                .is_some_and(|db| self.studio.edits.missing.contains_key(&db.selected))
            {
                self.notice = "请重新选择附件，或明确选择不再附上这些文件。".into();
                cx.notify();
                return;
            }
            if self.has_main_files() {
                if delivery != Delivery::Text || _approval.is_some() {
                    self.notice = "附件仅限本轮对话，请选择「仅对话」或移除附件。".into();
                } else if self.chosen.is_empty() {
                    self.page(Page::Settings, w, cx);
                } else if let Err(e) = self.send_main_files(w, cx, None) {
                    self.notice = e;
                }
                cx.notify();
                return;
            }
        }
        // Route and transmit the same message. On retry the input field is
        // the user's *next* question, never a route hint or a source of URLs.
        let value = if retry {
            let Some(db) = self.local.as_ref().filter(|_| !self.linked()) else {
                return;
            };
            let [.., prompt, reply] = db.lines.as_slice() else {
                return;
            };
            if !prompt.user || reply.user || reply.state.is_empty() || reply.state == "live" {
                return;
            }
            prompt.body.clone()
        } else {
            let draft = self.input.read(cx).value();
            if draft.trim().is_empty() {
                return;
            }
            draft.to_string()
        };
        #[cfg(feature = "native-runtime")]
        let (reference, reference_taints) = match self.check_desktop_input().and_then(|materials| {
            if retry && delivery == Delivery::PublicBrowse && materials.is_some() {
                return Err("此对话已关联资料，未重新查证。请新建公开查询。".into());
            }
            if !matches!(
                delivery,
                Delivery::Text | Delivery::Automatic | Delivery::PublicBrowse
            ) && materials.is_some()
            {
                return Err(
                    "此对话绑定了待核对的资料，请在原侧栏使用工具，或新建对话。草稿已保留。".into(),
                );
            }
            self.review_text(materials, retry, _approval, w, cx)
        }) {
            Ok(Some((text, taints))) => (Some(text), taints),
            Ok(None) => (None, store::taints::TaintSet::public()),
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
            #[cfg(feature = "native-runtime")]
            let complete_taints = if retry && delivery == Delivery::PublicBrowse {
                self.local
                    .as_ref()
                    .and_then(|db| db.thread_taint_union(db.selected).ok())
                    .unwrap_or_else(store::taints::TaintSet::unknown_legacy)
            } else if retry {
                store::taints::TaintSet::public()
            } else {
                self.compute_context_taints(None, &self.draft_taints, &reference_taints)
            };
            #[cfg(feature = "native-runtime")]
            let mut auto_route_public_research = false;
            let plan: Result<Prepared> = match delivery {
                Delivery::Text => Ok(Prepared::Text),
                #[cfg(feature = "native-runtime")]
                Delivery::Automatic => {
                    if retry || _approval.is_some() {
                        Ok(Prepared::Text)
                    } else {
                        if self.host.research_consent_indeterminate
                            || self.host.pending_research_flags_refresh
                        {
                            self.sync_research_flags();
                            if !self.host.research_consent_indeterminate
                                && !self.host.pending_research_flags_refresh
                            {
                                cx.notify();
                            }
                        }
                        let has_non_public =
                            reference.is_some() || self.thread_has_non_public_materials(None);
                        match self.evaluate_task_route(
                            host::coordinator::TaskMode::Auto,
                            host::research::ResearchSurface::Main,
                            &value,
                            &destination,
                            &self.chosen,
                            &complete_taints,
                            has_non_public,
                        ) {
                            host::coordinator::RouteDecision::Execute {
                                domain: host::coordinator::TrustDomain::IsolatedCdp,
                                initial_public_url,
                                ..
                            } => Ok(Prepared::IsolatedCdp(initial_public_url)),
                            host::coordinator::RouteDecision::Execute {
                                domain: host::coordinator::TrustDomain::PublicResearch,
                                ..
                            } => {
                                auto_route_public_research = true;
                                Ok(Prepared::Text)
                            }
                            host::coordinator::RouteDecision::Execute {
                                domain: host::coordinator::TrustDomain::ChatOnly,
                                ..
                            }
                            | host::coordinator::RouteDecision::Deny {
                                code: "receiver_grant_missing",
                                ..
                            } => Ok(Prepared::Text),
                            host::coordinator::RouteDecision::RequireChromeEscalation {
                                reason,
                                ..
                            } => {
                                if let Some(db) = &self.local {
                                    let _ = db.record_diagnostic(
                                        None,
                                        &store::diagnostics::DiagnosticEvent {
                                            entry_surface: store::diagnostics::EntrySurface::Main,
                                            delivery_mode:
                                                store::diagnostics::DeliveryMode::IsolatedCdp,
                                            routing_reason: store::diagnostics::RoutingReason::ChromeEscalationRequired,
                                            stage: store::diagnostics::DiagnosticStage::Route,
                                            toolset_version:
                                                host::coordinator::TrustDomain::IsolatedCdp
                                                    .toolset_version(),
                                            provider: destination.provider().protocol(),
                                            round: 0,
                                            error_code: "chrome_escalation_required",
                                            tool_category: "none",
                                            tool_name_for_digest: None,
                                        },
                                    );
                                }
                                Err(reason)
                            }
                            host::coordinator::RouteDecision::Deny { reason, .. } => Err(reason),
                            host::coordinator::RouteDecision::Execute { .. } => Ok(Prepared::Text),
                        }
                    }
                }
                #[cfg(feature = "native-runtime")]
                Delivery::PublicBrowse => {
                    if self.host.research_consent_indeterminate
                        || self.host.pending_research_flags_refresh
                    {
                        self.sync_research_flags();
                        if !self.host.research_consent_indeterminate
                            && !self.host.pending_research_flags_refresh
                        {
                            cx.notify();
                        }
                    }
                    let has_non_public =
                        reference.is_some() || self.thread_has_non_public_materials(None);
                    match self.evaluate_task_route(
                        host::coordinator::TaskMode::PublicBrowse,
                        host::research::ResearchSurface::Main,
                        &value,
                        &destination,
                        &self.chosen,
                        &complete_taints,
                        has_non_public,
                    ) {
                        host::coordinator::RouteDecision::Execute {
                            domain: host::coordinator::TrustDomain::IsolatedCdp,
                            initial_public_url,
                            ..
                        } => Ok(Prepared::IsolatedCdp(initial_public_url)),
                        host::coordinator::RouteDecision::Execute {
                            domain: host::coordinator::TrustDomain::PublicResearch,
                            ..
                        } => Ok(Prepared::PublicResearch(None)),
                        host::coordinator::RouteDecision::RequireChromeEscalation {
                            reason,
                            ..
                        } => {
                            if let Some(db) = &self.local {
                                let _ = db.record_diagnostic(
                                    None,
                                    &store::diagnostics::DiagnosticEvent {
                                        entry_surface: store::diagnostics::EntrySurface::Main,
                                        delivery_mode: store::diagnostics::DeliveryMode::IsolatedCdp,
                                        routing_reason: store::diagnostics::RoutingReason::ChromeEscalationRequired,
                                        stage: store::diagnostics::DiagnosticStage::Route,
                                        toolset_version: host::coordinator::TrustDomain::IsolatedCdp
                                            .toolset_version(),
                                        provider: destination.provider().protocol(),
                                        round: 0,
                                        error_code: "chrome_escalation_required",
                                        tool_category: "none",
                                        tool_name_for_digest: None,
                                    },
                                );
                            }
                            Err(reason)
                        }
                        host::coordinator::RouteDecision::Deny { reason, .. } => Err(reason),
                        host::coordinator::RouteDecision::Execute { .. } => {
                            Err("公开浏览模式无法使用非公开引擎。".into())
                        }
                    }
                }
                #[cfg(feature = "native-runtime")]
                Delivery::Chrome => {
                    let suggested = self
                        .host
                        .web_draft
                        .as_ref()
                        .is_some_and(|(id, s)| id == self.id().as_str() && *s);
                    self.plan_web_submission(&destination, &value)
                        .map(|p| Prepared::Chrome(p, suggested))
                }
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
            // Retrying a previous message must NOT incorporate provenance from an
            // unrelated unsent draft sitting in the composer (`R24-P2-07`).
            let mut effective_draft_taints = store::taints::TaintSet::public();
            if !retry {
                effective_draft_taints.union_with(&self.draft_taints);
                if let Some(db) = &self.local {
                    let persisted = db
                        .draft_taints()
                        .unwrap_or_else(|_| store::taints::TaintSet::unknown_legacy());
                    effective_draft_taints.union_with(&persisted);
                }
            }
            let body = value;
            #[cfg(feature = "native-runtime")]
            let research = matches!(plan, Prepared::PublicResearch(_))
                || (auto_route_public_research
                    && delivery == Delivery::Automatic
                    && matches!(plan, Prepared::Text)
                    && !retry
                    && _approval.is_none()
                    && reference.is_none()
                    && complete_taints.is_public()
                    && !host::research::offline(&body)
                    && self.research_permitted()
                    && self
                        .resolve_research_consent(
                            host::research::ResearchSurface::Main,
                            &destination,
                            &self.chosen,
                        )
                        .is_ok());
            let extra_taint = {
                #[cfg_attr(not(feature = "native-runtime"), allow(unused_mut))]
                let mut t = effective_draft_taints;
                #[cfg(feature = "native-runtime")]
                {
                    t.union_with(&reference_taints);
                    if reference.as_deref().is_some_and(|r| !r.is_empty()) {
                        t.insert(store::taints::TaintClass::PrivateLocal);
                    }
                }
                t
            };
            #[cfg(feature = "native-runtime")]
            let text_routing_reason = if explicit_text {
                store::diagnostics::RoutingReason::TextOnlySelected
            } else if retry
                || _approval.is_some()
                || reference.is_some()
                || !extra_taint.is_public()
                || !complete_taints.is_public()
            {
                store::diagnostics::RoutingReason::PublicResearchNonPublicContext
            } else if host::research::offline(&body) {
                store::diagnostics::RoutingReason::PublicResearchOfflineVeto
            } else {
                match self.resolve_research_consent(
                    host::research::ResearchSurface::Main,
                    &destination,
                    &self.chosen,
                ) {
                    Ok(_) if !self.research_permitted() => {
                        store::diagnostics::RoutingReason::PublicResearchNonPublicContext
                    }
                    Ok(_) => store::diagnostics::RoutingReason::PublicResearchEligible,
                    Err(reason) => reason,
                }
            };
            #[cfg(feature = "native-runtime")]
            let plan = if let Some((line, more)) = _resume_line {
                let Some(saved) = self
                    .research_checkpoint(line)
                    .filter(|_| retry && matches!(plan, Prepared::PublicResearch(None)))
                    .and_then(|c| c.plan(more))
                else {
                    self.notice = host::research::RECOVERY_EXPIRED.into();
                    cx.notify();
                    return;
                };
                Prepared::PublicResearch(Some(saved))
            } else {
                plan
            };
            let Some(db) = &mut self.local else { return };
            // Validate prospective disclosure before committing the new attempt.
            #[cfg(feature = "native-runtime")]
            let skip_prospective = !retry && (research || matches!(plan, Prepared::IsolatedCdp(_)));
            #[cfg(not(feature = "native-runtime"))]
            let skip_prospective = false;
            #[cfg(all(target_os = "macos", feature = "native-runtime"))]
            let is_app_plan = matches!(plan, Prepared::App(_));
            #[cfg(not(all(target_os = "macos", feature = "native-runtime")))]
            let is_app_plan = false;
            if !skip_prospective {
                match db.preview_submit_taints(
                    db.selected,
                    true,
                    retry,
                    body.len(),
                    &extra_taint,
                    is_app_plan,
                ) {
                    Ok(prospective) => {
                        #[cfg_attr(not(feature = "native-runtime"), allow(unused_mut))]
                        let mut prospective = prospective;
                        #[cfg(feature = "native-runtime")]
                        if _approval.is_some() && reference.is_some() {
                            prospective.remove(store::taints::TaintClass::PrivateLocal);
                        }
                        let receiver =
                            store::taints::Receiver::from_endpoint(&destination, &self.chosen);
                        if let Err(reason) =
                            db.check_receiver_disclosure(&receiver, &prospective, false)
                        {
                            #[cfg(feature = "native-runtime")]
                            {
                                let (delivery_mode, routing_reason, toolset_version) = match &plan {
                                    Prepared::Text => (
                                        store::diagnostics::DeliveryMode::Text,
                                        text_routing_reason,
                                        "none",
                                    ),
                                    Prepared::PublicResearch(_) => (
                                        store::diagnostics::DeliveryMode::PublicResearch,
                                        store::diagnostics::RoutingReason::PublicResearchEligible,
                                        "research_v2",
                                    ),
                                    Prepared::IsolatedCdp(_) => (
                                        store::diagnostics::DeliveryMode::IsolatedCdp,
                                        store::diagnostics::RoutingReason::IsolatedCdpEligible,
                                        host::coordinator::TrustDomain::IsolatedCdp
                                            .toolset_version(),
                                    ),
                                    Prepared::Chrome(_, suggested) => (
                                        store::diagnostics::DeliveryMode::Chrome,
                                        if *suggested {
                                            store::diagnostics::RoutingReason::ChromeSuggested
                                        } else {
                                            store::diagnostics::RoutingReason::ChromeExplicitOrBound
                                        },
                                        "v1",
                                    ),
                                    #[cfg(target_os = "macos")]
                                    Prepared::App(_) => (
                                        store::diagnostics::DeliveryMode::App,
                                        store::diagnostics::RoutingReason::AppSelected,
                                        "app_v1",
                                    ),
                                };
                                let _ = db.record_diagnostic(
                                    None,
                                    &store::diagnostics::DiagnosticEvent {
                                        entry_surface: store::diagnostics::EntrySurface::Main,
                                        delivery_mode,
                                        routing_reason,
                                        stage: store::diagnostics::DiagnosticStage::Validation,
                                        toolset_version,
                                        provider: destination.provider().protocol(),
                                        round: 0,
                                        error_code: "receiver_grant_missing",
                                        tool_category: "none",
                                        tool_name_for_digest: None,
                                    },
                                );
                            }
                            self.notice = reason.to_owned();
                            cx.notify();
                            return;
                        }
                    }
                    Err(e) => {
                        self.notice = e;
                        cx.notify();
                        return;
                    }
                }
            }
            #[cfg(feature = "native-runtime")]
            let grouping = db.selected == 0 && db.draft_project.is_some();
            let started = match &plan {
                #[cfg(feature = "native-runtime")]
                Prepared::PublicResearch(_) => db.begin_public_attempt(&body, retry),
                #[cfg(feature = "native-runtime")]
                Prepared::Text if research => db.begin_public_research(&body),
                #[cfg(feature = "native-runtime")]
                Prepared::IsolatedCdp(_) if retry => {
                    Err("请重新编辑公开浏览任务，核对后再发送。".into())
                }
                #[cfg(feature = "native-runtime")]
                Prepared::IsolatedCdp(_) => db.begin_public_research(&body),
                Prepared::Text if extra_taint.is_public() => db.begin(&body, retry),
                Prepared::Text => db.begin_with_taint(&body, retry, extra_taint.clone()),
                #[cfg(feature = "native-runtime")]
                Prepared::Chrome(web, _) => {
                    db.begin_web_with_taint(&body, extra_taint.clone(), web.background)
                }
                #[cfg(all(target_os = "macos", feature = "native-runtime"))]
                Prepared::App(_) => db.begin_app_with_taint(&body, extra_taint.clone()),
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
            if grouping {
                self.host.quick_projects_changed(db);
            }
            #[cfg(feature = "native-runtime")]
            let req = if research || matches!(plan, Prepared::IsolatedCdp(_)) {
                req
            } else {
                let mut req = req.with_reference(reference.as_deref());
                if _approval.is_some() && reference.is_some() {
                    req.local_disclosure_approved = true;
                }
                req
            };
            #[cfg(feature = "native-runtime")]
            {
                if !retry {
                    self.clear_page_review();
                }
                #[cfg(target_os = "macos")]
                {
                    self.studio.mac.app_picker = None;
                }
                self.dispatch_desktop_turn(
                    req,
                    destination,
                    plan,
                    research,
                    retry,
                    Vec::new(),
                    host::research::ResearchSurface::Main,
                    text_routing_reason,
                );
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
            self.reveal_history_selection();
        }
        #[cfg(feature = "native-runtime")]
        self.update_menu();
        cx.notify();
    }
    /// Called after the originating editor has bound the ticket to its own row.
    /// Never resolve a destination or conversation from the foreground selection here.
    #[cfg(feature = "native-runtime")]
    #[allow(clippy::too_many_arguments)]
    fn dispatch_desktop_turn(
        &mut self,
        req: store::Request,
        destination: inference::Endpoint,
        plan: Prepared,
        research: bool,
        retry: bool,
        pictures: Vec<inference::Picture>,
        surface: host::research::ResearchSurface,
        text_routing_reason: store::diagnostics::RoutingReason,
    ) {
        // Desktop conversations also run without a Chrome host or a Live record.
        if let Some(db) = &mut self.local {
            db.bind_desktop_surface(req.ticket, surface.entry_surface());
        }
        if matches!(
            plan,
            Prepared::Text | Prepared::PublicResearch(_) | Prepared::IsolatedCdp(_)
        ) && let Some(db) = &self.local
        {
            let skipped =
                (!research && matches!(plan, Prepared::Text)).then_some(text_routing_reason);
            self.host
                .remember_public_route(db, req.ticket, surface, skipped);
        }
        #[cfg(target_os = "macos")]
        if let Prepared::App(p) = plan {
            if let Some(db) = &self.local {
                let _ = db.record_diagnostic(
                    Some(req.ticket),
                    &store::diagnostics::DiagnosticEvent {
                        entry_surface: surface.entry_surface(),
                        delivery_mode: store::diagnostics::DeliveryMode::App,
                        routing_reason: store::diagnostics::RoutingReason::AppSelected,
                        stage: store::diagnostics::DiagnosticStage::Route,
                        toolset_version: "app_v1",
                        provider: destination.provider().protocol(),
                        round: 0,
                        error_code: "none",
                        tool_category: "none",
                        tool_name_for_digest: None,
                    },
                );
            }
            self.start_app(req, destination, p);
            return;
        }
        let req = req.with_local_date(chrono::Local::now().fixed_offset());
        // The other editor may have a different mode (including a pending
        // one-turn Chrome review). Record the intent of the sending editor.
        let mode = match surface {
            host::research::ResearchSurface::Main if retry && research => {
                host::coordinator::TaskMode::PublicBrowse
            }
            host::research::ResearchSurface::Main => self.host.task_mode,
            host::research::ResearchSurface::Mini => self.host.quick_task_mode,
            host::research::ResearchSurface::Sidepanel => host::coordinator::TaskMode::Auto,
        };
        if let Prepared::IsolatedCdp(initial_url) = plan {
            if let Some(db) = &self.local {
                self.host.track(db, req.ticket, None, retry);
            }
            let mode = match mode {
                host::coordinator::TaskMode::Auto | host::coordinator::TaskMode::PublicBrowse => {
                    mode
                }
                _ => host::coordinator::TaskMode::PublicBrowse,
            };
            self.run_isolated_browse_for(
                req,
                destination,
                self.chosen.clone(),
                surface,
                mode,
                initial_url,
            );
            return;
        }
        if let Prepared::Chrome(p, suggested) = plan {
            self.start_web(req, destination, p, surface, suggested);
            return;
        }
        if let Some(db) = &self.local {
            self.host.track(db, req.ticket, None, retry);
        }
        if research {
            let resume = match plan {
                Prepared::PublicResearch(saved) => saved,
                _ => None,
            };
            self.run_research_attempt(
                req,
                destination,
                self.chosen.clone(),
                surface,
                mode,
                None,
                resume,
            );
        } else {
            if let Some(db) = &self.local {
                let _ = db.record_diagnostic(
                    Some(req.ticket),
                    &store::diagnostics::DiagnosticEvent {
                        entry_surface: surface.entry_surface(),
                        delivery_mode: store::diagnostics::DeliveryMode::Text,
                        routing_reason: text_routing_reason,
                        stage: store::diagnostics::DiagnosticStage::Route,
                        toolset_version: "none",
                        provider: destination.provider().protocol(),
                        round: 0,
                        error_code: "none",
                        tool_category: "none",
                        tool_name_for_digest: None,
                    },
                );
            }
            if pictures.is_empty() {
                self.run_text_as_for(
                    req,
                    destination,
                    self.chosen.clone(),
                    vec![],
                    surface.entry_surface(),
                    text_routing_reason,
                );
            } else {
                self.run_text_as_for(
                    req,
                    destination,
                    self.chosen.clone(),
                    pictures,
                    surface.entry_surface(),
                    text_routing_reason,
                );
            }
        }
    }
    #[cfg(not(feature = "native-runtime"))]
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
    /// Settle a denied ticket via `self.tx`, falling back to synchronous DB
    /// settlement if the bounded 256-slot event queue is saturated (NEW-P2-01).
    pub(crate) fn fail_ticket_now(&mut self, ticket: u64, reason: String) {
        if self
            .tx
            .try_send(Event::Done(ticket, Err(reason.clone())))
            .is_ok()
        {
            return;
        }
        #[cfg(feature = "native-runtime")]
        self.host.research_status.remove(&ticket);
        if let Some(db) = &mut self.local {
            #[cfg(feature = "native-runtime")]
            let line_id = db.line_for_ticket(ticket);
            #[cfg(feature = "native-runtime")]
            let cancelled_before_commit = db.is_ticket_cancelled(ticket)
                || self
                    .host
                    .ticket_coordinator_tasks
                    .get(&ticket)
                    .is_some_and(|tid| self.host.coordinator.is_cancelled(tid));
            #[cfg(feature = "native-runtime")]
            let result: Result<Option<inference::CacheRead>> =
                if cancelled_before_commit && !host::is_uncertain_error_text(&reason) {
                    Err("已停止生成".to_owned())
                } else {
                    Err(reason)
                };
            #[cfg(not(feature = "native-runtime"))]
            let result: Result<Option<inference::CacheRead>> = Err(reason);
            #[cfg(feature = "native-runtime")]
            let (finished, settled_result, settled_cancelled, committed_body, committed_uncertain) =
                match db.finish_with_outcome(ticket, result.clone().map(|_| ())) {
                    Ok(store::FinishOutcome::CommittedOk(body)) => {
                        (Ok(true), result, false, Some(body), Some(false))
                    }
                    Ok(store::FinishOutcome::CommittedStopped) => (
                        Ok(true),
                        Err("已停止生成".to_owned()),
                        true,
                        None,
                        Some(false),
                    ),
                    Ok(store::FinishOutcome::CommittedOutcomeUnknown) => (
                        Ok(true),
                        Err(store::diagnostics::OUTCOME_UNKNOWN_STOP.to_owned()),
                        false,
                        None,
                        Some(true),
                    ),
                    Ok(store::FinishOutcome::CommittedError(err)) => {
                        (Ok(true), Err(err), false, None, Some(false))
                    }
                    Ok(store::FinishOutcome::NotActive) => {
                        (Ok(false), result, cancelled_before_commit, None, None)
                    }
                    Err(e) => (Err(e), result, cancelled_before_commit, None, None),
                };
            #[cfg(not(feature = "native-runtime"))]
            let finished = db.finish(ticket, result.clone().map(|_| ()));
            #[cfg(feature = "native-runtime")]
            {
                let _ = self.host.finished_with_line_and_outcome(
                    db,
                    ticket,
                    line_id,
                    &settled_result,
                    &finished,
                    settled_cancelled,
                    committed_body.as_deref(),
                    committed_uncertain,
                );
            }
            if let Err(e) = finished {
                self.notice = e;
            }
            self.cache.pending.remove(&ticket);
        }
    }

    #[cfg(feature = "native-runtime")]
    fn run_text_as(
        &mut self,
        req: store::Request,
        destination: inference::Endpoint,
        model: String,
        pictures: Vec<inference::Picture>,
    ) {
        self.run_text_as_for(
            req,
            destination,
            model,
            pictures,
            store::diagnostics::EntrySurface::Main,
            store::diagnostics::RoutingReason::TextOnlySelected,
        );
    }

    #[cfg(not(feature = "native-runtime"))]
    fn run_text_as(
        &mut self,
        req: store::Request,
        destination: inference::Endpoint,
        model: String,
        pictures: Vec<inference::Picture>,
    ) {
        let ticket = req.ticket;
        if let Some(db) = &self.local {
            let _ = db.flush_pending_unresolved_clears_if_any();
            let _ = db.drain_durable_receiver_grant_revocations_idempotent();
            let receiver = store::taints::Receiver::from_endpoint(&destination, &model);
            let mut checked_taints = req.taints.clone();
            if req.local_disclosure_approved {
                checked_taints.remove(store::taints::TaintClass::PrivateLocal);
            }
            if let Err(reason) =
                db.check_receiver_disclosure(&receiver, &checked_taints, !pictures.is_empty())
            {
                self.fail_ticket_now(ticket, reason.to_owned());
                return;
            }
        }
        if model == self.chosen && destination.base() == self.endpoint {
            self.cache.pending.insert(ticket);
        }
        let request_usage = self.request_usage;
        let tx = self.tx.clone();
        let settlement_tx = self.settlement_tx.clone();
        std::thread::spawn(move || {
            let cancel_tx = req.cancel.clone();
            let chunks_dropped = std::cell::Cell::new(false);
            let primary_sent = std::cell::Cell::new(0u64);
            let used_fallback = std::cell::Cell::new(false);
            let mut result = destination.stream_content(
                &model,
                (req.messages, pictures),
                req.cancel,
                request_usage,
                None,
                |chunk| {
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_millis(500);
                    let mut ev = Event::Chunk(ticket, chunk);
                    loop {
                        match tx.try_send(ev) {
                            Ok(()) => {
                                primary_sent.set(primary_sent.get().saturating_add(1));
                                break;
                            }
                            Err(async_channel::TrySendError::Closed(_)) => {
                                if !cancel_tx.load(std::sync::atomic::Ordering::Acquire) {
                                    chunks_dropped.set(true);
                                }
                                break;
                            }
                            Err(async_channel::TrySendError::Full(item)) => {
                                if cancel_tx.load(std::sync::atomic::Ordering::Acquire) {
                                    break;
                                }
                                if std::time::Instant::now() >= deadline {
                                    chunks_dropped.set(true);
                                    break;
                                }
                                ev = item;
                                std::thread::sleep(std::time::Duration::from_millis(5));
                            }
                        }
                    }
                },
            );
            if result.is_ok()
                && chunks_dropped.get()
                && !cancel_tx.load(std::sync::atomic::Ordering::Acquire)
            {
                result = Err(QUEUE_OVERFLOW_OUTPUT_LOSS.into());
            }
            let _ = send_guaranteed_settlement(
                &tx,
                &settlement_tx,
                ticket,
                &primary_sent,
                &used_fallback,
                Event::Done(ticket, result),
                std::time::Instant::now() + std::time::Duration::from_millis(500),
            );
        });
    }

    #[cfg(feature = "native-runtime")]
    fn run_text_as_for(
        &mut self,
        req: store::Request,
        destination: inference::Endpoint,
        model: String,
        pictures: Vec<inference::Picture>,
        entry_surface: store::diagnostics::EntrySurface,
        routing_reason: store::diagnostics::RoutingReason,
    ) {
        let ticket = req.ticket;
        if let Some(db) = &self.local {
            let _ = db.flush_pending_unresolved_clears_if_any();
            let _ = db.drain_durable_receiver_grant_revocations_idempotent();
            let receiver = store::taints::Receiver::from_endpoint(&destination, &model);
            let mut checked_taints = req.taints.clone();
            if req.local_disclosure_approved {
                checked_taints.remove(store::taints::TaintClass::PrivateLocal);
            }
            if let Err(reason) =
                db.check_receiver_disclosure(&receiver, &checked_taints, !pictures.is_empty())
            {
                let _ = db.record_diagnostic(
                    Some(ticket),
                    &store::diagnostics::DiagnosticEvent {
                        entry_surface,
                        delivery_mode: store::diagnostics::DeliveryMode::Text,
                        routing_reason,
                        stage: store::diagnostics::DiagnosticStage::Validation,
                        toolset_version: "none",
                        provider: destination.provider().protocol(),
                        round: 0,
                        error_code: "receiver_grant_missing",
                        tool_category: "none",
                        tool_name_for_digest: None,
                    },
                );
                self.fail_ticket_now(ticket, reason.to_owned());
                return;
            }
        }
        if model == self.chosen && destination.base() == self.endpoint {
            self.cache.pending.insert(ticket);
        }
        let destination = self.chat_endpoint(destination);
        let request_usage = self.request_usage;
        let tx = self.tx.clone();
        let settlement_tx = self.settlement_tx.clone();
        std::thread::spawn(move || {
            let primary_sent = std::cell::Cell::new(0u64);
            let used_fallback = std::cell::Cell::new(false);
            let destination = match destination {
                Ok(endpoint) => endpoint,
                Err(e) => {
                    let _ = send_guaranteed_settlement(
                        &tx,
                        &settlement_tx,
                        ticket,
                        &primary_sent,
                        &used_fallback,
                        Event::Done(ticket, Err(e)),
                        std::time::Instant::now() + std::time::Duration::from_millis(500),
                    );
                    return;
                }
            };
            let cancel_tx = req.cancel.clone();
            let chunks_dropped = std::cell::Cell::new(false);
            let mut result = destination.stream_content(
                &model,
                (req.messages, pictures),
                req.cancel,
                request_usage,
                None,
                |chunk| {
                    if host::send_bounded(
                        &tx,
                        Event::Chunk(ticket, chunk),
                        &cancel_tx,
                        std::time::Instant::now() + std::time::Duration::from_millis(500),
                    )
                    .is_ok()
                    {
                        primary_sent.set(primary_sent.get().saturating_add(1));
                    } else if !cancel_tx.load(std::sync::atomic::Ordering::Acquire) {
                        chunks_dropped.set(true);
                    }
                },
            );
            if result.is_ok()
                && chunks_dropped.get()
                && !cancel_tx.load(std::sync::atomic::Ordering::Acquire)
            {
                result = Err(QUEUE_OVERFLOW_OUTPUT_LOSS.into());
            }
            let _ = send_guaranteed_settlement(
                &tx,
                &settlement_tx,
                ticket,
                &primary_sent,
                &used_fallback,
                Event::Done(ticket, result),
                std::time::Instant::now() + std::time::Duration::from_millis(500),
            );
        });
    }

    /// Synchronously drain any pending restrictive category revocations or restrictive
    /// research consent saves during graceful shutdown (`R13-P1-07`) using the normal SQLite
    /// timeout so in-memory quarantines are durably persisted before exit (and never lost on restart).
    #[cfg(feature = "native-runtime")]
    pub(crate) fn drain_pending_restrictive_authorizations_for_shutdown(&mut self) -> Result<()> {
        let Some(db) = self.local.as_ref() else {
            return Ok(());
        };
        let mut drained_any = false;
        while let Some((receiver, category)) = self.host.pending_category_revocations.pop_front() {
            if let Err(e) = db.persist_receiver_category_revocation_idempotent(&receiver, category)
            {
                self.host
                    .pending_category_revocations
                    .push_front((receiver, category));
                return Err(e);
            }
            drained_any = true;
        }
        // Drain failed receiver-wide grant revocations covering EVERY DataCategory (`R25-P1-02`,
        // `R26-P1-02`, `R26-P1-04`, `R26-P1-05`) WITHOUT advancing `revocation_epoch` and
        // preserving both retained pinned receivers and any newer explicit grants!
        while let Some(rev) = self.host.pending_receiver_grant_revocations.pop_front() {
            let res = match &rev {
                host::PendingReceiverRevocation::AllExcept {
                    keep_fps,
                    cutoff_gen,
                    quarantine_id,
                } => db.persist_receiver_grant_revocation_idempotent(
                    None,
                    keep_fps,
                    *cutoff_gen,
                    *quarantine_id,
                ),
                host::PendingReceiverRevocation::AllExceptPersistedMinutes {
                    cutoff_gen,
                    quarantine_id,
                } => {
                    db.persist_all_except_persisted_minutes_idempotent(*cutoff_gen, *quarantine_id)
                }
                host::PendingReceiverRevocation::ForFingerprint {
                    fingerprint,
                    cutoff_gen,
                    quarantine_id,
                } => db.persist_receiver_grant_revocation_idempotent(
                    Some(fingerprint),
                    &[],
                    *cutoff_gen,
                    *quarantine_id,
                ),
            };
            if let Err(e) = res {
                self.host.pending_receiver_grant_revocations.push_front(rev);
                return Err(e);
            }
            drained_any = true;
        }
        if db.drain_durable_receiver_grant_revocations_idempotent()? > 0 {
            drained_any = true;
        }
        if let Some(pending) = self.host.pending_restrictive_research_consent.take() {
            let mut surviving = pending.consent.clone();
            surviving.v2 = true;
            let empty_consent = host::research::ResearchConsent {
                v2: true,
                ..Default::default()
            };
            let surviving_fp =
                if !pending.had_durable_quarantine_before && !surviving.surfaces.is_empty() {
                    surviving.receiver_fingerprint.as_deref()
                } else {
                    None
                };
            let main = surviving
                .surfaces
                .contains(&host::research::ResearchSurface::Main);
            let mini = surviving
                .surfaces
                .contains(&host::research::ResearchSurface::Mini);
            let surviving_legacy = match (main, mini) {
                (true, true) => "both",
                (true, false) => "on",
                _ => "off",
            };
            let surviving_v2_json = surviving.to_json();
            let fallback_target =
                if surviving.surfaces.is_empty() && !pending.had_durable_quarantine_before {
                    &surviving
                } else {
                    &empty_consent
                };
            let fallback_v2_json = fallback_target.to_json();
            let preserve_sp_surviving = pending.preserve_sidepanel_emergency
                || self.host.sidepanel_quarantined_after_revocation_failure
                || self.host.pending_sidepanel_emergency_persistence;
            let preserve_sp_fallback = preserve_sp_surviving
                || surviving
                    .surfaces
                    .contains(&host::research::ResearchSurface::Sidepanel);
            // Single atomic `BEGIN IMMEDIATE` shutdown drain (`R20-P1-01`, `R20-P1-03`):
            // verifies existing grant & revocation inside the transaction (ZERO TOCTOU, NEVER
            // inserts into `receiver_grants`) and atomically persists `scope='sidepanel_emergency'`
            // whenever emergency suspension must survive restart!
            let kept_surviving = match db.save_restrictive_consent_atomic(
                &[
                    (store::Store::RESEARCH_PREF_V2, &surviving_v2_json),
                    (store::Store::RESEARCH_PREF_V1, surviving_legacy),
                ],
                &[
                    (store::Store::RESEARCH_PREF_V2, &fallback_v2_json),
                    (store::Store::RESEARCH_PREF_V1, "off"),
                ],
                surviving_fp,
                preserve_sp_surviving,
                preserve_sp_fallback,
            ) {
                Ok(kept) => kept,
                Err(store::taints::RestrictiveSaveError::LookupFailed(e)) => {
                    self.host.pending_restrictive_research_consent = Some(pending);
                    return Err(e);
                }
                Err(store::taints::RestrictiveSaveError::WriteFailed {
                    reason: e,
                    confirmed_fallback,
                }) => {
                    let busy = e.contains("database is locked") || e.contains("database is busy");
                    if !busy || surviving.surfaces.is_empty() || confirmed_fallback {
                        // Permanent restrictive write failure, empty-surface disable, OR a
                        // busy commit AFTER `BEGIN IMMEDIATE` already confirmed global fallback
                        // (`R24-P1-02`, `R25-P1-03`): immediately clear live consent, advance
                        // `receiver_grant_epoch`, and cancel revoked workers BEFORE returning
                        // `Err(e)` so paused/running tasks NEVER remain operational while Quit
                        // aborts and deferred persistence waits!
                        self.host.research_revocation_quarantine = true;
                        if preserve_sp_fallback {
                            self.host.sidepanel_quarantined_after_revocation_failure = true;
                        }
                        self.host.research_consent = empty_consent.clone();
                        *self
                            .host
                            .research_consent_live
                            .write()
                            .unwrap_or_else(|e| e.into_inner()) = empty_consent.clone();
                        let _ = db;
                        self.cancel_public_research_and_isolated_workers_globally();
                        if let Some(db) = self.local.as_ref() {
                            let sp_ok = db.with_nonblocking_busy_timeout_ref(|db| {
                                let _ = db.record_research_revocation();
                                let _ = db.revoke_all_public_research_grants();
                                if preserve_sp_fallback {
                                    db.record_sidepanel_emergency_suspension().is_ok()
                                } else {
                                    true
                                }
                            });
                            if preserve_sp_fallback && !sp_ok {
                                self.host.pending_sidepanel_emergency_persistence = true;
                            }
                        }
                        let retry_consent = if busy
                            && surviving.surfaces.is_empty()
                            && !pending.had_durable_quarantine_before
                            && !confirmed_fallback
                        {
                            surviving
                        } else {
                            empty_consent
                        };
                        self.host.pending_restrictive_research_consent =
                            Some(crate::host::PendingRestrictiveConsent {
                                consent: retry_consent,
                                had_durable_quarantine_before: !busy
                                    || confirmed_fallback
                                    || pending.had_durable_quarantine_before,
                                preserve_sidepanel_emergency: preserve_sp_fallback,
                            });
                        self.sync_research_flags();
                    } else {
                        self.host.pending_restrictive_research_consent = Some(pending);
                    }
                    return Err(e);
                }
            };
            let fell_back_from_nonempty = !kept_surviving && !surviving.surfaces.is_empty();
            let committed = if kept_surviving {
                surviving
            } else {
                fallback_target.clone()
            };
            self.host.research_revocation_quarantine = false;
            self.host.pending_sidepanel_emergency_persistence = false;
            self.host.pending_empty_pref_cleanup = false;
            if (kept_surviving && preserve_sp_surviving)
                || (!kept_surviving && preserve_sp_fallback)
            {
                self.host.sidepanel_quarantined_after_revocation_failure = true;
            }
            *self
                .host
                .research_consent_live
                .write()
                .unwrap_or_else(|e| e.into_inner()) = committed.clone();
            self.host.research_consent = committed;
            drained_any = true;
            if fell_back_from_nonempty {
                // Share the exact global fallback cancellation path with ordinary restrictive
                // saves (`R23-P1-02`): if a later shutdown step (e.g. draft stash) vetoes Quit,
                // any paused/running revoked public or isolated worker is ALREADY cancelled!
                // Rebind `db` via `self.local` after the mutable call below if needed.
                let _ = db;
                self.cancel_public_research_and_isolated_workers_globally();
            }
        }
        if self.host.pending_sidepanel_emergency_persistence {
            if let Some(db) = self.local.as_ref() {
                db.record_sidepanel_emergency_suspension()?;
            }
            self.host.pending_sidepanel_emergency_persistence = false;
            self.host.sidepanel_quarantined_after_revocation_failure = true;
            drained_any = true;
        }
        // Synchronize displayed capability flags immediately after draining (`R14-P1-08`) so
        // if a subsequent fallible shutdown step (e.g. draft stash) vetoes Quit, the displayed
        // research switch and Auto routing remain strictly aligned!
        if drained_any {
            self.sync_research_flags();
        }
        Ok(())
    }

    #[cfg(not(feature = "native-runtime"))]
    pub(crate) fn drain_pending_restrictive_authorizations_for_shutdown(&mut self) -> Result<()> {
        let Some(db) = self.local.as_ref() else {
            return Ok(());
        };
        db.flush_pending_unresolved_clears_if_any()?;
        let _ = db.drain_durable_receiver_grant_revocations_idempotent()?;
        Ok(())
    }

    #[cfg(not(feature = "native-runtime"))]
    fn try_close_without_native_runtime(&mut self, cx: &mut Context<Self>) -> bool {
        if let Err(e) = self.drain_pending_restrictive_authorizations_for_shutdown() {
            self.notice = format!("无法持久化撤销授权，暂不能退出，请稍后重试：{e}");
            self.ensure_deferred_flush_if_needed(cx);
            cx.notify();
            return false;
        }
        #[cfg(test)]
        {
            self.quit_accepted_for_test = true;
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn try_close_for_revocation_gate(&mut self, cx: &mut Context<Self>) -> bool {
        #[cfg(feature = "native-runtime")]
        {
            self.try_close(cx)
        }
        #[cfg(not(feature = "native-runtime"))]
        {
            self.try_close_without_native_runtime(cx)
        }
    }

    /// Real production application quit cleanup sequence (`R6-P2-02`, `R13-P1-07`, `R29-P1-01`),
    /// invoked directly by `cx.on_app_quit` across ALL feature builds.
    pub(crate) fn perform_app_quit_cleanup(&mut self, cx: &mut Context<Self>) {
        #[cfg(feature = "native-runtime")]
        self.tabs.clear();
        #[cfg(feature = "native-runtime")]
        {
            self.host.controller = None;
            let shutdown_receipts = self.host.coordinator.stop_and_destroy_all();
            for (tid, receipt) in &shutdown_receipts {
                if let Some(Err(err)) = receipt {
                    eprintln!(
                        "[cmspark-quit] isolated task {tid} cleanup failed or unconfirmed: {err:?}"
                    );
                }
            }
            self.host.coordinator.clear_event_sinks();
            if let Some(db) = &self.local {
                self.host.stop_loops(db, None);
            }
            self.host.shutdown_outbound();
            self.host.close();
        }
        let _ = self.drain_pending_restrictive_authorizations_for_shutdown();
        let _ = self.stash(cx);
        #[cfg(feature = "native-runtime")]
        self.stash_mini_on_teardown();
        #[cfg(feature = "native-runtime")]
        let _ = self.flush_delivery(cx);
        if let Some(db) = &mut self.local {
            #[cfg(feature = "native-runtime")]
            {
                let _ = self.host.reconcile_isolated_ops_for_stop(db, None);
                let _ = db.flush_pending_terminal_repairs();
            }
            let _ = db.stop();
        }
    }

    fn settle_done_event(
        &mut self,
        ticket: u64,
        result: Result<Option<inference::CacheRead>>,
        attempt: u8,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(feature = "native-runtime"))]
        let _ = (attempt, w, cx);
        #[cfg(feature = "native-runtime")]
        self.host.research_status.remove(&ticket);
        #[cfg(feature = "native-runtime")]
        let mut next = None;
        #[cfg(feature = "native-runtime")]
        let mut retry_busy = false;
        if let Some(db) = &mut self.local {
            #[cfg(feature = "native-runtime")]
            let line_id = db.line_for_ticket(ticket);
            #[cfg(feature = "native-runtime")]
            let mut cancelled_before_commit = db.is_ticket_cancelled(ticket)
                || self
                    .host
                    .ticket_coordinator_tasks
                    .get(&ticket)
                    .is_some_and(|tid| self.host.coordinator.is_cancelled(tid));
            // Compute ONE authoritative effective disposition BEFORE durable or external
            // settlement (`R7-P1-09`, `R13-P1-05`, `R14-P1-05`) so SQLite, Coordinator, and
            // Wire ALWAYS agree — whether a contended `DoneRetry` succeeds OR exhausts!
            #[cfg(feature = "native-runtime")]
            let mut effective_result = if cancelled_before_commit
                && !result
                    .as_ref()
                    .is_err_and(|e| host::is_uncertain_error_text(e))
            {
                Err("已停止生成".to_owned())
            } else {
                result
            };
            #[cfg(not(feature = "native-runtime"))]
            let effective_result = result;
            let usage = effective_result.as_ref().ok().copied();
            #[cfg(feature = "native-runtime")]
            let is_coordinated =
                attempt > 0 || self.host.ticket_coordinator_tasks.contains_key(&ticket);
            #[cfg(feature = "native-runtime")]
            let outcome_res: Result<store::FinishOutcome> = if is_coordinated {
                db.with_nonblocking_busy_timeout(|db| {
                    self.host.flush_verified_isolated_ops(db, Some(ticket));
                });
                match db
                    .try_finish_nonblocking_outcome(ticket, effective_result.clone().map(|_| ()))
                {
                    Ok(outcome) => {
                        db.flush_pending_diagnostics_nonblocking();
                        Ok(outcome)
                    }
                    Err(store::NonblockingFinishError::Busy(_)) if attempt < 120 => {
                        retry_busy = true;
                        Ok(store::FinishOutcome::NotActive)
                    }
                    Err(store::NonblockingFinishError::Busy(e)) => {
                        // Re-sample cancellation right before queuing exhausted `DoneRetry` repair
                        // (`R18-P2-01`) so a cancellation arriving between the initial workspace
                        // snapshot and the final Busy attempt still persists `"已停止生成"`!
                        let cancelled_now = cancelled_before_commit
                            || db.is_ticket_cancelled(ticket)
                            || self
                                .host
                                .ticket_coordinator_tasks
                                .get(&ticket)
                                .is_some_and(|tid| self.host.coordinator.is_cancelled(tid));
                        if cancelled_now {
                            cancelled_before_commit = true;
                            if !effective_result
                                .as_ref()
                                .is_err_and(|err| host::is_uncertain_error_text(err))
                            {
                                effective_result = Err("已停止生成".to_owned());
                            }
                        }
                        // Queue durable `PendingTerminalRepair` instead of stranding a `'live'`
                        // row on retry exhaustion (`R7-P1-06`, `R11-P1-04`)!
                        let coord_tid = self.host.ticket_coordinator_tasks.get(&ticket).cloned();
                        let expected_loop_gen = db
                            .run_public_id(ticket)
                            .map(str::to_owned)
                            .and_then(|p| self.host.take_loop_generation_for_stop(&p));
                        // Preserve ONE authoritative disposition across SQLite, coordinator, and
                        // wire on exhausted `DoneRetry` (`R12-P1-05`, `R14-P1-05`).
                        let target_state = match &effective_result {
                            Ok(_) => e.as_str(),
                            Err(err_msg) => err_msg.as_str(),
                        };
                        db.queue_terminal_repair_with_state(
                            ticket,
                            target_state,
                            coord_tid,
                            expected_loop_gen,
                        );
                        Err(e)
                    }
                    Err(store::NonblockingFinishError::Fatal(e)) => Err(e),
                }
            } else {
                self.host.flush_verified_isolated_ops(db, Some(ticket));
                db.finish_with_outcome(ticket, effective_result.clone().map(|_| ()))
            };
            #[cfg(not(feature = "native-runtime"))]
            let finished = db.finish(ticket, effective_result.clone().map(|_| ()));
            #[cfg(feature = "native-runtime")]
            if retry_busy {
                let settlement_tx = self.settlement_tx.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    let _ = settlement_tx.try_send(SettlementEnvelope {
                        ticket: 0,
                        expected_primary: 0,
                        event: Event::DoneRetry {
                            ticket,
                            result: effective_result,
                            attempt: attempt.saturating_add(1),
                        },
                    });
                });
                return;
            }
            // Drive Coordinator, Wire, AND usage recording directly from SQLite's exact
            // committed `FinishOutcome` (including the committed reply body — `R16-P1-03`,
            // `R17-P1-03`) so neither a wire-disconnect cancel race nor post-commit SQLite
            // contention can ever split SQLite from Coordinator/Wire/cache/queue!
            #[cfg(feature = "native-runtime")]
            let (
                finished,
                settled_result,
                settled_cancelled,
                settled_usage,
                committed_body,
                committed_uncertain,
            ) = match outcome_res {
                Ok(store::FinishOutcome::CommittedOk(body)) => (
                    Ok(true),
                    effective_result,
                    false,
                    usage,
                    Some(body),
                    Some(false),
                ),
                Ok(store::FinishOutcome::CommittedStopped) => (
                    Ok(true),
                    Err("已停止生成".to_owned()),
                    true,
                    None,
                    None,
                    Some(false),
                ),
                Ok(store::FinishOutcome::CommittedOutcomeUnknown) => (
                    Ok(true),
                    Err(store::diagnostics::OUTCOME_UNKNOWN_STOP.to_owned()),
                    false,
                    None,
                    None,
                    Some(true),
                ),
                Ok(store::FinishOutcome::CommittedError(err)) => {
                    (Ok(true), Err(err), false, None, None, Some(false))
                }
                Ok(store::FinishOutcome::NotActive) => (
                    Ok(false),
                    effective_result,
                    cancelled_before_commit,
                    None,
                    None,
                    None,
                ),
                Err(e) => (
                    Err(e),
                    effective_result,
                    cancelled_before_commit,
                    None,
                    None,
                    None,
                ),
            };
            #[cfg(all(test, feature = "native-runtime"))]
            if let Some(hook) = self.host.after_finish_outcome_before_host_hook.take() {
                hook();
            }
            #[cfg(not(feature = "native-runtime"))]
            let settled_usage = usage;
            #[cfg(feature = "native-runtime")]
            {
                // Keep exhausted / coordinated `Done` settlement non-blocking (`R8-P1-06`)
                // and retain unresolved `op_ledger` entries THROUGH terminal classification
                // (`R14-P1-01`) so outstanding isolated mutations NEVER disappear under
                // `BEGIN EXCLUSIVE`!
                next = if is_coordinated {
                    db.with_nonblocking_busy_timeout(|db| {
                        self.host.finished_with_line_and_outcome(
                            db,
                            ticket,
                            line_id,
                            &settled_result,
                            &finished,
                            settled_cancelled,
                            committed_body.as_deref(),
                            committed_uncertain,
                        )
                    })
                } else {
                    self.host.finished_with_line_and_outcome(
                        db,
                        ticket,
                        line_id,
                        &settled_result,
                        &finished,
                        settled_cancelled,
                        committed_body.as_deref(),
                        committed_uncertain,
                    )
                };
                // Preserve Stop-claimed `UncertainClaimed` (and unresolved `InFlight` when
                // terminal persistence failed/exhausted) until durable repair finishes (`R8-P0-05`, `R14-P1-01`).
                self.host
                    .op_ledger
                    .clear_settled_for_ticket_with_mode(ticket, finished.is_err());
            }
            match finished {
                Ok(true) => {
                    if let Some(read) = settled_usage {
                        self.cache.record(ticket, read);
                    }
                }
                Ok(false) => {}
                Err(e) => self.notice = e,
            }
            self.cache.pending.remove(&ticket);
        }
        #[cfg(feature = "native-runtime")]
        self.reconcile_committed_deferred_not_dispatched(cx);
        #[cfg(feature = "native-runtime")]
        self.ensure_deferred_flush_if_needed(cx);
        #[cfg(feature = "native-runtime")]
        if let Some(id) = next {
            self.drain_host(&id, w, cx);
        }
        #[cfg(feature = "native-runtime")]
        self.update_menu();
        #[cfg(feature = "native-runtime")]
        if attempt > 0 {
            self.sync_list(false, cx);
            cx.notify();
        }
    }

    /// Reconcile live `Store::lines` and `TaskCoordinator::outcome_unknown` for every
    /// deferred `Outcome::NotDispatched` settlement that just committed into SQLite (`R8-P1-07`, `R9-P1-02`).
    #[cfg(feature = "native-runtime")]
    fn reconcile_committed_deferred_not_dispatched(&mut self, cx: &mut Context<Self>) {
        self.reconcile_committed_deferred_not_dispatched_inner(false, cx);
    }

    #[cfg(feature = "native-runtime")]
    fn reconcile_committed_deferred_not_dispatched_inner(
        &mut self,
        from_deferred_flush: bool,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        let mut retry_needed = false;
        while let Some(db) = self.local.as_ref() {
            let op_ids = db.take_committed_deferred_not_dispatched();
            if op_ids.is_empty() {
                break;
            }
            let Some(db) = self.local.as_mut() else {
                break;
            };
            let mut failed_ids = Vec::new();
            for op_id in op_ids {
                match db.with_nonblocking_busy_timeout(|db| {
                    db.refresh_after_not_dispatched_reconcile(op_id)
                }) {
                    Ok(Some((_line, false))) => {
                        changed = true;
                        if let Some(tid) = self.host.op_coordinator_task(op_id) {
                            self.host
                                .coordinator
                                .clear_outcome_unknown_if_reconciled(&tid);
                        }
                        self.host.remove_op_coordinator_task(op_id);
                    }
                    Ok(Some((_, true))) | Ok(None) => {
                        self.host.remove_op_coordinator_task(op_id);
                    }
                    Err(_) => {
                        // Transient SQLite read failure (`R9-P1-02`): retain both the
                        // pending op_id and its immutable `op_id -> task_id` mapping for retry!
                        failed_ids.push(op_id);
                    }
                }
            }
            if !failed_ids.is_empty() {
                for op_id in failed_ids {
                    db.requeue_committed_deferred_not_dispatched(op_id);
                }
                retry_needed = true;
                break;
            }
        }
        // Only schedule attempt 0 when called outside `run_deferred_settlement_flush` (`R12-P2-02`)
        // so the outer scheduler preserves progressive `25 -> 100 -> 500ms` backoff!
        if retry_needed && !from_deferred_flush {
            self.schedule_deferred_settlement_flush(0, cx);
        }
        if changed {
            cx.notify();
        }
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn has_pending_deferred_work(&self) -> bool {
        let has_actionable_loop_stop = self.local.as_ref().is_some_and(|db| {
            self.host.pending_loop_stops.iter().any(|(pub_id, g)| {
                self.host.loop_generation_still_owned_for_stop(pub_id, *g)
                    && db.run_ticket_for_public_id(pub_id).is_none()
            })
        });
        self.host.pending_restrictive_research_consent.is_some()
            || self.host.pending_sidepanel_emergency_persistence
            || self.host.pending_empty_pref_cleanup
            || self.host.pending_pairing_id.is_some()
            || self.host.pending_config_broadcast
            || self.host.research_consent_indeterminate
            || self.host.pending_research_flags_refresh
            || has_actionable_loop_stop
            || !self.host.pending_category_revocations.is_empty()
            || !self.host.pending_receiver_grant_revocations.is_empty()
            || self.local.as_ref().is_some_and(|db| {
                db.has_pending_verified_settlements()
                    || db.has_pending_not_dispatched_reconciles()
                    || db.has_pending_terminal_repairs()
                    || db.has_pending_quarantine_rechecks()
                    || db.has_pending_unresolved_clears()
                    || db.with_nonblocking_busy_timeout_ref(|db| {
                        db.has_pending_durable_receiver_revocations()
                            .unwrap_or(true)
                    })
            })
    }

    #[cfg(not(feature = "native-runtime"))]
    pub(crate) fn has_pending_deferred_work(&self) -> bool {
        self.local.as_ref().is_some_and(|db| {
            db.has_pending_unresolved_clears()
                || db.with_nonblocking_busy_timeout_ref(|db| {
                    db.has_pending_durable_receiver_revocations()
                        .unwrap_or(true)
                })
        })
    }

    pub(crate) fn ensure_deferred_flush_if_needed(&mut self, cx: &mut Context<Self>) {
        if self.has_pending_deferred_work() {
            self.schedule_deferred_settlement_flush(0, cx);
        }
    }

    fn run_deferred_settlement_flush(&mut self, attempt: u8, cx: &mut Context<Self>) {
        self.deferred_flush_scheduled = false;
        self.deferred_flush_task = None;
        self.flush_deferred_settlements_and_reconcile(cx);
        // NEVER give up permanently on pending deferred settlements, terminal stop repairs,
        // uncommitted live-state refreshes, or restrictive consent/revocation retries (`R9-P1-02`,
        // `R10-P1-02`, `R10-P1-05`, `R29-P1-01`): keep rescheduling with bounded backoff until
        // SQLite unlocks and reconciliation completes (or workspace closes).
        if self.has_pending_deferred_work() {
            self.schedule_deferred_settlement_flush(attempt, cx);
        }
    }

    #[cfg(not(feature = "native-runtime"))]
    pub(crate) fn flush_deferred_settlements_and_reconcile(&mut self, cx: &mut Context<Self>) {
        if let Some(db) = self.local.as_ref() {
            let drained = db.with_nonblocking_busy_timeout_ref(|db| {
                let flushed = db.flush_pending_unresolved_clears_if_any().is_ok();
                let removed = db
                    .drain_durable_receiver_grant_revocations_idempotent()
                    .unwrap_or(0);
                flushed || removed > 0
            });
            if drained {
                cx.notify();
            }
        }
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn flush_deferred_settlements_and_reconcile(&mut self, cx: &mut Context<Self>) {
        let mut repaired = Vec::new();
        let mut retired_tickets = Vec::new();
        if let Some(db) = self.local.as_mut() {
            db.with_nonblocking_busy_timeout(|db| {
                db.flush_deferred_verified_settlements();
                repaired = db.flush_pending_terminal_repairs();
                db.flush_pending_quarantine_rechecks();
            });
            retired_tickets = db.take_retired_repair_tickets();
        }
        for tk in retired_tickets {
            self.host.op_ledger.clear_ticket(tk);
        }
        if !repaired.is_empty() {
            for (repair, uncertain) in repaired {
                if uncertain {
                    // Promote coordinator status to `OutcomeUnknown` whenever deferred repair
                    // discovers durable uncertainty (`R11-P1-01`).
                    if let Some(tid) = repair.coordinator_task_id.as_deref() {
                        let task_gen = self.host.coordinator.current_generation(tid).unwrap_or(0);
                        self.host.coordinator.latch_outcome_unknown(
                            tid,
                            task_gen,
                            "延迟核对发现已派发外部写操作结果未确认，已禁止自动重试。",
                        );
                    }
                } else {
                    if let Some(tid) = repair.coordinator_task_id.as_deref() {
                        let reconciled_status = if repair.state == "已停止生成" {
                            crate::host::coordinator::TaskStatus::Stopped
                        } else {
                            crate::host::coordinator::TaskStatus::Failed
                        };
                        self.host
                            .coordinator
                            .clear_outcome_unknown_to_status(tid, reconciled_status);
                    }
                }
                // Always retire `repair.ticket` from `op_ledger` once its durable terminal
                // repair has committed (both uncertain and non-uncertain — `R15-P2-03`):
                // `clear_ticket` preserves any `UncertainClaimed` IDs in bounded `retired_uncertain`!
                self.host.op_ledger.clear_ticket(repair.ticket);
                // Persist `StoppedUser` against loop progress ONLY when this exact stopped turn's
                // loop generation is still unreplaced (`R11-P1-06`). If an ordinary loop-less
                // successor run is currently active on the thread, transfer `(pub_id, expected_gen)`
                // into `pending_loop_stops` instead of dropping it (`R14-P2-01`) so it persists
                // once the successor finishes!
                if let (Some(db), Some(pub_id), Some(expected_gen)) = (
                    self.local.as_mut(),
                    repair.public_id.as_deref(),
                    repair.expected_loop_gen,
                ) && self
                    .host
                    .loop_generation_still_owned_for_stop(pub_id, expected_gen)
                {
                    if db.ticket_for(repair.thread).is_some() {
                        self.host
                            .queue_pending_loop_stop(pub_id.to_owned(), expected_gen);
                    } else {
                        let stop_res = db.with_nonblocking_busy_timeout(|db| {
                            self.host.stop_progress(db, pub_id)
                        });
                        if let Err(e) = stop_res
                            && (e.contains("database is locked") || e.contains("database is busy"))
                        {
                            self.host
                                .queue_pending_loop_stop(pub_id.to_owned(), expected_gen);
                        }
                    }
                }
            }
            self.sync_list(false, cx);
            self.update_menu();
            cx.notify();
        }
        // Flush deferred loop-stop persistence queued by contended `toggle_host_tools` or
        // finished-parent abort (`R12-P1-08`, `R12-P2-01`) while preserving successor-loop isolation:
        // if an ordinary (loop-less) successor run is currently active on the thread, defer the
        // old generation's loop-stop rather than discarding it so it persists once the successor ends!
        let mut deferred_for_active_successor = Vec::new();
        while let Some((pub_id, expected_gen)) = self.host.pending_loop_stops.pop_front() {
            if !self
                .host
                .loop_generation_still_owned_for_stop(&pub_id, expected_gen)
            {
                continue;
            }
            let Some(db) = self.local.as_ref() else {
                break;
            };
            if db.run_ticket_for_public_id(&pub_id).is_some() {
                deferred_for_active_successor.push((pub_id, expected_gen));
                continue;
            }
            let res: Result<Option<bool>> = db.with_nonblocking_busy_timeout_ref(|db| {
                let row = db.host_id(&pub_id, false)?;
                if db.ticket_for(row).is_some() {
                    return Ok(None);
                }
                self.host.stop_progress(db, &pub_id).map(Some)
            });
            match res {
                Ok(Some(_)) => {}
                Ok(None) => {
                    deferred_for_active_successor.push((pub_id, expected_gen));
                }
                Err(e) if e.contains("database is locked") || e.contains("database is busy") => {
                    self.host
                        .pending_loop_stops
                        .push_front((pub_id, expected_gen));
                    break;
                }
                Err(_) => {}
            }
        }
        for entry in deferred_for_active_successor {
            self.host.pending_loop_stops.push_back(entry);
        }
        // Flush deferred receiver-category revocations queued under `BEGIN EXCLUSIVE` (`R12-P1-11`,
        // `R13-P1-08`) using the idempotent persistence helper that preserves `revocation_epoch` for
        // unrelated subsequently authorized receivers!
        let mut category_revoked_any = false;
        while let Some((receiver, category)) = self.host.pending_category_revocations.pop_front() {
            let Some(db) = self.local.as_ref() else {
                break;
            };
            let res = db.with_nonblocking_busy_timeout_ref(|db| {
                db.persist_receiver_category_revocation_idempotent(&receiver, category)
            });
            match res {
                Ok(()) => {
                    category_revoked_any = true;
                }
                Err(_) => {
                    // Retain unresolved restrictive category revocations on ANY persistence
                    // failure (Busy, ignored DELETE, readback failure, or transient storage error)
                    // until verified durable settlement or explicit superseding authorization
                    // (`R14-P1-06`) so ordinary Quit cannot discard the revocation!
                    self.host
                        .pending_category_revocations
                        .push_front((receiver, category));
                    break;
                }
            }
        }
        if category_revoked_any {
            cx.notify();
        }
        // Flush deferred receiver-wide grant revocations covering ALL DataCategory grants
        // WITHOUT bumping `revocation_epoch` (`R25-P1-02`, `R26-P1-02`, `R26-P1-04`, `R26-P1-05`)!
        let mut receiver_revoked_any = false;
        while let Some(rev) = self.host.pending_receiver_grant_revocations.pop_front() {
            let Some(db) = self.local.as_ref() else {
                self.host.pending_receiver_grant_revocations.push_front(rev);
                break;
            };
            let res = db.with_nonblocking_busy_timeout_ref(|db| match &rev {
                host::PendingReceiverRevocation::AllExcept {
                    keep_fps,
                    cutoff_gen,
                    quarantine_id,
                } => db.persist_receiver_grant_revocation_idempotent(
                    None,
                    keep_fps,
                    *cutoff_gen,
                    *quarantine_id,
                ),
                host::PendingReceiverRevocation::AllExceptPersistedMinutes {
                    cutoff_gen,
                    quarantine_id,
                } => {
                    db.persist_all_except_persisted_minutes_idempotent(*cutoff_gen, *quarantine_id)
                }
                host::PendingReceiverRevocation::ForFingerprint {
                    fingerprint,
                    cutoff_gen,
                    quarantine_id,
                } => db.persist_receiver_grant_revocation_idempotent(
                    Some(fingerprint),
                    &[],
                    *cutoff_gen,
                    *quarantine_id,
                ),
            });
            match res {
                Ok(()) => receiver_revoked_any = true,
                Err(_) => {
                    self.host.pending_receiver_grant_revocations.push_front(rev);
                    break;
                }
            }
        }
        if let Some(db) = self.local.as_ref()
            && let Ok(n) = db.with_nonblocking_busy_timeout_ref(
                Store::drain_durable_receiver_grant_revocations_idempotent,
            )
            && n > 0
        {
            receiver_revoked_any = true;
        }
        if receiver_revoked_any {
            cx.notify();
        }
        // Flush deferred pairing extension ID persistence ONLY if bound to the STILL-ACTIVE
        // server generation & extension ID (`R25-P1-06`, `R26-P2-02`).
        if let Some((srv_gen, ext_id)) = self.host.pending_pairing_id.take() {
            let still_current = srv_gen == self.host.server_generation
                && self
                    .host
                    .server
                    .as_ref()
                    .and_then(host::wire::Server::extension_id)
                    == Some(ext_id.as_str());
            if still_current {
                if let Some(db) = self.local.as_ref() {
                    let res: Result<()> = db.with_nonblocking_busy_timeout_ref(|db| {
                        if db.get("paired_extension")?.as_deref() != Some(ext_id.as_str()) {
                            db.set("paired_extension", &ext_id)?;
                        }
                        Ok(())
                    });
                    if res.is_err() {
                        self.host.pending_pairing_id = Some((srv_gen, ext_id));
                    }
                } else {
                    self.host.pending_pairing_id = Some((srv_gen, ext_id));
                }
            }
        }
        // Flush deferred nonblocking configuration broadcasts from Connect contention (`R26-P1-08`).
        if self.host.pending_config_broadcast {
            self.host_config_changed_nonblocking(cx);
        }
        self.reconcile_committed_deferred_not_dispatched_inner(true, cx);
        if let Some(pending_consent) = self.host.pending_restrictive_research_consent.take() {
            let _ = self.retry_pending_restrictive_research_consent(pending_consent, cx);
        }
        // Persist `sidepanel_emergency` marker FIRST (and atomically WITH empty preference
        // cleanup below, `R27-P1-04`), so wiping stale `PREFERENCE_V2` can NEVER erase
        // Sidepanel quarantine evidence before the durable emergency marker is committed!
        if self.host.pending_sidepanel_emergency_persistence
            && let Some(db) = self.local.as_ref()
            && db
                .with_nonblocking_busy_timeout_ref(Store::record_sidepanel_emergency_suspension)
                .is_ok()
        {
            self.host.pending_sidepanel_emergency_persistence = false;
            self.host.sidepanel_quarantined_after_revocation_failure = true;
        }
        // Eventual canonical `PREFERENCE_V2` cleanup after emergency markers succeeded while
        // the original preference write failed (`R25-P2-01`, `R27-P1-04`)!
        if self.host.pending_empty_pref_cleanup {
            if !self.host.research_consent.surfaces.is_empty() {
                self.host.pending_empty_pref_cleanup = false;
            } else if !self.host.pending_sidepanel_emergency_persistence
                && let Some(db) = self.local.as_ref()
            {
                let empty_v2 = host::research::ResearchConsent {
                    v2: true,
                    ..Default::default()
                }
                .to_json();
                let need_sp_marker = self.host.sidepanel_quarantined_after_revocation_failure;
                let res = db.with_nonblocking_busy_timeout_ref(|db| {
                    db.wipe_stale_research_prefs_atomic(&empty_v2, need_sp_marker)
                });
                if res.is_ok() {
                    self.host.pending_empty_pref_cleanup = false;
                }
            }
        }
        if self.host.research_consent_indeterminate || self.host.pending_research_flags_refresh {
            self.sync_research_flags();
            if !self.host.research_consent_indeterminate
                && !self.host.pending_research_flags_refresh
            {
                cx.notify();
            }
        }
    }

    fn schedule_deferred_settlement_flush(&mut self, attempt: u8, cx: &mut Context<Self>) {
        if self.deferred_flush_scheduled || self.local.is_none() {
            return;
        }
        self.deferred_flush_scheduled = true;
        let delay_ms = if attempt < 40 {
            25
        } else if attempt < 120 {
            100
        } else {
            500
        };
        #[cfg(all(test, feature = "native-runtime"))]
        self.host.deferred_flush_delays_ms.push(delay_ms);
        let next_attempt = attempt.saturating_add(1);
        self.deferred_flush_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(delay_ms))
                .await;
            let _ = this.update(cx, |s, cx| {
                s.run_deferred_settlement_flush(next_attempt, cx);
            });
        }));
    }

    /// Reconcile unsent takeover draft ownership to the active `(task_id, task_generation)`
    /// (`R7-P1-04`, `R9-P1-07`, `R10-P1-10`): ALWAYS invokes `set_value("")` on every
    /// ownership transition — even when the visible text is already empty — so GPUI's
    /// `undo_manager` is cleared and Undo in Task B can NEVER restore deleted text from Task A!
    #[cfg(feature = "native-runtime")]
    pub(crate) fn reconcile_takeover_input_owner(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_owner = self.selected_isolated_task_view().and_then(|v| {
            (v.takeover_view_open && !v.outcome_unknown).then_some((v.task_id, v.task_generation))
        });
        let owner_changed = self.takeover_input_owner != active_owner;
        if owner_changed
            || (active_owner.is_none() && !self.takeover_input.read(cx).value().is_empty())
        {
            self.takeover_input_owner = active_owner;
            self.takeover_input
                .update(cx, |inp, cx| inp.set_value(String::new(), w, cx));
        }
    }

    /// Non-blocking SQLite reservation for `Event::IsolatedOpStart` (`R7-P1-07`, `R7-P1-08`):
    /// uses `busy_timeout = 0` so SQLite write contention NEVER stalls GPUI for 5s, retries
    /// off-thread while the worker still awaits `reply`, and records immutable `op_id -> task_id`
    /// identity for late `NotDispatched` reconciliation.
    #[cfg(feature = "native-runtime")]
    fn handle_isolated_op_start(
        &mut self,
        ticket: u64,
        tool: String,
        claim: Arc<std::sync::Mutex<host::coordinator::runtime::IsolatedStartClaim>>,
        reply: mpsc::Sender<Result<i64>>,
        attempt: u8,
        cx: &mut Context<Self>,
    ) {
        let mut claim_guard = claim.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(
            *claim_guard,
            host::coordinator::runtime::IsolatedStartClaim::Abandoned
        ) {
            return;
        }
        let start_res = match &mut self.local {
            Some(db) if db.is_ticket_active_and_uncancelled(ticket) => {
                db.try_start_operation_dispatched_nonblocking(ticket, &tool, true)
            }
            Some(_) => Err(store::NonblockingFinishError::Fatal(
                inference::CANCELLED.into(),
            )),
            None => Err(store::NonblockingFinishError::Fatal(
                "本地工作区已关闭，未派发写操作。".into(),
            )),
        };
        match start_res {
            Ok(op_id) => {
                self.host.op_ledger.register_in_flight(op_id, ticket, &tool);
                if let Some(tid) = self.host.ticket_coordinator_tasks.get(&ticket).cloned() {
                    self.host.record_op_coordinator_task(op_id, tid);
                }
                *claim_guard = host::coordinator::runtime::IsolatedStartClaim::Committed(op_id);
                drop(claim_guard);
                if reply.send(Ok(op_id)).is_err() {
                    self.host.op_ledger.publish_outcome(
                        op_id,
                        ticket,
                        &tool,
                        store::diagnostics::Outcome::NotDispatched,
                    );
                    let mut deferred = false;
                    if let Some(db) = &mut self.local
                        && db
                            .with_nonblocking_busy_timeout(|db| {
                                db.finish_operation_by_id(
                                    op_id,
                                    ticket,
                                    &tool,
                                    store::diagnostics::Outcome::NotDispatched,
                                )
                            })
                            .is_err()
                    {
                        db.defer_verified_settlement(
                            op_id,
                            &tool,
                            store::diagnostics::Outcome::NotDispatched,
                        );
                        deferred = true;
                    }
                    self.host.op_ledger.remove_op(op_id);
                    if !deferred {
                        self.host.remove_op_coordinator_task(op_id);
                    } else {
                        self.schedule_deferred_settlement_flush(0, cx);
                    }
                }
            }
            Err(store::NonblockingFinishError::Busy(_)) if attempt < 40 => {
                drop(claim_guard);
                let settlement_tx = self.settlement_tx.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                    let _ = settlement_tx.try_send(SettlementEnvelope {
                        ticket: 0,
                        expected_primary: 0,
                        event: Event::IsolatedOpStartRetry {
                            ticket,
                            tool,
                            claim,
                            reply,
                            attempt: attempt.saturating_add(1),
                        },
                    });
                });
            }
            Err(
                store::NonblockingFinishError::Busy(e) | store::NonblockingFinishError::Fatal(e),
            ) => {
                drop(claim_guard);
                let _ = reply.send(Err(e));
            }
        }
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn coordinator_task_sink(
        &self,
        ticket: u64,
    ) -> Arc<dyn Fn(host::coordinator::TaskEvent) + Send + Sync> {
        let tx = self.tx.clone();
        let settlement_tx = self.settlement_tx.clone();
        let task_key = ticket | TASK_EVENT_TICKET_BIT;
        // Serialize primary send, primary count increment, and settlement fallback under ONE
        // mutex; once fallback latches (`guard.1 = true`), route ALL subsequent events
        // (both critical and noncritical) through `settlement_tx` in strict FIFO order
        // so noncritical step events neither overtake nor drop after fallback (`R5-P2-04`, `R6-P2-04`).
        let state = Arc::new(std::sync::Mutex::new((0u64, false)));
        Arc::new(move |ev| {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.1 {
                let _ = settlement_tx.try_send(SettlementEnvelope {
                    ticket: task_key,
                    expected_primary: guard.0,
                    event: Event::Task(ticket, ev),
                });
                return;
            }
            match tx.try_send(Event::Task(ticket, ev)) {
                Ok(()) => {
                    guard.0 = guard.0.saturating_add(1);
                }
                Err(async_channel::TrySendError::Full(returned)) => {
                    guard.1 = true;
                    let _ = settlement_tx.try_send(SettlementEnvelope {
                        ticket: task_key,
                        expected_primary: guard.0,
                        event: returned,
                    });
                }
                Err(_) => {}
            }
        })
    }

    fn stop_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(db) = self.local.as_ref() {
            self.stop_thread_generation(db.selected, cx);
        } else {
            self.stop(cx);
        }
    }

    #[cfg(feature = "native-runtime")]
    fn signal_generation_stop(&self, ticket: u64) {
        if let Some(db) = self.local.as_ref() {
            db.signal_cancel_in_memory(ticket);
            self.host
                .op_ledger
                .claim_in_flight_uncertain_in_memory(Some(ticket));
        }
        if let Some(tid) = self.host.ticket_coordinator_tasks.get(&ticket) {
            self.host.coordinator.signal_cancel(tid);
        }
    }

    fn stop_thread_generation(&mut self, thread_row: i64, cx: &mut Context<Self>) {
        // Resolve ticket and signal cancellation purely in memory FIRST — ZERO SQLite I/O
        // before signalling the worker & claiming in-flight ops (`R9-P1-01`).
        #[cfg(feature = "native-runtime")]
        let active_early = self.local.as_ref().and_then(|db| db.ticket_for(thread_row));
        #[cfg(feature = "native-runtime")]
        if let Some(ticket) = active_early {
            self.signal_generation_stop(ticket);
        }
        self.finish_thread_stop(thread_row, cx);
    }

    fn finish_thread_stop(&mut self, thread_row: i64, cx: &mut Context<Self>) {
        #[cfg(feature = "native-runtime")]
        let active_early = self.local.as_ref().and_then(|db| db.ticket_for(thread_row));
        #[cfg(feature = "native-runtime")]
        let target_public = self.local.as_mut().and_then(|db| {
            active_early
                .and_then(|tk| db.run_public_id(tk).map(str::to_owned))
                .or_else(|| {
                    db.selected_public_id_cached()
                        .filter(|_| db.selected == thread_row)
                        .map(str::to_owned)
                })
                .or_else(|| db.with_nonblocking_busy_timeout(|db| db.public_id(thread_row).ok()))
        });
        #[cfg(feature = "native-runtime")]
        if let Some(public) = target_public.as_deref() {
            self.host.coordinator.signal_cancel_for_thread(public);
            // Propagate nonblocking cancellation to child fleet workers (`R10-P1-03`).
            self.reap_workers_nonblocking(Some(public));
            self.ensure_deferred_flush_if_needed(cx);
        }
        if let Some(db) = &mut self.local {
            #[cfg(feature = "native-runtime")]
            {
                let active = db.ticket_for(thread_row);
                let line_id = active.and_then(|ticket| db.line_for_ticket(ticket));
                if let Some(ticket) = active {
                    let has_in_flight_ext = target_public
                        .as_deref()
                        .is_some_and(|p| self.host.in_flight_side_effect(p).is_some());
                    let expected_loop_gen = target_public
                        .as_deref()
                        .and_then(|p| self.host.take_loop_generation_for_stop(p));
                    let mut mark_failed = db.with_nonblocking_busy_timeout(|db| {
                        let mut failed =
                            self.host.reconcile_isolated_ops_for_stop(db, Some(ticket));
                        if let Some(public) = target_public
                            .as_deref()
                            .map(str::to_owned)
                            .or_else(|| db.public_id(thread_row).ok())
                            && let Some(tool) =
                                self.host.in_flight_side_effect(&public).map(str::to_owned)
                            && db.mark_operation_uncertain(ticket, &tool).is_err()
                        {
                            failed = true;
                        }
                        failed
                    });
                    match db.try_finish_nonblocking_outcome(ticket, Err("已停止生成".into())) {
                        Ok(outcome) => {
                            if outcome.committed() {
                                let uncertain = mark_failed
                                    || matches!(
                                        outcome,
                                        store::FinishOutcome::CommittedOutcomeUnknown
                                    )
                                    || has_in_flight_ext
                                    || self.host.op_ledger.has_uncertain_for_ticket(ticket);
                                let (authoritative_target, queue_loop_stop) = db
                                    .with_nonblocking_busy_timeout(|db| {
                                        let target = if uncertain {
                                            line_id.and_then(|line| {
                                                db.uncertain_operation_target_result(line).ok()
                                            })
                                        } else {
                                            None
                                        };
                                        let mut deferred_loop = None;
                                        let stop_pub = target_public
                                            .as_deref()
                                            .map(str::to_owned)
                                            .or_else(|| db.public_id(thread_row).ok());
                                        if let Some(public) = stop_pub
                                            && let Err(e) = self.host.stop_progress(db, &public)
                                            && (e.contains("database is locked")
                                                || e.contains("database is busy"))
                                            && let Some(expected_gen) = expected_loop_gen
                                        {
                                            deferred_loop = Some((public, expected_gen));
                                        }
                                        (target, deferred_loop)
                                    });
                                if let Some((public, expected_gen)) = queue_loop_stop {
                                    self.host.queue_pending_loop_stop(public, expected_gen);
                                }
                                self.cache.pending.remove(&ticket);
                                if mark_failed {
                                    self.host.op_ledger.clear_settled_for_ticket(ticket);
                                } else {
                                    self.host.op_ledger.clear_ticket(ticket);
                                }
                                self.host.retire_uncertain_with_target(
                                    ticket,
                                    uncertain,
                                    authoritative_target,
                                );
                            } else {
                                self.cache.pending.remove(&ticket);
                                self.host.op_ledger.clear_settled_for_ticket(ticket);
                            }
                            self.reconcile_committed_deferred_not_dispatched(cx);
                            self.ensure_deferred_flush_if_needed(cx);
                        }
                        Err(store::NonblockingFinishError::Busy(_)) => {
                            // Transient SQLite contention (`R8-P1-06`, `R10-P1-05`, `R11-P1-01`):
                            // honor in-flight Chrome side-effect writes AND `mark_failed` so wire,
                            // coordinator, and SQLite ALL agree on `OutcomeUnknown`, while zero-
                            // mutation turns repair cleanly once SQLite unlocks!
                            let coord_tid =
                                self.host.ticket_coordinator_tasks.get(&ticket).cloned();
                            let has_uncertain = mark_failed
                                || has_in_flight_ext
                                || line_id.is_some_and(|line| {
                                    db.has_dispatched_or_uncertain_for_line_nonblocking(line)
                                })
                                || self.host.op_ledger.has_uncertain_for_ticket(ticket);
                            db.queue_terminal_repair_for_busy_stop(
                                ticket,
                                coord_tid,
                                expected_loop_gen,
                            );
                            self.cache.pending.remove(&ticket);
                            self.host.research_status.remove(&ticket);
                            self.host.op_ledger.clear_settled_for_ticket(ticket);
                            self.host
                                .retire_uncertain_with_target(ticket, has_uncertain, None);
                            self.ensure_deferred_flush_if_needed(cx);
                        }
                        Err(store::NonblockingFinishError::Fatal(e)) => {
                            mark_failed = true;
                            if mark_failed {
                                db.quarantine_failed_stop(thread_row);
                            }
                            db.retire_failed_finish_ticket(ticket);
                            self.cache.pending.remove(&ticket);
                            self.host.op_ledger.clear_settled_for_ticket(ticket);
                            self.host.retire_uncertain_with_target(ticket, true, None);
                            self.notice = e;
                        }
                    }
                }
                if self
                    .local
                    .as_ref()
                    .is_some_and(|db| db.selected == thread_row)
                {
                    self.sync_list(false, cx);
                }
                self.update_menu();
                cx.notify();
            }
            #[cfg(not(feature = "native-runtime"))]
            {
                if let Err(e) = db.stop_thread(thread_row) {
                    self.notice = e;
                }
                self.sync_list(false, cx);
                cx.notify();
            }
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(db) = &mut self.local {
            #[cfg(feature = "native-runtime")]
            {
                // Signal in-memory cancellation & claim in-flight isolated ops IMMEDIATELY
                // BEFORE touching SQLite so Stop All never blocks GPUI under SQLite lock
                // contention (`R5-P1-01`, `R9-P0-02`, `R9-P1-01`).
                db.signal_stop_all();
                self.host
                    .op_ledger
                    .claim_in_flight_uncertain_in_memory(None);
                self.host.coordinator.signal_cancel_all();
                let active_runs = db.active_ticket_threads();
                for (ticket, thread_row) in active_runs {
                    let line_id = db.line_for_ticket(ticket);
                    let public_opt = db.run_public_id(ticket).map(str::to_owned).or_else(|| {
                        db.with_nonblocking_busy_timeout(|db| db.public_id(thread_row).ok())
                    });
                    let has_in_flight_ext = public_opt
                        .as_deref()
                        .is_some_and(|p| self.host.in_flight_side_effect(p).is_some());
                    let expected_loop_gen = public_opt
                        .as_deref()
                        .and_then(|p| self.host.take_loop_generation_for_stop(p));
                    let mark_failed = db.with_nonblocking_busy_timeout(|db| {
                        let mut failed =
                            self.host.reconcile_isolated_ops_for_stop(db, Some(ticket));
                        if let Some(public) = public_opt.as_deref()
                            && let Some(tool) =
                                self.host.in_flight_side_effect(public).map(str::to_owned)
                            && db.mark_operation_uncertain(ticket, &tool).is_err()
                        {
                            failed = true;
                        }
                        failed
                    });
                    match db.try_finish_nonblocking_outcome(ticket, Err("已停止生成".into())) {
                        Ok(outcome) => {
                            if outcome.committed() {
                                let uncertain = mark_failed
                                    || matches!(
                                        outcome,
                                        store::FinishOutcome::CommittedOutcomeUnknown
                                    )
                                    || has_in_flight_ext
                                    || self.host.op_ledger.has_uncertain_for_ticket(ticket);
                                let (authoritative_target, queue_loop_stop) = db
                                    .with_nonblocking_busy_timeout(|db| {
                                        let target = if uncertain {
                                            line_id.and_then(|line| {
                                                db.uncertain_operation_target_result(line).ok()
                                            })
                                        } else {
                                            None
                                        };
                                        let mut deferred_loop = None;
                                        if let Some(public) = public_opt.as_deref()
                                            && let Err(e) = self.host.stop_progress(db, public)
                                            && (e.contains("database is locked")
                                                || e.contains("database is busy"))
                                            && let Some(expected_gen) = expected_loop_gen
                                        {
                                            deferred_loop = Some((public.to_owned(), expected_gen));
                                        }
                                        (target, deferred_loop)
                                    });
                                if let Some((public, expected_gen)) = queue_loop_stop {
                                    self.host.queue_pending_loop_stop(public, expected_gen);
                                }
                                self.cache.pending.remove(&ticket);
                                self.host.research_status.remove(&ticket);
                                if mark_failed {
                                    self.host.op_ledger.clear_settled_for_ticket(ticket);
                                } else {
                                    self.host.op_ledger.clear_ticket(ticket);
                                }
                                self.host.retire_uncertain_with_target(
                                    ticket,
                                    uncertain,
                                    authoritative_target,
                                );
                            } else {
                                self.cache.pending.remove(&ticket);
                                self.host.research_status.remove(&ticket);
                                self.host.op_ledger.clear_settled_for_ticket(ticket);
                            }
                        }
                        Err(store::NonblockingFinishError::Busy(e)) => {
                            // Transient SQLite contention (`R10-P1-05`, `R11-P1-01`): honor
                            // in-flight Chrome side-effect writes AND `mark_failed`, immediately
                            // retire the cancelled ticket (`R16-P1-04`, `R9-P1-01`), preserve any
                            // `UncertainClaimed` ops (`R9-P0-02`), and queue durable terminal
                            // repair bound to `(ticket, line)`!
                            let coord_tid =
                                self.host.ticket_coordinator_tasks.get(&ticket).cloned();
                            let has_uncertain = mark_failed
                                || has_in_flight_ext
                                || line_id.is_some_and(|line| {
                                    db.has_dispatched_or_uncertain_for_line_nonblocking(line)
                                })
                                || self.host.op_ledger.has_uncertain_for_ticket(ticket);
                            db.queue_terminal_repair_for_busy_stop(
                                ticket,
                                coord_tid,
                                expected_loop_gen,
                            );
                            self.cache.pending.remove(&ticket);
                            self.host.research_status.remove(&ticket);
                            self.host.op_ledger.clear_settled_for_ticket(ticket);
                            self.host
                                .retire_uncertain_with_target(ticket, has_uncertain, None);
                            self.notice = e;
                        }
                        Err(store::NonblockingFinishError::Fatal(e)) => {
                            db.quarantine_failed_stop(thread_row);
                            db.retire_failed_finish_ticket(ticket);
                            self.cache.pending.remove(&ticket);
                            self.host.research_status.remove(&ticket);
                            self.host.op_ledger.clear_settled_for_ticket(ticket);
                            self.host.retire_uncertain_with_target(ticket, true, None);
                            self.notice = e;
                        }
                    }
                }
                self.cache.pending.clear();
                db.with_nonblocking_busy_timeout(|db| {
                    self.host.stop_loops(db, None);
                    self.host.retire_all_with_store(Some(db));
                });
                self.reconcile_committed_deferred_not_dispatched(cx);
                self.ensure_deferred_flush_if_needed(cx);
            }
            #[cfg(not(feature = "native-runtime"))]
            {
                self.cache.pending.clear();
                if let Err(e) = db.stop() {
                    self.notice = e
                }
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
            cx.notify();
            return;
        }
        self.close_panel();
        if let Some(db) = &mut self.local {
            #[cfg(feature = "native-runtime")]
            let prior_thread = db.selected;
            #[cfg(feature = "native-runtime")]
            let (prior, children) = match db.public_id(db.selected).and_then(|id| {
                self.host.ensure_desktop_removable(&id)?;
                db.ensure_parent_removable(db.selected)
                    .map_err(|_| "请先在父对话中停止子任务。".to_owned())?;
                Ok((id, db.removal_children(db.selected, false)?))
            }) {
                Ok(id) => id,
                Err(e) => {
                    self.notice = e;
                    cx.notify();
                    return;
                }
            };
            if let Err(e) = if delete {
                #[cfg(feature = "native-runtime")]
                {
                    db.trash_selected().map(|entry| {
                        self.trash.undo = Some(entry);
                        self.panel = Panel::UndoTrash;
                    })
                }
                #[cfg(not(feature = "native-runtime"))]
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
                if delete {
                    self.studio.tools.forget_agent_draft(prior_thread, w, cx);
                }
                let mode = if delete {
                    "trash"
                } else if self.archived {
                    "restore"
                } else {
                    "archive"
                };
                self.host.workers_changed(db, children, mode);
                self.host.list_changed(db, prior, mode);
                self.notice.clear();
                self.clear_page_review();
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
        return Mode::Local(Box::new(db));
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
        db.map(|s| Mode::Local(Box::new(s)))
            .unwrap_or_else(Mode::Error)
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
                            .update(|cx| mini::open(ui::mascot(cx), tx, None, cx))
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
