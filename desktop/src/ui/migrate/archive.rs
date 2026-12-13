//! A desktop action can reversibly hide or restore one meeting family.
//! Preview and commit run on the local DB worker. A panel has no mutation
//! route to this operation, including in a read-only sharing session.
use super::*;
use gpui_kit::{PromptButton, PromptLevel};

const WAIT: &str = "请先关闭校阅、结束扩展授权并等待当前操作完成。";
impl Workspace {
    pub(crate) fn archive_available(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.studio.mac.review.is_some() {
            return false;
        }
        self.page == Page::Meetings && self.migration_idle() && !self.host.meetings.granted()
    }
    pub(crate) fn show_meeting_archive(&mut self, cx: &mut Context<Self>) {
        if self.studio.migration.busy() {
            return;
        }
        self.studio.archived_meetings = !self.studio.archived_meetings;
        self.studio.meeting_context = uuid::Uuid::new_v4();
        self.reload_jobs(cx);
    }
    pub(crate) fn move_meeting(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        if !self.archive_available() {
            self.notice = WAIT.into();
            cx.notify();
            return;
        }
        let restore = self.studio.archived_meetings;
        let view = self.studio.meeting_context;
        if !self
            .studio
            .meetings
            .iter()
            .any(|j| j.id == id && j.archived() == restore)
        {
            return;
        }
        let Some(db) = &self.local else {
            return;
        };
        let worker = match db.meeting_worker() {
            Ok(db) => db,
            Err(error) => {
                self.notice = error;
                cx.notify();
                return;
            }
        };
        let stop = Arc::<AtomicBool>::default();
        self.studio.migration.active = Some(stop.clone());
        self.notice = "正在核对这场会议的关联文件…".into();
        cx.notify();
        cx.spawn_in(w, async move |this,cx|{
            let grouped=cx.background_executor().spawn(async move{
                let preview=worker.plan_archive(id,restore);
                (worker,preview)
            }).await;
            let (db,preview)=grouped;
            let prompt=this.update_in(cx,|s,w,cx|{
                if !s.studio.migration.active.as_ref().is_some_and(|a|Arc::ptr_eq(a,&stop)){return None;}
                s.studio.migration.active=None;
                s.notice.clear();
                cx.notify();
                if stop.load(Ordering::Acquire)||s.studio.meeting_context!=view||!s.archive_available()||restore!=s.studio.archived_meetings{return None;}
                let plan=match preview{Ok(plan)=>plan,Err(e)=>{s.notice=e;return None;}};
                let title=if restore{"恢复这场会议？"}else{"归档这场会议？"};
                let detail=format!("将一并处理 #{} 及所有关联记录，共 {} 项，包括关联的录制、原稿、校订稿和纪要。文件始终留在本机，可在会议列表切换查看和恢复。不会更改已导出的副本或知识库内容。",id,plan.len());
                let answer=w.prompt(PromptLevel::Info,title,Some(&detail),&[PromptButton::cancel("取消"),
                    PromptButton::new(if restore{"恢复会议"}else{"归档会议"})],cx);
                Some((plan,answer))
            }).ok().flatten();
            let Some((plan,answer))=prompt else{return;};
            if answer.await!=Ok(1){return;}
            if this.update_in(cx,|s,_,cx|{
                if s.studio.meeting_context!=view||!s.archive_available()||restore!=s.studio.archived_meetings|| !s.studio.meetings.iter().any(|j|j.id==id&&j.archived()==restore){
                    s.notice=WAIT.into();cx.notify();return false;
                }
                s.studio.migration.active=Some(stop.clone());
                cx.notify();
                true
            }).ok()!=Some(true){return;}
            let signal=stop.clone();
            let result=cx.background_executor().spawn(async move{
                db.move_archive(&plan,&signal)
            }).await;
            let _=this.update_in(cx,|s,_,cx|{
                if !s.studio.migration.active.as_ref().is_some_and(|a|Arc::ptr_eq(a,&stop)){return;}
                s.studio.migration.active=None;
                s.notice=match result{
                    Ok(count) if restore=>format!("已恢复 {count} 项，切换至最近会议即可打开。"),
                    Ok(count)=>format!("已归档 {count} 项，可随时从已归档列表恢复。"),
                    Err(e)=>e,
                };
                s.reload_jobs(cx);
            });
        }).detach();
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Page,
        store::{
            Store,
            jobs::{Kind, extension::Writer},
            private_test_dir,
        },
        tests::fixture,
    };
    use gpui_kit::{AppContext as _, test::TestWindowExt as _};
    #[gpui_kit::test]
    fn archive_rechecks_confirmation_and_offers_reversible_restore(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let file = Writer::stage(&dir, Kind::Transcribe, "[1] synthetic secret text").unwrap();
        file.commit(&db, false).unwrap();
        file.commit(&db, true).unwrap();
        drop(file);
        let id = db.jobs(true, 1).unwrap()[0].id;
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.page(Page::Meetings, w, cx);
                s.reload_jobs(cx);
            })
        })
        .unwrap();
        for action in ["cancel", "leave", "archive", "restore"] {
            cx.update_window(window, |_, w, cx| {
                app.update(cx, |s, cx| {
                    assert!(s.archive_available());
                    s.move_meeting(id, w, cx);
                })
            })
            .unwrap();
            cx.run_until_parked();
            let detail = cx.pending_prompt().unwrap().1;
            assert!(detail.contains("共 1 项") && !detail.contains("synthetic"));
            if action == "leave" {
                cx.update_window(window, |_, w, cx| {
                    app.update(cx, |s, cx| {
                        s.page(Page::Web, w, cx);
                        s.page(Page::Meetings, w, cx);
                    })
                })
                .unwrap();
            }
            cx.simulate_prompt_answer(match action {
                "cancel" => "取消",
                "restore" => "恢复会议",
                _ => "归档会议",
            });
            cx.run_until_parked();
            cx.update(|cx| {
                let workspace = app.read(cx);
                assert!(!workspace.studio.migration.busy());
                let job = workspace.local.as_ref().unwrap().job(id).unwrap();
                assert_eq!(job.archived(), action == "archive");
            });
            if action == "archive" {
                cx.update_window(window, |_, w, cx| {
                    w.render_frame(cx);
                    assert!(w.find("meeting-archive-list").visible());
                    w.click("meeting-archive-list", cx);
                    assert!(app.read(cx).studio.archived_meetings);
                })
                .unwrap();
            }
        }
    }
}
