use std::{
    ffi::c_void,
    fs::{File, OpenOptions},
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
};

use objc2::{rc::autoreleasepool, runtime::AnyObject};
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderAudioMixOutput, AVAssetReaderStatus, AVMediaTypeAudio,
};
use objc2_avf_audio::{
    AVFormatIDKey, AVLinearPCMBitDepthKey, AVLinearPCMIsBigEndianKey, AVLinearPCMIsFloatKey,
    AVLinearPCMIsNonInterleaved, AVNumberOfChannelsKey, AVSampleRateKey,
};
use objc2_core_audio_types::kAudioFormatLinearPCM;
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use ring::digest::{Context, SHA256};
use serde_json::Value;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperState};

#[path = "webm/mod.rs"]
mod webm;

const MANIFEST: &str = include_str!("../../../../companion/assets/whisper-models.manifest.json");
const MODEL_IDS: [&str; 3] = ["medium", "small", "large-v3-turbo"];
const RATE: usize = 16_000;
const WINDOW: usize = RATE * 120;
// Keep the existing meeting hard limit (meeting-caps.ts). Never silently truncate.
const MAX_FRAMES: usize = RATE * 60 * 60 * 3;
const TOO_LONG: &str = "会议录音超过 3 小时，请分段转写";
const BAD_AUDIO: &str = "无法完整读取录音，请确认文件有可播放的音轨";
const BAD_MODEL: &str = "请使用已安装的 Whisper small、medium 或 large-v3-turbo 原版 GGML 模型";
const STOPPED: &str = "已取消转写";
const BAD_TIME: &str = "无法校准本机转写时间，请检查原始音频";
const TEXT_LIMIT: usize = 2 * 1024 * 1024;
const LONG_TEXT: &str = "转写正文超过 2 MiB，请分段转写";
type Result<T> = std::result::Result<T, String>;

pub(super) fn find_model(root: &Path) -> Option<PathBuf> {
    let catalog: Value = serde_json::from_str(MANIFEST).ok()?;
    MODEL_IDS.into_iter().find_map(|id| {
        let weight = &catalog["models"][id]["files"][0];
        let path = root.join(id).join(weight["name"].as_str()?);
        let meta = path.symlink_metadata().ok()?;
        // Match the loader's O_NOFOLLOW_ANY without opening or fetching a
        // possible cloud-backed model on startup.
        (meta.is_file()
            && meta.len() == weight["size"].as_u64()?
            && path.canonicalize().ok()? == path)
            .then_some(path)
    })
}

fn check(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        Err(STOPPED.into())
    } else {
        Ok(())
    }
}

fn verified_bytes(mut file: File, size: usize, hash: &str, stop: &AtomicBool) -> Result<Vec<u8>> {
    // Feed exactly the authenticated bytes to GGML. Reopening a pathname after
    // validation would allow a replacement between the digest and the load.
    let mut data = Vec::new();
    data.try_reserve_exact(size)
        .map_err(|_| "可用内存不足，请尝试较小的转写模型")?;
    let mut digest = Context::new(&SHA256);
    while data.len() < size {
        check(stop)?;
        let from = data.len();
        data.resize((from + 1024 * 1024).min(size), 0);
        file.read_exact(&mut data[from..]).map_err(|_| BAD_MODEL)?;
        digest.update(&data[from..]);
    }
    check(stop)?;
    if file.metadata().map_err(|_| BAD_MODEL)?.len() != size as u64
        || hex::encode(digest.finish()) != hash
    {
        return Err("Whisper 模型校验失败，请检查权重文件是否完整".into());
    }
    Ok(data)
}

fn model_hash<'a>(manifest: &'a Value, path: &Path, size: u64) -> Option<&'a str> {
    let name = path.file_name()?.to_str()?;
    MODEL_IDS
        .into_iter()
        .map(|id| &manifest["models"][id]["files"][0])
        .find(|f| f["name"].as_str() == Some(name) && f["size"].as_u64() == Some(size))
        .and_then(|f| f["sha256"].as_str())
}

fn load_model(path: &Path, stop: &AtomicBool) -> Result<WhisperState> {
    check(stop)?;
    if !path.is_absolute() {
        return Err(BAD_MODEL.into());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| BAD_MODEL)?;
    let meta = file.metadata().map_err(|_| BAD_MODEL)?;
    if !meta.is_file() {
        return Err(BAD_MODEL.into());
    }
    let manifest: Value = serde_json::from_str(MANIFEST).map_err(|_| BAD_MODEL)?;
    let hash = model_hash(&manifest, path, meta.len()).ok_or(BAD_MODEL)?;
    let verified = verified_bytes(file, meta.len() as usize, hash, stop)?;
    whisper_rs::install_logging_hooks();
    let model = WhisperContext::new_from_buffer_with_params(&verified, Default::default())
        .map_err(|_| "无法加载本机 Whisper 模型，请检查可用内存")?;
    drop(verified);
    check(stop)?;
    model
        .create_state()
        .map_err(|_| "无法启动本机 Whisper 转写".into())
}

fn timestamp(ms: usize) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1_000 % 60,
        ms % 1_000
    )
}

fn push_segment(
    transcript: &mut String,
    base: usize,
    frames: usize,
    from_cs: i64,
    to_cs: i64,
    text: &str,
) -> Result<()> {
    // Whisper reports centiseconds relative to this input window. Bound any
    // predicted end in the decoder's padded tail to the actual audio extent.
    let frame = |cs: i64| cs.clamp(0, (WINDOW / (RATE / 100)) as i64) as usize * (RATE / 100);
    let start = frame(from_cs);
    let end = frame(to_cs).min(frames);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() || start >= frames {
        return Ok(());
    }
    if from_cs < 0 || to_cs < from_cs {
        return Err(BAD_TIME.into());
    }
    // TXT ranges have millisecond precision. An isolated point estimate or
    // a sub-ms tail occupies its containing tick, never a guessed speech span.
    let start_ms = (base + start) / (RATE / 1_000);
    let end_ms = (base + end) / (RATE / 1_000);
    let start_label = timestamp(start_ms);
    let end_label = timestamp(end_ms.max(start_ms + 1));
    let line = format!("[{start_label}–{end_label}] {text}\n");
    if transcript.len() + line.len() > TEXT_LIMIT {
        return Err(LONG_TEXT.into());
    }
    transcript.push_str(&line);
    Ok(())
}

// whisper.cpp can emit a trailing text fragment at exactly the preceding
// segment's end, or a leading fragment at the next segment's start. Retain
// those words under that same real interval. Never move a word across silence,
// or attach a zero-length fragment across two decode windows.
fn push_segments<'a>(
    transcript: &mut String,
    base: usize,
    frames: usize,
    segments: impl IntoIterator<Item = Result<(i64, i64, &'a str)>>,
) -> Result<()> {
    let mut pending: Option<(i64, i64, String)> = None;
    for piece in segments {
        let (start, end, words) = piece?;
        let words = words.trim();
        if words.is_empty() {
            continue;
        }
        if start < 0 || end < start {
            return Err(BAD_TIME.into());
        }
        if words.len() > TEXT_LIMIT {
            return Err(LONG_TEXT.into());
        }
        if let Some((from, to, text)) = pending.as_mut()
            && *to == start
            && (*from == *to || start == end)
        {
            if text.len() + 1 + words.len() > TEXT_LIMIT {
                return Err(LONG_TEXT.into());
            }
            text.push(' ');
            text.push_str(words);
            *to = end;
            continue;
        }
        if let Some((from, to, text)) = pending.replace((start, end, words.into())) {
            push_segment(transcript, base, frames, from, to, &text)?;
        }
    }
    if let Some((from, to, text)) = pending {
        push_segment(transcript, base, frames, from, to, &text)?;
    }
    Ok(())
}

unsafe extern "C" fn should_abort(data: *mut c_void) -> bool {
    // SAFETY: recognize borrows stop across the entire synchronous full() call.
    unsafe { &*data.cast::<AtomicBool>() }.load(Ordering::Acquire)
}

fn recognize(
    state: &mut WhisperState,
    stop: &AtomicBool,
    start: usize,
    samples: &[f32],
    transcript: &mut String,
) -> Result<()> {
    check(stop)?;
    // Do not send a wholly silent buffer to a generative decoder.
    if !samples.iter().any(|s| s.abs() > 1.0 / 32768.0) {
        return Ok(());
    }
    let mut opts = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    opts.set_n_threads(std::thread::available_parallelism().map_or(1, |n| n.get().min(4) as i32));
    opts.set_print_special(false);
    opts.set_print_progress(false);
    opts.set_print_realtime(false);
    opts.set_print_timestamps(false);
    opts.set_language(None);
    opts.set_translate(false);
    opts.set_suppress_blank(true);
    opts.set_suppress_nst(true);
    opts.set_no_context(true);
    // SAFETY: no pointer is retained after full() returns. The decoder only
    // reads this atomic; it never touches the UI or the recording owner.
    unsafe {
        opts.set_abort_callback_user_data(std::ptr::from_ref(stop).cast_mut().cast());
        opts.set_abort_callback(Some(should_abort));
    }
    let mut padded;
    let input = if samples.len() < RATE {
        padded = samples.to_vec();
        padded.resize(RATE, 0.);
        padded.as_slice()
    } else {
        samples
    };
    let status = state.full(opts, input);
    check(stop)?;
    status.map_err(|_| "本机转写失败，原始录音仍已保留")?;
    push_segments(
        transcript,
        start,
        samples.len(),
        state.as_iter().map(|segment| {
            Ok((
                segment.start_timestamp(),
                segment.end_timestamp(),
                segment.to_str().map_err(|_| "转写文字编码异常")?,
            ))
        }),
    )
}

// Limit model input to about two minutes and favor the quietest 50 ms in
// the final three seconds of a window. Preserve the remainder for the next
// window. A discontinuity in presentation time starts its own window.
#[derive(Default)]
struct Windows {
    start: usize,
    pcm: Vec<f32>,
}

impl Windows {
    fn append(
        &mut self,
        at: usize,
        samples: &[f32],
        mut emit: impl FnMut(usize, &[f32]) -> Result<()>,
    ) -> Result<()> {
        if at.saturating_add(samples.len()) > MAX_FRAMES {
            return Err(TOO_LONG.into());
        }
        if samples.iter().any(|x| !x.is_finite()) {
            return Err(BAD_AUDIO.into());
        }
        let expected = self.start + self.pcm.len();
        if at + 1 < expected {
            return Err(BAD_AUDIO.into());
        }
        if at > expected + 1 {
            if !self.pcm.is_empty() {
                emit(self.start, &self.pcm)?;
                self.pcm.clear();
            }
            self.start = at;
        }
        self.pcm.extend_from_slice(samples);
        while self.pcm.len() >= WINDOW {
            const STEP: usize = RATE / 20;
            const TAIL: usize = WINDOW - 3 * RATE;
            let (index, _) = self.pcm[TAIL..WINDOW]
                .as_chunks::<STEP>()
                .0
                .iter()
                .enumerate()
                .min_by_key(|(_, chunk)| chunk.iter().map(|x| x.abs()).sum::<f32>().to_bits())
                .ok_or(BAD_AUDIO)?;
            let cut = TAIL + index * STEP + STEP / 2;
            emit(self.start, &self.pcm[..cut])?;
            self.pcm.drain(..cut);
            self.start += cut;
        }
        Ok(())
    }
}

/// Own a verified model on the caption worker for the duration of one recording.
/// The caller supplies absolute sample indices at 16 kHz. No rolling text is
/// passed as a prompt or published as a completed transcript.
pub(crate) struct Captioner(WhisperState);

impl Captioner {
    pub(crate) fn open(path: &Path, stop: &AtomicBool) -> Result<Self> {
        load_model(path, stop).map(Self)
    }

    pub(crate) fn window(
        &mut self,
        start: usize,
        pcm: &[f32],
        stop: &AtomicBool,
    ) -> Result<String> {
        if pcm.is_empty()
            || pcm.len() > WINDOW
            || start.saturating_add(pcm.len()) > MAX_FRAMES
            || pcm.iter().any(|v| !v.is_finite())
        {
            return Err(BAD_AUDIO.into());
        }
        let mut text = String::new();
        recognize(&mut self.0, stop, start, pcm, &mut text)?;
        Ok(text)
    }
}

pub(super) fn transcribe(media: &Path, model: &Path, stop: &AtomicBool) -> Result<String> {
    check(stop)?;
    let mut transcript = String::new();
    let mut state = None;
    decode(media, stop, |start, samples| {
        if state.is_none() {
            state = Some(load_model(model, stop)?);
        }
        recognize(
            state.as_mut().ok_or(BAD_MODEL)?,
            stop,
            start,
            samples,
            &mut transcript,
        )
    })?;
    check(stop)?;
    if transcript.is_empty() {
        Err("没有识别到可用语音，请检查音轨或录音音量".into())
    } else {
        Ok(transcript)
    }
}

pub(crate) fn decode(
    media: &Path,
    stop: &AtomicBool,
    mut emit: impl FnMut(usize, &[f32]) -> Result<()>,
) -> Result<()> {
    check(stop)?;
    let ext = media
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "webm" {
        return webm::decode(media, stop, emit);
    }
    if !matches!(ext.as_str(), "wav" | "mp4" | "m4a") {
        return Err(BAD_AUDIO.into());
    }
    // SAFETY: run all AVFoundation methods on this worker. The asset uses a
    // local, non-mutable URL and forbids resolving references to other files or
    // network resources. Settings dictionaries contain only NSNumber values.
    // The synchronous tracks accessor is confined to this local worker.
    #[allow(deprecated)]
    let (reader, output) = autoreleasepool(|_| unsafe {
        let asset = crate::meeting::local_asset(media).ok_or(BAD_AUDIO)?;
        let tracks = asset.tracksWithMediaType(AVMediaTypeAudio.ok_or(BAD_AUDIO)?);
        if tracks.is_empty() {
            return Err(BAD_AUDIO);
        }
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset).map_err(|_| BAD_AUDIO)?;
        let settings: objc2::rc::Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_slices(
                &[
                    AVFormatIDKey.ok_or(BAD_AUDIO)?,
                    AVSampleRateKey.ok_or(BAD_AUDIO)?,
                    AVNumberOfChannelsKey.ok_or(BAD_AUDIO)?,
                    AVLinearPCMBitDepthKey.ok_or(BAD_AUDIO)?,
                    AVLinearPCMIsFloatKey.ok_or(BAD_AUDIO)?,
                    AVLinearPCMIsBigEndianKey.ok_or(BAD_AUDIO)?,
                    AVLinearPCMIsNonInterleaved.ok_or(BAD_AUDIO)?,
                ],
                &[
                    &NSNumber::new_u32(kAudioFormatLinearPCM),
                    &NSNumber::new_f64(RATE as f64),
                    &NSNumber::new_i32(1),
                    &NSNumber::new_i32(32),
                    &NSNumber::new_bool(true),
                    &NSNumber::new_bool(false),
                    &NSNumber::new_bool(false),
                ],
            );
        let output =
            AVAssetReaderAudioMixOutput::assetReaderAudioMixOutputWithAudioTracks_audioSettings(
                &tracks,
                Some(&settings),
            );
        if !reader.canAddOutput(&output) {
            return Err(BAD_AUDIO);
        }
        reader.addOutput(&output);
        if !reader.startReading() {
            return Err(BAD_AUDIO);
        }
        Ok((reader, output))
    })?;

    struct Cancel<'a>(&'a AVAssetReader);
    impl Drop for Cancel<'_> {
        fn drop(&mut self) {
            // SAFETY: this guard is created only after startReading succeeded.
            unsafe {
                if self.0.status() == AVAssetReaderStatus::Reading {
                    self.0.cancelReading();
                }
            }
        }
    }
    let _cancel = Cancel(&reader);
    let mut windows = Windows::default();
    let mut pcm = Vec::<f32>::new();
    let mut total = 0;
    loop {
        check(stop)?;
        // SAFETY: the output belongs to this reader. Retain and copy audio
        // while the sample buffer is live. Non-contiguous buffers are valid.
        let at = autoreleasepool(|_| unsafe {
            let Some(buffer) = output.copyNextSampleBuffer() else {
                return if reader.status() == AVAssetReaderStatus::Completed {
                    Ok(None)
                } else {
                    Err(BAD_AUDIO)
                };
            };
            let count = usize::try_from(buffer.num_samples()).map_err(|_| BAD_AUDIO)?;
            if count == 0 {
                return Ok(Some(None));
            }
            let pts = buffer.presentation_time_stamp();
            let seconds = pts.seconds();
            if !seconds.is_finite() || pts.epoch != 0 || seconds < -0.1 || count > RATE * 10 {
                return Err(BAD_AUDIO);
            }
            let start = (seconds * RATE as f64).round() as isize;
            let block = buffer.data_buffer().ok_or(BAD_AUDIO)?;
            let bytes = count * size_of::<f32>();
            if block.data_length() != bytes {
                return Err(BAD_AUDIO);
            }
            pcm.resize(count, 0.);
            let dest = NonNull::new(pcm.as_mut_ptr()).ok_or(BAD_AUDIO)?.cast();
            if block.copy_data_bytes(0, bytes, dest) != 0 {
                return Err(BAD_AUDIO);
            }
            Ok(Some(Some(start)))
        })?;
        let Some(at) = at else { break };
        let Some(at) = at else { continue };
        let skip = at.saturating_neg().max(0) as usize;
        if skip < pcm.len() {
            total += pcm.len() - skip;
            if total > MAX_FRAMES {
                return Err(TOO_LONG.into());
            }
            windows.append(at.max(0) as usize, &pcm[skip..], &mut emit)?;
        }
    }
    if total == 0 {
        return Err(BAD_AUDIO.into());
    }
    if !windows.pcm.is_empty() {
        check(stop)?;
        emit(windows.start, &windows.pcm)?;
    }
    check(stop)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
