use super::studio::{box_view, heading};
use super::*;
use crate::store::{
    jobs::{Kind, Service},
    speakers::{Archive, Document},
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) struct Review {
    doc: Option<Arc<Document>>,
    speaker: Entity<InputState>,
    text: Entity<TextareaState>,
    index: usize,
    groups: usize,
    changed: bool,
    confirming_close: bool,
    active: Option<Arc<AtomicBool>>,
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
    fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            doc: None,
            speaker: cx.new(|cx| InputState::new(w, cx).placeholder("发言人署名，留空可清除")),
            text: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(2, 6)
                    .placeholder("复核这一段的文字")
            }),
            index: 0,
            groups: 2,
            changed: false,
            confirming_close: false,
            active: None,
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
    Group(Arc<Document>, usize),
    Save(Arc<Document>),
    Export(Arc<Document>, PathBuf),
}

enum Done {
    Opened(Arc<Document>),
    Grouped(Arc<Document>, usize),
    Saved(u64, Option<Arc<Document>>),
    Exported,
}

fn perform(db: Archive, work: Work, stop: &AtomicBool) -> Result<Done> {
    match work {
        Work::Load(id) => db.load(id, stop).map(Arc::new).map(Done::Opened),
        Work::Group(mut doc, k) => {
            let n = db.group(Arc::make_mut(&mut doc), k, stop)?;
            Ok(Done::Grouped(doc, n))
        }
        Work::Save(doc) => {
            let id = db.save(&doc, stop)?;
            Ok(Done::Saved(id, db.load(id, stop).ok().map(Arc::new)))
        }
        Work::Export(doc, path) => {
            db.export(&doc, &path, stop)?;
            Ok(Done::Exported)
        }
    }
}

impl Workspace {
    pub(crate) fn review_unsaved(&self, cx: &App) -> bool {
        self.studio
            .mac
            .review
            .as_ref()
            .is_some_and(|r| r.changed || r.pending(cx))
    }

    pub(crate) fn review_busy(&self) -> bool {
        self.studio
            .mac
            .review
            .as_ref()
            .is_some_and(|r| r.active.is_some())
    }
    pub(crate) fn cancel_review(&self) {
        if let Some(stop) = self
            .studio
            .mac
            .review
            .as_ref()
            .and_then(|r| r.active.as_ref())
        {
            stop.store(true, Ordering::Release);
        }
    }

    pub(super) fn open_review(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        if self.review_busy() {
            return;
        }
        if self.review_unsaved(cx) {
            self.notice = "请先保存当前复核稿，或关闭后放弃修改。".into();
            cx.notify();
            return;
        }
        self.studio.mac.review = Some(Review::new(w, cx));
        self.review_task(Work::Load(id), w, cx);
    }

    fn review_task(&mut self, work: Work, w: &mut Window, cx: &mut Context<Self>) {
        if self.review_busy() {
            return;
        }
        let busy = self.studio.mac.migration.busy()
            || self.busy()
            || self.studio.runtime.busy(Service::Meeting);
        let Some(r) = self.studio.mac.review.as_mut() else {
            return;
        };
        if busy || r.pending(cx) {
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
        let stop = Arc::new(AtomicBool::new(false));
        r.active = Some(stop.clone());
        r.confirming_close = false;
        r.status = match work {
            Work::Load(_) => "正在打开会议档案…",
            Work::Group(..) => "正在本机分析原录音，原稿保持不变…",
            Work::Save(_) => "正在保存新复核稿…",
            Work::Export(..) => "正在导出会议副本…",
        }
        .into();
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let signal = stop.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        perform(db, work, &signal)
                    }))
                    .unwrap_or_else(|_| Err("本机会议处理异常中断，请核对文件。".into()))
                })
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(r) = s.studio.mac.review.as_mut() else {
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
                match result {
                    Ok(Done::Opened(doc)) => {
                        r.status.clear();
                        r.doc = Some(doc);
                        r.show(0, w, cx);
                    }
                    Ok(Done::Grouped(doc, n)) => {
                        r.doc = Some(doc);
                        r.changed = true;
                        r.show(r.index, w, cx);
                        r.status = format!("已为 {n} 段添加匿名分组建议。请逐段核对后保存。");
                    }
                    Ok(Done::Saved(id, doc)) => {
                        r.status = format!("已另存复核稿 #{id}。原稿和旧纪要保持不变。");
                        r.changed = false;
                        r.doc = doc;
                        r.show(0, w, cx);
                        s.reload_jobs(cx);
                    }
                    Ok(Done::Exported) => r.status = "已导出副本。".into(),
                    Err(e) => r.status = e,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn review_edit(&mut self, same_name: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.review_busy() {
            return;
        }
        let Some(r) = self.studio.mac.review.as_mut() else {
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
        let Some(r) = self.studio.mac.review.as_mut() else {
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
        let Some(r) = self.studio.mac.review.as_mut() else {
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
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(r) = &mut s.studio.mac.review else {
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

    pub(super) fn speaker_review(&self, cx: &Context<Self>) -> Div {
        let Some(r) = self.studio.mac.review.as_ref() else {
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
                                .label("取消")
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
                                    if let Some(r) = &mut s.studio.mac.review
                                        && !r.confirming_close
                                        && (r.changed || r.pending(cx))
                                    {
                                        r.confirming_close = true;
                                        r.status =
                                            "尚有未保存的校阅内容，再次确认将丢弃修改。".into();
                                    } else {
                                        s.studio.mac.review = None;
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
        if r.active.is_some() {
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
        if !doc.related.is_empty() {
            area = area.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(muted("关联档案", cx))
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
        if job.kind == Kind::Minutes {
            let part = doc.notes.chars().take(3000).collect::<String>();
            if part.len() < doc.notes.len() {
                area = area.child(muted("这里预览前 3000 字，导出可查看全文。", cx));
            }
            area = area.child(div().child(part));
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
                area=area.child(h_flex().flex_wrap().gap_2()
                    .child(muted("预计人数",cx))
                    .child(Button::new("review-less").small().ghost().label("−").disabled(groups<=2)
                       .on_click(cx.listener(|s,_,_,cx|{if let Some(r)=&mut s.studio.mac.review{r.groups=(r.groups-1).max(2);cx.notify()}})))
                    .child(groups.to_string())
                    .child(Button::new("review-more").small().ghost().label("+").disabled(groups>=6)
                       .on_click(cx.listener(|s,_,_,cx|{if let Some(r)=&mut s.studio.mac.review{r.groups=(r.groups+1).min(6);cx.notify()}})))
                    .child(Button::new("review-group").small().label("按音色分组 · 实验")
                        .on_click(cx.listener(|s,_,w,cx|{
                            if let Some(r)=&s.studio.mac.review && let Some(doc)=r.doc.clone(){
                                s.review_task(Work::Group(doc,r.groups),w,cx)
                            }
                        }))))
                    .child(muted("本机按原录音中的音高与频谱分组，仅建议未核对且未署名的段落。无法确认真实身份，保存前请复核。",cx));
            } else {
                area = area.child(muted("没有唯一匹配且可解码的录音，可手动署名。", cx));
            }
        }
        area.child(
            h_flex()
                .flex_wrap()
                .gap_2()
                .justify_end()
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
                                    s.studio.mac.review.as_ref().and_then(|r| r.doc.clone())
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
    use std::{
        fs,
        sync::{Arc, atomic::AtomicBool},
    };

    #[gpui_kit::test]
    fn pending_and_confirmed_review_edits_block_replacement_even_while_closing(
        cx: &mut TestAppContext,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let db = Store::open(temp.path()).unwrap();
        let media = db.start_job(Kind::Import, None, "wav").unwrap();
        db.finish_job(media.id, "done", "已保存").unwrap();
        let job = db
            .start_job(Kind::Transcribe, Some(media.id), "txt")
            .unwrap();
        fs::write(
            job.path(&db.meeting_dir().unwrap()).unwrap(),
            "[00:00:00.000–00:00:01.000] 原始段落\n",
        )
        .unwrap();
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
                s.studio.mac.review = Some(r);
                assert!(!s.review_unsaved(cx));
                s.studio
                    .mac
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
                assert!(s.studio.mac.review.as_ref().unwrap().confirming_close);
                assert!(s.review_unsaved(cx));
                s.open_review(job.id + 1, w, cx);
                assert!(s.review_unsaved(cx));
                s.review_edit(false, w, cx);
                assert!(!s.studio.mac.review.as_ref().unwrap().pending(cx));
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
