//! A shared detail view for installed skills and knowledge. The buttons act
//! only on the item the user opened, including across asynchronous prompts.
use super::*;
use crate::store::host_resources::SavedDocument;

impl Hub {
    pub(super) fn show_skill(&mut self, db: &Store, name: &str) -> Result<()> {
        let doc = db.open_saved_document(true, name, None)?;
        self.review = Some(Arc::new(Entry {
            kind: Kind::SavedSkill,
            name: name.into(),
            description: doc.body.clone(),
            source: "工作区",
        }));
        self.saved = Some(Arc::new(doc));
        Ok(())
    }
}

impl Workspace {
    pub(in crate::ui) fn open_knowledge(
        &mut self,
        id: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page == Page::Meetings {
            if !self.can_open_tool_settings() {
                self.notice = "请先完成当前工具操作，再打开知识库。".into();
                cx.notify();
                return;
            }
            self.page(Page::Resources, w, cx);
        }
        self.start_hub(false, true, w, cx);
        if let Some(h) = self.studio.tools.hub.as_ref().filter(|h| h.knowledge)
            && let Some(id) = id
        {
            self.select_knowledge(id, None, h.revision, cx);
        }
    }

    fn select_knowledge(
        &mut self,
        id: &str,
        title: Option<&str>,
        rev: Uuid,
        cx: &mut Context<Self>,
    ) {
        if !self.can_switch_tool_mode() {
            return;
        }
        let (Some(h), Some(db)) = (&mut self.studio.tools.hub, &self.local) else {
            return;
        };
        if !h.knowledge || rev != h.revision {
            return;
        }
        h.stop();
        h.message.clear();
        match db.open_saved_document(false, id, title) {
            Ok(doc) => h.saved = Some(Arc::new(doc)),
            Err(e) => h.message = e,
        }
        cx.notify();
    }

    pub(super) fn knowledge_view(&self, h: &Hub, cx: &Context<Self>) -> Div {
        let mut view = v_flex()
            .w_full()
            .gap_3()
            .child(heading(
                "book-open",
                0x725ac4,
                "本机知识库",
                "可从会议档案存入文字，或在纪要设置中引用已存资料。",
                cx,
            ))
            .when(!h.message.is_empty(), |v| {
                v.child(muted(h.message.clone(), cx))
            });
        let rev = h.revision;
        if let Some(doc) = &h.saved {
            return view.child(self.saved_document_card(doc, rev, cx));
        }
        view = view.child(Input::new(&h.query).aria_label("搜索知识库标题"));
        let Some(db) = self.local.as_ref() else {
            return view;
        };
        let rows = match db.minutes_catalog() {
            Ok(all) => all,
            Err(e) => return view.child(muted(e, cx)),
        };
        let query = h.query.read(cx).value().trim().to_lowercase();
        let mut count = 0;
        for entry in rows
            .into_iter()
            .rev()
            .filter(|v| v.kind == "knowledge" && v.name.to_lowercase().contains(&query))
        {
            let title = entry.name;
            let id = entry.id;
            view = view.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                    .child(muted(
                        format!("#{}", id.chars().take(8).collect::<String>()),
                        cx,
                    ))
                    .child(
                        Button::new(("knowledge-open", count))
                            .small()
                            .label("打开")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.select_knowledge(&id, Some(&title), rev, cx)
                            })),
                    ),
            );
            count += 1usize;
        }
        view.when(count == 0, |v| {
            v.child(muted(
                if query.is_empty() {
                    "还没有资料。从「会议」打开转写或纪要，再点「存入本机知识库」。"
                } else {
                    "没有匹配项，试试其他标题。"
                },
                cx,
            ))
        })
    }

    pub(super) fn append_saved_document(
        &mut self,
        doc: &SavedDocument,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if self.busy() || self.archived || self.unread_draft {
            return Err("请先打开可编辑的对话。".into());
        }
        if self.input.read(cx).is_composing() {
            return Err(crate::ime::FINISH.into());
        }
        let db = self.local.as_ref().ok_or("工作区不可用。")?;
        let (next, taints) = doc.append(db, &self.input.read(cx).value())?;
        self.page(Page::Chat, w, cx);
        self.set_input(next, w, cx);
        // set_value puts the caret at the beginning of a multiline input.
        // Reveal the appended material, even if the old draft fills the box.
        self.input.update(cx, |input, cx| {
            use component::input::RopeExt;
            let end = input.text().offset_to_position(input.text().len());
            input.set_cursor_position(end, w, cx);
            // The composer was off screen while viewing the library. Its
            // previous layout cannot reveal the new caret. GPUI clamps this
            // deferred offset to the wrapped content during the next layout.
            input.set_scroll_y_f64(f64::from(f32::MIN), cx);
        });
        self.mark_draft_taints(&taints);
        self.draft_later(cx);
        Ok(())
    }

    fn current_document(&self, doc: &Arc<SavedDocument>, rev: Uuid) -> bool {
        self.can_switch_tool_mode()
            && self.studio.tools.hub.as_ref().is_some_and(|h| {
                h.revision == rev && h.saved.as_ref().is_some_and(|x| Arc::ptr_eq(x, doc))
            })
    }

    fn remove_saved_document(
        &mut self,
        doc: Arc<SavedDocument>,
        rev: Uuid,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.current_document(&doc, rev) {
            return;
        }
        let label = if doc.skill {
            "技能"
        } else {
            "知识库资料"
        };
        let answer=w.prompt(
            PromptLevel::Warning,
            &format!("移除{label}「{}」？",doc.title),
            Some("将从本机工作区和配对侧栏移除这一项，并取消对话中的对应选择。此操作无法撤销。原文件、会议档案、已保存的纪要资料副本和已加入草稿的文字都会保留。"),
            &[PromptButton::cancel("保留"),PromptButton::new("确认移除")],cx);
        cx.spawn_in(w, async move |this, cx| {
            let confirmed = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, _, cx| {
                if !confirmed || !s.current_document(&doc, rev) {
                    return;
                }
                let (Some(db), Some(h)) = (&s.local, &mut s.studio.tools.hub) else {
                    return;
                };
                match doc.remove(db) {
                    Ok(events) => {
                        for message in events {
                            s.host.broadcast(message);
                        }
                        h.stop();
                        h.message = format!("已移除「{}」。", doc.title);
                    }
                    Err(e) => h.message = e,
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn saved_document_card(
        &self,
        doc: &Arc<SavedDocument>,
        rev: Uuid,
        cx: &Context<Self>,
    ) -> Div {
        let remove = doc.clone();
        let cite = doc.clone();
        let name = if doc.skill {
            if doc.title == doc.id {
                doc.title.clone()
            } else {
                format!("{} · {}", doc.title, doc.id)
            }
        } else {
            format!(
                "{} · #{}",
                doc.title,
                doc.id.chars().take(8).collect::<String>()
            )
        };
        studio::box_view(cx)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
            .child(muted(
                "引用会将下方正文追加到当前对话草稿，可编辑后再发送。",
                cx,
            ))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("hub-back")
                            .small()
                            .label("返回列表")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(h) = s.studio.tools.hub.as_mut()
                                    && h.revision == rev
                                {
                                    h.stop();
                                    h.message.clear();
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("document-cite")
                            .small()
                            .primary()
                            .label("引用到草稿")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if !s.current_document(&cite, rev) {
                                    return;
                                }
                                if let Err(e) = s.append_saved_document(&cite, w, cx)
                                    && let Some(h) = s.studio.tools.hub.as_mut()
                                {
                                    h.message = e;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("document-remove")
                            .small()
                            .ghost()
                            .label("移除")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.remove_saved_document(remove.clone(), rev, w, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .id("hub-preview")
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .text_sm()
                    .child(doc.body.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use crate::{Page, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, px, size, test::TestWindowExt};
    use serde_json::json;

    #[gpui_kit::test]
    fn desktop_knowledge_is_reachable_without_pairing_and_revokes_stale_removal(
        cx: &mut TestAppContext,
    ) {
        let (window, app) = fixture(cx, true);
        cx.simulate_window_resize(window, size(px(440.), px(820.)));
        for action in ["cancel", "leave", "remove"] {
            cx.update_window(window,|_,w,cx|{
                app.update(cx,|s,cx|{
                    if action=="cancel"{
                        s.local.as_ref().unwrap().host_resources(&json!({"type":"knowledge.import","content":"测试摘录","title":"出行笔记","user_gesture":true})).unwrap();
                        s.set_input("保留用户草稿".into(),w,cx);
                    }
                    s.page(Page::Resources,w,cx);
                });
                w.render_frame(cx);
                if action!="leave" {
                    w.click("desktop-knowledge",cx);
                    w.render_frame(cx);
                    w.click(("knowledge-open",0usize),cx);
                    w.render_frame(cx);
                }
                for name in ["document-cite","document-remove","hub-back"] {
                    let item=w.find(name);
                    assert!(item.visible() && item.bounds().right()<=px(440.));
                }
                w.click("document-remove",cx);
            }).unwrap();
            cx.run_until_parked();
            assert!(!cx.pending_prompt().unwrap().1.contains("测试摘录"));
            if action == "leave" {
                cx.update_window(window, |_, w, cx| {
                    app.update(cx, |s, cx| s.page(Page::Chat, w, cx));
                })
                .unwrap();
            }
            cx.simulate_prompt_answer(if action == "cancel" {
                "保留"
            } else {
                "确认移除"
            });
            cx.run_until_parked();
            cx.update(|cx| {
                let s = app.read(cx);
                assert_eq!(s.input.read(cx).value().as_ref(), "保留用户草稿");
                assert_eq!(
                    s.local.as_ref().unwrap().minutes_catalog().unwrap().len(),
                    usize::from(action != "remove")
                );
                assert_eq!(s.count(), 0);
            });
        }
    }

    #[gpui_kit::test]
    fn citing_a_document_reveals_the_end_without_replacing_or_sending_the_draft(
        cx: &mut TestAppContext,
    ) {
        let (window, app) = fixture(cx, true);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                let original = "请保留本段\n".repeat(24);
                s.set_input(original.clone(), w, cx);
                s.page(Page::Resources, w, cx);
            });
            w.render_frame(cx);
            app.update(cx, |s, cx| {
                let original = s.input.read(cx).value().to_string();
                let db = s.local.as_ref().unwrap();
                let response = db.host_resources(&json!({"type":"knowledge.import","content":"检查车次 🚆","title":"出行笔记","user_gesture":true})).unwrap();
                let id = response.response["imported"]["id"].as_str().unwrap();
                let doc = db.open_saved_document(false, id, None).unwrap();
                s.append_saved_document(&doc, w, cx).unwrap();
                let input = s.input.read(cx);
                assert!(input.value().starts_with(&original));
                assert!(input.value().contains("检查车次 🚆"));
                assert_eq!(input.cursor(), input.value().len());
                assert_eq!(s.count(), 0);
            });
            w.render_frame(cx);
            w.render_frame(cx);
            let input = app.read(cx).input.read(cx);
            assert!(input.scroll_y_f64() < 0.);
            assert!(input.visible_row_range().unwrap().contains(&(input.cursor_position().line as usize)));
        }).unwrap();
    }

    #[gpui_kit::test]
    fn installed_skill_opens_on_install_and_is_removable_in_desktop(cx: &mut TestAppContext) {
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Resources, w, cx);
                s.open_hub_kind(true, w, cx);
            });
            w.render_frame(cx);
            w.click(("hub-action", 0usize), cx);
            w.render_frame(cx);
            w.click("hub-install", cx);
            w.render_frame(cx);
            assert!(w.find("document-cite").visible());
            w.click("document-remove", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.simulate_prompt_answer("确认移除");
        cx.run_until_parked();
        cx.update(|cx| {
            let s = app.read(cx);
            assert!(
                s.local
                    .as_ref()
                    .unwrap()
                    .minutes_catalog()
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(s.count(), 0);
        });
    }
}
