use super::*;
mod outbound;
use crate::host::wire::{PAIRING_PORTS, PORT};
use crate::store::taints::{DataCategory, Receiver};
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
    pub(crate) fn has_extension_binding(&self) -> bool {
        self.host
            .server
            .as_ref()
            .map_or(!self.host.extension.is_empty(), |s| {
                s.extension_id().is_some()
            })
    }

    pub(crate) fn connection_action_label(&self) -> &'static str {
        if !self.host.peers.is_empty() {
            "管理连接"
        } else if self.has_extension_binding() {
            "重连扩展"
        } else if self.host.server.is_some() {
            "重新复制配对码"
        } else {
            "配对并复制"
        }
    }

    pub(crate) fn connect_extension(&mut self, cx: &mut Context<Self>) {
        if !self.has_extension_binding() {
            self.quick_pair(cx);
            return;
        }
        let note = if self.host.server.is_none()
            && let Err(error) = self.reopen_host(cx)
        {
            error
        } else {
            "已开启连接。请打开 Chrome 的 CMspark 侧栏，等待自动重连。".into()
        };
        self.host.status = note.clone();
        self.announce_pairing(note);
        cx.notify();
    }

    pub(super) fn begin_extension_change(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        // Preparing an invitation while idle doesn't change the saved pairing.
        // Ask only when interrupting a connection or its startup preference.
        if self.host.peers.is_empty() && !self.host.resume {
            if let Err(reason) = self.replace_extension(cx) {
                self.host.status = reason.clone();
                self.announce_pairing(reason);
            } else {
                self.quick_pair(cx);
            }
            cx.notify();
            return;
        }
        let generation = self.host.server_generation;
        let choice = w.prompt(
            PromptLevel::Warning,
            "更换已配对的 Chrome 扩展？",
            Some("将断开当前扩展，停止相关任务并关闭自动连接。把新码粘贴到新侧栏并验证成功后，原配对码才会失效。"),
            &[PromptButton::cancel("取消"), PromptButton::new("更换并复制配对码")],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            if choice.await != Ok(1) {
                return;
            }
            let _ = crate::update_origin(&this, cx, |s, _, cx| {
                if s.host.server_generation != generation {
                    s.notice = "连接状态已变化，请重新核对。".into();
                } else if let Err(err) = s.replace_extension(cx) {
                    s.notice = err;
                } else {
                    s.quick_pair(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn quick_pair(&mut self, cx: &mut Context<Self>) {
        self.host.pair_visible_until = None;
        let note = match self.pair_extension(cx) {
            Err(e) => e,
            Ok(()) => {
                let Some(server) = &self.host.server else {
                    return;
                };
                self.host.pair_copy_pending = !clipboard::copy_text(server.pairing_key(), cx);
                if self.host.pair_copy_pending {
                    "无法确认配对码是否写入剪贴板。请先不要粘贴，稍后点「重新复制配对码」。".into()
                } else if server.moving_port() {
                    format!(
                        "新端口 {} 的配对码已复制。请粘贴到原扩展的连接设置并验证。未验证前仍保留原配对。",
                        server.port()
                    )
                } else if let Some(left) = server.expires_in() {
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

    fn manual_pairing_available(&self) -> bool {
        self.host.pair_copy_pending
            && self.host.peers.is_empty()
            && (self.page == Page::Chat || (self.page == Page::Settings && self.host.pair_settings))
            && self
                .host
                .server
                .as_ref()
                .and_then(|s| s.expires_in())
                .is_some_and(|left| !left.is_zero())
    }

    // A failed automatic copy need not block enrollment. Never render an
    // existing binding's key, or put the invitation in a persistent banner.
    pub(super) fn manual_pairing(&self, cx: &Context<Self>) -> Option<Div> {
        if !self.manual_pairing_available() {
            return None;
        }
        let server = self.host.server.as_ref()?;
        let generation = self.host.server_generation;
        let visible = self
            .host
            .pair_visible_until
            .is_some_and(|end| end > std::time::Instant::now());
        let control = Button::new("pair-manual")
            .small()
            .ghost()
            .label(if visible {
                "隐藏配对码"
            } else {
                "手动复制（显示 30 秒）"
            })
            .on_click(cx.listener(move |s, _, _, cx| {
                if s.host.server_generation == generation && s.manual_pairing_available() {
                    s.host.pair_visible_until =
                        (!visible).then(|| std::time::Instant::now() + Duration::from_secs(30));
                    cx.notify();
                }
            }));
        Some(
            v_flex()
                .mx_5()
                .gap_1()
                .child(h_flex().gap_2().flex_wrap().child(control).child(muted(
                    "配对码仅供本人使用，请勿分享或在共享屏幕时显示。",
                    cx,
                )))
                .when(visible, |card| {
                    card.child(
                        div().id("pair-manual-value").test_support().w_full().child(
                            TextView::markdown(
                                ("pair-code", generation as usize),
                                server.pairing_key().to_owned(),
                            )
                            .selectable(true)
                            .scrollable(false),
                        ),
                    )
                }),
        )
    }

    fn extension_permissions(&self, bound: bool, cx: &Context<Self>) -> Div {
        let host = &self.host;
        let local = self.local_host_tools();
        let connected = bound && !host.peers.is_empty();
        let hint = if !bound && self.has_extension_binding() {
            "重连原扩展后，即可配置网页读取和操作权限。"
        } else if !bound {
            "配对完成后，可以设置网页读取和操作权限。"
        } else if !local {
            "允许扩展本次使用远程模型后，可分别选择网页阅读或逐次确认操作浏览器。远程模型不继承巡航权限。"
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
                    .child(muted(state.active_scope(), cx))
                    .child(
                        Button::new("cruise-revoke")
                            .small()
                            .label("恢复每次确认")
                            .on_click(cx.listener(|s, _, _, cx| s.stop_cruise(cx))),
                    ),
            );
        }
        panel
    }

    fn missing_page_grants(&self, receiver: &Receiver) -> Option<Vec<DataCategory>> {
        let GrantReadState::Loaded(grants) = self.grant_read_state(Some(receiver)) else {
            return None;
        };
        Some(
            [
                DataCategory::TabMetadataDisclosure,
                DataCategory::LoggedInChromeRead,
            ]
            .into_iter()
            .filter(|cat| !grants.permits_category(receiver, *cat))
            .collect(),
        )
    }

    fn review_page_grants(&mut self, id: uuid::Uuid, w: &mut Window, cx: &mut Context<Self>) {
        if self.has_active_model_work()
            || self.host.research_prompt.is_some()
            || self.host.cruise.review().map(|r| r.0) != Some(id)
        {
            return;
        }
        let Some(receiver) = self.current_receiver() else {
            return;
        };
        let Some(missing) = self.missing_page_grants(&receiver) else {
            return;
        };
        if missing.is_empty() {
            return;
        }
        let data = missing
            .iter()
            .map(|cat| cat.label())
            .collect::<Vec<_>>()
            .join("、");
        let detail = format!(
            "接收方为 {} · {}。将允许{}。本机网关也可能转发给上游模型。\n\n此数据授权适用于该接收方的其他对话，连接结束后仍保留。更换接收方后失效，可在「设置 → 浏览器扩展」逐项撤销。\n\n本次申请的范围为{}。取消后仍可单独审批本次申请。",
            receiver.model,
            receiver.normalized_base,
            data,
            self.host.cruise.review_scope()
        );
        let key = uuid::Uuid::new_v4();
        self.host.research_prompt = Some(key);
        let prompt = w.prompt(
            PromptLevel::Warning,
            "保存模型的数据授权并批准本次申请？",
            Some(&detail),
            &[
                PromptButton::cancel("取消"),
                PromptButton::new("保存授权并批准"),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let approved = prompt.await == Ok(1);
            let _ = this.update(cx, |s, cx| {
                if s.host.research_prompt != Some(key) {
                    return;
                }
                s.host.research_prompt = None;
                if approved {
                    if s.has_active_model_work()
                        || s.studio.migration.busy()
                        || !s.cruise_review_is_current(id)
                        || s.current_receiver().map(|r| r.fingerprint())
                            != Some(receiver.fingerprint())
                        || s.missing_page_grants(&receiver).as_ref() != Some(&missing)
                    {
                        s.notice = "申请或模型权限已变化，请重新核对。未新增授权。".into();
                    } else if let Some(db) = s.local.as_ref() {
                        match db.with_nonblocking_busy_timeout_ref(|db| {
                            db.grant_receiver_categories(&receiver, &missing)
                        }) {
                            Ok(()) => {
                                s.host.pending_category_revocations.retain(|(r, c)| {
                                    !missing.contains(c)
                                        || r.fingerprint() != receiver.fingerprint()
                                });
                                s.review_cruise(id, true, cx);
                                s.notice =
                                    "已保存模型读取网页的权限。可在「设置 → 浏览器扩展」分别撤销。"
                                        .into();
                            }
                            Err(e) => s.notice = format!("未能保存模型授权，本次申请未批准。{e}"),
                        }
                    }
                }
                cx.notify()
            });
        })
        .detach();
    }

    pub(super) fn cruise_review_card(&self, cx: &Context<Self>) -> Option<AnyElement> {
        use crate::host::cruise::Tier;
        let state = &self.host.cruise;
        let (id, tier) = self.current_cruise_review()?;
        let manual = tier == Tier::Off;
        let missing = self
            .current_receiver()
            .and_then(|r| self.missing_page_grants(&r));
        let needs_read = missing.as_ref().is_some_and(|v| !v.is_empty());
        let details = v_flex()
            .id("cruise-review-details")
            .max_h(px(138.))
            .overflow_y_scroll()
            .gap_1()
            .child(muted(format!("本机模型 · {} · {}", self.chosen, self.endpoint),cx))
            .when(manual, |p| p.child(muted("开启浏览器工具，每次读取或操作都需要确认。不会开启巡航，也不会自动发送问题。请回到侧栏核对当前页后发送。",cx)))
            .when(!manual, |p|p.child(muted(format!("申请范围 · {}",state.review_scope()),cx))
            .child(muted("可自动阅读、滚动、翻页、等待和同源跳转。仅指定单站时可自动打开该站首页。列出标签、打开跨站文档、点击、填写、提交、关闭标签仍需逐次确认。",cx))
            .when(tier == Tier::Full, |p|p.child(muted("交互巡航与网页巡航的网页操作范围相同。无需为自动阅读升档。",cx)))
            .when(tier == Tier::Protocol, |p|p.child(muted("另可逐次确认打开空白邮件草稿，仅限网页中可见的纯收件人链接，不会发送。",cx)))
            .child(muted("仅对本次连接中新发起的普通对话生效，最长 8 小时或 300 次。断开、增加连接或切换模型即撤销。",cx)));
        Some(
            v_flex()
                .px_4()
                .py_2()
                .gap_1()
                .flex_none()
                .bg(cx.theme().accent)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Chrome 申请「{}」", tier.label())),
                )
                .child(details)
                .when_some(missing.as_ref().filter(|v| !v.is_empty()), |card, cats| {
                    let labels = cats
                        .iter()
                        .map(|cat| cat.label())
                        .collect::<Vec<_>>()
                        .join("、");
                    card.child(div().text_sm().child(format!(
                        "模型尚不能读页，缺少「{labels}」。单独批准操作不会开启数据授权。"
                    )))
                })
                .when(missing.is_none(), |card| {
                    card.child(muted("暂时无法核对模型的数据授权，请稍后再试。", cx))
                })
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(muted("请在申请后 90 秒内处理", cx))
                        .child(div().flex_1())
                        .child(Button::new("cruise-deny").small().label("拒绝").on_click(
                            cx.listener(move |s, _, _, cx| s.review_cruise(id, false, cx)),
                        ))
                        .child(
                            Button::new("cruise-approve")
                                .small()
                                .when(!needs_read, |b| b.primary())
                                .label(if needs_read {
                                    if manual {
                                        "仅开启逐次确认"
                                    } else {
                                        "仅批准巡航"
                                    }
                                    .to_owned()
                                } else {
                                    format!("批准{}", tier.label())
                                })
                                .on_click(
                                    cx.listener(move |s, _, _, cx| s.review_cruise(id, true, cx)),
                                ),
                        )
                        .when(needs_read, |row| {
                            row.child(
                                Button::new("cruise-approve-with-reading")
                                    .small()
                                    .primary()
                                    .label("授权模型读取并批准…")
                                    .disabled(
                                        self.has_active_model_work()
                                            || self.host.research_prompt.is_some(),
                                    )
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.review_page_grants(id, w, cx)
                                    })),
                            )
                        }),
                )
                .into_any_element(),
        )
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
            .when(same_receiver, |panel| {
                panel.when_some(self.search_provider_impact(), |panel, note| {
                    panel.child(muted(note, cx))
                })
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

    fn connection_card(&self, cx: &Context<Self>) -> Div {
        let host = &self.host;
        let running = host.server.is_some();
        let remembered = self.has_extension_binding();
        let bound = running && remembered;
        let paired = host.peers.len();
        let moving = host
            .server
            .as_ref()
            .is_some_and(crate::host::wire::Server::moving_port);
        let enrolling = running && !bound;
        let changing = enrolling && !host.extension.is_empty() && !moving;
        let (state, hint) = if enrolling && host.pair_copy_pending {
            ("等待复制", "剪贴板暂不可用。请重新复制，或使用手动复制。")
        } else if moving {
            ("切换端口", "把新码粘贴到原扩展。验证前保留原配对。")
        } else if changing {
            (
                "等待新扩展",
                "请在 5 分钟内粘贴到新侧栏。验证成功后将替换原配对。",
            )
        } else if enrolling {
            ("等待粘贴", "请在 5 分钟内打开 Chrome 侧栏，粘贴配对码。")
        } else if paired > 0 {
            (
                "已连接",
                "可以直接在 Chrome 侧栏对话。换浏览器或重装扩展后，可配对新扩展。",
            )
        } else if remembered && running {
            (
                "等待侧栏",
                "本机连接已开启。打开原来的 Chrome 侧栏，或在侧栏点「重新连接」。",
            )
        } else if remembered {
            (
                "已配对",
                "原扩展直接重连，无需粘贴。换浏览器或重装后，请配对新扩展。",
            )
        } else {
            (
                "未配对",
                "点击配对后，在 Chrome 侧栏粘贴一次。配对的扩展可读写对话、切换模型和提交任务。",
            )
        };
        let mut card = super::studio::box_view(cx)
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(icon("link").text_color(cx.theme().primary))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("Chrome 扩展"))
                            .child(muted(state, cx)),
                    )
                    .child(
                        Button::new("host-advanced")
                            .small()
                            .label(if host.pair_advanced {
                                "收起高级设置"
                            } else {
                                "高级设置"
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.host.pair_advanced = !s.host.pair_advanced;
                                cx.notify();
                            })),
                    ),
            )
            .child(muted(hint, cx))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .when(!running, |r| {
                        r.child(
                            Button::new(if remembered {
                                "host-reopen"
                            } else {
                                "host-pair"
                            })
                            .primary()
                            .label(if remembered {
                                "重连扩展"
                            } else {
                                "配对并复制"
                            })
                            .on_click(cx.listener(|s, _, _, cx| s.connect_extension(cx))),
                        )
                    })
                    .when(remembered, |r| {
                        r.child(
                            Button::new("host-change-extension")
                                .label("配对新扩展")
                                .on_click(
                                    cx.listener(|s, _, w, cx| s.begin_extension_change(w, cx)),
                                ),
                        )
                    })
                    .when(enrolling, |r| {
                        r.child(
                            Button::new("host-copy")
                                .primary()
                                .label("重新复制配对码")
                                .on_click(cx.listener(|s, _, _, cx| s.quick_pair(cx))),
                        )
                    })
                    .when(running, |r| {
                        r.child(
                            Button::new("host-stop")
                                .ghost()
                                .label(if moving {
                                    "取消端口切换"
                                } else if changing {
                                    "取消更换"
                                } else if bound {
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
                        )
                    }),
            )
            .when(!host.status.is_empty(), |f| {
                f.child(muted(host.status.clone(), cx))
            });
        if bound || host.resume {
            let help = if running {
                "启动时只恢复连接，联网权限和浏览器工具仍需重新开启。"
            } else {
                "本次未恢复连接，下次启动会再试。"
            };
            card = card.child(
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
        if host.pair_advanced {
            card = card.child(
                div()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .pt_3()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("本机连接"),
            );
            if let Some(server) = &host.server {
                card = card
                    .child(muted(
                        format!("仅本机 · 端口 {} · 已连接 {paired} 个扩展", server.port()),
                        cx,
                    ))
                    .child(muted(
                        if bound {
                            "切换端口前请先关闭连接。撤销并换码会立即断开原扩展。"
                        } else {
                            "如需指定端口，请先取消当前配对。"
                        },
                        cx,
                    ));
            }
            if remembered {
                card = card.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("host-copy")
                                .label("复制原扩展配对码")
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
                        }),
                );
            }
            if !running {
                let mut choices = h_flex().gap_2().flex_wrap();
                for (index, &port) in PAIRING_PORTS.iter().enumerate() {
                    let button = if port == PORT {
                        Button::new("host-start").label(format!("用主端口 {port} 配对"))
                    } else {
                        Button::new(("host-parallel", index))
                            .ghost()
                            .label(format!("用备用端口 {port} 配对"))
                    };
                    choices = choices.child(button.on_click(cx.listener(move |s, _, _, cx| {
                        match s.enable_host(port, cx) {
                            Err(e) => s.host.status = e,
                            Ok(()) => s.quick_pair(cx),
                        }
                        cx.notify();
                    })));
                }
                card = card
                    .child(muted(
                        if remembered {
                            "端口被占用时才需要切换。把新码粘贴到原扩展，验证后旧码失效。"
                        } else {
                            "默认自动选择可用端口。也可以在这里指定端口。"
                        },
                        cx,
                    ))
                    .child(choices);
            }
        }
        card
    }

    pub(super) fn host_view(&self, cx: &Context<Self>) -> Div {
        let host = &self.host;
        let running = host.server.is_some();
        let bound = running && self.has_extension_binding();
        let paired = host.peers.len();
        let mut form = v_flex()
            .gap_3()
            .child(self.connection_card(cx))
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
                .child(muted("或开启远程模型完整浏览器交互（点击、输入、链接激活、带参导航、聚焦回车等），请核对接收方。可仅为本次任务连续读取同一页，点击、输入等操作仍须逐次确认。远程模型不继承巡航权限。",cx))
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
        }
        form.child(self.chrome_handoff_card(cx))
            .child(
                div()
                    .pt_3()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("其他连接与授权"),
            )
            .child(self.tabs_card(cx))
            .when(host.outbound.task().is_none(), |f| {
                f.child(self.outbound_panel(cx))
            })
    }
}
