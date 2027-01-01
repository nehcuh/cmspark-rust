//! A native text send may not silently change destinations or ignore a
//! panel-owned plan, prompt, tool grant or document selection.
use super::*;

#[derive(Debug)]
pub(crate) struct PinnedText {
    text: String,
    names: Vec<String>,
    taints: crate::store::taints::TaintSet,
    stamp: String,
}

impl Workspace {
    pub(crate) fn check_desktop_input(&self) -> Result<Option<PinnedText>> {
        let Some(db) = self.local.as_ref() else {
            return Ok(None);
        };
        if db.selected == 0 {
            return match db.draft_materials()? {
                Some(row) => self.pinned_text(db, row),
                None => Ok(None),
            };
        }
        let thread = db.public_id(db.selected)?;
        self.host.ensure_removable(&thread)?;
        if !self.host.turn_writer(&thread, 0)
            || !self.host.board_editor(&thread, 0)
            || self.host.loops.contains_key(&thread)
            || db.worker_parent(db.selected)?.is_some()
        {
            return Err(
                "此对话正由任务或其他窗口处理，请先在原窗口结束或交还。草稿已保留。".into(),
            );
        }
        let row = db.host_row(db.selected)?;
        let profile = db.panel_model(&row["config_override"])?;
        if row["config_override"] != json!({}) && profile.is_none() {
            return Err("无法确认绑定模型。请在原侧栏核对设置，草稿已保留。".into());
        }
        if let Some((base, model)) = profile {
            let bound = inference::Endpoint::local(&base, "")?;
            if self.chosen != model
                || self.active_endpoint().ok().is_none_or(|e| {
                    e.provider() != inference::Provider::Local || e.base() != bound.base()
                })
            {
                return Err(format!(
                    "此对话绑定了本机模型 {model}（{}）。请先在设置中选择相同的模型和地址，或回到原侧栏继续。草稿已保留。",
                    bound.base()
                ));
            }
        }
        // Both desktop paths apply the stored prompt. A missing snapshot
        // must not remove the template's constraints.
        if !row["mission_pack_id"].is_null() && db.pack_prefix(db.selected)?.is_none() {
            return Err("此对话的模板无法恢复，请在原侧栏核对。草稿已保留。".into());
        }
        if row["execution_policy"] != "default"
            || row["board_mode"] == true
            || !row["mission_board"].is_null()
            || row["loop_state"]["status"] == "active"
            || !db.board(db.selected)?.is_null()
            || db.panel_tool_binding(db.selected)?
        {
            return Err(
                "此对话有专属任务或工具设置，请在原侧栏继续。可在此查看记录，草稿已保留。".into(),
            );
        }
        self.pinned_text(db, row)
    }

    fn pinned_text(&self, db: &Store, row: Value) -> Result<Option<PinnedText>> {
        if db.needs_panel(db.selected, &row)? {
            return Err("此对话关联了资料或工具，请在原侧栏核对后发送。草稿已保留。".into());
        }
        if !Store::has_pinned_text(&row) {
            return Ok(None);
        }
        let endpoint = self.active_endpoint()?;
        if !self.local_host_tools()
            || self.chosen.is_empty()
            || endpoint.provider() != inference::Provider::Local
        {
            return Err("续聊所选资料需要已确认的本机模型，请先核对设置或在侧栏继续。".into());
        }
        let (context, names, taints) =
            db.context_for_review_with_taints(&row, &json!({"thread_id":row["id"]}))?;
        let text = context
            .and_then(|v| v["content"].as_str().map(str::to_owned))
            .ok_or("关联资料已变化，请在侧栏核对。")?;
        if names.is_empty()
            || names.len() > 8
            || names.iter().any(|n| {
                n.chars().count() > 96
                    || n.chars().any(|c| {
                        c.is_control()
                            || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                    })
            })
        {
            return Err("请在侧栏核对完整资料列表，主窗口每次最多确认 8 项。".into());
        }
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        hash.update(
            &serde_json::to_vec(&(
                &row,
                db.pack_prefix(db.selected)?,
                &text,
                &names,
                taints.to_mask(),
                &self.chosen,
                endpoint.base(),
            ))
            .map_err(|_| "无法核对资料")?,
        );
        for line in &db.lines {
            hash.update(&[line.user as u8]);
            for part in [&line.state, &line.body] {
                hash.update(&part.len().to_le_bytes());
                hash.update(part.as_bytes());
            }
        }
        Ok(Some(PinnedText {
            text,
            names,
            taints,
            stamp: hex::encode(hash.finish().as_ref()),
        }))
    }

    pub(crate) fn review_text(
        &mut self,
        materials: Option<PinnedText>,
        retry: bool,
        approval: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<(String, crate::store::taints::TaintSet)>> {
        const CHANGED: &str = "本次发送内容已变化，请重新核对。草稿已保留。";
        let Some(pinned) = materials else {
            return if approval.is_none() {
                Ok(None)
            } else {
                Err(CHANGED.into())
            };
        };
        if self.page != Page::Chat || self.linked() {
            return Err(CHANGED.into());
        }
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        hash.update(pinned.stamp.as_bytes());
        hash.update(&[retry as u8]);
        hash.update(self.input.read(cx).value().as_bytes());
        let stamp = hex::encode(hash.finish().as_ref());
        if let Some(key) = approval {
            return if key == stamp {
                Ok(Some((pinned.text, pinned.taints)))
            } else {
                Err(CHANGED.into())
            };
        }
        let detail = format!(
            "本机模型 · {}\n{}\n\n{}\n\n此次会发送上述资料的正文、对话历史和问题。不会调用工具。下次发送时会再次确认。",
            self.chosen,
            self.endpoint,
            pinned.names.join("\n")
        );
        let ticket = uuid::Uuid::new_v4();
        let when = std::time::Instant::now();
        self.studio.text_review = Some(ticket);
        let answer = w.prompt(
            PromptLevel::Warning,
            "本次继续引用这些资料？",
            Some(&detail),
            &[
                PromptButton::cancel("取消"),
                PromptButton::new("引用并发送"),
            ],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let yes = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                if s.studio.text_review != Some(ticket) {
                    return;
                }
                s.studio.text_review = None;
                if yes && when.elapsed() < Duration::from_secs(90) {
                    s.submit_reviewed(retry, w, cx, Some(&stamp), crate::Delivery::Text);
                } else if yes {
                    s.notice = "本次确认已过期，请重新发送。草稿已保留。".into();
                }
                cx.notify();
            });
        })
        .detach();
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use serde_json::json;

    #[gpui_kit::test]
    fn a_new_template_reviews_its_pins_before_creating_a_thread(cx: &mut TestAppContext) {
        let (main, app) = crate::tests::fixture(cx, true);
        main.update(cx,|_,w,cx| app.update(cx,|s,cx|{
            s.page(crate::Page::Settings,w,cx);
            s.model.update(cx,|e,cx|e.set_value("pinned-test",w,cx));
            s.settings(true,w,cx);
            s.page(crate::Page::Chat,w,cx);
            let db=s.local.as_mut().unwrap();
            let doc=db.host_resources(&json!({"type":"knowledge.import","content":"---\ntitle: 资料 A\n---\nDOC-A","user_gesture":true})).unwrap().response["imported"]["id"].clone();
            let saved=db.pack_request(&json!({"type":"pack.save_user","user_gesture":true,"name":"引用模板","system_prompt_append":"引用出处","knowledge_ids":[doc]}), |_|false).unwrap().response;
            let entry=saved["packs"].as_array().unwrap().last().unwrap();
            db.choose_pack(Some(entry)).unwrap();
            let pinned=s.check_desktop_input().unwrap().unwrap();
            assert!(pinned.text.contains("DOC-A"));
            s.set_input("查阅".into(),w,cx);
            s.submit(false,w,cx);
        })).unwrap();
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("取消");
        cx.run_until_parked();
        cx.update(|cx| {
            let db = app.read(cx).local.as_ref().unwrap();
            assert_eq!(db.selected, 0);
            assert_eq!(db.host_list(&json!({})).unwrap()["threads"], json!([]));
        });
    }
    #[gpui_kit::test]
    fn pinned_text_requires_a_fresh_review_before_the_local_request(cx: &mut TestAppContext) {
        use std::io::Write;
        let (main, app) = crate::tests::fixture(cx, true);
        let (base, server) = crate::inference::tests::serve(|socket, _, body| {
            let call: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(call["model"], "pinned-test");
            assert!(call.get("tools").is_none());
            let messages = call["messages"].as_array().unwrap();
            let text = messages.last().unwrap()["content"].as_str().unwrap();
            assert!(text.contains("PINNED-TEST") && text.ends_with("继续核对"));
            assert!(!text.contains("OTHER-TEST"));
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"ok\"}}}}]}}\n\ndata: [DONE]\n\n").unwrap();
        });
        let (tx, rx) = async_channel::bounded(12);
        let (row,ui_tx)=main.update(cx, |_,w,cx|app.update(cx,|s,cx|{
            s.page(crate::Page::Settings,w,cx);
            s.base.update(cx,|e,cx|e.set_value(base.to_owned(),w,cx));
            s.model.update(cx,|e,cx|e.set_value("pinned-test",w,cx));
            s.settings(true,w,cx);
            s.page(crate::Page::Chat,w,cx);
            let db=s.local.as_mut().unwrap();
            let (r,t)=db.begin_quick("","旧对话").unwrap();
            db.delta(r.ticket,"已有回答");
            db.finish(r.ticket,Ok(())).unwrap();
            db.select(t.row).unwrap();
            let add=|v:&str|db.host_resources(&json!({"type":"knowledge.import","content":format!("---\ntitle: {v}\n---\n{v}"),"user_gesture":true})).unwrap().response["imported"]["id"].clone();
            let doc=add("PINNED-TEST");
            add("OTHER-TEST");
            db.host_update(t.row,&json!({"updates":{"active_knowledge_ids":[doc],"knowledge_selection_mode":"manual"}})).unwrap();
            s.set_input("继续核对".into(),w,cx);
            (t.row,std::mem::replace(&mut s.tx,tx))
        })).unwrap();
        for choice in ["取消", "修改输入", "隐藏主窗", "撤销引用", "引用并发送"]
        {
            main.update(cx, |_, w, cx| {
                app.update(cx, |s, cx| {
                    assert_eq!(s.input.read(cx).value().as_str(), "继续核对");
                    assert!(s.local.as_ref().unwrap().ticket_for(row).is_none());
                    s.submit(false, w, cx);
                })
            })
            .unwrap();
            cx.run_until_parked();
            assert!(cx.has_pending_prompt(), "{choice}");
            let restore = main
                .update(cx, |_, w, cx| {
                    app.update(cx, |s, cx| {
                        match choice {
                            "修改输入" => s.set_input("改变".into(), w, cx),
                            "隐藏主窗" => s.studio.cancel_approvals(),
                            "撤销引用" => {
                                let db = s.local.as_ref().unwrap();
                                let saved =
                                    db.host_row(row).unwrap()["active_knowledge_ids"].clone();
                                db.host_update(
                                    row,
                                    &json!({"updates":{"active_knowledge_ids":[]}}),
                                )
                                .unwrap();
                                return Some(saved);
                            }
                            _ => (),
                        }
                        None
                    })
                })
                .unwrap();
            cx.simulate_prompt_answer(if choice == "取消" {
                "取消"
            } else {
                "引用并发送"
            });
            cx.run_until_parked();
            if choice == "引用并发送" {
                break;
            }
            main.update(cx, |_, w, cx| {
                app.update(cx, |s, cx| {
                    let db = s.local.as_ref().unwrap();
                    assert_eq!(db.lines.len(), 2);
                    if let Some(ids) = restore {
                        db.host_update(row, &json!({"updates":{"active_knowledge_ids":ids}}))
                            .unwrap();
                    }
                    if choice == "修改输入" {
                        s.set_input("继续核对".into(), w, cx);
                    }
                })
            })
            .unwrap();
        }
        main.update(cx, |_, _, cx| {
            let s = app.read(cx);
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.lines.len(), 4, "{}", s.notice);
            assert_eq!(db.lines[2].body, "继续核对");
            assert!(s.input.read(cx).value().is_empty());
        })
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while cx.update(|cx| app.read(cx).busy()) {
            while let Ok(e) = rx.try_recv() {
                ui_tx.try_send(e).unwrap();
            }
            cx.run_until_parked();
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        server.join().unwrap();
        cx.update(|cx| {
            let db = app.read(cx).local.as_ref().unwrap();
            assert_eq!(db.lines.last().unwrap().body, "ok");
        });
    }

    #[gpui_kit::test]
    fn bound_panel_send_never_falls_back_to_a_different_desktop_model(cx: &mut TestAppContext) {
        let (main, app) = crate::tests::fixture(cx, true);
        main.update(cx,|_,w,cx|app.update(cx,|s,cx|{
            let db=s.local.as_mut().unwrap();
            let (request,turn)=db.begin_quick("","已绑定").unwrap();
            db.delta(request.ticket,"记录");
            // Only interrupted or failed replies offer the retry action.
            // Exercise that real path as well as submitting the next draft.
            db.finish(request.ticket,Err("已停止生成".into())).unwrap();
            db.select(turn.row).unwrap();
            let rev=db.host_config(&json!({"type":"config.get"})).response["config_revision"].clone();
            let create=db.host_config(&json!({"type":"model.center.save","id":"model-center-1","config_revision":rev,
                "action":{"kind":"create","name":"A","provider":{"protocol":"openai","base_url":"http://127.0.0.1:8999/v1","model_name":"bound-local"}}}));
            let id=&create.response["model_center"]["profiles"][0]["id"];
            assert!(id.is_string());
            db.host_update(turn.row,&json!({"updates":{"config_override":{"profile_id":id}}})).unwrap();
            s.set_input("保留这份内容".into(),w,cx);
            s.chosen="other".into();
            for retry in [false,true]{
                s.submit(retry,w,cx);
                assert!(s.notice.contains("bound-local"),"retry={retry}: {}",s.notice);
                let db=s.local.as_ref().unwrap();
                assert!(db.ticket_for(turn.row).is_none());
                assert_eq!(db.lines.len(),2);
                assert_eq!(db.lines[1].body,"记录");
                assert!(!db.lines[1].state.is_empty());
                assert_eq!(s.input.read(cx).value().as_str(),"保留这份内容");
            }
            s.local.as_ref().unwrap().host_update(turn.row,&json!({"updates":{"config_override":{},"tool_whitelist":["list_tabs"]}})).unwrap();
            assert!(s.check_desktop_input().unwrap_err().contains("工具"));
            let db=s.local.as_mut().unwrap();
            let pack=db.pack("expert-architect").unwrap();
            db.choose_pack(Some(&pack)).unwrap();
            assert!(db.pack_prefix(turn.row).unwrap().is_some());
            assert!(s.check_desktop_input().unwrap_err().contains("工具"),"a template must not mask a thread tool binding");
            s.local.as_ref().unwrap().host_update(turn.row,&json!({"updates":{"tool_whitelist":null}})).unwrap();
            assert!(s.check_desktop_input().is_ok(),"a plain template remains usable once the panel binding is removed");
        })).unwrap();
    }
}
