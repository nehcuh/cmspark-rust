use super::*;
use crate::transcription::validate_webm;
use std::{fs, os::unix::fs::symlink, sync::atomic::Ordering};
use tempfile::tempdir;

// Small, real mono 20 ms Opus silence packets. Generated in memory, no
// fixture download, external encoder, user recording or audio output.
const SILENCE: &[u8] = &[0xf8, 0xff, 0xfe];

fn element(id: u32, bytes: impl AsRef<[u8]>) -> Vec<u8> {
    let bytes = bytes.as_ref();
    let mut v = id.to_be_bytes()[(id.leading_zeros() / 8) as usize..].to_vec();
    v.extend((0x1000_0000 | u32::try_from(bytes.len()).unwrap()).to_be_bytes());
    v.extend(bytes);
    v
}

fn unknown(id: u32, bytes: Vec<u8>) -> Vec<u8> {
    let mut v = id.to_be_bytes().to_vec();
    v.extend([1, 255, 255, 255, 255, 255, 255, 255]);
    v.extend(bytes);
    v
}

fn audio() -> Vec<u8> {
    let settings = [element(0x9f, [1]), element(0xb5, 48_000f32.to_be_bytes())].concat();
    element(
        0xae,
        [
            element(0xd7, [1]),
            element(0x83, [2]),
            element(0x86, b"A_OPUS"),
            element(0x63a2, b"OpusHead\x01\x018\x01\x80\xbb\0\0\0\0\0"),
            element(0x56aa, 6_500_000u32.to_be_bytes()),
            element(0xe1, settings),
        ]
        .concat(),
    )
}

fn block(ms: i16, packet: &[u8]) -> Vec<u8> {
    let [a, b] = ms.to_be_bytes();
    element(0xa3, [&[0x81, a, b, 0x80][..], packet].concat())
}

fn cluster(ms: u32, n: i16) -> Vec<u8> {
    let mut body = element(0xe7, ms.to_be_bytes());
    for i in 0..n {
        body.extend(block(i * 20, SILENCE));
    }
    unknown(CLUSTER, body)
}

fn movie(tracks: Vec<u8>, media: Vec<u8>, live: bool) -> Vec<u8> {
    let head = element(EBML, element(0x4282, b"webm"));
    let body = [
        element(0x1549_a966, element(0x2ad7b1, 1_000_000u32.to_be_bytes())),
        element(0x1654_ae6b, tracks),
        media,
    ]
    .concat();
    [
        head,
        if live {
            unknown(SEGMENT, body)
        } else {
            element(SEGMENT, body)
        },
    ]
    .concat()
}

#[test]
fn unknown_clusters_preserve_absolute_time_and_pre_skip() {
    let dir = tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("capture.part.webm");
    let stop = AtomicBool::new(false);
    let data = movie(audio(), [cluster(100, 20), cluster(500, 30)].concat(), true);
    fs::write(&path, data).unwrap();
    let mut called = false;
    decode(&path, &stop, |at, pcm| {
        assert!(!called);
        called = true;
        assert_eq!(at, 1600);
        assert_eq!(pcm.len(), RATE - 104);
        assert!(pcm.iter().all(|x| x.abs() < 1e-5));
        Ok(())
    })
    .unwrap();
    assert!(called);
    assert_eq!(
        decode(&path, &stop, |_, _| Err("downstream".into())).unwrap_err(),
        "downstream"
    );
    assert_eq!(
        decode(&path, &stop, |_, _| {
            stop.store(true, Ordering::Release);
            Ok(())
        })
        .unwrap_err(),
        super::super::STOPPED
    );
    assert_eq!(
        validate_webm(&path, &stop).unwrap_err(),
        super::super::STOPPED
    );
}

#[test]
fn chrome_zero_preskip_render_quanta_and_video_tail_are_checked() {
    let dir = tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("legacy.webm");
    let stop = AtomicBool::new(false);
    let mut a = audio();
    let head = a.windows(8).position(|s| s == b"OpusHead").unwrap();
    a[head + 10..head + 12].fill(0);
    let delay = a.windows(2).position(|s| s == [0x56, 0xaa]).unwrap();
    a[delay + 6..delay + 10].fill(0);
    let v = element(
        0xae,
        [
            element(0xd7, [2]),
            element(0x83, [1]),
            element(0x86, b"V_VP8"),
            element(0xe0, element(0xb0, [96])),
        ]
        .concat(),
    );
    let tracks = [a, v].concat();
    let data = |third, video_hi| {
        let mut body = element(0xe7, [0]);
        for ms in [58, 118, third, 235, 298] {
            body.extend(block(ms, &[0xfb, 3, 0xff, 0xfe, 0xff, 0xfe, 0xff, 0xfe]));
        }
        body.extend(element(
            0xa0,
            [
                element(0xa1, [0x82, video_hi, 50, 0, 1]),
                element(0x75a1, element(0xa6, element(0xa5, [1]))),
                element(0xfb, [25]),
            ]
            .concat(),
        ));
        movie(tracks.clone(), unknown(CLUSTER, body), true)
    };
    fs::write(&path, data(175, 0)).unwrap();
    let mut received = 0;
    decode(&path, &stop, |at, pcm| {
        assert_eq!(at, 58 * 16 + 40);
        received += pcm.len();
        Ok(())
    })
    .unwrap();
    assert_eq!(received, 300 * 16 - 40);
    for bad in [data(170, 0), data(175, 4)] {
        fs::write(&path, bad).unwrap();
        assert!(validate_webm(&path, &stop).is_err());
    }
}

#[test]
fn rejects_partial_links_mutation_and_non_webm_paths() {
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("ok.webm");
    let stop = AtomicBool::new(false);
    let check = |p: &Path| validate_webm(p, &stop);
    let data = movie(audio(), cluster(0, 24), false);
    fs::write(&path, &data).unwrap();
    check(&path).unwrap();
    for name in ["source.PARTIAL.webm", "partial.webm", "source.mp4"] {
        let p = root.join(name);
        fs::write(&p, &data).unwrap();
        assert!(check(&p).is_err());
    }
    let link = root.join("link.webm");
    symlink(&path, &link).unwrap();
    assert!(check(&link).is_err());
    let alias = root.join("linked-folder");
    symlink(&root, &alias).unwrap();
    assert!(check(&alias.join("ok.webm")).is_err());
    let hard = root.join("hard.webm");
    fs::hard_link(&path, &hard).unwrap();
    assert!(check(&path).is_err());
    fs::remove_file(hard).unwrap();
    assert!(
        decode(&path, &stop, |_, _| {
            fs::rename(&path, root.join("old.webm")).unwrap();
            fs::write(&path, &data).unwrap();
            Ok(())
        })
        .is_err()
    );
}

#[test]
fn ebml_rejects_truncation_overlap_unsupported_tracks_and_bad_blocks() {
    let dir = tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("bad.webm");
    let stop = AtomicBool::new(false);
    let reject = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        assert!(decode(&path, &stop, |_, _| panic!("unexpected samples")).is_err());
    };
    let closed = movie(audio(), cluster(0, 3), false);
    for n in 0..closed.len() {
        reject(&closed[..n]);
    }
    let mut open = movie(audio(), cluster(0, 20), true);
    open.pop();
    reject(&open);
    let mut wrong = audio();
    let i = wrong.windows(6).position(|s| s == b"A_OPUS").unwrap();
    wrong[i] = b'V';
    for tracks in [Vec::new(), wrong, [audio(), audio()].concat()] {
        reject(&movie(tracks, cluster(0, 1), true));
    }
    for tail in [
        cluster(0, 0),
        cluster(10, 1),
        cluster(1000, 2),
        cluster(MAX_MS as u32 + 1, 1),
        unknown(CLUSTER, vec![0xa3, 0xff]),
        unknown(CLUSTER, vec![0, 0, 0, 0, 0, 0]),
        unknown(CLUSTER, vec![0xa3, 0x40, 0x13, 0]),
        unknown(
            CLUSTER,
            [
                element(0xe7, [20]),
                element(0xa3, [0x81, 0, 0, 0x82, 0xf8, 0xff, 0xfe]),
            ]
            .concat(),
        ),
        unknown(
            CLUSTER,
            [element(0xe7, [20]), block(0, &[0xfb, 0xff])].concat(),
        ),
        unknown(
            CLUSTER,
            [element(0xe7, [20]), block(0, &[0xf8; 8193])].concat(),
        ),
        element(SEGMENT, cluster(20, 1)),
    ] {
        reject(&movie(audio(), [cluster(0, 1), tail].concat(), true));
    }
}

#[test]
fn opus_packet_lengths_and_frame_counts_are_bounded() {
    assert_eq!(packet::frames(SILENCE).unwrap(), 960);
    assert_eq!(packet::frames(&[0xfb, 3, 1, 2, 3]).unwrap(), 2880);
    assert_eq!(packet::frames(&[0xfa, 1, 2, 3]).unwrap(), 1920);
    assert_eq!(packet::frames(&[0xfb, 0xc2, 1, 1, 2, 3, 0]).unwrap(), 1920);
    for p in [
        &[][..],
        &[0xf8],
        &[0xf9, 1],
        &[0xfa, 255],
        &[0xfa, 1, 2],
        &[0xfb, 0, 1],
        &[0xfb, 7, 1, 2, 3, 4, 5, 6, 7],
        &[0xfb, 0x41, 255],
        &[0xfb, 0x41, 4, 0],
        &[0xfb, 0x82, 0, 0],
        &[0xf8; 1277],
    ] {
        assert!(packet::frames(p).is_err());
    }
}

#[test]
fn long_stream_fails_if_late_data_is_broken_and_can_cancel_between_windows() {
    let dir = tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("long.webm");
    let stop = AtomicBool::new(false);
    let mut media = (0..7)
        .flat_map(|i| cluster(i * 20_000, 1000))
        .collect::<Vec<_>>();
    media.extend([0xa3, 0x89, 0x81]);
    fs::write(&path, movie(audio(), media, true)).unwrap();
    let mut windows = 0;
    let result = decode(&path, &stop, |_, _| {
        windows += 1;
        Ok(())
    });
    assert_eq!(windows, 1);
    assert_eq!(result.unwrap_err(), BAD);
    let result = decode(&path, &stop, |_, _| {
        stop.store(true, Ordering::Release);
        Ok(())
    });
    assert_eq!(result.unwrap_err(), super::super::STOPPED);
}

#[test]
#[ignore = "Synthetic local ffmpeg and headless MediaRecorder fixtures only"]
fn synthetic_webm_opus_mono_stereo_with_and_without_video() {
    let root = std::path::PathBuf::from(std::env::var_os("CMSPARK_WEBM_FIXTURES").unwrap());
    let stop = AtomicBool::new(false);
    for (name, start, end) in [
        ("audio", 0, 64_000),
        ("screen", 0, 64_000),
        ("live", 0, 64_000),
        ("stereo60", 0, 96_000),
        ("speech", 0, 124_664),
        ("chrome-audio", 40, 115_200),
        ("chrome-screen", 40, 115_200),
    ] {
        let path = root.join(format!("{name}.webm"));
        let mut total = 0;
        decode(&path, &stop, |at, samples| {
            assert_eq!(at, start + total, "{name}");
            assert!(samples.iter().any(|x| x.abs() > 0.03));
            total += samples.len();
            Ok(())
        })
        .unwrap();
        assert_eq!(total + start, end, "{name}");
    }
}
