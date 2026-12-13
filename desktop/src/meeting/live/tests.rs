use super::*;
use std::{thread, time::Duration};

fn packet(at: usize, amplitude: f32) -> Frame {
    Frame {
        at,
        pcm: vec![amplitude; 640],
    }
}

#[test]
fn continuous_talking_has_bounded_windows_and_silence_never_produces_a_caption() {
    let mut m = Mixer::new(false);
    let mut ranges = vec![];
    let mut emit = |at: usize, data: &[f32]| {
        ranges.push((at, data.len()));
        Ok(())
    };
    for n in 0..25 * 40 {
        let value = if n < 25 * 17 { 0.3 } else { 0. };
        assert!(!m.push(packet(n * 640, value), &mut emit).unwrap());
    }
    m.flush(&mut emit).unwrap();
    assert_eq!(
        ranges,
        vec![
            (0, RATE * 8),
            (RATE * 8, RATE * 8),
            (RATE * 16, RATE + RATE * 7 / 10)
        ]
    );
}

#[test]
fn dual_sck_timestamps_mix_once_and_discontinuities_never_join_or_retime_words() {
    let mut m = Mixer::new(true);
    let mut calls = vec![];
    let mut emit = |at: usize, data: &[f32]| {
        calls.push((at, data.to_vec()));
        Ok(())
    };
    for n in 0..25 {
        assert!(!m.push(packet(n * 640, 0.25), &mut emit).unwrap());
        assert!(!m.push(packet(n * 640, 0.5), &mut emit).unwrap());
    }
    assert!(m.push(packet(0, 1.), &mut emit).unwrap());
    assert!(m.push(packet(RATE * 10, -0.5), &mut emit).unwrap());
    for n in 1..25 {
        m.push(packet(RATE * 10 + n * 640, -0.5), &mut emit)
            .unwrap();
    }
    m.flush(&mut emit).unwrap();
    m.flush(&mut emit).unwrap();
    assert_eq!(
        calls,
        vec![(0, vec![0.75; RATE]), (RATE * 10, vec![-0.5; RATE])]
    );
}

fn sink() -> (Sink, Receiver<Queued>) {
    let (tx, rx) = mpsc::sync_channel(4096);
    (
        Sink {
            preview: Preview::default(),
            tx,
            #[cfg(target_os = "macos")]
            epoch: Arc::default(),
            cancelled: Arc::default(),
        },
        rx,
    )
}

#[test]
fn bounded_ingress_fails_visibly_without_waiting_or_reusing_late_audio() {
    let (s, rx) = sink();
    s.send(packet(0, 1.));
    assert!(rx.try_recv().is_err()); // no audio while permission is pending
    s.begin();
    for frame in [
        packet(0, f32::NAN),
        packet(MAX_TOTAL, 1.),
        Frame {
            at: 0,
            pcm: vec![1.; MAX_FRAME + 1],
        },
    ] {
        s.send(frame);
    }
    assert!(rx.try_recv().is_err());
    assert!(s.preview.display().incomplete);
    for n in 0..1000 {
        // Even the smallest nonzero amplitude must consume the full budget.
        s.send(packet(n * 640, f32::MIN_POSITIVE));
    }
    assert_eq!(s.preview.0.pending.load(Ordering::Relaxed), MAX_QUEUED);
    assert_eq!(rx.try_iter().count(), MAX_QUEUED / 640);
    s.cancelled.store(true, Ordering::Release);
    s.send(packet(0, 0.5));
    assert!(rx.try_recv().is_err());
}

#[test]
fn queued_digital_silence_keeps_exact_intervals_and_cannot_bypass_slot_limits() {
    let (s, rx) = sink();
    s.begin();
    for i in 0..1250 {
        s.send(packet(i * 640, 0.));
    }
    s.send(packet(1250 * 640, 0.125));
    assert!(!s.preview.display().incomplete);
    assert_eq!(s.preview.0.pending.load(Ordering::Relaxed), 640);
    for i in 0..=1250 {
        let f = rx.try_recv().unwrap().decode();
        assert_eq!(f.at, i * 640);
        assert_eq!(f.pcm, vec![if i == 1250 { 0.125 } else { 0. }; 640]);
    }
    let (s, _held) = sink();
    s.begin();
    for i in 0..4096 {
        s.send(packet(i * 640, 0.));
    }
    assert!(!s.preview.display().incomplete);
    s.send(packet(4096 * 640, 0.));
    assert!(s.preview.display().incomplete);
}

#[test]
fn silence_and_lost_callbacks_are_distinct_and_recover_only_on_input() {
    let (s, _rx) = sink();
    s.begin();
    let v = &s.preview;
    v.0.last_packet.store(5900, Ordering::Relaxed);
    assert!(v.display_at(6000).status.contains("安静"));
    assert!(v.display_at(8200).status.contains("暂停"));
    v.0.last_packet.store(8300, Ordering::Relaxed);
    assert!(v.display_at(8400).status.contains("安静"));
    v.0.last_voice.store(8300, Ordering::Relaxed);
    assert!(v.display_at(8400).status.contains("聆听"));
    v.add(0, "one\ntwo\nthree\nfour");
    assert_eq!(v.display().lines, ["two", "three", "four"]);
    v.fail("坏权重".into());
    assert!(v.display_at(100_000).status.contains("坏权重"));
    assert!(Preview::default().display().lines.is_empty());
}

#[test]
fn silent_input_never_opens_a_model_and_invalid_model_never_produces_words() {
    let temp = tempfile::tempdir().unwrap();
    let (live, preview) = Live::new(temp.path().join("untrusted"));
    let (mut s, rx) = sink();
    s.preview = preview.clone();
    s.begin();
    for n in 0..250 {
        s.send(packet(n * 640, 0.));
    }
    drop(s);
    assert!(run(live, rx, false, &AtomicBool::new(false)).is_ok());
    assert!(preview.display().lines.is_empty());

    let (live, preview) = Live::new(temp.path().join("untrusted"));
    let session = Session::start(live, false).unwrap();
    session.sink.begin();
    for n in 0..250 {
        session.sink.send(packet(n * 640, 0.25));
    }
    let start = Instant::now();
    while !session.sink.cancelled.load(Ordering::Acquire) {
        assert!(start.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(10));
    }
    assert!(preview.display().status.contains("不可用"));
    assert!(preview.display().lines.is_empty());
    drop(session);
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[test]
#[ignore = "requires explicitly specified synthetic speech and a catalogued local model"]
fn synthetic_microphone_to_live_whisper_without_device_or_tcc() {
    let model =
        PathBuf::from(std::env::var_os("CMSPARK_TEST_WHISPER_GGML").expect("verified model"));
    let wav =
        PathBuf::from(std::env::var_os("CMSPARK_SYNTHETIC_WAV").expect("synthetic speech fixture"));
    let (live, preview) = Live::new(model);
    let session = Session::start(live, false).unwrap();
    let sink = &session.sink;
    let mut count = 0;
    sink.begin();
    crate::transcription::decode(&wav, &AtomicBool::new(false), |at, pcm| {
        assert_eq!(at, count);
        for chunk in pcm.chunks(640) {
            let bytes: Vec<_> = chunk
                .iter()
                .flat_map(|v| ((v * 32767.) as i16).to_le_bytes())
                .collect();
            sink.push_mic(count, &bytes);
            count += chunk.len();
        }
        Ok(())
    })
    .unwrap();
    for _ in 0..30 {
        sink.push_mic(count, &[0; 1280]);
        count += 640;
    }
    let started = Instant::now();
    loop {
        let display = preview.display();
        assert!(!display.incomplete);
        assert!(!display.status.contains("不可用"), "{}", display.status);
        if let Some(line) = display.lines.first() {
            assert!(line.starts_with("[00:00:") && line.contains("] "));
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(80), "no transcript");
        thread::sleep(Duration::from_millis(60));
    }
    drop(session);
    assert!(!preview.display().lines.is_empty());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires explicitly specified synthetic video with an audio track"]
fn screen_receives_real_48khz_core_media_buffers_without_opening_shared_content() {
    use objc2::{rc::Retained, runtime::AnyObject};
    use objc2_av_foundation::{
        AVAssetReader, AVAssetReaderAudioMixOutput, AVAssetReaderStatus, AVMediaTypeAudio,
    };
    use objc2_avf_audio::{
        AVFormatIDKey, AVLinearPCMBitDepthKey, AVLinearPCMIsFloatKey, AVNumberOfChannelsKey,
        AVSampleRateKey,
    };
    use objc2_core_audio_types::kAudioFormatLinearPCM;
    use objc2_foundation::{NSDictionary, NSNumber, NSString};

    let source =
        PathBuf::from(std::env::var_os("CMSPARK_SYNTHETIC_SINGLE_MP4").expect("synthetic movie"));
    let (s, rx) = sink();
    s.begin();
    // SAFETY: only read the named synthetic fixture using the same local
    // reference restrictions as the recording verifier. No SCStream is opened.
    let frames = unsafe {
        let asset = crate::meeting::local_asset(&source).unwrap();
        #[allow(deprecated)]
        let tracks = asset.tracksWithMediaType(AVMediaTypeAudio.unwrap());
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset).unwrap();
        let settings: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
            &[
                AVFormatIDKey.unwrap(),
                AVSampleRateKey.unwrap(),
                AVNumberOfChannelsKey.unwrap(),
                AVLinearPCMBitDepthKey.unwrap(),
                AVLinearPCMIsFloatKey.unwrap(),
            ],
            &[
                &NSNumber::new_u32(kAudioFormatLinearPCM),
                &NSNumber::new_f64(48_000.),
                &NSNumber::new_i32(1),
                &NSNumber::new_i32(32),
                &NSNumber::new_bool(true),
            ],
        );
        let output =
            AVAssetReaderAudioMixOutput::assetReaderAudioMixOutputWithAudioTracks_audioSettings(
                &tracks,
                Some(&settings),
            );
        assert!(reader.canAddOutput(&output));
        reader.addOutput(&output);
        assert!(reader.startReading());
        let mut frames = 0;
        while let Some(buf) = output.copyNextSampleBuffer() {
            s.push_screen(&buf);
            frames += buf.num_samples() as usize;
        }
        assert_eq!(reader.status(), AVAssetReaderStatus::Completed);
        frames
    };
    let chunks: Vec<_> = rx.try_iter().map(Queued::decode).collect();
    assert!(!s.preview.display().incomplete);
    assert!(chunks.iter().any(|c| mixer::audible(&c.pcm)));
    let end = chunks.last().map(|c| c.at + c.pcm.len()).unwrap();
    assert!(end.abs_diff(frames / 3) <= 2);
}
