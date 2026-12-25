use super::*;
mod outbound;
use crate::host::wire::PORT;
#[cfg(test)]
mod tests;

/// Explicit tri-state representation for Settings receiver grant reads so a
/// transient SQLite contention error never disguises an active grant as absent
/// or disables revocation (`R16-P1-05`).
#[derive(Clone, Debug)]
pub(crate) enum GrantReadState {
    NoReceiver,
    Loaded(crate::store::taints::ReceiverGrants),
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GrantSwitchModel {
    pub checked: bool,
    pub disabled: bool,
    pub force_revoke: bool,
    pub unknown: bool,
}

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
                                s.ensure_deferred_flush_if_needed(cx);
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
                .child(muted("仅在所选站点内自动允许读取网页正文与结构、观察控件、滚动、翻页、等待和同源链接跳转（单站点时可自动打开该站点首页）。列出全部标签页、悬停、双击、拖放、关闭标签仍逐次确认。",cx))
                .when(tier>=Tier::Full,|p|p.child(muted("点击、输入、表单填写、下拉选择、聚焦回车与跨源提交仍逐次确认；敏感表单强制人工接管。",cx)))
                .when(tier==Tier::Protocol,|p|p.child(muted("另允许在获批站点内经逐次确认后，使用页面可见的纯收件人链接打开空白邮件草稿（不发送），以及打开经过核验的跨站公开文档。不会授予任意脚本或系统命令权限。",cx)))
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

    pub(crate) fn grant_read_state(
        &self,
        receiver: Option<&crate::store::taints::Receiver>,
    ) -> GrantReadState {
        let Some(rec) = receiver else {
            return GrantReadState::NoReceiver;
        };
        match self
            .local
            .as_ref()
            .map(|db| db.with_nonblocking_busy_timeout_ref(|db| db.receiver_grants(rec)))
        {
            Some(Ok(grants)) => GrantReadState::Loaded(grants),
            _ => GrantReadState::Unavailable,
        }
    }

    pub(crate) fn grant_switch_model(
        &self,
        receiver: Option<&crate::store::taints::Receiver>,
        state: &GrantReadState,
        cat: crate::store::taints::DataCategory,
    ) -> GrantSwitchModel {
        let base_locked =
            self.studio.quitting || self.studio.migration.busy() || receiver.is_none();
        match state {
            GrantReadState::NoReceiver => GrantSwitchModel {
                checked: false,
                disabled: true,
                force_revoke: false,
                unknown: false,
            },
            GrantReadState::Loaded(grants) => {
                let granted = receiver.is_some_and(|r| grants.permits_category(r, cat));
                GrantSwitchModel {
                    checked: granted,
                    disabled: base_locked || (!granted && self.has_active_model_work()),
                    force_revoke: false,
                    unknown: false,
                }
            }
            GrantReadState::Unavailable => GrantSwitchModel {
                checked: true,
                disabled: base_locked,
                force_revoke: true,
                unknown: true,
            },
        }
    }

    pub(super) fn research_and_disclosure_panel(&self, cx: &Context<Self>) -> Div {
        use crate::host::research::{ResearchSurface, SearchProvider};
        use crate::store::taints::DataCategory;
        use component::switch::Switch;

        let receiver = self.current_receiver();
        let fp = receiver.as_ref().map(|r| r.fingerprint());
        let consent = &self.host.research_consent;
        let same_receiver =
            fp.is_some() && consent.receiver_fingerprint.as_deref() == fp.as_deref();
        let surface_on = |s: ResearchSurface| same_receiver && consent.surfaces.contains(&s);
        let provider_on =
            |p: SearchProvider| same_receiver && consent.search_providers.contains(&p);
        let proxy_on = same_receiver && consent.proxy_compat;
        let grant_state = self.grant_read_state(receiver.as_ref());
        let grants_unavailable = matches!(grant_state, GrantReadState::Unavailable);
        let locked = self.busy() || self.studio.quitting || receiver.is_none();

        let receiver_summary = receiver
            .as_ref()
            .map(|r| {
                format!(
                    "当前接收方：{} · {} · {}",
                    r.provider, r.normalized_base, r.model
                )
            })
            .unwrap_or_else(|| "请先在「模型」中选择接收方，各项授权均按接收方独立绑定。".into());

        super::studio::box_view(cx)
            .child(
                h_flex()
                    .gap_2()
                    .child(icon("search").text_color(cx.theme().primary))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("公开研究与接收方数据外发授权"),
                    ),
            )
            .child(muted(receiver_summary, cx))
            .child(muted(
                "更换模型或网关地址后，下方所有授权自动失效（127.0.0.1 本机网关亦可能转发上游）。",
                cx,
            ))
            .child({
                let surface_locked = |surface: ResearchSurface| {
                    let on = surface_on(surface);
                    self.studio.quitting
                        || self.studio.migration.busy()
                        || receiver.is_none()
                        || (!on
                            && (self.has_active_model_work()
                                || self.host.research_prompt.is_some()))
                };
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        Switch::new("research-surface-main")
                            .small()
                            .label("主窗口公开研究")
                            .checked(surface_on(ResearchSurface::Main))
                            .disabled(surface_locked(ResearchSurface::Main))
                            .on_change(cx.listener(|s, _, w, cx| {
                                s.toggle_research_surface(ResearchSurface::Main, w, cx);
                            })),
                    )
                    .child(
                        Switch::new("research-surface-mini")
                            .small()
                            .label("Mini 公开研究")
                            .checked(surface_on(ResearchSurface::Mini))
                            .disabled(surface_locked(ResearchSurface::Mini))
                            .on_change(cx.listener(|s, _, w, cx| {
                                s.toggle_research_surface(ResearchSurface::Mini, w, cx);
                            })),
                    )
                    .child(
                        Switch::new("research-surface-sidepanel")
                            .small()
                            .label("侧栏公开研究")
                            .checked(surface_on(ResearchSurface::Sidepanel))
                            .disabled(surface_locked(ResearchSurface::Sidepanel))
                            .on_change(cx.listener(|s, _, w, cx| {
                                s.toggle_research_surface(ResearchSurface::Sidepanel, w, cx);
                            })),
                    )
                    .when(
                        self.host.sidepanel_quarantined_after_revocation_failure,
                        |row| {
                            row.child(
                                Button::new("research-sidepanel-optout-clear")
                                    .ghost()
                                    .xsmall()
                                    .label("确认关闭隔离")
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.resolve_sidepanel_emergency_opt_out(cx);
                                    })),
                            )
                        },
                    )
            })
            .child({
                let provider_locked = |provider: SearchProvider| {
                    let on = provider_on(provider);
                    self.studio.quitting
                        || self.studio.migration.busy()
                        || receiver.is_none()
                        || (!on
                            && (self.has_active_model_work()
                                || self.host.research_prompt.is_some()))
                };
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        Switch::new("research-provider-duckduckgo")
                            .small()
                            .label("搜索商：DuckDuckGo")
                            .checked(provider_on(SearchProvider::DuckDuckGo))
                            .disabled(provider_locked(SearchProvider::DuckDuckGo))
                            .on_change(cx.listener(|s, _, w, cx| {
                                s.toggle_search_provider(SearchProvider::DuckDuckGo, w, cx);
                            })),
                    )
                    .child(
                        Switch::new("research-provider-bing")
                            .small()
                            .label("搜索商：Bing")
                            .checked(provider_on(SearchProvider::Bing))
                            .disabled(provider_locked(SearchProvider::Bing))
                            .on_change(cx.listener(|s, _, w, cx| {
                                s.toggle_search_provider(SearchProvider::Bing, w, cx);
                            })),
                    )
                    .child(
                        Switch::new("research-proxy-compat")
                            .small()
                            .label("代理兼容（198.18/15）")
                            .checked(proxy_on)
                            .disabled(locked)
                            .on_change(cx.listener(|s, _, w, cx| {
                                s.toggle_research_proxy_compat(w, cx);
                            })),
                    )
            })
            .child({
                let rec_local = receiver.clone();
                let rec_tab = receiver.clone();
                let rec_chrome = receiver.clone();
                let rec_visual = receiver.clone();
                let sw_local = self.grant_switch_model(
                    receiver.as_ref(),
                    &grant_state,
                    DataCategory::LocalFilesDisclosure,
                );
                let sw_tab = self.grant_switch_model(
                    receiver.as_ref(),
                    &grant_state,
                    DataCategory::TabMetadataDisclosure,
                );
                let sw_chrome = self.grant_switch_model(
                    receiver.as_ref(),
                    &grant_state,
                    DataCategory::LoggedInChromeRead,
                );
                let sw_visual = self.grant_switch_model(
                    receiver.as_ref(),
                    &grant_state,
                    DataCategory::VisualFrames,
                );
                let mut block = v_flex().gap_2();
                if grants_unavailable {
                    block = block.child(muted(
                        "授权状态暂时无法读取（数据库忙），仅允许撤销当前接收方授权，禁止新增授权。",
                        cx,
                    ));
                }
                block = block.child(
                    h_flex()
                        .gap_3()
                        .flex_wrap()
                        .child(
                            Switch::new("grant-local-files")
                                .small()
                                .label(if sw_local.unknown {
                                    "本机文件外发（状态未知·点此撤销）"
                                } else {
                                    "本机文件外发"
                                })
                                .checked(sw_local.checked)
                                .disabled(sw_local.disabled)
                                .on_change(cx.listener(move |s, enabled: &bool, w, cx| {
                                    let next = if sw_local.force_revoke { false } else { *enabled };
                                    s.set_receiver_grant_for(
                                        crate::host::research::ReceiverTarget::Current,
                                        DataCategory::LocalFilesDisclosure,
                                        next,
                                        rec_local.clone(),
                                        w,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Switch::new("grant-tab-metadata")
                                .small()
                                .label(if sw_tab.unknown {
                                    "标签元数据外发（状态未知·点此撤销）"
                                } else {
                                    "标签元数据外发"
                                })
                                .checked(sw_tab.checked)
                                .disabled(sw_tab.disabled)
                                .on_change(cx.listener(move |s, enabled: &bool, w, cx| {
                                    let next = if sw_tab.force_revoke { false } else { *enabled };
                                    s.set_receiver_grant_for(
                                        crate::host::research::ReceiverTarget::Current,
                                        DataCategory::TabMetadataDisclosure,
                                        next,
                                        rec_tab.clone(),
                                        w,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Switch::new("grant-logged-in-chrome")
                                .small()
                                .label(if sw_chrome.unknown {
                                    "已登录 Chrome 外发（状态未知·点此撤销）"
                                } else {
                                    "已登录 Chrome 外发"
                                })
                                .checked(sw_chrome.checked)
                                .disabled(sw_chrome.disabled)
                                .on_change(cx.listener(move |s, enabled: &bool, w, cx| {
                                    let next = if sw_chrome.force_revoke { false } else { *enabled };
                                    s.set_receiver_grant_for(
                                        crate::host::research::ReceiverTarget::Current,
                                        DataCategory::LoggedInChromeRead,
                                        next,
                                        rec_chrome.clone(),
                                        w,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Switch::new("grant-visual-frames")
                                .small()
                                .label(if sw_visual.unknown {
                                    "视觉画面外发（状态未知·点此撤销）"
                                } else {
                                    "视觉画面外发"
                                })
                                .checked(sw_visual.checked)
                                .disabled(sw_visual.disabled)
                                .on_change(cx.listener(move |s, enabled: &bool, w, cx| {
                                    let next = if sw_visual.force_revoke { false } else { *enabled };
                                    s.set_receiver_grant_for(
                                        crate::host::research::ReceiverTarget::Current,
                                        DataCategory::VisualFrames,
                                        next,
                                        rec_visual.clone(),
                                        w,
                                        cx,
                                    );
                                })),
                        ),
                );
                let pinned_minutes = self.pinned_minutes_receiver_for_ui().filter(|(m, _)| {
                    receiver
                        .as_ref()
                        .is_none_or(|c| c.fingerprint() != m.fingerprint())
                });
                if let Some((mrec, lookup_failed)) = pinned_minutes {
                    let mgrant_state = if lookup_failed {
                        GrantReadState::Unavailable
                    } else {
                        self.grant_read_state(Some(&mrec))
                    };
                    let msw_local = self.grant_switch_model(
                        Some(&mrec),
                        &mgrant_state,
                        DataCategory::LocalFilesDisclosure,
                    );
                    let msw_tab = self.grant_switch_model(
                        Some(&mrec),
                        &mgrant_state,
                        DataCategory::TabMetadataDisclosure,
                    );
                    let msw_chrome = self.grant_switch_model(
                        Some(&mrec),
                        &mgrant_state,
                        DataCategory::LoggedInChromeRead,
                    );
                    let msw_visual = self.grant_switch_model(
                        Some(&mrec),
                        &mgrant_state,
                        DataCategory::VisualFrames,
                    );
                    let mrec_local = mrec.clone();
                    let mrec_tab = mrec.clone();
                    let mrec_chrome = mrec.clone();
                    let mrec_visual = mrec.clone();
                    block = block.child(muted(
                        format!(
                            "会议纪要固定接收方（独立于对话模型）：{} · {} · {}",
                            mrec.provider, mrec.normalized_base, mrec.model
                        ),
                        cx,
                    ));
                    if matches!(mgrant_state, GrantReadState::Unavailable) {
                        block = block.child(muted(
                            "纪要接收方授权状态暂时无法读取（数据库忙），仅允许撤销，禁止新增授权。",
                            cx,
                        ));
                    }
                    block = block.child(
                        h_flex()
                            .gap_3()
                            .flex_wrap()
                            .child(
                                Switch::new("grant-minutes-local-files")
                                    .small()
                                    .label(if msw_local.unknown {
                                        "纪要·本机文件外发（状态未知·点此撤销）"
                                    } else {
                                        "纪要·本机文件外发"
                                    })
                                    .checked(msw_local.checked)
                                    .disabled(msw_local.disabled)
                                    .on_change(cx.listener(move |s, enabled: &bool, w, cx| {
                                        let next = if msw_local.force_revoke {
                                            false
                                        } else {
                                            *enabled
                                        };
                                        s.set_receiver_grant_for(
                                            crate::host::research::ReceiverTarget::Minutes,
                                            DataCategory::LocalFilesDisclosure,
                                            next,
                                            Some(mrec_local.clone()),
                                            w,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Switch::new("grant-minutes-tab-metadata")
                                    .small()
                                    .label(if msw_tab.unknown {
                                        "纪要·标签元数据外发（状态未知·点此撤销）"
                                    } else {
                                        "纪要·标签元数据外发"
                                    })
                                    .checked(msw_tab.checked)
                                    .disabled(msw_tab.disabled)
                                    .on_change(cx.listener(move |s, enabled: &bool, w, cx| {
                                        let next = if msw_tab.force_revoke {
                                            false
                                        } else {
                                            *enabled
                                        };
                                        s.set_receiver_grant_for(
                                            crate::host::research::ReceiverTarget::Minutes,
                                            DataCategory::TabMetadataDisclosure,
                                            next,
                                            Some(mrec_tab.clone()),
                                            w,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Switch::new("grant-minutes-logged-in-chrome")
                                    .small()
                                    .label(if msw_chrome.unknown {
                                        "纪要·已登录 Chrome 外发（状态未知·点此撤销）"
                                    } else {
                                        "纪要·已登录 Chrome 外发"
                                    })
                                    .checked(msw_chrome.checked)
                                    .disabled(msw_chrome.disabled)
                                    .on_change(cx.listener(move |s, enabled: &bool, w, cx| {
                                        let next = if msw_chrome.force_revoke {
                                            false
                                        } else {
                                            *enabled
                                        };
                                        s.set_receiver_grant_for(
                                            crate::host::research::ReceiverTarget::Minutes,
                                            DataCategory::LoggedInChromeRead,
                                            next,
                                            Some(mrec_chrome.clone()),
                                            w,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Switch::new("grant-minutes-visual-frames")
                                    .small()
                                    .label(if msw_visual.unknown {
                                        "纪要·视觉画面外发（状态未知·点此撤销）"
                                    } else {
                                        "纪要·视觉画面外发"
                                    })
                                    .checked(msw_visual.checked)
                                    .disabled(msw_visual.disabled)
                                    .on_change(cx.listener(move |s, enabled: &bool, w, cx| {
                                        let next = if msw_visual.force_revoke {
                                            false
                                        } else {
                                            *enabled
                                        };
                                        s.set_receiver_grant_for(
                                            crate::host::research::ReceiverTarget::Minutes,
                                            DataCategory::VisualFrames,
                                            next,
                                            Some(mrec_visual.clone()),
                                            w,
                                            cx,
                                        );
                                    })),
                            ),
                    );
                }
                block
            })
    }

    pub(super) fn host_view(&self, cx: &Context<Self>) -> Div {
        let host = &self.host;
        let running = host.server.is_some();
        let bound_ext_id = host
            .server
            .as_ref()
            .and_then(|s| s.extension_id())
            .map(str::to_owned);
        let bound = bound_ext_id.is_some();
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
            .when_some(bound_ext_id, |form, ext_id| {
                form.child(
                    muted(
                        format!(
                            "已绑定扩展 ID：{ext_id}。如重装或重载过扩展导致扩展 ID 变化，请先点「撤销并换码」生成新配对码，再在扩展侧栏粘贴配对。"
                        ),
                        cx,
                    )
                    .text_size(px(12.))
                    .line_height(px(18.)),
                )
            })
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
                .child(Button::new("host-remote-read").label(if self.remote_read_enabled() {"撤销远程网页阅读并停止相关任务"} else {"允许申请远程网页阅读"}).on_click(cx.listener(|s,_,_,cx|s.toggle_remote_read(cx))))
                .child(muted("或开启远程模型完整浏览器交互（点击、输入、链接激活、带参导航、聚焦回车等），每次操作前均须在桌面端或确认中心逐次确认并核对接收方，不继承巡航权限。",cx))
                .child(Button::new("host-remote-browser").label(if self.remote_browser_enabled() {"撤销远程浏览器交互并停止相关任务"} else {"允许远程模型逐次确认操作浏览器"}).on_click(cx.listener(|s,_,_,cx|s.toggle_remote_browser(cx))));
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
