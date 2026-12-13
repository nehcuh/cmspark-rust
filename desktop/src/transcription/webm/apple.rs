//! System Opus decoding for macOS. Feed one demuxed packet at a time.
use super::*;
use objc2_audio_toolbox::{
    AudioConverterDispose, AudioConverterFillComplexBuffer, AudioConverterNew, AudioConverterRef,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioStreamPacketDescription,
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM, kAudioFormatOpus,
};
use std::{
    ffi::c_void,
    ptr::{NonNull, null_mut},
};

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
    stream: Stream<'_>,
    stop: &AtomicBool,
    mut emit: impl FnMut(usize, &[f32]) -> Result<()>,
) -> Result<()> {
    let mut output = Output::new(&stream, PRIMING);
    let mut feed = Feed {
        stream,
        desc: AudioStreamPacketDescription {
            mStartOffset: 0,
            mVariableFramesInPacket: 0,
            mDataByteSize: 0,
        },
        failure: None,
    };
    let converter = Converter::new(feed.stream.header.channels)?;
    const CHUNK: usize = 4096;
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
        if buffers.mBuffers[0].mDataByteSize as usize != n * 4 {
            return Err(BAD.into());
        }
        output.push(&mut feed.stream, &pcm[..n], &mut emit)?;
    }
    drop(converter);
    output.finish(&mut feed.stream, stop, emit)
}
