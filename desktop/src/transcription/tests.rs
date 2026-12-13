use super::*;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use tempfile::tempdir;

#[test]
fn labels_are_absolute_bounded_and_cannot_inject_lines() {
    let mut text = String::new();
    let offset = RATE * 3723;
    push_segment(&mut text, offset, RATE + RATE / 4, 7, 180, " 今天\n  开会 ").unwrap();
    assert_eq!(text, "[01:02:03.070–01:02:04.250] 今天 开会\n");
    let expected = text.clone();
    push_segment(&mut text, offset, RATE, 100, 180, "padding").unwrap();
    push_segment(&mut text, offset, RATE, 0, 100, " \n").unwrap();
    assert!(push_segment(&mut text, offset, RATE, 22, 1, "backward").is_err());
    assert_eq!(text, expected);
    let mut full = "x".repeat(2 * 1024 * 1024);
    assert!(push_segment(&mut full, 0, RATE, 0, 99, "more").is_err());
}

#[test]
fn zero_length_words_only_join_an_adjacent_real_interval() {
    let merge = |pieces: &[(i64, i64, &str)]| {
        let mut text = String::new();
        push_segments(&mut text, RATE, RATE, pieces.iter().copied().map(Ok))?;
        Ok::<_, String>(text)
    };
    assert_eq!(
        merge(&[
            (0, 0, "开场"),
            (0, 32, "内容"),
            (32, 32, "结尾"),
            (32, 100, "下段")
        ])
        .unwrap(),
        "[00:00:01.000–00:00:01.320] 开场 内容 结尾\n[00:00:01.320–00:00:02.000] 下段\n"
    );
    assert_eq!(
        merge(&[(0, 0, "孤立"), (10, 15, "有效"), (20, 20, "孤立")]).unwrap(),
        "[00:00:01.000–00:00:01.001] 孤立\n[00:00:01.100–00:00:01.150] 有效\n[00:00:01.200–00:00:01.201] 孤立\n"
    );
    assert_eq!(
        merge(&[(0, 0, "同"), (0, 0, "时间")]).unwrap(),
        "[00:00:01.000–00:00:01.001] 同 时间\n"
    );
    for bad in [
        [(0, 10, "有效"), (10, 9, "逆序")],
        [(-1, 0, "越界"), (0, 5, "有效")],
    ] {
        assert_eq!(merge(&bad).unwrap_err(), BAD_TIME);
    }
    for extra in 1..16 {
        let mut out = String::new();
        push_segment(&mut out, 0, RATE * 10 + extra, 1000, 1001, "尾音").unwrap();
        assert_eq!(out, "[00:00:10.000–00:00:10.001] 尾音\n");
    }
}

#[test]
fn long_windows_prefer_a_pause_without_losing_or_repeating_samples() {
    let mut windows = Windows::default();
    let mut input = vec![0.03f32; WINDOW + 33];
    let quiet = WINDOW - RATE;
    input[quiet..quiet + RATE / 20].fill(0.);
    let mut consumed = 0;
    for (n, block) in input.chunks(1024).enumerate() {
        windows
            .append(n * 1024, block, |start, pcm| {
                assert_eq!(start, consumed);
                assert_eq!(pcm, &input[start..start + pcm.len()]);
                consumed += pcm.len();
                Ok(())
            })
            .unwrap();
    }
    assert_eq!(consumed, quiet + RATE / 40);
    assert_eq!(windows.start, consumed);
    assert_eq!(windows.pcm.as_slice(), &input[consumed..]);
}

#[test]
fn timeline_gaps_do_not_shift_speech_and_invalid_samples_fail_closed() {
    let mut windows = Windows::default();
    windows
        .append(RATE, &[0.01; 64], |_, _| unreachable!())
        .unwrap();
    windows
        .append(RATE * 2, &[0.02; 64], |at, block| {
            assert_eq!(at, RATE);
            assert_eq!(block, &[0.01; 64]);
            Ok(())
        })
        .unwrap();
    assert_eq!(windows.start, RATE * 2);
    assert_eq!(windows.pcm.as_slice(), &[0.02; 64]);
    for (pos, value, err) in [
        (RATE * 2, 0., BAD_AUDIO),
        (RATE * 2 + 64, f32::NAN, BAD_AUDIO),
        (MAX_FRAMES, 0., TOO_LONG),
        (usize::MAX, 0., TOO_LONG),
    ] {
        assert_eq!(
            windows
                .append(pos, &[value], |_, _| unreachable!())
                .unwrap_err(),
            err
        );
    }
}

#[test]
fn only_authenticated_model_bytes_reach_the_decoder() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("small/ggml-small.bin");
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::write(&path, b"abc").unwrap();
    let stop = AtomicBool::new(false);
    let verify = |size| {
        verified_bytes(
            File::open(&path).unwrap(),
            size,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            &stop,
        )
    };
    assert_eq!(verify(3).unwrap(), b"abc");
    assert!(verify(4).is_err());
    fs::write(&path, b"abcd").unwrap();
    assert!(verify(3).is_err());
    fs::write(&path, b"abd").unwrap();
    assert!(verify(3).is_err());
    #[cfg(target_os = "macos")]
    assert!(find_model(dir.path()).is_none());
    assert!(load_model(&path, &stop).is_err());
    stop.store(true, Ordering::Release);
    assert_eq!(verify(3).unwrap_err(), STOPPED);
}

#[test]
#[cfg(target_os = "macos")]
fn discovery_and_load_both_reject_symlinked_parent_directories() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let dir = root.join("small");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("ggml-small.bin");
    let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
    let size = manifest["models"]["small"]["files"][0]["size"]
        .as_u64()
        .unwrap();
    File::create(&file).unwrap().set_len(size).unwrap();
    assert_eq!(find_model(&root).as_ref(), Some(&file));
    let linked = root.join("alias");
    symlink(&root, &linked).unwrap();
    assert!(find_model(&linked).is_none());
    assert!(
        load_model(
            &linked.join("small/ggml-small.bin"),
            &AtomicBool::new(false)
        )
        .is_err()
    );
}

#[test]
fn model_filename_and_size_must_identify_the_same_pinned_digest() {
    let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
    let small = &manifest["models"]["small"]["files"][0];
    let size = small["size"].as_u64().unwrap();
    let path = Path::new("ggml-small.bin");
    assert_eq!(model_hash(&manifest, path, size), small["sha256"].as_str());
    assert!(model_hash(&manifest, path, size + 1).is_none());
    assert!(model_hash(&manifest, Path::new("ggml-medium.bin"), size).is_none());
    assert!(model_hash(&manifest, Path::new("renamed.bin"), size).is_none());
}

fn synthetic_wav(path: &Path) {
    let mut head =
        *b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\0\0\0\0\0\0\0\0\x02\0\x10\0data\0\0\0\0";
    let size = (RATE * 2) as u32;
    head[4..8].copy_from_slice(&(size + 36).to_le_bytes());
    head[24..28].copy_from_slice(&(RATE as u32).to_le_bytes());
    head[28..32].copy_from_slice(&size.to_le_bytes());
    head[40..44].copy_from_slice(&size.to_le_bytes());
    let mut data = head.to_vec();
    for n in 0..RATE {
        let sample: i16 = if n % 100 < 50 { 8192 } else { -8192 };
        data.extend(sample.to_le_bytes());
    }
    #[cfg(windows)]
    {
        use std::io::Write;
        crate::store::migrate::create_private(path)
            .unwrap()
            .write_all(&data)
            .unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, data).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[test]
fn reads_mono_pcm_and_propagates_consumer_failure_or_stop() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("sample.wav");
    synthetic_wav(&path);
    let stop = AtomicBool::new(false);
    decode(&path, &stop, |at, pcm| {
        assert_eq!(at, 0);
        assert_eq!(pcm.len(), RATE);
        assert!(pcm.iter().any(|s| s.abs() > 0.2));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        transcribe(&path, &dir.path().join("missing.bin"), &stop).unwrap_err(),
        BAD_MODEL
    );
    let result = decode(&path, &stop, |_, _| {
        stop.store(true, Ordering::Release);
        Ok(())
    });
    assert_eq!(result.unwrap_err(), STOPPED);
    assert_eq!(transcribe(&path, &path, &stop).unwrap_err(), STOPPED);
}

#[test]
#[cfg(unix)]
fn unreadable_media_and_symlinks_never_reach_inference() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("sample.wav");
    let link = dir.path().join("link.wav");
    let stop = AtomicBool::new(false);
    synthetic_wav(&path);
    symlink(&path, &link).unwrap();
    assert_eq!(
        decode(&link, &stop, |_, _| unreachable!()).unwrap_err(),
        BAD_AUDIO
    );
    fs::write(&path, b"not a valid WAV").unwrap();
    assert_eq!(
        decode(&path, &stop, |_, _| unreachable!()).unwrap_err(),
        BAD_AUDIO
    );
}
