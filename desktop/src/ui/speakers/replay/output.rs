//! macOS output only. The Core Audio callback returns buffer identities to
//! the worker. File reads, allocation and transport controls stay off the
//! dispatch queue. The output session never opens an input device.
use super::*;
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2_audio_toolbox::{
    AudioQueueAllocateBuffer, AudioQueueBufferRef, AudioQueueDispose, AudioQueueEnqueueBuffer,
    AudioQueueGetProperty, AudioQueueNewOutputWithDispatchQueue, AudioQueuePause, AudioQueueRef,
    AudioQueueStart, AudioQueueStop, kAudioQueueProperty_IsRunning,
};
use objc2_core_audio_types::{
    AudioStreamBasicDescription, kAudioFormatFlagIsPacked, kAudioFormatFlagIsSignedInteger,
    kAudioFormatLinearPCM,
};
use std::{
    ptr::{NonNull, null, null_mut},
    sync::mpsc::{Receiver, RecvTimeoutError, sync_channel},
};

pub(super) struct Device {
    queue: AudioQueueRef,
    callbacks: DispatchRetained<DispatchQueue>,
    rx: Receiver<usize>,
    free: Vec<AudioQueueBufferRef>,
    pending: Vec<(AudioQueueBufferRef, usize)>,
}

fn success(status: i32) -> Result<()> {
    if status != 0 {
        return Err(FAILED.into());
    }
    Ok(())
}

impl Output for Device {
    fn open() -> Result<Self> {
        let mut format = AudioStreamBasicDescription {
            mSampleRate: RATE as f64,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsPacked | kAudioFormatFlagIsSignedInteger,
            mBytesPerPacket: 2,
            mFramesPerPacket: 1,
            mBytesPerFrame: 2,
            mChannelsPerFrame: 1,
            mBitsPerChannel: 16,
            mReserved: 0,
        };
        let mut queue = null_mut();
        let (tx, rx) = sync_channel(BUFFERS);
        let callbacks = DispatchQueue::new("io.cmspark.native.replay", None);
        let block = RcBlock::new(move |_: AudioQueueRef, buffer: AudioQueueBufferRef| {
            // The worker only compares this address with its own pointers.
            // At most BUFFERS can be outstanding before it dequeues one.
            let _ = tx.try_send(buffer.addr());
        });
        // SAFETY: the queue retains the block, whose only captured state is
        // an owned sender. The format is copied synchronously.
        success(unsafe {
            AudioQueueNewOutputWithDispatchQueue(
                NonNull::from_mut(&mut queue),
                NonNull::from_mut(&mut format),
                0,
                &callbacks,
                RcBlock::as_ptr(&block),
            )
        })?;
        if queue.is_null() {
            return Err(FAILED.into());
        }
        let mut device = Self {
            queue,
            callbacks,
            rx,
            free: Vec::with_capacity(BUFFERS),
            pending: Vec::with_capacity(BUFFERS),
        };
        for _ in 0..BUFFERS {
            let mut buffer = null_mut();
            // SAFETY: this queue owns the allocated buffers until disposal.
            success(unsafe {
                AudioQueueAllocateBuffer(queue, (BLOCK * 2) as u32, NonNull::from_mut(&mut buffer))
            })?;
            if buffer.is_null() {
                return Err(FAILED.into());
            }
            device.free.push(buffer);
        }
        Ok(device)
    }

    fn enqueue(&mut self, pcm: &[u8]) -> Result<()> {
        let buffer = self.free.pop().ok_or(FAILED)?;
        // SAFETY: only newly allocated or callback-returned buffers are
        // writable. The source and the Core Audio-owned buffer do not overlap.
        unsafe {
            if pcm.len() > (*buffer).mAudioDataBytesCapacity as usize {
                return Err(FAILED.into());
            }
            (*buffer)
                .mAudioData
                .cast::<u8>()
                .as_ptr()
                .copy_from_nonoverlapping(pcm.as_ptr(), pcm.len());
            (*buffer).mAudioDataByteSize = pcm.len() as u32;
            success(AudioQueueEnqueueBuffer(self.queue, buffer, 0, null()))?;
        }
        self.pending.push((buffer, pcm.len() / 2));
        Ok(())
    }

    fn start(&mut self) -> Result<()> {
        // SAFETY: this thread owns the queue throughout playback.
        success(unsafe { AudioQueueStart(self.queue, null()) })
    }
    fn pause(&mut self) -> Result<()> {
        // SAFETY: same ownership as start.
        success(unsafe { AudioQueuePause(self.queue) })
    }
    fn consumed(&mut self) -> Result<Option<usize>> {
        match self.rx.recv_timeout(POLL) {
            Ok(address) => {
                let index = self
                    .pending
                    .iter()
                    .position(|(p, _)| p.addr() == address)
                    .ok_or(FAILED)?;
                let (buffer, frames) = self.pending.swap_remove(index);
                self.free.push(buffer);
                Ok(Some(frames))
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(FAILED.into()),
        }
    }
    fn finish(&mut self, stop: &AtomicBool) -> Result<()> {
        // A released queue buffer may still be playing on the output device.
        // SAFETY: a non-immediate stop drains the final device buffers.
        success(unsafe { AudioQueueStop(self.queue, false) })?;
        let start = Instant::now();
        while !stop.load(Ordering::Acquire) {
            let mut running = 0u32;
            let mut bytes = size_of_val(&running) as u32;
            // SAFETY: IsRunning is a UInt32 property. Both out pointers
            // address initialized, live storage for the synchronous call.
            success(unsafe {
                AudioQueueGetProperty(
                    self.queue,
                    kAudioQueueProperty_IsRunning,
                    NonNull::from_mut(&mut running).cast(),
                    NonNull::from_mut(&mut bytes),
                )
            })?;
            if running == 0 {
                break;
            }
            if start.elapsed() > STALL {
                return Err(FAILED.into());
            }
            std::thread::sleep(POLL);
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: cancel before a seek or exit, fence the serial callbacks,
        // then dispose the buffers. No callback ever borrows Device.
        unsafe { AudioQueueStop(self.queue, true) };
        self.callbacks.exec_sync(|| {});
        unsafe { AudioQueueDispose(self.queue, true) };
    }
}
