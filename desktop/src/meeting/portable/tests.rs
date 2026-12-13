use super::*;
use crate::store::private_test_dir;

// The production CPAL driver is excluded from the test binary. Simulate a
// default stereo input and keep its channel open until the user stops.
pub(super) fn synthetic(stop: Arc<AtomicBool>) -> Result<(Input, Sender), String> {
    let (input, sender) = pipe(48_000, stop)?;
    let samples = vec![0.125f32; 48_000 * 2];
    sender.push(&samples, 2);
    Ok((input, sender))
}

#[test]
fn only_valid_default_formats_enter_the_bounded_queue() {
    let stop = Arc::new(AtomicBool::new(false));
    assert!(pipe(0, stop.clone()).is_err());
    assert!(pipe(192_000, stop.clone()).is_err());
    let (input, sender) = pipe(44_100, stop.clone()).unwrap();
    sender.push(&[32767i16, -32767, 4000, 2000], 2);
    let received = input.rx.try_recv().unwrap();
    assert_eq!(&received.bytes[..received.len], &[0, 0, 184, 11]);
    for _ in 0..DEPTH {
        sender.push(&[0f32], 1);
    }
    assert!(input.failed.get().is_none());
    sender.push(&[0f32], 1);
    assert!(input.failed.get().is_some());
    for (values, channels) in [(vec![f32::NAN], 1), (vec![0.], 2), (vec![0.], 0)] {
        let (input, sender) = pipe(48_000, stop.clone()).unwrap();
        sender.push(&values, channels);
        assert!(input.failed.get().is_some());
        assert!(input.rx.try_recv().is_err());
    }
}

#[test]
fn cancellation_during_start_does_not_publish_and_device_failure_preserves_only_the_prefix() {
    let tmp = private_test_dir();
    let path = tmp
        .path()
        .canonicalize()
        .unwrap()
        .join(format!("{}.wav", uuid::Uuid::new_v4()));
    let stop = Arc::new(AtomicBool::new(false));
    let (input, sender) = pipe(16_000, stop.clone()).unwrap();
    stop.store(true, Ordering::Release);
    assert_eq!(
        save(
            Microphone::open(&path).unwrap(),
            &stop,
            || panic!(),
            None,
            input,
            sender
        )
        .unwrap_err(),
        CANCELLED
    );
    assert!(!path.exists());
    stop.store(false, Ordering::Release);
    let (input, sender) = pipe(16_000, stop.clone()).unwrap();
    sender.push(&[0f32; 1600], 1);
    let failure = sender.failed.clone();
    let err = save(
        Microphone::open(&path).unwrap(),
        &stop,
        move || failure.set(Failure::GAP),
        None,
        input,
        sender,
    )
    .unwrap_err();
    assert!(err.contains(GAP));
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(bytes.len(), 3244);
    assert_eq!(&bytes[..44], &crate::transcription::pcm_header(3200));
    assert!(Microphone::open(&path).is_err());
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[test]
fn backend_failures_never_reveal_device_names_or_publish_an_empty_recording() {
    use cpal::ErrorKind::*;
    let tmp = private_test_dir();
    let stop = Arc::new(AtomicBool::new(false));
    for (kind, message) in [
        (PermissionDenied, PERMISSION),
        (DeviceBusy, BUSY),
        (StreamInvalidated, DISCONNECTED),
        (DeviceNotAvailable, DISCONNECTED),
        (DeviceChanged, DISCONNECTED),
        (HostUnavailable, INPUT),
        (UnsupportedConfig, FORMAT),
        (Xrun, GAP),
    ] {
        let path = tmp
            .path()
            .canonicalize()
            .unwrap()
            .join(format!("{}.wav", uuid::Uuid::new_v4()));
        let (input, tx) = pipe(16_000, stop.clone()).unwrap();
        let error = cpal::Error::with_message(kind, "PRIVATE_DEVICE_PATH");
        tx.failed.set(Failure::classify(&error));
        tx.failed.set(Failure::GAP);
        let result = save(
            Microphone::open(&path).unwrap(),
            &stop,
            || panic!(),
            None,
            input,
            tx,
        );
        assert_eq!(result.unwrap_err(), message);
        assert!(!path.exists());
    }
}

#[cfg(windows)]
#[test]
fn wasapi_access_denied_uses_the_numeric_hresult_not_localized_text() {
    let error = cpal::Error::with_message(
        cpal::ErrorKind::BackendError,
        std::io::Error::from_raw_os_error(-2147024891).to_string(),
    );
    assert_eq!(Failure::classify(&error).message(), PERMISSION);
    let other = cpal::Error::with_message(
        cpal::ErrorKind::BackendError,
        "PRIVATE_DEVICE_PATH -2147024891",
    );
    assert_eq!(Failure::classify(&other).message(), GAP);
}

#[test]
fn revoked_input_checkpoints_only_queued_samples_and_requires_a_new_capture() {
    let tmp = private_test_dir();
    let path = tmp
        .path()
        .canonicalize()
        .unwrap()
        .join(format!("{}.wav", uuid::Uuid::new_v4()));
    let stop = Arc::new(AtomicBool::new(false));
    let (input, sender) = pipe(16_000, stop.clone()).unwrap();
    sender.push(&[0.125f32; 2049], 1);
    let error = save(
        Microphone::open(&path).unwrap(),
        &stop,
        || {
            sender.failed.set(Failure::classify(&cpal::Error::new(
                cpal::ErrorKind::PermissionDenied,
            )));
            sender.push(&[0.5f32; 160], 1);
        },
        None,
        input,
        &sender,
    )
    .unwrap_err();
    assert!(error.starts_with(PERMISSION) && error.contains("已保留"));
    let retained = std::fs::read(&path).unwrap();
    assert_eq!(retained.len(), 44 + 4098);
    assert_eq!(&retained[..44], &crate::transcription::pcm_header(4098));
    let next = path.with_file_name(format!("{}.wav", uuid::Uuid::new_v4()));
    let (input, sender) = synthetic(stop.clone()).unwrap();
    save(
        Microphone::open(&next).unwrap(),
        &stop,
        || stop.store(true, Ordering::Release),
        None,
        input,
        sender,
    )
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), retained);
    assert_eq!(std::fs::metadata(next).unwrap().len(), 96_044);
}
