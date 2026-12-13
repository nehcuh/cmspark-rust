use super::*;
use crate::store::private_test_dir;
use crate::transcription::validate_webm;
use std::{
    fs,
    io::{self, Write},
    sync::atomic::Ordering,
};

fn write(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)?
    };
    #[cfg(windows)]
    let mut file = {
        if path.exists() {
            fs::remove_file(path)?;
        }
        crate::store::migrate::create_private(path).map_err(io::Error::other)?
    };
    file.write_all(bytes.as_ref())
}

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
    with_info(
        tracks,
        media,
        live,
        element(0x2ad7b1, 1_000_000u32.to_be_bytes()),
    )
}

fn with_info(tracks: Vec<u8>, media: Vec<u8>, live: bool, info: Vec<u8>) -> Vec<u8> {
    let head = element(EBML, element(0x4282, b"webm"));
    let body = [
        element(0x1549_a966, info),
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
fn sealed_webm_requires_every_byte_and_survives_an_interrupted_verification() {
    use crate::store::{
        Store,
        jobs::extension::media::{Recording, seal::Check},
    };
    let bytes = movie(audio(), cluster(0, 30), true);
    for recover in [false, true] {
        let dir = private_test_dir();
        let db = Store::open(dir.path()).unwrap();
        let mut archive = Recording::new(&db.meeting_dir().unwrap()).unwrap();
        for block in bytes.chunks(64) {
            archive.append(archive.bytes(), block).unwrap();
            archive.journal(&db, false).unwrap();
        }
        let row = db.jobs(true, 1).unwrap().remove(0);
        assert!(row.archive_only() && Check::load(&db, row.id).is_err());
        let checkpoint = archive.checkpoint(&db).unwrap();
        let verify = |check: Check, db: &Store| {
            let ready = check.verify(&AtomicBool::new(false)).unwrap();
            assert!(db.job(row.id).unwrap().archive_only());
            ready.publish(db).unwrap();
            assert!(db.job(row.id).unwrap().can_transcribe());
            assert!(Check::load(db, row.id).is_err());
            assert_eq!(db.jobs(true, 2).unwrap().len(), 1);
        };
        if recover {
            assert!(checkpoint.verify(&AtomicBool::new(true)).is_err());
            drop(archive);
            drop(db);
            let db = Store::open(dir.path()).unwrap();
            verify(Check::load(&db, row.id).unwrap(), &db);
        } else {
            // A live extension holds a write-denying handle on Windows.
            verify(checkpoint, &db);
            assert_eq!(archive.read(0, bytes.len()).unwrap(), bytes);
        }
    }
}

#[test]
fn unknown_clusters_preserve_absolute_time_and_pre_skip() {
    let dir = private_test_dir();
    let path = dir.path().canonicalize().unwrap().join("capture.part.webm");
    let stop = AtomicBool::new(false);
    let data = movie(audio(), [cluster(100, 20), cluster(500, 30)].concat(), true);
    write(&path, data).unwrap();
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
    let dir = private_test_dir();
    let path = dir.path().canonicalize().unwrap().join("legacy.webm");
    let stop = AtomicBool::new(false);
    let tracks = [chrome_audio(), video(b"V_VP8", None)].concat();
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
    write(&path, data(175, 0)).unwrap();
    let mut received = 0;
    decode(&path, &stop, |at, pcm| {
        assert_eq!(at, 58 * 16 + 40);
        received += pcm.len();
        Ok(())
    })
    .unwrap();
    assert_eq!(received, 300 * 16 - 40);
    for bad in [data(170, 0), data(175, 4)] {
        write(&path, bad).unwrap();
        assert!(validate_webm(&path, &stop).is_err());
    }
}

fn chrome_audio() -> Vec<u8> {
    let mut a = audio();
    let head = a.windows(8).position(|s| s == b"OpusHead").unwrap();
    a[head + 10..head + 12].fill(0);
    let delay = a.windows(2).position(|s| s == [0x56, 0xaa]).unwrap();
    a[delay + 6..delay + 10].fill(0);
    a
}

fn video(codec: &[u8], default_ns: Option<u64>) -> Vec<u8> {
    element(
        0xae,
        [
            element(0xd7, [2]),
            element(0x83, [1]),
            element(0x86, codec),
            element(0xe0, element(0xb0, [96])),
            default_ns
                .map(|ns| element(0x23e383, ns.to_be_bytes()))
                .unwrap_or_default(),
        ]
        .concat(),
    )
}

#[test]
fn rejects_partial_links_mutation_and_non_webm_paths() {
    let dir = private_test_dir();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("ok.part.webm");
    let stop = AtomicBool::new(false);
    let check = |p: &Path| validate_webm(p, &stop);
    let data = movie(audio(), cluster(0, 24), false);
    write(&path, &data).unwrap();
    check(&path).unwrap();
    for name in ["source.PARTIAL.webm", "partial.webm", "source.mp4"] {
        let p = root.join(name);
        write(&p, &data).unwrap();
        assert!(check(&p).is_err());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = root.join("link.webm");
        symlink(&path, &link).unwrap();
        assert!(check(&link).is_err());
        let alias = root.join("linked-folder");
        symlink(&root, &alias).unwrap();
        assert!(check(&alias.join("ok.part.webm")).is_err());
    }
    let hard = root.join("hard.webm");
    fs::hard_link(&path, &hard).unwrap();
    assert!(check(&path).is_err());
    fs::remove_file(hard).unwrap();
    assert!(
        decode(&path, &stop, |_, _| {
            fs::rename(&path, root.join("old.webm")).unwrap();
            write(&path, &data).unwrap();
            Ok(())
        })
        .is_err()
    );
}

#[test]
fn ebml_rejects_truncation_overlap_unsupported_tracks_and_bad_blocks() {
    let dir = private_test_dir();
    let path = dir.path().canonicalize().unwrap().join("bad.webm");
    let stop = AtomicBool::new(false);
    let reject = |bytes: &[u8]| {
        write(&path, bytes).unwrap();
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
    let dir = private_test_dir();
    let path = dir.path().canonicalize().unwrap().join("long.webm");
    let stop = AtomicBool::new(false);
    let mut media = (0..7)
        .flat_map(|i| cluster(i * 20_000, 1000))
        .collect::<Vec<_>>();
    media.extend([0xa3, 0x89, 0x81]);
    write(&path, movie(audio(), media, true)).unwrap();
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
        ("chrome-legacy", 58 * 16 + 40, 12_238 * 16),
        ("chrome-vp9", 58 * 16 + 40, 12_238 * 16),
    ] {
        let dir = private_test_dir();
        let path = dir.path().canonicalize().unwrap().join("fixture.part.webm");
        let bytes = fs::read(root.join(format!("{name}.webm"))).unwrap();
        write(&path, bytes).unwrap();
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

#[test]
fn zero_length_numeric_elements_respect_defaults_and_signed_bounds() {
    let dir = private_test_dir();
    let path = dir.path().canonicalize().unwrap().join("empty.webm");
    let stop = AtomicBool::new(false);
    let check = |track: &[u8], scale: &[u8], channels: &[u8], padding: &[u8]| {
        let audio = element(
            0xae,
            [
                element(0xd7, track),
                element(0x83, [2]),
                element(0x86, b"A_OPUS"),
                element(0x63a2, b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\0\0"),
                element(0x56aa, []),
                element(
                    0xe1,
                    [
                        element(0x9f, channels),
                        element(0xb5, 48_000f32.to_be_bytes()),
                    ]
                    .concat(),
                ),
            ]
            .concat(),
        );
        let group = element(
            0xa0,
            [
                element(0xa1, [0x81, 0, 0, 0, 0xf8, 0xff, 0xfe]),
                element(0x75a2, padding),
            ]
            .concat(),
        );
        let media = unknown(CLUSTER, [element(0xe7, []), group].concat());
        write(
            &path,
            with_info(audio, media, true, element(0x2ad7b1, scale)),
        )
        .unwrap();
        validate_webm(&path, &stop)
    };
    check(&[1], &[], &[], &[]).unwrap();
    assert!(check(&[], &[], &[], &[]).is_err());
    assert!(check(&[1], &[0], &[], &[]).is_err());
    assert!(check(&[1], &[], &[0], &[]).is_err());
    assert!(check(&[1], &[], &[], &[0xff]).is_err());
    assert!(check(&[1], &[], &[], &[0; 9]).is_err());
}

#[test]
fn video_extent_and_declared_duration_cannot_hide_truncated_audio() {
    let dir = private_test_dir();
    let path = dir.path().canonicalize().unwrap().join("video.webm");
    let stop = AtomicBool::new(false);
    let check =
        |codec: &[u8], default_ns: Option<u64>, block_ms: Option<u64>, duration: Option<f64>| {
            let tracks = [audio(), video(codec, default_ns)].concat();
            let mut body = element(0xe7, []);
            for i in 0..5 {
                body.extend(block(i * 20, SILENCE));
            }
            body.extend(element(0xa3, [0x82, 0, 0, 0, 1]));
            if let Some(ms) = block_ms {
                body.extend(element(
                    0xa0,
                    [
                        element(0xa1, [0x82, 0, 90, 0, 1]),
                        element(0x9b, ms.to_be_bytes()),
                    ]
                    .concat(),
                ));
            } else {
                body.extend(element(0xa3, [0x82, 0, 90, 0, 1]));
            }
            let info = duration
                .map(|ms| element(0x4489, ms.to_be_bytes()))
                .unwrap_or_default();
            write(&path, with_info(tracks, unknown(CLUSTER, body), true, info)).unwrap();
            validate_webm(&path, &stop)
        };
    check(b"V_VP9", None, Some(15), Some(105.)).unwrap();
    assert!(check(b"V_VP9", None, Some(15), Some(94.)).is_err());
    check(b"V_VP8", Some(15_000_000), None, Some(105.)).unwrap();
    for ms in [45., 140., 500.] {
        assert!(check(b"V_VP8", None, None, Some(ms)).is_err());
    }
    for ms in [40, u64::MAX] {
        assert!(check(b"V_VP8", None, Some(ms), None).is_err());
    }
    assert!(check(b"V_VP8", Some(50_000_000), None, None).is_err());
    assert!(check(b"V_AV1", None, None, None).is_err());
}

fn decode_drift(packets: i32, sign: i32) -> usize {
    let dir = private_test_dir();
    let path = dir.path().canonicalize().unwrap().join("drift.webm");
    let stop = AtomicBool::new(false);
    // +/- 500 ppm plus render-quantum jitter. Each 20 s cluster continues
    // on the same clock, including through model window cuts.
    let mut media = Vec::new();
    for base in (0..packets).step_by(1000) {
        let mut body = element(0xe7, (base * 20).to_be_bytes());
        for i in base..(base + 1000).min(packets) {
            let jitter = [0, -3, -3, 0][(i % 4) as usize];
            let relative = (i - base) * 20 + sign * (i / 100) + jitter;
            body.extend(block(i16::try_from(relative).unwrap(), SILENCE));
        }
        media.extend(unknown(CLUSTER, body));
    }
    write(&path, movie(chrome_audio(), media, true)).unwrap();
    let mut end = 40;
    let mut windows = 0;
    decode(&path, &stop, |at, samples| {
        assert_eq!(at, end);
        assert!(samples.iter().all(|x| x.abs() < 1e-5));
        end += samples.len();
        windows += 1;
        Ok(())
    })
    .unwrap();
    let expected = ((packets * 20 + sign * ((packets - 1) / 100)) * 16) as usize;
    assert!(end.abs_diff(expected) <= 5 * 16, "{end} != {expected}");
    eprintln!("{packets} packets, {windows} windows, {end} frames, expected {expected}");
    windows
}

#[test]
#[ignore = "Decodes a full three-hour synthetic recording with the platform decoder"]
fn three_hour_opus_clock_is_bounded_by_real_pts() {
    assert!(decode_drift(540_000, -1) >= 90);
}

#[test]
fn sustained_drift_and_twenty_ms_jitter_retime_contiguous_windows() {
    assert_eq!(decode_drift(6500, -1), 2);
    assert_eq!(decode_drift(6500, 1), 2);
    let dir = private_test_dir();
    let path = dir.path().canonicalize().unwrap().join("bad-clock.webm");
    let stop = AtomicBool::new(false);
    for pattern in [
        vec![0, 20, 60],
        vec![0, 20, 30],
        vec![0, 20, 20],
        (0..50).map(|i| i * 21).collect(),
    ] {
        let mut body = element(0xe7, [0]);
        for ms in pattern {
            body.extend(block(ms, SILENCE));
        }
        write(&path, movie(chrome_audio(), unknown(CLUSTER, body), true)).unwrap();
        assert!(validate_webm(&path, &stop).is_err());
    }
    write(
        &path,
        movie(chrome_audio(), cluster(MAX_MS as u32 - 10, 1), true),
    )
    .unwrap();
    assert_eq!(validate_webm(&path, &stop).unwrap_err(), TOO_LONG);
}
