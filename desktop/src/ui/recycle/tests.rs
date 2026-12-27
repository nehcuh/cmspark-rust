use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

#[gpui_kit::test]
fn managing_b_does_not_interrupt_a_and_undo_reopens_the_draft(cx: &mut TestAppContext) {
    let (window, app) = crate::tests::fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        let ticket = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let live = db.begin("后台生成", false).unwrap();
            db.select(0).unwrap();
            let other = db.begin("整理资料", false).unwrap();
            db.delta(other.ticket, "材料已收到");
            db.finish(other.ticket, Ok(())).unwrap();
            s.sync_list(true, cx);
            s.refresh(cx);
            s.set_input("待补充的草稿".into(), w, cx);
            live.ticket
        });
        w.render_frame(cx);
        for button in [
            "more", "archive", "archives", "thread-2", "more", "delete", "confirm",
        ] {
            w.click(button, cx);
            w.render_frame(cx);
        }
        assert!(app.read(cx).busy() && !app.read(cx).active());
        w.click("undo-trash", cx);
        w.render_frame(cx);
        assert!(app.read(cx).busy() && !app.read(cx).archived);
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "待补充的草稿");
        for button in ["more", "delete", "confirm", "recycle-bin"] {
            w.click(button, cx);
            w.render_frame(cx);
        }
        w.click(("purge-trash", 2usize), cx);
        w.render_frame(cx);
        w.click("cancel-purge", cx);
        w.render_frame(cx);
        w.click(("restore-trash", 2usize), cx);
        w.render_frame(cx);
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "待补充的草稿");
        app.update(cx, |s, _| {
            let db = s.local.as_mut().unwrap();
            db.delta(ticket, "后台正常结束");
            db.finish(ticket, Ok(())).unwrap();
            db.select(1).unwrap();
            assert_eq!(db.lines[1].body, "后台正常结束");
        });
    })
    .unwrap();
}
