//! A bounded, read-only view of one verified visual attachment. Never open
//! a browser or an external editor, render Markdown, follow links or send it.
use super::*;
use crate::store::jobs::Kind;

pub(super) struct Visual {
    view: uuid::Uuid,
    id: u64,
    text: String,
    offsets: Vec<usize>,
    page: usize,
}
impl Visual {
    fn new(view: uuid::Uuid, id: u64, text: String) -> Self {
        let mut offsets = text
            .char_indices()
            .step_by(1000)
            .map(|(offset, _)| offset)
            .collect::<Vec<_>>();
        offsets.push(text.len());
        Self {
            view,
            id,
            text,
            offsets,
            page: 0,
        }
    }
    fn body(&self) -> &str {
        &self.text[self.offsets[self.page]..self.offsets[self.page + 1]]
    }
}
impl Workspace {
    fn visual_available(&self, id: u64) -> bool {
        self.page == Page::Meetings
            && !self.studio.quitting
            && !self.studio.archived_meetings
            && self
                .studio
                .meetings
                .iter()
                .any(|j| j.id == id && j.kind == Kind::Visual && j.saved() && !j.archive_only())
    }
    pub(crate) fn read_visual(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.visual_available(id) || self.studio.migration.busy() {
            return;
        }
        let Some(db) = &self.local else { return };
        let db = match db.meeting_worker() {
            Ok(db) => db,
            Err(e) => {
                self.notice = e;
                cx.notify();
                return;
            }
        };
        let view = self.studio.meeting_context;
        let stop = Arc::<AtomicBool>::default();
        self.studio.migration.active = Some(stop.clone());
        self.studio.migration.visual = None;
        self.notice.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let signal = stop.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    db.visual_text(id, &signal)
                        .map(|text| Visual::new(view, id, text))
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if !s
                    .studio
                    .migration
                    .active
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &stop))
                {
                    return;
                }
                s.studio.migration.active = None;
                if !stop.load(Ordering::Acquire)
                    && s.studio.meeting_context == view
                    && s.visual_available(id)
                {
                    match result {
                        Ok(v) => s.studio.migration.visual = Some(v),
                        Err(e) => s.notice = e,
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn visual_page(&mut self, id: u64, page: Option<usize>, cx: &mut Context<Self>) {
        let Some(v) = self
            .studio
            .migration
            .visual
            .as_mut()
            .filter(|v| v.id == id && v.view == self.studio.meeting_context)
        else {
            return;
        };
        if let Some(page) = page {
            if page < v.offsets.len() - 1 {
                v.page = page
            }
        } else {
            self.studio.migration.visual = None;
        }
        cx.notify()
    }
    pub(crate) fn visual_body(&self, id: u64, cx: &Context<Self>) -> Option<Div> {
        let v = self
            .studio
            .migration
            .visual
            .as_ref()
            .filter(|v| v.id == id && v.view == self.studio.meeting_context)?;
        let page = v.page;
        let pages = v.offsets.len() - 1;
        Some(
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(muted(format!("只读 · 第 {} / {pages} 页", page + 1), cx))
                        .when(pages > 1, |row| {
                            row.child(
                                Button::new("visual-prev")
                                    .ghost()
                                    .small()
                                    .label("上一页")
                                    .disabled(page == 0)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.visual_page(id, Some(page.saturating_sub(1)), cx)
                                    })),
                            )
                            .child(
                                Button::new("visual-next")
                                    .ghost()
                                    .small()
                                    .label("下一页")
                                    .disabled(page + 1 == pages)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.visual_page(id, Some(page + 1), cx)
                                    })),
                            )
                        })
                        .child(
                            Button::new("visual-close").small().label("收起").on_click(
                                cx.listener(move |s, _, _, cx| s.visual_page(id, None, cx)),
                            ),
                        ),
                )
                .child(div().text_sm().child(v.body().to_owned())),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::{Page, Store, store::private_test_dir, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
    use serde_json::json;
    use std::{fs, sync::atomic::AtomicBool};

    #[gpui_kit::test]
    fn visual_attachment_is_visible_only_after_open_and_is_paged_without_editing(
        cx: &mut TestAppContext,
    ) {
        let temp = private_test_dir();
        let path = temp.path().canonicalize().unwrap().join("source");
        let at = "2026-12-12T12:00:00Z";
        let origin = path.join("meetings/meeting01");
        fs::create_dir_all(&origin).unwrap();
        let meta = json!({"id":"meeting01","title":"Synthetic","started_at":at,"status":"ready"});
        let frames = json!([{"meetingId":"meeting01","recordingId":"r","frameId":"f","timeMs":1000,
            "width":16,"height":12,"mime":"image/png","sha256":"b".repeat(64),"status":"completed",
            "model":"fixture","profileId":"internal","endpoint":"https://fixture.invalid","analyzedAt":at,
            "recognizedText":"合成".repeat(580),"description":"末行说明","uncertainties":[]}]);
        fs::write(origin.join("meta.json"), meta.to_string()).unwrap();
        fs::write(origin.join("visual-evidence.json"), frames.to_string()).unwrap();
        let db = Store::open(&temp.path().join("native")).unwrap();
        let stop = AtomicBool::default();
        let plan = db
            .migration_target(false)
            .unwrap()
            .preview(path, &stop)
            .unwrap();
        db.migration_target(true)
            .unwrap()
            .import(plan, false, &stop)
            .unwrap();
        let id = db.jobs(true, 1).unwrap()[0].id;
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.page(Page::Meetings, w, cx);
                s.reload_jobs(cx);
                assert!(s.studio.migration.visual.is_none());
            });
            w.render_frame(cx);
            w.click(("view-visual", id as usize), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            let v = app.read(cx).studio.migration.visual.as_ref().unwrap();
            assert_eq!(v.id, id);
            assert!(v.body().contains("第 1 帧") && !v.body().contains("末行说明"));
            w.render_frame(cx);
            w.click("visual-next", cx);
            assert!(
                app.read(cx)
                    .studio
                    .migration
                    .visual
                    .as_ref()
                    .unwrap()
                    .body()
                    .contains("末行说明")
            );
            w.render_frame(cx);
            w.click("visual-close", cx);
            assert!(app.read(cx).studio.migration.visual.is_none());
        })
        .unwrap();
    }
}
