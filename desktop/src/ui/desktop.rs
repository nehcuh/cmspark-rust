use super::studio::{box_view, heading};
use super::*;
use crate::{
    desktop::{Intent, REVIEW_DELAY, TTL, Target},
    store::jobs::Service,
};
use uuid::Uuid;

impl Workspace {
    fn desktop_available(&self) -> bool {
        self.local.is_some()
            && self.page == Page::Resources
            && !self.disconnected
            && self.studio.tools.show
            && self.studio.tools.pending.is_none()
            && !self.studio.runtime.busy(Service::Tools)
    }

    fn preview_desktop(&mut self, app: Target, intent: Intent, cx: &mut Context<Self>) {
        if !self.desktop_available() {
            return;
        }
        if let Some(id) = self.studio.mac.desktop.prepare(app, intent) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REVIEW_DELAY).await;
                if !this
                    .update(cx, |s, cx| {
                        if s.studio.mac.desktop.review().is_some_and(|r| r.0 == id) {
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false)
                {
                    return;
                }
                cx.background_executor().timer(TTL - REVIEW_DELAY).await;
                let _ = this.update(cx, |s, cx| {
                    s.studio.mac.desktop.cancel(id, true);
                    cx.notify()
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn approve_desktop(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if !self.desktop_available() {
            self.studio.mac.desktop.cancel(id, false);
        } else if self.studio.mac.desktop.confirm(id) {
            // NSRunningApplication properties refresh on subsequent AppKit
            // turns. Observe only; a delayed response can never retry a command.
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                    let pending = this
                        .update(cx, |s, cx| {
                            if s.studio.mac.desktop.verify(id) {
                                return true;
                            }
                            cx.notify();
                            false
                        })
                        .unwrap_or(false);
                    if !pending {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.notify()
    }

    pub(super) fn desktop_card(&self, cx: &Context<Self>) -> Div {
        let state = &self.studio.mac.desktop;
        let mut card = box_view(cx).child(heading(
            "app-window",
            0x5261bf,
            "macOS 窗口操作",
            "手动打开、切换、隐藏或显示下方应用的窗口。一次只执行你确认的操作，模型不会获得键鼠或屏幕访问权。",
            cx,
        ));
        if !self.desktop_available() {
            return card.child(muted("请先完成或取消上方的程序请求。", cx));
        }
        if let Some((id, details, ready)) = state.review() {
            return card
                .child(
                    div()
                        .bg(cx.theme().muted)
                        .p_3()
                        .rounded(px(10.))
                        .child(details),
                )
                .child(muted(
                    "窗口可能显示私人内容。确认仅本次有效，30 秒后自动撤销。",
                    cx,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .gap_2()
                        .child(
                            Button::new("cancel-desktop")
                                .label("取消")
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.studio.mac.desktop.cancel(id, false);
                                    cx.notify()
                                })),
                        )
                        .child(
                            Button::new("approve-desktop")
                                .label("确认执行一次")
                                .primary()
                                .disabled(!ready)
                                .on_click(cx.listener(move |s, event: &ClickEvent, _, cx| {
                                    if ready && event.click_count() == 1 {
                                        s.approve_desktop(id, cx)
                                    }
                                })),
                        ),
                );
        }
        card = card.child(h_flex().gap_1().flex_wrap().children(
            Target::ALL.into_iter().enumerate().map(|(i, app)| {
                Button::new(("desktop-app", i))
                    .label(app.label())
                    .small()
                    .disabled(state.busy())
                    .when_else(state.target == Some(app), |b| b.primary(), |b| b.ghost())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.desktop_available() {
                            s.studio.mac.desktop.select(app);
                            cx.notify()
                        }
                    }))
            }),
        ));
        if let Some(app) = state.target {
            card = card.child(muted("选择操作以查看预览", cx)).child(
                // Keep every preview button out of the confirmation column,
                // including when a short viewport scrolls to the new card end.
                h_flex().w_full().pr(px(128.)).gap_2().flex_wrap().children(
                    Intent::ALL.into_iter().enumerate().map(|(i, intent)| {
                        Button::new(("desktop-intent", i))
                            .small()
                            .label(intent.label())
                            .disabled(state.busy())
                            .on_click(
                                cx.listener(move |s, _, _, cx| s.preview_desktop(app, intent, cx)),
                            )
                    }),
                ),
            );
        }
        card.when(!state.notice.is_empty(), |v| {
            v.child(muted(state.notice.clone(), cx))
        })
    }
}
