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
impl Workspace {
    pub(in crate::ui) fn delivery_inbox(&self, cx: &Context<Self>) -> Option<Div> {
        let jobs = &self.studio.inbox;
        if jobs.is_empty() {
            return None;
        }
        Some(
            box_view(cx)
                .child(heading(
                    "inbox",
                    0x168577,
                    "今天 · 等你核对",
                    "标为已阅后，仍可在任务记录里找到。",
                    cx,
                ))
                .children(jobs.iter().take(4).cloned().map(|job| {
                    let id = job.id as usize;
                    let target = job.clone();
                    h_flex()
                        .gap_2()
                        .child(row_title(format!(
                            "#{}  {} · {}",
                            job.id,
                            if job.kind == Kind::Minutes {
                                "会议纪要"
                            } else {
                                "文字任务"
                            },
                            job.status()
                        )))
                        .child(
                            Button::new(("read-delivery", id))
                                .small()
                                .label("查看")
                                .on_click(
                                    cx.listener(move |s, _, w, cx| s.view_delivery(&target, w, cx)),
                                ),
                        )
                        .child(
                            Button::new(("ack-delivery", id))
                                .small()
                                .ghost()
                                .label("已阅")
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if let Some(db) = &s.local
                                        && let Err(e) = db.acknowledge_delivery(&job)
                                    {
                                        s.notice = e
                                    }
                                    s.reload_jobs(cx)
                                })),
                        )
                })),
        )
    }
    pub(in crate::ui) fn plan_sources(&self, id: u64, cx: &Context<Self>) -> Option<Div> {
        let db = self.local.as_ref()?;
        let m = db.delivery_method(id).ok()??;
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
        card = card.child(div().text_size(px(14.)).child(m.instruction));
        if !m.reviewers.is_empty() {
            card = card.child(muted(
                "保存了对照小组。复制编辑后可重新对照，周期任务只运行单助手。",
                cx,
            ));
        }
        if let Some(scope) = db.delivery_scope(id).ok().flatten() {
            let preview = self
                .delivery_editor
                .preview
                .as_ref()
                .filter(|(plan, _)| *plan == id);
            let opened = preview.is_some();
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
                for (index, m) in items.iter().enumerate() {
                    card = card.child(muted(format!("材料 {} · {}", index + 1, m.text), cx));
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
            .child(heading(
                "sparkles",
                0x6554d7,
                "创建助手",
                "可直接填写工作方法，或从选定的历史和会议归纳。保存后仍需试跑和单独授权。",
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
        for (i, m) in d.materials.iter().enumerate() {
            let origin = m.link.origin.clone();
            let source = origin.clone();
            let reserve = origin.clone();
            let held = d.holdout.as_ref() == Some(&origin);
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
                            .child(row_title(format!("{} · 摘录", origin.label())))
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
                            .when(d.materials.len() > 1, |row| {
                                row.child(
                                    Button::new(("reserve", i))
                                        .small()
                                        .disabled(running)
                                        .label(if held { "取消留样" } else { "仅供试跑" })
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            let e = &mut s.delivery_editor;
                                            e.revise();
                                            e.holdout = (!held).then(|| reserve.clone());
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
                                        e.materials.retain(|m| m.link.origin != origin);
                                        if e.materials.len() < 2
                                            || e.holdout.as_ref() == Some(&origin)
                                        {
                                            e.holdout = None
                                        }
                                        cx.notify()
                                    })),
                            ),
                    )
                    .child(muted(m.text.clone(), cx).line_height(px(20.))),
            );
        }
        if !d.materials.is_empty() {
            let picked = d.inputs();
            let text = picked
                .iter()
                .map(|m| format!("{} · 摘录\n{}", m.link.origin.label(), m.text))
                .collect::<Vec<_>>()
                .join("\n\n");
            if d.holdout.is_some() {
                form = form.child(muted(
                    "只用其他材料归纳。对照、跟进和新助手只使用留样材料。",
                    cx,
                ))
            }
            if picked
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
                        .disabled(running)
                        .on_click(cx.listener(|s, _, w, cx| s.try_assistant(Mode::Learn, w, cx))),
                )
                .child(
                    Button::new("discuss-material")
                        .small()
                        .label("在新对话跟进")
                        .disabled(running)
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
        if let Some((work, report)) = &d.outcome {
            let group = work.mode == Mode::Compare;
            if group {
                form = form.child(muted(report.comparison(), cx));
            }
            for (i, row) in report.rows.iter().enumerate() {
                let mut block = v_flex()
                    .gap_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .pt_3()
                    .child(row_title(row.title.clone()))
                    .child(muted(row.body.clone(), cx));
                if group && (i == 0 || i == 3) {
                    let text = row.body.clone();
                    let inputs = work.materials.clone();
                    let report_taints = work.source_taints.clone();
                    block = block.child(
                        Button::new(("discuss-review", i))
                            .small()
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
                }
                form = form.child(block)
            }
            if group && work.goal == d.instructions.read(cx).value().trim() {
                form = form
                    .child(
                        Button::new("retain-team")
                            .small()
                            .label(if d.current_team(cx) {
                                "已选小组 · 改用单助手"
                            } else {
                                "小组减少了遗漏，保存这组分工"
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.delivery_editor.team_adopted = !s.delivery_editor.team_adopted;
                                cx.notify()
                            })),
                    )
                    .child(muted(
                        "小组仅供手动对照。周期任务不会自动增加调用次数。",
                        cx,
                    ));
            }
        }
        area.child(
            form.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("save-assistant")
                            .primary()
                            .label("保存并查看任务")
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
                                cx.notify()
                            })),
                    ),
            ),
        )
    }

    fn reviewers(&self, db: &Store, cx: &Context<Self>) -> Div {
        let d = &self.delivery_editor;
        let mut card = v_flex().gap_2().child(muted(
            "选择两位文字专家，第一位梳理事实，第二位独立核对。加上单人和汇总，共 4 次调用。",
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
                        d.outcome = None;
                        d.team_adopted = false;
                        if d.team.contains(&tag) {
                            d.team.retain(|t| t != &tag)
                        } else if d.team.len() < 2 {
                            d.team.push(tag.clone())
                        }
                        cx.notify()
                    })),
            );
        }
        card = card.child(row);
        for tag in &d.team {
            if let Ok(role) = db.reviewed_expert(tag) {
                card = card.child(muted(
                    format!(
                        "{} · {}",
                        role["name"].as_str().unwrap_or("文字专家"),
                        role["instructions"].as_str().unwrap_or_default()
                    ),
                    cx,
                ));
            } else {
                card = card.child(
                    Button::new("clear-invalid-team")
                        .label("专家不可用，重新选择")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.delivery_editor.team.clear();
                            s.delivery_editor.revise();
                            cx.notify()
                        })),
                );
                break;
            }
        }
        card.child(
            Button::new("run-team")
                .small()
                .label("开始对照试跑")
                .disabled(d.team.len() != 2 || d.stop.is_some())
                .on_click(cx.listener(|s, _, w, cx| s.try_assistant(Mode::Compare, w, cx))),
        )
    }
}
