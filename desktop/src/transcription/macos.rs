use super::*;
#[path = "mp3.rs"]
mod mp3;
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
use std::ptr::NonNull;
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
    if !matches!(ext.as_str(), "wav" | "mp4" | "m4a" | "mp3") {
        return Err(BAD_AUDIO.into());
    }
    let mp3 = if ext == "mp3" {
        Some(mp3::Stream::inspect(media, stop)?)
    } else {
        None
    };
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
    if let Some(stream) = mp3 {
        stream.decoded(media, total)?;
    }
    if !windows.pcm.is_empty() {
        check(stop)?;
        emit(windows.start, &windows.pcm)?;
    }
    check(stop)
}
