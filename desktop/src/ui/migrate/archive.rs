//! A desktop action can reversibly hide or restore one meeting family.
//! Preview and commit run on the local DB worker. A panel has no mutation
//! route to this operation, including in a read-only sharing session.
use super::*;
use crate::store::jobs::archive::{Bundle, Purge};
use gpui_kit::{PromptButton, PromptLevel};

enum Plan {
    Archive(Bundle),
    Purge(Purge),
}

const WAIT: &str = "请先关闭校阅、结束扩展授权并等待当前操作完成。";
impl Workspace {
    pub(crate) fn archive_available(&self) -> bool {
        if self.studio.review.is_some() || self.studio.minutes_setup.editing() {
            return false;
        }
        self.page == Page::Meetings && self.migration_idle() && !self.host.meetings.granted()
    }
    pub(crate) fn show_meeting_archive(&mut self, cx: &mut Context<Self>) {
        if self.studio.migration.busy() || self.studio.minutes_setup.editing() {
            return;
        }
        self.studio.archived_meetings = !self.studio.archived_meetings;
        self.studio.migration.close_visual();
        self.studio.meeting_context = uuid::Uuid::new_v4();
        self.reload_jobs(cx);
    }
    pub(crate) fn move_meeting(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.confirm_archive(id, false, w, cx)
    }
    pub(crate) fn purge_meeting(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.confirm_archive(id, true, w, cx)
    }
    fn confirm_archive(&mut self, id: u64, purge: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.archive_available() || (purge && !self.studio.archived_meetings) {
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
            .any(|j| j.id == id && j.archived() == restore && (purge || !j.purging()))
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
            let signal=stop.clone();
            let grouped=cx.background_executor().spawn(async move{
                let preview=if purge { worker.plan_purge(id,&signal).map(Plan::Purge) } else { worker.plan_archive(id,restore).map(Plan::Archive) };
                (worker,preview)
            }).await;
            let (db,preview)=grouped;
            let prompt=crate::update_origin(&this,cx,|s,w,cx|{
                if !s.studio.migration.active.as_ref().is_some_and(|a|Arc::ptr_eq(a,&stop)){return None;}
                s.studio.migration.active=None;
                s.notice.clear();
                cx.notify();
                if stop.load(Ordering::Acquire)||s.studio.meeting_context!=view||!s.archive_available()||restore!=s.studio.archived_meetings{return None;}
                let plan=match preview{Ok(plan)=>plan,Err(e)=>{s.notice=e;return None;}};
                let (level,title,action,detail)=match &plan{
                    Plan::Purge(p)=>(PromptLevel::Warning,"永久清理这场会议的本机副本？","永久清理",p.detail()),
                    Plan::Archive(p)=>(PromptLevel::Info,if restore{"恢复这场会议？"}else{"归档这场会议？"},if restore{"恢复会议"}else{"归档会议"},format!("将一并处理 #{} 及所有关联记录，共 {} 项，包括关联的录制、原稿、校订稿和纪要。文件始终留在本机，可在会议列表切换查看和恢复。不会更改已导出的副本或知识库内容。",id,p.len()))
                };
                let answer=w.prompt(level,title,Some(&detail),&[PromptButton::cancel("取消"),PromptButton::new(action)],cx);
                Some((plan,answer))
            }).ok().flatten();
            let Some((plan,answer))=prompt else{return;};
            if answer.await!=Ok(1){return;}
            if crate::update_origin(&this,cx,|s,_,cx|{
                if s.studio.meeting_context!=view||!s.archive_available()||restore!=s.studio.archived_meetings|| !s.studio.meetings.iter().any(|j|j.id==id&&j.archived()==restore){
                    s.notice=WAIT.into();cx.notify();return false;
                }
                s.studio.migration.active=Some(stop.clone());
                cx.notify();
                true
            }).ok()!=Some(true){return;}
            let signal=stop.clone();
            let result=cx.background_executor().spawn(async move{
                match plan{
                    Plan::Archive(plan)=>db.move_archive(&plan,&signal),
                    Plan::Purge(plan)=>db.purge_meeting(&plan,&signal),
                }
            }).await;
            let _=crate::update_origin(&this,cx,|s,_,cx|{
                if !s.studio.migration.active.as_ref().is_some_and(|a|Arc::ptr_eq(a,&stop)){return;}
                s.studio.migration.active=None;
                s.studio.migration.close_visual();
                s.studio.meeting_context=uuid::Uuid::new_v4();
                s.notice=match result{
                    Ok(count) if purge=>format!("已永久清理 {count} 项本机记录，旧版原目录未修改。"),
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
    fn purge_requires_archiving_and_a_fresh_desktop_confirmation(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let file = Writer::stage(&dir, Kind::Transcribe, "[1] synthetic secret text").unwrap();
        file.commit(&db, false).unwrap();
        file.commit(&db, true).unwrap();
        drop(file);
        let job = db.jobs(true, 1).unwrap().remove(0);
        let id = job.id;
        let path = job.existing(&dir).unwrap();
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.page(Page::Meetings, w, cx);
                s.reload_jobs(cx);
                s.purge_meeting(id, w, cx);
                assert!(!s.studio.migration.busy());
            });
            w.render_frame(cx);
            w.click(("meeting-archive", id as usize), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.simulate_prompt_answer("归档会议");
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.click("meeting-archive-list", cx);
        })
        .unwrap();
        for action in ["cancel", "stale", "confirm"] {
            cx.update_window(window, |_, w, cx| {
                w.render_frame(cx);
                w.click(("meeting-purge", id as usize), cx);
            })
            .unwrap();
            cx.run_until_parked();
            let detail = cx.pending_prompt().unwrap().1;
            assert!(detail.contains("无法撤销") && detail.contains("待删除 1 个文件"));
            assert!(!detail.contains("secret") && !detail.contains(&path.display().to_string()));
            assert!(path.is_file());
            if action == "stale" {
                cx.update_window(window, |_, _, cx| {
                    app.update(cx, |s, cx| {
                        s.show_meeting_archive(cx);
                        s.show_meeting_archive(cx);
                    })
                })
                .unwrap();
            }
            cx.simulate_prompt_answer(if action == "cancel" {
                "取消"
            } else {
                "永久清理"
            });
            cx.run_until_parked();
            app.read_with(cx, |s, _| {
                assert!(!s.studio.migration.busy());
                assert_eq!(path.exists(), action != "confirm", "{}", s.notice);
                assert_eq!(s.studio.meetings.is_empty(), action == "confirm");
            });
        }
    }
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
                        s.page(Page::Tasks, w, cx);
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
