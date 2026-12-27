//! The archive already holds the checked local document. Page and copy
//! only that snapshot, without parsing links or loading remote Markdown.
use super::*;

#[derive(Clone, Copy)]
enum Action {
    Page(usize),
    Copy,
}

impl Workspace {
    fn notes_action(&mut self, doc: &Arc<Document>, action: Action, cx: &mut Context<Self>) {
        let Some(r) = self.studio.review.as_mut() else {
            return;
        };
        if self.page != Page::Meetings
            || self.studio.quitting
            || r.active.is_some()
            || !r.doc.as_ref().is_some_and(|open| Arc::ptr_eq(open, doc))
            || !doc.job.kind.notes()
            || doc.notes.is_empty()
        {
            return;
        }
        if let Action::Page(page) = action {
            if doc.page(page).is_some() {
                r.note_page = page;
                r.status.clear();
            }
        } else {
            r.status = if crate::ui::clipboard::copy_text(&doc.notes, cx) {
                "已复制本版全文。"
            } else {
                crate::ui::clipboard::RETRY
            }
            .into();
        }
        cx.notify();
    }

    pub(super) fn notes_view(&self, doc: &Arc<Document>, page: usize, cx: &Context<Self>) -> Div {
        let Some(body) = doc.page(page) else {
            return div().child(muted("这份档案没有正文。", cx));
        };
        let pages = doc.page_count();
        let copy = doc.clone();
        let controls = h_flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .when(pages > 1, |row| {
                let previous = doc.clone();
                let next = doc.clone();
                row.child(
                    Button::new("notes-prev")
                        .ghost()
                        .small()
                        .label("上一页")
                        .disabled(page == 0)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.notes_action(&previous, Action::Page(page.saturating_sub(1)), cx)
                        })),
                )
                .child(muted(format!("{} / {pages}", page + 1), cx))
                .child(
                    Button::new("notes-next")
                        .ghost()
                        .small()
                        .label("下一页")
                        .disabled(page + 1 >= pages)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.notes_action(&next, Action::Page(page + 1), cx)
                        })),
                )
            })
            .child(
                Button::new("notes-copy")
                    .small()
                    .icon(icon("copy").size(px(13.)))
                    .label(if doc.job.kind == Kind::Minutes {
                        "复制完整纪要"
                    } else {
                        "复制全文"
                    })
                    .tooltip("复制本版全部文字到系统剪贴板，剪贴板可能同步到其他设备")
                    .on_click(
                        cx.listener(move |s, _, _, cx| s.notes_action(&copy, Action::Copy, cx)),
                    ),
            );
        v_flex()
            .gap_2()
            .child(controls)
            .child(div().child(body.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, Review};
    use crate::{Page, Store, store::jobs::Kind, tests::fixture};
    use gpui_kit::{AppContext, ClipboardItem, TestAppContext, test::TestWindowExt};
    use std::sync::{Arc, atomic::AtomicBool};

    #[gpui_kit::test]
    fn notes_show_all_pages_and_copy_only_the_open_version_on_click(cx: &mut TestAppContext) {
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
        let text = format!(
            "{}👩‍🔬\r\n{}\r\n最后一行",
            "甲".repeat(1599),
            "乙".repeat(1800)
        );
        let path = job.path(&db.meeting_dir().unwrap()).unwrap();
        crate::store::speakers::synthetic_file(path, &text);
        db.finish_job(job.id, "done", "已保存").unwrap();
        let doc = Arc::new(
            db.archive_handle()
                .unwrap()
                .load(job.id, &AtomicBool::new(false))
                .unwrap(),
        );
        assert_eq!(doc.page_count(), 3);
        assert!(doc.page(0).unwrap().ends_with("👩‍🔬"));
        assert_eq!(
            (0..3).map(|i| doc.page(i).unwrap()).collect::<String>(),
            text
        );
        assert!(doc.page(3).is_none());
        let stale = Arc::new((*doc).clone());
        let (window, app) = fixture(cx, false);
        cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.page(Page::Meetings, w, cx);
                let mut review = Review::new(w, cx);
                review.doc = Some(doc);
                s.studio.review = Some(review);
                s.notes_action(&stale, Action::Copy, cx);
            });
            w.render_frame(cx);
            w.click("notes-next", cx);
            assert_eq!(app.read(cx).studio.review.as_ref().unwrap().note_page, 1);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().unwrap(),
                "unchanged"
            );
            w.render_frame(cx);
            w.click("notes-copy", cx);
            assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), text);
        })
        .unwrap();
    }
}
