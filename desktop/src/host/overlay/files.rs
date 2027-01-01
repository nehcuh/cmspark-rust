//! A picker response and its worker both belong to one quick draft. Keep the
//! old selection until a whole replacement has been validated.
use super::*;
use crate::{mini::chat::Files, store::host_config::UploadLimits};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

const CHANGED: &str = "对话、附件或限额已变化，请重新选择文件。";

pub(super) struct Import {
    stop: Arc<AtomicBool>,
}

impl Drop for Import {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[derive(PartialEq)]
struct Target {
    token: Uuid,
    thread: String,
    previous: Option<Uuid>,
    directory: PathBuf,
    limits: UploadLimits,
}

pub(crate) fn prepare(
    paths: &[PathBuf],
    directory: &std::path::Path,
    limits: UploadLimits,
    stop: &AtomicBool,
) -> Result<Files> {
    let mut parsed = uploads::read_quick_files(paths, directory, limits, stop)?;
    let parts = std::mem::take(&mut parsed.parts);
    let digest = parsed.digest.clone();
    let (names, background, pictures) = parsed.into_content();
    Ok(Files {
        parts,
        names,
        background,
        pictures,
        digest,
        limits,
        selection: Uuid::new_v4(),
    })
}

impl Overlay {
    fn files_owner(&self, cx: &App) -> Option<Entity<Workspace>> {
        if !self.quick
            || self.waiting
            || self.projects.is_some()
            || self.voice.is_some()
            || !self.owns(cx)
            || self.running(cx)
        {
            return None;
        }
        let owner = self.workspace.upgrade()?;
        let app = owner.read(cx);
        if app.studio.migration.busy() || app.studio.quick.thread != self.thread {
            return None;
        }
        Some(owner)
    }

    fn files_target(&self, cx: &App) -> Result<Target> {
        let owner = self.files_owner(cx).ok_or(CHANGED)?;
        let app = owner.read(cx);
        let db = app.local.as_ref().ok_or("请先打开工作区。")?;
        Ok(Target {
            token: self.token,
            thread: self.thread.clone(),
            previous: app.studio.quick.files.as_ref().map(|files| files.selection),
            directory: db
                .directory()
                .map_err(|_| "无法核对本机数据目录。")?
                .to_owned(),
            limits: db.upload_limits()?,
        })
    }

    pub(super) fn remove_file(&mut self, version: Uuid, index: usize, cx: &mut Context<Self>) {
        if self.input_busy() {
            return;
        }
        let Some(owner) = self.files_owner(cx) else {
            return;
        };
        owner.update(cx, |app, cx| {
            if Files::remove(&mut app.studio.quick.files, version, index) {
                app.checkpoint_mini_later(cx);
                cx.notify();
            }
        });
        self.error.clear();
        cx.notify();
    }

    pub(super) fn clear_files(&mut self, cx: &mut Context<Self>) {
        if self.input_busy() {
            return;
        }
        let Some(owner) = self.files_owner(cx) else {
            return;
        };
        owner.update(cx, |app, cx| {
            app.studio.quick.files = None;
            app.checkpoint_mini_later(cx);
            cx.notify();
        });
        self.error.clear();
        cx.notify();
    }

    pub(super) fn choose_files(&mut self, cx: &mut Context<Self>) {
        if self.input_busy() || self.files_owner(cx).is_none() {
            return;
        }
        let target = match self.files_target(cx) {
            Ok(target) => target,
            Err(error) => {
                self.error = error;
                cx.notify();
                return;
            }
        };
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(
                if target.previous.is_some() {
                    "替换附件"
                } else {
                    "添加附件"
                }
                .into(),
            ),
        });
        let stop = Arc::new(AtomicBool::new(false));
        self.import = Some(Import { stop: stop.clone() });
        self.error.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match selection.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => {
                    let current = this
                        .read_with(cx, |view, cx| {
                            !stop.load(Ordering::Acquire)
                                && view.files_target(cx).as_ref() == Ok(&target)
                        })
                        .unwrap_or(false);
                    if !current {
                        Err(CHANGED.to_owned())
                    } else {
                        let directory = target.directory.clone();
                        let limits = target.limits;
                        let cancel = stop.clone();
                        cx.background_executor()
                            .spawn(async move { prepare(&paths, &directory, limits, &cancel) })
                            .await
                            .map(Some)
                    }
                }
                Ok(Ok(_)) => Ok(None),
                _ => Err("无法打开文件选择器，请重试。".into()),
            };
            let _ = this.update(cx, |view, cx| {
                if view
                    .import
                    .as_ref()
                    .is_none_or(|job| !Arc::ptr_eq(&job.stop, &stop))
                {
                    return;
                }
                view.import = None;
                match result {
                    Ok(None) => {}
                    Err(error) => view.error = error,
                    Ok(Some(files)) => {
                        if view.files_target(cx).as_ref() == Ok(&target)
                            && let Some(owner) = view.workspace.upgrade()
                        {
                            owner.update(cx, |app, cx| {
                                app.studio.quick.attach(files);
                                app.checkpoint_mini_later(cx);
                                cx.notify();
                            });
                            view.error.clear();
                        } else {
                            view.error = CHANGED.into();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{PathBuf, Store};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn quick_picker_replaces_only_complete_selections_for_the_original_draft(
        cx: &mut TestAppContext,
    ) {
        let fixture = crate::execution::fixture_project();
        let root = fixture.path().canonicalize().unwrap();
        let first = root.join("notes.md");
        let second = root.join("table.csv");
        std::fs::write(&first, "记录").unwrap();
        std::fs::write(&second, "a,b").unwrap();
        let (_, app) = crate::tests::fixture(cx, false);
        cx.update(|cx| {
            app.update(cx, |s, cx| {
                s.local = Some(Store::open(&root.join("database")).unwrap());
                s.chosen = "fixture".into();
                crate::mini::chat::open(s, cx);
            })
        });
        cx.run_until_parked();
        let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        let click = |cx: &mut TestAppContext, id: &'static str| {
            cx.update_window(window, |_, w, cx| {
                w.render_frame(cx);
                w.click(id, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        let select = |cx: &mut TestAppContext, paths: Option<Vec<PathBuf>>| {
            assert!(cx.did_prompt_for_paths());
            cx.simulate_path_prompt_response(|options| {
                assert!(options.files && !options.directories && options.multiple);
                paths.clone()
            });
            cx.run_until_parked();
        };
        click(cx, "quick-attach");
        select(cx, Some(vec![first.clone(), second.clone()]));
        let original = app.read_with(cx, |s, _| {
            let files = s.studio.quick.files.as_ref().unwrap();
            assert_eq!(files.names, ["notes.md", "table.csv"]);
            assert_eq!(files.digest.len(), 64);
            assert!(files.background.contains("记录") && files.background.contains("a,b"));
            files.selection
        });
        for paths in [None, Some(vec![first, root.join("missing.txt")])] {
            click(cx, "quick-attach");
            select(cx, paths);
            app.read_with(cx, |s, _| {
                assert_eq!(s.studio.quick.files.as_ref().unwrap().selection, original)
            });
        }
        click(cx, "quick-attach");
        select(cx, Some(vec![second.clone()]));
        app.read_with(cx, |s, _| {
            let files = s.studio.quick.files.as_ref().unwrap();
            assert_eq!(files.names, ["table.csv"]);
            assert_ne!(files.selection, original);
        });
        click(cx, "quick-clear-files");
        assert!(app.read_with(cx, |s, _| s.studio.quick.files.is_none()));
        click(cx, "quick-attach");
        cx.update(|cx| app.update(cx, |s, _| s.studio.quick.thread = "different".into()));
        select(cx, Some(vec![second]));
        assert!(app.read_with(cx, |s, _| s.studio.quick.files.is_none()));
        // GPUI holds the window past TempDir's lifetime. Release the SQLite
        // handle before Windows tries to remove the fixture directory.
        cx.update(|cx| app.update(cx, |s, _| s.local = None));
    }

    #[gpui_kit::test]
    fn quick_files_survive_remote_denial_and_send_once_to_local_with_project(
        cx: &mut TestAppContext,
    ) {
        use crate::{
            inference::{Provider, tests::serve},
            mini::chat::open,
        };
        use std::{
            io::Write,
            time::{Duration, Instant},
        };
        let fixture = crate::execution::fixture_project();
        let root = fixture.path().canonicalize().unwrap();
        let path = root.join("brief.md");
        std::fs::write(&path, "只在本次请求可见").unwrap();
        let (main, app) = crate::tests::fixture(cx, false);
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = Store::open(&root.join("database")).unwrap();
                db.quick_create_project("研究计划", 0).unwrap();
                s.local = Some(db);
                s.select_provider(Provider::OpenAi, w, cx);
                s.base
                    .update(cx, |b, cx| b.set_value("https://example.test/v1", w, cx));
                s.address_changed(w, cx);
                s.key
                    .update(cx, |k, cx| k.set_value("synthetic-credential", w, cx));
                s.model
                    .update(cx, |m, cx| m.set_value("remote-test", w, cx));
                s.toggle_approval(w, cx);
                s.settings(true, w, cx);
                assert_eq!(s.active_endpoint().unwrap().provider(), Provider::OpenAi);
                open(s, cx);
            })
        })
        .unwrap();
        cx.run_until_parked();
        let click = |cx: &mut TestAppContext, id: &'static str| {
            let h = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
            cx.update_window(h, |_, w, cx| {
                w.render_frame(cx);
                w.click(id, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        click(cx, "quick-project");
        click(cx, "quick-project-row-0");
        click(cx, "quick-attach");
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        cx.run_until_parked();
        click(cx, "overlay-send");
        let prompt = cx.pending_prompt().unwrap().1;
        assert!(prompt.contains("brief.md") && prompt.contains("example.test"));
        assert!(!prompt.contains("只在本次请求可见") && !prompt.contains(root.to_str().unwrap()));
        cx.simulate_prompt_answer("保留草稿");
        cx.run_until_parked();
        click(cx, "overlay-return");
        app.read_with(cx, |s, _| {
            assert!(s.studio.quick.thread.is_empty());
            assert!(s.studio.quick.files.is_some());
            assert!(s.studio.quick.project.is_some());
            assert!(
                s.local
                    .as_ref()
                    .unwrap()
                    .list("", false)
                    .unwrap()
                    .is_empty()
            );
        });
        std::fs::write(&path, "已经变化的原件").unwrap();
        let (base, server) = serve(|socket, _, body| {
            let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let text = payload["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap();
            assert_eq!(text.matches("只在本次请求可见").count(), 1);
            assert!(text.contains("brief.md"));
            assert!(!text.contains("已经变化的原件") && !text.contains("研究计划"));
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n").unwrap();
        });
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.select_provider(Provider::Local, w, cx);
                s.base.update(cx, |b, cx| b.set_value(base, w, cx));
                s.model.update(cx, |m, cx| m.set_value("local-test", w, cx));
                s.settings(true, w, cx);
                if let (Some(db), Some(receiver)) = (&s.local, s.current_receiver()) {
                    let _ = db.grant_receiver_category(
                        &receiver,
                        crate::store::taints::DataCategory::LocalFilesDisclosure,
                    );
                }
                assert_eq!(s.active_endpoint().unwrap().provider(), Provider::Local);
                open(s, cx);
            })
        })
        .unwrap();
        // Use the GPUI test scheduler's thread for foreground event delivery.
        let (tx, rx) = async_channel::bounded(16);
        let main_tx = cx.update(|cx| app.update(cx, |s, _| std::mem::replace(&mut s.tx, tx)));
        cx.run_until_parked();
        click(cx, "overlay-send");
        assert!(!app.read_with(cx, |s, _| s.studio.quick.thread.is_empty()));
        let start = Instant::now();
        while app.read_with(cx, |s, _| s.busy()) {
            while let Ok(event) = rx.try_recv() {
                main_tx.try_send(event).unwrap();
            }
            cx.run_until_parked();
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
        server.join().unwrap();
        app.read_with(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            let chat = &s.studio.quick;
            let row = db.host_id(&chat.thread, false).unwrap();
            let history = db.host_history(row).unwrap();
            assert_eq!(
                db.quick_project(&chat.thread).unwrap().unwrap().1,
                "研究计划"
            );
            assert_eq!(history["messages"][1]["content"], "ok");
            assert!(history.to_string().contains("brief.md"));
            assert!(!history.to_string().contains("只在本次请求可见"));
            assert!(chat.files.is_none() && chat.project.is_none() && s.quick_scope(cx).is_ok());
        });
        cx.update(|cx| app.update(cx, |s, _| s.local = None));
    }
}
