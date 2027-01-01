use super::*;
use crate::ui::studio::{box_view, heading};

const OUTLINES: [(&str, &str); 4] = [
    ("默认", ""),
    ("项目周会", "## 进展\n## 风险与阻塞\n## 下一步与负责人"),
    (
        "决策评审",
        "## 讨论要点\n## 已定决议\n## 待验证问题\n## 行动项",
    ),
    ("客户沟通", "## 客户需求\n## 已确认范围\n## 后续跟进"),
];

impl Workspace {
    pub(crate) fn minutes_button(&self, narrow: bool, cx: &Context<Self>) -> Button {
        let state = &self.studio.minutes_setup;
        let label = if narrow {
            "纪要设置"
        } else if state.prepared.is_some() {
            "纪要模板与资料 · 待带入"
        } else {
            "纪要模板与资料"
        };
        Button::new("minutes-prepare")
            .small()
            .ghost()
            .when(!narrow, |b| b.icon(icon("file-text")))
            .label(label)
            .tooltip("编辑通用模板，选择会议技能和知识库资料")
            .disabled(state.editing() || !self.can_change_minutes())
            .on_click(cx.listener(|s, _, w, cx| s.edit_minutes(None, w, cx)))
    }
    pub(crate) fn minutes_card(&self, cx: &Context<Self>) -> Option<Div> {
        let state = &self.studio.minutes_setup;
        let title = if state.custom {
            "自定义模板"
        } else {
            "默认模板"
        };
        let hint = if let Some(p) = &state.prepared {
            format!(
                "{title} · 会前资料临时保留到退出。在目标转写的「纪要设置」中预览并带入。共 {} 份附件，{} 字笔记。",
                p.selected.len(),
                p.reference.chars().count()
            )
        } else {
            format!("{title} · 可为每份转写单独选择知识库、技能与参考笔记。")
        };
        // A background import can move an older transcript off the visible page.
        // Keep its unsaved editor reachable until the user saves or cancels.
        let fallback = state
            .editor
            .as_ref()
            .and_then(|e| e.id)
            .filter(|id| !self.studio.meetings.iter().any(|j| j.id == *id));
        let editor = self.minutes_editor(fallback, cx)?;
        Some(
            box_view(cx)
                .child(heading("file-text", 0x6654c9, "纪要模板与资料", hint, cx))
                .child(editor),
        )
    }
    pub(crate) fn minutes_editor(&self, id: Option<u64>, cx: &Context<Self>) -> Option<Div> {
        let state = &self.studio.minutes_setup;
        let e = state.editor.as_ref().filter(|e| e.id == id)?;
        let blocked = e.loading.is_some() || !self.can_change_minutes();
        let tabs = h_flex().gap_1().flex_wrap().children(
            [Tab::Template, Tab::Reference, Tab::Knowledge, Tab::Skill]
                .into_iter()
                .enumerate()
                .map(|(i, tab)| {
                    let n = e
                        .selected
                        .iter()
                        .filter(|v| v["kind"] == tab.kind())
                        .count();
                    let label = if n == 0 {
                        tab.label().to_owned()
                    } else {
                        format!("{} · {n}", tab.label())
                    };
                    Button::new(("minutes-tab", i))
                        .small()
                        .label(label)
                        .disabled(blocked)
                        .when_else(e.tab == tab, |v| v.primary(), |v| v.ghost())
                        .on_click(cx.listener(move |s, _, w, cx| s.minutes_tab(tab, w, cx)))
                }),
        );
        let panel =
            match e.tab {
                Tab::Template => v_flex()
                    .gap_2()
                    .child(h_flex().gap_1().flex_wrap().children(
                        OUTLINES.into_iter().enumerate().map(|(i, (label, text))| {
                            Button::new(("minutes-outline", i))
                                .small()
                                .label(label)
                                .disabled(blocked)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if let Some(e) = &mut s.studio.minutes_setup.editor {
                                        e.template.update(cx, |v, cx| v.set_value(text, w, cx));
                                        e.error.clear();
                                        cx.notify();
                                    }
                                }))
                        }),
                    ))
                    .child(
                        Textarea::new(&e.template)
                            .aria_label("自定义纪要模板")
                            .disabled(blocked),
                    )
                    .child(muted(
                        "用 Markdown 标题设定章节和顺序。只整理有转写原文支持的要点。",
                        cx,
                    )),
                Tab::Reference => v_flex()
                    .gap_2()
                    .child(
                        Textarea::new(&e.reference)
                            .aria_label(if id.is_some() {
                                "本场参考笔记"
                            } else {
                                "临时会前笔记"
                            })
                            .disabled(blocked),
                    )
                    .child(muted(
                        "笔记可帮助核对人名和术语。会议事实仍以逐字稿为准。",
                        cx,
                    )),
                Tab::Skill | Tab::Knowledge => self.minutes_material_picker(e, blocked, cx),
            };
        let detail = match id {
            None => {
                "模板保存在本机。会前笔记和附件仅临时保留，退出即清空。两项分别保存。".to_string()
            }
            Some(id) => {
                format!("只用于转写 #{id}。保存后在本机保留模板和资料副本，生成前会再次确认。")
            }
        };
        let mut body = v_flex().gap_3().child(muted(detail, cx));
        if id.is_some()
            && let Some(p) = &state.prepared
            && !e.applied
        {
            let mut lines = vec![format!(
                "待带入 · {} 字笔记 · {} 份附件（退出即清空）",
                p.reference.chars().count(),
                p.selected.len()
            )];
            if !p.reference.is_empty() {
                lines.push(p.reference.clone());
            }
            for item in &p.selected {
                lines.push(format!(
                    "{} · {}",
                    item["name"].as_str().unwrap_or_default(),
                    item["text"].as_str().unwrap_or_default()
                ));
            }
            body = body.child(
                div()
                    .id("minutes-prepared-preview")
                    .max_h(px(104.))
                    .overflow_y_scroll()
                    .rounded(px(8.))
                    .p_2()
                    .bg(cx.theme().muted)
                    .text_size(px(13.))
                    .child(lines.join("\n")),
            );
            body = body.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("minutes-apply")
                            .small()
                            .label("带入会前资料")
                            .disabled(blocked)
                            .on_click(cx.listener(|s, _, w, cx| s.apply_prepared(w, cx))),
                    )
                    .child(muted("合并到本场编辑区，保存后才归入本场。", cx)),
            );
        } else if e.applied {
            body = body.child(muted(
                "会前资料已带入编辑区。取消可保留临时资料，保存后仅归入本场。",
                cx,
            ));
        }
        let can_run = id.is_some()
            && !self.studio.runtime.busy(Service::Meeting)
            && !self.host.meetings.busy()
            && self
                .task_target(crate::store::host_config::ModelTask::Minutes)
                .is_ok();
        body = body
            .child(tabs)
            .child(panel)
            .when(!e.error.is_empty(), |v| {
                v.child(
                    div()
                        .text_size(px(13.))
                        .p_2()
                        .rounded(px(8.))
                        .bg(cx.theme().accent)
                        .child(e.error.clone()),
                )
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .when(id.is_some_and(|key| state.has_snapshot(key)), |v| {
                        v.child(
                            Button::new("minutes-reset")
                                .small()
                                .ghost()
                                .disabled(blocked)
                                .label(if e.reset {
                                    "确认清空本场资料并恢复通用模板"
                                } else {
                                    "恢复通用设置"
                                })
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.save_minutes_setup(true, false, w, cx)
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("minutes-cancel")
                            .small()
                            .ghost()
                            .label("取消")
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.studio.minutes_setup.editor = None;
                                cx.notify()
                            })),
                    )
                    .when(id.is_none(), |v| {
                        v.child(
                            Button::new("minutes-keep")
                                .small()
                                .disabled(blocked)
                                .label("临时保留到退出")
                                .on_click(cx.listener(|s, _, _, cx| s.save_preparation(true, cx))),
                        )
                    })
                    .child(
                        Button::new("minutes-save")
                            .small()
                            .disabled(blocked)
                            .when(!can_run, |v| v.primary())
                            .label(if id.is_some() {
                                "保存至本场会议"
                            } else {
                                "保存模板"
                            })
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if id.is_none() {
                                    s.save_preparation(false, cx)
                                } else {
                                    s.save_minutes_setup(false, false, w, cx)
                                }
                            })),
                    )
                    .when(can_run, |v| {
                        v.child(
                            Button::new("minutes-save-run")
                                .small()
                                .primary()
                                .disabled(blocked)
                                .label("保存本场并生成…")
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.save_minutes_setup(false, true, w, cx)
                                })),
                        )
                    }),
            );
        Some(if id.is_some() {
            box_view(cx).child(body)
        } else {
            body
        })
    }

    fn minutes_material_picker(&self, e: &Editor, blocked: bool, cx: &Context<Self>) -> Div {
        let kind = e.tab.kind();
        let query = e.query.read(cx).value().trim().to_lowercase();
        let selected = e
            .selected
            .iter()
            .enumerate()
            .filter(|(_, v)| v["kind"] == kind);
        let mut view = v_flex()
            .gap_2()
            .child(muted(
                if e.tab == Tab::Skill {
                    "技能只提供写作规则，不运行工具或脚本。"
                } else {
                    "知识只补充背景，不作为会议引文。"
                },
                cx,
            ))
            .children(selected.map(|(i, v)| {
                let open = e.preview == Some(i);
                let name = v["name"].as_str().unwrap_or_default();
                let text = v["text"].as_str().unwrap_or_default();
                v_flex()
                    .gap_2()
                    .p_2()
                    .rounded(px(9.))
                    .bg(cx.theme().muted)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(icon("check").text_color(cx.theme().primary))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(format!("{name} · {} 字", text.chars().count())),
                            )
                            .child(
                                Button::new(("minutes-preview", i))
                                    .small()
                                    .ghost()
                                    .disabled(blocked)
                                    .label(if open { "收起" } else { "预览" })
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if let Some(e) = &mut s.studio.minutes_setup.editor {
                                            e.preview = (!open).then_some(i);
                                            cx.notify()
                                        }
                                    })),
                            )
                            .child(
                                Button::new(("minutes-remove", i))
                                    .small()
                                    .ghost()
                                    .label("移除")
                                    .disabled(blocked)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if let Some(e) = &mut s.studio.minutes_setup.editor
                                            && i < e.selected.len()
                                        {
                                            e.selected.remove(i);
                                            e.preview = None;
                                            e.error.clear();
                                            cx.notify()
                                        }
                                    })),
                            ),
                    )
                    .when(open, |v| {
                        v.child(
                            div()
                                .id("minutes-preview-body")
                                .max_h(px(162.))
                                .overflow_y_scroll()
                                .text_size(px(13.))
                                .child(text.to_owned()),
                        )
                    })
            }))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&e.query).disabled(blocked)),
                    )
                    .child(
                        Button::new("minutes-file")
                            .small()
                            .label(if e.loading.is_some() {
                                "正在读取…"
                            } else {
                                "从文件添加"
                            })
                            .disabled(blocked)
                            .on_click(cx.listener(|s, _, _, cx| s.minutes_file(cx))),
                    ),
            );
        let entries = e
            .catalog
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.kind == kind && entry.name.to_lowercase().contains(&query))
            .collect::<Vec<_>>();
        if entries.is_empty() {
            view = view.child(muted(
                if query.is_empty() {
                    "本机库暂无可选内容，可添加 MD、TXT 或 DOCX。文件只用于此次选择。"
                } else {
                    "没有匹配的内容。"
                },
                cx,
            ));
        } else {
            view = view.child(
                v_flex()
                    .id("minutes-choices")
                    .gap_1()
                    .max_h(px(174.))
                    .overflow_y_scroll()
                    .children(entries.into_iter().map(|(i, entry)| {
                        let item = entry.clone();
                        h_flex()
                            .gap_2()
                            .px_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .child(entry.name.clone()),
                            )
                            .child(
                                Button::new(("minutes-add", i))
                                    .small()
                                    .label("添加")
                                    .disabled(blocked)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.add_minutes_entry(&item, cx)
                                    })),
                            )
                    })),
            );
        }
        view
    }
}
