use super::*;
use crate::host::wire::PORT;

impl Workspace {
    pub(super) fn quick_pair(&mut self, cx: &mut Context<Self>) {
        let note = match self.pair_extension(cx) {
            Err(e) => e,
            Ok(()) => {
                let Some(server) = &self.host.server else {
                    return;
                };
                cx.write_to_clipboard(ClipboardItem::new_string(server.pairing_key().to_owned()));
                if let Some(left) = server.expires_in() {
                    let seconds = left.as_secs() + u64::from(left.subsec_nanos() != 0);
                    if seconds >= 299 {
                        "配对码已复制。请在 5 分钟内粘贴到 CMspark 扩展侧栏。".into()
                    } else {
                        format!("配对码已复制。请在 {seconds} 秒内粘贴到 CMspark 扩展侧栏。")
                    }
                } else {
                    "配对码已复制。请粘贴到已绑定的 CMspark 扩展侧栏。".into()
                }
            }
        };
        self.host.status = note.clone();
        self.notice = note;
        cx.notify()
    }

    pub(super) fn host_view(&self, cx: &Context<Self>) -> Div {
        let host = &self.host;
        let running = host.server.is_some();
        let bound = host
            .server
            .as_ref()
            .is_some_and(|s| s.extension_id().is_some());
        let paired = host.peers.len();
        let description = if running && !bound {
            "等待粘贴 · 首次配对限时 5 分钟".into()
        } else if let Some(server) = &host.server {
            format!("仅本机 · 端口 {} · {} 个扩展已连接", server.port(), paired)
        } else {
            "未连接 · 仅限这台电脑".into()
        };
        let mut form = v_flex()
            .gap_3()
            .pt_5()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                h_flex().gap_2().child(badge("link", 0x258d80, cx)).child(
                    v_flex()
                        .gap_1()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("浏览器扩展"))
                        .child(muted(description, cx)),
                ),
            );
        if bound && self.connection_state.remote.is_some() {
            form=form.child(muted(format!("{} · 允许联网后，扩展发起的消息、附件、会话历史与所选资料会发到此模型。更换模型或配对码会撤销。",self.destination()),cx))
                .child(Button::new("host-remote").label(if self.host_remote(){"撤销扩展联网并停止任务"}else{"允许扩展本次使用此远程模型"}).on_click(cx.listener(|s,_,_,cx|s.toggle_host_remote(cx))));
        }
        if running && paired > 0 && self.connection_state.remote.is_none() {
            form = form.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .justify_between()
                    .child(muted(
                        format!(
                            "仅本次连接 · {} · {} · 使用脱敏摘要或最后 8 条摘录",
                            self.endpoint, self.chosen
                        ),
                        cx,
                    ))
                    .child(
                        Button::new("host-digest")
                            .label(if host.digests.enabled() {
                                "停止摘要、技能和专家归纳"
                            } else {
                                "允许本机摘要、技能和专家归纳"
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.enable_local_digests();
                                cx.notify();
                            })),
                    ),
            );
        }
        #[cfg(target_os = "macos")]
        if running && paired > 0 && host.tools && self.connection_state.remote.is_none() {
            let mut choices = h_flex().gap_2().flex_wrap();
            for (index, t) in crate::desktop::Target::ALL.into_iter().enumerate() {
                choices = choices.child(
                    Button::new(("host-app", index))
                        .small()
                        .label(t.label())
                        .when(host.apps.selected(t), |b| b.primary())
                        .on_click(cx.listener(move |s, _, _, cx| s.select_launch_target(t, cx))),
                );
            }
            form = form
                .child(muted(
                    "允许侧栏申请启动哪些应用？选择后仍需在本机确认。更改清单会撤销原授权。",
                    cx,
                ))
                .child(choices);
            if let Some((id, summary)) = self.app_review() {
                form = form.child(muted(summary, cx)).child(
                    h_flex()
                        .gap_2()
                        .child(Button::new("apps-deny").label("拒绝").on_click(
                            cx.listener(move |s, _, _, cx| s.confirm_launch(id, false, cx)),
                        ))
                        .child(
                            Button::new("apps-approve")
                                .label(host.apps.review_label())
                                .disabled(!self.app_approval_ready())
                                .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                    if w.is_window_active()
                                        && e.click_count() == 1
                                        && s.app_approval_ready()
                                    {
                                        s.confirm_launch(id, true, cx)
                                    }
                                })),
                        ),
                );
            } else if host.apps.owner().is_some() {
                form = form.child(
                    Button::new("apps-revoke")
                        .label("立即撤销启动授权")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.revoke_launch_grant();
                            cx.notify();
                        })),
                );
            }
        }
        if running {
            if paired > 0 {
                let granted = host.peers.iter().any(|p| host.env.enabled(*p));
                form = form.child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .justify_between()
                        .child(muted(
                            "仅允许指定扩展增删和更新本机变量。不会向它回传密钥。",
                            cx,
                        ))
                        .child(
                            Button::new("host-edit-vars")
                                .label(if granted {
                                    "关闭变量编辑"
                                } else {
                                    "允许编辑 5 分钟"
                                })
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.toggle_variable_edits();
                                    cx.notify();
                                })),
                        ),
                );
            }
            form = form.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("host-copy")
                            .primary()
                            .label("复制配对码")
                            .on_click(cx.listener(|s, _, _, cx| s.quick_pair(cx))),
                    )
                    .when(bound, |r| {
                        r.child(Button::new("host-rotate").label("撤销并换码").on_click(
                            cx.listener(|s, _, _, cx| {
                                if let Err(e) = s.close_host(true) {
                                    s.host.status = e;
                                }
                                s.notice.clear();
                                cx.notify();
                            }),
                        ))
                    })
                    .child(
                        Button::new("host-stop")
                            .ghost()
                            .label(if bound {
                                "关闭连接"
                            } else {
                                "取消配对"
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Err(e) = s.close_host(false) {
                                    s.host.status = e;
                                }
                                s.notice.clear();
                                cx.notify();
                            })),
                    ),
            );
            if bound {
                let local = self.local_host_tools();
                form=form.child(h_flex().justify_between().flex_wrap().gap_2()
                    .child(muted(if host.tools{"每次调用均需确认。关闭会停止获准申请工具的任务，保留纯文字子任务和独立快速操作。"}
                        else if local{"浏览器工具默认关闭，需本机模型支持工具调用。"}
                        else{"使用远程模型时不能开启浏览器工具。请先切换到本机模型。"},cx))
                    .child(Button::new("host-tools").disabled(!host.tools && !local).label(if host.tools{"关闭浏览器工具"}else{"启用逐次确认"}).on_click(cx.listener(|s,_,_,cx|{s.toggle_host_tools();cx.notify();}))));
            }
        } else {
            form=form.child(muted("点「配对」复制配对码，在 CMspark 扩展侧栏粘贴即可。配对后扩展可读写对话、切换模型和提交任务。请勿分享配对码。",cx))
                .child(h_flex().gap_2().flex_wrap()
                    .child(Button::new("host-pair").primary().label("配对").on_click(cx.listener(|s,_,_,cx|s.quick_pair(cx))))
                    .when(!host.extension.read(cx).value().is_empty(),|r|r.child(Button::new("host-reopen").label("连接已配对扩展").on_click(cx.listener(|s,_,_,cx|{
                        match s.reopen_host(cx){
                            Ok(())=>s.host.status="已开启，等待扩展自动重连。".into(),
                            Err(e)=>s.host.status=e
                        }
                        cx.notify();
                    }))))
                    .child(Button::new("host-advanced").ghost().label(if host.pair_advanced{"收起高级设置"}else{"高级设置"}).on_click(cx.listener(|s,_,_,cx|{
                        s.host.pair_advanced = !s.host.pair_advanced;
                        cx.notify();
                    }))));
            if host.pair_advanced {
                form = form
                    .child(muted(
                        "首次指定端口时可以留空。更换已绑定的扩展或端口时需填写 ID，原码将失效。",
                        cx,
                    ))
                    .child(Input::new(&host.extension).large())
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(Button::new("host-start").label("用主端口配对").on_click(
                                cx.listener(|s, _, _, cx| {
                                    match s.enable_host(PORT, cx) {
                                        Err(e) => s.host.status = e,
                                        Ok(()) => s.quick_pair(cx),
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(
                                Button::new("host-parallel")
                                    .ghost()
                                    .label("用备用端口配对")
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        match s.enable_host(PORT + 1, cx) {
                                            Err(e) => s.host.status = e,
                                            Ok(()) => s.quick_pair(cx),
                                        }
                                        cx.notify();
                                    })),
                            ),
                    );
            }
        }
        if (bound && paired > 0) || host.resume {
            let help = if running {
                "启动时只恢复连接，联网权限和浏览器工具仍需重新开启。"
            } else {
                "本次未恢复连接，下次启动会再试。"
            };
            form = form.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .justify_between()
                    .child(muted(help, cx))
                    .child(
                        Button::new("host-resume")
                            .label(if host.resume {
                                "取消启动时连接"
                            } else {
                                "启动时自动连接"
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Err(e) = s.set_host_resume(!s.host.resume) {
                                    s.host.status = e;
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        form.when(!host.status.is_empty(), |f| {
            f.child(muted(host.status.clone(), cx))
        })
    }
}
