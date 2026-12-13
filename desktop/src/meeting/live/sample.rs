//! Read only the explicitly enabled SCK audio callbacks. Reject compressed,
//! padded, unrecognized or unbounded buffers rather than guessing a layout.
use super::{Frame, RATE, Sink};
use objc2_core_audio_types::{
    AudioStreamBasicDescription, kAudioFormatFlagIsBigEndian, kAudioFormatFlagIsFloat,
    kAudioFormatFlagIsNonInterleaved, kAudioFormatFlagIsPacked, kAudioFormatFlagIsSignedInteger,
    kAudioFormatLinearPCM,
};
use objc2_core_media::{CMAudioFormatDescriptionGetStreamBasicDescription, CMSampleBuffer};
use std::{ptr::NonNull, sync::atomic::Ordering};

impl Sink {
    pub(in crate::meeting) fn push_screen(&self, buffer: &CMSampleBuffer) {
        if self.preview.0.origin.get().is_none() || self.cancelled.load(Ordering::Acquire) {
            return;
        }
        if let Some(frame) = extract(buffer, &self.epoch) {
            self.send(frame)
        } else {
            self.skipped();
        }
    }
}

fn extract(buffer: &CMSampleBuffer, epoch: &std::sync::OnceLock<f64>) -> Option<Frame> {
    // SAFETY: called from didOutputSampleBuffer only. The descriptor owns its
    // ASBD, and copy_data_bytes copies exactly the checked block length while
    // the CMSampleBuffer is still alive, including non-contiguous blocks.
    unsafe {
        let ts = buffer.presentation_time_stamp();
        let clock = ts.seconds();
        let count = usize::try_from(buffer.num_samples()).ok()?;
        if !clock.is_finite() || ts.epoch != 0 || count == 0 || count > 24_000 {
            return None;
        }
        let desc = buffer.format_description()?;
        let format = CMAudioFormatDescriptionGetStreamBasicDescription(&desc).as_ref()?;
        let data = buffer.data_buffer()?;
        let bytes = data.data_length();
        if bytes == 0 || bytes > count * 8 {
            return None;
        }
        let mut raw = vec![0u8; bytes];
        if data.copy_data_bytes(0, bytes, NonNull::new(raw.as_mut_ptr())?.cast()) != 0 {
            return None;
        }
        let pcm = decode(format, count, &raw)?;
        let base = *epoch.get_or_init(|| clock);
        let offset = clock - base;
        if !(-0.25..=10_800.).contains(&offset) {
            return None;
        }
        let at = (offset * RATE as f64).round() as isize;
        let skip = at.saturating_neg().max(0) as usize;
        if skip >= pcm.len() {
            return None;
        }
        Some(Frame {
            at: at.max(0) as usize,
            pcm: if skip == 0 { pcm } else { pcm[skip..].to_vec() },
        })
    }
}

fn decode(format: &AudioStreamBasicDescription, count: usize, bytes: &[u8]) -> Option<Vec<f32>> {
    let flags = format.mFormatFlags;
    let rate = format.mSampleRate;
    let channels = format.mChannelsPerFrame as usize;
    if format.mFormatID != kAudioFormatLinearPCM
        || !(1..=2).contains(&channels)
        || !(16_000.0..=96_000.0).contains(&rate)
        || rate.fract() != 0.
        || count == 0
        || count > rate as usize / 4
        || flags & kAudioFormatFlagIsBigEndian != 0
        || flags & kAudioFormatFlagIsPacked == 0
    {
        return None;
    }
    let width = match (
        format.mBitsPerChannel,
        flags & kAudioFormatFlagIsFloat != 0,
        flags & kAudioFormatFlagIsSignedInteger != 0,
    ) {
        (32, true, false) => 4,
        (16, false, true) => 2,
        _ => return None,
    };
    let planar = flags & kAudioFormatFlagIsNonInterleaved != 0;
    if format.mBytesPerFrame as usize != if planar { width } else { channels * width }
        || bytes.len() != channels * width * count
    {
        return None;
    }
    let mut mono = Vec::with_capacity(count);
    for n in 0..count {
        let mut total = 0.;
        for ch in 0..channels {
            let offset = if planar {
                ch * count + n
            } else {
                n * channels + ch
            };
            let raw = &bytes[offset * width..(offset + 1) * width];
            let value = if width == 4 {
                f32::from_le_bytes(raw.try_into().ok()?)
            } else {
                i16::from_le_bytes(raw.try_into().ok()?) as f32 / 32768.
            };
            if !value.is_finite() {
                return None;
            }
            total += value.clamp(-1., 1.);
        }
        mono.push(total / channels as f32);
    }
    // Average the covered source samples rather than aliasing every third
    // value. PTS, not the resampler's rounding, sets the next packet's start.
    let n = (count * RATE).div_ceil(rate as usize);
    Some(
        (0..n)
            .map(|i| {
                let window = &mono[i * count / n..(i + 1) * count / n];
                window.iter().sum::<f32>() / window.len() as f32
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_pcm_only_and_stereo_reduction_for_screen_samples() {
        let mut format = AudioStreamBasicDescription {
            mSampleRate: 48_000.,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat
                | kAudioFormatFlagIsPacked
                | kAudioFormatFlagIsNonInterleaved,
            mBytesPerPacket: 4,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4,
            mChannelsPerFrame: 2,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let raw: Vec<_> = [0.25_f32; 6]
            .into_iter()
            .chain([0.75; 6])
            .flat_map(f32::to_le_bytes)
            .collect();
        assert_eq!(decode(&format, 6, &raw).unwrap(), vec![0.5; 2]);
        for bad in [0, 5, 20_000] {
            assert!(decode(&format, bad, &raw).is_none());
        }
        format.mFormatFlags |= kAudioFormatFlagIsBigEndian;
        assert!(decode(&format, 6, &raw).is_none());
        format.mFormatFlags = kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked;
        format.mSampleRate = 44_100.;
        format.mBitsPerChannel = 16;
        assert_eq!(decode(&format, 441, &[0; 1764]).unwrap(), vec![0.; 160]);
        format.mSampleRate = f64::NAN;
        assert!(decode(&format, 441, &[0; 1764]).is_none());
    }
}
