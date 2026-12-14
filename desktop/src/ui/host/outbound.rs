use super::*;
use crate::host::outbound::ClientKind;

impl Workspace {
    pub(super) fn outbound_panel(&self, cx: &Context<Self>) -> Div {
        let state = &self.host.outbound;
        let clients = state.clients();
        let open = state.expanded || state.task().is_some();
        let mut panel = super::super::studio::box_view(cx)
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(icon("link").text_color(cx.theme().primary))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("授权外部助手"),
                            ),
                    )
                    .when(state.task().is_none(), |p| {
                        p.child(
                            Button::new("outbound-panel")
                                .small()
                                .label(if open {
                                    "收起"
                                } else if clients.is_empty() {
                                    "添加助手"
                                } else {
                                    "管理"
                                })
                                .on_click(cx.listener(|s, _, _, cx| {
                                    let o = &mut s.host.outbound;
                                    o.expanded = !o.expanded;
                                    o.reset_setup();
                                    cx.notify()
                                })),
                        )
                    }),
            )
            .child(muted(format!("本机 MCP · {}", self.outbound_health()), cx));
        if !open {
            return panel;
        }
        if let Some(task) = state.task() {
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(task))
                    .child(
                        Button::new("outbound-stop")
                            .small()
                            .label("停止共享")
                            .on_click(cx.listener(|s, _, _, cx| s.stop_outbound(cx))),
                    ),
            );
        }
        if let Some((request, options)) = state.choices() {
            panel=panel.child(muted("请选择一页。该助手会收到标题、站点和标签编号，可能转交其模型服务。最长两分钟，读取正文和交互时另行确认。不要共享含敏感信息的页面。",cx));
            for (index, tab) in options.iter().enumerate() {
                let id = tab["id"].as_u64().unwrap_or_default();
                let req = request.to_string();
                let page = tab["title"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(80)
                    .collect::<String>();
                let origin = tab["origin"].as_str().unwrap_or_default();
                panel = panel.child(
                    v_flex()
                        .gap_1()
                        .p_3()
                        .rounded(px(10.))
                        .bg(cx.theme().muted)
                        .child(div().child(page))
                        .child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .justify_between()
                                .child(muted(format!("{origin} · #{id}"), cx))
                                .child(
                                    Button::new(("outbound-choose", index))
                                        .primary()
                                        .small()
                                        .label("仅共享此页")
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            s.choose_outbound(&req, id, cx)
                                        })),
                                ),
                        ),
                );
            }
        }
        if !state.notice.is_empty() {
            panel = panel.child(muted(state.notice.clone(), cx))
        }
        if state.choices().is_some() {
            return panel;
        }
        panel=panel.child(muted("让其他 AI 助手申请使用当前 Chrome 页面。每个助手独立登记，不继承网页巡航、文件或桌面权限。",cx));
        if !clients.is_empty() || state.paused() {
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("outbound-check")
                            .small()
                            .label("检查连接")
                            .on_click(cx.listener(|s, _, _, cx| s.check_outbound(cx))),
                    )
                    .child(
                        Button::new("outbound-pause")
                            .small()
                            .label(if state.paused() {
                                "恢复服务"
                            } else {
                                "暂停全部"
                            })
                            .on_click(cx.listener(|s, _, _, cx| s.change_outbound(None, cx))),
                    ),
            );
        }
        for (i, (kind, interactive, expire)) in clients.iter().cloned().enumerate() {
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .justify_between()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().font_weight(FontWeight::MEDIUM).child(kind.label()))
                            .child(muted(
                                format!(
                                    "{} · {expire} 到期",
                                    if interactive {
                                        "逐次交互"
                                    } else {
                                        "只读"
                                    }
                                ),
                                cx,
                            )),
                    )
                    .child(
                        Button::new(("outbound-revoke", i))
                            .small()
                            .label("撤销登记")
                            .on_click(
                                cx.listener(move |s, _, _, cx| s.change_outbound(Some(kind), cx)),
                            ),
                    ),
            );
        }
        if !state.paused() && state.task().is_none() {
            let mut row = h_flex().gap_2().flex_wrap();
            for (i, kind) in ClientKind::ALL.into_iter().enumerate() {
                if clients.iter().any(|v| v.0 == kind) {
                    continue;
                }
                row = row.child(
                    Button::new(("outbound-add", i))
                        .small()
                        .label(format!("＋ {}", kind.label()))
                        .when(state.adding == Some(kind), |b| b.primary())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let o = &mut s.host.outbound;
                            o.cancel_install();
                            o.adding = (o.adding != Some(kind)).then_some(kind);
                            o.interactive = false;
                            o.notice.clear();
                            cx.notify()
                        })),
                );
            }
            panel = panel.child(row);
        }
        if let Some(kind) = state.adding {
            let use_text = if kind == ClientKind::Codex {
                "将专用配置追加到 Codex 的私人 config.toml。"
            } else {
                "将 cmspark 项合并到该助手私人配置的 mcpServers。"
            };
            panel=panel.child(v_flex().gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("登记 {} · 30 天",kind.label())))
                .child(h_flex().gap_2().flex_wrap()
                    .children([("只读",false),("逐次交互",true)].into_iter().enumerate().map(|(i,(label,enabled))|
                        Button::new(("outbound-scope",i)).small().label(label)
                            .when(enabled==state.interactive,|b|b.primary())
                            .on_click(cx.listener(move|s,_,_,cx|{s.host.outbound.cancel_install();s.host.outbound.interactive=enabled;cx.notify()})))))
                .child(muted(if state.interactive{"可以申请读取、点击、填写及打开同站链接。点击可能提交表单。"}else{"仅申请读取选中页的标题、站点、可见文字和加载状态。"},cx))
                .child(muted(format!("{use_text}配置含专用密钥，复制可能同步到其他设备。请勿发给模型、写入项目或共享配置。"),cx))
            );
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if let Some((id, path)) = state.installation_target() {
                return panel.child(muted(format!("将在 {path} 新增 cmspark 服务及独立密钥。已有项目保留，助手重启后生效。"),cx))
                    .child(h_flex().gap_2().flex_wrap()
                    .child(Button::new("outbound-confirm").primary().label("确认登记并写入")
                        .on_click(cx.listener(move|s,_,_,cx|s.install_outbound(kind,id,cx))))
                    .child(Button::new("outbound-cancel").label("取消")
                        .on_click(cx.listener(|s,_,_,cx|{s.host.outbound.cancel_install();cx.notify()}))));
            }
            let actions = h_flex().gap_2().flex_wrap();
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let actions = if matches!(kind, ClientKind::Codex | ClientKind::Claude) {
                let path = if kind == ClientKind::Codex {
                    "~/.codex/config.toml"
                } else {
                    "~/.claude.json"
                };
                panel = panel.child(muted(
                    format!("可先检查 {path}（已有私人文件，权限 0600）。确认前不会写入。"),
                    cx,
                ));
                actions.child(
                    Button::new("outbound-prepare")
                        .primary()
                        .label("检查私人配置")
                        .on_click(
                            cx.listener(move |s, _, _, cx| s.prepare_outbound_setup(kind, cx)),
                        ),
                )
            } else {
                actions
            };
            panel = panel.child(
                actions.child(
                    Button::new("outbound-issue")
                        .label("登记并复制配置")
                        .on_click(cx.listener(move |s, _, _, cx| s.copy_outbound(kind, cx))),
                ),
            );
        }
        if !state.audit.is_empty() {
            panel = panel
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child("本次运行 · 最近活动"),
                )
                .children(
                    state
                        .audit
                        .iter()
                        .take(4)
                        .map(|line| muted(line.clone(), cx)),
                );
        }
        panel
    }
}
