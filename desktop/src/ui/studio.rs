use super::*;
use crate::browser::Action;
use crate::meeting::Source;
use crate::runtime::Request;
use crate::store::host_config::ModelTask;
use crate::store::jobs::{Job, Kind, Service};
use crate::studio::MinutesPhase;

mod captions;
#[cfg(not(target_os = "macos"))]
mod microphone;
mod voice;

pub(super) fn box_view(cx: &App) -> Div {
    v_flex()
        .w_full()
        .gap_3()
        .p_4()
        .rounded(px(16.))
        .border_1()
        .border_color(cx.theme().border)
}
pub(super) fn heading(
    name: &'static str,
    color: u32,
    title: &'static str,
    sub: impl Into<SharedString>,
    cx: &App,
) -> Div {
    h_flex().gap_3().child(badge(name, color, cx)).child(
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(16.))
                    .child(title),
            )
            .child(muted(sub, cx)),
    )
}

impl Workspace {
    pub(super) fn recording_indicator(&self, cx: &Context<Self>) -> Div {
        if self.host.meetings.busy() && self.host.meetings.granted() {
            return h_flex().child(
                Button::new("revoke-panel-indicator")
                    .small()
                    .ghost()
                    .icon(icon("square").size(px(12.)).text_color(rgb(0xdc5063)))
                    .label("撤销扩展转写")
                    .on_click(cx.listener(|s, _, _, cx| s.revoke_meeting(cx))),
            );
        }
        self.device_indicator(cx)
    }
    fn device_indicator(&self, cx: &Context<Self>) -> Div {
        let Some(r) = self.studio.runtime.recording() else {
            return div();
        };
        let id = r.id;
        let text = if r.stopping() {
            "保存中".into()
        } else if let Some(t) = r.ready {
            let seconds = t.elapsed().as_secs();
            format!("{:02}:{:02}  停止", seconds / 60, seconds % 60)
        } else {
            "取消录制".into()
        };
        h_flex()
            .rounded(px(14.))
            .bg(rgb(0xe15360).opacity(0.11))
            .px_1()
            .child(
                Button::new("record-stop")
                    .small()
                    .ghost()
                    .icon(icon("square").size(px(12.)).text_color(rgb(0xdc5063)))
                    .label(text)
                    .disabled(r.stopping())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.studio.runtime.stop(id);
                        cx.notify()
                    })),
            )
    }
    #[cfg(target_os = "macos")]
    fn quick_chat_shortcut(&self, cx: &Context<Self>) -> Div {
        let binding = &self.studio.mac.hotkey;
        let current = binding.active().map_or("未启用", |key| key.label);
        let busy = self.studio.quitting || self.studio.migration.busy();
        let mut row = v_flex().gap_2().child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("quick-hotkey")
                        .small()
                        .label(format!("快速对话快捷键  {current}"))
                        .disabled(busy)
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(db) = &s.local {
                                s.studio.mac.hotkey.toggle(db);
                                cx.notify();
                            }
                        })),
                )
                .child(muted("在其他应用中也能打开或聚焦快速对话。", cx)),
        );
        if binding.expanded {
            let mut choices = h_flex().gap_2().flex_wrap();
            for (i, key) in menu::hotkey::KEYS
                .into_iter()
                .map(Some)
                .chain([None])
                .enumerate()
            {
                let mut label = key.map_or("关闭快捷键", |key| key.label).to_owned();
                if key.is_some() && key == binding.suggestion {
                    label.push_str(" · 旧版");
                }
                choices = choices.child(
                    Button::new(("quick-hotkey-option", i))
                        .small()
                        .when(key.is_some() && key == binding.active(), |b| b.primary())
                        .label(label)
                        .disabled(busy)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if !s.studio.quitting
                                && !s.studio.migration.busy()
                                && let Some(db) = &s.local
                            {
                                s.studio.mac.hotkey.choose(key, db, &s.tx);
                                cx.notify();
                            }
                        })),
                );
            }
            row = row.child(choices).child(muted(
                "点击组合后启用全局快捷键。若其他应用也在使用，请选另一组。",
                cx,
            ));
        }
        if let Some(error) = &binding.error {
            row = row.child(muted(error.clone(), cx));
        }
        row
    }
    pub(super) fn studio_view(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let area = v_flex()
            .max_w(px(732.))
            .mx_auto()
            .w_full()
            .p_5()
            .gap_4()
            .text_size(px(14.));
        match self.page {
            Page::Meetings => {
                let reviewing = self.studio.review.is_some();
                let first = reviewing && self.studio.runtime.recording().is_none();
                let area = area
                    .children(self.minutes_card(cx))
                    .when(first, |v| v.child(self.speaker_review(cx)));
                #[cfg(target_os = "macos")]
                let area = area.child(self.capture_card(narrow, cx));
                #[cfg(not(target_os = "macos"))]
                let area = area.child(self.offline_meeting_card(cx));
                area.child(self.voice_catalog(cx))
                    .when(self.host.server.is_some(), |v| {
                        v.child(self.extension_meeting(cx))
                    })
                    .when(reviewing && !first, |v| v.child(self.speaker_review(cx)))
                    .child(self.job_list(true, narrow, cx))
            }
            Page::Web => area
                .when(
                    self.host.server.is_some() || !self.host.handoff_status.is_empty(),
                    |area| {
                        let mut row = h_flex().gap_2().flex_wrap();
                        for (n, destination) in crate::host::handoff::Destination::ALL
                            .iter()
                            .copied()
                            .enumerate()
                        {
                            row = row.child(
                                Button::new(("chrome-view", n))
                                    .label(destination.label())
                                    .disabled(self.host.opening_view())
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.host.request_view(destination);
                                        cx.notify();
                                    })),
                            );
                        }
                        #[cfg(target_os = "macos")]
                        if crate::meeting::snapshot::supported() {
                            for (n, view) in crate::host::handoff::Destination::IMAGES
                                .iter()
                                .copied()
                                .enumerate()
                            {
                                row = row.child(
                                    Button::new(("chrome-image", n))
                                        .label(view.label())
                                        .disabled(self.host.opening_view())
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.pick_for_mini(view, w, cx)
                                        })),
                                );
                            }
                        }
                        area.child(
                            v_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("在 Chrome 中打开"),
                                )
                                .child(row)
                                .when(!self.host.handoff_status.is_empty(), |box_| {
                                    box_.child(muted(self.host.handoff_status.clone(), cx))
                                }),
                        )
                    },
                )
                .child(self.tabs_card(cx))
                .child(self.web_card(cx))
                .when(self.studio.runtime.snapshot.is_some(), |v| {
                    v.child(self.page_card(cx))
                }),
            Page::Resources if self.studio.tools.hub.is_some() => area
                .child(self.resource_navigation(cx))
                .child(self.hub_view(cx)),
            Page::Resources => area.child(self.resource_navigation(cx)).when_else(
                self.studio.tools.show,
                |v| {
                    let tools = v.child(self.tools_view(cx));
                    #[cfg(target_os = "macos")]
                    let tools = tools.when(
                        !self.studio.tool_settings
                            && self.studio.tools.mode() == crate::execution::Mode::Terminal,
                        |v| v.child(self.desktop_card(cx)),
                    );
                    tools
                },
                |v| v.child(self.files_view(cx)),
            ),
            Page::Tasks => {
                if let Some(id) = self.delivery_editor.focused
                    && self
                        .studio
                        .plans
                        .active
                        .as_ref()
                        .is_some_and(|p| p.id == id)
                    && let Some(sources) = self.plan_sources(id, cx)
                {
                    return area
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("all-jobs")
                                        .small()
                                        .ghost()
                                        .label("返回全部任务")
                                        .icon(icon("arrow-left").size(px(14.)))
                                        .on_click(
                                            cx.listener(|s, _, w, cx| s.page(Page::Tasks, w, cx)),
                                        ),
                                )
                                .child(muted(format!("助手 #{id}"), cx)),
                        )
                        .child(sources)
                        .when(self.studio.runtime.busy(Service::Goals), |v| {
                            v.child(self.progress(Service::Goals, cx))
                        })
                        .child(self.schedules_view(cx))
                        .child(self.plans_view(cx));
                }
                let area = area.children(self.delivery_inbox(cx));
                let n = self.studio.runtime.running().len() + usize::from(self.busy());
                let area = area.child(heading(
                    "activity",
                    0x198679,
                    if n == 0 {
                        "当前没有运行中的任务"
                    } else {
                        "正在后台处理"
                    },
                    "切换页面不会打断任务。退出时结束任务，重开后保留记录。",
                    cx,
                ));
                let area = area.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("personal-todos")
                                .small()
                                .label("我的待办")
                                .on_click(
                                    cx.listener(|s, _, _, cx| crate::mini::tasks::open(s, cx)),
                                ),
                        )
                        .child(
                            Button::new("toggle-mini")
                                .small()
                                .label(if self.studio.mini.is_some() {
                                    "隐藏 Mini 小猫"
                                } else {
                                    "显示 Mini 小猫"
                                })
                                .disabled(self.studio.opening_mini)
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.menu_command(menu::Command::ToggleMini, w, cx)
                                })),
                        )
                        .child(
                            muted("点按小猫选操作，长按打开主窗口，拖动移位，右键隐藏。", cx)
                                .flex_1(),
                        ),
                );
                #[cfg(target_os = "macos")]
                let area = area.child(self.quick_chat_shortcut(cx));
                let area = area.when(self.can_background(), |v| {
                    v.child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("stay-in-menu")
                                    .small()
                                    .label(if self.host.keep_running {
                                        "改为关窗退出"
                                    } else {
                                        "改为关窗驻留"
                                    })
                                    .on_click(cx.listener(|s, _, _, cx| s.toggle_background(cx))),
                            )
                            .child(
                                Button::new("hide-workspace")
                                    .small()
                                    .label(
                                        if cfg!(target_os = "macos") && self.studio.menu.is_some() {
                                            "隐藏到菜单栏"
                                        } else {
                                            "转入后台"
                                        },
                                    )
                                    .on_click(cx.listener(|s, _, w, cx| s.background(w, cx))),
                            )
                            .child(
                                muted(
                                    if !self.host.keep_running {
                                        "关窗将退出。要保留任务，请先转入后台。"
                                    } else if cfg!(target_os = "macos")
                                        && self.studio.menu.is_some()
                                    {
                                        "关窗后继续运行。从菜单栏返回，按 ⌘Q 退出。"
                                    } else if cfg!(target_os = "macos") {
                                        "关窗后继续运行。重新打开应用返回，按 ⌘Q 退出。"
                                    } else {
                                        "关窗后继续运行。重新打开应用返回，按 Ctrl+Q 退出。"
                                    },
                                    cx,
                                )
                                .flex_1(),
                            ),
                    )
                });
                area.when(self.busy(), |v| {
                    v.child(
                        h_flex()
                            .gap_2()
                            .child(icon("message-square"))
                            .child(div().flex_1().child("正在生成对话回复"))
                            .child(
                                Button::new("cancel-generation")
                                    .small()
                                    .label("停止生成")
                                    .on_click(cx.listener(|s, _, _, cx| s.stop(cx))),
                            ),
                    )
                })
                .child(self.plans_view(cx))
                .child(self.schedules_view(cx))
                .child(self.job_list(false, narrow, cx))
            }
            _ => area,
        }
    }
    fn extension_meeting(&self, cx: &Context<Self>) -> Div {
        let state = &self.host.meetings;
        let model = self.active_endpoint().ok().filter(|e| {
            e.provider() == crate::inference::Provider::Local && !self.chosen.trim().is_empty()
        });
        let card = box_view(cx)
            .child(heading(
                "globe",
                0x17837c,
                "Chrome 会议转写",
                state.label(),
                cx,
            ))
            .child(h_flex().child(if state.granted() {
                Button::new("revoke-panel-meeting")
                    .small()
                    .label("结束授权")
                    .on_click(cx.listener(|s, _, _, cx| s.revoke_meeting(cx)))
            } else {
                Button::new("approve-panel-meeting")
                    .small()
                    .label("允许一次 Whisper 转写")
                    .disabled(
                        self.host.peers.len() != 1
                            || state.external_proposal().is_some()
                            || self.studio.runtime.busy(Service::Meeting)
                            || state.busy(),
                    )
                    .on_click(cx.listener(|s, _, _, cx| s.approve_meeting(cx)))
            }))
            .when_some(state.external_proposal(),|card,(identity,target,approved)|{
                let live=identity.clone();
                let text=if state.external_live(){
                    "已允许一次实时外部转写。Chrome 将在开始前核对音频来源。不保存音频，结束授权可停止后续发送，已发送的音频无法撤回。"
                }else if approved {
                    "已允许仅一份文件。Chrome 将在发送前确认文件、接收方与时长。结束授权可停止后续发送，已发送的音频无法撤回。"
                }else{
                    "请核对下方服务，仅授权一种用途。文件或实时音频将逐段发送。密钥仅在本次连接临时使用，音频不保存在桌面，转写文字可存入本机。"
                };
                card.child(muted(text,cx)).child(div().text_sm().child(target))
                    .when(!approved,|card|card.child(h_flex().gap_2().flex_wrap()
                        .child(Button::new("allow-external-audio").small().label("允许一次外部文件转写")
                        .disabled(!self.can_share_meeting())
                        .on_click(cx.listener(move|s,_,_,cx|s.approve_external(&identity,cx))))
                        .child(Button::new("allow-external-live").small().label("允许一次实时外部转写")
                            .disabled(!self.can_share_meeting())
                            .on_click(cx.listener(move|s,_,_,cx|s.approve_external_live(&live,cx))))
                        .child(Button::new("refuse-external-audio").small().ghost().label("拒绝并清除")
                        .on_click(cx.listener(|s,_,_,cx|s.revoke_meeting(cx))))))
            })
            .when(!state.granted() && state.external_proposal().is_none(), |card| card
                .child(muted("侧栏上传音频时，仅保存识别文字。一次一个文件，最长 3 小时。",cx))
                .child(h_flex().child(Button::new("approve-panel-file").small().label("允许转写一份音频文件")
                    .disabled(!self.can_share_meeting())
                    .on_click(cx.listener(|s,_,_,cx|s.approve_meeting_file(cx)))))
                .child(muted("聊天听写在 Chrome 开始。按住快捷键或点话筒后，松开或停止会将文字填回侧栏。桌面不保存听写音频或文字。",cx))
                .child(h_flex().child(Button::new("approve-panel-dictation").small().label("允许一次聊天听写")
                    .disabled(!self.can_share_meeting() || !self.can_switch_voice())
                    .on_click(cx.listener(|s,_,_,cx|s.approve_dictation(cx)))))
                .child(muted("也可以仅导入和整理一份会议文字，5 分钟内本机保留各版。不启用录音、录屏或模型。",cx))
                .child(h_flex().child(Button::new("approve-panel-text").small().label("仅允许本次文字编辑")
                    .disabled(!self.can_share_meeting())
                    .on_click(cx.listener(|s,_,_,cx|s.approve_meeting_text(cx))))));
        #[cfg(target_os = "macos")]
        let card = card.when(!state.granted() && state.external_proposal().is_none(),|card|card
                .child(muted("也可使用 macOS 当前系统语言进行设备端识别。需系统语音权限，不支持时停止，不会切换到云端。",cx))
                .child(h_flex().child(Button::new("approve-panel-speech").small().label("允许一次 macOS 系统转写")
                    .disabled(self.host.peers.len()!=1 || self.studio.runtime.busy(Service::Meeting)||state.busy())
                    .on_click(cx.listener(|s,_,_,cx|s.approve_system_speech(cx))))));
        card.when(state.can_approve_grouping(),|card|card
                .child(muted("可选实验功能。仅在本次转写时临时计算每段音高和频谱，分组由你另行触发。特征不会写入文件。",cx))
                .child(h_flex().child(Button::new("approve-panel-grouping").small().label("允许本次声学分组")
                    .on_click(cx.listener(|s,_,_,cx|s.approve_meeting_grouping(cx)))))
                .when(self.studio.voice.speaker_path().is_some(),|card|card
                   .child(muted("也可选择 3D-Speaker，逐段在本机计算匿名声音特征。仅本场可用，分组结果需要复核。",cx))
                   .child(h_flex().child(Button::new("approve-panel-embedding").small().label("本次使用 3D-Speaker")
                     .on_click(cx.listener(|s,_,_,cx|s.approve_embedding(cx)))))))
            .when(state.grouping_enabled(),|card|card.child(muted("已允许临时声学分析。转写结束后 5 分钟内可在侧栏按声音分组一次，结束授权后清除特征。",cx)))
            .when(self.can_approve_meeting_edits(),|card|card
                .child(muted("允许侧栏为刚结束的转写另存校订稿。原稿保留，不会发送给模型。",cx))
                .child(h_flex().child(Button::new("approve-panel-edits").small().label("允许校订本次转写")
                    .on_click(cx.listener(|s,_,_,cx|s.approve_meeting_edits(cx))))))
            .when(state.can_approve_recording(), |card|card
                .child(muted("可额外允许 Chrome 保存本次录音，或录屏和声音。请先取得参会者同意，开始前仍需在扩展中主动选择共享范围。",cx))
                .child(h_flex().gap_2().flex_wrap().child(Button::new("approve-panel-wave").small().label("仅本次允许保存录音")
                    .on_click(cx.listener(|s,_,_,cx|s.approve_meeting_wave(cx))))
                    .child(Button::new("approve-panel-video").small().label("仅本次允许保存录屏")
                    .on_click(cx.listener(|s,_,_,cx|s.approve_meeting_video(cx))))))
            .when(state.wave_allowed(),|card|card.child(muted("已允许保留本次麦克风录音，含中断片段。此连接结束或转写完成 5 分钟后，录音仅可在本机访问。",cx)))
            .when(state.video_allowed(),|card|card.child(muted("已允许保留本次录屏和声音，含中断片段。此连接结束或转写完成 5 分钟后，录屏仅可在本机访问。",cx)))
            .when(state.verifying_recording(),|card|card.child(muted("录屏已收齐，正在校验完整音轨。中断后可在下方档案中重新校验。",cx)))
            .when(state.dictating(),|card|{
                let detail=model.as_ref().map(|m|format!("{} · {}。授权后，开启纠错的侧栏可将本次原文交给该地址。网关仍可能转发。",self.chosen,m.base()))
                    .unwrap_or_else(||"选择本机对话模型后可单独授权纠错。".into());
                card.child(muted(detail,cx)).child(h_flex().child(if state.assistant_enabled(){
                    Button::new("revoke-dictation-refine").small().label("停止纠错").on_click(cx.listener(|s,_,_,cx|s.revoke_meeting_assistant(cx)))
                }else{
                    Button::new("approve-dictation-refine").small().label("允许一次听写纠错").disabled(model.is_none())
                        .on_click(cx.listener(|s,_,_,cx|s.approve_meeting_assistant(cx)))
                }))
            })
            .when(state.granted() && !state.sharing() && !state.importing_file() && !state.dictating() && state.external_proposal().is_none(), |card| {
                let enabled = state.assistant_enabled();
                let translation=self.translation_destination();
                let main = self.text_target(false).ok().filter(|m| m.endpoint.provider() == crate::inference::Provider::Local);
                let minutes = self.meeting_local_target(ModelTask::Minutes);
                let detail = match (&main, &minutes) {
                    (Some(chat), Some(notes)) => format!(
                        "会议助手 · {} · {}\n会议纪要 · {} · {}\n{translation}\n本次扩展会议可向以上接收方发送转写、笔记、选定的技能和知识及输入的文字。画面复核需另行授权。本机网关可能转发。结果保存在本机，不会自动加入知识库。",
                        chat.name,chat.endpoint.base(),notes.name,notes.endpoint.base()
                    ),
                    (None, _) => "翻译与会议助手需单独授权，请先选择本机对话模型。".into(),
                    _ => "请先在设置中核对会议纪要的本机模型。".into(),
                };
                card.child(muted(detail,cx)).child(h_flex().child(if enabled {
                    Button::new("end-panel-assistant").small().label("撤销助手授权")
                    .on_click(cx.listener(|s,_,_,cx|s.revoke_meeting_assistant(cx)))
                } else {
                    Button::new("approve-panel-assistant").small().label("仅本次允许翻译与会议助手")
                    .disabled(main.is_none() || minutes.is_none())
                    .on_click(cx.listener(move|s,_,_,cx|{
                        if main.as_ref().is_some_and(|m|s.unchanged_text_target(m,false))
                            && minutes.as_ref().is_some_and(|m|s.unchanged_task_target(m,ModelTask::Minutes))
                            && s.translation_destination()==translation{s.approve_meeting_assistant(cx)}
                        else{s.notice="会议模型已变化，请重新核对。".into();cx.notify()}
                    }))
                }))
            })
            .when(state.can_approve_vision(),|card|{
                let visual = self.meeting_local_target(ModelTask::Visual);
                let detail = visual.as_ref().map(|m|format!(
                    "会议画面 · {} · {}\n在扩展中逐批确认后，选定的录屏画面及相邻转写将发送到此本机模型。网关可能转发。",
                    m.name, m.endpoint.base()
                )).unwrap_or_else(|| "请先在设置中核对会议画面的本机模型。".into());
                card.child(muted(detail,cx))
                    .child(h_flex().child(Button::new("approve-panel-vision").small().label("允许本次画面复核")
                        .disabled(visual.is_none())
                        .on_click(cx.listener(move|s,_,_,cx|{
                            if visual.as_ref().is_some_and(|m|s.unchanged_task_target(m,ModelTask::Visual)){
                                s.approve_meeting_vision(cx)
                            } else {
                                s.notice="会议画面模型已变化，请重新核对。".into();
                                cx.notify()
                            }
                        }))))
            })
            .when(state.vision_allowed(),|card|card.child(muted("已允许本次画面复核，撤销助手授权可停止。",cx)))
            .when_some(state.visual_retry(), |card, (_, meeting, count)| {
                let meeting = meeting.to_owned();
                card.child(muted(format!("有 {count} 张画面未取得结果。原请求可能已送达，请核对后再发送。仅本次授权期间可恢复。"),cx))
                    .child(h_flex().child(Button::new("resume-panel-vision").small()
                        .label("打开原会议核对画面").disabled(self.host.opening_view())
                        .on_click(cx.listener(move |s,_,_,cx| {
                            s.host.request_visual_retry(&meeting);
                            cx.notify();
                        }))))
                    .when(!self.host.handoff_status.is_empty(), |v|v.child(muted(self.host.handoff_status.clone(),cx)))
            })
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn capture_card(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let rt = &self.studio.runtime;
        let busy = rt.busy(Service::Meeting);
        let blocker = self.recording_blocker();
        let source = self.studio.mac.source;
        let choices = [
            (Source::Microphone, "mic", "录音"),
            (Source::Screen, "monitor", "录屏"),
            (Source::ScreenAndMic, "video", "录屏 + 讲话"),
        ];
        let model = self
            .studio
            .mac
            .model
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|f| format!("本机转写  ·  {}", f.to_string_lossy()))
            .unwrap_or_else(|| "转写需要 Whisper 权重".into());
        let sub = match source {
            Source::Microphone => "将声音保存为 WAV，录音前请征得参会者同意。",
            _ => "用系统选择器指定画面，保存为 MP4。需要 macOS 15 或以上，录制前请征得同意。",
        };
        box_view(cx)
            .gap_4()
            .when(narrow, |v| v.gap_2().p_3())
            .child(heading("audio-lines", 0x6658d7, source.label(), sub, cx))
            .child(
                h_flex()
                    .p_1()
                    .rounded(px(12.))
                    .bg(t.muted)
                    .gap_1()
                    .children(
                        choices
                            .into_iter()
                            .enumerate()
                            .map(|(i, (mode, name, label))| {
                                let active = mode == source;
                                h_flex()
                                    .id(("capture-mode", i))
                                    .test_support()
                                    .cursor_pointer()
                                    .flex_1()
                                    .gap_1p5()
                                    .justify_center()
                                    .rounded(px(9.))
                                    .h(px(36.))
                                    .text_size(px(13.))
                                    .text_color(t.secondary_foreground)
                                    .when(active, |d| {
                                        d.bg(t.background).text_color(t.primary).shadow_sm()
                                    })
                                    .when(!busy, |d| {
                                        d.hover(|d| d.bg(t.background)).on_click(cx.listener(
                                            move |s, _, _, cx| {
                                                if !s.studio.runtime.busy(Service::Meeting) {
                                                    s.studio.mac.source = mode;
                                                    cx.notify()
                                                }
                                            },
                                        ))
                                    })
                                    .child(icon(name).size(px(15.)))
                                    .child(label)
                            }),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .when_else(
                        busy,
                        |d| d.child(self.progress(Service::Meeting, cx)),
                        |d| {
                            d.child(
                                Button::new("record")
                                    .primary()
                                    .disabled(blocker.is_some())
                                    .icon(icon("circle").size(px(13.)))
                                    .label(if source == Source::Microphone {
                                        "开始录音"
                                    } else {
                                        "选择画面并录制"
                                    })
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.start_recording(source, w, cx);
                                    })),
                            )
                        },
                    )
                    .child(
                        Button::new("import")
                            .ghost()
                            .icon(icon("folder-open"))
                            .label("导入文件")
                            .tooltip("WAV、MP3（最多 512 MiB）、MP4、M4A 或 WebM（Opus 音轨）")
                            .disabled(busy || blocker.is_some())
                            .on_click(cx.listener(|s, _, _, cx| s.pick_file(false, cx))),
                    )
                    .when(!narrow && !busy, |d| {
                        d.child(muted("WAV / MP3 / MP4 / M4A / WebM", cx))
                    }),
            )
            .when_some(blocker, |d, message| {
                d.child(muted(message, cx).id("record-unavailable").test_support())
            })
            .when(blocker.is_none() && !rt.media_status.is_empty(), |v| {
                v.child(
                    muted(rt.media_status.clone(), cx)
                        .id("record-feedback")
                        .test_support()
                        .text_color(t.secondary_foreground),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .pt_3()
                    .border_t_1()
                    .border_color(t.border)
                    .child(icon("hard-drive").text_color(t.muted_foreground))
                    .child(muted(model, cx).flex_1().min_w_0().truncate())
                    .child(
                        Button::new("whisper")
                            .small()
                            .ghost()
                            .label("选择权重")
                            .disabled(busy || blocker.is_some())
                            .on_click(cx.listener(|s, _, _, cx| s.pick_file(true, cx))),
                    ),
            )
            .when(
                self.studio.speech_model().is_some() || self.studio.captions.is_some(),
                |v| v.child(self.caption_panel(cx)),
            )
    }
    #[cfg(not(target_os = "macos"))]
    fn offline_meeting_card(&self, cx: &Context<Self>) -> Div {
        self.audio_card(false, cx)
    }
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn audio_card(&self, mini: bool, cx: &Context<Self>) -> Div {
        let available = if mini {
            self.studio.mini_meeting.is_some() && self.audio_available()
        } else {
            self.can_use_local_audio()
        };
        let rt = &self.studio.runtime;
        let busy = rt.busy(Service::Meeting);
        let model = self
            .studio
            .speech_model()
            .and_then(|p| p.file_name()?.to_str())
            .map(|name| format!("已选择 {name}，转写前会校验权重。"))
            .unwrap_or_else(|| {
                "可选 Whisper small、medium 或 large-v3-turbo 原版 GGML 权重。".into()
            });
        box_view(cx)
            .child(heading(
                "audio-lines",
                0x6559ce,
                "会议录音与转写",
                "录制系统默认输入，或导入 WAV 和带 Opus 音轨的 WebM。停止后可从下方记录选择本机转写。",
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("record-mic")
                            .primary()
                            .icon(icon("circle").size(px(13.)))
                            .label(if rt.mic_retry { "重试麦克风录音" } else { "麦克风录音" })
                            .disabled(!available)
                            .on_click(cx.listener(|s,_,w,cx|s.ask_default_mic(w,cx))),
                    )
                    .child(
                        Button::new("import")
                            .icon(icon("folder-open"))
                            .label("导入录音")
                            .disabled(!available)
                            .on_click(cx.listener(|s, _, _, cx| s.pick_file(false, cx))),
                    )
                    .child(
                        Button::new("select-whisper")
                            .label(if self.studio.speech_model().is_some() {
                                "更换转写模型"
                            } else {
                                "选择转写模型"
                            })
                            .disabled(!available)
                            .on_click(cx.listener(|s, _, _, cx| s.pick_file(true, cx))),
                    ),
            )
            .child(muted(model, cx).min_w_0().truncate())
            .when(self.studio.speech_model().is_some() || self.studio.captions.is_some(),
                 |v| v.child(self.caption_panel(cx)))
            .when(!mini&&self.review_busy(), |v|v.child(self.listen_card(cx)))
            .when(mini&&self.review_busy(),|v|v.child(muted("请先在主窗口结束回听或校阅。",cx)))
            .when(busy, |v| v.child(self.progress(Service::Meeting, cx)))
            .when(!rt.media_status.is_empty(), |v| {
                v.child(muted(rt.media_status.clone(), cx))
            })
    }
    pub(super) fn progress(&self, service: Service, cx: &Context<Self>) -> Div {
        let Some(j) = self
            .studio
            .runtime
            .running()
            .iter()
            .find(|j| j.kind.service() == service)
        else {
            return div();
        };
        let id = j.id;
        let stop = if j.stopping() {
            "结束中"
        } else if j.recording() && j.ready.is_some() {
            "停止并保存"
        } else {
            "停止"
        };
        h_flex()
            .gap_2()
            .child(muted(format!("{}…", j.kind.label()), cx))
            .child(
                Button::new(("cancel-job", id as usize))
                    .small()
                    .label(stop)
                    .disabled(j.stopping())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if service == Service::Meeting
                            && let Some(captions) = &s.studio.captions
                        {
                            captions.disable();
                        }
                        s.studio.runtime.stop(id);
                        cx.notify()
                    })),
            )
    }
    fn job_list(&self, meetings: bool, narrow: bool, cx: &Context<Self>) -> Div {
        let rows = if meetings {
            &self.studio.meetings
        } else {
            &self.studio.history
        };
        let receiver = meetings
            .then(|| self.task_target(ModelTask::Minutes).ok())
            .flatten()
            .map(|m| format!("{} · {}", m.name, m.endpoint.base()));
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(if meetings {
                        if self.studio.archived_meetings {
                            "已归档的会议文件"
                        } else {
                            "最近的会议文件"
                        }
                    } else {
                        "任务记录"
                    }))
                    .when(!meetings, |v| v.child(muted("最新在前", cx)))
                    .when(meetings, |v| {
                        v.child(
                            h_flex().gap_2().child(muted("仅保存在本机", cx)).child(
                                Button::new("meeting-archive-list")
                                    .small()
                                    .ghost()
                                    .label(if self.studio.archived_meetings {
                                        "返回最近会议"
                                    } else {
                                        "已归档"
                                    })
                                    .disabled(
                                        self.studio.migration.busy()
                                            || self.studio.minutes_setup.editing(),
                                    )
                                    .on_click(
                                        cx.listener(|s, _, _, cx| s.show_meeting_archive(cx)),
                                    ),
                            ),
                        )
                    }),
            )
            .when(rows.is_empty(), |v| {
                v.child(
                    v_flex()
                        .items_center()
                        .px_4()
                        .py_8()
                        .gap_3()
                        .rounded(px(14.))
                        .bg(cx.theme().muted)
                        .child(badge(
                            if meetings {
                                "file-volume"
                            } else {
                                "list-checks"
                            },
                            0x635ad0,
                            cx,
                        ))
                        .child(muted(
                            if meetings && self.studio.archived_meetings {
                                "暂无已归档会议。归档不会删除本机文件。"
                            } else if meetings && !cfg!(target_os = "macos") {
                                "支持单声道或双声道 WAV 及 WebM（Opus），最长 3 小时。"
                            } else if meetings {
                                "录制或导入后，在这里转写并整理纪要。"
                            } else {
                                "这里会显示任务进度和执行结果。"
                            },
                            cx,
                        )),
                )
            })
            .children(
                rows.iter()
                    .map(|j| self.job_row(j, meetings, narrow, receiver.as_deref(), cx)),
            )
            .when(rows.len() == self.studio.limit, |v| {
                v.child(
                    Button::new("show-more")
                        .ghost()
                        .label("查看更多")
                        .on_click(cx.listener(|s, _, _, cx| s.more_jobs(cx))),
                )
            })
    }
    fn job_row(
        &self,
        job: &Job,
        meetings: bool,
        narrow: bool,
        receiver: Option<&str>,
        cx: &Context<Self>,
    ) -> Div {
        let id = job.id;
        let key = id as usize;
        let media = job.kind.meeting();
        let t = cx.theme();
        let busy =
            self.studio.runtime.busy(job.kind.service()) || (meetings && self.host.meetings.busy());
        let related = job
            .parent
            .map(|p| format!("  ·  来自 #{p}"))
            .unwrap_or_default();
        let summary = h_flex()
            .flex_1()
            .gap_3()
            .child(if job.kind == Kind::Plan {
                badge("list-checks", 0x7361c5, cx)
            } else if job.kind.service() == Service::Tools {
                badge("terminal", 0x29806a, cx)
            } else if job.kind == Kind::Folder {
                badge("folder", 0x635ad0, cx)
            } else if !media {
                badge("globe", 0x17837c, cx)
            } else if job.kind.media() {
                badge("audio-lines", 0x6058cc, cx)
            } else {
                badge("file-text", 0xb27830, cx)
            })
            .child(
                v_flex()
                    .gap_1()
                    .child(format!("{}  ·  #{}", job.kind.label(), id))
                    .child(muted(
                        format!("{}{}  ·  {}", job.date, related, job.status()),
                        cx,
                    )),
            );
        let buttons = h_flex()
            .gap_1()
            .flex_wrap()
            .when(job.shareable_text(), |d| {
                d.child(
                    Button::new(("follow-material", key))
                        .small()
                        .label(if job.kind == Kind::Minutes {
                            "跟进纪要"
                        } else {
                            "用于助手"
                        })
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.add_material(store::delivery::Origin::Meeting(id), w, cx)
                        })),
                )
            })
            .when_some(
                job.parent
                    .filter(|_| job.kind == Kind::Draft && !job.active()),
                |d, plan| {
                    d.child(
                        Button::new(("draft-result", key))
                            .small()
                            .label("查看结果")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.open_schedule_result(plan, id, w, cx)
                            })),
                    )
                },
            )
            .when(job.saved() && job.kind == Kind::Plan, |d| {
                d.child(
                    Button::new(("open-plan", key))
                        .small()
                        .label("查看清单")
                        .on_click(cx.listener(move |s, _, w, cx| s.open_plan(id, w, cx))),
                )
            })
            .when(job.active() && !meetings, |d| {
                d.child(self.progress(job.kind.service(), cx))
            })
            .when(
                meetings && media && (job.saved() || job.archived()) && !job.purging(),
                |d| {
                    d.child(Button::new(("meeting-archive",key)).small().ghost()
                    .label(if job.archived(){"恢复会议"}else{"归档"})
                    .tooltip("一并处理本场关联档案，文件仍保留在本机。请先结束扩展授权并关闭校阅。")
                    .disabled(!self.archive_available())
                    .on_click(cx.listener(move|s,_,w,cx|s.move_meeting(id,w,cx))))
                },
            )
            .when(meetings && media && job.archived(), |d| {
                d.child(
                    Button::new(("meeting-purge", key))
                        .small()
                        .ghost()
                        .label(if job.purging() {
                            "继续清理"
                        } else {
                            "永久清理"
                        })
                        .tooltip("仅清理这场会议已归档的本机副本，需在桌面再次确认。")
                        .disabled(!self.archive_available())
                        .on_click(cx.listener(move |s, _, w, cx| s.purge_meeting(id, w, cx))),
                )
            });
        #[cfg(not(target_os = "macos"))]
        let buttons = buttons.when_some(
            meetings.then(|| self.playable_recording(job)).flatten(),
            |d, audio| {
                d.child(
                    Button::new(("listen", key))
                        .small()
                        .ghost()
                        .icon(icon("volume-2").size(px(14.)))
                        .label(if audio == id {
                            "回听"
                        } else {
                            "回听关联录制"
                        })
                        .disabled(!self.can_use_local_audio())
                        .on_click(cx.listener(move |s, _, _, cx| s.play_job(id, audio, cx))),
                )
            },
        );
        let buttons = buttons.when(
            meetings && job.shareable_text() && self.host.server.is_some(),
            |d| {
                d.child(
                    Button::new(("share-meeting", key))
                        .small()
                        .ghost()
                        .label("侧栏只读")
                        .tooltip("仅向当前 Chrome 连接分享本版转写，选择纪要时同时分享该份纪要")
                        .disabled(!self.can_share_meeting())
                        .on_click(cx.listener(move |s, _, w, cx| s.share_meeting(id, w, cx))),
                )
            },
        );
        let buttons = buttons.when(
            meetings
                && job.saved()
                && job.archive_only()
                && job.kind == Kind::Import
                && job.detail == crate::store::jobs::extension::media::seal::WAITING,
            |d| {
                let state = &self.host.meetings;
                let running = state.checking_recording(id);
                d.child(
                    Button::new(("recheck-recording", key))
                        .small()
                        .label(if running {
                            "停止校验"
                        } else {
                            "重新校验音轨"
                        })
                        .disabled(!running && (busy || state.busy() || state.granted()))
                        .on_click(cx.listener(move |s, _, _, cx| s.recheck_recording(id, cx))),
                )
            },
        );
        let buttons = buttons.when(
            meetings && job.saved() && !job.archive_only() && job.kind != Kind::Visual,
            |d| {
                d.child(
                    Button::new(("review", key))
                        .small()
                        .label(if job.kind == Kind::Transcribe {
                            "校阅与问答"
                        } else {
                            "查看档案"
                        })
                        .on_click(cx.listener(move |s, _, w, cx| s.open_review(id, w, cx))),
                )
            },
        );
        let buttons = buttons
            .when(
                media
                    && (job.saved()
                        || job.state == "interrupted"
                        || (job.state == "error" && job.kind.media() && job.kind != Kind::Import)),
                |d| {
                    d.child(
                        Button::new(("reveal", key))
                            .ghost()
                            .small()
                            .icon(icon("folder-open"))
                            .tooltip(if cfg!(target_os = "macos") {
                                "在访达中显示"
                            } else {
                                "在文件夹中显示"
                            })
                            .on_click(cx.listener(move |s, _, _, cx| s.inspect_file(id, true, cx))),
                    )
                },
            )
            .when(meetings && job.saved() && job.kind == Kind::Visual, |d| {
                d.child(
                    Button::new(("view-visual", key))
                        .small()
                        .label("查看画面文字")
                        .disabled(self.studio.migration.busy())
                        .on_click(cx.listener(move |s, _, _, cx| s.read_visual(id, cx))),
                )
            })
            .when(media && job.saved() && job.kind != Kind::Visual, |d| {
                d.child(
                    Button::new(("play", key))
                        .small()
                        .ghost()
                        .label("打开")
                        .on_click(cx.listener(move |s, _, _, cx| s.inspect_file(id, false, cx))),
                )
            })
            .when(
                meetings
                    && job.saved()
                    && (job.archive_only() || (job.kind.media() && !job.can_transcribe())),
                |d| {
                    d.child(muted(
                        if job.kind == Kind::Transcribe {
                            "实时转写片段 · 仅归档"
                        } else if !cfg!(target_os = "macos") && !job.archive_only() {
                            "仅归档 · 支持 WAV 和 WebM（Opus）转写"
                        } else {
                            "未完成校验的录制仅归档"
                        },
                        cx,
                    ))
                },
            )
            .when(meetings && job.can_transcribe(), |d| {
                d.child(
                    Button::new(("transcribe", key))
                        .small()
                        .label("本机转写")
                        .disabled(busy)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(model) = s.studio.speech_model().cloned() {
                                s.run_task(Request::Transcribe(id, model), cx)
                            } else {
                                s.pick_file(true, cx)
                            }
                        })),
                )
            });
        let can_summarize =
            meetings && job.saved() && job.kind == Kind::Transcribe && !job.archive_only();
        let phase = self.studio.minutes_phase(id).filter(|_| can_summarize);
        let setup = &self.studio.minutes_setup;
        let buttons = buttons.when(can_summarize, |d| {
            d.child(
                Button::new(("minutes-edit", key))
                    .small()
                    .ghost()
                    .label(if setup.has_snapshot(id) {
                        "纪要设置 · 已配置"
                    } else {
                        "纪要设置"
                    })
                    .disabled(
                        self.studio.model_pending()
                            || setup.editing()
                            || self.studio.migration.busy(),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| s.edit_minutes(Some(id), w, cx))),
            )
            .child(
                Button::new(("minutes", key))
                    .small()
                    .label(match phase {
                        Some(MinutesPhase::Reading) => "读取中…",
                        Some(MinutesPhase::Confirm) => "等待确认",
                        _ if receiver.is_none() => "设置模型",
                        _ => "生成纪要",
                    })
                    .disabled(busy || self.studio.model_pending() || setup.editing())
                    .on_click(cx.listener(move |s, _, w, cx| s.ask_model(Some(id), w, cx))),
            )
        });
        v_flex()
            .gap_2()
            .border_b_1()
            .border_color(t.border)
            .py_3()
            .child(
                if narrow {
                    v_flex().gap_2()
                } else {
                    h_flex().gap_2()
                }
                .child(summary)
                .child(buttons),
            )
            .when_some(phase, |row, phase| {
                row.child(self.minutes_feedback(id, phase, cx))
            })
            .when(meetings && job.kind == Kind::Visual && job.saved(), |d| {
                d.child(muted(job.detail.clone(), cx))
                    .children(self.visual_body(id, cx))
            })
            .when(!job.active() && (!job.saved() || !media), |d| {
                d.child(muted(job.detail.clone(), cx))
            })
            .when(can_summarize, |row| {
                row.children(self.minutes_editor(Some(id), cx))
                    .when_some(receiver, |d, target| {
                        d.child(muted(
                            format!(
                                "纪要模型 · {target}。确认后发送转写与所选资料，网关可能转发。"
                            ),
                            cx,
                        ))
                    })
            })
    }
    fn minutes_feedback(&self, transcript: u64, phase: MinutesPhase, cx: &Context<Self>) -> Div {
        use MinutesPhase::*;
        let mut saved = None;
        let (symbol, color, text) = match phase {
            Reading => ("file-text", 0x6058cc, "正在本机核对转写文件…".to_owned()),
            Confirm => (
                "file-text",
                0x6058cc,
                "请在弹窗中核对模型和发送范围。确认前不会发送。".into(),
            ),
            Cancelled => ("x", 0x718096, "已取消生成纪要，未发送转写。".into()),
            Blocked(reason) => ("x", 0xb64a3c, reason.into()),
            Submitted(run) => {
                // Render only this submission. A previous result or an unrelated
                // service error must never stand in for the current request.
                let result = self.studio.meetings.iter().find(|job| {
                    job.id == run && job.kind == Kind::Minutes && job.parent == Some(transcript)
                });
                if let Some(active) = self
                    .studio
                    .runtime
                    .running()
                    .iter()
                    .find(|r| r.id == run && r.kind == Kind::Minutes)
                {
                    (
                        "sparkles",
                        0x6058cc,
                        if active.stopping() {
                            "正在停止生成纪要…"
                        } else {
                            "正在生成纪要…"
                        }
                        .into(),
                    )
                } else if result.is_some_and(Job::saved) {
                    saved = Some(run);
                    (
                        "circle-check",
                        0x17837c,
                        format!("纪要 #{run} 已保存到本机。"),
                    )
                } else if result.is_some_and(|job| job.state == "stopped") {
                    (
                        "x",
                        0x718096,
                        "已停止生成纪要，已发送的转写无法撤回。".into(),
                    )
                } else {
                    (
                        "x",
                        0xb64a3c,
                        "纪要未完成，请检查转写文件和模型连接后重试。".into(),
                    )
                }
            }
        };
        h_flex()
            .gap_2()
            .rounded(px(8.))
            .bg(Hsla::from(rgb(color)).opacity(if cx.theme().is_dark() { 0.16 } else { 0.07 }))
            .px_2()
            .py_1()
            .child(badge(symbol, color, cx).size(px(24.)).rounded(px(6.)))
            .child(div().flex_1().min_w_0().text_size(px(13.)).child(text))
            .when_some(saved, |row, id| {
                row.child(
                    Button::new(("open-minutes", id as usize))
                        .small()
                        .ghost()
                        .label("打开纪要")
                        .on_click(cx.listener(move |s, _, _, cx| s.inspect_file(id, false, cx))),
                )
            })
    }
    fn web_card(&self, cx: &Context<Self>) -> Div {
        let rt = &self.studio.runtime;
        let busy = rt.busy(Service::Web);
        let live = rt.connected();
        box_view(cx)
            .gap_4()
            .child(heading(
                "globe",
                0x16857b,
                if live {
                    "临时浏览器已连接"
                } else {
                    "在独立窗口中浏览"
                },
                "使用本机 Chrome，临时资料与日常账号分开。关闭会话会清理临时资料。",
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.studio.web.address).disabled(busy)),
                    )
                    .child(
                        Button::new("visit")
                            .primary()
                            .label(if live { "前往" } else { "打开" })
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, _, cx| s.navigate(cx))),
                    ),
            )
            .when(live, |v| {
                v.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("web-back")
                                .ghost()
                                .small()
                                .icon(icon("arrow-left"))
                                .label("后退")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.run_task(Request::Operate(Action::Back), cx)
                                })),
                        )
                        .child(
                            Button::new("web-read")
                                .ghost()
                                .small()
                                .icon(icon("refresh-cw"))
                                .label("重新读取")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.run_task(Request::Operate(Action::Read), cx)
                                })),
                        )
                        .child(
                            Button::new("web-close")
                                .ghost()
                                .small()
                                .label("关闭会话")
                                .on_click(
                                    cx.listener(|s, _, _, cx| s.run_task(Request::Close, cx)),
                                ),
                        ),
                )
            })
            .when(busy, |v| v.child(self.progress(Service::Web, cx)))
            .when(!busy && !rt.web_status.is_empty(), |v| {
                v.child(muted(rt.web_status.clone(), cx))
            })
            .when(!busy && !live, |v| {
                v.child(
                    v_flex()
                        .bg(cx.theme().muted)
                        .rounded(px(12.))
                        .p_4()
                        .gap_3()
                        .child(muted("打开网页后可以", cx))
                        .child(
                            h_flex()
                                .gap_3()
                                .child(icon("scan-text"))
                                .child("读取正文，查看可操作的控件"),
                        )
                        .child(
                            h_flex()
                                .gap_3()
                                .child(icon("mouse-pointer-2"))
                                .child("逐项点击或填写普通字段"),
                        )
                        .child(
                            h_flex()
                                .gap_3()
                                .child(icon("sparkles"))
                                .child("选择模型分析页面，自己决定下一步"),
                        ),
                )
            })
    }
    fn page_card(&self, cx: &Context<Self>) -> Div {
        let rt = &self.studio.runtime;
        let Some(page) = &rt.snapshot else {
            return div();
        };
        let busy = rt.busy(Service::Web);
        let tip = if self.chosen.is_empty() {
            "设置模型后可按需发送当前页面。".into()
        } else {
            format!(
                "分析时把问题、标题、正文和控件名称发给 {}。网关可能转发内容。",
                self.destination()
            )
        };
        let suggested = rt.advice.as_ref().and_then(|a| a.click);
        v_flex()
            .gap_3()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(page.title.clone()),
            )
            .child(muted(page.url.clone(), cx))
            .child(
                div()
                    .id("page-text")
                    .max_h(px(155.))
                    .overflow_y_scroll()
                    .p_3()
                    .rounded(px(10.))
                    .bg(cx.theme().muted)
                    .child(page.text.clone()),
            )
            .when(page.truncated, |v| {
                v.child(muted("页面较长，仅读取部分内容。", cx))
            })
            .child(
                box_view(cx)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(Input::new(&self.studio.web.goal).disabled(busy)),
                            )
                            .child(
                                Button::new("advise")
                                    .label(if self.chosen.is_empty() {
                                        "设置模型"
                                    } else {
                                        "分析页面"
                                    })
                                    .disabled(busy)
                                    .on_click(cx.listener(|s, _, w, cx| s.ask_model(None, w, cx))),
                            ),
                    )
                    .child(muted(tip, cx))
                    .when_some(rt.advice.as_ref(), |v, a| {
                        v.child(div().child(a.answer.clone()))
                    }),
            )
            .child(muted(
                "控件在读取后 30 秒内有效。请核对目标，点击后立即执行。",
                cx,
            ))
            .children(page.elements.iter().map(|el| {
                let id = el.id;
                let key = id as usize;
                let edit = el.editable;
                let selected = self.studio.web.field == Some(id);
                v_flex()
                    .gap_2()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().min_w_0().flex_1().child(el.label.clone()))
                            .when(suggested == Some(id), |v| v.child(muted("模型建议", cx)))
                            .child(
                                Button::new(("act", key))
                                    .small()
                                    .label(if edit { "编辑" } else { "点击" })
                                    .disabled(busy)
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        if edit {
                                            s.studio.web.field = Some(id);
                                            s.studio.web.value.update(cx, |v, cx| {
                                                v.set_value("", w, cx);
                                                v.focus(w, cx)
                                            });
                                            cx.notify()
                                        } else {
                                            s.run_task(Request::Operate(Action::Click(id)), cx)
                                        }
                                    })),
                            ),
                    )
                    .when(selected && edit, |v| {
                        v.child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(Input::new(&self.studio.web.value).disabled(busy)),
                                )
                                .child(
                                    Button::new(("fill", key))
                                        .label("填写")
                                        .disabled(busy)
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            let text =
                                                s.studio.web.value.read(cx).value().to_string();
                                            s.studio
                                                .web
                                                .value
                                                .update(cx, |v, cx| v.set_value("", w, cx));
                                            s.run_task(Request::Operate(Action::Fill(id, text)), cx)
                                        })),
                                ),
                        )
                    })
            }))
    }
}

impl Workspace {
    fn files_view(&self, cx: &Context<Self>) -> Div {
        use crate::library::Library;

        let st = &self.studio;
        let rt = &st.runtime;
        let busy = rt.busy(Service::Files);
        let help = if rt.library.as_ref().is_some_and(|lib| lib.legacy()) {
            "只读查看知识、技能和提示词。技能按纯文本展示，不会执行或发送。关闭目录会释放检索内容。"
        } else {
            "选择工作目录查找 Markdown 和 TXT，或读取旧版知识、技能与提示词。仅在内存中检索，关闭目录即释放。"
        };
        let options = h_flex()
            .gap_2()
            .flex_wrap()
            .when_else(
                busy,
                |d| d.child(self.progress(Service::Files, cx)),
                |d| {
                    d.child(
                        Button::new("folder")
                            .primary()
                            .label("选择工作目录")
                            .on_click(cx.listener(|s, _, _, cx| s.pick_folder(false, cx))),
                    )
                    .child(
                        Button::new("project-folder")
                            .label("读取已绑定目录")
                            .tooltip("使用当前对话的资料目录或扩展设置中的默认目录")
                            .on_click(cx.listener(|s, _, w, cx| s.open_project_folder(w, cx))),
                    )
                    .child(
                        Button::new("legacy-folder")
                            .label("读取旧版资源")
                            .tooltip(
                                "选择 .cmspark-agent、knowledge、skills 或 builtin-skills 目录",
                            )
                            .on_click(cx.listener(|s, _, _, cx| s.pick_folder(true, cx))),
                    )
                },
            )
            .when(rt.library.is_some(), |d| {
                d.child(
                    Button::new("release")
                        .ghost()
                        .label("关闭目录")
                        .on_click(cx.listener(|s, _, w, cx| s.release_folder(w, cx))),
                )
            });
        let controls = box_view(cx)
            .child(heading("folder-open", 0x755ac8, "查找本机资料", help, cx))
            .child(options)
            .when(!busy && rt.library.is_none(), |v| {
                v.child(muted(
                    if cfg!(target_os = "macos") {
                        "旧版资源可选择 .cmspark-agent 目录，按 ⌘ ⇧ . 可显示隐藏目录。"
                    } else {
                        "旧版资源可选择 .cmspark-agent、knowledge、skills 或 builtin-skills 目录。"
                    },
                    cx,
                ))
            })
            .when(!rt.file_status.is_empty() && rt.library.is_none(), |v| {
                v.child(muted(rt.file_status.clone(), cx))
            });
        let mut area = v_flex().gap_4().child(controls);
        let Some(lib) = rt.library.as_ref() else {
            return area;
        };
        area = area
            .child(
                h_flex()
                    .gap_2()
                    .child(icon("folder"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(lib.name().to_string()),
                    )
                    .child(muted(format!("{} 个文件", lib.len()), cx)),
            )
            .when(lib.limited(), |v| {
                v.child(muted(
                    "已跳过部分文件，可能含敏感内容、不可读或超过上限。",
                    cx,
                ))
            });
        if let Some(index) = st.files.preview.filter(|idx| *idx < lib.len()) {
            let shown = Arc::downgrade(lib);
            let body = lib.text(index);
            let title = lib.title(index).to_owned();
            let part = body
                .chars()
                .take(st.files.file_limit * 500)
                .collect::<String>();
            let partial = part.len() < body.len();
            return area
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            tool("close-file", "arrow-left", "返回列表").on_click(cx.listener(
                                |s, _, _, cx| {
                                    s.studio.files.preview = None;
                                    s.studio.files.file_limit = 20;
                                    cx.notify()
                                },
                            )),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(title))
                        .child(
                            Button::new("insert-file")
                                .small()
                                .label("加入草稿")
                                .disabled(body.len() > 128 * 1024)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if s.page == Page::Resources
                                        && !s.studio.tools.show
                                        && s.studio.files.preview == Some(index)
                                        && let Some(lib) = Library::resolve(
                                            s.studio.runtime.library.as_ref(),
                                            &shown,
                                            index,
                                        )
                                    {
                                        s.append_reference(lib.title(index), lib.text(index), w, cx)
                                    }
                                })),
                        ),
                )
                .when(lib.legacy(), |v| {
                    v.child(
                        muted(
                            format!("{}  ·  {}", lib.category(index), lib.source(index)),
                            cx,
                        )
                        .truncate(),
                    )
                })
                .child(muted(
                    if body.len() > 128 * 1024 {
                        "本文件超过对话输入上限，仅供阅读。"
                    } else {
                        "加入草稿会在本机保存完整正文，关闭目录后仍会保留。请在发送前检查内容。"
                    },
                    cx,
                ))
                .child(
                    div()
                        .p_4()
                        .rounded(px(12.))
                        .bg(cx.theme().muted)
                        .child(part),
                )
                .when(partial, |v| {
                    v.child(Button::new("read-more").ghost().label("继续阅读").on_click(
                        cx.listener(|s, _, _, cx| {
                            s.studio.files.file_limit += 20;
                            cx.notify()
                        }),
                    ))
                });
        }
        if lib.legacy() {
            area = area.child(self.resource_filters(lib, cx));
        }
        area.child(Input::new(&st.files.query).cleanable(true))
            .when(st.files.searching.is_some(), |v| v.child(muted("正在查找…", cx)))
            .when(st.files.searching.is_none() && st.files.results.is_empty(), |v| {
                v.child(muted(
                    if lib.legacy() && lib.is_empty() {
                        "未找到可读取的旧版资源。请选择原始数据目录，或其中的 knowledge、skills、builtin-skills。"
                    } else if lib.is_empty() {
                        "此目录中没有可读取的文件。"
                    } else {
                        "没有匹配的文件。"
                    },
                    cx,
                ))
            })
            .children(st.files.results.iter().copied().take(st.files.file_limit).map(|index| {
                let shown = Arc::downgrade(lib);
                let (glyph, color) = match lib.category(index) {
                    "知识" => ("file-text", 0x198679),
                    "技能" => ("box", 0x467bad),
                    "提示词" => ("message-square", 0x755ac8),
                    _ => ("file-text", 0x6859c9),
                };
                h_flex()
                    .id(("local-file", index))
                    .test_support()
                    .gap_3()
                    .cursor_pointer()
                    .p_2()
                    .rounded(px(10.))
                    .hover(|h| h.bg(cx.theme().muted))
                    .child(badge(glyph, color, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().truncate().child(lib.title(index).to_string()))
                            .when(lib.legacy(), |v| {
                                let origin = format!("{}  ·  {}", lib.category(index), lib.source(index));
                                v.child(muted(origin, cx).truncate())
                            }),
                    )
                    .child(icon("chevron-right"))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if !s.studio.files.results.contains(&index)
                            || Library::resolve(s.studio.runtime.library.as_ref(), &shown, index).is_none()
                        {
                            return;
                        }
                        s.studio.files.preview = Some(index);
                        s.studio.files.file_limit = 20;
                        cx.notify()
                    }))
            }))
            .when(st.files.results.len() > st.files.file_limit, |v| {
                v.child(
                    Button::new("more-files")
                        .ghost()
                        .label("显示更多")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.studio.files.file_limit += 20;
                            cx.notify()
                        })),
                )
            })
    }

    fn resource_filters(&self, lib: &Arc<crate::library::Library>, cx: &Context<Self>) -> Div {
        use crate::library::Library;

        let query = self.studio.files.query.read(cx).value();
        let (current, _) = Library::filter(&query);
        let filters =
            ["", "知识", "技能", "提示词"]
                .into_iter()
                .enumerate()
                .map(|(i, category)| {
                    let shown = Arc::downgrade(lib);
                    Button::new(("library-category", i))
                        .small()
                        .label(if category.is_empty() {
                            "全部"
                        } else {
                            category
                        })
                        .when_else(current == category, |b| b.primary(), |b| b.ghost())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if Library::active(s.studio.runtime.library.as_ref(), &shown).is_none()
                            {
                                return;
                            }
                            s.studio.files.query.update(cx, |input, cx| {
                                let value = input.value();
                                let (_, terms) = Library::filter(&value);
                                let next = if category.is_empty() {
                                    terms.to_owned()
                                } else {
                                    format!("#{category} {terms}")
                                };
                                // Unlike set_value, replace_all emits the same Change event as typing.
                                input.replace_all(next, w, cx);
                                input.focus(w, cx)
                            })
                        }))
                });
        h_flex().gap_1().flex_wrap().children(filters)
    }
}

#[cfg(test)]
mod resource_tests {
    use crate::Page;
    use gpui_kit::{AppContext, TestAppContext};
    use std::{sync::Arc, time::Duration};

    #[gpui_kit::test]
    fn legacy_resources_preview_only_then_add_body_and_release(cx: &mut TestAppContext) {
        use crate::{library::Library, tests::fixture};
        use gpui_kit::test::TestWindowExt;
        use std::{fs, sync::atomic::AtomicBool};

        let temp = crate::execution::fixture_project();
        let root = temp.path().canonicalize().unwrap().join(".cmspark-agent");
        fs::create_dir_all(root.join("knowledge/global")).unwrap();
        fs::create_dir_all(root.join("skills")).unwrap();
        fs::write(root.join("knowledge/global/plan.md"), "项目方案").unwrap();
        fs::write(
        root.join("skills/coach.md"),
        "---\ntype: prompt_template\ntitle: 访谈\ndescription: 模板元数据\n---\n列出三个访谈问题。",
    )
    .unwrap();
        let lib = Arc::new(Library::open_legacy(&root, &AtomicBool::new(false)).unwrap());
        let index = lib.search("访谈")[0];
        let shown = Arc::downgrade(&lib);
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("resources", cx);
            #[cfg(not(target_os = "macos"))]
            w.click(("resource-section", 0usize), cx);
            assert!(w.find("legacy-folder").visible());
            app.update(cx, |s, cx| {
                s.studio.files.results = lib.search("");
                s.studio.runtime.library = Some(lib);
                s.set_input("已有草稿".into(), w, cx)
            });
            w.render_frame(cx);
            w.click(("library-category", 3usize), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(250));
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(app.read(cx).studio.files.results, [index]);
            w.click(("local-file", index), cx);
            assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "已有草稿");
            w.click("insert-file", cx);
            let text = app.read(cx).input.read(cx).value();
            assert!(text.contains("已有草稿") && text.contains("列出三个访谈问题。"));
            assert!(!text.contains("项目方案") && !text.contains("元数据"));
            assert!(!app.read(cx).busy() && app.read(cx).page == Page::Chat);
            w.click("resources", cx);
            w.click("release", cx);
            assert!(shown.upgrade().is_none());
            assert!(app.read(cx).studio.files.results.is_empty());
            assert!(app.read(cx).studio.files.query.read(cx).value().is_empty());
            assert_eq!(app.read(cx).input.read(cx).value(), text);
        })
        .unwrap();
    }
}
