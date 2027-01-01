//! GPUI bindings for the local workspace. All blocking calls run in Runtime.
use super::*;
#[cfg(target_os = "macos")]
use crate::meeting::Source;
use crate::store::jobs::Service;
use crate::{
    runtime::{Model, Request, Runtime, Update},
    store::jobs::Job,
};
use std::path::PathBuf;

const COUNT: usize = 20;

#[cfg(target_os = "macos")]
struct MainWindow(AnyWindowHandle, WeakEntity<Workspace>);

#[cfg(target_os = "macos")]
impl Global for MainWindow {}

#[cfg(target_os = "macos")]
pub(crate) fn is_main_window(w: &Window, cx: &Context<Workspace>) -> bool {
    cx.try_global::<MainWindow>()
        .is_some_and(|main| main.0 == w.window_handle() && main.1.entity_id() == cx.entity_id())
}

#[cfg(target_os = "macos")]
pub(crate) fn reopen(cx: &mut App) {
    // The most recent window can be a panel. A Dock reopen must bring back
    // the original workspace without changing its page, selection or draft.
    if let Some(main) = cx.try_global::<MainWindow>()
        && let Some(owner) = main.1.upgrade()
        && !owner.read(cx).studio.quitting
    {
        let _ = main.0.update(cx, |_, window, cx| menu::raise(window, cx));
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn active_app(cx: &App) -> Option<(u64, String)> {
    let owner = cx.try_global::<MainWindow>()?.1.upgrade()?;
    let active = owner.read(cx).live_app()?;
    Some((active.ticket, active.name.clone()))
}
#[cfg(target_os = "macos")]
pub(crate) fn stop_app(ticket: u64, cx: &mut App) {
    if let Some(owner) = cx.try_global::<MainWindow>().and_then(|m| m.1.upgrade()) {
        owner.update(cx, |s, cx| s.stop_app(ticket, cx));
    }
}
#[cfg(target_os = "macos")]
pub struct MacWorkspace {
    pub(crate) app_picker: Option<crate::ui::app_turn::Picker>,
    pub(crate) app_review: Option<uuid::Uuid>,
    pub(crate) active_app: Option<crate::host::apps::control::Active>,
    pub(crate) hotkey: menu::hotkey::Hotkey,
    pub desktop: crate::desktop::State,
    pub source: Source,
    pub model: Option<PathBuf>,
    termination: Option<menu::termination::Gate>,
}

pub struct FileWorkspace {
    pub query: Entity<InputState>,
    pub results: Vec<usize>,
    pub preview: Option<usize>,
    pub file_limit: usize,
    pub searching: Option<Task<()>>,
}

pub struct WebWorkspace {
    pub address: Entity<InputState>,
    pub goal: Entity<InputState>,
    model_review: Option<(uuid::Uuid, uuid::Uuid)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MinutesPhase {
    Reading,
    Confirm,
    Cancelled,
    Blocked(&'static str),
    Submitted(u64),
}

struct MinutesStatus {
    view: uuid::Uuid,
    transcript: u64,
    phase: MinutesPhase,
}

/// Ephemeral model selection for one existing recording, never a grant for
/// subsequent recordings, live captions, or an extension.
pub(crate) struct RecordingSetup {
    pub view: uuid::Uuid,
    pub source: Job,
    pub token: uuid::Uuid,
    pub model: Option<PathBuf>,
    pub download: Option<uuid::Uuid>,
    pub checking: bool,
    pub issue: Option<String>,
}

// Keep paths, transcript fragments and arbitrary worker diagnostics out of row feedback.
fn minutes_read_problem(error: &str) -> &'static str {
    match error {
        "会议文件已被移动或删除" => "找不到转写文件，请检查是否已移动或删除。未发送。",
        "转写文件权限异常，请先检查。" | "请检查会议文件的路径与访问权限" => {
            "无法安全打开转写，请检查文件的访问权限。未发送。"
        }
        "无法读取转写属性" => "无法读取转写文件属性，未发送。",
        "无法读取转写内容" => "无法读取转写内容，请检查文本编码。未发送。",
        "转写文本已变化或超出 2 MiB" => "转写文件已变化或超过 2 MiB，未发送。",
        "转写分段或时间标记无效，未发送。" => "转写分段或时间标记无效，未发送。",
        "转写单行过长，无法核验纪要" => "转写单行过长，无法核验纪要。未发送。",
        "转写内容为空或超出分段上限" => "转写内容为空或超过分段上限，未发送。",
        _ => "无法安全读取这份转写，请检查本机文件。未发送。",
    }
}

pub struct Studio {
    pub review: Option<crate::ui::speakers::Review>,
    pub menu: Option<menu::Menu>,
    pub mini: Option<AnyWindowHandle>,
    pub(crate) quick: crate::mini::chat::State,
    pub(crate) edits: crate::mini::chat::Editors,
    pub mini_meeting: Option<AnyWindowHandle>,
    pub mini_tasks: Option<AnyWindowHandle>,
    pub(crate) text_review: Option<uuid::Uuid>,
    pub(crate) main_handle: AnyWindowHandle,
    pub opening_mini: bool,
    #[cfg(target_os = "linux")]
    tray_prompt: bool,
    pub web: WebWorkspace,
    pub files: FileWorkspace,
    #[cfg(not(target_os = "macos"))]
    speech_model: Option<PathBuf>,
    #[cfg(not(target_os = "macos"))]
    pub(crate) mic_prompt: Option<uuid::Uuid>,
    #[cfg(not(target_os = "macos"))]
    pub(crate) playback: Option<crate::ui::speakers::replay::Playback>,
    pub tools: crate::ui::tools::Tools,
    pub(crate) tool_settings: bool,
    pub(crate) general_settings: bool,
    pub migration: crate::ui::migrate::Migration,
    pub plans: crate::ui::goals::Goals,
    pub schedules: crate::ui::schedules::Schedules,
    pub runtime: Runtime,
    pub meetings: Vec<Job>,
    pub(crate) meeting_scroll: gpui_kit::ScrollHandle,
    pub(crate) voice: crate::transcription::catalog::Catalog,
    pub(crate) weight_timer: Option<Task<()>>,
    pub(crate) weight_error: Option<(&'static str, String)>,
    pub(crate) recording_setup: Option<RecordingSetup>,
    pub archived_meetings: bool,
    pub meeting_context: uuid::Uuid,
    minutes: Option<MinutesStatus>,
    pub(crate) minutes_setup: crate::ui::minutes::Setup,
    pub auto_transcribe: bool,
    pub live_captions: bool,
    pub captions: Option<crate::meeting::Preview>,
    pub caption_prompt: Option<uuid::Uuid>,
    pub caption_languages: bool,
    pub history: Vec<Job>,
    pub(crate) inbox: crate::store::delivery::Inbox,
    pub limit: usize,
    pub(crate) quitting: bool,
    pub(crate) exit_delayed: bool,
    pub(crate) startup_error: Option<String>,
    #[cfg(target_os = "macos")]
    pub mac: MacWorkspace,
}

impl Studio {
    pub(crate) fn model_pending(&self) -> bool {
        self.web
            .model_review
            .is_some_and(|(view, _)| view == self.meeting_context)
    }

    fn set_minutes(&mut self, transcript: Option<u64>, phase: MinutesPhase) {
        if let Some(transcript) = transcript {
            self.minutes = Some(MinutesStatus {
                view: self.meeting_context,
                transcript,
                phase,
            });
        }
    }

    pub(crate) fn minutes_phase(&self, transcript: u64) -> Option<MinutesPhase> {
        self.minutes
            .as_ref()
            .filter(|m| m.view == self.meeting_context && m.transcript == transcript)
            .map(|m| m.phase)
    }

    pub(crate) fn choose_speech_model(&mut self, file: PathBuf) {
        self.replace_speech_model(Some(file));
    }
    pub(crate) fn replace_speech_model(&mut self, file: Option<PathBuf>) {
        #[cfg(target_os = "macos")]
        {
            self.mac.model = file;
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.speech_model = file;
        }
    }

    pub(crate) fn speech_model(&self) -> Option<&PathBuf> {
        #[cfg(target_os = "macos")]
        return self.mac.model.as_ref();
        #[cfg(not(target_os = "macos"))]
        self.speech_model.as_ref()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn allow_termination(&mut self) {
        self.mac.termination = None;
    }

    pub(crate) fn cancel_approvals(&mut self) {
        self.schedules.cancel_confirmation();
        #[cfg(target_os = "macos")]
        {
            self.mac.app_review = None;
            if let Some(active) = self.mac.active_app.take() {
                active
                    .cancel
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            self.mac.app_picker = None;
        }
        self.text_review = None;
        self.tools.cancel();
        self.voice.cancel();
        self.weight_error = None;
        self.recording_setup = None;
        self.minutes_setup.cancel_import();
        if self
            .voice
            .proposal
            .as_ref()
            .is_some_and(|p| p.owner.is_none())
        {
            self.voice.proposal = None;
            self.weight_timer = None;
        }
        self.migration.close_visual();
        self.meeting_context = uuid::Uuid::new_v4();
        self.minutes = None;
        self.web.model_review = None;
        #[cfg(not(target_os = "macos"))]
        {
            self.mic_prompt = None;
            if let Some(p) = &self.playback {
                p.stop();
            }
        }
        if let Some(review) = &mut self.review {
            review.leave_review_context();
            review.cancel_playback();
        }
        self.caption_prompt = None;
        self.caption_languages = false;
        if let Some(captions) = &self.captions {
            captions.disable();
        }
        #[cfg(target_os = "macos")]
        self.mac.desktop.clear();
    }
    pub fn new(
        db: Option<&Store>,
        tx: &async_channel::Sender<Event>,
        w: &mut Window,
        cx: &mut Context<Workspace>,
        subs: &mut Vec<Subscription>,
    ) -> Self {
        let query = {
            let query = cx.new(|cx| InputState::new(w, cx).placeholder("搜索文件名和正文"));
            subs.push(cx.subscribe(&query, |s, _, e, cx| {
                if matches!(e, InputEvent::Change) {
                    s.search_files(cx)
                }
            }));
            query
        };
        let web = {
            let address = cx.new(|cx| InputState::new(w, cx).placeholder("https://example.com"));
            let goal = cx.new(|cx| InputState::new(w, cx).placeholder("想从这个页面了解什么？"));
            WebWorkspace {
                address,
                goal,
                model_review: None,
            }
        };
        let weak = cx.weak_entity();
        subs.push(cx.on_window_closed(move |cx, id| {
            // GPUI can deliver this synchronously when try_close removes
            // Mini. Wait until the existing workspace update has returned.
            let weak = weak.clone();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |s, cx| {
                    if s.studio.mini.is_some_and(|h| h.window_id() == id) {
                        s.studio.mini = None;
                        if let Some(menu) = &s.studio.menu {
                            menu.update_mini(false);
                        }
                        cx.notify();
                    }
                });
            });
        }));
        let weak = cx.weak_entity();
        #[cfg(target_os = "macos")]
        if db.is_some() {
            cx.set_global(MainWindow(w.window_handle(), weak.clone()));
            cx.bind_keys([KeyBinding::new("cmd-w", CloseWorkspace, None)]);
        }
        w.on_window_should_close(cx, move |w, cx| {
            weak.update(cx, |s, cx| s.request_window_close(w, cx))
                .unwrap_or(true)
        });
        let weak = cx.weak_entity();
        let main = w.window_handle();
        App::on_action(cx, move |_: &Quit, cx| {
            // A shortcut can originate in a compact window while the main
            // workspace is hidden. Wait until the current dispatch unwinds.
            let owner = weak.clone();
            cx.defer(move |cx| {
                let _ = main.update(cx, |_, w, cx| {
                    let _ = owner.update(cx, |s, cx| {
                        if s.local.is_some() {
                            s.menu_command(menu::Command::Quit, w, cx);
                        } else if s.try_close(cx) {
                            cx.quit();
                        }
                    });
                });
            });
        });
        subs.push(cx.on_app_quit(|s, _| {
            s.studio.migration.cancel();
            s.studio.cancel_approvals();
            s.delivery_editor.cancel();
            s.cancel_review();
            s.host.meetings.reset();
            s.studio.runtime.stop_all();
            std::future::ready(())
        }));
        let mut state = Self {
            web,
            mini: None,
            edits: crate::mini::chat::Editors::restore(db),
            quick: db
                .map(crate::mini::chat::State::restore)
                .unwrap_or_default(),
            mini_meeting: None,
            mini_tasks: None,
            text_review: None,
            main_handle: w.window_handle(),
            opening_mini: false,
            #[cfg(target_os = "linux")]
            tray_prompt: false,
            menu: db.and_then(|_| menu::Menu::new(tx.clone())),
            tools: crate::ui::tools::Tools::new(w, cx),
            tool_settings: false,
            general_settings: false,
            plans: crate::ui::goals::Goals::new(db, w, cx),
            schedules: crate::ui::schedules::Schedules::new(w, cx),
            files: FileWorkspace {
                query,
                results: vec![],
                preview: None,
                file_limit: COUNT,
                searching: None,
            },
            runtime: Runtime::default(),
            migration: Default::default(),
            #[cfg(not(target_os = "macos"))]
            speech_model: None,
            #[cfg(not(target_os = "macos"))]
            mic_prompt: None,
            #[cfg(not(target_os = "macos"))]
            playback: None,
            meetings: vec![],
            meeting_scroll: gpui_kit::ScrollHandle::new(),
            review: None,
            voice: Default::default(),
            weight_timer: None,
            weight_error: None,
            recording_setup: None,
            archived_meetings: false,
            meeting_context: uuid::Uuid::new_v4(),
            minutes: None,
            minutes_setup: Default::default(),
            auto_transcribe: false,
            live_captions: false,
            captions: None,
            caption_prompt: None,
            caption_languages: false,
            history: vec![],
            inbox: Default::default(),
            limit: COUNT,
            quitting: false,
            exit_delayed: false,
            startup_error: None,
            #[cfg(target_os = "macos")]
            mac: MacWorkspace {
                app_picker: None,
                app_review: None,
                active_app: None,
                desktop: Default::default(),
                source: Source::Microphone,
                model: if db.is_some() && !cfg!(any(test, feature = "snapshot")) {
                    transcription::default_model()
                } else {
                    None
                },
                termination: None,
                hotkey: menu::hotkey::Hotkey::load(db, tx),
            },
        };
        #[cfg(target_os = "macos")]
        if db.is_some() {
            match menu::termination::Gate::bind(tx.clone()) {
                Ok(gate) => state.mac.termination = gate,
                Err(e) => state.startup_error = Some(e),
            }
        }
        if let Some(db) = db {
            match state.voice.restore(db) {
                Ok(true) => state.replace_speech_model(state.voice.selected()),
                Ok(false) => {}
                Err(e) => {
                    state.replace_speech_model(None);
                    state.startup_error = Some(e);
                }
            }
            if let Err(e) = state.refresh(db) {
                state.startup_error = Some(e);
            } else if let Some(saved) = &state.plans.active {
                // Startup selects the latest checklist without calling open_plan.
                // Restore its time once, never on refresh while the user is typing.
                state
                    .schedules
                    .select_plan(None, saved.id, saved.revision, w, cx);
            }
        }
        state
    }
    pub(crate) fn refresh(&mut self, db: &Store) -> Result<()> {
        self.schedules.refresh(db)?;
        self.history = db.jobs(false, self.limit)?;
        self.inbox = db.delivery_page(self.inbox.page)?;
        self.meetings = db.jobs_view(true, self.limit, self.archived_meetings)?;
        if self
            .recording_setup
            .as_ref()
            .is_some_and(|r| r.view != self.meeting_context || !self.meetings.contains(&r.source))
        {
            if let Some(r) = self.recording_setup.take() {
                if r.checking || r.download.is_some() && self.voice.transfer.is_some() {
                    self.voice.cancel();
                }
                if self
                    .voice
                    .proposal
                    .as_ref()
                    .is_some_and(|p| Some(p.token) == r.download)
                {
                    self.voice.proposal = None;
                    self.weight_timer = None;
                }
            }
        }
        self.minutes_setup.refresh(db, &self.meetings)?;
        Ok(())
    }
}

impl Workspace {
    pub fn can_background(&self) -> bool {
        // An authenticated second launch can restore the workspace even if
        // the OS cannot provide a status item. Never strand a hidden window.
        self.local.is_some()
            && (self.host.controller.is_some()
                || (cfg!(target_os = "macos") && self.studio.menu.is_some()))
    }
    pub(crate) fn request_window_close(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.host.keep_running && !self.studio.quitting && self.can_background() {
            self.background(w, cx);
            false
        } else {
            self.try_close(cx)
        }
    }
    pub fn background(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_background() || self.studio.quitting {
            return;
        }
        self.studio.cancel_approvals();
        self.delivery_editor.cancel();
        self.host.cancel_reconnect();
        #[cfg(windows)]
        self.host.cancel_identity();
        menu::hide(w);
        cx.notify();
    }
    #[cfg(target_os = "linux")]
    pub fn tray_command(&mut self, command: menu::Command, w: &mut Window, cx: &mut Context<Self>) {
        use menu::Command;
        if !matches!(command, Command::Quit | Command::StopRecording) {
            self.menu_command(command, w, cx);
            return;
        }
        if self.local.is_none() || self.studio.quitting || self.studio.tray_prompt {
            return;
        }
        let recording = self.studio.runtime.recording().map(|r| r.id);
        if command == Command::StopRecording && recording.is_none() {
            return;
        }
        self.studio.tray_prompt = true;
        menu::raise(w, cx);
        let (message, action) = if command == Command::Quit {
            ("确定退出 CMspark 并结束任务？", "退出")
        } else {
            ("确定停止当前录音？", "停止录音")
        };
        let answer = w.prompt(
            PromptLevel::Warning,
            message,
            None,
            &[PromptButton::cancel("取消"), PromptButton::new(action)],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let approved = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                s.studio.tray_prompt = false;
                if approved
                    && !s.studio.quitting
                    && recording == s.studio.runtime.recording().map(|r| r.id)
                {
                    s.menu_command(command, w, cx);
                }
            });
        })
        .detach();
    }

    pub fn menu_command(&mut self, command: menu::Command, w: &mut Window, cx: &mut Context<Self>) {
        use menu::Command;
        if self.local.is_none() || (self.studio.quitting && !matches!(command, Command::Quit)) {
            return;
        }
        let page = match command {
            Command::ToggleMini => {
                if self.studio.opening_mini {
                    return;
                }
                if let Some(h) = self.studio.mini.take() {
                    mini::close(h, cx);
                    self.remember_mini(false);
                    if let Some(menu) = &self.studio.menu {
                        menu.update_mini(false)
                    }
                } else {
                    self.studio.opening_mini = true;
                    let opened = mini::open(
                        self.cat.clone(),
                        self.tx.clone(),
                        Some(cx.weak_entity()),
                        cx,
                    );
                    cx.spawn_in(w, async move |this, cx| {
                        let result = opened.await;
                        let _ = crate::update_origin(&this, cx, |s, w, cx| {
                            s.studio.opening_mini = false;
                            match result {
                                Ok(h) if s.studio.quitting => mini::close(h, cx),
                                Ok(h) => {
                                    s.studio.mini = Some(h);
                                    s.remember_mini(true);
                                    if let Some(menu) = &s.studio.menu {
                                        menu.update_mini(true)
                                    }
                                }
                                Err(e) => {
                                    s.notice = e;
                                    menu::raise(w, cx)
                                }
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
                cx.notify();
                return;
            }
            Command::StopRecording => {
                if let Some(captions) = &self.studio.captions {
                    captions.disable();
                }
                if let Some(r) = self.studio.runtime.recording() {
                    self.studio.runtime.stop(r.id)
                }
                cx.notify();
                return;
            }
            Command::Quit => {
                if self.try_close(cx) {
                    cx.quit()
                } else {
                    // Show both a veto and the stalled shutdown prompt if hidden.
                    menu::raise(w, cx);
                }
                return;
            }
            Command::Show => {
                menu::raise(w, cx);
                return;
            }
            Command::Chat => {
                mini::chat::open(self, cx);
                return;
            }
            Command::Meetings => Page::Meetings,
            Command::CaptureTodo => {
                self.host
                    .request_view(crate::host::handoff::Destination::Capture);
                if self.host.opening_view() {
                    cx.notify();
                    return;
                }
                self.notice = self.host.handoff_status.clone();
                menu::raise(w, cx);
                self.page(Page::Settings, w, cx);
                self.host.pair_settings = true;
                cx.notify();
                return;
            }
            Command::Web => {
                self.host.task_mode = crate::host::coordinator::TaskMode::PublicBrowse;
                Page::Chat
            }
            Command::Files => Page::Resources,
            Command::Tasks => Page::Tasks,
            Command::Settings => Page::Settings,
        };
        menu::raise(w, cx);
        self.page(page, w, cx)
    }
    fn release_on_exit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.host.meetings.busy() {
            return false;
        }
        if self.studio.runtime.connected() && !self.studio.runtime.busy(Service::Web) {
            self.run_task(Request::Close, cx);
            // The journal may be unwritable or spawning a worker may fail.
            if !self.studio.runtime.busy(Service::Web) {
                self.studio.runtime.release_browser();
            }
        }
        let ready = self.studio.runtime.running().is_empty();
        #[cfg(target_os = "macos")]
        if ready {
            self.studio.allow_termination();
        }
        ready
    }

    pub(crate) fn try_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.local.is_none() {
            return true;
        }
        if self.host.env.busy() || self.host.book.busy {
            self.notice = "正在更新本机密钥，请稍候再退出。".into();
            cx.notify();
            return false;
        }
        if self.review_busy() {
            self.cancel_review();
            self.notice = "正在停止回听或会议校阅，请稍候再退出。".into();
            cx.notify();
            return false;
        }
        if self.studio.voice.busy() {
            self.studio.voice.cancel();
            self.notice = "正在停止语音模型操作，请稍候再退出。".into();
            cx.notify();
            return false;
        }
        if self.studio.migration.busy() {
            self.studio.migration.cancel();
            self.notice = "正在取消导入并回滚，请稍候再退出。".into();
            cx.notify();
            return false;
        }
        if self.review_unsaved(cx) {
            self.page = Page::Meetings;
            self.notice = "会议复核稿尚未保存，请先保存或明确放弃修改。".into();
            cx.notify();
            return false;
        }
        if self.drain_meeting_on_exit(cx) {
            return false;
        }
        if !self.studio.quitting {
            if self.studio.edits.quit_save.is_none() && self.needs_editor_prompt() {
                self.studio.edits.quit_prompt = true;
                cx.notify();
                return false;
            }
            // Drain pending restrictive authorization revocations BEFORE allowing an ordinary
            // Quit (`R13-P1-07`) so deferred category/consent revocations can NEVER disappear
            // across restart!
            if let Err(e) = self.drain_pending_restrictive_authorizations_for_shutdown() {
                self.notice =
                    format!("仍有待保存的权限撤销尚未写入本地存储，请稍后再退出（{e}）。");
                self.ensure_deferred_flush_if_needed(cx);
                cx.notify();
                return false;
            }
            if self.host.pending_research_flags_refresh {
                self.ensure_deferred_flush_if_needed(cx);
            }
            if let Err(e) = self
                .stash(cx)
                .and_then(|_| self.flush_delivery(cx))
                .and_then(|_| self.flush_proof_on_exit(cx))
                .and_then(|_| self.local.as_mut().unwrap().stop())
                .and_then(|_| self.finish_editor_quit())
            {
                self.notice = e;
                cx.notify();
                return false;
            }
            self.studio.quitting = true;
            #[cfg(test)]
            {
                self.quit_accepted_for_test = true;
            }
            self.host.shutdown_outbound();
            self.host.coordinator.stop_and_destroy_all();
            self.visual_preview.clear();
            self.studio.plans.cancel_deletion();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                let _ = this.update(cx, |s, cx| {
                    if s.studio.quitting && !s.studio.runtime.running().is_empty() {
                        s.studio.exit_delayed = true;
                        cx.notify();
                    }
                });
            })
            .detach();
            self.connection_state.revoke();
            self.updates.cancel();
            self.save = None;
            if let Some(h) = self.studio.mini.take() {
                mini::close(h, cx);
            }
            self.studio.cancel_approvals();
            self.tabs.clear();
            self.studio.runtime.stop_all();
            self.delivery_editor.cancel();
        }
        if self.release_on_exit(cx) {
            // Allow red close. main.rs registers on_window_closed for this
            // window ID even when the Mini or a menu remains. Quit commands
            // instead invoke cx.quit() directly after receiving true.
            return true;
        }
        self.notice = "正在结束任务并保存文件，完成后自动退出…".into();
        cx.notify();
        false
    }

    pub fn more_jobs(&mut self, cx: &mut Context<Self>) {
        self.studio.limit += COUNT;
        self.reload_jobs(cx)
    }
    pub fn update_menu(&self) {
        if let Some(menu) = &self.studio.menu {
            let rt = &self.studio.runtime;
            menu.update(
                rt.recording().is_some_and(|r| r.ready.is_some()),
                rt.running().len() + usize::from(self.busy()),
            )
        }
    }
    pub(crate) fn reload_jobs(&mut self, cx: &mut Context<Self>) {
        self.update_menu();
        if let Some(db) = &self.local
            && let Err(e) = self.studio.refresh(db)
        {
            self.notice = e
        }
        cx.notify()
    }
    pub fn run_task(&mut self, req: Request, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        if req
            .spec()
            .is_ok_and(|(kind, _, _)| kind.service() == crate::store::jobs::Service::Meeting)
        {
            self.studio.archived_meetings = false;
        }
        // A different plan's timer may fire while the user is reviewing
        // removal. Its dispatch must not invalidate that decision.
        if matches!(&req, Request::Plan(..))
            || matches!(&req, Request::Draft(id, ..) | Request::ScheduledDraft(id, ..)
                if self.studio.plans.reviewing_deletion(*id))
        {
            self.studio.plans.cancel_deletion();
        }
        if self.host.meetings.busy()
            && req
                .spec()
                .is_ok_and(|(kind, _, _)| kind.service() == crate::store::jobs::Service::Meeting)
        {
            self.notice = "请先结束扩展会议转写或撤销本次授权。".into();
            cx.notify();
            return;
        }
        if self.review_busy() {
            self.notice = "正在回听或校阅会议，请先停止。".into();
            cx.notify();
            return;
        }
        if self.studio.migration.busy() {
            self.notice = "稍后再启动任务，正在导入旧数据。".into();
            cx.notify();
            return;
        }
        if self.studio.quitting {
            #[cfg(target_os = "macos")]
            if !matches!(req, Request::Close) {
                return;
            }
            #[cfg(not(target_os = "macos"))]
            return;
        }
        let agent = matches!(&req,Request::Execute(p) if p.mode==crate::execution::Mode::Agent);
        let recording = matches!(req, Request::Record(..));
        self.notice.clear();
        match self.studio.runtime.submit(db, &self.tx, req) {
            Err(e) => self.notice = e,
            Ok(()) if agent => {
                if let Some(activity) = &self.studio.runtime.acp {
                    self.watch_acp(activity.job, cx);
                }
            }
            Ok(()) if recording => {
                let id = self.studio.runtime.recording().map(|r| r.id);
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        if !this
                            .update(cx, |s, cx| {
                                if s.studio.runtime.recording().map(|r| r.id) != id {
                                    return false;
                                }
                                s.update_captions();
                                cx.notify();
                                true
                            })
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            _ => {}
        }
        self.reload_jobs(cx)
    }

    pub fn work_event(&mut self, update: Update, w: &mut Window, cx: &mut Context<Self>) {
        self.supervise_schedule(std::time::Instant::now());
        let Some(db) = &self.local else { return };
        let draft = matches!(&update, Update::Step { .. });
        match self.studio.runtime.apply(db, update) {
            Err(e) => self.notice = e,
            Ok(Some(job))
                if job.kind.media()
                    && job.saved()
                    && (self.studio.auto_transcribe
                        || (job.kind != crate::store::jobs::Kind::Import
                            && self.studio.captions.is_some()))
                    && !self.studio.quitting =>
            {
                if let Some(model) = self.studio.speech_model().cloned() {
                    if self
                        .studio
                        .captions
                        .as_ref()
                        .is_none_or(|p| p.uses_model(&model))
                    {
                        self.run_task(Request::Transcribe(job.id, model), cx)
                    } else {
                        self.notice = "录音已保存。字幕模型已变化，请确认后手动转写。".into();
                    }
                }
            }
            Ok(Some(job)) if job.can_transcribe() => {
                self.studio.runtime.media_status = format!(
                    "{} #{} 已保存。点击下方的「本机转写」将录音转成文字。",
                    job.kind.label(),
                    job.id
                );
            }
            Ok(Some(job)) if job.kind == crate::store::jobs::Kind::Plan && job.saved() => {
                self.open_plan(job.id, w, cx);
                self.studio
                    .plans
                    .goal
                    .update(cx, |v, cx| v.set_value("", w, cx));
            }
            Ok(Some(job)) if job.kind.review_result() && job.saved() => {
                self.attach_review_result(job)
            }
            Ok(Some(job)) if job.kind == crate::store::jobs::Kind::Agent => {
                self.studio.tools.record_agent_result(
                    job.id,
                    &self.studio.runtime,
                    job.saved() && self.studio.runtime.tool_output_job == Some(job.id),
                    self.local.as_ref(),
                );
                self.studio.tools.finish_agent_task(
                    job.id,
                    job.saved() && self.studio.runtime.tool_output_job == Some(job.id),
                    w,
                    cx,
                );
                self.advance_acp_queue(job.id, w, cx);
            }
            Ok(Some(job)) if job.kind.service() == Service::Files => {
                self.studio
                    .files
                    .query
                    .update(cx, |v, cx| v.set_value("", w, cx));
                self.search_files(cx)
            }
            Ok(Some(job)) if job.kind.service() == Service::Web => {
                // A snapshot omits query strings and fragments intentionally.
                // Keep user input separate and clear it only on explicit close.
                if job.kind == crate::store::jobs::Kind::Close && job.saved() {
                    self.studio
                        .web
                        .address
                        .update(cx, |v, cx| v.set_value("", w, cx));
                    self.studio
                        .web
                        .goal
                        .update(cx, |v, cx| v.set_value("", w, cx));
                }
            }
            _ => {}
        }
        if self.studio.runtime.recording().is_none()
            && let Some(captions) = self.studio.captions.take()
            && captions.display().incomplete
            && self.notice.is_empty()
        {
            self.notice = "录制时出现音频间断或字幕延迟，请核对录制文件和完整转写。".into();
        }
        if draft {
            self.refresh_drafts()
        }
        self.reload_jobs(cx);
        if self.studio.quitting && self.release_on_exit(cx) {
            cx.quit()
        }
    }

    #[cfg(test)]
    pub fn navigate(&mut self, cx: &mut Context<Self>) {
        if self.studio.runtime.busy(Service::Web) {
            return;
        }
        let url = self.studio.web.address.read(cx).value().trim().to_owned();
        self.run_task(
            if self.studio.runtime.connected() {
                Request::Operate(crate::browser::Action::Navigate(url))
            } else {
                Request::Open(url)
            },
            cx,
        )
    }

    pub fn pick_file(&mut self, model: bool, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if model {
                    "选择 Whisper 权重"
                } else {
                    "导入会议"
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let result = selection.await;
            let _ = this.update(cx, |s, cx| {
                match result {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        let file = paths.remove(0);
                        if s.host.meetings.busy() || s.studio.migration.busy() || s.studio.quitting
                        {
                            s.notice = "会议操作已变化，请在结束后重新选择文件。".into();
                        } else if model {
                            s.studio.choose_speech_model(file);
                            s.refresh_voice_state();
                            s.studio.runtime.media_status.clear()
                        } else {
                            s.run_task(Request::Import(file), cx)
                        }
                    }
                    Ok(Ok(_)) => {}
                    _ => s.notice = "无法打开文件选择器".into(),
                }
                cx.notify();
            });
        })
        .detach()
    }

    pub fn inspect_file(&mut self, id: u64, show: bool, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        match db.job(id).and_then(|job| {
            if !show && job.kind == crate::store::jobs::Kind::Visual {
                return Err("请在会议页查看只读画面文字。".into());
            }
            if !show && !job.saved() {
                return Err("文件尚未确认保存".into());
            }
            job.existing(&db.meeting_dir()?)
        }) {
            Ok(file) if show => cx.reveal_path(&file),
            Ok(file) => cx.open_with_system(&file),
            Err(e) => {
                self.notice = e;
                cx.notify()
            }
        }
    }
    pub fn configured_model(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Option<Model> {
        if self.chosen.trim().is_empty() {
            self.page(Page::Settings, w, cx);
            self.notice = "请先选择并保存模型，再返回发起任务".into();
            return None;
        }
        match self.auxiliary_endpoint() {
            Ok(endpoint) => Some(Model {
                endpoint,
                name: self.chosen.clone(),
                usage: self.request_usage,
            }),
            Err(e) => {
                self.notice = e;
                cx.notify();
                None
            }
        }
    }
    pub fn ask_model(&mut self, transcript: Option<u64>, w: &mut Window, cx: &mut Context<Self>) {
        self.request_model(transcript, None, w, cx)
    }

    fn minutes_blocked(
        &mut self,
        transcript: Option<u64>,
        message: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.studio
            .set_minutes(transcript, MinutesPhase::Blocked(message));
        self.notice = message.into();
        cx.notify();
    }

    pub(crate) fn request_model(
        &mut self,
        transcript: Option<u64>,
        review: Option<crate::runtime::ReviewTask>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::runtime::{MinutesSource, ReviewTask};
        use crate::store::host_config::ModelTask;
        enum Material {
            Transcript(u64, MinutesSource),
            Review(ReviewTask),
            Web(String, crate::browser::Snapshot),
        }
        enum Input {
            Transcript(Job, PathBuf, crate::runtime::MinutesContext),
            Ready(Material),
        }
        let meeting = transcript.is_some() || review.is_some();
        let required_page = meeting.then_some(Page::Meetings);
        let service = if meeting {
            Service::Meeting
        } else {
            Service::Web
        };
        if required_page.is_some_and(|p| self.page != p)
            || self.studio.model_pending()
            || self.studio.runtime.busy(service)
            || self.studio.quitting
        {
            return;
        }
        if transcript.is_some() {
            if self.studio.archived_meetings {
                return;
            }
            if self.review_busy() || self.studio.migration.busy() || self.host.meetings.busy() {
                self.minutes_blocked(
                    transcript,
                    "请先结束回听、校阅或导入，待会议任务结束后重试。",
                    cx,
                );
                return;
            }
        }
        let task = if transcript.is_some() {
            Some(ModelTask::Minutes)
        } else if review
            .as_ref()
            .is_some_and(|task| task.kind() == crate::store::jobs::Kind::Translation)
        {
            Some(ModelTask::Translation)
        } else {
            None
        };
        let model = if let Some(task) = task {
            match self.task_target(task) {
                Ok(m) => m,
                Err(e) => {
                    if transcript.is_some() {
                        if self.chosen.trim().is_empty() {
                            self.page(Page::Settings, w, cx);
                        } else {
                            self.studio.set_minutes(
                                transcript,
                                MinutesPhase::Blocked("请先检查纪要模型和服务地址，转写尚未发送。"),
                            );
                        }
                    }
                    self.notice = e;
                    cx.notify();
                    return;
                }
            }
        } else if let Some(m) = self.configured_model(w, cx) {
            m
        } else {
            return;
        };
        let target_current = move |s: &Workspace, model: &Model| match task {
            Some(task) => s.unchanged_task_target(model, task),
            None => s.unchanged_text_target(model, false),
        };
        let selected = if let Some(task) = review {
            if !self.matches_review(&task, cx) || transcript.is_some() {
                self.notice = "请先保存复核稿，再选择要翻译或提问的转写。".into();
                cx.notify();
                return;
            }
            Some(Input::Ready(Material::Review(task)))
        } else if let Some(id) = transcript {
            let Some(db) = &self.local else {
                self.minutes_blocked(transcript, "无法访问本机会议记录，转写尚未发送。", cx);
                return;
            };
            let Ok(job) = db.job(id) else {
                self.minutes_blocked(transcript, "未找到这份转写，请刷新会议列表。", cx);
                return;
            };
            if !job.saved()
                || job.archive_only()
                || job.kind != crate::store::jobs::Kind::Transcribe
            {
                self.minutes_blocked(
                    transcript,
                    "请选择已保存的完整转写，归档片段无法生成纪要。",
                    cx,
                );
                return;
            }
            let Ok(directory) = db.meeting_dir() else {
                self.minutes_blocked(transcript, "无法访问会议目录，请检查本机文件权限。", cx);
                return;
            };
            if self.studio.minutes_setup.editing() {
                self.minutes_blocked(transcript, "请先保存或取消正在编辑的纪要设置。", cx);
                return;
            }
            let Ok(context) = db.minutes_context(id) else {
                self.minutes_blocked(
                    transcript,
                    "纪要模板或资料不可用，请在「纪要设置」中核对。",
                    cx,
                );
                return;
            };
            if !self.minutes_material_allowed(&context, Some(&model)) {
                self.minutes_blocked(transcript, "纪要资料包含连接凭证，未发送。请先移除。", cx);
                return;
            }
            Some(Input::Transcript(job, directory, context))
        } else {
            None
        };
        let input = if let Some(selected) = selected {
            selected
        } else {
            let goal = self.studio.web.goal.read(cx).value().to_string();
            let Some(snapshot) = self
                .studio
                .runtime
                .snapshot
                .clone()
                .filter(|_| !goal.trim().is_empty() && goal.len() <= 8192)
            else {
                self.notice = "请先读取网页并填写任务目标（不超过 8 KB）".into();
                cx.notify();
                return;
            };
            Input::Ready(Material::Web(goal, snapshot))
        };
        let ticket = (self.studio.meeting_context, uuid::Uuid::new_v4());
        self.studio.web.model_review = Some(ticket);
        if transcript.is_some() {
            self.notice.clear();
            self.studio.set_minutes(transcript, MinutesPhase::Reading);
            cx.notify();
        }
        cx.spawn_in(w, async move |this, cx| {
            let read = match input {
                Input::Transcript(job, directory, context) => {
                    cx.background_executor()
                        .spawn(async move {
                            job.existing(&directory)
                                .and_then(|path| MinutesSource::read(&path))
                                .map(|mut source| {
                                    source.context = context;
                                    Material::Transcript(job.id, source)
                                })
                                .map_err(|e| minutes_read_problem(&e))
                        })
                        .await
                }
                Input::Ready(value) => Ok(value),
            };
            let prompt = crate::update_origin(&this, cx, |s, w, cx| {
                if s.studio.web.model_review != Some(ticket)
                    || !s.studio.model_pending()
                    || required_page.is_some_and(|p| s.page != p)
                    || s.studio.quitting
                {
                    return None;
                }
                let mut material = match read {
                    Ok(data) => data,
                    Err(e) => {
                        s.studio.web.model_review = None;
                        s.minutes_blocked(transcript, e, cx);
                        return None;
                    }
                };
                if !target_current(s, &model) {
                    s.studio.web.model_review = None;
                    s.minutes_blocked(transcript, "模型发生变化，请重新核对。", cx);
                    return None;
                }
                let mut action = "仅本次发送";
                let mut can_restart = false;
                let (title, description) = match &mut material {
                    Material::Transcript(id, source) => {
                        if !s.minutes_context_current(*id, &source.context, &model) {
                            s.studio.web.model_review = None;
                            s.minutes_blocked(transcript, "纪要资料已变化，请重新核对。", cx);
                            return None;
                        }
                        if s.local
                            .as_ref()
                            .is_none_or(|db| source.review_draft(db, *id, &model).is_err())
                        {
                            s.studio.web.model_review = None;
                            s.minutes_blocked(
                                transcript,
                                "无法读取分段草稿，转写未发送。请检查本机会议记录。",
                                cx,
                            );
                            return None;
                        }
                        can_restart = source.checked() > 0;
                        let title = if source.checked() == source.count {
                            action = "只合并草稿";
                            "已全部核验，在本机合并纪要？"
                        } else if can_restart {
                            action = "只补缺失段";
                            "继续上次未完成的纪要？"
                        } else {
                            if source.count > 1 {
                                action = "发送并保存分段草稿";
                            }
                            "将这份会议转写交给模型生成纪要？"
                        };
                        (title, crate::ui::minutes::disclosure(*id, source))
                    }
                    Material::Review(task) => match task.description() {
                        Ok(details) if s.matches_review(task, cx) => details,
                        other => {
                            s.studio.web.model_review = None;
                            s.notice = other
                                .err()
                                .unwrap_or_else(|| "校阅内容已变化，请重新核对。".into());
                            cx.notify();
                            return None;
                        }
                    },
                    Material::Web(_, page) => (
                        "将当前网页快照交给模型分析？",
                        format!(
                            "将发送问题、页面标题、{} 字正文及可点选的控件名称。模型只提供建议。",
                            page.text.chars().count()
                        ),
                    ),
                };
                let detail = format!(
                    concat!(
                        "{}\n模型  {}\n地址  {}\n",
                        "仅发送文字。网关可能转发，取消或生成失败也无法撤回已发送的内容。"
                    ),
                    description,
                    model.name,
                    model.endpoint.base()
                );
                #[cfg(target_os = "macos")]
                if transcript.is_some() && !w.is_window_active() {
                    s.studio.web.model_review = None;
                    s.minutes_blocked(
                        transcript,
                        "已切换窗口，转写未发送。请回到这里重新生成纪要。",
                        cx,
                    );
                    return None;
                }
                s.studio.set_minutes(transcript, MinutesPhase::Confirm);
                cx.notify();
                let mut choices = vec![PromptButton::cancel("取消"), PromptButton::new(action)];
                if can_restart {
                    choices.push(PromptButton::new("重新发送全部"));
                }
                let answer = w.prompt(PromptLevel::Warning, title, Some(&detail), &choices, cx);
                Some((material, answer))
            })
            .ok()
            .flatten();
            let decision = if let Some((mut material, answer)) = prompt {
                let when = std::time::Instant::now();
                let confirmed = match (answer.await, &mut material) {
                    (Ok(1), _) => true,
                    (Ok(2), Material::Transcript(_, source)) if source.checked() > 0 => {
                        source.restart();
                        true
                    }
                    _ => false,
                };
                Some((material, confirmed, when))
            } else {
                None
            };
            // Always retire this ticket, even if its window went away while
            // reading. A later prompt must never be cancelled by an old one.
            let _ = this.update(cx, |s, cx| {
                if s.studio.web.model_review != Some(ticket) {
                    return;
                }
                s.studio.web.model_review = None;
                if s.studio.meeting_context != ticket.0
                    || required_page.is_some_and(|p| s.page != p)
                    || s.studio.quitting
                {
                    return;
                }
                let Some((material, confirmed, when)) = decision else {
                    if transcript.is_some() {
                        s.minutes_blocked(transcript, "无法打开确认窗口，转写尚未发送。", cx);
                    }
                    return;
                };
                if !confirmed {
                    s.studio.set_minutes(transcript, MinutesPhase::Cancelled);
                    s.notice = "已取消，没有发送内容。".into();
                    cx.notify();
                    return;
                }
                if when.elapsed() >= Duration::from_secs(90) || !target_current(s, &model) {
                    s.minutes_blocked(transcript, "确认已过期或模型发生变化，请重新核对。", cx);
                    return;
                }
                let req = match material {
                    Material::Transcript(id, source) => {
                        if !s.minutes_context_current(id, &source.context, &model) {
                            s.minutes_blocked(transcript, "纪要资料已变化，请重新核对。", cx);
                            return;
                        }
                        Request::Minutes(id, model, source)
                    }
                    Material::Review(task) => {
                        if !s.matches_review(&task, cx) {
                            s.notice = "转写版本、段落或问题已变化，未发送。".into();
                            cx.notify();
                            return;
                        }
                        Request::Review(model, task)
                    }
                    Material::Web(goal, page) => {
                        if s.studio.runtime.snapshot.as_ref() != Some(&page)
                            || s.studio.web.goal.read(cx).value().as_ref() != goal.as_str()
                        {
                            s.notice = "页面或问题发生变化，请重新核对。".into();
                            cx.notify();
                            return;
                        }
                        Request::Suggest(goal, model)
                    }
                };
                let busy = s.studio.runtime.busy(service);
                s.run_task(req, cx);
                if transcript.is_some() {
                    let phase = s
                        .studio
                        .runtime
                        .running()
                        .iter()
                        .find(|run| !busy && run.kind == crate::store::jobs::Kind::Minutes)
                        .map(|run| MinutesPhase::Submitted(run.id))
                        .unwrap_or(MinutesPhase::Blocked(
                            "未能启动纪要任务，请检查转写文件并等待当前会议任务结束。",
                        ));
                    s.studio.set_minutes(transcript, phase);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Workspace {
    pub fn open_project_folder(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let selected = match self.project_folder() {
            Ok(path) => path,
            Err(e) => {
                self.notice = e;
                cx.notify();
                return;
            }
        };
        let answer=w.prompt(
            PromptLevel::Warning,
            "只在本机读取此对话的资料目录？",
            Some(&format!("{}\n优先使用对话单独绑定的目录，其次使用扩展设置中的默认目录。仅在内存中检索文本，不发送给模型或扩展。",selected.0.display())),
            &[PromptButton::cancel("取消"),PromptButton::new("读取文本")],cx
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(1) {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                if s.page != Page::Resources
                    || s.studio.tools.show
                    || s.studio.runtime.busy(Service::Files)
                    || s.project_folder().ok().as_ref() != Some(&selected)
                {
                    s.notice = "目录或页面已变化，请重新选择。".into();
                    cx.notify();
                    return;
                }
                s.studio.files.searching = None;
                s.studio.files.preview = None;
                s.studio.files.results.clear();
                s.run_task(Request::Folder(selected.0, Some(selected.1)), cx);
            });
        })
        .detach();
    }
    pub fn pick_folder(&mut self, legacy: bool, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                if legacy {
                    "读取旧版知识与技能"
                } else {
                    "读取此目录中的文本"
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let result = selection.await;
            let _ = this.update(cx, |s, cx| match result {
                Ok(Ok(Some(mut paths)))
                    if paths.len() == 1
                        && s.page == Page::Resources
                        && !s.studio.tools.show
                        && !s.studio.runtime.busy(Service::Files) =>
                {
                    s.studio.files.searching = None;
                    s.studio.files.preview = None;
                    s.studio.files.results.clear();
                    let path = paths.remove(0);
                    s.run_task(
                        if legacy {
                            Request::LegacyFolder(path)
                        } else {
                            Request::Folder(path, None)
                        },
                        cx,
                    )
                }
                Ok(Ok(_)) => {}
                _ => {
                    s.notice = "无法打开目录选择器".into();
                    cx.notify()
                }
            });
        })
        .detach()
    }

    pub fn release_folder(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.studio.files.searching = None;
        self.studio.runtime.library = None;
        self.studio.runtime.file_status.clear();
        self.studio.files.results.clear();
        self.studio.files.preview = None;
        self.studio
            .files
            .query
            .update(cx, |v, cx| v.set_value("", w, cx));
        cx.notify()
    }

    fn search_files(&mut self, cx: &mut Context<Self>) {
        self.studio.files.searching = None;
        self.studio.files.preview = None;
        self.studio.files.file_limit = COUNT;
        self.studio.files.results.clear();
        let Some(lib) = self.studio.runtime.library.clone() else {
            return;
        };
        let q = self.studio.files.query.read(cx).value().trim().to_string();
        if q.is_empty() {
            self.studio.files.results = (0..lib.len()).collect();
        } else {
            self.studio.files.searching = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(180))
                    .await;
                let src = lib.clone();
                let found = cx
                    .background_executor()
                    .spawn(async move { src.search(&q) })
                    .await;
                let _ = this.update(cx, |s, cx| {
                    if s.studio
                        .runtime
                        .library
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &lib))
                    {
                        s.studio.files.results = found;
                        s.studio.files.searching = None;
                        cx.notify()
                    }
                });
            }))
        }
        cx.notify()
    }

    pub fn append_reference(
        &mut self,
        title: &str,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.input.read(cx).value();
        let label = title
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>();
        let separator = if current.is_empty() { "" } else { "\n\n" };
        let next = format!("{current}{separator}参考材料《{label}》\n{text}\n");
        if self.unread_draft || next.len() > 128 * 1024 {
            self.notice = "请检查现有草稿，合并后最多允许 128 KiB。".into();
        } else {
            self.page(Page::Chat, w, cx);
            self.set_input(next, w, cx);
            self.mark_draft_private();
            self.draft_later(cx);
            self.notice = "已加入本机草稿。请检查内容后再发送。".into()
        }
        cx.notify()
    }
}

#[cfg(test)]
mod quit_tests {
    #[gpui_kit::test]
    fn quitting_from_quick_chat_reveals_a_veto_in_the_original_workspace(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt;
        let (main, workspace) = crate::tests::fixture(cx, false);
        cx.update(|cx| {
            workspace.update(cx, |s, cx| {
                // A local key update must never be interrupted by Quit.
                s.host.book.busy = true;
                s.studio.quick.draft = "保留未发送的草稿".into();
                crate::mini::chat::open(s, cx);
            })
        });
        cx.run_until_parked();
        let chat = workspace.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        chat.update(cx, |_, w, cx| {
            w.render_frame(cx);
            w.activate_window();
        })
        .unwrap();
        assert_eq!(cx.read(|cx| cx.active_window()), Some(chat));
        cx.dispatch_action(chat, crate::Quit);
        cx.run_until_parked();
        workspace.read_with(cx, |s, _| {
            assert!(s.notice.contains("正在更新本机密钥"));
            assert!(!s.studio.quitting);
            assert_eq!(s.studio.quick.window, Some(chat));
            assert_eq!(s.studio.quick.draft, "保留未发送的草稿");
        });
        assert_eq!(cx.read(|cx| cx.active_window()), Some(main));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::MinutesPhase;
    use crate::{menu, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn bound_minutes_work_without_chat_and_reject_a_changed_receiver(cx: &mut TestAppContext) {
        use crate::{Page, Store, store::jobs::Kind};
        use serde_json::{Value, json};
        use std::{fs, os::unix::fs::PermissionsExt};
        let root = crate::store::private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let submit = |db: &Store, action: Value| {
            let reply = db.host_config(&json!({
                "type":"model.center.save","id":"model-center-notes",
                "config_revision":db.host_config_revision().unwrap(),"action":action
            }));
            assert_eq!(reply.response["type"], "model.center.state");
            assert!(!reply.model_changed);
            reply.response
        };
        let created = submit(
            &db,
            json!({"kind":"create","name":"会议",
            "provider":{"protocol":"openai","base_url":"http://127.0.0.1:32109/v1","model_name":"notes-only"}}),
        );
        let id = &created["model_center"]["profiles"][0]["id"];
        assert!(id.is_string());
        submit(
            &db,
            json!({"kind":"bind","scope":"meeting_minutes","profile_id":id}),
        );
        let audio = db.start_job(Kind::Import, None, "wav").unwrap();
        db.finish_job(audio.id, "done", "").unwrap();
        let transcript = db
            .start_job(Kind::Transcribe, Some(audio.id), "txt")
            .unwrap();
        let path = transcript.path(&db.meeting_dir().unwrap()).unwrap();
        fs::write(&path, "[00:00:00.000–00:00:01.000] 合成会议内容").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        db.finish_job(transcript.id, "done", "").unwrap();
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            w.activate_window();
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.chosen.clear();
                s.page(Page::Meetings, w, cx);
                s.ask_model(Some(transcript.id), w, cx);
            })
        })
        .unwrap();
        cx.run_until_parked();
        let detail = cx.pending_prompt().unwrap().1;
        assert!(detail.contains("notes-only") && detail.contains("127.0.0.1:32109"));
        assert!(!detail.contains("合成会议内容"));
        cx.update(|cx| {
            app.update(cx, |s, _| {
                s.chosen = "chat".into();
                submit(
                    s.local.as_ref().unwrap(),
                    json!({"kind":"bind","scope":"meeting_minutes","profile_id":null}),
                );
            })
        });
        cx.simulate_prompt_answer("仅本次发送");
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            assert!(s.notice.contains("变化"));
            assert!(matches!(
                s.studio.minutes_phase(transcript.id),
                Some(MinutesPhase::Blocked(_))
            ));
            assert!(s.studio.runtime.running().is_empty());
            assert_eq!(s.local.as_ref().unwrap().jobs(true, 10).unwrap().len(), 2);
        });
    }

    #[gpui_kit::test]
    fn minutes_feedback_tracks_one_row_and_expires_across_views(cx: &mut TestAppContext) {
        use crate::{Page, Store, store::jobs::Kind};
        use std::{fs, os::unix::fs::PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let db = Store::open(tmp.path()).unwrap();
        let audio = db.start_job(Kind::Import, None, "wav").unwrap();
        db.finish_job(audio.id, "done", "").unwrap();
        let transcript = db
            .start_job(Kind::Transcribe, Some(audio.id), "txt")
            .unwrap();
        let file = transcript.path(&db.meeting_dir().unwrap()).unwrap();
        let id = transcript.id;
        fs::write(&file, "[00:00:00.000–00:00:01.000] 私密测试文本").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        db.finish_job(id, "done", "").unwrap();
        let (window, app) = fixture(cx, true);
        cx.update_window(window, |_, w, cx| {
            w.activate_window();
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.chosen = "demo".into();
                s.page(Page::Meetings, w, cx);
                s.reload_jobs(cx);
                s.ask_model(Some(id), w, cx);
                assert_eq!(s.studio.minutes_phase(id), Some(MinutesPhase::Reading));
                assert_eq!(s.studio.minutes_phase(audio.id), None);
            })
        })
        .unwrap();
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            assert!(s.studio.model_pending());
            assert_eq!(s.studio.minutes_phase(id), Some(MinutesPhase::Confirm));
        });
        cx.simulate_prompt_answer("取消");
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                assert_eq!(s.studio.minutes_phase(id), Some(MinutesPhase::Cancelled));
                assert!(!s.studio.model_pending());
                assert!(s.studio.runtime.running().is_empty());
                assert_eq!(s.local.as_ref().unwrap().jobs(true, 10).unwrap().len(), 2);
                s.ask_model(Some(id), w, cx);
            })
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            app.update(cx, |s, cx| {
                s.show_meeting_archive(cx);
                s.show_meeting_archive(cx);
                assert!(!s.studio.model_pending());
                assert_eq!(s.studio.minutes_phase(id), None);
            })
        });
        cx.simulate_prompt_answer("仅本次发送");
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            assert_eq!(s.studio.minutes_phase(id), None);
            assert!(s.studio.runtime.running().is_empty());
        });
        // A background read finishing after a switch must not pull the sheet
        // in front of the window in which the user is now typing.
        let other = cx.open_window(
            gpui_kit::size(gpui_kit::px(400.), gpui_kit::px(300.)),
            |_, _| gpui_kit::Empty,
        );
        other.update(cx, |_, w, _| w.activate_window()).unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            assert!(!w.is_window_active());
            app.update(cx, |s, cx| s.ask_model(Some(id), w, cx));
        })
        .unwrap();
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert_eq!(cx.read(|cx| cx.active_window()), Some(other.into()));
        app.read_with(cx, |s, _| {
            assert!(matches!(
                s.studio.minutes_phase(id),
                Some(MinutesPhase::Blocked(_))
            ));
            assert!(!s.studio.model_pending());
            assert!(s.studio.runtime.running().is_empty());
        });
        fs::remove_file(file).unwrap();
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                w.activate_window();
                s.ask_model(Some(id), w, cx);
            })
        })
        .unwrap();
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        app.read_with(cx, |s, _| {
            assert!(matches!(
                s.studio.minutes_phase(id),
                Some(MinutesPhase::Blocked(_))
            ));
            assert!(!s.notice.contains("私密测试文本"));
            assert!(!s.studio.model_pending());
            assert!(s.studio.runtime.running().is_empty());
            assert_eq!(s.local.as_ref().unwrap().jobs(true, 10).unwrap().len(), 2);
        });
    }

    #[gpui_kit::test]
    fn captions_are_opt_in_and_do_not_open_a_device_or_change_import_policy(
        cx: &mut TestAppContext,
    ) {
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, _| {
                s.studio.mac.model = Some("unused-model".into());
            });
            w.render_frame(cx);
            w.click("meetings", cx);
            assert!(w.find("live-captions").visible());
            assert!(!app.read(cx).studio.live_captions);
            w.click("live-captions", cx);
            assert!(app.read(cx).studio.live_captions);
            w.click(("capture-mode", 2_usize), cx);
            w.click("resources", cx);
            w.click("meetings", cx);
            assert!(app.read(cx).studio.live_captions);
            assert!(!app.read(cx).studio.auto_transcribe);
            assert!(app.read(cx).studio.captions.is_none());
            assert!(app.read(cx).studio.runtime.running().is_empty());
            w.click("live-captions", cx);
            assert!(!app.read(cx).studio.live_captions);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn stalled_exit_requires_a_live_confirmation_before_releasing_appkit(cx: &mut TestAppContext) {
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, _| {
                s.studio.mac.termination = Some(menu::termination::Gate::for_test(s.tx.clone()));
                s.studio.quitting = true;
                s.studio.exit_delayed = true;
            });
            w.render_frame(cx);
            w.click("quit-stalled", cx);
        })
        .unwrap();
        for (answer, stale) in [("继续等待", false), ("退出", true), ("退出", false)] {
            cx.run_until_parked();
            assert!(cx.has_pending_prompt());
            if stale {
                // Simulate a stale prompt after the stalled state has cleared.
                cx.update_window(window, |_, _, cx| {
                    app.update(cx, |s, _| s.studio.exit_delayed = false)
                })
                .unwrap();
            }
            cx.simulate_prompt_answer(answer);
            cx.run_until_parked();
            if answer == "退出" && !stale {
                assert!(cx.update(|cx| app.read(cx).studio.mac.termination.is_none()));
                break;
            }
            assert!(cx.update(|cx| app.read(cx).studio.mac.termination.is_some()));
            cx.update_window(window, |_, w, cx| {
                app.update(cx, |s, _| s.studio.exit_delayed = true);
                w.render_frame(cx);
                w.click("quit-stalled", cx);
            })
            .unwrap();
        }
    }
}
