use super::*;
use crate::ui::studio::{box_view, heading};

fn row_title(title: String) -> Div {
    div()
        .min_w_0()
        .flex_1()
        .truncate()
        .font_weight(FontWeight::MEDIUM)
        .child(title)
}

// Present the same prompt and documents used by packs::prefix, before their
// serialization for the model. Keep authored line breaks and literal text.
pub(super) fn expert_review_sections(pack: &Value) -> Vec<(String, String)> {
    let mut sections = Vec::new();
    if let Some(prompt) = pack["system_prompt_append"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        sections.push(("专家指令".to_owned(), prompt.to_owned()));
    }
    for doc in pack["materials"].as_array().into_iter().flatten() {
        let kind = if doc["kind"] == "knowledge" {
            "参考资料"
        } else {
            "交付模板"
        };
        let title = doc["title"].as_str().unwrap_or("未命名");
        if let Some(text) = doc["body"].as_str() {
            sections.push((format!("{kind} · {title}"), text.to_owned()));
        }
    }
    sections
}

impl crate::store::delivery::PendingDelivery {
    fn details(&self) -> String {
        format!(
            "{} · {} · {} · #{}",
            self.job.date,
            self.source,
            self.job.status(),
            self.job.id
        )
    }
    fn label(&self) -> String {
        format!("{} · {}", self.title, self.details())
    }
}

impl Workspace {
    pub(in crate::ui) fn assistant_material_title(&self, source: &Origin) -> String {
        let Origin::Conversation(id) = source else {
            return source.label();
        };
        let title = self
            .rows
            .iter()
            .find(|r| r.public_id == *id)
            .map(|r| r.title.clone())
            .or_else(|| {
                self.local
                    .as_ref()?
                    .with_nonblocking_busy_timeout_ref(|db| {
                        db.draft_title(db.host_id(id, false).ok()?).ok()
                    })
            });
        let title = title.map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "));
        match title.filter(|t| !t.is_empty()) {
            Some(title) if title.chars().count() > 32 => {
                format!(
                    "「{}…」 · {}",
                    title.chars().take(32).collect::<String>(),
                    source.label()
                )
            }
            Some(title) => format!("「{title}」 · {}", source.label()),
            None => source.label(),
        }
    }

    #[cfg(test)]
    pub(in crate::ui) fn delivery_label(&self, job: &Job) -> String {
        self.studio
            .inbox
            .entries
            .iter()
            .find(|e| &e.job == job)
            .map(|e| e.label())
            .unwrap_or_default()
    }

    fn show_inbox_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        match db.delivery_page(page) {
            Ok(next) => self.studio.inbox = next,
            Err(e) => self.notice = e,
        }
        cx.notify()
    }
    pub(in crate::ui) fn mark_delivery_read(&mut self, job: &Job, cx: &mut Context<Self>) {
        if let Some(db) = &self.local
            && let Err(e) = db.acknowledge_delivery(job)
        {
            self.notice = e
        }
        self.reload_jobs(cx)
    }
    pub(in crate::ui) fn delivery_inbox(&self, cx: &Context<Self>) -> Option<Div> {
        let inbox = &self.studio.inbox;
        if inbox.is_empty() {
            return None;
        }
        let page = inbox.page;
        let pages = inbox.pages();
        let go = |id: &'static str, label: &'static str, to: usize| {
            Button::new(id)
                .small()
                .ghost()
                .label(label)
                .disabled(page == to)
                .on_click(cx.listener(move |s, _, _, cx| s.show_inbox_page(to, cx)))
        };
        Some(
            box_view(cx)
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .justify_between()
                        .child(heading(
                            "inbox",
                            0x168577,
                            format!("待核对（{}）", inbox.total),
                            "按时间从新到旧。已阅后仍可从记录查看。",
                            cx,
                        ))
                        .when(pages > 1, |v| {
                            v.child(
                                h_flex()
                                    .gap_1()
                                    .flex_wrap()
                                    .child(go("inbox-first", "最新", 0))
                                    .child(go("inbox-prev", "上一页", page.saturating_sub(1)))
                                    .child(muted(format!("第 {} / {pages} 页", page + 1), cx))
                                    .child(go("inbox-next", "下一页", (page + 1).min(pages - 1)))
                                    .child(go("inbox-last", "最早", pages - 1)),
                            )
                        }),
                )
                .children(inbox.entries.iter().map(|e| {
                    let job = e.job.clone();
                    let id = job.id as usize;
                    let target = job.clone();
                    let label = e.label();
                    h_flex()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(row_title(e.title.clone()))
                                .child(muted(e.details(), cx)),
                        )
                        .child(
                            Button::new(("read-delivery", id))
                                .small()
                                .label("查看")
                                .accessibility_label(format!("查看 {label}"))
                                .on_click(
                                    cx.listener(move |s, _, w, cx| s.view_delivery(&target, w, cx)),
                                ),
                        )
                        .child(
                            Button::new(("ack-delivery", id))
                                .small()
                                .ghost()
                                .label("已阅")
                                .accessibility_label(format!("标为已阅 {label}"))
                                .on_click(
                                    cx.listener(move |s, _, _, cx| s.mark_delivery_read(&job, cx)),
                                ),
                        )
                })),
        )
    }
    pub(in crate::ui) fn plan_sources(&self, id: u64, cx: &Context<Self>) -> Option<Div> {
        let db = self.local.as_ref()?;
        let m = db.delivery_method(id).ok()??;
        let needs_review = db.input_review_needed(id, &m).unwrap_or(true);
        let busy = self.studio.runtime.busy(store::jobs::Service::Goals);
        let mut card = v_flex()
            .gap_2()
            .p_3()
            .rounded(px(12.))
            .bg(cx.theme().muted)
            .child(
                h_flex()
                    .gap_2()
                    .child(row_title(format!("助手 · {}", m.name)))
                    .child(
                        Button::new("edit-assistant")
                            .small()
                            .ghost()
                            .label("复制编辑")
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.reuse_assistant(id, true, w, cx)),
                            ),
                    )
                    .child(
                        Button::new("view-assistant")
                            .small()
                            .when(self.delivery_editor.focused != Some(id), |b| b.primary())
                            .label(if self.delivery_editor.focused == Some(id) {
                                "更换材料"
                            } else {
                                "查看助手"
                            })
                            .disabled(busy)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.delivery_editor.focused == Some(id) {
                                    s.reuse_assistant(id, false, w, cx)
                                } else {
                                    s.open_plan(id, w, cx)
                                }
                            })),
                    ),
            );
        let shown_scope = (!m.links.is_empty())
            .then(|| m.scope_with(|origin| self.assistant_material_title(origin)));
        card = card.child(div().text_size(px(14.)).child(m.instruction));
        if db.has_comparison(id).unwrap_or(false) {
            card = card.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("open-comparison")
                            .small()
                            .label("查看上次对照")
                            .disabled(self.delivery_editor.stop.is_some())
                            .on_click(cx.listener(move |s, _, w, cx| s.open_comparison(id, w, cx))),
                    )
                    .child(muted(
                        "打开副本可继续未完成的步骤，预约不使用对照记录。",
                        cx,
                    )),
            );
        }
        if !m.reviewers.is_empty() {
            card = card.child(muted(
                "保存了对照小组。复制编辑后可重新对照，周期任务只运行单助手。",
                cx,
            ));
        }
        if let Some(scope) = shown_scope {
            let preview = self
                .delivery_editor
                .preview
                .as_ref()
                .filter(|(plan, _)| *plan == id);
            let opened = preview.is_some();
            if needs_review {
                card = card.child(muted(
                    "旧版可能将试跑材料存成运行材料。请核对发送内容，或更换材料后另存。",
                    cx,
                ));
            }
            card = card.child(muted(scope, cx)).child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        Button::new("preview-sources")
                            .small()
                            .label(if opened {
                                "收起摘录"
                            } else {
                                "核对发送内容"
                            })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.delivery_editor.preview = None;
                                if !opened && let Some(db) = &s.local {
                                    match db
                                        .delivery_method(id)
                                        .and_then(|m| db.resolve_method(&m.ok_or(STALE)?))
                                    {
                                        Ok(items) => s.delivery_editor.preview = Some((id, items)),
                                        Err(e) => s.notice = e,
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .children(m.links.into_iter().enumerate().map(|(index, l)| {
                        Button::new(("view-delivery-origin", index))
                            .small()
                            .label(format!("{} · {}", index + 1, l.origin.label()))
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.open_material(&l.origin, w, cx)),
                            )
                    })),
            );
            if let Some((_, items)) = preview {
                if db.check_materials(items).is_err() {
                    return Some(card.child(muted(
                        "原件已变化或移除，旧摘录已隐藏。请收起后重新核对。",
                        cx,
                    )));
                }
                for (index, m) in items.iter().enumerate() {
                    card = card.child(muted(format!("材料 {} · {}", index + 1, m.text), cx));
                }
                if needs_review {
                    let shown = items.clone();
                    card = card.child(
                        Button::new("confirm-delivery-inputs")
                            .small()
                            .label("确认将这份材料用于以后运行")
                            .disabled(busy)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                let Some(db) = s.local.as_ref() else { return };
                                if s.delivery_editor
                                    .preview
                                    .as_ref()
                                    .is_none_or(|(plan, items)| *plan != id || items != &shown)
                                {
                                    return;
                                }
                                match db.confirm_delivery_inputs(id, &shown) {
                                    Ok(()) => {
                                        s.notice = "已确认材料用途。没有发送内容或新增预约。".into()
                                    }
                                    Err(e) => {
                                        s.delivery_editor.preview = None;
                                        s.notice = e;
                                    }
                                }
                                cx.notify();
                            })),
                    );
                }
            }
        }
        Some(card)
    }

    pub(in crate::ui) fn assistants_view(&self, area: Div, cx: &Context<Self>) -> Div {
        let Some(db) = &self.local else { return area };
        let d = &self.delivery_editor;
        let running = d.stop.is_some();
        let mut area = area;
        let mut results_first = false;
        // A changed source can invalidate just one finding. Never present a
        // cached blind result, deleted quote or adoption action in its place.
        if let Some(summary) = d
            .history
            .as_ref()
            .and_then(|h| h.summary(db, d.outcome.is_none(), d.history_expanded))
        {
            area = area.child(
                box_view(cx).child(muted(summary, cx)).child(
                    Button::new("delivery-impact")
                        .small()
                        .label(if d.history_expanded {
                            "收起原件依据"
                        } else {
                            "查看原句、冲突和未变项"
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.delivery_editor.history_expanded =
                                !s.delivery_editor.history_expanded;
                            cx.notify()
                        })),
                ),
            );
            results_first = d.partial.is_none();
            if d.team_adopted {
                area = area.child(
                    Button::new("drop-stale-team")
                        .small()
                        .label("取消沿用分工")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.delivery_editor.team_adopted = false;
                            s.delivery_checkpoint(cx);
                            cx.notify();
                        })),
                );
            }
        }
        if !running
            && !results_first
            && d.partial.is_none()
            && let Some((work, report)) = &d.outcome
            && let Some(review) = report.blind
        {
            if !review.full() {
                return area.child(self.blind_results(work, report, review, cx));
            }
            // Both "skip" and "open" should lead straight to this report.
            area = area.child(self.delivery_results(box_view(cx), db, cx));
            results_first = true;
        }
        match db.methods() {
            Ok(saved) if !saved.is_empty() => {
                area = area.child(
                    box_view(cx)
                        .child(heading(
                            "layers",
                            0x168577,
                            "已保存的助手",
                            "打开可核对结果和安排下次运行。换材料会保留原任务。",
                            cx,
                        ))
                        .children(saved.into_iter().map(|(id, name)| {
                            h_flex()
                                .gap_2()
                                .child(row_title(format!("{name} · #{id}")))
                                .child(
                                    Button::new(("reuse-assistant", id as usize))
                                        .small()
                                        .ghost()
                                        .label("换材料")
                                        .disabled(running)
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.reuse_assistant(id, false, w, cx)
                                        })),
                                )
                                .child(
                                    Button::new(("open-assistant", id as usize))
                                        .small()
                                        .label("打开任务")
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.page(Page::Tasks, w, cx);
                                            s.open_plan(id, w, cx)
                                        })),
                                )
                        })),
                );
            }
            Err(e) => area = area.child(muted(e, cx)),
            _ => {}
        }
        let mut form = box_view(cx)
            .when_some(d.restored.as_ref(), |form, note| {
                form.child(muted(note.clone(), cx))
            })
            .when_some(d.write_error.as_ref(), |form, note| {
                form.child(muted(note.clone(), cx))
            })
            .when(!d.drafts.is_empty(), |form| {
                form.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(muted("原草稿已保留，保存副本后自动恢复。", cx))
                        .child(
                            Button::new("restore-assistant-draft")
                                .small()
                                .disabled(running)
                                .label("放弃副本，返回原稿")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.delivery_editor.restore_draft();
                                    s.notice = "已返回原草稿。".into();
                                    s.delivery_checkpoint(cx);
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(heading(
                "sparkles",
                0x6554d7,
                "创建助手",
                "草稿和对照结果保存在本机。保存助手后仍需试跑和单独授权。",
                cx,
            ))
            .child(Input::new(&d.name).disabled(running))
            .child(
                Textarea::new(&d.instructions)
                    .disabled(running)
                    .aria_label("工作方法"),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("assistant-choose")
                            .small()
                            .label(if d.expanded {
                                "收起历史"
                            } else {
                                "选择对话"
                            })
                            .disabled(running)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.delivery_editor.expanded = !s.delivery_editor.expanded;
                                cx.notify()
                            })),
                    )
                    .child(
                        Button::new("assistant-meeting")
                            .small()
                            .label("选择会议文档")
                            .disabled(running)
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Meetings, w, cx))),
                    )
                    .child(muted(
                        format!("已选 {} / {MAX_SOURCES}", d.materials.len()),
                        cx,
                    )),
            );
        if d.expanded {
            form = form.child(muted(
                "使用侧栏搜索筛选对话。只会加入你点选的摘要或摘录。",
                cx,
            ));
            if self.archived || self.rows.is_empty() {
                form = form.child(muted("当前没有匹配的普通对话。", cx))
            }
            for row in self.rows.iter().filter(|_| !self.archived).take(8) {
                let origin = Origin::Conversation(row.public_id.clone());
                let included = d.materials.iter().any(|s| s.link.origin == origin);
                form = form.child(
                    h_flex()
                        .gap_2()
                        .child(row_title(format!("{} · {}", row.title, origin.label())))
                        .child(
                            Button::new(("material-thread", row.id as usize))
                                .small()
                                .label(if included { "更新摘录" } else { "加入" })
                                .disabled(running)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.add_material(origin.clone(), w, cx)
                                })),
                        ),
                );
            }
        }
        let mut future_names = Vec::new();
        for (i, m) in d.materials.iter().enumerate() {
            let origin = m.link.origin.clone();
            let current = db.material_for_link(&m.link).as_ref() == Ok(m);
            let source = origin.clone();
            let reserve = origin.clone();
            let future = origin.clone();
            let held = d.trial_only.contains(&origin);
            let selected = d.future.contains(&origin);
            let title = self.assistant_material_title(&origin);
            if !held && selected {
                future_names.push(title.clone());
            }
            form = form.child(
                v_flex()
                    .gap_2()
                    .bg(cx.theme().muted)
                    .p_3()
                    .rounded(px(12.))
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .child(row_title(format!("{title} · 摘录")))
                            .child(
                                Button::new(("origin", i))
                                    .small()
                                    .ghost()
                                    .label("查看原文")
                                    .disabled(running)
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.open_material(&source, w, cx)
                                    })),
                            )
                            .child(
                                Button::new(("reserve", i))
                                    .small()
                                    .disabled(running)
                                    .label(if held {
                                        "取消仅供试跑"
                                    } else if d.learned_from(&origin) {
                                        "还原归纳前的方法并设为仅供试跑"
                                    } else {
                                        "仅供试跑"
                                    })
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.delivery_editor.toggle_trial_only(&reserve, w, cx);
                                        s.delivery_checkpoint(cx);
                                        cx.notify();
                                    })),
                            )
                            .when(!held, |row| {
                                row.child(
                                    Button::new(("future-input", i))
                                        .small()
                                        .when(selected, |b| b.primary())
                                        .disabled(running)
                                        .label(if selected {
                                            "已选为运行材料 · 取消"
                                        } else {
                                            "以后运行使用"
                                        })
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            let e = &mut s.delivery_editor;
                                            e.rolling = false;
                                            if selected {
                                                e.future.retain(|o| o != &future);
                                            } else {
                                                e.future.push(future.clone());
                                            }
                                            s.delivery_checkpoint(cx);
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new(("remove-material", i))
                                    .small()
                                    .ghost()
                                    .label("移除")
                                    .disabled(running)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        let e = &mut s.delivery_editor;
                                        e.revise();
                                        if let Some(h) = &mut e.history {
                                            h.remove(&origin);
                                        }
                                        e.materials.retain(|m| m.link.origin != origin);
                                        e.future.retain(|o| o != &origin);
                                        e.trial_only.retain(|o| o != &origin);
                                        s.delivery_checkpoint(cx);
                                        cx.notify()
                                    })),
                            ),
                    )
                    .child(
                        muted(
                            if current {
                                m.text.clone()
                            } else {
                                "原件有变或已移除。请重新选择，旧摘录已隐藏。".to_owned()
                            },
                            cx,
                        )
                        .line_height(px(20.)),
                    ),
            );
        }
        if !d.materials.is_empty() {
            let picked = d.training();
            let future = d.future_inputs();
            let text = picked
                .iter()
                .map(|m| format!("{} · 摘录\n{}", m.link.origin.label(), m.text))
                .collect::<Vec<_>>()
                .join("\n\n");
            if !d.trial_only.is_empty() {
                form = form.child(muted(
                    "对照只用标为「仅供试跑」的摘录。归纳和跟进只用其他摘录。",
                    cx,
                ))
            }
            let usage = if future.is_empty() {
                "只保存工作方法，以后运行不读取这些摘录。".to_owned()
            } else {
                let versions = if d.rolling {
                    "对话跟随更新，会议文档固定"
                } else {
                    "版本固定，内容变化后暂停"
                };
                format!("以后运行只读取 {}。{versions}。", future_names.join("、"))
            };
            form = form.child(muted(usage, cx));
            if future
                .iter()
                .any(|m| matches!(m.link.origin, Origin::Conversation(_)))
            {
                form = form.child(
                    Button::new("delivery-rolling")
                        .small()
                        .disabled(running)
                        .label(if d.rolling {
                            "将读取所选对话的新摘录 · 改为固定"
                        } else {
                            "仅用当前版本 · 允许跟随对话更新"
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.delivery_editor.rolling = !s.delivery_editor.rolling;
                            s.delivery_checkpoint(cx);
                            cx.notify()
                        })),
                );
            }
            let actions = h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("learn-assistant")
                        .small()
                        .label("归纳方法")
                        .disabled(running || picked.is_empty())
                        .on_click(cx.listener(|s, _, w, cx| s.try_assistant(Mode::Learn, w, cx))),
                )
                .child(
                    Button::new("discuss-material")
                        .small()
                        .label("在新对话跟进")
                        .disabled(running || picked.is_empty())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.discuss_material(text.clone(), &picked, w, cx)
                        })),
                )
                .child(
                    Button::new("team-open")
                        .small()
                        .ghost()
                        .disabled(running)
                        .label(if d.team_open {
                            "收起小组"
                        } else {
                            "对比小组"
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.delivery_editor.team_open = !s.delivery_editor.team_open;
                            s.delivery_editor.reviewer_detail = None;
                            cx.notify()
                        })),
                );
            form = form.child(actions);
            if d.team_open {
                form = form.child(self.reviewers(db, cx))
            }
        }
        if running {
            form = form.child(
                h_flex().gap_2().child(muted(d.progress.clone(), cx)).child(
                    Button::new("assistant-stop")
                        .small()
                        .danger()
                        .label("停止")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.delivery_editor.cancel();
                            s.notice = "已停止，不会继续发起请求。".into();
                            cx.notify();
                        })),
                ),
            );
        }
        if !results_first {
            form = self.delivery_results(form, db, cx);
        }
        area.child(
            form.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("save-assistant")
                            .primary()
                            .label(if d.comparison_copy {
                                "另存为新助手"
                            } else {
                                "保存并查看任务"
                            })
                            .disabled(running)
                            .on_click(cx.listener(|s, _, w, cx| s.save_assistant(w, cx))),
                    )
                    .child(
                        Button::new("clear-assistant")
                            .ghost()
                            .label("清空草稿")
                            .disabled(running)
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.delivery_editor.reset(w, cx);
                                s.notice.clear();
                                s.delivery_checkpoint(cx);
                                cx.notify()
                            })),
                    ),
            ),
        )
    }

    fn delivery_results(&self, mut form: Div, db: &Store, cx: &Context<Self>) -> Div {
        let d = &self.delivery_editor;
        let running = d.stop.is_some();
        // Do not disclose the baseline while the other reports are arriving.
        // A stopped or failed comparison still exposes all recoverable steps.
        let partial = d
            .partial
            .as_ref()
            .filter(|_| !running)
            .map(|(work, report, _)| (work, report, false));
        let last = d
            .outcome
            .as_ref()
            .map(|(work, report)| (work, report, true));
        for (work, report, complete) in partial.into_iter().chain(last) {
            let group = work.mode == Mode::Compare;
            if db.check_materials(&work.materials).is_err() {
                if !complete || d.history.is_none() {
                    form = form.child(muted("原件有变，旧步骤不能继续。请重新选择材料。", cx));
                }
                continue;
            }
            if report.archived {
                form = form.child(muted("旧对照仅供查阅，不能继续或沿用。请重新对照。", cx));
            } else if !complete {
                let count = report.rows.len();
                form = form.child(muted(
                    format!(
                        "本次对照已有 {count} 份结果通过引文检查，尚未完成汇总。结论仍需核对。"
                    ),
                    cx,
                ));
                if !running {
                    let remaining = work.mode.calls().saturating_sub(count);
                    let resume = if remaining == 1 {
                        "只补做汇总"
                    } else {
                        "继续剩余步骤"
                    };
                    form = form.child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("continue-team")
                                    .small()
                                    .primary()
                                    .label(format!("{resume} · {remaining} 次请求"))
                                    .on_click(cx.listener(|s, _, w, cx| {
                                        s.run_assistant(Mode::Compare, true, w, cx)
                                    })),
                            )
                            .when(d.team_open, |row| {
                                row.child(
                                    Button::new("run-team")
                                        .small()
                                        .label(format!(
                                            "重新完整对照 · {} 次请求",
                                            work.mode.calls()
                                        ))
                                        .disabled(
                                            d.team.len() != 2
                                                || d.team
                                                    .iter()
                                                    .any(|tag| db.reviewed_expert(tag).is_err()),
                                        )
                                        .on_click(cx.listener(|s, _, w, cx| {
                                            s.try_assistant(Mode::Compare, w, cx)
                                        })),
                                )
                            }),
                    );
                }
            } else if d.partial.is_some() || running {
                form = form.child(muted("上次完整结果", cx));
            }
            if group && complete {
                if let Some(review) = report.blind.filter(|review| review.full()) {
                    form = form.child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(review.summary()),
                    );
                }
                form = form.child(muted(report.comparison(), cx));
            }
            for (i, row) in report.rows.iter().enumerate() {
                // The two deliverables stay adjacent by default. Partial and
                // historical results keep every completed stage visible.
                if complete && group && !report.archived && matches!(i, 1 | 2) {
                    if i == 1 {
                        form = form.child(
                            Button::new("review-expert-steps")
                                .small()
                                .label(if d.show_experts {
                                    "收起两份独立意见"
                                } else {
                                    "展开两份独立意见"
                                })
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.delivery_editor.show_experts =
                                        !s.delivery_editor.show_experts;
                                    cx.notify();
                                })),
                        );
                    }
                    if !d.show_experts {
                        continue;
                    }
                }
                let mut block = v_flex()
                    .gap_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .pt_3()
                    .child(row_title(row.title.clone()));
                if group && !report.archived && (i == 0 || i == 3) {
                    let slot = if complete && d.partial.is_some() {
                        i + 4
                    } else {
                        i
                    };
                    block = block.child(self.inspect_answers(work, row, slot, !running, cx));
                    let text = row.body.clone();
                    let inputs = work.materials.clone();
                    let report_taints = work.source_taints.clone();
                    block = block.child(
                        Button::new((
                            "discuss-review",
                            if complete && d.partial.is_some() {
                                i + 4
                            } else {
                                i
                            },
                        ))
                        .small()
                        .disabled(running)
                        .label("带入对话核对")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.discuss_material_with_taints(
                                text.clone(),
                                &inputs,
                                Some(report_taints.clone()),
                                w,
                                cx,
                            )
                        })),
                    );
                } else {
                    block = block.child(muted(row.body.clone(), cx));
                }
                form = form.child(block)
            }
            if group
                && complete
                && !report.archived
                && work.goal == d.instructions.read(cx).value().trim()
            {
                form = form
                    .child(
                        Button::new("retain-team")
                            .small()
                            .disabled(running)
                            .label(if d.current_team(cx) {
                                "已选沿用这组分工 · 取消"
                            } else {
                                "下次对照沿用这组分工"
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.delivery_editor.team_adopted = !s.delivery_editor.team_adopted;
                                s.delivery_checkpoint(cx);
                                cx.notify()
                            })),
                    )
                    .child(muted(
                        "保存助手后生效，仅供手动对照。周期任务仍用单助手。",
                        cx,
                    ));
            }
        }
        form
    }

    fn reviewers(&self, db: &Store, cx: &Context<Self>) -> Div {
        let d = &self.delivery_editor;
        let mut card = v_flex().gap_2().child(muted(
            "按顺序选两位专家独立分析材料。单人试跑、两份独立意见和汇总共调用模型 4 次。",
            cx,
        ));
        let mut row = h_flex().gap_1().flex_wrap();
        let Ok(packs) = db.packs() else {
            return card.child(muted("无法读取专家列表。", cx));
        };
        let matched = db
            .propose_experts(&d.instructions.read(cx).value(), &[])
            .unwrap_or_default();
        for (i, p) in packs
            .iter()
            .enumerate()
            .filter(|(_, p)| p["kind"] == "expert")
        {
            let Some(id) = p["id"].as_str() else { continue };
            let Ok(role) = db.reviewed_expert(id) else {
                continue;
            };
            let name = role["name"].as_str().unwrap_or(id);
            let index = d.team.iter().position(|e| e == id);
            let suggested = matched["experts"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v["pack_id"] == id));
            let label = match index {
                Some(n) => format!("{} · {name}", n + 1),
                None if suggested => format!("{name} · 匹配"),
                _ => name.to_owned(),
            };
            let tag = id.to_owned();
            row = row.child(
                Button::new(("choose-team", i))
                    .small()
                    .label(label)
                    .when(index.is_some(), |b| b.primary())
                    .disabled(d.stop.is_some() || index.is_none() && d.team.len() >= 2)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let d = &mut s.delivery_editor;
                        d.reviewer_detail = None;
                        d.outcome = None;
                        d.partial = None;
                        d.team_adopted = false;
                        if d.team.contains(&tag) {
                            d.team.retain(|t| t != &tag)
                        } else if d.team.len() < 2 {
                            d.team.push(tag.clone())
                        }
                        s.delivery_checkpoint(cx);
                        cx.notify()
                    })),
            );
        }
        card = card.child(row);
        let mut detail = None;
        let mut valid = true;
        for (i, tag) in d.team.iter().enumerate() {
            if let Ok(role) = db.reviewed_expert(tag) {
                let name = role["name"].as_str().unwrap_or("文字专家");
                let duty = if i == 0 {
                    "梳理事实、责任人和信息缺口"
                } else {
                    "独立核对边界、矛盾和遗漏"
                };
                let expanded = d.reviewer_detail == Some(i);
                card = card.child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.))
                                .child(format!("{} · {name}　{duty}", i + 1)),
                        )
                        .child(
                            Button::new(("reviewer-detail", i))
                                .small()
                                .ghost()
                                .label(if expanded {
                                    "收起详情"
                                } else {
                                    "查看指令和模板"
                                })
                                .accessibility_label(format!("{name}的指令和模板"))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.delivery_editor.reviewer_detail = (!expanded).then_some(i);
                                    cx.notify()
                                })),
                        ),
                );
                if expanded {
                    detail = Some((i, tag, name.to_owned()));
                }
            } else {
                valid = false;
                card = card.child(
                    Button::new("clear-invalid-team")
                        .label("专家不可用，重新选择")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.delivery_editor.team.clear();
                            s.delivery_editor.reviewer_detail = None;
                            s.delivery_editor.revise();
                            s.delivery_checkpoint(cx);
                            cx.notify()
                        })),
                );
                break;
            }
        }
        if d.partial.as_ref().is_none_or(|(_, r, _)| r.archived) {
            card = card.child(
                Button::new("run-team")
                    .small()
                    .primary()
                    .label("开始对照试跑")
                    .disabled(!valid || d.team.len() != 2 || d.stop.is_some())
                    .on_click(cx.listener(|s, _, w, cx| s.try_assistant(Mode::Compare, w, cx))),
            );
        }
        if let Some((i, tag, name)) = detail {
            let Ok(pack) = db.pack(tag) else {
                return card.child(muted("无法读取专家指令，请重新选择。", cx));
            };
            let mut body = v_flex()
                .gap_2()
                .p_3()
                .rounded(px(10.))
                .bg(cx.theme().muted)
                .child(div().font_weight(FontWeight::MEDIUM).child(name))
                .child(muted(
                    "本轮只做文字分析。模板仅供参考，不授予工具或文件访问权限。",
                    cx,
                ));
            for (heading, text) in expert_review_sections(&pack) {
                body = body
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(heading),
                    )
                    .child(div().text_size(px(13.)).line_height(px(20.)).child(text));
            }
            card = card.child(
                div()
                    .id(("reviewer-content", i))
                    .test_support()
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .child(body),
            );
        }
        card
    }
}
