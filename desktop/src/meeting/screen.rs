//! ScreenCaptureKit owns source selection, encoding and audio/video synchronization.
//! Only the user's explicit selection can become a stream. Never enumerate displays.
use super::{CANCELLED, LIMIT, MAX_CAPTURE, POLL, SAVE_ERROR, STARTUP};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{
    AnyThread, DefinedClass, Message, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
};
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderStatus, AVAssetReaderTrackOutput, AVAssetTrack, AVMediaTypeAudio,
    AVMediaTypeVideo,
};
use objc2_core_media::CMTime;
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol, NSURL};
use objc2_screen_capture_kit::{
    SCContentFilter, SCContentSharingPicker, SCContentSharingPickerConfiguration,
    SCContentSharingPickerMode, SCContentSharingPickerObserver, SCRecordingOutput,
    SCRecordingOutputConfiguration, SCRecordingOutputDelegate, SCShareableContentStyle, SCStream,
    SCStreamConfiguration, SCStreamDelegate,
};
use std::{
    fs::{OpenOptions, Permissions},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

const START_ERROR: &str = "无法开始录屏。请检查系统的屏幕与系统音频录制权限，重新选择窗口或屏幕。";
const INTERRUPTED: &str = "屏幕共享中断，录制文件可能不完整。";
const VIDEO_ERROR: &str = "录制文件缺少可读取的画面或音轨，请核对录制文件。";
const FINISH_TIMEOUT: Duration = Duration::from_secs(15);

// SAFETY: the picker returns a retained filter for use on a capture queue. This
// wrapper moves that reference to the worker once. No mutations or UI references.
struct Selection(Retained<SCContentFilter>);
unsafe impl Send for Selection {}

enum Event {
    Selected(Selection),
    StreamStarted,
    FileStarted,
    StreamStopped,
    FileFinished,
    Failed(&'static str),
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. The only ivar is a
    // thread-safe sender. No borrowed Objective-C object escapes a callback.
    #[unsafe(super = NSObject)]
    #[name = "CMSparkNativeRecordingObserver"]
    #[ivars = Sender<Event>]
    struct Observer;

    unsafe impl NSObjectProtocol for Observer {}

    unsafe impl SCContentSharingPickerObserver for Observer {
        #[unsafe(method(contentSharingPicker:didCancelForStream:))]
        fn cancelled(&self, _: &SCContentSharingPicker, stream: Option<&SCStream>) {
            if stream.is_none() {
                self.emit(Event::Failed(CANCELLED));
            }
        }

        #[unsafe(method(contentSharingPicker:didUpdateWithFilter:forStream:))]
        fn picked(&self, _: &SCContentSharingPicker, filter: &SCContentFilter, stream: Option<&SCStream>) {
            if stream.is_none() {
                self.emit(Event::Selected(Selection(filter.retain())));
            }
        }

        #[unsafe(method(contentSharingPickerStartDidFailWithError:))]
        fn picker_failed(&self, _: &NSError) {
            self.emit(Event::Failed(START_ERROR));
        }
    }

    unsafe impl SCStreamDelegate for Observer {
        #[unsafe(method(stream:didStopWithError:))]
        fn interrupted(&self, _: &SCStream, _: &NSError) {
            self.emit(Event::Failed(INTERRUPTED));
        }
    }

    unsafe impl SCRecordingOutputDelegate for Observer {
        #[unsafe(method(recordingOutputDidStartRecording:))]
        fn began(&self, _: &SCRecordingOutput) {
            self.emit(Event::FileStarted);
        }

        #[unsafe(method(recordingOutputDidFinishRecording:))]
        fn finished(&self, _: &SCRecordingOutput) {
            self.emit(Event::FileFinished);
        }

        #[unsafe(method(recordingOutput:didFailWithError:))]
        fn failed(&self, _: &SCRecordingOutput, _: &NSError) {
            self.emit(Event::Failed(SAVE_ERROR));
        }
    }
);

impl Observer {
    fn new(tx: Sender<Event>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(tx);
        unsafe { msg_send![super(this), init] }
    }

    fn emit(&self, event: Event) {
        let _ = self.ivars().send(event);
    }
}

struct Picker {
    observer: Retained<Observer>,
    closed: Arc<AtomicBool>,
}

impl Picker {
    fn present(observer: Retained<Observer>) -> Self {
        let picker = Self {
            observer: observer.clone(),
            closed: Arc::default(),
        };
        let closed = picker.closed.clone();
        // SAFETY: all UI and observer registration calls run on the main queue.
        DispatchQueue::main().exec_async(move || unsafe {
            if closed.load(Ordering::Acquire) {
                return;
            }
            let ui = SCContentSharingPicker::sharedPicker();
            let settings = SCContentSharingPickerConfiguration::new();
            settings.setAllowedPickerModes(
                SCContentSharingPickerMode::SingleWindow
                    | SCContentSharingPickerMode::SingleDisplay,
            );
            settings.setAllowsChangingSelectedContent(false);
            ui.setDefaultConfiguration(&settings);
            ui.addObserver(ProtocolObject::from_ref(&*observer));
            ui.setActive(true);
            ui.present();
        });
        picker
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        let observer = self.observer.clone();
        DispatchQueue::main().exec_async(move || unsafe {
            let ui = SCContentSharingPicker::sharedPicker();
            ui.removeObserver(ProtocolObject::from_ref(&*observer));
            ui.setActive(false);
        });
    }
}

fn dimensions(width: f64, height: f64, density: f64) -> Result<(usize, usize), String> {
    if [width, height, density]
        .iter()
        .any(|n| !n.is_finite() || *n <= 0.)
    {
        return Err(START_ERROR.into());
    }
    let scale = density.min(1920. / width.max(height));
    let even = |points| ((points * scale) as usize & !1).clamp(2, 1920);
    Ok((even(width), even(height)))
}

struct Recording {
    stream: Retained<SCStream>,
    _output: Retained<SCRecordingOutput>,
    stop_requested: bool,
}

impl Recording {
    fn start(
        selection: Selection,
        mic: bool,
        url: &NSURL,
        observer: &Observer,
    ) -> Result<Self, String> {
        let filter = selection.0;
        // SAFETY: record() checked macOS 15 and microphone authorization. Retain
        // stream, output and delegate until both stop callbacks have arrived.
        unsafe {
            if !matches!(
                filter.style(),
                SCShareableContentStyle::Window | SCShareableContentStyle::Display
            ) {
                return Err(START_ERROR.into());
            }
            let frame = filter.contentRect().size;
            let (width, height) =
                dimensions(frame.width, frame.height, filter.pointPixelScale() as f64)?;
            let config = SCStreamConfiguration::new();
            config.setWidth(width);
            config.setHeight(height);
            config.setMinimumFrameInterval(CMTime::new(1, 30));
            config.setCapturesAudio(true);
            config.setCaptureMicrophone(mic);
            config.setExcludesCurrentProcessAudio(true);
            config.setSampleRate(48_000);
            config.setChannelCount(1);
            // Apple's defaults are H.264 in an MPEG-4 container.
            let movie = SCRecordingOutputConfiguration::new();
            movie.setOutputURL(url);
            let output = SCRecordingOutput::initWithConfiguration_delegate(
                SCRecordingOutput::alloc(),
                &movie,
                ProtocolObject::from_ref(observer),
            );
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(ProtocolObject::from_ref(observer)),
            );
            stream
                .addRecordingOutput_error(&output)
                .map_err(|_| START_ERROR)?;
            let tx = observer.ivars().clone();
            let completion = RcBlock::new(move |error: *mut NSError| {
                let _ = tx.send(if error.is_null() {
                    Event::StreamStarted
                } else {
                    Event::Failed(START_ERROR)
                });
            });
            stream.startCaptureWithCompletionHandler(Some(&completion));
            Ok(Self {
                stream,
                _output: output,
                stop_requested: false,
            })
        }
    }

    fn stop(&mut self, tx: Sender<Event>) {
        self.stop_requested = true;
        let completion = RcBlock::new(move |error: *mut NSError| {
            let _ = tx.send(if error.is_null() {
                Event::StreamStopped
            } else {
                Event::Failed(INTERRUPTED)
            });
        });
        // Stopping the stream also stops its recording output.
        unsafe {
            self.stream
                .stopCaptureWithCompletionHandler(Some(&completion))
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if !self.stop_requested {
            unsafe { self.stream.stopCaptureWithCompletionHandler(None) }
        }
    }
}

fn receive(rx: &Receiver<Event>) -> Result<Option<Event>, String> {
    match rx.recv_timeout(POLL) {
        Ok(Event::Failed(error)) => Err(error.into()),
        Ok(event) => Ok(Some(event)),
        Err(RecvTimeoutError::Timeout) => Ok(None),
        Err(RecvTimeoutError::Disconnected) => Err(INTERRUPTED.into()),
    }
}

fn selection(rx: &Receiver<Event>, stop: &AtomicBool) -> Result<Selection, String> {
    let time = Instant::now();
    while time.elapsed() < STARTUP {
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        match receive(rx)? {
            Some(Event::Selected(filter)) => return Ok(filter),
            Some(_) => return Err(START_ERROR.into()),
            None => {}
        }
    }
    Err("选择窗口或屏幕超时，请重新开始。".into())
}

// Stream and output receipts are independent and can arrive in either order.
// A file closing before the user requested stop is an interruption.
fn wait_receipts(rx: &Receiver<Event>, starting: bool, timeout: Duration) -> Result<(), String> {
    let time = Instant::now();
    let (mut stream, mut file) = (false, false);
    while time.elapsed() < timeout {
        match (starting, receive(rx)?) {
            (true, Some(Event::StreamStarted)) | (false, Some(Event::StreamStopped)) => {
                stream = true
            }
            (true, Some(Event::FileStarted)) | (false, Some(Event::FileFinished)) => file = true,
            (_, Some(_)) => return Err(INTERRUPTED.into()),
            (_, None) => continue,
        }
        if stream && file {
            return Ok(());
        }
    }
    Err(if starting { START_ERROR } else { SAVE_ERROR }.into())
}

// Track metadata alone is insufficient, e.g. when finalization was interrupted.
// Read one compressed sample without decoding the rest of a long recording.
fn has_sample(track: &AVAssetTrack) -> bool {
    // SAFETY: the immutable track belongs to our local finalized asset. Use a
    // fresh reader, register one output and read only after successful start.
    unsafe {
        let Some(asset) = track.asset() else {
            return false;
        };
        let Ok(reader) = AVAssetReader::assetReaderWithAsset_error(&asset) else {
            return false;
        };
        let output =
            AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(track, None);
        if !reader.canAddOutput(&output) {
            return false;
        }
        reader.addOutput(&output);
        if !reader.startReading() {
            return false;
        }
        // AVFoundation can return zero-sample timing markers before the
        // first compressed packet. Bound the probe even for malformed files.
        let ok = std::iter::from_fn(|| output.copyNextSampleBuffer())
            .take(8)
            .any(|buffer| buffer.is_valid() && buffer.data_is_ready() && buffer.num_samples() > 0);
        if reader.status() == AVAssetReaderStatus::Reading {
            reader.cancelReading();
        }
        ok
    }
}

fn verify(path: &Path) -> Result<(), String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| SAVE_ERROR)?;
    let meta = file.metadata().map_err(|_| SAVE_ERROR)?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(VIDEO_ERROR.into());
    }
    file.set_permissions(Permissions::from_mode(0o600))
        .map_err(|_| SAVE_ERROR)?;
    file.sync_all().map_err(|_| SAVE_ERROR)?;
    // SAFETY: URL is a local finalized recording. The array is only read
    // inside AVFoundation's callback; no object is borrowed across queues.
    let asset = super::local_asset(path).ok_or(VIDEO_ERROR)?;
    for media in unsafe { [AVMediaTypeVideo, AVMediaTypeAudio] } {
        let (tx, rx) = mpsc::channel();
        let loaded = RcBlock::new(
            move |tracks: *mut NSArray<AVAssetTrack>, error: *mut NSError| {
                let _ = tx.send(
                    error.is_null()
                        && unsafe { tracks.as_ref() }.is_some_and(|list| {
                            !list.is_empty() && list.iter().all(|track| has_sample(&track))
                        }),
                );
            },
        );
        unsafe {
            asset.loadTracksWithMediaType_completionHandler(media.ok_or(VIDEO_ERROR)?, &loaded)
        };
        if !rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false) {
            return Err(VIDEO_ERROR.into());
        }
    }
    Ok(())
}

pub(super) fn capture(
    path: &Path,
    mic: bool,
    stop: &AtomicBool,
    ready: impl FnOnce(),
) -> Result<(), String> {
    let url = NSURL::from_file_path(path).ok_or(SAVE_ERROR)?;
    let (tx, rx) = mpsc::channel();
    let observer = Observer::new(tx.clone());
    let _picker = Picker::present(observer.clone());
    let selected = selection(&rx, stop)?;
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    // The target may have changed while the picker was visible.
    super::validate_target(super::Source::Screen, path)?;
    let mut recording = Recording::start(selected, mic, &url, &observer)?;
    let result = (|| {
        wait_receipts(&rx, true, STARTUP)?;
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.to_owned());
        }
        ready();
        let time = Instant::now();
        while !stop.load(Ordering::Acquire) {
            if time.elapsed() >= MAX_CAPTURE {
                return Err(LIMIT.to_owned());
            }
            if receive(&rx)?.is_some() {
                return Err(INTERRUPTED.to_owned());
            }
        }
        Ok(())
    })();
    recording.stop(tx);
    let closed = wait_receipts(&rx, false, FINISH_TIMEOUT);
    result?;
    closed?;
    verify(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn retina_and_portrait_stay_even_and_within_encoding_limits() {
        assert_eq!(dimensions(500., 333.5, 2.).unwrap(), (1000, 666));
        assert_eq!(dimensions(1080., 1920., 2.).unwrap(), (1080, 1920));
        assert_eq!(dimensions(2560., 1440., 2.).unwrap(), (1920, 1080));
        for invalid in [0., -1., f64::NAN, f64::INFINITY] {
            assert!(dimensions(invalid, 500., 1.).is_err());
            assert!(dimensions(500., invalid, 1.).is_err());
            assert!(dimensions(500., 500., invalid).is_err());
        }
    }

    fn receipts(events: impl IntoIterator<Item = Event>, starting: bool) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        // Register the Objective-C class and exercise the same channel as the
        // delegate without accessing any device or opening the system picker.
        let observer = Observer::new(tx);
        for event in events {
            observer.emit(event);
        }
        drop(observer);
        wait_receipts(&rx, starting, Duration::from_secs(1))
    }

    #[test]
    fn two_start_and_two_finish_receipts_are_required_in_either_order() {
        use Event::*;
        receipts([FileStarted, StreamStarted], true).unwrap();
        receipts([StreamStarted, FileStarted], true).unwrap();
        receipts([StreamStopped, FileFinished], false).unwrap();
        receipts([FileFinished, StreamStopped], false).unwrap();
        assert!(receipts([StreamStarted], true).is_err());
        assert!(receipts([FileStarted], true).is_err());
        assert!(receipts([StreamStopped], false).is_err());
        assert!(receipts([FileFinished], false).is_err());
        assert!(receipts([StreamStopped, StreamStopped], false).is_err());
        assert!(receipts([StreamStarted, FileFinished], true).is_err());
        assert!(receipts([FileFinished, Failed(INTERRUPTED)], false).is_err());
    }

    #[test]
    fn cancelled_picker_cannot_leave_a_selection() {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(Event::Failed(CANCELLED));
        assert_eq!(
            selection(&rx, &AtomicBool::new(false)).err().unwrap(),
            CANCELLED
        );
        assert_eq!(
            selection(&rx, &AtomicBool::new(true)).err().unwrap(),
            CANCELLED
        );
    }

    #[test]
    fn empty_or_corrupt_movie_is_rejected_and_never_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.mp4");
        assert!(verify(&path).is_err());
        for bytes in [b"".as_slice(), b"broken recording"] {
            fs::write(&path, bytes).unwrap();
            assert_eq!(verify(&path).unwrap_err(), VIDEO_ERROR);
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
}
