//! Find a literal occurrence within the selected local conversation. No search
//! state or excerpt is ever inserted in the draft or sent to a model.
use super::*;
use component::text::{RangeHighlight, TextViewState};
use std::{cell::Cell, ops::Range, rc::Rc};

pub(super) fn empty_message(archived: bool, raw: &str) -> &'static str {
    match (archived, store::ThreadLookup::list_query(raw).is_empty()) {
        (true, true) => "暂无归档",
        (true, false) => "归档中没有匹配的对话",
        (false, true) => "最近对话",
        (false, false) => "没有匹配的对话",
    }
}

fn marker(cx: &App) -> Hsla {
    rgb(if cx.theme().is_dark() {
        0x77511b
    } else {
        0xffe38a
    })
    .into()
}

fn mark(text: &str, span: Range<usize>, cx: &App) -> StyledText {
    StyledText::new(text.to_owned()).with_highlights([(
        span,
        HighlightStyle {
            background_color: Some(marker(cx)),
            color: Some(cx.theme().foreground),
            ..Default::default()
        },
    )])
}

pub(super) fn marked_excerpt(hit: &store::HistoryHit, cx: &App) -> StyledText {
    mark(&hit.excerpt, hit.highlight.clone(), cx)
}

pub(super) fn marked_message(hit: Option<&Find>, body: &str, cx: &App) -> AnyElement {
    let Some(hit) = hit else {
        return body.to_owned().into_any_element();
    };
    // User turns are plain text. Ask the virtual list to reveal the actual
    // wrapped line once it is laid out, without trapping manual scrolling.
    let text = mark(body, hit.span.clone(), cx);
    let layout = text.layout().clone();
    let start = hit.span.start;
    let reveal = hit.reveal_plain.clone();
    div()
        .relative()
        .child(text)
        .child(
            canvas(
                move |_, window, _| {
                    if reveal.replace(false)
                        && let Some(point) = layout.position_for_index(start)
                    {
                        window.request_autoscroll(Bounds::new(
                            point,
                            size(px(1.), layout.line_height()),
                        ));
                    }
                },
                |_, _, _, _| (),
            )
            .absolute()
            .inset_0(),
        )
        .into_any_element()
}

struct Row {
    index: usize,
    line: i64,
    first: usize,
}

pub(crate) struct Find {
    thread: i64,
    needle: String,
    // One entry per matching message, even for a single-character query in a
    // large pasted document. Only resolve the selected occurrence's byte range.
    rows: Vec<Row>,
    total: usize,
    cursor: usize,
    row: usize,
    span: Range<usize>,
    markdown: Option<Entity<TextViewState>>,
    reveal_plain: Rc<Cell<bool>>,
    pending: Option<Subscription>,
}

impl Find {
    fn locate(db: &Store, raw: &str, line: i64) -> Option<Self> {
        let needle = store::ThreadLookup::list_query(raw).to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }
        let mut total = 0;
        let mut rows = Vec::new();
        for (index, message) in db.lines.iter().enumerate() {
            let count = message.body.to_ascii_lowercase().matches(&needle).count();
            if count != 0 {
                rows.push(Row {
                    index,
                    line: message.id,
                    first: total,
                });
                total += count;
            }
        }
        let cursor = rows.iter().find(|row| row.line == line)?.first;
        Some(Self {
            thread: db.selected,
            needle,
            rows,
            total,
            cursor,
            row: 0,
            span: 0..0,
            markdown: None,
            reveal_plain: Rc::new(Cell::new(false)),
            pending: None,
        })
    }

    fn message<'a>(&self, db: &'a Store) -> Option<&'a store::Line> {
        let row = &self.rows[self.row];
        let line = db.lines.get(row.index)?;
        (db.selected == self.thread && line.id == row.line).then_some(line)
    }

    pub(super) fn markdown_view(&self, body: &str, cx: &App) -> Option<TextView> {
        let state = self.markdown.as_ref()?;
        let text = state.read(cx).rendered_text();
        (text.source() == body || text.source().is_empty()).then(|| TextView::new(state))
    }
}

impl Workspace {
    pub(super) fn start_history_find(&mut self, line: i64, cx: &mut Context<Self>) {
        if let Some(db) = &self.local
            && let Some(find) = Find::locate(db, &self.history_query(cx), line)
        {
            self.history_find = Some(find);
            self.reveal_history_hit(0, cx);
        }
    }

    fn reveal_history_hit(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some(mut find) = self.history_find.take() else {
            return;
        };
        find.cursor = (find.cursor as isize + step).rem_euclid(find.total as isize) as usize;
        find.row = find.rows.partition_point(|row| row.first <= find.cursor) - 1;
        let row = &find.rows[find.row];
        let Some(line) = self.local.as_ref().and_then(|db| find.message(db)) else {
            return;
        };
        let Some((start, _)) = line
            .body
            .to_ascii_lowercase()
            .match_indices(&find.needle)
            .nth(find.cursor - row.first)
        else {
            return;
        };
        find.span = start..start + find.needle.len();
        find.reveal_plain.set(line.user);
        find.pending = None;
        find.markdown = None;
        if !line.user && line.state != "live" {
            let state = cx.new(|cx| TextViewState::markdown(&line.body, cx));
            // Large documents parse asynchronously. Attach the highlight to
            // the parsed range, not to the Markdown punctuation around it.
            if state.read(cx).rendered_text().source().is_empty() {
                find.pending = Some(cx.observe(&state, |s, _, cx| s.highlight_parsed_hit(cx)));
            }
            find.markdown = Some(state);
        }
        self.list
            .update(cx, |list, cx| list.scroll_to_item(row.index, cx));
        self.history_find = Some(find);
        self.highlight_parsed_hit(cx);
        cx.notify();
    }

    fn highlight_parsed_hit(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.history_find else {
            return;
        };
        let Some(state) = &find.markdown else { return };
        let text = state.read(cx).rendered_text();
        if text.source().is_empty() {
            return;
        }
        find.pending = None;
        if let Some(range) = text.range_for_source(find.span.clone()) {
            state.update(cx, |s, cx| {
                let _ =
                    s.set_range_highlights([RangeHighlight::new(range.clone(), marker(cx))], cx);
                let _ = s.reveal_range(range, cx);
            });
        }
    }

    fn current_hit(&self, cx: &App) -> Option<(&Find, &str)> {
        let hit = self.history_find.as_ref()?;
        let line = hit.message(self.local.as_ref()?)?;
        let raw = self.history_query(cx);
        (store::ThreadLookup::list_query(&raw).eq_ignore_ascii_case(&hit.needle)
            && line
                .body
                .get(hit.span.clone())?
                .eq_ignore_ascii_case(&hit.needle))
        .then_some((hit, &line.body))
    }

    pub(super) fn history_hit_at(&self, index: usize, compact: bool, cx: &App) -> Option<&Find> {
        if compact {
            return None;
        }
        let (hit, _) = self.current_hit(cx)?;
        (hit.rows[hit.row].index == index).then_some(hit)
    }

    pub(super) fn history_navigation(&self, cx: &Context<Self>) -> Option<Div> {
        let (hit, body) = self.current_hit(cx)?;
        let snippet = store::HistoryHit::new(
            hit.rows[hit.row].line,
            body,
            hit.span.start,
            hit.needle.len(),
        );
        let nav = |id: &'static str, label: &'static str, step| {
            Button::new(id)
                .ghost()
                .small()
                .label(label)
                .on_click(cx.listener(move |s, _, _, cx| s.reveal_history_hit(step, cx)))
        };
        Some(
            h_flex()
                .flex_none()
                .w_full()
                .px_2()
                .py_1()
                .gap_1()
                .rounded_md()
                .text_size(px(13.))
                .bg(cx.theme().muted)
                .child(muted(format!("{}/{}", hit.cursor + 1, hit.total), cx).flex_none())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(marked_excerpt(&snippet, cx)),
                )
                .when(hit.total > 1, |row| {
                    row.child(nav("history-prev", "上一处", -1)).child(nav(
                        "history-next",
                        "下一处",
                        1,
                    ))
                })
                .child(
                    Button::new("history-done")
                        .ghost()
                        .small()
                        .label("完成")
                        .tooltip("结束查找并保留阅读位置")
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.history_find = None;
                            s.search.update(cx, |input, cx| input.set_value("", w, cx));
                            s.refresh(cx);
                            cx.notify();
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Store, empty_message};
    use gpui_kit::{App, AppContext, TestAppContext, px, test::TestWindowExt};

    #[test]
    fn empty_archive_is_distinct_from_a_filter_with_no_matches() {
        assert_eq!(empty_message(true, " # "), "暂无归档");
        assert_eq!(empty_message(true, "车票"), "归档中没有匹配的对话");
        assert_eq!(empty_message(false, "车票"), "没有匹配的对话");
    }

    #[test]
    fn excerpt_marks_the_chosen_duplicate_after_unicode_spaces() {
        let prefix = "车票\u{3000}";
        let hit = crate::store::HistoryHit::new(1, "车票\u{3000}车票", prefix.len(), "车票".len());
        assert_eq!(hit.excerpt, "车票 车票");
        assert_eq!(hit.highlight, "车票 ".len().."车票 车票".len());
    }

    #[test]
    fn sidebar_search_keeps_only_a_local_excerpt_and_respects_archive_scope() {
        let mut db = Store::memory();
        let req = db.begin("项目进展", false).unwrap();
        db.delta(
            req.ticket,
            &format!(
                "{}🌈\nV2产量 120，v2产量 130\n{}",
                "很长的前缀".repeat(1000),
                "其余内容".repeat(200)
            ),
        );
        db.finish(req.ticket, Ok(())).unwrap();
        let line = db.lines[1].id;
        for q in ["", " # ", &db.public_id(db.selected).unwrap()] {
            assert!(db.list(q, false).unwrap()[0].hit.is_none());
        }
        let rows = db.list("  v2产量 ", false).unwrap();
        let hit = rows[0].hit.as_ref().unwrap();
        assert_eq!(hit.line, line);
        assert!(hit.excerpt.contains("🌈 V2产量 120"));
        assert!(hit.excerpt.chars().count() < 64);
        assert!(!hit.excerpt.contains('\n'));
        db.archive(true).unwrap();
        assert!(db.list("v2产量", false).unwrap().is_empty());
        assert_eq!(
            db.list("v2产量", true).unwrap()[0]
                .hit
                .as_ref()
                .unwrap()
                .line,
            line
        );
    }

    #[gpui_kit::test]
    fn continuous_history_search_never_filters_by_uncommitted_pinyin(cx: &mut TestAppContext) {
        use gpui_kit::{ElementInputHandler, test::TestInput};
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                for title in ["杭州道路", "杭州水渠", "宁波道路"] {
                    db.select(0).unwrap();
                    let req = db.begin(title, false).unwrap();
                    db.delta(req.ticket, "测试");
                    db.finish(req.ticket, Ok(())).unwrap();
                }
                s.refresh(cx);
                s.search.update(cx, |i, cx| i.focus(w, cx));
            });
            w.render_frame(cx);
            for word in ["杭", "州"] {
                let handler =
                    ElementInputHandler::new(Default::default(), app.read(cx).search.clone());
                TestInput::new(handler, w).commit_text(word, cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            assert_eq!(app.read(cx).rows.len(), 2);
            let field = app.read(cx).search.clone();
            let handler = ElementInputHandler::new(Default::default(), field.clone());
            TestInput::new(handler, w).compose_text(Some(2..2), "dao", Some(3..3), cx);
            assert!(field.read(cx).is_composing());
            app.update(cx, |s, cx| {
                assert!(!s.history_query_pending(cx));
                s.refresh(cx);
                assert_eq!(s.rows.len(), 2);
            });
            let handler = ElementInputHandler::new(Default::default(), field);
            TestInput::new(handler, w).commit_text("道", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, _, cx| {
            assert_eq!(app.read(cx).rows.len(), 1);
            assert_eq!(app.read(cx).history_query(cx).as_ref(), "杭州道");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn click_result_anchors_second_message_and_visits_every_occurrence(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let req = db.begin("本季度库存", false).unwrap();
                db.delta(req.ticket, "**货品编号** A1，货品编号 A2。");
                db.finish(req.ticket, Ok(())).unwrap();
                for n in 1..10 {
                    let req = db
                        .begin(
                            if n == 5 {
                                "补查货品编号 A3"
                            } else {
                                "后续追问"
                            },
                            false,
                        )
                        .unwrap();
                    db.delta(req.ticket, "后续答复");
                    db.finish(req.ticket, Ok(())).unwrap();
                }
                db.save_draft("保留此草稿").unwrap();
                db.select(0).unwrap();
                s.sync_list(true, cx);
                s.search
                    .update(cx, |input, cx| input.set_value("货品编号", w, cx));
                s.refresh(cx);
            });
            w.render_frame(cx);
            assert!(w.find("thread-hit-1").visible());
            w.click("thread-1", cx);
            w.render_frame(cx);
            w.render_frame(cx);
            let active = |cx: &App| {
                let find = app.read(cx).history_find.as_ref().unwrap();
                (
                    find.cursor,
                    find.total,
                    find.rows[find.row].index,
                    find.span.start,
                )
            };
            assert_eq!(active(cx), (0, 3, 1, 2));
            assert!(w.find(("line", 1usize)).visible());
            assert!(!app.read(cx).list.read(cx).is_following_tail());
            assert!(w.find("history-next").visible());
            w.click("history-next", cx);
            w.render_frame(cx);
            assert_eq!(active(cx), (1, 3, 1, "**货品编号** A1，".len()));
            w.click("history-next", cx);
            w.render_frame(cx);
            assert_eq!(active(cx), (2, 3, 10, "补查".len()));
            assert!(w.find(("line", 10usize)).visible());
            w.click("history-prev", cx);
            w.render_frame(cx);
            assert_eq!(active(cx).0, 1);
            w.click("history-done", cx);
            w.render_frame(cx);
            assert!(app.read(cx).history_find.is_none());
            assert!(app.read(cx).search.read(cx).value().is_empty());
            assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "保留此草稿");
            assert_eq!(app.read(cx).count(), 20);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn long_pasted_message_reveals_the_matching_line(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let req = db
                    .begin(
                        &format!("{}唯一位置\n{}", "前段\n".repeat(60), "后段\n".repeat(60)),
                        false,
                    )
                    .unwrap();
                db.delta(req.ticket, "已收到");
                db.finish(req.ticket, Ok(())).unwrap();
                db.select(0).unwrap();
                s.search.update(cx, |i, cx| i.set_value("唯一位置", w, cx));
                s.refresh(cx);
            });
            w.render_frame(cx);
            w.click("thread-1", cx);
            w.render_frame(cx);
            w.render_frame(cx);
            let offset = app.read(cx).list.read(cx).logical_scroll_top();
            assert_eq!(offset.item_ix, 0);
            assert!(
                offset.offset_in_item > px(700.) && offset.offset_in_item < px(1600.),
                "{offset:?}"
            );
            assert!(w.try_find("history-next").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn markdown_parsed_after_open_reveals_the_matching_paragraph(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let req = db.begin("项目进度", false).unwrap();
                let paragraphs = "本季度库存数量和仓库位置已经确认。\n\n".repeat(60);
                db.delta(
                    req.ticket,
                    &format!("{paragraphs}**库存差异**\n\n{paragraphs}"),
                );
                db.finish(req.ticket, Ok(())).unwrap();
                let req = db.begin("后续追问", false).unwrap();
                db.delta(req.ticket, "收到");
                db.finish(req.ticket, Ok(())).unwrap();
                db.select(0).unwrap();
                s.search.update(cx, |i, cx| i.set_value("库存差异", w, cx));
                s.refresh(cx);
            });
            w.render_frame(cx);
            w.click("thread-1", cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            for _ in 0..3 {
                w.render_frame(cx);
            }
            let s = app.read(cx);
            let find = s.history_find.as_ref().unwrap();
            assert!(find.pending.is_none());
            let view = find.markdown.as_ref().unwrap().read(cx).rendered_text();
            let span = view.range_for_source(find.span.clone()).unwrap();
            assert_eq!(&view.as_str()[span], "库存差异");
            let offset = s.list.read(cx).logical_scroll_top();
            assert!(
                offset.item_ix == 1 && offset.offset_in_item > px(500.),
                "{offset:?}"
            );
        })
        .unwrap();
    }
}
