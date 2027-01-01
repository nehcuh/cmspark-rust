//! Keep the failed attempt. Only a reviewed, public search can offer a new
//! lookup. Do not put a dispatched browser action back in the editor.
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

#[cfg(feature = "native-runtime")]
const CHECK_RESULT: &str = "请先回原任务窗口核对网站结果，再输入剩余步骤。结果不明时请勿重复提交。";

#[cfg(feature = "native-runtime")]
fn progress_label(progress: &crate::store::diagnostics::TaskWindowProgress) -> String {
    let mut parts = Vec::new();
    for (tool, action) in [
        ("type", "填写"),
        ("select_option", "选择"),
        ("click", "点击"),
    ] {
        let Some(counts) = progress.actions.get(tool) else {
            continue;
        };
        if counts.acknowledged > 0 {
            parts.push(format!("已收到 {} 次{action}回执", counts.acknowledged));
        }
        if counts.uncertain > 0 {
            parts.push(format!("{} 次{action}待核实", counts.uncertain));
        }
        if counts.not_sent > 0 {
            parts.push(format!("{} 次{action}未派发", counts.not_sent));
        }
    }
    if progress.incomplete && progress.actions.values().all(|a| a.uncertain == 0) {
        parts.push("部分操作无法核实".into());
    }
    parts.join(" · ")
}

#[cfg(all(test, feature = "native-runtime"))]
mod tests {
    use crate::{host::coordinator::TaskMode, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn task_window_retry_keeps_draft_and_requires_review_after_dispatch(cx: &mut TestAppContext) {
        use crate::store::{diagnostics::Outcome, taints::TaintSet};
        for state in [Outcome::Ok, Outcome::Unknown, Outcome::NotDispatched] {
            let (win, app) = fixture(cx, false);
            let body = "打开 https://example.com/，点击申请一次，读取回执";
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    let db = s.local.as_mut().unwrap();
                    let ticket = db
                        .begin_web_with_taint(body, TaintSet::public(), true)
                        .unwrap()
                        .ticket;
                    let op = db.start_operation(ticket, "click").unwrap();
                    db.mark_operation_dispatched_by_id(op, "click", true)
                        .unwrap();
                    db.finish_operation(ticket, "click", state).unwrap();
                    db.stop_thread(db.selected).unwrap();
                    db.select(db.selected).unwrap();
                    if state != Outcome::NotDispatched {
                        let progress = db
                            .task_window_progress(db.lines.last().unwrap().id)
                            .unwrap();
                        let label = super::progress_label(&progress);
                        assert_eq!(
                            label,
                            if state == Outcome::Ok {
                                "已收到 1 次点击回执"
                            } else {
                                "1 次点击待核实"
                            }
                        );
                        s.set_input("下一条草稿".into(), w, cx);
                    }
                    s.sync_list(false, cx);
                    cx.notify();
                });
                w.render_frame(cx);
                if state == Outcome::NotDispatched {
                    assert!(w.try_find("web-retry-progress").is_none());
                    w.click("retry", cx);
                    let s = app.read(cx);
                    assert!(s.background_web_selected());
                    assert_eq!(s.input.read(cx).value().as_str(), body);
                } else {
                    assert!(w.try_find("retry").is_none());
                    assert!(w.try_find("web-retry-progress").is_some());
                    assert_eq!(app.read(cx).input.read(cx).value().as_str(), "下一条草稿");
                    app.update(cx, |s, cx| {
                        s.set_input(String::new(), w, cx);
                        s.restore_request(super::Origin::Chrome, w, cx);
                    });
                    assert!(app.read(cx).input.read(cx).value().is_empty());
                    assert!(!app.read(cx).web_open());
                }
                assert!(!app.read(cx).sending());
            })
            .unwrap();
        }
    }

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
        let row = if origin == Origin::Chrome
            && let Some(db) = self.local.as_ref()
            && db.lines.last().is_some_and(|line| line.task_window)
        {
            let progress = db.task_window_progress(target.1);
            if !progress.as_ref().is_ok_and(|p| !p.needs_review()) {
                let title = progress
                    .as_ref()
                    .map(progress_label)
                    .unwrap_or_else(|_| "暂时无法核实上次网页操作".to_owned());
                return Some(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .p_2()
                        .rounded(px(10.))
                        .bg(cx.theme().accent)
                        .child(
                            div()
                                .id("web-retry-progress")
                                .test_support()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(muted(CHECK_RESULT, cx)),
                );
            }
            if let Ok(progress) = progress
                && progress.actions.values().any(|a| a.not_sent > 0)
            {
                row.child(muted(progress_label(&progress), cx))
            } else {
                row
            }
        } else {
            row
        };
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
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let [.., line, reply] = db.lines.as_slice() else {
            return;
        };
        let task_window = reply.task_window;
        // Another window or a late receipt may change the journal before
        // mouse-up. Repeat the check before touching any draft or task mode.
        if task_window
            && !db
                .task_window_progress(reply.id)
                .is_ok_and(|p| !p.needs_review())
        {
            self.notice = CHECK_RESULT.into();
            cx.notify();
            return;
        }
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
