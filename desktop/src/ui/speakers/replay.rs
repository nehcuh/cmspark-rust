//! Playback lives on one worker. GPUI only publishes pause/seek requests and
//! reads the acknowledged sample count. No audio device is opened by tests.
use super::*;
use crate::transcription::track::Track;
#[cfg(not(target_os = "macos"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_os = "macos"))]
mod desktop;
#[cfg(not(target_os = "macos"))]
pub(crate) use desktop::Playback;
use std::{
    sync::atomic::AtomicUsize,
    time::{Duration, Instant},
};

#[cfg(all(not(test), target_os = "macos"))]
mod output;
#[cfg(not(target_os = "macos"))]
mod portable;
#[cfg(all(not(test), not(target_os = "macos")))]
use portable::device as output;
#[cfg(test)]
mod tests;

const RATE: usize = 16_000;
const BLOCK: usize = RATE / 10;
const BUFFERS: usize = 3;
const POLL: Duration = Duration::from_millis(30);
const STALL: Duration = Duration::from_secs(5);
const FAILED: &str = "无法回听这份录制，请检查本机声音输出。";

trait Output: Sized {
    fn open() -> Result<Self>;
    fn enqueue(&mut self, pcm: &[u8]) -> Result<()>;
    fn start(&mut self) -> Result<()>;
    fn pause(&mut self) -> Result<()>;
    fn consumed(&mut self) -> Result<Option<usize>>;
    fn finish(&mut self, stop: &AtomicBool) -> Result<()>;
}

#[derive(Default)]
pub(crate) struct Control {
    paused: AtomicBool,
    position: AtomicUsize,
    total: AtomicUsize,
    peaks: std::sync::OnceLock<[u16; 64]>,
    // Zero means no pending request. The first frame is encoded as one.
    target: AtomicUsize,
}

impl Control {
    pub(crate) fn play(&self, track: Track, stop: &AtomicBool) -> Result<()> {
        #[cfg(not(test))]
        return self.run::<output::Device>(track, stop);
        #[cfg(test)]
        self.run::<tests::Silent>(track, stop)
    }

    fn seek(&self, seconds: isize) {
        let total = self.total.load(Ordering::Acquire);
        if total > 0 {
            let at = self.position.load(Ordering::Acquire);
            let to = at
                .saturating_add_signed(seconds * RATE as isize)
                .min(total.saturating_sub(BLOCK));
            self.target.store(to + 1, Ordering::Release);
        }
    }

    fn run<D: Output>(&self, track: Track, stop: &AtomicBool) -> Result<()> {
        let mut played = 0;
        let mut pcm = [0u8; BLOCK * 2];
        let _ = self.peaks.set(track.peaks);
        self.total.store(track.frames, Ordering::Release);
        while !stop.load(Ordering::Acquire) {
            let mut sent = played;
            let mut output = D::open()?;
            let mut in_flight = 0;
            let mut playing = false;
            let mut last = Instant::now();
            while !stop.load(Ordering::Acquire) {
                if let Some(target) = self.target.swap(0, Ordering::AcqRel).checked_sub(1) {
                    played = target;
                    self.position.store(played, Ordering::Release);
                    // Discard queued samples before moving the playhead.
                    break;
                }
                if self.paused.load(Ordering::Acquire) {
                    if playing {
                        output.pause()?;
                        playing = false;
                    }
                    std::thread::sleep(POLL);
                    continue;
                }
                while in_flight < BUFFERS && sent < track.frames {
                    let frames = BLOCK.min(track.frames - sent);
                    let bytes = &mut pcm[..frames * 2];
                    track.read(sent, bytes)?;
                    output.enqueue(bytes)?;
                    in_flight += 1;
                    sent += frames;
                }
                if in_flight == 0 {
                    return output.finish(stop);
                }
                if !playing {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    output.start()?;
                    last = Instant::now();
                    playing = true;
                }
                if let Some(count) = output.consumed()? {
                    if count == 0 || count > sent - played {
                        return Err(FAILED.into());
                    }
                    in_flight -= 1;
                    played += count;
                    self.position.store(played, Ordering::Release);
                    last = Instant::now();
                } else if last.elapsed() > STALL {
                    return Err(FAILED.into());
                }
            }
        }
        Ok(())
    }
}

fn clock(frames: usize) -> String {
    let secs = frames / RATE;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

impl Control {
    pub(crate) fn render(self: &Arc<Self>, cx: &Context<Workspace>) -> Div {
        let state = self;
        let controls = h_flex().gap_2().flex_wrap().items_center();
        let total = state.total.load(Ordering::Acquire);
        if total == 0 {
            return controls.child(muted("正在本机校验完整音轨…", cx));
        }
        let played = state.position.load(Ordering::Acquire);
        let paused = state.paused.load(Ordering::Acquire);
        let toggle = state.clone();
        let back = state.clone();
        let next = state.clone();
        let waveform = h_flex().w_full().h(px(34.)).items_center().children(
            state
                .peaks
                .get()
                .into_iter()
                .flatten()
                .copied()
                .enumerate()
                .map(|(i, peak)| {
                    let at = i * total / 64;
                    let control = state.clone();
                    let height = 3. + (peak as f32 / 32768.).sqrt() * 27.;
                    let ink = if at <= played {
                        rgb(0x7564d6)
                    } else {
                        rgb(0xa7adbf)
                    };
                    h_flex()
                        .id(("review-position", i))
                        .test_support()
                        .flex_1()
                        .h_full()
                        .px(px(1.))
                        .cursor_pointer()
                        .items_center()
                        .child(div().rounded(px(3.)).w_full().h(px(height)).bg(ink))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            control.target.store(at + 1, Ordering::Release);
                            cx.notify();
                        }))
                }),
        );
        controls
            .child(waveform)
            .child(
                Button::new("review-pause")
                    .small()
                    .icon(icon(if paused { "play" } else { "pause" }).size(px(13.)))
                    .label(if paused { "继续" } else { "暂停" })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        toggle.paused.fetch_xor(true, Ordering::AcqRel);
                        cx.notify();
                    })),
            )
            .child(muted(format!("{} / {}", clock(played), clock(total)), cx))
            .when(total > 10 * RATE, |row| {
                row.child(
                    Button::new("review-back")
                        .small()
                        .ghost()
                        .label("后退 10 秒")
                        .on_click(cx.listener(move |_, _, _, _| back.seek(-10))),
                )
                .child(
                    Button::new("review-skip")
                        .small()
                        .ghost()
                        .label("前进 10 秒")
                        .on_click(cx.listener(move |_, _, _, _| next.seek(10))),
                )
            })
    }
}

#[cfg(target_os = "macos")]
impl Review {
    pub(crate) fn cancel_playback(&self) {
        if self.playback.is_some()
            && let Some(stop) = &self.active
        {
            stop.store(true, Ordering::Release);
        }
    }
}

#[cfg(target_os = "macos")]
impl Workspace {
    pub(super) fn playback_controls(&self, r: &Review, cx: &Context<Self>) -> Div {
        let Some(doc) = &r.doc else { return div() };
        let mut controls = h_flex().gap_2().flex_wrap().items_center();
        if let Some(state) = &r.playback {
            return state.render(cx);
        }
        let row = r.index;
        if doc.can_play(row) {
            let doc = doc.clone();
            controls = controls
                .child(
                    Button::new("review-play")
                        .small()
                        .icon(icon("volume-2").size(px(14.)).text_color(rgb(0x7162cd)))
                        .label(if doc.job.kind.media() {
                            "回听完整音轨"
                        } else {
                            "回听这一段"
                        })
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.review_task(
                                Work::Play(doc.clone(), row, Arc::new(Control::default())),
                                w,
                                cx,
                            );
                        })),
                )
                .child(muted("仅在本机播放，离开会议页即停止。", cx));
        }
        controls
    }
}
