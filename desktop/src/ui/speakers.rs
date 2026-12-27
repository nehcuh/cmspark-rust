use super::studio::{box_view, heading};
use super::*;
use crate::runtime::{LANGUAGES, ReviewAction, ReviewTask};
use crate::store::{
    jobs::{Kind, Service},
    speakers::{Archive, Document, KnowledgePreview},
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

mod notes;
pub(crate) mod replay;

pub(crate) struct Review {
    doc: Option<Arc<Document>>,
    speaker: Entity<InputState>,
    text: Entity<TextareaState>,
    question: Entity<InputState>,
    languages: bool,
    index: usize,
    note_page: usize,
    groups: usize,
    changed: bool,
    confirming_close: bool,
    active: Option<Arc<AtomicBool>>,
    playback: Option<Arc<replay::Control>>,
    knowledge_prompt: Option<uuid::Uuid>,
    saved_knowledge: Option<String>,
    grouping_prompt: Option<uuid::Uuid>,
    status: String,
}

impl Drop for Review {
    fn drop(&mut self) {
        if let Some(stop) = &self.active {
            stop.store(true, Ordering::Release);
        }
    }
}

impl Review {
    pub(crate) fn leave_review_context(&mut self) {
        self.grouping_prompt = None;
        if let Some(doc) = &mut self.doc
            && doc.cached_analysis()
        {
            Arc::make_mut(doc).forget_analysis();
            self.status = "已清除临时声学特征，保留此处的文字修改。".into();
        }
        if self.knowledge_prompt.take().is_some() {
            self.status = "已取消，没有添加到知识库。".into();
        }
    }

    fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            doc: None,
            speaker: cx.new(|cx| InputState::new(w, cx).placeholder("发言人署名，留空可清除")),
            text: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(2, 6)
                    .placeholder("复核这一段的文字")
            }),
            question: cx.new(|cx| {
                InputState::new(w, cx).placeholder("就这版转写提问，例如交付时间定在哪一天？")
            }),
            languages: false,
            index: 0,
            note_page: 0,
            groups: 0,
            changed: false,
            confirming_close: false,
            active: None,
            playback: None,
            knowledge_prompt: None,
            saved_knowledge: None,
            grouping_prompt: None,
            status: String::new(),
        }
    }

    fn pending(&self, cx: &App) -> bool {
        self.doc
            .as_ref()
            .and_then(|d| d.rows.get(self.index))
            .is_some_and(|r| {
                r.speaker != self.speaker.read(cx).value().as_ref()
                    || r.content != self.text.read(cx).value().as_ref()
            })
    }

    fn show(&mut self, index: usize, w: &mut Window, cx: &mut Context<Workspace>) {
        self.index = index;
        self.languages = false;
        self.confirming_close = false;
        let row = self.doc.as_ref().and_then(|d| d.rows.get(index));
        self.speaker.update(cx, |v, cx| {
            v.set_value(row.map_or_else(String::new, |r| r.speaker.clone()), w, cx)
        });
        self.text.update(cx, |v, cx| {
            v.set_value(row.map_or_else(String::new, |r| r.content.clone()), w, cx)
        });
        cx.notify();
    }
}

enum Work {
    Load(u64),
    Group(Arc<Document>, usize, Option<PathBuf>),
    Save(Arc<Document>),
    Export(Arc<Document>, PathBuf),
    Play(Arc<Document>, usize, Arc<replay::Control>),
    PreviewKnowledge(Arc<Document>),
    AddKnowledge(KnowledgePreview),
}

enum Done {
    Opened(Arc<Document>),
    Grouped(Arc<Document>, usize, Option<PathBuf>),
    Saved(u64, Option<Arc<Document>>),
    Exported,
    Played,
    AskKnowledge(KnowledgePreview),
    AddedKnowledge(String),
}

fn perform(db: Archive, work: Work, stop: &AtomicBool) -> Result<Done> {
    match work {
        Work::Load(id) => db.load(id, stop).map(Arc::new).map(Done::Opened),
        Work::Group(mut doc, k, model) => {
            let n = match &model {
                Some(path) => db.group_using(Arc::make_mut(&mut doc), k, Some(path), stop)?,
                None => db.group(Arc::make_mut(&mut doc), k, stop)?,
            };
            Ok(Done::Grouped(doc, n, model))
        }
        Work::Save(doc) => {
            let id = db.save(&doc, stop)?;
            Ok(Done::Saved(id, db.load(id, stop).ok().map(Arc::new)))
        }
        Work::Export(doc, path) => {
            db.export(&doc, &path, stop)?;
            Ok(Done::Exported)
        }
        Work::Play(doc, row, control) => {
            let track = db.replay(&doc, row, stop)?;
            drop(db);
            control.play(track, stop)?;
            Ok(Done::Played)
        }
        Work::PreviewKnowledge(doc) => db.preview_knowledge(doc, stop).map(Done::AskKnowledge),
        Work::AddKnowledge(ticket) => db.publish_knowledge(ticket, stop).map(Done::AddedKnowledge),
    }
}

impl Workspace {
    pub(crate) fn review_unsaved(&self, cx: &App) -> bool {
        self.studio
            .review
            .as_ref()
            .is_some_and(|r| r.changed || r.pending(cx))
    }

    pub(crate) fn review_busy(&self) -> bool {
        #[cfg(not(target_os = "macos"))]
        if self.studio.playback.is_some() {
            return true;
        }
        self.studio
            .review
            .as_ref()
            .is_some_and(|r| r.active.is_some())
    }
    pub(crate) fn cancel_review(&self) {
        #[cfg(not(target_os = "macos"))]
        if let Some(p) = &self.studio.playback {
            p.stop();
        }
        if let Some(stop) = self.studio.review.as_ref().and_then(|r| r.active.as_ref()) {
            stop.store(true, Ordering::Release);
        }
    }

    pub(super) fn open_review(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        if self.review_busy() || self.studio.runtime.busy(Service::Meeting) {
            self.notice = "正在处理会议，请稍候再打开档案。".into();
            cx.notify();
            return;
        }
        if self.review_unsaved(cx) {
            self.notice = "请先保存当前复核稿，或关闭后放弃修改。".into();
            cx.notify();
            return;
        }
        self.studio.review = Some(Review::new(w, cx));
        self.review_task(Work::Load(id), w, cx);
    }

    fn review_task(&mut self, work: Work, w: &mut Window, cx: &mut Context<Self>) {
        if self.review_busy() {
            return;
        }
        let busy = self.studio.migration.busy()
            || self.busy()
            || self.studio.runtime.busy(Service::Meeting);
        let Some(r) = self.studio.review.as_mut() else {
            return;
        };
        let playback = if let Work::Play(doc, row, control) = &work {
            if self.page != Page::Meetings
                || self.studio.quitting
                || self.host.meetings.busy()
                || r.index != *row
                || !r
                    .doc
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, doc))
            {
                r.status = "请先结束扩展会议或撤销转写授权，再从当前档案回听。".into();
                cx.notify();
                return;
            }
            Some(control.clone())
        } else {
            None
        };
        if busy || (playback.is_none() && r.pending(cx)) {
            r.status = if busy {
                "请先等待当前对话、会议或导入完成。"
            } else {
                "请先确认此段修改或还原输入。"
            }
            .into();
            cx.notify();
            return;
        }
        let Some(store) = &self.local else {
            return;
        };
        let db = match store.archive_handle() {
            Ok(db) => db,
            Err(e) => {
                r.status = e;
                cx.notify();
                return;
            }
        };
        let context = self.studio.meeting_context;
        let stop = Arc::new(AtomicBool::new(false));
        r.knowledge_prompt = None;
        r.grouping_prompt = None;
        r.active = Some(stop.clone());
        r.playback = playback.clone();
        r.confirming_close = false;
        r.status = match work {
            Work::Load(_) => "正在打开会议档案…",
            Work::Group(_, _, Some(_)) => "正在本机运行 3D-Speaker，关闭后不保留模型特征…",
            Work::Group(..) => "正在本机分析原录音，原稿保持不变…",
            Work::Save(_) => "正在保存新复核稿…",
            Work::Export(..) => "正在导出会议副本…",
            Work::Play(..) => "",
            Work::PreviewKnowledge(_) => "正在核对本版文字及知识库中的重复内容…",
            Work::AddKnowledge(_) => "正在写入本机知识库…",
        }
        .into();
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let signal = stop.clone();
            let run = move || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    perform(db, work, &signal)
                }))
                .unwrap_or_else(|_| Err("本机会议处理异常中断，请核对文件。".into()))
            };
            let result = if let Some(control) = playback {
                let worker = std::thread::Builder::new()
                    .name("meeting-replay".into())
                    .spawn(run);
                if let Ok(worker) = worker {
                    while !worker.is_finished() {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(125))
                            .await;
                        if !crate::update_origin(&this, cx, |s, _, cx| {
                            let same = s
                                .studio
                                .review
                                .as_ref()
                                .and_then(|r| r.playback.as_ref())
                                .is_some_and(|current| Arc::ptr_eq(&control, current));
                            if !same || s.page != Page::Meetings || s.studio.quitting {
                                return false;
                            }
                            cx.notify();
                            true
                        })
                        .unwrap_or(false)
                        {
                            stop.store(true, Ordering::Release);
                        }
                    }
                    worker
                        .join()
                        .unwrap_or_else(|_| Err("本机回听异常中断。".into()))
                } else {
                    Err("未能启动本机回听。".into())
                }
            } else {
                cx.background_executor().spawn(async move { run() }).await
            };
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                let Some(r) = s.studio.review.as_mut() else {
                    return;
                };
                if !r
                    .active
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &stop))
                {
                    return;
                }
                r.active = None;
                r.playback = None;
                match result {
                    Ok(Done::Opened(doc)) => {
                        r.saved_knowledge = None;
                        r.status.clear();
                        r.doc = Some(doc);
                        r.show(0, w, cx);
                    }
                    Ok(Done::Grouped(..))
                        if stop.load(Ordering::Acquire)
                            || context != s.studio.meeting_context
                            || s.page != Page::Meetings
                            || s.studio.quitting =>
                    {
                        r.status = "分组已取消，未替换现有署名。".into();
                    }
                    Ok(Done::Grouped(_, _, Some(path)))
                        if s.studio.voice.speaker_path().as_ref() != Some(&path) =>
                    {
                        r.status = "模型已变化，未替换现有署名。".into();
                    }
                    Ok(Done::Grouped(doc, n, model)) => {
                        let cache = if model.is_some() {
                            "3D-Speaker 实验分组完成，临时特征已释放。"
                        } else if doc.reused_analysis() {
                            "已复用本次校阅的声学特征。"
                        } else {
                            ""
                        };
                        r.doc = Some(doc);
                        r.changed = true;
                        r.show(r.index, w, cx);
                        r.status =
                            format!("{cache}已为 {n} 段添加匿名分组建议。请逐段核对后保存。");
                    }
                    Ok(Done::Saved(id, doc)) => {
                        r.saved_knowledge = None;
                        r.status = format!("已另存复核稿 #{id}。原稿和旧纪要保持不变。");
                        r.changed = false;
                        r.doc = doc;
                        r.show(0, w, cx);
                        s.reload_jobs(cx);
                    }
                    Ok(Done::Exported) => r.status = "已导出副本。".into(),
                    Ok(Done::Played) => {
                        r.status = if stop.load(Ordering::Acquire) {
                            "已停止回听。"
                        } else {
                            "回听结束。"
                        }
                        .into()
                    }
                    Ok(Done::AskKnowledge(ticket)) => s.confirm_knowledge(ticket, w, cx),
                    Ok(Done::AddedKnowledge(id)) => {
                        r.status = "已存入本机知识库，可打开查看、引用或移除。".into();
                        r.saved_knowledge = Some(id);
                        if let Some(db) = &s.local
                            && let Ok(list) = db.panel_list(false)
                        {
                            s.host.broadcast(list);
                        }
                    }
                    Err(e) => r.status = e,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_knowledge(
        &mut self,
        ticket: KnowledgePreview,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(r) = &mut self.studio.review else {
            return;
        };
        if self.page != Page::Meetings
            || self.studio.quitting
            || r.changed
            || r.pending(cx)
            || !r
                .doc
                .as_ref()
                .is_some_and(|d| Arc::ptr_eq(d, &ticket.source))
        {
            r.status = "当前版本已变化，请重新核对。".into();
            return;
        }
        let id = uuid::Uuid::new_v4();
        r.knowledge_prompt = Some(id);
        r.status = "等待确认写入本机知识库。".into();
        let answer = w.prompt(
            PromptLevel::Warning,
            "将这版会议文字保存到本机知识库？",
            Some(&ticket.description),
            &[
                PromptButton::cancel("取消"),
                PromptButton::new("仅添加这版"),
            ],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let confirmed = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                let Some(r) = &mut s.studio.review else {
                    return;
                };
                if r.knowledge_prompt != Some(id) {
                    return;
                }
                r.knowledge_prompt = None;
                if !confirmed {
                    r.status = "已取消，没有添加到知识库。".into();
                } else if s.page != Page::Meetings
                    || s.studio.quitting
                    || r.changed
                    || r.pending(cx)
                    || !r
                        .doc
                        .as_ref()
                        .is_some_and(|d| Arc::ptr_eq(d, &ticket.source))
                {
                    r.status = "当前版本已变化，没有添加到知识库。".into();
                } else {
                    s.review_task(Work::AddKnowledge(ticket), w, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ask_speaker_model(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Meetings || self.review_busy() || !self.can_switch_voice() {
            return;
        }
        let Some(model) = self.studio.voice.speaker_path() else {
            return;
        };
        let Some(r) = &mut self.studio.review else {
            return;
        };
        let Some(doc) = r.doc.clone() else { return };
        if r.pending(cx)
            || r.grouping_prompt.is_some()
            || r.knowledge_prompt.is_some()
            || doc.audio.is_none()
            || doc.job.kind != Kind::Transcribe
        {
            return;
        }
        let groups = r.groups;
        let prompt = uuid::Uuid::new_v4();
        r.grouping_prompt = Some(prompt);
        let context = self.studio.meeting_context;
        let start = std::time::Instant::now();
        let count = if groups == 0 {
            "自动".to_owned()
        } else {
            groups.to_string()
        };
        let detail = format!(
            "转写 #{} · {count} 分组\n本机会读取这份转写对应的录音，使用 3D-Speaker 分析待署名片段。分组可能有误，无法确认真实身份。只更新临时建议，保留手动修改。不会上传录音或保存模型特征。",
            doc.job.id
        );
        let answer = w.prompt(
            PromptLevel::Warning,
            "允许本次使用模型区分发言人？",
            Some(&detail),
            &[
                PromptButton::cancel("取消"),
                PromptButton::new("仅本次分组"),
            ],
            cx,
        );
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let approved = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                let Some(r) = &mut s.studio.review else {
                    return;
                };
                if r.grouping_prompt != Some(prompt) {
                    return;
                }
                r.grouping_prompt = None;
                let valid = r.doc.as_ref().is_some_and(|d| Arc::ptr_eq(d, &doc))
                    && r.groups == groups
                    && !r.pending(cx)
                    && r.knowledge_prompt.is_none();
                if !approved {
                    r.status = "已取消，未运行模型。".into();
                } else if valid
                    && s.page == Page::Meetings
                    && s.studio.meeting_context == context
                    && start.elapsed() < std::time::Duration::from_secs(90)
                    && s.studio.voice.speaker_path().as_ref() == Some(&model)
                    && !s.review_busy()
                    && s.can_switch_voice()
                {
                    s.review_task(Work::Group(doc, groups, Some(model)), w, cx);
                } else if let Some(r) = &mut s.studio.review {
                    r.status = "录音、模型或分组设置已变化，请重新确认。".into();
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn discard_groups(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Meetings || self.review_busy() {
            return;
        }
        let Some(r) = &mut self.studio.review else {
            return;
        };
        if r.pending(cx) {
            r.status = "请先确认此段修改或还原输入。".into();
            cx.notify();
            return;
        }
        let Some(doc) = &mut r.doc else { return };
        if !doc.has_suggestions() && !doc.cached_analysis() {
            return;
        }
        r.changed = Arc::make_mut(doc).discard_suggestions();
        r.status = "已清除临时声学特征和剩余建议，保留手动修改。".into();
        r.show(r.index, w, cx);
    }

    fn review_edit(&mut self, same_name: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.review_busy() {
            return;
        }
        let Some(r) = self.studio.review.as_mut() else {
            return;
        };
        let Some(doc) = r.doc.as_mut() else { return };
        let name = r.speaker.read(cx).value();
        let text = r.text.read(cx).value();
        match Arc::make_mut(doc).edit(r.index, &name, &text, same_name) {
            Ok(()) => {
                r.changed = true;
                r.status = "本段已核对，修改尚未保存。".into();
                r.show(r.index, w, cx);
            }
            Err(e) => {
                r.status = e;
                cx.notify();
            }
        }
    }

    fn move_review(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.studio.review.as_mut() else {
            return;
        };
        if r.active.is_some() || !r.doc.as_ref().is_some_and(|d| index < d.rows.len()) {
            return;
        }
        if r.index != index && r.pending(cx) {
            r.status = "请先确认此段修改或还原输入。".into();
            cx.notify();
            return;
        }
        r.status.clear();
        r.show(index, w, cx)
    }

    fn export_review(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.studio.review.as_mut() else {
            return;
        };
        if r.pending(cx) {
            r.status = "请先确认此段修改或还原输入。".into();
            cx.notify();
            return;
        }
        let Some(doc) = r.doc.clone() else { return };
        let Some(home) = std::env::home_dir() else {
            r.status = "找不到本机用户目录".into();
            cx.notify();
            return;
        };
        let name = format!(
            "会议-{}-{}.{}",
            doc.job.id,
            doc.job.kind.label(),
            doc.extension
        );
        let path = cx.prompt_for_new_path(&home, Some(&name));
        cx.spawn_in(w, async move |this, cx| {
            let result = path.await;
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                let Some(r) = &mut s.studio.review else {
                    return;
                };
                if !r
                    .doc
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &doc))
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(path))) => s.review_task(Work::Export(doc, path), w, cx),
                    Ok(Ok(None)) => {}
                    _ => {
                        r.status = "未能选择导出路径".into();
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn matches_review(&self, task: &ReviewTask, cx: &App) -> bool {
        self.studio.review.as_ref().is_some_and(|r| {
            !r.changed
                && !r.pending(cx)
                && r.active.is_none()
                && r.doc
                    .as_ref()
                    .is_some_and(|doc| Arc::ptr_eq(doc, &task.doc))
                && match &task.action {
                    ReviewAction::Translate { line, .. } => r.languages && r.index == *line,
                    ReviewAction::Ask(q) => r.question.read(cx).value().as_ref() == q,
                }
        })
    }

    pub(crate) fn attach_review_result(&mut self, job: crate::store::jobs::Job) {
        if let Some(r) = &mut self.studio.review
            && let Some(doc) = r.doc.as_mut()
            && Some(doc.job.id) == job.parent
        {
            r.status = format!(
                "{} #{} 已保存，在关联档案中查看。",
                job.kind.label(),
                job.id
            );
            Arc::make_mut(doc).related.insert(0, job);
        }
    }

    fn review_request(&mut self, language: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.studio.review.as_ref() else {
            return;
        };
        let Some(doc) = r.doc.clone() else { return };
        let action = match language {
            Some(language) => ReviewAction::Translate {
                line: r.index,
                language,
            },
            None => ReviewAction::Ask(r.question.read(cx).value().to_string()),
        };
        self.request_model(None, Some(ReviewTask { doc, action }), w, cx);
    }

    fn review_tools(&self, r: &Review, cx: &Context<Self>) -> Div {
        if let Some(run) = self
            .studio
            .runtime
            .running()
            .iter()
            .find(|r| r.kind.review_result())
        {
            let id = run.id;
            return h_flex()
                .gap_2()
                .flex_wrap()
                .child(muted(format!("正在处理{}…", run.kind.label()), cx))
                .child(
                    Button::new("review-stop-model")
                        .small()
                        .label(if run.stopping() {
                            "停止中"
                        } else {
                            "停止"
                        })
                        .disabled(run.stopping())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.studio.runtime.stop(id);
                            cx.notify()
                        })),
                );
        }
        let busy = self.studio.runtime.busy(Service::Meeting);
        let locked = busy || r.changed || r.pending(cx);
        v_flex()
            .gap_2()
            .p_3()
            .rounded(px(12.))
            .bg(cx.theme().muted)
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(div().font_weight(FontWeight::MEDIUM).child("转写助手"))
                    .child(
                        Button::new("review-languages")
                            .small()
                            .label(if r.languages {
                                "收起语言"
                            } else {
                                "翻译此段"
                            })
                            .disabled(locked)
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(r) = &mut s.studio.review {
                                    r.languages = !r.languages;
                                    cx.notify()
                                }
                            })),
                    ),
            )
            .when(r.languages, |d| {
                d.child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .children(LANGUAGES.iter().enumerate().map(|(index, target)| {
                            Button::new(("review-translate", index))
                                .small()
                                .label(*target)
                                .disabled(locked)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.review_request(Some(index), w, cx)
                                }))
                        })),
                )
            })
            .child(Input::new(&r.question))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("review-ask")
                            .small()
                            .label("依据全文回答")
                            .disabled(locked)
                            .on_click(cx.listener(|s, _, w, cx| s.review_request(None, w, cx))),
                    )
                    .child(
                        muted(
                            if r.changed || r.pending(cx) {
                                "先确认修改并另存复核稿。"
                            } else {
                                "每次发送前由你确认。结果单独保存，答复附原文出处。"
                            },
                            cx,
                        )
                        .flex_1()
                        .min_w(px(125.)),
                    ),
            )
    }

    fn review_dialog_blocked(&self, cx: &App) -> bool {
        self.studio.quitting
            || self.studio.runtime.busy(Service::Meeting)
            || self.studio.migration.busy()
            || self.review_busy()
            || self.review_unsaved(cx)
    }

    fn open_review_dialog(
        &mut self,
        doc: &Arc<Document>,
        thread: i64,
        context: uuid::Uuid,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Meetings
            || self.studio.meeting_context != context
            || self.review_dialog_blocked(cx)
            || !self
                .studio
                .review
                .as_ref()
                .and_then(|r| r.doc.as_ref())
                .is_some_and(|current| Arc::ptr_eq(current, doc))
        {
            return;
        }
        if self
            .local
            .as_ref()
            .and_then(|db| db.meeting_dialog(&doc.job))
            != Some(thread)
        {
            self.notice = "原对话已不可用，请重新打开会议档案。".into();
            cx.notify();
            return;
        }
        self.choose(&thread.to_string(), w, cx);
        if self.page == Page::Chat {
            #[cfg(not(target_os = "macos"))]
            self.studio.cancel_approvals();
            self.host.pair_settings = false;
            self.archived = false;
            self.refresh(cx);
        }
    }

    pub(super) fn speaker_review(&self, cx: &Context<Self>) -> Div {
        let Some(r) = self.studio.review.as_ref() else {
            return div();
        };
        let mut area = box_view(cx).child(
            h_flex()
                .gap_2()
                .justify_between()
                .child(heading(
                    "folder-open",
                    0x6156ca,
                    "会议档案",
                    "查看关联文件，校正转写或导出本机副本。",
                    cx,
                ))
                .when_else(
                    r.active.is_some(),
                    |d| {
                        d.child(
                            Button::new("review-stop")
                                .ghost()
                                .small()
                                .label(if r.playback.is_some() {
                                    "停止回听"
                                } else {
                                    "取消"
                                })
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.cancel_review();
                                    cx.notify();
                                })),
                        )
                    },
                    |d| {
                        d.child(
                            Button::new("review-close")
                                .ghost()
                                .small()
                                .label(if r.confirming_close {
                                    "放弃修改并关闭"
                                } else {
                                    "关闭"
                                })
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(r) = &mut s.studio.review
                                        && !r.confirming_close
                                        && (r.changed || r.pending(cx))
                                    {
                                        r.confirming_close = true;
                                        r.status =
                                            "尚有未保存的校阅内容，再次确认将丢弃修改。".into();
                                    } else {
                                        s.studio.review = None;
                                    }
                                    cx.notify();
                                })),
                        )
                    },
                ),
        );
        if !r.status.is_empty() {
            area = area.child(muted(r.status.clone(), cx));
        }
        if r.active.is_some() && r.playback.is_none() {
            return area;
        }
        let Some(doc) = r.doc.as_ref() else {
            return area;
        };
        let job = &doc.job;
        let origin = doc
            .previous
            .map_or(String::new(), |id| format!(" · 源转写 #{id}"));
        area = area
            .child(div().font_weight(FontWeight::MEDIUM).child(format!(
                "{} #{} · {}{origin}",
                job.kind.label(),
                job.id,
                job.date
            )))
            .child(muted(job.detail.clone(), cx));
        if doc.can_play(r.index) {
            area = area.child(self.playback_controls(r, cx));
        }
        if r.playback.is_some() {
            if let Some(row) = doc.rows.get(r.index) {
                area = area
                    .child(muted(row.stamp.clone(), cx))
                    .child(div().child(row.content.clone()));
            }
            return area;
        }
        let original = self.local.as_ref().and_then(|db| db.meeting_dialog(job));
        if original.is_some() || !doc.related.is_empty() {
            area = area.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(muted("关联档案", cx))
                    .when_some(original, |row, thread| {
                        let context = self.studio.meeting_context;
                        let doc = doc.clone();
                        row.child(
                            Button::new("review-dialog")
                                .small()
                                .label("打开原对话")
                                .disabled(self.review_dialog_blocked(cx))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.open_review_dialog(&doc, thread, context, w, cx)
                                })),
                        )
                    })
                    .children(doc.related.iter().take(20).map(|j| {
                        let id = j.id;
                        Button::new(("review-related", id as usize))
                            .small()
                            .ghost()
                            .label(format!("{} #{id}", j.kind.label()))
                            .on_click(cx.listener(move |s, _, w, cx| s.open_review(id, w, cx)))
                    })),
            );
            if doc.related.len() > 20 {
                area = area.child(muted("仅列出最近 20 项，可从会议记录打开其余档案。", cx));
            }
        }
        if job.kind.notes() {
            area = area.child(self.notes_view(doc, r.note_page, cx));
        }
        if let Some(row) = doc.rows.get(r.index) {
            let index = r.index;
            let verified = doc.rows.iter().filter(|r| r.verified).count();
            let total = doc.rows.len();
            let state = if row.verified {
                "已核对"
            } else {
                "待核对"
            };
            area = area
                .child(
                    h_flex()
                        .gap_2()
                        .justify_between()
                        .flex_wrap()
                        .child(muted(
                            format!("第 {} / {total} 段  {} · {state}", index + 1, row.stamp),
                            cx,
                        ))
                        .child(muted(format!("已核对 {verified} 段"), cx)),
                )
                .child(Input::new(&r.speaker).large())
                .child(Textarea::new(&r.text).aria_label("校正当前转写段落"))
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("review-prev")
                                .small()
                                .ghost()
                                .label("上一段")
                                .disabled(index == 0)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.move_review(index.saturating_sub(1), w, cx)
                                })),
                        )
                        .child(
                            Button::new("review-next")
                                .small()
                                .ghost()
                                .label("下一段")
                                .disabled(index + 1 == total)
                                .on_click(
                                    cx.listener(move |s, _, w, cx| s.move_review(index + 1, w, cx)),
                                ),
                        )
                        .child(
                            Button::new("review-reset")
                                .small()
                                .ghost()
                                .label("还原输入")
                                .on_click(
                                    cx.listener(move |s, _, w, cx| s.move_review(index, w, cx)),
                                ),
                        )
                        .child(
                            Button::new("review-confirm")
                                .small()
                                .label("确认此段")
                                .on_click(cx.listener(|s, _, w, cx| s.review_edit(false, w, cx))),
                        )
                        .when(!row.speaker.is_empty(), |d| {
                            d.child(
                                Button::new("review-same")
                                    .small()
                                    .label("批量修改同名署名")
                                    .on_click(
                                        cx.listener(|s, _, w, cx| s.review_edit(true, w, cx)),
                                    ),
                            )
                        }),
                );
            if doc.audio.is_some() {
                let groups = r.groups;
                area = area.child(h_flex().flex_wrap().gap_2()
                    .child(muted("声音组数", cx))
                    .child(Button::new("review-less").small().ghost().label("−").disabled(groups==0)
                       .on_click(cx.listener(|s,_,_,cx|{if let Some(r)=&mut s.studio.review{r.groups=if r.groups<=2{0}else{r.groups-1};cx.notify()}})))
                    .child(if groups==0{"自动".to_string()}else{groups.to_string()})
                    .child(Button::new("review-more").small().ghost().label("+").disabled(groups>=6)
                       .on_click(cx.listener(|s,_,_,cx|{if let Some(r)=&mut s.studio.review{r.groups=(r.groups+1).clamp(2,6);cx.notify()}})))
                    .child(Button::new("review-group").small()
                        .label(if doc.has_suggestions() { "重新分组" } else { "按音色分组 · 实验" })
                        .on_click(cx.listener(|s,_,w,cx|{
                            if let Some(r)=&s.studio.review && let Some(doc)=r.doc.clone(){
                                s.review_task(Work::Group(doc,r.groups,None),w,cx)
                            }
                        })))
                    .when(self.studio.voice.speaker_path().is_some(), |d| d.child(
                        Button::new("review-speaker-model").small().label("3D-Speaker · 实验")
                            .disabled(!self.can_switch_voice() || r.grouping_prompt.is_some() || r.pending(cx))
                            .on_click(cx.listener(|s,_,w,cx|s.ask_speaker_model(w,cx)))
                    ))
                    .when(doc.has_suggestions() || doc.cached_analysis(), |d| d.child(
                        Button::new("review-clear-groups").small().ghost()
                            .label(if doc.has_suggestions() { "撤销分组建议" } else { "清除临时特征" })
                            .on_click(cx.listener(|s,_,w,cx| s.discard_groups(w,cx)))
                    )))
                    .child(muted("音色分组使用音高和频谱。模型分组需单独确认。两者都无法判断真实身份，重新分组会保留手动修改。离开会议页会清除临时特征。",cx));
            } else {
                area = area.child(muted("没有唯一匹配且可解码的录音，可手动署名。", cx));
            }
        }
        if job.kind == Kind::Transcribe {
            area = area.child(self.review_tools(r, cx));
        }
        area.child(
            h_flex()
                .flex_wrap()
                .gap_2()
                .justify_end()
                .when_some(r.saved_knowledge.clone(), |d, id| {
                    d.child(
                        Button::new("review-open-knowledge")
                            .small()
                            .primary()
                            .label("打开已存资料")
                            .disabled(r.changed || r.pending(cx) || r.knowledge_prompt.is_some())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.page == Page::Meetings
                                    && !s.review_busy()
                                    && !s.review_unsaved(cx)
                                    && s.studio.review.as_ref().is_some_and(|r| {
                                        r.saved_knowledge.as_ref() == Some(&id)
                                            && r.knowledge_prompt.is_none()
                                    })
                                {
                                    s.open_knowledge(Some(&id), w, cx)
                                }
                            })),
                    )
                })
                .when(matches!(job.kind, Kind::Transcribe | Kind::Minutes), |d| {
                    d.child(
                        Button::new("review-knowledge")
                            .small()
                            .label("存入本机知识库")
                            .tooltip("仅添加已保存的本版文字，不包含关联录制或其他版本")
                            .disabled(r.changed || r.pending(cx) || r.knowledge_prompt.is_some())
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(r) = &s.studio.review
                                    && !r.changed
                                    && !r.pending(cx)
                                    && r.knowledge_prompt.is_none()
                                    && let Some(doc) = r.doc.clone()
                                {
                                    s.review_task(Work::PreviewKnowledge(doc), w, cx);
                                }
                            })),
                    )
                })
                .child(
                    Button::new("review-export")
                        .small()
                        .label("导出当前副本")
                        .on_click(cx.listener(|s, _, w, cx| s.export_review(w, cx))),
                )
                .when(job.kind == Kind::Transcribe, |d| {
                    d.child(
                        Button::new("review-save")
                            .small()
                            .primary()
                            .label("另存复核稿")
                            .disabled(!r.changed)
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(doc) =
                                    s.studio.review.as_ref().and_then(|r| r.doc.clone())
                                {
                                    s.review_task(Work::Save(doc), w, cx);
                                }
                            })),
                    )
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Review;
    use crate::{Page, Store, store::jobs::Kind, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
    use std::sync::{Arc, atomic::AtomicBool};

    #[gpui_kit::test]
    fn meeting_row_opens_saved_transcript_and_commits_a_distinct_signed_revision(
        cx: &mut TestAppContext,
    ) {
        let dir = crate::store::private_test_dir();
        let db = Store::open(dir.path()).unwrap();
        let audio = db.start_job(Kind::Import, None, "wav").unwrap();
        db.finish_job(audio.id, "done", "合成测试").unwrap();
        let original = db
            .start_job(Kind::Transcribe, Some(audio.id), "txt")
            .unwrap();
        let text = "[00:00:00.000–00:00:01.000] 计划见面\n";
        let path = original.path(&db.meeting_dir().unwrap()).unwrap();
        crate::store::speakers::synthetic_file(&path, text);
        db.finish_job(original.id, "done", "合成测试").unwrap();
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.page(Page::Meetings, w, cx);
                s.reload_jobs(cx);
            });
            w.render_frame(cx);
            w.click(("review", original.id as usize), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                let r = s.studio.review.as_ref().unwrap();
                assert_eq!(r.doc.as_ref().unwrap().job.id, original.id);
                r.speaker
                    .update(cx, |v, cx| v.set_value("主持人".to_string(), w, cx));
                r.text
                    .update(cx, |v, cx| v.set_value("计划周一见面".to_string(), w, cx));
                assert!(s.review_unsaved(cx));
            });
            w.render_frame(cx);
            w.click("review-confirm", cx);
            w.render_frame(cx);
            assert!(app.read(cx).review_unsaved(cx));
            w.click("review-save", cx);
        })
        .unwrap();
        cx.run_until_parked();
        app.read_with(cx, |s, cx| {
            let r = s.studio.review.as_ref().unwrap();
            assert!(!s.review_unsaved(cx), "{}", r.status);
            let doc = r.doc.as_ref().unwrap();
            assert_ne!(doc.job.id, original.id);
            assert_eq!(doc.previous, Some(original.id));
            assert_eq!(doc.job.parent, Some(audio.id));
            assert_eq!(doc.rows[0].speaker, "主持人");
            assert_eq!(doc.rows[0].content, "计划周一见面");
            assert!(doc.rows[0].verified);
        });
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    }

    #[gpui_kit::test]
    fn regrouping_requires_a_click_and_releases_features_on_clear_or_page_change(
        cx: &mut TestAppContext,
    ) {
        use crate::store::speakers::{synthetic_file, waveform};
        let dir = crate::store::private_test_dir();
        let db = Store::open(dir.path()).unwrap();
        let root = db.meeting_dir().unwrap();
        let audio = db.start_job(Kind::Import, None, "wav").unwrap();
        synthetic_file(
            audio.path(&root).unwrap(),
            waveform(&[145., 265., 145., 265.]),
        );
        db.finish_job(audio.id, "done", "合成录音").unwrap();
        let job = db
            .start_job(Kind::Transcribe, Some(audio.id), "txt")
            .unwrap();
        let text = (0..4)
            .map(|i| format!("[00:00:0{i}.000–00:00:0{}.000] 测试{i}\n", i + 1))
            .collect::<String>();
        let path = job.path(&root).unwrap();
        synthetic_file(&path, &text);
        db.finish_job(job.id, "done", "合成转写").unwrap();
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.page(Page::Meetings, w, cx);
                s.open_review(job.id, w, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        let check = |cached, reused, changed, cx: &mut TestAppContext| {
            app.read_with(cx, |s, cx| {
                let r = s.studio.review.as_ref().unwrap();
                let doc = r.doc.as_ref().unwrap();
                assert_eq!(doc.cached_analysis(), cached, "{}", r.status);
                assert_eq!(doc.reused_analysis(), reused);
                assert_eq!(s.review_unsaved(cx), changed);
                assert_eq!(doc.has_suggestions(), changed);
            });
        };
        check(false, false, false, cx);
        let click = |id: &'static str, cx: &mut TestAppContext| {
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                w.click(id, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        click("review-group", cx);
        check(true, false, true, cx);
        click("review-more", cx);
        click("review-group", cx);
        check(true, true, true, cx);
        click("review-clear-groups", cx);
        check(false, false, false, cx);
        click("review-group", cx);
        check(true, false, true, cx);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Chat, w, cx);
                s.page(Page::Meetings, w, cx);
            });
        })
        .unwrap();
        check(false, false, true, cx);
        click("review-group", cx);
        check(true, false, true, cx);
        click("review-clear-groups", cx);
        check(false, false, false, cx);
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    }

    #[gpui_kit::test]
    #[ignore = "explicit local 3D-Speaker model and synthetic meeting only"]
    fn real_onnx_requires_fresh_confirmation_never_overwrites_manual_names_or_the_recording(
        cx: &mut TestAppContext,
    ) {
        use crate::store::speakers::{synthetic_file, waveform};
        use crate::transcription::catalog::speaker;
        let tmp = crate::store::private_test_dir();
        let root = tmp.path().canonicalize().unwrap();
        let source = std::env::var_os("CMSPARK_TEST_SPEAKER_ONNX").unwrap();
        let model = root.join(speaker::NAME);
        std::fs::write(&model, std::fs::read(&source).unwrap()).unwrap();
        let db = Store::open(&root).unwrap();
        let folder = db.meeting_dir().unwrap();
        let audio = db.start_job(Kind::Import, None, "wav").unwrap();
        let wav = waveform(&[145., 265., 145., 265., 145.]);
        let media = audio.path(&folder).unwrap();
        synthetic_file(&media, &wav);
        db.finish_job(audio.id, "done", "合成测试").unwrap();
        let job = db
            .start_job(Kind::Transcribe, Some(audio.id), "txt")
            .unwrap();
        let raw = (0..5)
            .map(|i| format!("[00:00:0{i}.000–00:00:0{}.000] 测试{i}\n", i + 1))
            .collect::<String>();
        let path = job.path(&folder).unwrap();
        synthetic_file(&path, &raw);
        db.finish_job(job.id, "done", "合成测试").unwrap();
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.page(Page::Meetings, w, cx);
                s.register_speaker_for_test(model.clone(), cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                assert_eq!(
                    s.studio.voice.speaker_path(),
                    Some(model.clone()),
                    "{}",
                    s.notice
                );
                s.open_review(job.id, w, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                let r = s.studio.review.as_mut().unwrap();
                r.speaker
                    .update(cx, |v, cx| v.set_value("主持人".to_owned(), w, cx));
                s.review_edit(false, w, cx);
            });
        })
        .unwrap();
        for mode in ["deny", "leave", "change", "approve"] {
            cx.update_window(window, |_, w, cx| {
                w.render_frame(cx);
                w.click("review-speaker-model", cx);
            })
            .unwrap();
            cx.run_until_parked();
            assert!(cx.pending_prompt().unwrap().1.contains("3D-Speaker"));
            cx.update_window(window, |_, w, cx| {
                app.update(cx, |s, cx| {
                    assert!(!s.review_busy());
                    if mode == "leave" {
                        s.page(Page::Chat, w, cx);
                        s.page(Page::Meetings, w, cx);
                    }
                    if mode == "change" {
                        s.studio.review.as_mut().unwrap().groups = 2;
                    }
                });
            })
            .unwrap();
            cx.simulate_prompt_answer(if mode == "deny" {
                "取消"
            } else {
                "仅本次分组"
            });
            cx.run_until_parked();
            app.read_with(cx, |s, _| {
                let r = s.studio.review.as_ref().unwrap();
                let doc = r.doc.as_ref().unwrap();
                assert!(!s.review_busy() && !doc.cached_analysis());
                assert_eq!(doc.rows[0].speaker, "主持人");
                assert!(doc.rows[0].verified);
                assert_eq!(doc.has_suggestions(), mode == "approve", "{}", r.status);
                if mode == "approve" {
                    assert!(r.status.contains("3D-Speaker"));
                    assert_ne!(doc.rows[1].speaker, doc.rows[2].speaker);
                    assert_eq!(doc.rows[1].speaker, doc.rows[3].speaker);
                    assert_eq!(doc.rows[2].speaker, doc.rows[4].speaker);
                    assert!(doc.rows[1..].iter().all(|r| !r.verified));
                }
            });
        }
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.click("review-clear-groups", cx);
            let r = app.read(cx).studio.review.as_ref().unwrap();
            assert!(r.changed && !r.doc.as_ref().unwrap().has_suggestions());
            assert_eq!(r.doc.as_ref().unwrap().rows[0].speaker, "主持人");
        })
        .unwrap();
        assert_eq!(std::fs::read(&media).unwrap(), wav);
        assert_eq!(std::fs::read_to_string(path).unwrap(), raw);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
    }

    #[gpui_kit::test]
    fn only_an_uninterrupted_knowledge_prompt_can_add_the_saved_review(cx: &mut TestAppContext) {
        use serde_json::json;
        let dir = crate::store::private_test_dir();
        let db = Store::open(dir.path()).unwrap();
        let recording = db.start_job(Kind::Import, None, "wav").unwrap();
        db.finish_job(recording.id, "done", "已保存").unwrap();
        let transcript = db
            .start_job(Kind::Transcribe, Some(recording.id), "txt")
            .unwrap();
        db.finish_job(transcript.id, "done", "已保存").unwrap();
        let job = db
            .start_job(Kind::Minutes, Some(transcript.id), "md")
            .unwrap();
        let path = job.path(&db.meeting_dir().unwrap()).unwrap();
        crate::store::speakers::synthetic_file(&path, "合成知识库导出测试");
        db.finish_job(job.id, "done", "已保存").unwrap();
        let doc = Arc::new(
            db.archive_handle()
                .unwrap()
                .load(job.id, &AtomicBool::new(false))
                .unwrap(),
        );
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.page(Page::Meetings, w, cx);
                let mut r = Review::new(w, cx);
                r.doc = Some(doc.clone());
                r.show(0, w, cx);
                s.studio.review = Some(r);
            })
        })
        .unwrap();
        for action in ["cancel", "leave", "accept", "repeat"] {
            cx.update_window(window, |_, w, cx| {
                w.render_frame(cx);
                assert!(w.find("review-knowledge").visible());
                w.click("review-knowledge", cx);
            })
            .unwrap();
            cx.run_until_parked();
            if action == "repeat" {
                assert!(!cx.has_pending_prompt());
            } else {
                let detail = cx.pending_prompt().unwrap().1;
                assert!(
                    detail.contains("本版纪要")
                        && detail.contains("Chrome")
                        && !detail.contains("合成知识库导出测试")
                );
                if action == "leave" {
                    cx.update_window(window, |_, w, cx| {
                        app.update(cx, |s, cx| {
                            s.page(Page::Tasks, w, cx);
                            s.page(Page::Meetings, w, cx);
                        })
                    })
                    .unwrap();
                }
                cx.simulate_prompt_answer(if action == "cancel" {
                    "取消"
                } else {
                    "仅添加这版"
                });
            }
            cx.run_until_parked();
            let count = cx.update(|cx| {
                app.read(cx)
                    .local
                    .as_ref()
                    .unwrap()
                    .host_resources(&json!({"type":"knowledge.list"}))
                    .unwrap()
                    .response["docs"]
                    .as_array()
                    .unwrap()
                    .len()
            });
            assert_eq!(count, usize::from(matches!(action, "accept" | "repeat")));
        }
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.click("review-open-knowledge", cx);
            w.render_frame(cx);
            let s = app.read(cx);
            assert!(s.page == Page::Resources);
            let h = s.studio.tools.hub.as_ref().unwrap();
            assert!(h.knowledge);
            assert!(
                h.saved
                    .as_ref()
                    .unwrap()
                    .body
                    .contains("合成知识库导出测试")
            );
            w.click("document-cite", cx);
            w.render_frame(cx);
            let s = app.read(cx);
            assert!(s.page == Page::Chat);
            assert!(s.input.read(cx).value().contains("合成知识库导出测试"));
            assert!(!s.draft_taints.is_public());
            assert_eq!(s.count(), 0);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn review_prompt_requires_the_same_saved_version_row_question_and_model(
        cx: &mut TestAppContext,
    ) {
        let temp = crate::store::private_test_dir();
        let db = Store::open(temp.path()).unwrap();
        let media = db.start_job(Kind::Import, None, "wav").unwrap();
        db.finish_job(media.id, "done", "已保存").unwrap();
        let job = db
            .start_job(Kind::Transcribe, Some(media.id), "txt")
            .unwrap();
        let path = job.path(&db.meeting_dir().unwrap()).unwrap();
        crate::store::speakers::synthetic_file(
            &path,
            "[00:00:00.000–00:00:01.000] 样例原声\n[00:00:01.000–00:00:02.000] 下一个片段\n",
        );
        db.finish_job(job.id, "done", "已保存").unwrap();
        let doc = Arc::new(
            db.archive_handle()
                .unwrap()
                .load(job.id, &AtomicBool::new(false))
                .unwrap(),
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.page(Page::Meetings, w, cx);
                s.endpoint = base.clone();
                s.connection_state = crate::connection::State::new(base.clone().into());
            });
        })
        .unwrap();
        for change in [
            "cancel", "row", "question", "model", "page", "document", "dirty",
        ] {
            let translation = matches!(change, "cancel" | "row");
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.page(Page::Meetings, w, cx);
                    s.chosen = "fixture-model".into();
                    let mut r = Review::new(w, cx);
                    r.doc = Some(doc.clone());
                    r.show(0, w, cx);
                    r.question
                        .update(cx, |v, cx| v.set_value("样例问题", w, cx));
                    s.studio.review = Some(r);
                });
                w.render_frame(cx);
                assert!(w.find("review-languages").visible());
                assert!(w.find("review-ask").visible());
                if translation {
                    w.click("review-languages", cx);
                    w.click(("review-translate", 2usize), cx);
                } else {
                    w.click("review-ask", cx);
                }
            })
            .unwrap();
            cx.run_until_parked();
            let details = cx.pending_prompt().unwrap().1;
            assert!(details.contains("fixture-model") && details.contains(&base));
            assert!(
                details.contains(if translation {
                    "English"
                } else {
                    "全部 2 段正文"
                }),
                "{details}"
            );
            assert!(!details.contains("样例原声") && !details.contains("样例问题"));
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    let review = s.studio.review.as_mut().unwrap();
                    match change {
                        "row" => review.show(1, w, cx),
                        "question" => review
                            .question
                            .update(cx, |v, cx| v.set_value("已改", w, cx)),
                        "model" => s.chosen = "changed".into(),
                        "page" => s.page(Page::Chat, w, cx),
                        "document" => review.doc = Some(Arc::new((*doc).clone())),
                        "dirty" => review.text.update(cx, |v, cx| v.set_value("草稿", w, cx)),
                        _ => {}
                    }
                });
            })
            .unwrap();
            cx.simulate_prompt_answer(if change == "cancel" {
                "取消"
            } else {
                "仅本次发送"
            });
            cx.run_until_parked();
            assert!(!cx.has_pending_prompt());
            cx.update(|cx| {
                let s = app.read(cx);
                assert!(s.studio.runtime.running().is_empty());
                assert_eq!(s.local.as_ref().unwrap().jobs(false, 20).unwrap().len(), 2);
            });
        }
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[gpui_kit::test]
    fn pending_and_confirmed_review_edits_block_replacement_even_while_closing(
        cx: &mut TestAppContext,
    ) {
        let temp = crate::store::private_test_dir();
        let db = Store::open(temp.path()).unwrap();
        let media = db.start_job(Kind::Import, None, "wav").unwrap();
        db.finish_job(media.id, "done", "已保存").unwrap();
        let job = db
            .start_job(Kind::Transcribe, Some(media.id), "txt")
            .unwrap();
        crate::store::speakers::synthetic_file(
            job.path(&db.meeting_dir().unwrap()).unwrap(),
            "[00:00:00.000–00:00:01.000] 原始段落\n",
        );
        db.finish_job(job.id, "done", "已保存").unwrap();
        let doc = db
            .archive_handle()
            .unwrap()
            .load(job.id, &AtomicBool::new(false))
            .unwrap();
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Meetings, w, cx);
                let mut r = Review::new(w, cx);
                r.doc = Some(Arc::new(doc));
                r.show(0, w, cx);
                s.studio.review = Some(r);
                assert!(!s.review_unsaved(cx));
                s.studio
                    .review
                    .as_ref()
                    .unwrap()
                    .text
                    .update(cx, |v, cx| v.set_value("校订后的内容", w, cx));
                assert!(s.review_unsaved(cx));
                s.menu_command(crate::menu::Command::Quit, w, cx);
                assert!(!s.studio.quitting && s.review_unsaved(cx));
                assert!(s.notice.contains("尚未保存"));
            });
            w.render_frame(cx);
            w.click("review-close", cx);
            app.update(cx, |s, cx| {
                assert!(s.studio.review.as_ref().unwrap().confirming_close);
                assert!(s.review_unsaved(cx));
                s.open_review(job.id + 1, w, cx);
                assert!(s.review_unsaved(cx));
                s.review_edit(false, w, cx);
                assert!(!s.studio.review.as_ref().unwrap().pending(cx));
                assert!(s.review_unsaved(cx));
            });
            w.render_frame(cx);
            w.click("review-close", cx);
            assert!(app.read(cx).review_unsaved(cx));
            w.click("review-close", cx);
            assert!(!app.read(cx).review_unsaved(cx));
        })
        .unwrap();
    }
}
