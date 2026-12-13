//! ScreenCaptureKit owns source selection, encoding and audio/video synchronization.
//! Only the user's explicit selection can become a stream. Never enumerate displays.
pub(crate) mod snapshot;
use super::{CANCELLED, POLL, SAVE_ERROR, STARTUP};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{
    AnyThread, DefinedClass, Message, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
};
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderStatus, AVAssetReaderTrackOutput, AVAssetTrack, AVMediaTypeAudio,
    AVMediaTypeVideo,
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol, NSURL};
use objc2_screen_capture_kit::{
    SCContentFilter, SCContentSharingPicker, SCContentSharingPickerConfiguration,
    SCContentSharingPickerMode, SCContentSharingPickerObserver, SCRecordingOutput,
    SCRecordingOutputConfiguration, SCRecordingOutputDelegate, SCShareableContentStyle, SCStream,
    SCStreamConfiguration, SCStreamDelegate, SCStreamOutput, SCStreamOutputType,
};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

const START_ERROR: &str = "无法开始录屏。请检查系统的屏幕与系统音频录制权限，重新选择窗口或屏幕。";
const INTERRUPTED: &str = "屏幕共享中断，录制文件可能不完整。";
const STOP_ERROR: &str = "系统尚未确认停止录屏，请核对屏幕共享状态。";
const VIDEO_ERROR: &str = "录制文件缺少可读取的画面或音轨，请核对录制文件。";
const MIC_ERROR: &str = "未收到有效的麦克风音频，请检查输入设备和权限。";
const CLEANUP_ERROR: &str = "无法清理未开始的录制，请在会议目录核对临时文件。";
const PUBLISH_ERROR: &str = "无法安全保存到目标文件，请核对会议目录下的 Recording 文件夹。";
const FINISH_TIMEOUT: Duration = Duration::from_secs(15);
const NO_OUTPUT_TIMEOUT: Duration = Duration::from_secs(2);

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
    FileFailed,
    Failed(&'static str),
}

struct Signals {
    events: Sender<Event>,
    mic_received: AtomicBool,
    captions: Option<super::live::Sink>,
}

fn valid_sample(buffer: &CMSampleBuffer) -> bool {
    // SAFETY: SCK or AVAssetReader owns this live sample for the call.
    unsafe { buffer.is_valid() && buffer.data_is_ready() && buffer.num_samples() > 0 }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. All ivars are
    // thread-safe, and no borrowed object escapes a callback.
    #[unsafe(super = NSObject)]
    #[name = "CMSparkNativeRecordingObserver"]
    #[ivars = Signals]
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
        fn picked(
            &self,
            _: &SCContentSharingPicker,
            filter: &SCContentFilter,
            stream: Option<&SCStream>,
        ) {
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

    unsafe impl SCStreamOutput for Observer {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn sample(&self, _: &SCStream, buffer: &CMSampleBuffer, kind: SCStreamOutputType) {
            self.observe(kind, buffer);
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
            self.emit(Event::FileFailed);
        }
    }
);

impl Observer {
    fn new(tx: Sender<Event>) -> Retained<Self> {
        Self::with_captions(tx, None)
    }

    fn with_captions(tx: Sender<Event>, captions: Option<super::live::Sink>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Signals {
            events: tx,
            mic_received: AtomicBool::new(false),
            captions,
        });
        unsafe { msg_send![super(this), init] }
    }

    fn emit(&self, event: Event) {
        let _ = self.ivars().events.send(event);
    }

    fn observe(&self, kind: SCStreamOutputType, buffer: &CMSampleBuffer) {
        // SCK can mix both sources into one MP4 track. The mic receipt remains
        // independent of whether the user opted in to read live PCM.
        if kind == SCStreamOutputType::Microphone
            && !self.ivars().mic_received.load(Ordering::Relaxed)
            && valid_sample(buffer)
        {
            self.ivars().mic_received.store(true, Ordering::Release);
        }
        if let Some(sink) = &self.ivars().captions
            && matches!(
                kind,
                SCStreamOutputType::Microphone | SCStreamOutputType::Audio
            )
            && valid_sample(buffer)
        {
            sink.push_screen(buffer);
        }
    }

    fn check_audio(&self, mic: bool) -> Result<(), String> {
        if mic && !self.ivars().mic_received.load(Ordering::Acquire) {
            return Err(MIC_ERROR.into());
        }
        Ok(())
    }
}

struct Picker {
    observer: Retained<Observer>,
    closed: Arc<AtomicBool>,
}

impl Picker {
    fn present(observer: Retained<Observer>, window_only: bool) -> Self {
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
            let mut modes = SCContentSharingPickerMode::SingleWindow;
            if !window_only {
                modes |= SCContentSharingPickerMode::SingleDisplay;
            }
            settings.setAllowedPickerModes(modes);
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
    _mic_queue: Option<dispatch2::DispatchRetained<DispatchQueue>>,
    stop_confirmed: bool,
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
            let live = observer.ivars().captions.is_some();
            let mic_queue =
                (mic || live).then(|| DispatchQueue::new("io.cmspark.native.screen.audio", None));
            if let Some(queue) = &mic_queue {
                if mic {
                    stream
                        .addStreamOutput_type_sampleHandlerQueue_error(
                            ProtocolObject::from_ref(observer),
                            SCStreamOutputType::Microphone,
                            Some(queue),
                        )
                        .map_err(|_| MIC_ERROR)?;
                }
                if live {
                    stream
                        .addStreamOutput_type_sampleHandlerQueue_error(
                            ProtocolObject::from_ref(observer),
                            SCStreamOutputType::Audio,
                            Some(queue),
                        )
                        .map_err(|_| "无法订阅系统声音，请关闭实时字幕后重新开始录制。")?;
                }
            }
            stream
                .addRecordingOutput_error(&output)
                .map_err(|_| START_ERROR)?;
            let tx = observer.ivars().events.clone();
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
                _mic_queue: mic_queue,
                stop_confirmed: false,
            })
        }
    }

    fn stop(&self, tx: Sender<Event>) {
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
        // Stop can race a late start on cancellation. If no successful stop
        // callback arrived, make one last stop request before releasing SCK.
        if !self.stop_confirmed {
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

// SCK creates the output itself. A unique 0700 directory protects even the
// interval between creation and first observation, and prevents a late start
// callback from recreating a cancelled file at the public job path.
struct Movie {
    directory: tempfile::TempDir,
    path: PathBuf,
    file: Option<File>,
    ready: bool,
}

impl Movie {
    fn new(target: &Path) -> Result<Self, String> {
        super::validate_target(super::Source::Screen, target)?;
        let directory = tempfile::Builder::new()
            .prefix("Recording-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(target.parent().ok_or(SAVE_ERROR)?)
            .map_err(|_| SAVE_ERROR)?;
        let path = directory.path().join(target.file_name().ok_or(SAVE_ERROR)?);
        super::validate_target(super::Source::Screen, &path)?;
        Ok(Self {
            directory,
            path,
            file: None,
            ready: false,
        })
    }

    fn absent(&self) -> bool {
        self.file.is_none()
            && matches!(self.path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    }

    fn protect_if_created(&mut self) -> Result<(), String> {
        if self.file.is_none() && !self.absent() {
            let file = open_movie(&self.path)?;
            super::protect(&file, &self.path)?;
            self.file = Some(file);
        }
        Ok(())
    }

    fn started(&mut self) {
        // Once announced, keep the capture in a visible, private recovery
        // directory even if the worker panics or publication fails.
        self.directory.disable_cleanup(true);
        self.ready = true;
    }

    fn complete(
        mut self,
        target: &Path,
        result: Result<(), String>,
        closed: Result<(), String>,
    ) -> Result<(), String> {
        if !self.ready || self.absent() {
            self.directory.close().map_err(|_| CLEANUP_ERROR)?;
            return closed.and(result).and(Err(SAVE_ERROR.into()));
        }
        self.protect_if_created().map_err(|_| PUBLISH_ERROR)?;
        let file = self.file.as_ref().ok_or(PUBLISH_ERROR)?;
        super::seal(file, &self.path).map_err(|_| PUBLISH_ERROR)?;
        super::validate_target(super::Source::Screen, target).map_err(|_| PUBLISH_ERROR)?;
        let mut staged =
            tempfile::TempPath::try_from_path(&self.path).map_err(|_| PUBLISH_ERROR)?;
        staged.disable_cleanup(true);
        staged
            .persist_noclobber(target)
            .map_err(|_| PUBLISH_ERROR)?;
        super::protect(file, target)?;
        let _ = fs::remove_dir(self.directory.path());
        finalize(target, result, closed)
    }
}

// The stream and file delegates finish independently. Keep receipts received
// before stopCapture, including a spontaneous file close, and continue waiting
// for the other receipt even after a failed stop callback.
#[derive(Default)]
struct Receipts {
    stream_started: bool,
    file_started: bool,
    stream_closed: bool,
    stop_confirmed: bool,
    file_closed: bool,
    failure: Option<&'static str>,
}

impl Receipts {
    fn accept(&mut self, event: Event, closing: bool) {
        match event {
            Event::StreamStarted if !self.stream_started => self.stream_started = true,
            Event::FileStarted if !self.file_started => self.file_started = true,
            Event::StreamStopped => {
                self.stream_closed = true;
                self.stop_confirmed = true;
            }
            Event::FileFinished => self.file_closed = true,
            Event::FileFailed => {
                self.file_closed = true;
                self.failure.get_or_insert(SAVE_ERROR);
            }
            Event::Failed(error) => {
                self.stream_closed = true;
                self.failure.get_or_insert(error);
            }
            _ => {
                self.failure.get_or_insert(INTERRUPTED);
            }
        }
        if !closing && (self.stream_closed || self.file_closed) {
            self.failure.get_or_insert(INTERRUPTED);
        }
    }

    fn poll(&mut self, rx: &Receiver<Event>, closing: bool) -> Result<(), String> {
        match rx.recv_timeout(POLL) {
            Ok(event) => self.accept(event, closing),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(INTERRUPTED.into()),
        }
        Ok(())
    }

    fn start(
        &mut self,
        rx: &Receiver<Event>,
        stop: &AtomicBool,
        timeout: Duration,
        mut secure: impl FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        let clock = Instant::now();
        while !self.stream_started || !self.file_started {
            if stop.load(Ordering::Acquire) {
                return Err(CANCELLED.into());
            }
            if clock.elapsed() >= timeout {
                return Err(START_ERROR.into());
            }
            self.poll(rx, false)?;
            secure()?;
            if let Some(error) = self.failure {
                return Err(error.into());
            }
        }
        Ok(())
    }

    fn finish(
        &mut self,
        rx: &Receiver<Event>,
        timeout: Duration,
        mut absent: impl FnMut() -> bool,
    ) -> Result<(), String> {
        let clock = Instant::now();
        while !self.stream_closed || !self.file_closed {
            // Cancellation before SCK opens its file need not produce a file
            // callback. Never skip a queued FileStarted or a real output.
            let unopened = absent();
            if unopened && !self.file_started && self.stream_closed {
                if let Ok(event) = rx.try_recv() {
                    self.accept(event, true);
                    continue;
                }
                break;
            }
            if clock.elapsed() >= timeout || (unopened && clock.elapsed() >= NO_OUTPUT_TIMEOUT) {
                return Err(if self.stream_closed {
                    SAVE_ERROR
                } else {
                    STOP_ERROR
                }
                .into());
            }
            self.poll(rx, true)?;
        }
        match self.failure {
            Some(error) => Err(error.into()),
            None => Ok(()),
        }
    }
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
            .any(|buffer| valid_sample(&buffer));
        if reader.status() == AVAssetReaderStatus::Reading {
            reader.cancelReading();
        }
        ok
    }
}

fn open_movie(path: &Path) -> Result<File, String> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| SAVE_ERROR.into())
}

fn verify(path: &Path) -> Result<(), String> {
    let file = open_movie(path)?;
    super::seal(&file, path)?;
    let meta = file.metadata().map_err(|_| SAVE_ERROR)?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(VIDEO_ERROR.into());
    }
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

fn finalize(
    path: &Path,
    result: Result<(), String>,
    closed: Result<(), String>,
) -> Result<(), String> {
    let outcome = result.and(closed);
    if matches!(path.symlink_metadata(), Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
        return outcome.and(Err(SAVE_ERROR.into()));
    }
    // Never bypass permission repair, fsync or media probing on interruption.
    match (outcome, verify(path)) {
        (Err(reason), Ok(())) => Err(super::partial(&reason)),
        (Err(reason), Err(error)) if reason != error => Err(format!("{reason}{error}")),
        (_, check) => check,
    }
}

pub(super) fn capture(
    path: &Path,
    mic: bool,
    stop: &AtomicBool,
    ready: impl FnOnce(),
    captions: Option<&super::live::Sink>,
) -> Result<(), String> {
    // Picker cancellation/update callbacks must not leak into the recorder.
    // Drop the registration as soon as we own the retained content filter.
    let selected = {
        let (tx, rx) = mpsc::channel();
        let _picker = Picker::present(Observer::new(tx), false);
        selection(&rx, stop)?
    };
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    // The target may have changed while the picker was visible.
    let mut movie = Movie::new(path)?;
    let url = NSURL::from_file_path(&movie.path).ok_or(SAVE_ERROR)?;
    let (tx, rx) = mpsc::channel();
    let observer = Observer::with_captions(tx.clone(), captions.cloned());
    let mut recording = Recording::start(selected, mic, &url, &observer)?;
    let mut receipts = Receipts::default();
    let result = (|| {
        receipts.start(&rx, stop, STARTUP, || movie.protect_if_created())?;
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.to_owned());
        }
        movie.started();
        if let Some(sink) = captions {
            sink.begin();
        }
        ready();
        let time = Instant::now();
        loop {
            if super::user_stop(time.elapsed(), stop)? {
                return Ok(());
            }
            receipts.poll(&rx, false)?;
            movie.protect_if_created()?;
            if let Some(reason) = receipts.failure {
                return Err(reason.into());
            }
            if time.elapsed() >= Duration::from_secs(10) {
                observer.check_audio(mic)?;
            }
        }
    })();
    recording.stop(tx);
    let closed = receipts.finish(&rx, FINISH_TIMEOUT, || {
        // A writer can appear during stop. An unsafe entry must still wait
        // for the writer receipt. complete() rechecks or discards the stage.
        movie.protect_if_created().is_ok() && movie.absent()
    });
    recording.stop_confirmed = receipts.stop_confirmed;
    drop(recording);
    movie.complete(path, result.and_then(|_| observer.check_audio(mic)), closed)
}

#[cfg(test)]
mod tests {
    use super::super::LIMIT;
    use super::*;
    use std::fs;

    fn private_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    }

    #[test]
    fn stream_stop_before_output_does_not_require_a_fictitious_file_receipt() {
        use Event::*;
        let dir = private_dir();
        let path = dir.path().join("empty.mp4");
        let movie = Movie::new(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(StreamStopped).unwrap();
        let mut state = Receipts::default();
        // Sender stays open like SCK. A timeout would be an error.
        let closed = state.finish(&rx, Duration::from_secs(1), || movie.absent());
        assert!(closed.is_ok() && state.stop_confirmed && !state.file_closed);
        assert_eq!(
            movie
                .complete(&path, Err(CANCELLED.into()), closed)
                .unwrap_err(),
            CANCELLED
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

        let mut state = Receipts::default();
        tx.send(StreamStopped).unwrap();
        tx.send(FileStarted).unwrap();
        drop(tx);
        assert!(state.finish(&rx, Duration::from_secs(1), || true).is_err());
        assert!(state.file_started && !state.file_closed);

        let (_tx, rx) = mpsc::channel();
        assert_eq!(
            Receipts::default()
                .finish(&rx, Duration::ZERO, || true)
                .unwrap_err(),
            STOP_ERROR
        );
    }

    #[test]
    fn cancel_before_ready_secures_and_discards_only_the_staged_file() {
        let dir = private_dir();
        let path = dir.path().join("cancelled.mp4");
        let mut movie = Movie::new(&path).unwrap();
        let staged = movie.path.clone();
        assert!(!path.exists() && !staged.exists());
        assert_eq!(
            movie
                .directory
                .path()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        fs::write(&staged, b"prefix").unwrap();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o644)).unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(Event::FileStarted).unwrap();
        let cancel = AtomicBool::new(false);
        let mut state = Receipts::default();
        let result = state.start(&rx, &cancel, STARTUP, || {
            movie.protect_if_created()?;
            cancel.store(true, Ordering::Release);
            Ok(())
        });
        assert_eq!(
            staged.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        tx.send(Event::StreamStopped).unwrap();
        tx.send(Event::FileFinished).unwrap();
        let closed = state.finish(&rx, Duration::from_secs(1), || movie.absent());
        assert!(state.file_closed && state.stop_confirmed);
        fs::write(&path, b"another job").unwrap();
        assert_eq!(
            movie.complete(&path, result, closed).unwrap_err(),
            CANCELLED
        );
        assert!(!staged.exists() && !staged.parent().unwrap().exists());
        assert!(fs::write(staged, b"late callback").is_err());
        assert_eq!(fs::read(path).unwrap(), b"another job");
    }

    #[test]
    fn output_on_disk_even_before_file_started_needs_a_writer_receipt() {
        let dir = private_dir();
        let path = dir.path().join("spontaneous.mp4");
        let movie = Movie::new(&path).unwrap();
        fs::write(&movie.path, b"prefix").unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(Event::StreamStopped).unwrap();
        drop(tx);
        let mut state = Receipts::default();
        let closed = state.finish(&rx, Duration::from_secs(1), || movie.absent());
        assert!(closed.is_err());
        assert_ne!(
            movie
                .complete(&path, Err(CANCELLED.into()), closed)
                .unwrap_err(),
            CANCELLED
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn late_collision_never_overwrites_or_destroys_an_announced_recording() {
        let dir = private_dir();
        let path = dir.path().join("record.mp4");
        let mut movie = Movie::new(&path).unwrap();
        let staged = movie.path.clone();
        fs::write(&staged, b"recording").unwrap();
        movie.started();
        fs::write(&path, b"existing").unwrap();
        assert_eq!(
            movie.complete(&path, Ok(()), Ok(())).unwrap_err(),
            PUBLISH_ERROR
        );
        assert_eq!(fs::read(path).unwrap(), b"existing");
        assert_eq!(
            staged.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(staged).unwrap(), b"recording");
    }

    #[test]
    fn early_terminal_receipts_are_not_lost_or_mistaken_for_success() {
        use Event::*;
        for (early, late) in [
            (FileFinished, StreamStopped),
            (Failed(INTERRUPTED), FileFinished),
            (FileFailed, StreamStopped),
        ] {
            let mut state = Receipts::default();
            state.accept(early, false);
            let (tx, rx) = mpsc::channel();
            tx.send(late).unwrap();
            assert!(state.finish(&rx, Duration::from_secs(1), || false).is_err());
            assert!(state.file_closed && state.stream_closed);
            assert!(rx.try_recv().is_err());
        }
        let (tx, rx) = mpsc::channel();
        tx.send(Failed(INTERRUPTED)).unwrap();
        tx.send(FileFinished).unwrap();
        let mut state = Receipts::default();
        assert!(state.finish(&rx, Duration::from_secs(1), || false).is_err());
        assert!(state.file_closed && !state.stop_confirmed);
        assert_eq!(
            Receipts::default()
                .start(&rx, &AtomicBool::new(true), STARTUP, || Ok(()))
                .unwrap_err(),
            CANCELLED
        );
    }

    #[test]
    fn early_errors_also_secure_files_but_cannot_claim_unreadable_media_is_playable() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.mp4");
        fs::write(&path, b"incomplete").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let err = finalize(&path, Err(LIMIT.into()), Err(INTERRUPTED.into())).unwrap_err();
        assert!(err.contains(LIMIT) && err.contains(VIDEO_ERROR));
        assert!(!err.contains("已保留"));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let unrelated = dir.path().join("different");
        fs::write(&unrelated, b"do not touch").unwrap();
        fs::set_permissions(&unrelated, fs::Permissions::from_mode(0o644)).unwrap();
        let linked = dir.path().join("alias.mp4");
        symlink(&unrelated, &linked).unwrap();
        assert!(verify(&linked).is_err());
        let other = dir.path().join("hard.mp4");
        fs::hard_link(&unrelated, &other).unwrap();
        assert!(verify(&other).is_err());
        assert_eq!(
            fs::metadata(&unrelated).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    #[ignore = "Set CMSPARK_SYNTHETIC_MP4 to a generated video with two synthetic audio tracks"]
    fn avfoundation_can_reopen_synthetic_recordings_after_limits_and_interruption() {
        use std::os::unix::fs::PermissionsExt;
        let source = std::env::var_os("CMSPARK_SYNTHETIC_MP4").unwrap();
        let bytes = fs::read(source).unwrap();
        for (result, closed, cause) in [
            (Ok(()), Ok(()), None),
            (Err(LIMIT.into()), Ok(()), Some(LIMIT)),
            (Err(INTERRUPTED.into()), Ok(()), Some(INTERRUPTED)),
            (Ok(()), Err(SAVE_ERROR.into()), Some(SAVE_ERROR)),
        ] {
            let dir = private_dir();
            let path = dir.path().join("playable.mp4");
            let mut movie = Movie::new(&path).unwrap();
            fs::write(&movie.path, &bytes).unwrap();
            fs::set_permissions(&movie.path, fs::Permissions::from_mode(0o644)).unwrap();
            movie.started();
            let result = movie.complete(&path, result, closed);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
            if let Some(reason) = cause {
                assert_eq!(result.unwrap_err(), super::super::partial(reason));
            } else {
                result.unwrap();
            }
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
            verify(&path).unwrap();
        }
    }

    #[test]
    #[ignore = "Set CMSPARK_SYNTHETIC_MP4 and CMSPARK_SYNTHETIC_SINGLE_MP4 to synthetic dual/single AAC movies"]
    fn track_count_cannot_substitute_for_requested_microphone_samples() {
        for (name, count) in [
            ("CMSPARK_SYNTHETIC_SINGLE_MP4", 1),
            ("CMSPARK_SYNTHETIC_MP4", 2),
        ] {
            let source = std::env::var_os(name).unwrap();
            let dir = private_dir();
            let path = dir.path().join("record.mp4");
            let mut movie = Movie::new(&path).unwrap();
            fs::copy(source, &movie.path).unwrap();
            movie.started();
            let (tx, _rx) = mpsc::channel();
            let observer = Observer::new(tx);
            // Feed an actual sample through the same observation gate. The
            // first injection stands for system audio, never mic evidence.
            let asset = super::super::local_asset(&movie.path).unwrap();
            let sample = unsafe {
                #[allow(deprecated)] // Synchronous accessor only on the local test fixture.
                let tracks = asset.tracksWithMediaType(AVMediaTypeAudio.unwrap());
                assert_eq!(tracks.len(), count);
                let track = tracks.firstObject().unwrap();
                let reader = AVAssetReader::assetReaderWithAsset_error(&asset).unwrap();
                let output =
                    AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                        &track, None,
                    );
                reader.addOutput(&output);
                assert!(reader.startReading());
                std::iter::from_fn(|| output.copyNextSampleBuffer())
                    .take(8)
                    .find(|sample| valid_sample(sample))
                    .unwrap()
            };
            observer.observe(SCStreamOutputType::Audio, &sample);
            observer.check_audio(false).unwrap();
            let missing = observer.check_audio(true);
            assert_eq!(missing.as_ref().unwrap_err(), MIC_ERROR);
            observer.observe(SCStreamOutputType::Microphone, &sample);
            observer.check_audio(true).unwrap();
            let err = movie.complete(&path, missing, Ok(())).unwrap_err();
            assert_eq!(err, super::super::partial(MIC_ERROR));
            verify(&path).unwrap();
            let mut samples = 0;
            crate::transcription::decode(&path, &AtomicBool::new(false), |_, pcm| {
                samples += pcm.len();
                Ok(())
            })
            .unwrap();
            assert!(samples > 0);
        }
    }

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
        let mut receipts = Receipts::default();
        if starting {
            receipts.start(&rx, &AtomicBool::new(false), Duration::from_secs(1), || {
                Ok(())
            })
        } else {
            receipts.finish(&rx, Duration::from_secs(1), || false)
        }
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
