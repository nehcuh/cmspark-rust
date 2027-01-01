use super::*;
mod archive;
mod report;
mod visual;
use crate::store::migrate::report::{Backup, Scope};
use crate::store::migrate::{Counts, Preview, Target};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(crate) struct Migration {
    visual: Option<visual::Visual>,
    active: Option<Arc<AtomicBool>>,
    preview: Option<Preview>,
    report: report::State,
    include_model: bool,
    status: String,
}

impl Migration {
    pub(crate) fn close_visual(&mut self) {
        self.visual = None;
    }
    #[cfg(test)]
    pub(super) fn simulate_active_import(&mut self) {
        self.active = Some(Arc::new(AtomicBool::new(false)));
    }
    pub fn busy(&self) -> bool {
        self.active.is_some()
    }
    pub fn cancel(&self) {
        if let Some(stop) = &self.active {
            stop.store(true, Ordering::Release);
        }
    }
}

impl Drop for Migration {
    fn drop(&mut self) {
        self.cancel();
    }
}

enum Action {
    Preview(PathBuf),
    Retry(Backup, Scope),
    Confirm(Box<Preview>, bool),
}
enum Outcome {
    Reviewed(Preview),
    Imported(Counts, Backup, bool),
}

fn work(target: Target, action: Action, stop: &AtomicBool) -> Result<Outcome> {
    match action {
        Action::Preview(path) => target.preview(path, stop).map(Outcome::Reviewed),
        Action::Retry(source, scope) => target.retry(source, scope, stop).map(Outcome::Reviewed),
        Action::Confirm(plan, model) => {
            let source = plan.source.clone();
            let single = plan.only.is_some();
            target
                .import(*plan, model, stop)
                .map(|counts| Outcome::Imported(counts, source, single))
        }
    }
}

fn summary(counts: &Counts) -> String {
    let mut summary = format!(
        "{} 个项目 · {} 条分组关系\n{} 个对话 · {} 条消息 · {} 场会议\n{} 份转写（含 {} 份独立原稿）· {} 份纪要 · {} 帧画面文字 · {} 个录制文件（{:.1} MiB）",
        counts.projects,
        counts.memberships,
        counts.threads,
        counts.messages,
        counts.meetings,
        counts.transcripts,
        counts.originals,
        counts.minutes,
        counts.visual_frames,
        counts.recordings,
        counts.media_bytes as f64 / 1_048_576.
    );
    if counts.repaired_threads > 0 {
        summary.push_str(&format!(
            "\n{} 个已导入的对话将补核时间与附件状态，保留本机限制。",
            counts.repaired_threads
        ));
    }
    if counts.limited_threads > 0 {
        summary.push_str(&format!(
            "\n{} 个对话保留只读或工具限制。仅保留可核实的同名工具，空列表禁止全部工具。",
            counts.limited_threads
        ));
    }
    if counts.indexed_threads > 0 {
        summary.push_str(&format!(
            "\n{} 个对话可补入标签、分组或旧摘要。保留本机修改，旧摘要标记为待核对。",
            counts.indexed_threads
        ));
    }
    if counts.missing_files > 0 {
        summary.push_str(&format!(
            "\n{} 轮对话的附件未复制，重发需重新附上文件。",
            counts.missing_files
        ));
    }
    summary
}

impl Workspace {
    fn migration_idle(&self) -> bool {
        if self.review_busy() {
            return false;
        }
        !self.studio.quitting
            && self.local.is_some()
            && !self.linked()
            && !self.busy()
            && !self.host.meetings.busy()
            && self.connection_state.request.is_none()
            && self.studio.runtime.running().is_empty()
            && !self.studio.migration.busy()
    }

    fn model_slot_empty(&self, cx: &App) -> bool {
        self.connection_state.provider == inference::Provider::Local
            && self.connection_state.remote.is_none()
            && self.secret.is_empty()
            && self.chosen.is_empty()
            && self.key.read(cx).value().is_empty()
            && self.model.read(cx).value().is_empty()
            && self.endpoint == DEFAULT_BASE
            && self.base.read(cx).value().as_ref() == DEFAULT_BASE
    }

    fn pick_archive(&mut self, cx: &mut Context<Self>) {
        if !self.migration_idle() {
            return;
        }
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("预检旧版数据目录".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = selection.await;
            let _ = this.update(cx, |s, cx| match result {
                Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                    s.start_migration(Action::Preview(paths.remove(0)), cx)
                }
                Ok(Ok(_)) => {}
                _ => {
                    s.studio.migration.status = "无法打开目录选择器".into();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn start_migration(&mut self, action: Action, cx: &mut Context<Self>) {
        if !self.migration_idle() {
            self.studio.migration.status = "请先等待对话和任务完成，再重新预检。".into();
            cx.notify();
            return;
        }
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let copying = matches!(action, Action::Confirm(..));
        let media = matches!(&action,Action::Confirm(plan,_) if plan.counts.meetings>0 || plan.include_recovered);
        let target = match db.migration_target(media) {
            Ok(target) => target,
            Err(e) => {
                self.studio.migration.status = e;
                cx.notify();
                return;
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let m = &mut self.studio.migration;
        if matches!(action, Action::Preview(_)) {
            m.report.show_titles = false;
        }
        m.active = Some(stop.clone());
        m.status = if copying {
            "正在复核并导入本机副本…"
        } else if matches!(action, Action::Retry(..)) {
            "正在重新核对这一项，尚未写入…"
        } else {
            "正在只读预检，尚未导入…"
        }
        .into();
        if matches!(action, Action::Retry(..)) {
            if let Some(current) = m.preview.take()
                && current.only.is_none()
            {
                m.report.previous = Some(current);
            }
        } else {
            m.preview = None;
        }
        m.report.export_status.clear();
        m.include_model = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let signal = stop.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        work(target, action, &signal)
                    }))
                    .unwrap_or_else(|_| Err("导入中断，请重新预检。".into()))
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                let m = &mut s.studio.migration;
                if !m
                    .active
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &stop))
                {
                    return;
                }
                m.active = None;
                match result {
                    Ok(Outcome::Reviewed(plan)) if !stop.load(Ordering::Acquire) => {
                        m.status = if plan.only.is_some() {
                            "仅复核所选记录。不会覆盖冲突内容，也不会迁入其他项目或配置。".into()
                        } else {
                            m.report = report::State::default();
                            String::new()
                        };
                        m.preview = Some(plan);
                    }
                    Ok(Outcome::Reviewed(_)) => m.status = "已取消预检。".into(),
                    Ok(Outcome::Imported(mut counts, source, single)) => {
                        m.report
                            .complete(source, std::mem::take(&mut counts.rows), single);
                        let restart = if counts.connection.is_some() {
                            " 重启后使用导入的本机模型。"
                        } else {
                            ""
                        };
                        m.status =
                            format!("导入完成。原文件未修改。{restart}\n{}", summary(&counts));
                        if let Some(visible) = counts.preferences.mini_visible {
                            m.status.push_str(if visible {
                                "\n下次启动时将显示 Mini 小猫。"
                            } else {
                                "\n下次启动时将隐藏 Mini 小猫。"
                            });
                        }
                        if (counts.preferences.available() || counts.connection.is_some())
                            && let Some(db) = &s.local
                        {
                            match db.imported_config() {
                                Ok(config) => {
                                    s.host_config_changed();
                                    s.apply_composer_settings(&config, cx);
                                }
                                Err(e) => s.notice = e,
                            }
                        }
                        if counts.meetings > 0 {
                            s.studio.archived_meetings = false;
                        }
                        s.refresh(cx);
                        if let Some(db) = &s.local
                            && let Err(e) = s.studio.refresh(db)
                        {
                            s.notice = e
                        }
                    }
                    Err(e) => m.status = e,
                }
                let m = &mut s.studio.migration;
                if m.preview.is_none() && m.report.previous.is_some() {
                    m.preview = m.report.previous.take();
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn migration_view(&self, cx: &Context<Self>) -> Div {
        let m = &self.studio.migration;
        let idle = self.migration_idle();
        let hint = if cfg!(target_os = "macos") {
            "可按 ⌘⇧. 显示隐藏目录。"
        } else if cfg!(target_os = "linux") {
            "可按 Ctrl+H 显示隐藏目录。未通过音轨校验的 WebM 仅归档。"
        } else {
            "请选择本地磁盘上的完整目录。未通过音轨校验的 WebM 仅归档。"
        };
        let mut area=v_flex().gap_3().p_4().rounded(px(12.)).border_1().border_color(cx.theme().border)
            .child(h_flex().gap_3().child(badge("folder-open",0x6559ce,cx))
                .child(div().font_weight(FontWeight::SEMIBOLD).child("从旧版导入")))
            .child(muted(format!("先退出旧版，选择 .cmspark-agent 或它的完整备份。{hint}预检读取对话、会议档案、偏好和本机模型配置，不连接旧服务。"),cx));
        if !m.status.is_empty() {
            area = area.child(muted(m.status.clone(), cx));
        }
        if let Some(stop) = &m.active {
            let stopping = stop.load(Ordering::Acquire);
            return area.child(
                Button::new("migration-stop")
                    .ghost()
                    .label(if stopping {
                        "正在停止…"
                    } else {
                        "取消"
                    })
                    .disabled(stopping)
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.studio.migration.cancel();
                        cx.notify();
                    })),
            );
        }
        let Some(plan) = &m.preview else {
            return area
                .children(self.migration_report(idle, cx))
                .child(
                    Button::new("migration-pick")
                        .label("选择目录并预检")
                        .disabled(!idle)
                        .on_click(cx.listener(|s, _, _, cx| s.pick_archive(cx))),
                )
                .when(!idle, |d| {
                    d.child(muted("等待当前对话和任务结束后再预检。", cx))
                });
        };
        let c = &plan.counts;
        let can_model = c.connection.is_some() && self.model_slot_empty(cx);
        let model = can_model && m.include_model;
        let preferences = c.preferences.available() && plan.include_preferences;
        let mini = c.preferences.mini_visible.is_some() && plan.include_mini;
        let recover = c.recoverable_frames > 0 && plan.include_recovered;
        let empty = c.projects == 0
            && c.indexed_threads == 0
            && c.memberships == 0
            && c.threads == 0
            && c.repaired_threads == 0
            && c.meetings == 0
            && !recover
            && !model
            && !mini
            && !preferences;
        area=area.child(div().font_weight(FontWeight::MEDIUM).child(summary(c)))
            .child(muted(format!("已存在 {} 项，同标识冲突 {} 项，均不覆盖。跳过 {} 项，隐藏 {} 处疑似敏感原文。",c.duplicates,c.conflicts,c.skipped,c.masked),cx))
            .children(self.migration_report(idle,cx))
            .when(c.damaged_visuals>0,|d|d.child(muted(format!("{} 份画面记录损坏或归属不符。原件保留在旧目录，修复后可重新导入完整版本。",c.damaged_visuals),cx)))
            .when(c.recoverable_frames>0,|d|d.child(muted(format!("可从截断文件的开头恢复 {} 帧完整文字。另存只读副本，附原文件大小和 SHA-256 供核对。",c.recoverable_frames),cx))
                .child(Button::new("migration-recover").ghost().label(if recover{"已选恢复副本 · 点击取消"}else{"同时恢复完整帧文字"})
                    .on_click(cx.listener(|s,_,_,cx| {
                        if let Some(plan) = s.studio.migration.preview.as_mut() {
                            plan.include_recovered = !plan.include_recovered;
                            cx.notify();
                        }
                    }))))
            .child(muted("只复制用户与助手正文、会话标签及分组、核对过来源的旧摘要、转写原稿与校订稿、纪要、画面识别文字与说明和正式录制文件。排除截图、回收站、工具记录、附件、临时音频、参考笔记及密钥配置。文本和媒体可能含私人信息，将以明文保存在本机。继续对话时历史内容可能发送给你选择的模型。",cx));
        if c.preferences.available() {
            area = area
                .child(muted(
                    format!(
                        "可恢复偏好 · {}。仅补空白项，保持后台摘要、独立视觉分析和自动授权关闭。",
                        c.preferences.summary()
                    ),
                    cx,
                ))
                .child(
                    Button::new("migration-preferences")
                        .ghost()
                        .label(if preferences {
                            "已选偏好 · 点击取消"
                        } else {
                            "同时恢复以上偏好"
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(plan) = s.studio.migration.preview.as_mut() {
                                plan.include_preferences = !plan.include_preferences;
                                cx.notify();
                            }
                        })),
                );
        }
        if let Some(visible) = c.preferences.mini_visible {
            area = area
                .child(muted(
                    if visible {
                        "旧目录没有隐藏标记，旧版默认显示 Mini 小猫。选中后下次启动时显示。"
                    } else {
                        "旧版已隐藏 Mini 小猫。选中后下次启动时隐藏。"
                    },
                    cx,
                ))
                .child(
                    Button::new("migration-mini")
                        .ghost()
                        .label(if mini {
                            "已选 Mini 偏好 · 点击取消"
                        } else {
                            "恢复 Mini 显示偏好"
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(plan) = s.studio.migration.preview.as_mut() {
                                plan.include_mini = !plan.include_mini;
                                cx.notify();
                            }
                        })),
                );
        }
        if let Some((base, name)) = &c.connection
            && can_model
        {
            area = area
                .child(muted(
                    format!("可选本机模型 · {name} · {base}。重启后生效，不导入密钥。"),
                    cx,
                ))
                .child(
                    Button::new("migration-model")
                        .ghost()
                        .label(if model {
                            "已选本机模型 · 点击取消"
                        } else {
                            "同时导入本机模型设置"
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.studio.migration.include_model = !s.studio.migration.include_model;
                            cx.notify();
                        })),
                );
        } else {
            area = area.child(muted(
                "保留当前连接。仅空白配置可导入旧版兼容的本机模型。",
                cx,
            ));
        }
        area.child(
            h_flex()
                .flex_wrap()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("migration-cancel")
                        .ghost()
                        .label(if plan.only.is_some() {
                            "返回完整清单"
                        } else {
                            "取消预检"
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            let m = &mut s.studio.migration;
                            m.preview = m.report.previous.take();
                            m.status.clear();
                            m.report.export_status.clear();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("migration-confirm")
                        .primary()
                        .label(if plan.only.is_some() {
                            "仅导入此项"
                        } else {
                            "确认导入"
                        })
                        .disabled(!idle || empty)
                        .on_click(cx.listener(|s, _, _, cx| {
                            if !s.migration_idle() {
                                return;
                            }
                            let include =
                                s.studio.migration.include_model && s.model_slot_empty(cx);
                            if let Some(plan) = s.studio.migration.preview.take() {
                                s.start_migration(Action::Confirm(Box::new(plan), include), cx);
                            }
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::{Page, Store};
    use gpui_kit::{
        App, AppContext, InputEvent, MouseMoveEvent, ScrollDelta, ScrollEvent, TestAppContext,
        Window, point, px, test::TestWindowExt,
    };

    fn click(w: &mut Window, cx: &mut App, id: &'static str) {
        w.render_frame(cx);
        let button = w.find(id).bounds();
        let viewport = w.viewport_size();
        if button.bottom() > viewport.height || button.top() < px(95.) {
            let position = point(viewport.width * 0.6, viewport.height / 2.);
            w.dispatch_event(
                MouseMoveEvent {
                    position,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            w.render_frame(cx);
            w.dispatch_event(
                ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), position.y - button.center().y)),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            w.render_frame(cx);
        }
        assert!(w.find(id).visible(), "{id}");
        w.click(id, cx);
    }

    #[gpui_kit::test]
    fn opt_in_recovery_is_available_without_a_recording_or_a_transcript(cx: &mut TestAppContext) {
        use std::fs;
        let root = crate::store::private_test_dir();
        let archive = root.path().canonicalize().unwrap().join("fixture");
        let source = archive.join("meetings/meeting01");
        fs::create_dir_all(&source).unwrap();
        let at = "2026-12-12T12:00:00Z";
        let meta =
            serde_json::json!({"id":"meeting01","title":"Fixture","started_at":at,"status":"done"});
        let frame = serde_json::json!({"meetingId":"meeting01","recordingId":"r","frameId":"f","timeMs":1000,
            "width":16,"height":12,"mime":"image/png","sha256":"b".repeat(64),"status":"completed",
            "model":"fixture","profileId":"internal","endpoint":"https://fixture.invalid","analyzedAt":at,
            "recognizedText":"画面文字","description":"","uncertainties":[]});
        fs::write(source.join("meta.json"), meta.to_string()).unwrap();
        let original = format!("[{frame},");
        let file = source.join("visual-evidence.json");
        fs::write(&file, &original).unwrap();
        let (window, app) = crate::tests::fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(Store::open(&root.path().join("native")).unwrap());
                s.page(Page::Settings, w, cx);
            });
            click(w, cx, "settings-general");
            click(w, cx, "migration-pick");
        })
        .unwrap();
        cx.simulate_path_prompt_response(|_| Some(vec![archive.clone()]));
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            let m = &app.read(cx).studio.migration;
            let plan = m.preview.as_ref().unwrap();
            assert_eq!(plan.counts.meetings, 0);
            assert_eq!(plan.counts.recoverable_frames, 1);
            assert!(!plan.include_recovered);
            click(w, cx, "migration-recover");
            assert!(
                app.read(cx)
                    .studio
                    .migration
                    .preview
                    .as_ref()
                    .unwrap()
                    .include_recovered
            );
            click(w, cx, "migration-confirm");
        })
        .unwrap();
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            assert_eq!(s.studio.meetings.len(), 1, "{}", s.studio.migration.status);
            assert!(s.studio.meetings[0].detail.contains("部分恢复"));
            assert_eq!(fs::read_to_string(file).unwrap(), original);
        });
    }

    #[gpui_kit::test]
    fn mixed_result_keeps_its_list_after_a_confirmed_single_retry(cx: &mut TestAppContext) {
        use serde_json::json;
        use std::fs;
        let root = crate::store::private_test_dir();
        let backup = root.path().canonicalize().unwrap().join("backup");
        let threads = backup.join("threads");
        fs::create_dir_all(&threads).unwrap();
        let at = "2026-12-12T12:00:00Z";
        let records = |restored: bool| {
            let rows:Vec<_>=(1..=5).map(|i| {
                let id=format!("test{i}");
                let mut row=json!({"id":id,"alias":format!("合成记录{i}"),"created_at":at,"updated_at":at});
                if i==5 && !restored {row["trashed_at"]=json!(at);}
                fs::write(threads.join(format!("{id}.json")),json!({"messages":[
                    {"thread_id":id,"id":"u","role":"user","created_at":at,"content":"合成问题"}
                ]}).to_string()).unwrap();
                row
            }).collect();
            fs::write(
                threads.join("index.json"),
                json!({"threads":rows}).to_string(),
            )
            .unwrap();
        };
        records(false);
        let (window, app) = crate::tests::fixture(cx, false);
        cx.simulate_window_resize(window, gpui_kit::size(px(1120.), px(2200.)));
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(Store::open(&root.path().join("native")).unwrap());
                s.page(Page::Settings, w, cx);
            });
            click(w, cx, "settings-general");
            click(w, cx, "migration-pick");
        })
        .unwrap();
        cx.simulate_path_prompt_response(|_| Some(vec![backup.clone()]));
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| click(w, cx, "migration-confirm"))
            .unwrap();
        cx.run_until_parked();
        records(true);
        cx.update_window(window, |_, w, cx| {
            assert_eq!(
                app.read(cx)
                    .local
                    .as_ref()
                    .unwrap()
                    .list("", false)
                    .unwrap()
                    .len(),
                4
            );
            assert!(!app.read(cx).studio.migration.report.show_titles);
            click(w, cx, "migration-titles");
            assert!(app.read(cx).studio.migration.report.show_titles);
            click(w, cx, "migration-next");
            w.render_frame(cx);
            assert!(w.find(("migration-retry", 4usize)).visible());
            w.click(("migration-retry", 4usize), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            let m = &app.read(cx).studio.migration;
            assert_eq!(m.preview.as_ref().unwrap().counts.rows.len(), 1);
            assert!(m.report.show_titles);
            assert_eq!(
                m.preview.as_ref().unwrap().counts.rows[0].local_title(),
                Some("合成记录5")
            );
            click(w, cx, "migration-titles");
            assert!(!app.read(cx).studio.migration.report.show_titles);
            assert_eq!(
                app.read(cx)
                    .local
                    .as_ref()
                    .unwrap()
                    .list("", false)
                    .unwrap()
                    .len(),
                4
            );
            click(w, cx, "migration-confirm");
        })
        .unwrap();
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            let (_, rows, _) = s.studio.migration.report_rows().unwrap();
            assert_eq!(rows.len(), 5);
            assert!(rows.iter().all(|row| row.status(false) == "已导入"));
            assert_eq!(s.local.as_ref().unwrap().list("", false).unwrap().len(), 5);
        });
        cx.update_window(window, |_, w, cx| {
            click(w, cx, "migration-titles");
            assert!(app.read(cx).studio.migration.report.show_titles);
            click(w, cx, "migration-pick");
        })
        .unwrap();
        cx.simulate_path_prompt_response(|_| Some(vec![backup.clone()]));
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            assert!(s.studio.migration.preview.is_some());
            assert!(!s.studio.migration.report.show_titles);
        });
    }

    #[gpui_kit::test]
    fn archive_picker_requires_separate_confirmation_in_settings(cx: &mut TestAppContext) {
        use std::fs;
        let root = crate::store::private_test_dir();
        let archive = root.path().canonicalize().unwrap().join("fixture");
        let threads = archive.join("threads");
        fs::create_dir_all(&threads).unwrap();
        fs::write(
            archive.join("config.json"),
            r#"{"summoner":{"conversation_font_size":"large","send_shortcut":"Cmd+Enter"},"llm":{"reasoning_effort":"high","auxiliary_reasoning_effort":"none"}}"#,
        )
        .unwrap();
        fs::write(threads.join("index.json"), r#"{"threads":[{"id":"fixture","alias":"演示对话","created_at":"2026-10-12T10:00:00Z","updated_at":"2026-10-12T10:00:01Z"}]}"#).unwrap();
        fs::write(threads.join("fixture.json"), r#"{"messages":[{"thread_id":"fixture","id":"turn1","role":"user","content":"整理待办","created_at":"2026-10-12T10:00:00Z"},{"thread_id":"fixture","id":"turn2","role":"assistant","content":"请核对清单","created_at":"2026-10-12T10:00:01Z"}]}"#).unwrap();
        let (window, app) = crate::tests::fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(Store::open(&root.path().join("native")).unwrap());
                s.page(Page::Settings, w, cx);
            });
            click(w, cx, "settings-general");
        })
        .unwrap();
        for action in ["migration-cancel", "migration-confirm"] {
            cx.update_window(window, |_, w, cx| click(w, cx, "migration-pick"))
                .unwrap();
            assert!(cx.did_prompt_for_paths());
            cx.simulate_path_prompt_response(|options| {
                assert!(options.directories && !options.files && !options.multiple);
                Some(vec![archive.clone()])
            });
            cx.run_until_parked();
            cx.update_window(window, |_, w, cx| {
                let state = app.read(cx);
                let m = &state.studio.migration;
                assert!(m.preview.is_some(), "{}", m.status);
                assert!(
                    state
                        .local
                        .as_ref()
                        .unwrap()
                        .list("", false)
                        .unwrap()
                        .is_empty()
                );
                assert!(!m.preview.as_ref().unwrap().include_preferences);
                let plan = m.preview.as_ref().unwrap();
                assert_eq!(plan.counts.preferences.mini_visible, Some(true));
                assert!(!plan.include_mini);
                click(w, cx, "migration-preferences");
                assert!(
                    !app.read(cx)
                        .studio
                        .migration
                        .preview
                        .as_ref()
                        .unwrap()
                        .include_mini
                );
                click(w, cx, "migration-mini");
                click(w, cx, action);
            })
            .unwrap();
            cx.run_until_parked();
            app.read_with(cx, |s, _| {
                let m = &s.studio.migration;
                assert!(!m.busy() && m.preview.is_none(), "{}", m.status);
                assert_eq!(s.plain_enter, action != "migration-confirm");
                assert_eq!(
                    s.local
                        .as_ref()
                        .unwrap()
                        .get("mini_visible")
                        .unwrap()
                        .as_deref(),
                    (action == "migration-confirm").then_some("1")
                );
                assert!(s.studio.mini.is_none() && !s.studio.opening_mini);
                assert_eq!(
                    s.client.conversation_font_size == "large",
                    action == "migration-confirm"
                );
                assert_eq!(
                    s.local.as_ref().unwrap().reasoning_efforts().unwrap(),
                    if action == "migration-confirm" {
                        (
                            crate::inference::Effort::High,
                            crate::inference::Effort::None,
                        )
                    } else {
                        (
                            crate::inference::Effort::Medium,
                            crate::inference::Effort::Low,
                        )
                    }
                );
                let count = s.local.as_ref().unwrap().list("", false).unwrap().len();
                assert_eq!(
                    count,
                    usize::from(action == "migration-confirm"),
                    "{}",
                    m.status
                );
            });
        }
        // A previous release may already have imported the conversation.
        // The button must be usable for missing metadata alone.
        fs::write(threads.join("index.json"), r#"{"threads":[{"id":"fixture","alias":"演示对话","created_at":"2026-10-12T10:00:00Z","updated_at":"2026-10-12T10:00:01Z","user_tags":["我的标签"]}]}"#).unwrap();
        cx.update_window(window, |_, w, cx| click(w, cx, "migration-pick"))
            .unwrap();
        cx.simulate_path_prompt_response(|_| Some(vec![archive]));
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            let plan = app.read(cx).studio.migration.preview.as_ref().unwrap();
            assert_eq!(plan.counts.indexed_threads, 1);
            assert_eq!(plan.counts.threads, 0);
            click(w, cx, "migration-confirm");
        })
        .unwrap();
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.list("我的标签", false).unwrap().len(), 1);
            assert_eq!(db.list("", false).unwrap().len(), 1);
        });
    }
}
