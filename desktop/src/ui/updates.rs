use super::*;
use crate::updates as releases;

impl Workspace {
    fn check_updates(&mut self, cx: &mut Context<Self>) {
        if self.local.is_none() || self.updates.downloading() {
            return;
        }
        let Some(ticket) = self.updates.start() else {
            self.updates.cancel();
            cx.notify();
            return;
        };
        let (tx, rx) = async_channel::bounded(1);
        let cancel = ticket.clone();
        let launched = std::thread::Builder::new()
            .name("native-release-check".into())
            .spawn(move || {
                let _ = tx.send_blocking(releases::check(&cancel));
            });
        if launched.is_err() {
            self.updates
                .finish(&ticket, Err("无法启动版本检查，请稍后重试。".into()));
        } else {
            cx.spawn(async move |this, cx| {
                let result = rx
                    .recv()
                    .await
                    .unwrap_or_else(|_| Err("版本检查中断，请稍后重试。".into()));
                let _ = this.update(cx, |s, cx| {
                    s.updates.finish(&ticket, result);
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn updates_view(&self, cx: &Context<Self>) -> Div {
        let busy = self.updates.busy();
        let stale = busy || self.updates.error.is_some();
        let mut card = v_flex()
            .w_full()
            .gap_2()
            .child(div().bg(cx.theme().border).h_px().my_2())
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_2()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(releases::build_label()),
                    )
                    .child(
                        Button::new("check-native-release")
                            .small()
                            .ghost()
                            .disabled(self.updates.downloading())
                            .label(if busy { "取消检查" } else { "检查更新" })
                            .on_click(cx.listener(|s, _, _, cx| s.check_updates(cx))),
                    ),
            )
            .child(muted(
                "手动查询 GitHub 公开发布信息，不会自动下载或替换应用。",
                cx,
            ));
        if busy {
            card = card.child(muted("正在查询正式版本…", cx));
        }
        if let Some(error) = &self.updates.error {
            card = card.child(muted(error.clone(), cx));
        }
        let mut actions = h_flex().gap_2().flex_wrap().child(
            Button::new("native-releases-page")
                .ghost()
                .small()
                .label("查看 GitHub 发布页")
                .on_click(cx.listener(|s, _, _, cx| cx.open_url(&s.updates.page()))),
        );
        if let Some(last) = &self.updates.last {
            let summary = last.summary();
            card = card.child(muted(
                if stale {
                    format!("上次检查 · {summary}")
                } else {
                    summary
                },
                cx,
            ));
            if !stale && let Some(checksum) = last.checksum() {
                actions = actions.child(
                    Button::new("native-release-checksum")
                        .ghost()
                        .small()
                        .label("复制 GitHub SHA-256")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.notice = if clipboard::copy_text(&checksum, cx) {
                                "已复制 GitHub 提供的摘要和文件名，请自行核对下载文件。"
                            } else {
                                clipboard::RETRY
                            }
                            .into();
                            cx.notify();
                        })),
                );
            }
        }
        #[cfg(feature = "native-runtime")]
        {
            card = self.show_package(card, cx);
        }
        card.child(actions)
    }
}

#[cfg(feature = "native-runtime")]
impl Workspace {
    fn show_package(&self, mut card: Div, cx: &Context<Self>) -> Div {
        let Some(package) = self.updates.package() else {
            return card;
        };
        let label = if self.updates.downloading() {
            "取消下载"
        } else {
            "保存独立版 ZIP…"
        };
        card = card.child(
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_2()
                .justify_between()
                .child(muted(
                    format!(
                        "GitHub · {} · {} · {:.1} MiB",
                        releases::REPOSITORY,
                        package.name,
                        package.size as f64 / 1048576.0
                    ),
                    cx,
                ))
                .child(
                    Button::new("save-native-package")
                        .small()
                        .label(label)
                        .on_click(cx.listener(|s, _, _, cx| s.download_release(cx))),
                ),
        );
        if !self.updates.download.message.is_empty() {
            card = card.child(muted(self.updates.download.message.clone(), cx));
        }
        card
    }

    fn download_release(&mut self, cx: &mut Context<Self>) {
        use releases::download::Job;
        if let Some(job) = self.updates.download.active.as_ref() {
            job.cancel();
            self.updates.download.message = "正在取消下载…".into();
            cx.notify();
            return;
        }
        if self.local.is_none() {
            return;
        }
        let Some(package) = self.updates.package() else {
            return;
        };
        let Some(home) = std::env::home_dir() else {
            self.updates.download.message = "找不到本机用户目录。".into();
            cx.notify();
            return;
        };
        let picker = cx.prompt_for_new_path(&home, Some(&package.name));
        let job = Arc::new(Job::default());
        self.updates.download.active = Some(job.clone());
        self.updates.download.message = "请选择新的 .zip 文件。".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let selected = picker.await;
            let result: Result<()> = async {
                let path = match selected {
                    Ok(Ok(Some(path))) => path,
                    Ok(Ok(None)) => return Err("已取消下载。".into()),
                    _ => return Err("无法选择保存路径。".into()),
                };
                this.update(cx, |s, cx| {
                    s.updates.download.message = "正在复核 GitHub 发布信息…".into();
                    cx.notify();
                })
                .map_err(|_| "已取消下载。")?;
                enum Event {
                    Progress(u64),
                    Done(Result<()>),
                }
                // At most one message per percentage point, then a single result.
                let (tx, rx) = async_channel::bounded(101);
                let size = package.size;
                let cancel = job.clone();
                std::thread::Builder::new()
                    .name("native-package-download".into())
                    .spawn(move || {
                        let result = package.save(&path, &cancel, |received| {
                            let _ = tx.try_send(Event::Progress(received));
                        });
                        let _ = tx.send_blocking(Event::Done(result));
                    })
                    .map_err(|_| "无法启动下载，请稍后重试。")?;
                while let Ok(event) = rx.recv().await {
                    let received = match event {
                        Event::Progress(received) => received,
                        Event::Done(result) => return result,
                    };
                    if this
                        .update(cx, |s, cx| {
                            s.updates.download.message = if received == size {
                                "下载完成，正在校验 SHA-256 和独立版目录…".into()
                            } else {
                                format!(
                                    "已下载 {}% · {:.1} / {:.1} MiB",
                                    received * 100 / size,
                                    received as f64 / 1048576.0,
                                    size as f64 / 1048576.0
                                )
                            };
                            cx.notify();
                        })
                        .is_err()
                    {
                        job.cancel();
                        return Err("已取消下载。".into());
                    }
                }
                Err("下载中断，请重新检查更新。".into())
            }
            .await;
            let _ = this.update(cx, |s, cx| {
                s.updates.download.active = None;
                s.updates.download.message = match result {
                    Ok(()) => {
                        "已保存 ZIP 并核对 SHA-256。尚未安装，请在打开前另行核对签名。".into()
                    }
                    Err(message) => message,
                };
                cx.notify();
            });
        })
        .detach();
    }
}
