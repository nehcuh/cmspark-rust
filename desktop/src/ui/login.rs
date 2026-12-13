use super::*;
use crate::menu::login::{self, Report, Status};

#[derive(IntoElement)]
pub(super) struct Login;

impl RenderOnce for Login {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        w.use_keyed_state("login-item", cx, |w, cx| {
            let mut card = Card::default();
            card.refresh(None, cx);
            card._activation = Some(cx.observe_window_activation(w, |card, w, cx| {
                if w.is_window_active() {
                    card.refresh(None, cx);
                }
            }));
            card
        })
    }
}

#[derive(Default)]
struct Card {
    _activation: Option<Subscription>,
    busy: bool,
    report: Option<Report>,
}

impl Card {
    fn refresh(&mut self, clicked: Option<Status>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        let task = cx.background_spawn(async move { login::inspect(clicked) });
        cx.spawn(async move |this, cx| {
            let report = task.await;
            let _ = this.update(cx, |card, cx| {
                card.report = Some(report);
                card.busy = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.report.as_ref().map(|r| r.status);
        let (detail, action) = match status {
            Some(Status::Off) => (
                "已关闭。开启后，下次登录时将打开独立版主窗口。",
                Some("开启"),
            ),
            Some(Status::Enabled) => (
                if cfg!(target_os = "macos") {
                    "已开启。下次登录时将打开独立版主窗口。"
                } else {
                    "已登记启动项。系统允许时，下次登录将打开独立版主窗口。"
                },
                Some("关闭"),
            ),
            #[cfg(target_os = "macos")]
            Some(Status::Approval) => ("需在「系统设置 → 登录项」中允许此应用。", Some("取消注册")),
            Some(Status::Unavailable(reason)) => (reason, None),
            None => ("正在读取系统登录项…", None),
        };
        let mut row = h_flex()
            .w_full()
            .gap_2()
            .flex_wrap()
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::MEDIUM)
                    .child("登录时启动"),
            )
            .child(
                tool("refresh-login", "refresh-cw", "刷新登录项状态")
                    .disabled(self.busy)
                    .on_click(cx.listener(|card, _, _, cx| card.refresh(None, cx))),
            );
        #[cfg(target_os = "macos")]
        if status == Some(Status::Approval) {
            row = row.child(
                Button::new("manage-login")
                    .small()
                    .label("打开登录项")
                    .disabled(self.busy)
                    .on_click(|_, _, _| login::open_settings()),
            );
        }
        if let Some(label) = action {
            row = row.child(
                Button::new("change-login")
                    .small()
                    .ghost()
                    .label(label)
                    .disabled(self.busy)
                    .on_click(cx.listener(move |card, e: &ClickEvent, window, cx| {
                        if window.is_window_active() && e.click_count() <= 1 {
                            card.refresh(status, cx)
                        }
                    })),
            );
        }
        let mut card = v_flex()
            .w_full()
            .gap_2()
            .child(div().bg(cx.theme().border).h_px().my_2())
            .child(row)
            .child(muted(
                if self.busy && status.is_some() {
                    "正在核对系统登录项…"
                } else {
                    detail
                },
                cx,
            ));
        if !self.busy
            && let Some(error) = self.report.as_ref().and_then(|r| r.error.as_ref())
        {
            card = card.child(muted(error.clone(), cx));
        }
        card
    }
}
