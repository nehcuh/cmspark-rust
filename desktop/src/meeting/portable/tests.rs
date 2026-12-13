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
    assert!(!input.failed.load(Ordering::Acquire));
    sender.push(&[0f32], 1);
    assert!(input.failed.load(Ordering::Acquire));
    for (values, channels) in [(vec![f32::NAN], 1), (vec![0.], 2), (vec![0.], 0)] {
        let (input, sender) = pipe(48_000, stop.clone()).unwrap();
        sender.push(&values, channels);
        assert!(input.failed.load(Ordering::Acquire));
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
        move || failure.store(true, Ordering::Release),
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
