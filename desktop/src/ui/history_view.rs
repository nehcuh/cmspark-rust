//! Local sidebar projections. Grouping does not edit a conversation, inject
//! project context, create summaries, or send titles to a model.
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Projects,
    Time,
    Related,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Section {
    Project(String),
    Outside,
    Date(&'static str),
    Topic(String),
    Other,
}

pub(crate) struct State {
    mode: Mode,
    folded: HashSet<Section>,
    related: HashMap<i64, String>,
    pub(super) scroll: gpui_kit::ScrollHandle,
    reveal: std::cell::Cell<bool>,
}

impl State {
    pub(crate) fn new(pref: Option<&str>, rows: &[store::Thread]) -> Self {
        let mode = match pref {
            Some("related") => Mode::Related,
            Some("time") => Mode::Time,
            _ if cfg!(feature = "native-runtime") => Mode::Projects,
            _ => Mode::Time,
        };
        let mut view = Self {
            mode,
            folded: HashSet::new(),
            related: HashMap::new(),
            scroll: gpui_kit::ScrollHandle::new(),
            reveal: std::cell::Cell::new(false),
        };
        view.sync(rows);
        view
    }

    fn group(&self, row: &store::Thread) -> Option<Section> {
        match self.mode {
            Mode::Time => None,
            Mode::Projects => Some(
                row.project_id
                    .clone()
                    .map_or(Section::Outside, Section::Project),
            ),
            Mode::Related => Some(
                self.related
                    .get(&row.id)
                    .cloned()
                    .map_or(Section::Other, Section::Topic),
            ),
        }
    }

    /// Refresh only when the history changes, never on animation frames.
    pub(crate) fn sync(&mut self, rows: &[store::Thread]) {
        self.related.clear();
        if self.mode != Mode::Related {
            return;
        }
        // Respect explicit folders. Match shared manual and digest tags
        // before trying any fallback for conversations with no common tag.
        let mut counts = HashMap::new();
        let mut candidates = vec![];
        for r in rows {
            if let Some(folder) = r.folder.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                self.related.insert(r.id, folder.to_owned());
                continue;
            }
            let mut seen = HashSet::new();
            let mut keys: Vec<_> = r
                .tags
                .iter()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .map(|s| format!("#{s}"))
                .collect();
            keys.extend(title_terms(&r.title));
            keys.retain(|k| seen.insert(k.clone()));
            for k in &keys {
                *counts.entry(k.clone()).or_insert(0usize) += 1;
            }
            candidates.push((r.id, keys));
        }
        for (id, keys) in candidates {
            if let Some(term) = keys.into_iter().find(|k| counts[k] > 1) {
                self.related.insert(id, term);
            }
        }
        // If the other candidate chose a stronger group, do not leave
        // this one in a one-row inferred "cluster".
        let mut assigned = HashMap::new();
        for term in self.related.values() {
            *assigned.entry(term.clone()).or_insert(0usize) += 1;
        }
        for row in rows {
            if row.folder.as_deref().is_none_or(|s| s.trim().is_empty())
                && self.related.get(&row.id).is_some_and(|t| assigned[t] == 1)
            {
                self.related.remove(&row.id);
            }
        }
    }
}

// Native threads often have neither tags nor summaries. Permit a literal
// repeated, specific title fragment, never a match based on recency alone.
fn title_terms(title: &str) -> Vec<String> {
    let title = title.chars().take(72).collect::<String>();
    let mut terms = vec![];
    for word in title.split(|c: char| !c.is_ascii_alphanumeric()) {
        if word.len() >= 4 && word.chars().any(|c| c.is_ascii_alphabetic()) {
            let word = word.to_ascii_lowercase();
            if !matches!(
                word.as_str(),
                "http"
                    | "https"
                    | "please"
                    | "what"
                    | "this"
                    | "with"
                    | "from"
                    | "help"
                    | "your"
                    | "about"
                    | "that"
            ) {
                terms.push(word);
            }
        }
    }
    for word in title.split(|c: char| !('\u{4e00}'..='\u{9fff}').contains(&c)) {
        let chars = word.chars().collect::<Vec<_>>();
        for part in chars.windows(4) {
            let key: String = part.iter().collect();
            if ![
                "请", "帮", "如何", "继续", "现在", "我们", "你看", "能否", "可以", "需要", "关于",
            ]
            .iter()
            .any(|prefix| key.starts_with(*prefix))
            {
                terms.push(key);
            }
        }
    }
    terms
}

pub(super) enum Item<'a> {
    Heading(AnyElement),
    Chat(String, String, bool, bool, Option<&'a store::HistoryHit>),
}

impl Workspace {
    // Only explicit actions request a reveal. Deltas, background refreshes and
    // changes to other threads must not pull someone out of their scroll position.
    pub(crate) fn reveal_history_selection(&mut self) {
        let Some(db) = &self.local else { return };
        if let Some(row) = self.rows.iter().find(|r| r.id == db.selected) {
            if let Some(group) = self.history_view.group(row) {
                self.history_view.folded.remove(&group);
            }
            self.history_view.reveal.set(true);
        }
    }

    pub(super) fn scroll_history_to_selection(&self, rows: &[Item<'_>], selected: &str) {
        if self.history_view.reveal.take()
            && let Some(i) = rows
                .iter()
                .position(|item| matches!(item, Item::Chat(id,..) if id == selected))
        {
            // Keep a nearby heading in sight as well as the selected chat.
            let start = rows[..i]
                .iter()
                .rposition(|item| matches!(item, Item::Heading(_)));
            if let Some(start) = start.filter(|h| i - h <= 2) {
                self.history_view.scroll.scroll_to_top_of_item(start);
            } else {
                self.history_view.scroll.scroll_to_item(i);
            }
        }
    }

    pub(super) fn history_modes(&self, cx: &Context<Self>) -> Div {
        let mut buttons = h_flex().flex_none().w_full().mt_2().gap_1();
        for (mode, key, id, name, hint) in [
            (
                Mode::Projects,
                "projects",
                "history-projects",
                "项目",
                "按所属项目分组，未归入的对话放在项目外",
            ),
            (
                Mode::Time,
                "time",
                "history-time",
                "时间",
                "置顶优先，按最近更新时间排列",
            ),
            (
                Mode::Related,
                "related",
                "history-related",
                "关联",
                "仅在本机按已有分组、共同标签和标题相同片段整理，不会改变项目",
            ),
        ] {
            if mode == Mode::Projects && !cfg!(feature = "native-runtime") {
                continue;
            }
            let selected = self.history_view.mode == mode;
            buttons = buttons.child(
                Button::new(id)
                    .ghost()
                    .small()
                    .flex_1()
                    .h(px(28.))
                    .rounded(px(8.))
                    .text_color(cx.theme().secondary_foreground)
                    .when(selected, |b| {
                        b.bg(cx.theme().background)
                            .text_color(cx.theme().primary)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .label(name)
                    .accessibility_label(if selected {
                        format!("{name}视图，已选择")
                    } else {
                        format!("切换到{name}视图")
                    })
                    .tooltip(hint)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.history_view.mode == mode {
                            return;
                        }
                        s.history_view.mode = mode;
                        s.history_view.sync(&s.rows);
                        s.reveal_history_selection();
                        if let Some(db) = &s.local
                            && let Err(e) = db.set("history_view", key)
                        {
                            s.notice = format!("本次已切换，未能保存列表偏好。{e}");
                        }
                        cx.notify();
                    })),
            );
        }
        buttons
    }

    pub(super) fn history_items(&self, cx: &Context<Self>) -> Vec<Item<'_>> {
        let today = chrono::Local::now().date_naive();
        let yesterday = (today - chrono::Days::new(1)).to_string();
        let today = today.to_string();
        let searching = !store::ThreadLookup::list_query(&self.search.read(cx).value()).is_empty();
        let date_section = |date: &str, pinned: bool| {
            Section::Date(if self.archived {
                "已归档"
            } else if pinned {
                "置顶"
            } else if date == today {
                "今天"
            } else if date == yesterday {
                "昨天"
            } else if date.is_empty() {
                "最近"
            } else {
                "更早"
            })
        };
        // Keep database order within a group, including pins and exact
        // public ID searches. Never identify a project by its display name.
        let mut groups: Vec<(Section, String, Vec<Item<'_>>)> = vec![];
        let mut positions = HashMap::new();
        let mut push = |section: Section, project: Option<&str>, row| {
            let i = *positions.entry(section.clone()).or_insert_with(|| {
                let name = match &section {
                    Section::Project(_) => project.unwrap_or("原项目不可用").to_owned(),
                    Section::Outside => "项目外".to_owned(),
                    Section::Topic(name) => name.clone(),
                    Section::Other => "其他对话".to_owned(),
                    Section::Date(name) => name.to_string(),
                };
                groups.push((section, name, vec![]));
                groups.len() - 1
            });
            groups[i].2.push(row);
        };
        if self.linked() {
            // Development Companion only supplies a legacy title projection.
            for r in &self.client.threads {
                push(
                    date_section(r.updated_at.get(..10).unwrap_or_default(), false),
                    None,
                    Item::Chat(r.id.clone(), r.title.clone(), false, false, None),
                );
            }
        } else {
            for r in &self.rows {
                let section = if self.archived {
                    Section::Date("已归档")
                } else {
                    self.history_view
                        .group(r)
                        .unwrap_or_else(|| date_section(&r.date, r.pinned))
                };
                push(
                    section,
                    r.project.as_deref(),
                    Item::Chat(
                        r.id.to_string(),
                        r.title.clone(),
                        r.pinned,
                        r.interrupted,
                        r.hit.as_ref(),
                    ),
                );
            }
        }
        if !searching {
            groups.sort_by_key(|(k, _, _)| matches!(k, Section::Outside | Section::Other));
        }
        let mut project_counts = HashMap::new();
        for (section, title, _) in &groups {
            if matches!(section, Section::Project(_)) {
                *project_counts.entry(title.clone()).or_insert(0usize) += 1;
            }
        }
        let mut items = vec![];
        for (index, (section, mut title, rows)) in groups.into_iter().enumerate() {
            if let Section::Project(id) = &section
                && (project_counts[&title] > 1 || title == "项目外")
            {
                title = format!("{title} · {}", id.chars().take(8).collect::<String>());
            }
            let count = rows.len();
            let folded = !searching && self.history_view.folded.contains(&section);
            let heading = if searching || matches!(section, Section::Date(_)) {
                muted(title, cx)
                    .w_full()
                    .truncate()
                    .flex_none()
                    .px_3()
                    .pt_3()
                    .pb_1()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .into_any_element()
            } else {
                Button::new(("history-group", index))
                    .ghost()
                    .w_full()
                    .h(px(29.))
                    .flex_none()
                    .px_2()
                    .gap_1p5()
                    .justify_start()
                    .text_color(cx.theme().secondary_foreground)
                    .accessibility_label(format!(
                        "{}{}，{count} 条对话",
                        if folded { "展开" } else { "收起" },
                        title
                    ))
                    .tooltip(title.clone())
                    .child(
                        icon(if folded {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        })
                        .size(px(13.)),
                    )
                    .when(matches!(section, Section::Project(_)), |b| {
                        b.child(icon("folder").size(px(14.)))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .child(muted(count.to_string(), cx).text_size(px(11.5)))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if !s.history_view.folded.remove(&section) {
                            s.history_view.folded.insert(section.clone());
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            };
            items.push(Item::Heading(heading));
            if !folded {
                items.extend(rows);
            }
        }
        items
    }
}

#[cfg(all(test, feature = "native-runtime"))]
mod tests {
    use super::{Mode, Section, State};
    use crate::Store;
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    fn completed(db: &mut Store, title: &str) -> i64 {
        db.select(0).unwrap();
        let req = db.begin(title, false).unwrap();
        db.delta(req.ticket, "已完成");
        db.finish(req.ticket, Ok(())).unwrap();
        db.selected
    }

    #[test]
    fn related_groups_use_existing_folders_shared_tags_and_literal_titles_only() {
        let mut db = Store::memory();
        let first = completed(&mut db, "会议纪要整理");
        let second = completed(&mut db, "会议纪要导出");
        let solo = completed(&mut db, "新对话");
        for title in ["签收", "装车"] {
            let id = completed(&mut db, title);
            db.host_update(id, &serde_json::json!({"updates":{"user_tags":["物流"]}}))
                .unwrap();
        }
        let folder = completed(&mut db, "会议纪要归档");
        db.host_update(
            folder,
            &serde_json::json!({"updates":{"topic_folder":"记录", "user_tags":["物流"]}}),
        )
        .unwrap();
        let groups = State::new(Some("related"), &db.list("", false).unwrap()).related;
        assert_eq!(groups[&first], "会议纪要");
        assert_eq!(groups[&first], groups[&second]);
        assert_eq!(groups[&folder], "记录");
        assert_eq!(groups.values().filter(|v| v.as_str() == "#物流").count(), 2);
        assert!(!groups.contains_key(&solo));
        db.select(first).unwrap();
        db.archive(true).unwrap();
        assert!(
            !State::new(Some("related"), &db.list("", false).unwrap())
                .related
                .contains_key(&second)
        );
    }

    #[gpui_kit::test]
    fn reveal_after_send_finds_the_current_chat_below_a_long_topic(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            let id = app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                for i in 0..32 {
                    completed(db, &format!("外地出差报销第{i}笔"));
                }
                let id = completed(db, "河岸设计简图");
                s.refresh(cx);
                s.sync_list(true, cx);
                id
            });
            w.render_frame(cx);
            w.click("history-related", cx);
            w.render_frame(cx);
            w.render_frame(cx);
            let key = format!("thread-{id}");
            assert!(w.find(gpui_kit::SharedString::from(key)).visible());
            app.update(cx, |s, _| {
                assert!(!s.history_view.reveal.get());
                s.history_view.folded.insert(Section::Other);
                s.reveal_history_selection();
                assert!(!s.history_view.folded.contains(&Section::Other));
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn narrow_history_keeps_equal_names_separate_and_does_not_interrupt_turn(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = crate::tests::fixture(cx, true);
        cx.update_window(win, |_, w, cx| {
            let ticket = app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                for rev in [0, 2] {
                    let row = completed(db, "核对清单");
                    let (id, _) = db.quick_create_project("月报", rev).unwrap();
                    db.quick_set_project(&db.public_id(row).unwrap(), Some(&id), rev + 1)
                        .unwrap();
                    if rev == 0 {
                        db.pin().unwrap()
                    }
                }
                let req = db.begin("继续核对", false).unwrap();
                s.refresh(cx);
                s.sync_list(true, cx);
                assert!(s.rows[0].pinned);
                assert_ne!(s.rows[0].project_id, s.rows[1].project_id);
                assert_eq!(s.rows[0].project, s.rows[1].project);
                assert_eq!(s.history_items(cx).len(), 4);
                req.ticket
            });
            w.render_frame(cx);
            w.click("expand", cx);
            w.render_frame(cx);
            for id in ["history-time", "history-related", "history-projects"] {
                assert!(w.find(id).visible());
                w.click(id, cx);
                w.render_frame(cx);
                let db = app.read(cx).local.as_ref().unwrap();
                assert_eq!(db.ticket_for(db.selected), Some(ticket));
            }
            app.update(cx, |s, _| {
                let db = s.local.as_mut().unwrap();
                db.delta(ticket, "完成核对");
                db.finish(ticket, Ok(())).unwrap();
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn history_switches_preserve_draft_reveal_folded_matches_and_save_view(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let first = completed(db, "账单确认");
                let project = db.quick_create_project("交付台账", 0).unwrap();
                db.quick_set_project(&db.public_id(first).unwrap(), Some(&project.0), 1)
                    .unwrap();
                completed(db, "会议纪要");
                s.refresh(cx);
                s.set_input("这一段暂不发送".into(), w, cx);
                assert!(s.history_view.mode == Mode::Projects);
                assert_eq!(s.rows[0].project_id, None);
                assert_eq!(s.rows[1].project.as_deref(), Some("交付台账"));
            });
            w.render_frame(cx);
            w.click(("history-group", 0usize), cx);
            w.render_frame(cx);
            assert!(w.try_find("thread-1").is_none());
            assert!(w.find("thread-2").visible());
            app.update(cx, |s, cx| {
                s.search.update(cx, |i, cx| i.set_value("交付台账", w, cx));
                s.refresh(cx);
                assert_eq!(s.rows.len(), 1);
            });
            w.render_frame(cx);
            assert!(w.find("thread-1").visible());
            app.update(cx, |s, cx| {
                s.search.update(cx, |i, cx| i.set_value("", w, cx));
                s.refresh(cx);
            });
            for (id, key) in [("history-time", "time"), ("history-related", "related")] {
                w.render_frame(cx);
                w.click(id, cx);
                w.render_frame(cx);
                assert!(w.find("thread-1").visible());
                assert!(w.find("thread-2").visible());
                let s = app.read(cx);
                let db = s.local.as_ref().unwrap();
                assert_eq!(db.get("history_view").unwrap().as_deref(), Some(key));
                assert_eq!(db.selected, 2);
                assert_eq!(s.input.read(cx).value().as_ref(), "这一段暂不发送");
                assert_eq!(db.quick_projects().unwrap().0, 2);
            }
        })
        .unwrap();
    }
}
