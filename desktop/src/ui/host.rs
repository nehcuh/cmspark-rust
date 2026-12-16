use super::*;
mod outbound;
use crate::host::wire::PORT;
#[cfg(test)]
mod tests;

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
        self.announce_pairing(note);
        cx.notify()
    }

    fn extension_permissions(&self, bound: bool, cx: &Context<Self>) -> Div {
        let host = &self.host;
        let local = self.local_host_tools();
        let connected = bound && !host.peers.is_empty();
        let hint = if !bound {
            "先在下方配对 Chrome 扩展，再启用浏览器工具。"
        } else if !local {
            "远程模型可在下方单独开启逐次确认的网页阅读。自动操作仅限本机模型。"
        } else if !connected {
            "尚无扩展在线。请打开已配对的 Chrome 侧栏，等待连接。"
        } else if self.chosen.is_empty() {
            "请在「模型连接」选择支持工具调用的本机模型，点击「保存并返回对话」。"
        } else if host.cruise.tier() != crate::host::cruise::Tier::Off {
            "巡航只适用于本次连接中新发起的普通对话。关闭工具会停止相关任务。"
        } else if host.tools {
            "当前按次确认。可从 Chrome 侧栏的权限菜单申请巡航。"
        } else {
            "可先启用逐次确认，也可从 Chrome 侧栏申请巡航并在这里批准。"
        };
        let panel = super::studio::box_view(cx)
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(icon("globe").text_color(cx.theme().primary))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("浏览器工具")),
                    )
                    .child(
                        Button::new("host-tools")
                            .small()
                            .disabled(!(host.tools || (bound && local)))
                            .when(!host.tools && bound && local, |b| b.primary())
                            .label(if host.tools {
                                "关闭浏览器工具"
                            } else {
                                "启用逐次确认"
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.toggle_host_tools();
                                s.broadcast_cruise();
                                cx.notify();
                            })),
                    ),
            )
            .child(muted(hint, cx));
        let panel = self.cruise_controls(panel, cx);
        #[cfg(target_os = "macos")]
        let panel = panel.child(self.extension_launch(connected && local, cx));
        panel
    }

    fn cruise_controls(&self, mut panel: Div, cx: &Context<Self>) -> Div {
        use crate::host::cruise::Tier;
        let state = &self.host.cruise;
        if state.tier() != Tier::Off {
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(format!("{} · 仅本次连接", state.tier().label()))
                    .when(!state.active_sites().is_empty(), |p| {
                        p.child(muted(state.active_sites().join("、"), cx))
                    })
                    .child(
                        Button::new("cruise-revoke")
                            .small()
                            .label("恢复每次确认")
                            .on_click(cx.listener(|s, _, _, cx| s.stop_cruise(cx))),
                    ),
            );
        }
        if let Some((id, tier)) = state.review() {
            panel=panel.child(div().font_weight(FontWeight::SEMIBOLD)
                .child(format!("Chrome 申请「{}」",tier.label())))
                .child(muted(format!("本机模型 · {} · {}",self.chosen,self.endpoint),cx))
                .child(muted(format!("申请范围 · {}",state.review_scope()),cx))
                .child(muted("允许读取并留存网页摘录、观察控件、滚动、翻页、悬停、等待、同源导航和开关任务页。未限定站点时还可自动列出普通标签。",cx))
                .when(tier>=Tier::Full,|p|p.child(muted("还允许点击、拖放、选择和填写。未限定站点时可查找本对话。网页可能立即提交内容或更改数据。",cx)))
                .when(tier==Tier::Protocol,|p|p.child(muted("另允许用获批网页中可见的纯收件人链接打开邮件草稿（不发送），以及打开经过核验的跨站公开文档。不会授予任意脚本或系统命令权限。",cx)))
                .child(muted("请在申请后 90 秒内确认。仅适用于本次连接中新发起的普通本机模型对话，最长 8 小时或 300 次。切换模型、关闭工具、断开或新增连接即撤销。网页内容可能诱导误操作。",cx))
                .child(h_flex().gap_2().flex_wrap()
                    .child(Button::new("cruise-deny").label("拒绝").on_click(cx.listener(move|s,_,_,cx|s.review_cruise(id,false,cx))))
                    .child(Button::new("cruise-approve").primary().label(format!("批准{}",tier.label()))
                        .on_click(cx.listener(move|s,_,_,cx|s.review_cruise(id,true,cx)))));
        }
        panel
    }

    #[cfg(target_os = "macos")]
    fn extension_launch(&self, connected: bool, cx: &Context<Self>) -> Div {
        use crate::desktop::Target;
        let apps = &self.host.apps;
        let mut area = v_flex()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_2()
                    .child(icon("app-window").text_color(cx.theme().primary))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("允许扩展申请启动应用")),
            )
            .child(muted("这里管理 Chrome 侧栏可启动的应用。要选择其他 Mac 应用或点按控件，请回到主窗口，在输入框下点「应用」。",cx));
        if !connected || !self.host.tools {
            return area.child(muted(
                "连接扩展并点击「启用逐次确认」后，可在这里选择应用和确认启动申请。",
                cx,
            ));
        }
        let mut choices = h_flex().gap_2().flex_wrap();
        let mut restricted = false;
        let mut eligible = false;
        for (index, t) in Target::ALL.into_iter().enumerate() {
            let selected = apps.selected(t);
            let allowed = apps.allowed(t);
            restricted |= selected && !allowed;
            eligible |= allowed;
            let label = if !selected {
                t.label().to_owned()
            } else if !apps.enabled(t) {
                format!("{} · 已停用", t.label())
            } else if !allowed {
                format!("{} · 仅手动", t.label())
            } else {
                format!("{} · 可申请", t.label())
            };
            choices = choices.child(
                Button::new(("host-app", index))
                    .small()
                    .label(label)
                    .when(allowed, |b| b.primary().icon(icon("check")))
                    .tooltip(if selected {
                        "从本次清单移除"
                    } else {
                        "允许模型申请启动此应用"
                    })
                    .on_click(cx.listener(move |s, _, _, cx| s.select_launch_target(t, cx))),
            );
        }
        let review = self.app_review();
        let hint = if !self.launch_model_ready() {
            "请在「模型连接」选择本机模型并保存，再申请启动授权。"
        } else if review.is_some() || apps.owner().is_some() {
            "调整应用清单会取消待确认的请求并撤销原授权。"
        } else if eligible {
            "回到 Chrome 侧栏，刷新或重新打开「启动应用」。提交后请在 60 秒内回到这里确认。"
        } else {
            "选择允许本机模型申请启动的应用。选择后还需在侧栏提交申请并在这里确认。"
        };
        area = area.child(choices).child(muted(hint, cx));
        if restricted {
            area = area.child(muted("仅手动或已停用的应用不能申请启动。请在侧栏「应用」中启用并选择「允许模型申请启动」。", cx));
        }
        if let Some((id, summary)) = review {
            area = area.child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded(px(10.))
                    .bg(cx.theme().muted)
                    .child(div().text_size(px(13.)).child(summary))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(Button::new("apps-deny").label("拒绝").on_click(
                                cx.listener(move |s, _, _, cx| s.confirm_launch(id, false, cx)),
                            ))
                            .child(
                                Button::new("apps-approve")
                                    .primary()
                                    .label(apps.review_label())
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
                    ),
            );
        } else if apps.owner().is_some() {
            area = area.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .justify_between()
                    .child(muted("本次连接已获准无参数启动所选应用。", cx))
                    .child(
                        Button::new("apps-revoke")
                            .small()
                            .label("立即撤销启动授权")
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.revoke_launch_grant();
                                cx.notify();
                            })),
                    ),
            );
        }
        area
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
            .when(!host.pair_settings, |f| {
                f.pt_5().border_t_1().border_color(cx.theme().border)
            })
            .child(
                h_flex().gap_2().child(badge("link", 0x258d80, cx)).child(
                    v_flex()
                        .gap_1()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("浏览器扩展"))
                        .child(muted(description, cx)),
                ),
            )
            .when(host.outbound.task().is_some(), |form| {
                form.child(self.outbound_panel(cx))
            })
            .child(self.extension_permissions(bound, cx));
        if bound && self.connection_state.remote.is_some() {
            form=form.child(muted(format!("{} · 允许联网后，扩展发起的消息、附件、会话历史与所选资料会发到此模型。仅限一个在线侧栏。更换模型、换码、断开或增加连接即撤销。",self.destination()),cx))
                .child(Button::new("host-remote").label(if self.host_remote(){"撤销扩展联网并停止任务"}else{"允许扩展本次使用此远程模型"}).on_click(cx.listener(|s,_,_,cx|s.toggle_host_remote(cx))));
        }
        if bound && self.host_remote() {
            form = form.child(muted("可单独允许远程模型申请读取标签标题、来源站点、可见正文和控件。每次发送都要在侧栏核对接收方并确认。限当前连接的新对话轮次，不含截图、点击或本机文件。",cx))
                .child(Button::new("host-remote-read").label(if self.remote_read_enabled() {"撤销远程网页阅读并停止相关任务"} else {"允许申请远程网页阅读"}).on_click(cx.listener(|s,_,_,cx|s.toggle_remote_read(cx))));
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
                                cx.notify();
                            })),
                    ),
            );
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
        let form = form.when(host.outbound.task().is_none(), |f| {
            f.child(self.outbound_panel(cx))
        });
        form.when(!host.status.is_empty(), |f| {
            f.child(muted(host.status.clone(), cx))
        })
    }
}
