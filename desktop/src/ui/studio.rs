use super::*;
use crate::{
    browser::Action,
    meeting::Source,
    runtime::Request,
    store::jobs::{Job, Kind, Service},
};

fn box_view(cx: &App) -> Div {
    v_flex()
        .w_full()
        .gap_3()
        .p_4()
        .rounded(px(16.))
        .border_1()
        .border_color(cx.theme().border)
}
fn heading(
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
    pub(super) fn studio_view(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let area = v_flex()
            .max_w(px(732.))
            .mx_auto()
            .w_full()
            .p_5()
            .gap_4()
            .text_size(px(14.));
        match self.page {
            Page::Meetings => area
                .child(self.capture_card(narrow, cx))
                .child(self.job_list(true, narrow, cx)),
            Page::Web => area
                .child(self.web_card(cx))
                .when(self.studio.runtime.snapshot.is_some(), |v| {
                    v.child(self.page_card(cx))
                }),
            Page::Resources => area.child(self.files_view(cx)),
            Page::Tasks => {
                let n = self.studio.runtime.running().len() + usize::from(self.busy());
                area.child(heading(
                    "activity",
                    0x198679,
                    if n == 0 {
                        "当前没有运行中的任务"
                    } else {
                        "正在后台处理"
                    },
                    "切换页面不会打断任务。退出时结束任务，重开后保留记录。",
                    cx,
                ))
                .when(self.studio.menu.is_some(), |v| {
                    v.child(
                        h_flex()
                            .gap_3()
                            .child(
                                Button::new("hide-workspace")
                                    .small()
                                    .label("隐藏到菜单栏")
                                    .on_click(cx.listener(|_, _, _, cx| cx.hide())),
                            )
                            .child(muted("任务继续执行，可在菜单栏返回或停止录制。", cx).flex_1()),
                    )
                })
                .when(self.busy(), |v| {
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
                .child(self.job_list(false, narrow, cx))
            }
            _ => area,
        }
    }
    fn capture_card(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let rt = &self.studio.runtime;
        let busy = rt.busy(Service::Meeting);
        let source = self.studio.source;
        let choices = [
            (Source::Microphone, "mic", "录音"),
            (Source::Screen, "monitor", "录屏"),
            (Source::ScreenAndMic, "video", "录屏 + 讲话"),
        ];
        let model = self
            .studio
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
                                                s.studio.source = mode;
                                                cx.notify()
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
                                    .icon(icon("circle").size(px(13.)))
                                    .label(if source == Source::Microphone {
                                        "开始录音"
                                    } else {
                                        "选择画面并录制"
                                    })
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.run_task(Request::Record(source), cx)
                                    })),
                            )
                        },
                    )
                    .child(
                        Button::new("import")
                            .ghost()
                            .icon(icon("folder-open"))
                            .label("导入文件")
                            .tooltip("WAV、MP4 或 M4A")
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, _, cx| s.pick_file(false, cx))),
                    )
                    .when(!narrow && !busy, |d| {
                        d.child(muted("WAV  /  MP4  /  M4A", cx))
                    }),
            )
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
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, _, cx| s.pick_file(true, cx))),
                    ),
            )
            .when(self.studio.model.is_some(), |v| {
                v.child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("auto-transcribe")
                                .small()
                                .ghost()
                                .icon(icon(if self.studio.auto_transcribe {
                                    "square-check"
                                } else {
                                    "square"
                                }))
                                .label("录制或导入后自动转写")
                                .disabled(busy)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.studio.auto_transcribe = !s.studio.auto_transcribe;
                                    cx.notify()
                                })),
                        )
                        .child(muted("仅本次运行", cx)),
                )
            })
            .when(!rt.media_status.is_empty(), |v| {
                v.child(muted(rt.media_status.clone(), cx).text_color(t.secondary_foreground))
            })
    }
    fn progress(&self, service: Service, cx: &Context<Self>) -> Div {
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
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(if meetings {
                        "最近的会议文件"
                    } else {
                        "任务记录"
                    }))
                    .child(muted(
                        if meetings {
                            "仅保存在本机"
                        } else {
                            "最新在前"
                        },
                        cx,
                    )),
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
                            if meetings {
                                "录制或导入后，在这里转写并整理纪要。"
                            } else {
                                "会议、浏览器与工作目录的执行记录会显示在这里。"
                            },
                            cx,
                        )),
                )
            })
            .children(rows.iter().map(|j| self.job_row(j, meetings, narrow, cx)))
            .when(rows.len() == self.studio.limit, |v| {
                v.child(
                    Button::new("show-more")
                        .ghost()
                        .label("查看更多")
                        .on_click(cx.listener(|s, _, _, cx| s.more_jobs(cx))),
                )
            })
    }
    fn job_row(&self, job: &Job, meetings: bool, narrow: bool, cx: &Context<Self>) -> Div {
        let id = job.id;
        let key = id as usize;
        let media = job.kind.meeting();
        let t = cx.theme();
        let busy = self.studio.runtime.busy(job.kind.service());
        let related = job
            .parent
            .map(|p| format!("  ·  来自 #{p}"))
            .unwrap_or_default();
        let summary = h_flex()
            .flex_1()
            .gap_3()
            .child(if job.kind == Kind::Folder {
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
            .when(job.active() && !meetings, |d| {
                d.child(self.progress(job.kind.service(), cx))
            })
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
                            .tooltip("在访达中显示")
                            .on_click(cx.listener(move |s, _, _, cx| s.inspect_file(id, true, cx))),
                    )
                },
            )
            .when(media && job.saved(), |d| {
                d.child(
                    Button::new(("play", key))
                        .small()
                        .ghost()
                        .label("打开")
                        .on_click(cx.listener(move |s, _, _, cx| s.inspect_file(id, false, cx))),
                )
            })
            .when(meetings && job.saved() && job.kind.media(), |d| {
                d.child(
                    Button::new(("transcribe", key))
                        .small()
                        .label("本机转写")
                        .disabled(busy)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(model) = s.studio.model.clone() {
                                s.run_task(Request::Transcribe(id, model), cx)
                            } else {
                                s.pick_file(true, cx)
                            }
                        })),
                )
            })
            .when(
                meetings && job.saved() && job.kind == Kind::Transcribe,
                |d| {
                    d.child(
                        Button::new(("minutes", key))
                            .small()
                            .label(if self.chosen.is_empty() {
                                "设置模型"
                            } else {
                                "生成纪要"
                            })
                            .disabled(busy)
                            .on_click(cx.listener(move |s, _, w, cx| s.ask_model(Some(id), w, cx))),
                    )
                },
            );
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
            .when(!job.active() && (!job.saved() || !media), |d| {
                d.child(muted(job.detail.clone(), cx))
            })
            .when(
                meetings && job.saved() && job.kind == Kind::Transcribe && !self.chosen.is_empty(),
                |d| {
                    d.child(muted(
                        format!(
                            "生成纪要会把这份转写发送给 {}。本机网关可能转发内容。",
                            self.chosen
                        ),
                        cx,
                    ))
                },
            )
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
                            .child(Input::new(&self.studio.address).disabled(busy)),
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
                "分析时把问题、标题、正文和控件名称发给 {}。本机网关可能转发内容。",
                self.chosen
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
                                    .child(Input::new(&self.studio.goal).disabled(busy)),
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
                let selected = self.studio.field == Some(id);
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
                                            s.studio.field = Some(id);
                                            s.studio.value.update(cx, |v, cx| {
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
                                        .child(Input::new(&self.studio.value).disabled(busy)),
                                )
                                .child(
                                    Button::new(("fill", key))
                                        .label("填写")
                                        .disabled(busy)
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            let text = s.studio.value.read(cx).value().to_string();
                                            s.studio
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
        let st = &self.studio;
        let rt = &st.runtime;
        let busy = rt.busy(Service::Files);
        let mut area=v_flex().gap_4().child(
            box_view(cx)
              .child(heading("folder-open",0x755ac8,"查找本机资料",
                "读取所选目录及子目录里的 Markdown 和 TXT。只在内存中检索，关闭目录或退出时释放。",cx))
              .child(h_flex().gap_2().flex_wrap().when_else(busy,
                |d|d.child(self.progress(Service::Files,cx)),
                |d|d.child(Button::new("folder").primary().label(if rt.library.is_some(){"重新选择目录"}else{"选择工作目录"})
                        .on_click(cx.listener(|s,_,_,cx|s.pick_folder(cx)))))
                .when(rt.library.is_some(),|d|d.child(Button::new("release").ghost().label("关闭目录")
                      .on_click(cx.listener(|s,_,w,cx|s.release_folder(w,cx))))))
              .when(!rt.file_status.is_empty() && rt.library.is_none(),|v|v.child(muted(rt.file_status.clone(),cx))));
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
        if let Some(index) = st.preview {
            let body = lib.text(index);
            let title = lib.title(index).to_owned();
            let part = body.chars().take(st.file_limit * 500).collect::<String>();
            let partial = part.len() < body.len();
            return area
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            tool("close-file", "arrow-left", "返回列表").on_click(cx.listener(
                                |s, _, _, cx| {
                                    s.studio.preview = None;
                                    s.studio.file_limit = 20;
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
                                    if let Some(lib) = s.studio.runtime.library.clone()
                                        && s.studio.preview == Some(index)
                                    {
                                        s.append_reference(lib.title(index), lib.text(index), w, cx)
                                    }
                                })),
                        ),
                )
                .child(muted(
                    if body.len() > 128 * 1024 {
                        "本文件超过对话输入上限，仅供阅读。"
                    } else {
                        "加入草稿会在本机保存全文，发送前请检查敏感内容。"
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
                            s.studio.file_limit += 20;
                            cx.notify()
                        }),
                    ))
                });
        }
        area.child(Input::new(&st.query).cleanable(true))
            .when(st.searching.is_some(), |v| v.child(muted("正在查找…", cx)))
            .when(st.searching.is_none() && st.results.is_empty(), |v| {
                v.child(muted(
                    if lib.is_empty() {
                        "此目录中没有可读取的文件。"
                    } else {
                        "没有匹配的文件。"
                    },
                    cx,
                ))
            })
            .children(st.results.iter().copied().take(st.file_limit).map(|index| {
                h_flex()
                    .id(("local-file", index))
                    .test_support()
                    .gap_3()
                    .cursor_pointer()
                    .p_2()
                    .rounded(px(10.))
                    .hover(|h| h.bg(cx.theme().muted))
                    .child(badge("file-text", 0x6859c9, cx))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .child(lib.title(index).to_string()),
                    )
                    .child(icon("chevron-right"))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.studio.preview = Some(index);
                        s.studio.file_limit = 20;
                        cx.notify()
                    }))
            }))
            .when(st.results.len() > st.file_limit, |v| {
                v.child(
                    Button::new("more-files")
                        .ghost()
                        .label("显示更多")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.studio.file_limit += 20;
                            cx.notify()
                        })),
                )
            })
    }
}
