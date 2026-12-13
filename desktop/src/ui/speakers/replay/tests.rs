use super::{AtomicBool, BUFFERS, Duration, Output, Result};
#[cfg(target_os = "macos")]
use super::{RATE, Review};
#[cfg(target_os = "macos")]
use crate::{Page, Store, store::jobs::Kind, tests::fixture};
#[cfg(target_os = "macos")]
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
#[cfg(target_os = "macos")]
use std::sync::{Arc, atomic::Ordering};
#[derive(Default)]
pub(super) struct Silent(std::collections::VecDeque<usize>);
impl Output for Silent {
    fn open() -> Result<Self> {
        Ok(Self::default())
    }
    fn enqueue(&mut self, bytes: &[u8]) -> Result<()> {
        assert!(self.0.len() < BUFFERS);
        self.0.push_back(bytes.len() / 2);
        Ok(())
    }
    fn start(&mut self) -> Result<()> {
        Ok(())
    }
    fn pause(&mut self) -> Result<()> {
        Ok(())
    }
    fn consumed(&mut self) -> Result<Option<usize>> {
        std::thread::sleep(Duration::from_millis(5));
        Ok(self.0.pop_front())
    }
    fn finish(&mut self, _: &AtomicBool) -> Result<()> {
        assert!(self.0.is_empty());
        Ok(())
    }
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn playback_requires_a_click_and_stops_on_page_change(cx: &mut TestAppContext) {
    let dir = crate::store::private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let job = db.start_job(Kind::Import, None, "wav").unwrap();
    let path = job.path(&db.meeting_dir().unwrap()).unwrap();
    let size = RATE * 2 * 32;
    let mut data = crate::transcription::pcm_header(size as u32).to_vec();
    data.resize(44 + size, 0);
    std::fs::write(&path, data).unwrap();
    db.finish_job(job.id, "done", "synthetic").unwrap();
    let doc = Arc::new(
        db.archive_handle()
            .unwrap()
            .load(job.id, &AtomicBool::new(false))
            .unwrap(),
    );
    let (window, app) = fixture(cx, false);
    let (control, stop) = cx
        .update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(db);
                s.page(Page::Meetings, w, cx);
                let mut review = Review::new(w, cx);
                review.doc = Some(doc);
                s.studio.mac.review = Some(review);
            });
            w.render_frame(cx);
            assert!(!app.read(cx).review_busy());
            w.click("review-play", cx);
            let review = app.read(cx).studio.mac.review.as_ref().unwrap();
            (
                review.playback.clone().unwrap(),
                review.active.clone().unwrap(),
            )
        })
        .unwrap();
    cx.run_until_parked();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let wait = |condition: &dyn Fn() -> bool| {
        while !condition() {
            assert!(
                std::time::Instant::now() < deadline,
                "position={}, total={}, paused={}",
                control.position.load(Ordering::Acquire),
                control.total.load(Ordering::Acquire),
                control.paused.load(Ordering::Acquire)
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    wait(&|| control.position.load(Ordering::Acquire) > 0);
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        w.click("review-pause", cx);
        assert!(control.paused.load(Ordering::Acquire));
        w.click("review-skip", cx);
    })
    .unwrap();
    wait(&|| control.position.load(Ordering::Acquire) >= 10 * RATE);
    let at = control.position.load(Ordering::Acquire);
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        w.click("review-back", cx);
    })
    .unwrap();
    wait(&|| control.position.load(Ordering::Acquire) == at - 10 * RATE);
    assert!(control.peaks.get().unwrap().iter().all(|n| *n == 0));
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        w.click(("review-position", 32usize), cx);
    })
    .unwrap();
    wait(&|| control.position.load(Ordering::Acquire) == 16 * RATE);
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        w.click("review-pause", cx);
        assert!(!control.paused.load(Ordering::Acquire));
        app.update(cx, |s, cx| s.page(Page::Chat, w, cx));
        assert!(stop.load(Ordering::Acquire));
    })
    .unwrap();
    loop {
        cx.executor().advance_clock(Duration::from_millis(125));
        cx.run_until_parked();
        if !cx
            .update_window(window, |_, _, cx| app.read(cx).review_busy())
            .unwrap()
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(path.is_file());
}
