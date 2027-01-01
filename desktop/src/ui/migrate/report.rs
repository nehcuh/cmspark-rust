//! Only this window can reveal the source index titles. Retrying an entry
//! always goes through the normal preview, explicit consent and recheck.
use super::*;
use crate::store::migrate::report::{self as receipt, Row};
const PAGE: usize = 4;

#[derive(Default)]
pub(super) struct State {
    pub(super) previous: Option<Preview>,
    result: Option<(Backup, Vec<Row>)>,
    page: usize,
    problems: bool,
    pub(super) show_titles: bool,
    pub(super) export_status: String,
}

impl State {
    pub(super) fn complete(&mut self, source: Backup, rows: Vec<Row>, single: bool) {
        if single {
            let previous = self
                .previous
                .take()
                .map(|plan| plan.counts.rows)
                .or_else(|| self.result.take().map(|(_, rows)| rows));
            if let Some(mut all) = previous
                && let Some(updated) = rows.first()
                && let Some(slot) = all.iter_mut().find(|row| row.scope == updated.scope)
            {
                slot.clone_from(updated);
                self.result = Some((source, all));
                self.problems = false;
                return;
            }
        }
        self.page = 0;
        self.problems = false;
        self.result = Some((source, rows));
    }
}

impl Migration {
    pub(super) fn report_rows(&self) -> Option<(&Backup, &[Row], bool)> {
        if let Some(plan) = &self.preview {
            return Some((&plan.source, &plan.counts.rows, plan.include_recovered));
        }
        self.report
            .result
            .as_ref()
            .map(|(source, rows)| (source, rows.as_slice(), true))
    }
}

impl Workspace {
    fn export_migration(&mut self, cx: &mut Context<Self>) {
        let m = &mut self.studio.migration;
        let Some((_, rows, recover)) = m.report_rows() else {
            return;
        };
        let Some(home) = std::env::home_dir() else {
            m.report.export_status = "找不到本机用户目录。".into();
            cx.notify();
            return;
        };
        let text = receipt::redacted(rows, recover);
        let picker = cx.prompt_for_new_path(&home, Some("旧版迁移清单.txt"));
        let stop = Arc::new(AtomicBool::new(false));
        m.active = Some(stop.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let signal = stop.clone();
            let status = match picker.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            match receipt::export(&text, &path, &signal) {
                                Ok(()) => "已导出脱敏清单。".to_owned(),
                                Err(_) if signal.load(Ordering::Acquire) => {
                                    "已取消导出。".to_owned()
                                }
                                Err(_) => {
                                    "未能导出。请另选可写目录和未使用的 .txt 文件名。".to_owned()
                                }
                            }
                        })
                        .await
                }
                Ok(Ok(None)) => String::new(),
                _ => "无法选择导出位置。".to_owned(),
            };
            let _ = this.update(cx, |s, cx| {
                let m = &mut s.studio.migration;
                if m.active.as_ref().is_some_and(|a| Arc::ptr_eq(a, &stop)) {
                    m.active = None;
                    m.report.export_status = status;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn migration_report(&self, idle: bool, cx: &Context<Self>) -> Option<Div> {
        let m = &self.studio.migration;
        let (source, rows, recover) = m.report_rows()?;
        if rows.is_empty() {
            return None;
        }
        let single = m.preview.as_ref().is_some_and(|p| p.only.is_some());
        let problems = rows.iter().filter(|r| r.attention()).count();
        let filter = !single && problems > 0 && m.report.problems;
        let count = if filter { problems } else { rows.len() };
        let pages = count.div_ceil(PAGE);
        let page = m.report.page.min(pages - 1);
        let mut view=v_flex().gap_2()
            .child(h_flex().gap_2().flex_wrap()
                .child(format!("逐项清单 · {} 条",rows.len()))
                .when(!single && problems>0,|d|d.child(
                    Button::new("migration-filter").ghost().small()
                        .label(if filter { "查看全部".to_owned() } else { format!("只看需核对（{problems}）") })
                        .on_click(cx.listener(move |s,_,_,cx|{
                            let r=&mut s.studio.migration.report;
                            r.problems = !filter;
                            r.page=0;
                            cx.notify();
                        }))))
                .when(m.report.show_titles || rows.iter().any(|r|r.local_title().is_some()),|d|d.child(
                    Button::new("migration-titles").ghost().small()
                        .label(if m.report.show_titles { "隐藏本机标题" } else { "显示本机标题" })
                        .tooltip("仅在本窗口显示旧版标题，导出仍会脱敏")
                        .on_click(cx.listener(|s,_,_,cx|{
                            let r=&mut s.studio.migration.report;
                            r.show_titles = !r.show_titles;
                            cx.notify();
                        }))))
                .child(Button::new("migration-export").small()
                    .label("导出脱敏清单").disabled(!idle)
                    .on_click(cx.listener(|s,_,_,cx|s.export_migration(cx)))))
            .child(muted("编号对应原索引位置，会议按目录名排序。清单仅留在本次窗口，导出不含标题、正文、路径或原始标识。",cx))
            .when(!m.report.export_status.is_empty(),|d|d.child(muted(m.report.export_status.clone(),cx)));
        for (i, row) in rows
            .iter()
            .enumerate()
            .filter(|(_, r)| !filter || r.attention())
            .skip(page * PAGE)
            .take(PAGE)
        {
            let notes = row.detail(recover);
            let source = source.clone();
            let scope = row.scope.clone();
            view = view.child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(div().font_weight(FontWeight::MEDIUM).child(row.label()))
                            .child(row.status(recover))
                            .when(
                                row.attention()
                                    || (m.preview.is_none() && row.status(recover) == "待导入"),
                                |d| {
                                    d.child(
                                        Button::new(("migration-retry", i))
                                            .small()
                                            .ghost()
                                            .label("单项重试")
                                            .tooltip("仅重新预检这项记录，确认后才写入")
                                            .disabled(!idle)
                                            .on_click(cx.listener(move |s, _, _, cx| {
                                                s.start_migration(
                                                    Action::Retry(source.clone(), scope.clone()),
                                                    cx,
                                                );
                                            })),
                                    )
                                },
                            ),
                    )
                    .when_some(
                        row.local_title().filter(|_| m.report.show_titles),
                        |d, title| d.child(div().text_sm().child(title.to_owned())),
                    )
                    .when(!notes.is_empty(), |d| d.child(muted(notes, cx))),
            );
        }
        if pages > 1 {
            view = view.child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("migration-prev")
                            .ghost()
                            .small()
                            .label("上一页")
                            .disabled(page == 0)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.studio.migration.report.page = page.saturating_sub(1);
                                cx.notify();
                            })),
                    )
                    .child(format!("{} / {pages}", page + 1))
                    .child(
                        Button::new("migration-next")
                            .ghost()
                            .small()
                            .label("下一页")
                            .disabled(page + 1 >= pages)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.studio.migration.report.page = page + 1;
                                cx.notify();
                            })),
                    ),
            );
        }
        Some(view)
    }
}
