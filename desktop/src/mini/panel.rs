//! One window per utility, owned by the live workspace.
use crate::Workspace;
use gpui_kit::*;
pub(super) fn open<T: Render>(
    app: &mut Workspace,
    cx: &mut Context<Workspace>,
    title: &'static str,
    slot: fn(&mut Workspace) -> &mut Option<AnyWindowHandle>,
    create: impl FnOnce(WeakEntity<Workspace>, FocusHandle, &mut Context<T>) -> T + 'static,
) {
    if app.studio.quitting || app.studio.migration.busy() || app.local.is_none() {
        return;
    }
    let owner = cx.weak_entity();
    if let Some(handle) = *slot(app)
        && handle
            .update(cx, |_, w, cx| crate::menu::raise(w, cx))
            .is_ok()
    {
        return;
    }
    // The old recorder was an independent NSWindow. A floating NSPanel
    // hides itself on app changes and may cover the window being recorded.
    let opts = WindowOptions {
        kind: WindowKind::Normal,
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(450.), px(450.)),
            cx,
        ))),
        window_min_size: Some(size(px(390.), px(320.))),
        ..Default::default()
    };
    let opened = gpui_kit::open_window(opts, cx, move |w, cx| {
        cx.new(|cx: &mut Context<T>| {
            if let Some(app) = owner.upgrade() {
                cx.observe_in(&app, w, |_, app, w, cx| {
                    if app.read(cx).studio.quitting {
                        w.remove_window();
                    } else {
                        cx.notify();
                    }
                })
                .detach();
            }
            let workspace = owner.clone();
            let handle = w.window_handle();
            cx.on_release(move |_, cx| {
                cx.defer(move |cx| {
                    let _ = workspace.update(cx, |s, _| {
                        if *slot(s) == Some(handle) {
                            *slot(s) = None;
                        }
                    });
                })
            })
            .detach();
            let focus = cx.focus_handle();
            focus.focus(w, cx);
            create(owner, focus, cx)
        })
    });
    cx.spawn(async move |this, cx| match opened.await {
        Ok((handle, _)) => {
            let accepted = this
                .update(cx, |s, cx| {
                    if s.studio.quitting || slot(s).is_some_and(|h| cx.windows().contains(&h)) {
                        return false;
                    }
                    *slot(s) = Some(handle);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            let _ = handle.update(cx, |_, w, cx| {
                if accepted {
                    crate::menu::raise(w, cx)
                } else {
                    w.remove_window()
                }
            });
        }
        Err(_) => {
            let _ = this.update(cx, |s, cx| {
                s.notice = format!("无法打开「{title}」");
                cx.notify();
            });
        }
    })
    .detach();
}
