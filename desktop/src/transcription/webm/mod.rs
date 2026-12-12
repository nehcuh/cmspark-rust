//! Legacy Chrome MediaRecorder WebM. AVFoundation cannot read these on all
//! macOS versions. Demux only the supported local stream here; decode Opus,
//! downmix and resample with the system's AudioConverter on the same worker.
use std::{
    ffi::c_void,
    path::Path,
    ptr::{NonNull, null_mut},
    sync::atomic::AtomicBool,
};

use super::{MAX_FRAMES, RATE, Result, TOO_LONG, Windows, check};
use objc2_audio_toolbox::{
    AudioConverterDispose, AudioConverterFillComplexBuffer, AudioConverterNew, AudioConverterRef,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioStreamPacketDescription,
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM, kAudioFormatOpus,
};
use stream::Stream;

mod clock;
mod header;
mod input;
mod packet;
mod stream;

const BAD: &str = "无法完整读取 WebM，请使用含单条 Opus 音轨的完整会议录音";
const EBML: u32 = 0x1a45_dfa3;
const SEGMENT: u32 = 0x1853_8067;
const CLUSTER: u32 = 0x1f43_b675;
const MAX_MS: usize = MAX_FRAMES * 1000 / RATE;

struct Converter(AudioConverterRef);

impl Converter {
    fn new(channels: u32) -> Result<Self> {
        let src = AudioStreamBasicDescription {
            mFormatID: kAudioFormatOpus,
            mFormatFlags: 0,
            mSampleRate: 48_000.,
            mFramesPerPacket: 0,
            mBytesPerPacket: 0,
            mBytesPerFrame: 0,
            mChannelsPerFrame: channels,
            mBitsPerChannel: 0,
            mReserved: 0,
        };
        let dst = AudioStreamBasicDescription {
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
            mSampleRate: RATE as f64,
            mFramesPerPacket: 1,
            mBytesPerPacket: 4,
            mBytesPerFrame: 4,
            mChannelsPerFrame: 1,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let mut cv = null_mut();
        // SAFETY: both format descriptions are initialized and stable for
        // this call. The resulting converter has a single owner on the worker.
        let status = unsafe {
            AudioConverterNew(
                NonNull::from_ref(&src),
                NonNull::from_ref(&dst),
                NonNull::from_mut(&mut cv),
            )
        };
        if status != 0 || cv.is_null() {
            return Err("本机无法初始化 WebM Opus 解码器".into());
        }
        Ok(Self(cv))
    }
}

impl Drop for Converter {
    fn drop(&mut self) {
        // SAFETY: construction succeeded and the final synchronous fill has
        // returned. The caller still owns the input packet until disposal.
        unsafe {
            AudioConverterDispose(self.0);
        }
    }
}

struct Feed<'a> {
    stream: Stream<'a>,
    desc: AudioStreamPacketDescription,
    failure: Option<String>,
}

unsafe extern "C-unwind" fn supply(
    _: AudioConverterRef,
    n: NonNull<u32>,
    list: NonNull<AudioBufferList>,
    desc: *mut *mut AudioStreamPacketDescription,
    opaque: *mut c_void,
) -> i32 {
    // SAFETY: only called synchronously by AudioConverterFillComplexBuffer.
    // opaque points to its live, exclusively borrowed Feed. AudioConverter
    // provides space for one interleaved buffer. The packet and description
    // remain in Feed until the next callback, including across fill calls.
    unsafe {
        let f = &mut *opaque.cast::<Feed<'_>>();
        let requested = n.read();
        n.write(0);
        if f.failure.is_some() || requested == 0 {
            return -50;
        }
        match f.stream.next() {
            Ok(None) => 0,
            Err(e) => {
                f.failure = Some(e);
                -50
            }
            Ok(Some(frames)) => {
                let data = &mut f.stream.packet;
                f.desc.mDataByteSize = data.len() as u32;
                f.desc.mVariableFramesInPacket = frames;
                if !desc.is_null() {
                    desc.write(&mut f.desc);
                }
                list.write(AudioBufferList {
                    mNumberBuffers: 1,
                    mBuffers: [AudioBuffer {
                        mNumberChannels: f.stream.header.channels,
                        mDataByteSize: f.desc.mDataByteSize,
                        mData: data.as_mut_ptr().cast(),
                    }],
                });
                n.write(1);
                0
            }
        }
    }
}

pub(super) fn decode(
    path: &Path,
    stop: &AtomicBool,
    mut emit: impl FnMut(usize, &[f32]) -> Result<()>,
) -> Result<()> {
    let mut feed = Feed {
        stream: Stream::open(path, stop)?,
        desc: AudioStreamPacketDescription {
            mStartOffset: 0,
            mVariableFramesInPacket: 0,
            mDataByteSize: 0,
        },
        failure: None,
    };
    let converter = Converter::new(feed.stream.header.channels)?;
    let mut windows = Windows::default();
    // The system Opus decoder consumes 120 samples at 48 kHz for lookahead.
    // Verify its exact output count at EOF. Never compensate an unexpected
    // count with invented samples. Keep one maximum packet for end trimming.
    const TRIM: usize = 120 / 3;
    const TAIL: usize = RATE * 120 / 1000;
    const CHUNK: usize = 4096;
    let preskip = (feed.stream.header.preskip + 1) / 3;
    let mut skip = preskip.saturating_sub(TRIM);
    let mut tail = Vec::with_capacity(TAIL + CHUNK);
    let mut received = 0;
    let mut written = 0;
    let mut adjusted = Vec::new();
    let mut pcm = [0f32; CHUNK];
    let input = std::ptr::from_mut(&mut feed).cast();
    loop {
        check(stop)?;
        let mut buffers = AudioBufferList {
            mNumberBuffers: 1,
            mBuffers: [AudioBuffer {
                mNumberChannels: 1,
                mDataByteSize: size_of_val(&pcm) as u32,
                mData: pcm.as_mut_ptr().cast(),
            }],
        };
        let mut n = CHUNK as u32;
        // SAFETY: input context lives through converter disposal. Each output
        // packet is one f32, the list spans CHUNK packets for the entire call.
        let status = unsafe {
            AudioConverterFillComplexBuffer(
                converter.0,
                Some(supply),
                input,
                NonNull::from_mut(&mut n),
                NonNull::from_mut(&mut buffers),
                null_mut(),
            )
        };
        check(stop)?;
        if let Some(e) = feed.failure.take() {
            return Err(e);
        }
        if status != 0 || n as usize > CHUNK {
            return Err(BAD.into());
        }
        if n == 0 {
            break;
        }
        let n = n as usize;
        received += n;
        if buffers.mBuffers[0].mDataByteSize as usize != n * 4
            || received > feed.stream.frames / 3
            || pcm[..n].iter().any(|x| !x.is_finite())
        {
            return Err(BAD.into());
        }
        let drop_front = skip.min(n);
        skip -= drop_front;
        tail.extend_from_slice(&pcm[drop_front..n]);
        if tail.len() > TAIL {
            let take = tail.len() - TAIL;
            written += take;
            let (start, samples) = feed.stream.clock.present(
                TRIM.max(preskip) + written,
                preskip,
                &tail[..take],
                &mut adjusted,
            )?;
            windows.append(start, samples, &mut emit)?;
            tail.drain(..take);
        }
    }
    drop(converter);
    feed.stream.finish()?;
    let keep = tail
        .len()
        .checked_sub((feed.stream.discard + 1) / 3)
        .ok_or(BAD)?;
    if skip != 0 || keep + written == 0 || received + TRIM != feed.stream.frames / 3 {
        return Err(BAD.into());
    }
    let (start, samples) = feed.stream.clock.present(
        TRIM.max(preskip) + written + keep,
        preskip,
        &tail[..keep],
        &mut adjusted,
    )?;
    windows.append(start, samples, &mut emit)?;
    if !windows.pcm.is_empty() {
        check(stop)?;
        emit(windows.start, &windows.pcm)?;
    }
    feed.stream.finish()
}

#[cfg(test)]
mod tests;
