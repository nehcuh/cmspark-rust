//! Keep the failed attempt. Only a reviewed, public search can offer a new
//! lookup. A browser action always goes back through the editor.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Text,
    #[cfg(feature = "native-runtime")]
    Search,
    Browser,
    Chrome,
    App,
}

#[cfg(all(test, feature = "native-runtime"))]
mod tests {
    use crate::{host::coordinator::TaskMode, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn retry_public_browser_only_restores_after_the_draft_is_clear(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, true);
        let prompt = "打开 https://example.com/";
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let req = db.begin_public_research(prompt).unwrap();
                db.finish(req.ticket, Err("浏览已停止".into())).unwrap();
                db.select(db.selected).unwrap();
                s.set_input("新草稿".into(), w, cx);
                s.sync_list(false, cx);
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.try_find("retry-search").is_none());
            assert_eq!(w.find("retry").label(), Some("重新编辑公开浏览任务"));
            assert_eq!(w.find("retry").disabled(), Some(true));
            assert_eq!(app.read(cx).input.read(cx).value().as_str(), "新草稿");
            app.update(cx, |s, cx| {
                s.set_input(String::new(), w, cx);
                cx.notify();
            });
            w.render_frame(cx);
            w.click("retry", cx);
            let s = app.read(cx);
            assert_eq!(s.host.task_mode, TaskMode::PublicBrowse);
            assert_eq!(s.input.read(cx).value().as_str(), prompt);
            assert!(!s.sending());
            assert_eq!(s.count(), 2);
        })
        .unwrap();
    }
}

impl Workspace {
    // Bind clicks to the exact failed reply. Both the selected chat and the
    // latest reply can change while another window is using the workspace.
    fn retry_target(&self) -> Option<(i64, i64, Origin)> {
        let db = self.local.as_ref()?;
        let [.., prompt, reply] = db.lines.as_slice() else {
            return None;
        };
        if self.linked()
            || self.archived
            || self.page != Page::Chat
            || !prompt.user
            || reply.user
            || reply.state.is_empty()
            || reply.state == "live"
        {
            return None;
        }
        let origin = if reply.desktop_app {
            Origin::App
        } else if reply.desktop_web {
            Origin::Chrome
        } else if reply.public_query {
            #[cfg(feature = "native-runtime")]
            if crate::host::coordinator::policy::prompt_prefers_isolated_cdp(&prompt.body).is_some()
            {
                Origin::Browser
            } else {
                Origin::Search
            }
            #[cfg(not(feature = "native-runtime"))]
            Origin::Browser
        } else {
            Origin::Text
        };
        Some((db.selected, reply.id, origin))
    }

    fn can_restore_request(&self, cx: &App) -> bool {
        #[cfg(feature = "native-runtime")]
        {
            self.input.read(cx).value().is_empty()
                && !self.input.read(cx).is_composing()
                && !self.unread_draft
                && !self.has_main_files()
                && self.panel_owns_input()
                && !self.studio.quitting
                && self.studio.text_review.is_none()
        }
        #[cfg(not(feature = "native-runtime"))]
        {
            let _ = cx;
            false
        }
    }

    pub(super) fn retry_actions(&self, cx: &Context<Self>) -> Option<Div> {
        let target = self.retry_target()?;
        let origin = target.2;
        let edit = matches!(origin, Origin::Browser | Origin::Chrome | Origin::App);
        let blocked = self.unread_draft || self.input.read(cx).is_composing();
        let row = h_flex().flex_wrap().justify_center().gap_2();
        #[cfg(feature = "native-runtime")]
        let row = row.when(origin == Origin::Search, |row| {
            let row = if let Some(saved) = self.research_checkpoint(target.1) {
                let count = saved.read_count();
                let (label, tip) = if count > 0 {
                    (format!("用已读的 {count} 页续答"), "再次发送原问题和已读摘录给同一模型，不再搜索或读网页。首次取得资料后 10 分钟内可用。")
                } else {
                    ("接着读网页".to_owned(), "把原问题和候选网页发给同一模型，继续阅读，不再搜索。首次取得资料后 10 分钟内可用。")
                };
                row.child(Button::new("resume-search").small().label(label).tooltip(tip)
                    .disabled(blocked)
                    .on_click(cx.listener(move |s,_,w,cx| {
                        if s.retry_target() == Some(target) {
                            s.submit_attempt(true,w,cx,None,Delivery::PublicBrowse,false,Some((target.1,false)));
                        }
                    })))
                    .when(count > 0 && saved.can_read_more(), |row| {
                        row.child(Button::new("resume-more").small().label("补读其他来源")
                            .tooltip("把原问题、上次的候选网页和已读摘录发给同一模型，只能补读还没读到的网页。")
                            .disabled(blocked)
                            .on_click(cx.listener(move |s,_,w,cx| {
                                if s.retry_target() == Some(target) {
                                    s.submit_attempt(true,w,cx,None,Delivery::PublicBrowse,false,Some((target.1,true)));
                                }
                            })))
                    })
            } else {
                row.child(muted("上次 · 查公开资料", cx))
            };
            row.child(
                Button::new("retry-search")
                    .small()
                    .label("重新查证")
                    .icon(icon("search"))
                    .tooltip("用上次的问题重新查公开资料，保留原回复和当前草稿")
                    .disabled(blocked)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.retry_target() == Some(target) {
                            s.submit_reviewed(true, w, cx, None, Delivery::PublicBrowse);
                        }
                    })),
            )
        });
        let can_edit = !edit || self.can_restore_request(cx);
        Some(
            row.child(
                Button::new("retry")
                    .ghost()
                    .small()
                    .label(match origin {
                        Origin::App => "重新编辑应用任务",
                        Origin::Chrome => "重新编辑网页任务",
                        Origin::Browser => "重新编辑公开浏览任务",
                        _ => "仅重答文字",
                    })
                    .disabled(blocked || !can_edit)
                    .tooltip(if !can_edit {
                        "请先处理当前草稿和附件，再恢复上次的问题"
                    } else if edit {
                        "仅恢复问题，核对后再发送"
                    } else {
                        "用上次的问题重新回答，不查网页，保留原回复和当前草稿"
                    })
                    .icon(icon("rotate-cw"))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.retry_target() != Some(target) {
                            return;
                        }
                        if !edit {
                            s.submit(true, w, cx);
                            return;
                        }
                        #[cfg(feature = "native-runtime")]
                        if s.can_restore_request(cx) {
                            s.restore_request(origin, w, cx);
                        }
                    })),
            ),
        )
    }

    #[cfg(feature = "native-runtime")]
    fn restore_request(&mut self, origin: Origin, w: &mut Window, cx: &mut Context<Self>) {
        use crate::host::coordinator::TaskMode;
        let Some(line) = self
            .local
            .as_ref()
            .and_then(|db| db.lines.iter().rev().nth(1))
        else {
            return;
        };
        let task_window = self
            .local
            .as_ref()
            .and_then(|db| db.lines.last())
            .is_some_and(|reply| reply.task_window);
        let taints = line.taints.clone();
        self.set_input(line.body.clone(), w, cx);
        self.mark_draft_taints(&taints);
        match origin {
            Origin::Browser => self.set_task_mode(TaskMode::PublicBrowse),
            Origin::Chrome => {
                self.set_task_mode(TaskMode::MyChrome);
                self.host.web_draft = Some((self.id(), false));
                self.host.task_window_for = task_window.then(|| self.id());
            }
            Origin::App => {
                #[cfg(target_os = "macos")]
                self.open_app_picker(w, cx);
                #[cfg(not(target_os = "macos"))]
                {
                    self.notice = "已恢复草稿。应用操作仅支持 macOS。".into();
                }
            }
            _ => unreachable!(),
        }
        self.draft_later(cx);
        cx.notify();
    }
}
