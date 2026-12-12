//! GPUI bindings for the local workspace. All blocking calls run in Runtime.
use super::*;
use crate::{
    browser::Action,
    meeting::Source,
    runtime::{Model, Request, Runtime, Update},
    store::jobs::{Job, Service},
};
use std::path::PathBuf;

const COUNT: usize = 20;
pub struct Studio {
    pub plans: crate::ui::goals::Goals,
    pub desktop: crate::desktop::State,
    pub tools: crate::ui::tools::Tools,
    pub review: Option<crate::ui::speakers::Review>,
    pub migration: crate::ui::migrate::Migration,
    pub runtime: Runtime,
    pub meetings: Vec<Job>,
    pub history: Vec<Job>,
    pub source: Source,
    pub address: Entity<InputState>,
    pub value: Entity<InputState>,
    pub goal: Entity<InputState>,
    pub field: Option<u64>,
    pub model: Option<PathBuf>,
    pub query: Entity<InputState>,
    pub results: Vec<usize>,
    pub preview: Option<usize>,
    pub file_limit: usize,
    pub searching: Option<Task<()>>,
    pub limit: usize,
    pub(crate) quitting: bool,
    pub menu: Option<menu::Menu>,
    mini: Option<AnyWindowHandle>,
    opening_mini: bool,
    pub auto_transcribe: bool,
}

impl Studio {
    pub(crate) fn cancel_approvals(&mut self) {
        self.tools.pending = None;
        self.desktop.clear();
    }
    pub fn new(
        db: Option<&Store>,
        tx: &async_channel::Sender<Event>,
        w: &mut Window,
        cx: &mut Context<Workspace>,
        subs: &mut Vec<Subscription>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(w, cx).placeholder("搜索文件名和正文"));
        subs.push(cx.subscribe_in(&query, w, |s, _, e, _, cx| {
            if matches!(e, InputEvent::Change) {
                s.search_files(cx)
            }
        }));
        let address = cx.new(|cx| InputState::new(w, cx).placeholder("https://example.com"));
        let goal = cx.new(|cx| InputState::new(w, cx).placeholder("想从这个页面了解什么？"));
        let value = cx.new(|cx| InputState::new(w, cx).placeholder("仅填写普通文本"));
        subs.push(cx.subscribe_in(&address, w, |s, _, e, _, cx| {
            if matches!(e, InputEvent::PressEnter { .. }) && s.page == Page::Web {
                s.navigate(cx)
            }
        }));
        let weak = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |s, cx| s.try_close(cx)).unwrap_or(true)
        });
        let weak = cx.weak_entity();
        App::on_action(cx, move |_: &Quit, cx| {
            if weak.update(cx, |s, cx| s.try_close(cx)).unwrap_or(true) {
                cx.quit()
            }
        });
        subs.push(cx.on_app_quit(|s, _| {
            s.studio.cancel_approvals();
            s.studio.migration.cancel();
            s.cancel_review();
            s.studio.runtime.stop_all();
            std::future::ready(())
        }));
        let mut state = Self {
            desktop: Default::default(),
            tools: crate::ui::tools::Tools::new(w, cx),
            review: None,
            migration: Default::default(),
            plans: crate::ui::goals::Goals::new(db, w, cx),
            runtime: Runtime::default(),
            query,
            results: vec![],
            preview: None,
            file_limit: COUNT,
            searching: None,
            meetings: vec![],
            history: vec![],
            source: Source::Microphone,
            address,
            value,
            goal,
            field: None,
            limit: COUNT,
            model: if db.is_some() && !cfg!(any(test, feature = "snapshot")) {
                transcription::default_model()
            } else {
                None
            },
            quitting: false,
            mini: None,
            opening_mini: false,
            auto_transcribe: false,
            menu: db.and_then(|_| menu::Menu::new(tx.clone())),
        };
        if let Some(db) = db
            && let Err(e) = state.refresh(db)
        {
            state.runtime.media_status = e
        }
        state
    }
    pub(crate) fn refresh(&mut self, db: &Store) -> Result<()> {
        self.history = db.jobs(false, self.limit)?;
        self.meetings = db.jobs(true, self.limit)?;
        Ok(())
    }
}

impl Workspace {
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
                    if let Some(menu) = &self.studio.menu {
                        menu.update_mini(false)
                    }
                } else {
                    self.studio.opening_mini = true;
                    let opened = mini::open(self.cat.clone(), self.tx.clone(), cx);
                    cx.spawn_in(w, async move |this, cx| {
                        let result = opened.await;
                        let _ = this.update_in(cx, |s, w, cx| {
                            s.studio.opening_mini = false;
                            match result {
                                Ok(h) if s.studio.quitting => mini::close(h, cx),
                                Ok(h) => {
                                    s.studio.mini = Some(h);
                                    if let Some(menu) = &s.studio.menu {
                                        menu.update_mini(true)
                                    }
                                }
                                Err(e) => {
                                    s.notice = e;
                                    cx.activate(true);
                                    w.activate_window()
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
                if let Some(r) = self.studio.runtime.recording() {
                    self.studio.runtime.stop(r.id)
                }
                cx.notify();
                return;
            }
            Command::Quit => {
                if self.try_close(cx) {
                    cx.quit()
                }
                return;
            }
            Command::Chat => Page::Chat,
            Command::Meetings => Page::Meetings,
            Command::Web => Page::Web,
            Command::Files => Page::Resources,
            Command::Tasks => Page::Tasks,
            Command::Settings => Page::Settings,
        };
        cx.activate(true);
        w.activate_window();
        self.page(page, w, cx)
    }
    fn release_on_exit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.studio.runtime.connected() && !self.studio.runtime.busy(Service::Web) {
            self.run_task(Request::Close, cx);
            // The journal may be unwritable or spawning a worker may fail.
            if !self.studio.runtime.busy(Service::Web) {
                self.studio.runtime.release_browser();
            }
        }
        self.studio.runtime.running().is_empty()
    }

    pub(crate) fn try_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.local.is_none() {
            return true;
        }
        if self.review_busy() {
            self.cancel_review();
            self.notice = "正在取消会议校阅，请稍候再退出。".into();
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
        if !self.studio.quitting {
            if let Err(e) = self
                .stash(cx)
                .and_then(|_| self.local.as_mut().unwrap().stop())
            {
                self.notice = e;
                cx.notify();
                return false;
            }
            self.studio.quitting = true;
            self.connection_state.revoke();
            self.updates.cancel();
            self.save = None;
            if let Some(h) = self.studio.mini.take() {
                mini::close(h, cx);
            }
            self.studio.cancel_approvals();
            self.tabs.clear();
            self.studio.runtime.stop_all();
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
        if self.review_busy() {
            self.notice = "正在校阅会议，请稍候。".into();
            cx.notify();
            return;
        }
        if self.studio.migration.busy() {
            self.notice = "稍后再启动任务，正在导入旧数据。".into();
            cx.notify();
            return;
        }
        if self.studio.quitting && !matches!(req, Request::Close) {
            return;
        }
        let recording = matches!(req, Request::Record(_));
        self.notice.clear();
        match self.studio.runtime.submit(db, &self.tx, req) {
            Err(e) => self.notice = e,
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
        let Some(db) = &self.local else { return };
        let draft = matches!(&update, Update::Step { .. });
        match self.studio.runtime.apply(db, update) {
            Err(e) => self.notice = e,
            Ok(Some(job))
                if job.kind.media()
                    && job.saved()
                    && self.studio.auto_transcribe
                    && !self.studio.quitting =>
            {
                if let Some(model) = self.studio.model.clone() {
                    self.run_task(Request::Transcribe(job.id, model), cx)
                }
            }
            Ok(Some(job)) if job.kind == crate::store::jobs::Kind::Plan && job.saved() => {
                self.open_plan(job.id, w, cx);
                self.studio
                    .plans
                    .goal
                    .update(cx, |v, cx| v.set_value("", w, cx));
            }
            Ok(Some(job)) if job.kind.service() == Service::Files => {
                self.studio.query.update(cx, |v, cx| v.set_value("", w, cx));
                self.search_files(cx)
            }
            Ok(Some(job)) if job.kind.service() == Service::Web => {
                self.studio.field = None;
                self.studio.value.update(cx, |v, cx| v.set_value("", w, cx));
                let rt = &self.studio.runtime;
                if let Some(page) = &rt.snapshot {
                    self.studio
                        .address
                        .update(cx, |v, cx| v.set_value(page.url.clone(), w, cx));
                } else if !rt.connected() {
                    self.studio
                        .address
                        .update(cx, |v, cx| v.set_value("", w, cx));
                    self.studio.goal.update(cx, |v, cx| v.set_value("", w, cx));
                }
            }
            _ => {}
        }
        if draft {
            self.refresh_drafts()
        }
        self.reload_jobs(cx);
        if self.studio.quitting && self.release_on_exit(cx) {
            cx.quit()
        }
    }

    pub fn navigate(&mut self, cx: &mut Context<Self>) {
        if self.studio.runtime.busy(Service::Web) {
            return;
        }
        let url = self.studio.address.read(cx).value().trim().to_owned();
        self.run_task(
            if self.studio.runtime.connected() {
                Request::Operate(Action::Navigate(url))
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
                        if model {
                            s.studio.model = Some(file);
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
        match self.active_endpoint() {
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
        let Some(model) = self.configured_model(w, cx) else {
            return;
        };
        let task = match transcript {
            Some(id) => Request::Minutes(id, model),
            None => Request::Suggest(self.studio.goal.read(cx).value().to_string(), model),
        };
        self.run_task(task, cx)
    }
}

impl Workspace {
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
                    s.studio.searching = None;
                    s.studio.preview = None;
                    s.studio.results.clear();
                    let path = paths.remove(0);
                    s.run_task(
                        if legacy {
                            Request::LegacyFolder(path)
                        } else {
                            Request::Folder(path)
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
        self.studio.searching = None;
        self.studio.runtime.library = None;
        self.studio.runtime.file_status.clear();
        self.studio.results.clear();
        self.studio.preview = None;
        self.studio.query.update(cx, |v, cx| v.set_value("", w, cx));
        cx.notify()
    }

    fn search_files(&mut self, cx: &mut Context<Self>) {
        self.studio.searching = None;
        self.studio.preview = None;
        self.studio.file_limit = COUNT;
        self.studio.results.clear();
        let Some(lib) = self.studio.runtime.library.clone() else {
            return;
        };
        let q = self.studio.query.read(cx).value().trim().to_string();
        if q.is_empty() {
            self.studio.results = (0..lib.len()).collect();
        } else {
            self.studio.searching = Some(cx.spawn(async move |this, cx| {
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
                        s.studio.results = found;
                        s.studio.searching = None;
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
            self.notice = "已加入本机草稿。请检查内容后再发送。".into()
        }
        cx.notify()
    }
}
