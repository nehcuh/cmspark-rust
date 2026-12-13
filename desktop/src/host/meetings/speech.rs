//! macOS Speech is an independent, explicitly armed decoder. This module
//! never opens a microphone or authorizes cloud fallback. The extension
//! supplies exactly the same bounded PCM windows as for Whisper.
use super::{Api, Value, capture::RATE, json};
use block2::RcBlock;
use objc2::{AnyThread, rc::Retained};
use objc2_avf_audio::{AVAudioFormat, AVAudioPCMBuffer};
use objc2_foundation::{NSBundle, NSError, ns_string};
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognizer,
    SFSpeechRecognizerAuthorizationStatus as Authorization,
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub(super) const ID: &str = "macos-on-device";
pub(super) const UNAVAILABLE: &str = "system_unavailable";
pub(super) const DENIED: &str = "speech_not_authorized";

pub(super) fn status(armed: bool) -> Value {
    // Expose availability of *this lease* only. A status query must not
    // prompt for a system permission or disclose it to a different peer.
    json!({"type":"voice.system.state","v":1,"platform":"other",
        "helper":{"ok":false,"reason":"not_win32"},
        "systemSpeech":{"available":armed,"reason":if armed{"on_device"}else{"desktop_grant_required"}},
        "meetingOnDevice":armed})
}

fn supported(authorized: bool, local: bool, available: bool) -> Api<()> {
    if !authorized {
        Err(DENIED)
    } else if !local || !available {
        Err(UNAVAILABLE)
    } else {
        Ok(())
    }
}

pub(super) struct Speech(Retained<SFSpeechRecognizer>);

impl Speech {
    // Called only by the worker created from the dedicated desktop button.
    pub fn open(stop: &AtomicBool) -> Api<Self> {
        if stop.load(Ordering::Acquire)
            || NSBundle::mainBundle()
                .objectForInfoDictionaryKey(ns_string!("NSSpeechRecognitionUsageDescription"))
                .is_none()
        {
            return Err(DENIED);
        }
        // SAFETY: class methods receive no object arguments. The system
        // copies the block; an answer after cancellation only sees a sender.
        if unsafe { SFSpeechRecognizer::authorizationStatus() } == Authorization::NotDetermined {
            let (tx, rx) = mpsc::channel();
            let callback = RcBlock::new(move |state: Authorization| {
                let _ = tx.send(state == Authorization::Authorized);
            });
            unsafe { SFSpeechRecognizer::requestAuthorization(&callback) };
            let began = Instant::now();
            while !stop.load(Ordering::Acquire) && began.elapsed() < Duration::from_secs(55) {
                match rx.recv_timeout(Duration::from_millis(80)) {
                    Ok(true) => break,
                    Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => return Err(DENIED),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        }
        if stop.load(Ordering::Acquire)
            || unsafe { SFSpeechRecognizer::authorizationStatus() } != Authorization::Authorized
        {
            return Err(DENIED);
        }
        // SAFETY: init consumes a fresh allocation using the system's current
        // speech locale. An unsupported locale is a hard error.
        let decoder = Self(
            unsafe { SFSpeechRecognizer::init(SFSpeechRecognizer::alloc()) }.ok_or(UNAVAILABLE)?,
        );
        decoder.ready()?;
        Ok(decoder)
    }
    fn ready(&self) -> Api<()> {
        // SAFETY: read-only properties on our initialized recognizer.
        unsafe {
            supported(
                SFSpeechRecognizer::authorizationStatus() == Authorization::Authorized,
                self.0.supportsOnDeviceRecognition(),
                self.0.isAvailable(),
            )
        }
    }
    pub fn recognize(&self, start: usize, samples: &[f32], stop: &AtomicBool) -> Api<String> {
        self.ready()?;
        if samples.is_empty()
            || samples.len() > super::SEGMENT
            || samples.iter().any(|n| !n.is_finite())
            || stop.load(Ordering::Acquire)
        {
            return Err(UNAVAILABLE);
        }
        let (tx, rx) = mpsc::channel();
        let callback = RcBlock::new(
            move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
                // SAFETY: framework-owned callback values are used only during
                // the invocation. Never forward platform errors or partial text.
                if !error.is_null() {
                    let _ = tx.send(None);
                } else if let Some(result) = unsafe { result.as_ref() }
                    && unsafe { result.isFinal() }
                {
                    let text = unsafe { result.bestTranscription().formattedString() }.to_string();
                    let _ = tx.send(Some(text));
                }
            },
        );
        // SAFETY: the format is standard planar Float32, single channel.
        // Copy exactly capacity valid samples, then seal the only input.
        let task = unsafe {
            let format = AVAudioFormat::initStandardFormatWithSampleRate_channels(
                AVAudioFormat::alloc(),
                RATE as f64,
                1,
            )
            .ok_or(UNAVAILABLE)?;
            let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                AVAudioPCMBuffer::alloc(),
                &format,
                samples.len() as u32,
            )
            .ok_or(UNAVAILABLE)?;
            buffer.setFrameLength(samples.len() as u32);
            let target = buffer.floatChannelData().as_ref().ok_or(UNAVAILABLE)?;
            std::ptr::copy_nonoverlapping(samples.as_ptr(), target.as_ptr(), samples.len());
            let request = SFSpeechAudioBufferRecognitionRequest::new();
            request.setRequiresOnDeviceRecognition(true);
            request.setShouldReportPartialResults(false);
            if !request.requiresOnDeviceRecognition() || stop.load(Ordering::Acquire) {
                return Err(UNAVAILABLE);
            }
            self.ready()?;
            let task = self
                .0
                .recognitionTaskWithRequest_resultHandler(&request, &callback);
            request.appendAudioPCMBuffer(&buffer);
            request.endAudio();
            task
        };
        let begin = Instant::now();
        while !stop.load(Ordering::Acquire) && begin.elapsed() < Duration::from_secs(25) {
            match rx.recv_timeout(Duration::from_millis(60)) {
                Ok(Some(raw)) if !stop.load(Ordering::Acquire) => {
                    self.ready()?;
                    let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
                    if text.is_empty() || text.len() > 24 * 1024 {
                        return Err("infer_failed");
                    }
                    let stamp = |samples: usize| {
                        let ms = samples * 1000 / RATE;
                        format!(
                            "{:02}:{:02}:{:02}.{:03}",
                            ms / 3_600_000,
                            ms / 60_000 % 60,
                            ms / 1_000 % 60,
                            ms % 1000
                        )
                    };
                    return Ok(format!(
                        "[{}–{}] {text}\n",
                        stamp(start),
                        stamp(start + samples.len())
                    ));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                _ => break,
            }
        }
        // SAFETY: the task was retained across the whole recognition attempt.
        unsafe { task.cancel() };
        Err("infer_failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_recognition_without_authorization_availability_and_on_device_support() {
        for granted in [false, true] {
            for local in [false, true] {
                for ready in [false, true] {
                    assert_eq!(
                        supported(granted, local, ready).is_ok(),
                        granted && local && ready
                    );
                }
            }
        }
        assert_eq!(status(false)["systemSpeech"]["available"], false);
        assert_eq!(status(true)["meetingOnDevice"], true);
        assert!(matches!(Speech::open(&AtomicBool::new(true)), Err(DENIED)));
    }
}
