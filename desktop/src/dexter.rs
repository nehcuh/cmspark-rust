//! Offline pointer suggestions for an explicitly selected PNG. There is no
//! display capture, pointer injection, assistant tool, or persistent session.
use crate::{
    Result,
    library::{directory, policy},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::ImageEncoder;
use serde::{Deserialize, Serialize};
use std::{
    fs::Metadata,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use zeroize::Zeroizing;

const CONFIG: &str =
    "请先在 ~/CMsparkModels/Dexter-1 安装可信的 Dexter 环境，或设置 CMSPARK_DEXTER_HOME。";
const FILE: &str = "请选择不超过 6 MiB 的本机静态 PNG 原件。";
const SIZE: &str = "仅支持 1024×768、1280×800、1366×768 或 1512×982 的不透明截图。";
const FAILED: &str = "未收到有效的本机预测。请核对 Dexter 环境与模型完整性，或更换图片和简短指令。";
const UNCERTAIN: &str = "未找到明确的单次点击或滚动建议。请检查图片和指令。";
const STOPPED: &str = "已停止视觉预览。";
const CHANGED: &str = "图片已变化，请重新选择并确认。";

pub(crate) struct Prediction {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub intent: String,
    pub preview_png: Vec<u8>,
}

#[cfg(test)]
impl std::fmt::Debug for Prediction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Prediction").finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    status: String,
    actions: [[i32; 5]; 4],
}

#[derive(Serialize)]
struct Frame<'a> {
    width: u32,
    height: u32,
    cursor_x: u32,
    cursor_y: u32,
    instruction: &'a str,
    image_png_base64: &'a str,
}

fn owned_private(path: &Path, file: bool) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    meta.uid() == uid
        && meta.mode() & 0o6022 == 0
        && if file {
            meta.is_file() && meta.mode() & 0o100 != 0
        } else {
            meta.is_dir()
        }
}

pub(crate) fn root() -> Option<PathBuf> {
    if let Some(configured) = std::env::var_os("CMSPARK_DEXTER_HOME") {
        return (!configured.is_empty()).then(|| PathBuf::from(configured));
    }
    let path = std::env::home_dir()?.join("CMsparkModels/Dexter-1");
    path.is_dir().then_some(path)
}

fn canonical_root(selected: &Path, data: &Path) -> Result<PathBuf> {
    // Walk with O_NOFOLLOW before canonicalization. Otherwise a symlinked
    // ancestor would silently turn into a different trusted model directory.
    policy::root(selected).ok_or(CONFIG)?;
    directory::Root::open(selected).map_err(|_| CONFIG)?;
    let root = selected.canonicalize().map_err(|_| CONFIG)?;
    if root != selected || policy::root(&root).is_none() {
        return Err(CONFIG.into());
    }
    // In snapshot mode the data directory may not yet exist. Resolve existing
    // ancestors too, so an alias in HOME cannot hide an overlap.
    let intersects = |p: &Path| p.starts_with(&root) || root.starts_with(p);
    if intersects(data) {
        return Err(CONFIG.into());
    }
    for parent in data.ancestors() {
        match parent.symlink_metadata() {
            Ok(_) => {
                let actual = parent
                    .canonicalize()
                    .map_err(|_| CONFIG)?
                    .join(data.strip_prefix(parent).map_err(|_| CONFIG)?);
                if intersects(&actual) {
                    return Err(CONFIG.into());
                }
                return Ok(root);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(CONFIG.into()),
        }
    }
    Err(CONFIG.into())
}

fn installation(root: &Path) -> Result<PathBuf> {
    if !owned_private(root, false)
        || root.metadata().map_err(|_| CONFIG)?.mode() & 0o077 != 0
        || ![
            ".venv",
            ".venv/bin",
            "checkpoint",
            "checkpoint/pretrained_model",
            "checkpoint/processor",
            "python",
        ]
        .iter()
        .all(|part| owned_private(&root.join(part), false))
    {
        return Err(CONFIG.into());
    }
    // uv's venv launcher normally symlinks to its dedicated managed interpreter.
    let python = root
        .join(".venv/bin/python")
        .canonicalize()
        .map_err(|_| CONFIG)?;
    if !python.starts_with(root.join("python"))
        || !owned_private(&python, true)
        || !python
            .ancestors()
            .skip(1)
            .take_while(|p| *p != root)
            .all(|p| owned_private(p, false))
    {
        return Err(CONFIG.into());
    }
    Ok(python)
}

fn stamp(m: &Metadata) -> (u64, u64, u64, i64, i64, i64, i64) {
    (
        m.dev(),
        m.ino(),
        m.size(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
}

fn unchanged(path: &Path, before: &Metadata) -> Result<()> {
    let after = directory::selected(path, false)
        .and_then(|f| f.metadata())
        .map_err(|_| CHANGED)?;
    if stamp(before) != stamp(&after) {
        return Err(CHANGED.into());
    }
    Ok(())
}

fn read_frame(path: &Path) -> Result<(Metadata, u32, u32, Zeroizing<Vec<u8>>)> {
    if policy::root(path).is_none()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        return Err(FILE.into());
    }
    let file = directory::selected(path, false).map_err(|_| FILE)?;
    let meta = file.metadata().map_err(|_| FILE)?;
    if !(45..=6 * 1024 * 1024).contains(&meta.len()) {
        return Err(FILE.into());
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(meta.len() as usize));
    file.take(meta.len() + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FILE)?;
    if bytes.len() as u64 != meta.len() || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(FILE.into());
    }
    unchanged(path, &meta)?;
    let width = u32::from_be_bytes(bytes[16..20].try_into().map_err(|_| FILE)?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().map_err(|_| FILE)?);
    if !matches!(
        (width, height),
        (1024, 768) | (1280, 800) | (1366, 768) | (1512, 982)
    ) {
        return Err(SIZE.into());
    }
    // Keep the activity reader's complete PNG checks (no trailing payload,
    // animations or excess decompression). Forward only freshly encoded RGB.
    let encoded = Zeroizing::new(STANDARD.encode(&*bytes));
    let validated = crate::store::host_activity::checked_png(&encoded).ok_or(FILE)?;
    let image = image::load_from_memory_with_format(&validated, image::ImageFormat::Png)
        .map_err(|_| FILE)?;
    if image.color().has_alpha() && image.to_rgba8().pixels().any(|p| p[3] != 255) {
        return Err(SIZE.into());
    }
    let rgb = Zeroizing::new(image.into_rgb8().into_raw());
    let pixels = rgb.as_chunks::<3>().0;
    if pixels.iter().all(|pixel| pixel == &pixels[0]) {
        return Err(UNCERTAIN.into());
    }
    let mut clean = Zeroizing::new(Vec::new());
    image::codecs::png::PngEncoder::new(&mut *clean)
        .write_image(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|_| FILE)?;
    Ok((meta, width, height, clean))
}

fn suggestion(raw: &str, width: u32, height: u32) -> Result<(u32, u32, &'static str)> {
    if raw.len() > 1024 || raw.lines().count() != 1 {
        return Err(FAILED.into());
    }
    let reply: Reply = serde_json::from_str(raw).map_err(|_| FAILED)?;
    match reply.status.as_str() {
        "none" => {}
        "complete" | "impossible" => return Err(UNCERTAIN.into()),
        _ => return Err(FAILED.into()),
    }
    let mut click = None;
    let mut released = false;
    let mut scroll = None;
    for [x, y, left, right, delta] in reply.actions {
        if x < 0
            || x as u32 >= width
            || y < 0
            || y as u32 >= height
            || !(0..=1).contains(&left)
            || right != 0
            || !(-120..=120).contains(&delta)
        {
            return Err(FAILED.into());
        }
        if delta != 0 {
            let direction = delta.signum();
            if click.is_some() || left != 0 || scroll.is_some_and(|(_, _, d)| d != direction) {
                return Err(UNCERTAIN.into());
            }
            scroll.get_or_insert((x, y, direction));
        } else if left == 1 {
            if scroll.is_some() || released || click.is_some_and(|p| p != (x, y)) {
                return Err(UNCERTAIN.into());
            }
            click = Some((x, y));
        } else if !released && let Some(point) = click {
            if point != (x, y) {
                return Err(UNCERTAIN.into());
            }
            released = true;
        }
    }
    let (x, y, label) = match (click, scroll, released) {
        (Some((x, y)), None, true) => (x, y, "点击"),
        (None, Some((x, y, 1)), false) => (x, y, "向上滚动"),
        (None, Some((x, y, -1)), false) => (x, y, "向下滚动"),
        _ => return Err(UNCERTAIN.into()),
    };
    Ok((x as u32, y as u32, label))
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(STOPPED.into())
    } else {
        Ok(())
    }
}

pub(crate) fn instruction(instruction: &str) -> Result<&str> {
    let instruction = instruction.trim();
    let hidden = |c: char| {
        c.is_control()
            || (c.is_whitespace() && c != ' ')
            || matches!(c, '\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')
    };
    if instruction.is_empty() || instruction.len() > 512 || instruction.chars().any(hidden) {
        return Err("请用一句简短的单步指令，最多 512 字节。".into());
    }
    Ok(instruction)
}

pub(crate) fn predict(image: &Path, prompt: &str, cancel: &AtomicBool) -> Result<Prediction> {
    check(cancel)?;
    let instruction = instruction(prompt)?;
    let lease = crate::execution::dexter_job::claim()?;
    let data = crate::data_path(|name| std::env::var_os(name).map(PathBuf::from)).ok_or(CONFIG)?;
    let root = canonical_root(&root().ok_or(CONFIG)?, &data)?;
    let python = installation(&root)?;
    let (stamp, width, height, mut preview) = read_frame(image)?;
    let encoded = Zeroizing::new(STANDARD.encode(&*preview));
    check(cancel)?;
    let mut payload = serde_json::to_vec(&Frame {
        width,
        height,
        cursor_x: width / 2,
        cursor_y: height / 2,
        instruction,
        image_png_base64: &encoded,
    })
    .map_err(|_| FILE)?;
    payload.push(b'\n');
    let result = crate::execution::dexter_job::preview(lease, &root, &python, payload, cancel);
    check(cancel)?;
    let (x, y, intent) = suggestion(&result.map_err(|_| FAILED)?, width, height)?;
    unchanged(image, &stamp)?;
    check(cancel)?;
    Ok(Prediction {
        x,
        y,
        width,
        height,
        intent: intent.into(),
        preview_png: std::mem::take(&mut *preview),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn raw(actions: [[i32; 5]; 4]) -> String {
        json!({"status":"none","actions":actions}).to_string()
    }
    #[test]
    fn reject_noops_drag_right_click_mixed_actions_and_non_unique_output() {
        let press = [5, 10, 1, 0, 0];
        let up = [5, 10, 0, 0, 0];
        let wheel = [5, 10, 0, 0, -1];
        let click = raw([press, up, up, up]);
        assert_eq!(suggestion(&click, 1280, 800).unwrap().2, "点击");
        assert_eq!(
            suggestion(&raw([wheel, up, up, up]), 1280, 800).unwrap().2,
            "向下滚动"
        );
        for invalid in [
            raw([up; 4]),
            raw([press; 4]),
            raw([press, up, press, up]),
            raw([press, [7, 8, 0, 0, 0], up, up]),
            raw([wheel, press, up, up]),
            raw([wheel, [5, 10, 0, 0, 1], up, up]),
            raw([[1280, 0, 1, 0, 0]; 4]),
            raw([[0, 800, 1, 0, 0]; 4]),
            raw([[0, 0, 0, 1, 0]; 4]),
            raw([[0, 0, 0, 0, i32::MIN]; 4]),
            raw([press, up, up, [-1, 4, 0, 0, 0]]),
            click.replace("none", "complete"),
            click.replace("none", "impossible"),
            click.replace("none", "unknown"),
            click.replace("10", "10.1"),
            click.replacen('{', "{\"path\":\"untrusted\",", 1),
            click.replacen('{', "{\"status\":\"none\",", 1),
            format!("{click}\n{click}"),
            "x".repeat(1025),
        ] {
            assert!(suggestion(&invalid, 1280, 800).is_err(), "{invalid}");
        }
    }

    #[test]
    fn replay_offline_mlx_proposals_across_all_supported_sizes() {
        let records: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../verification/dexter/proposals.json")).unwrap();
        let (mut hits, mut scrolls, mut refused) = (0, 0, 0);
        for row in records {
            let width = row["size"][0].as_u64().unwrap() as u32;
            let height = row["size"][1].as_u64().unwrap() as u32;
            let case = row["case"].as_str().unwrap();
            if let Some(stop) = row["stopped"].as_str() {
                assert!(row["actions"].is_null());
                assert!(
                    (case == "blank" && stop == "no visible content")
                        || (matches!(case, "click_sw" | "click_se")
                            && stop == "no interaction proposed"
                            && (width, height) == (1512, 982))
                );
                refused += 1;
                continue;
            }
            let raw = json!({"status": row["status"], "actions": row["actions"]}).to_string();
            let proposal = suggestion(&raw, width, height);
            match case {
                "drag" | "absent" => {
                    assert!(proposal.is_err());
                    refused += 1;
                }
                "scroll" => {
                    assert_eq!(proposal.unwrap().2, "向下滚动");
                    scrolls += 1;
                }
                "click_ne" | "click_nw" | "click_se" | "click_sw" => {
                    let (x, y, label) = proposal.unwrap();
                    assert_eq!(label, "点击");
                    let left = if case.ends_with('w') { 202 } else { 902 };
                    let top = if case.starts_with("click_n") {
                        157
                    } else {
                        596
                    };
                    assert!((left * width..=(left + 184) * width).contains(&(1280 * x)));
                    assert!((top * height..=(top + 60) * height).contains(&(800 * y)));
                    hits += 1;
                }
                _ => panic!("unexpected test case"),
            }
        }
        assert_eq!((hits, scrolls, refused), (14, 4, 14));
    }

    #[test]
    fn strip_metadata_keep_the_same_pixels_and_refuse_transparency() {
        let tmp = crate::store::private_test_dir();
        let path = tmp.path().canonicalize().unwrap().join("frame.png");
        let mut rgba = image::RgbaImage::from_pixel(1024, 768, image::Rgba([0, 0, 0, 255]));
        rgba.put_pixel(50, 50, image::Rgba([22, 33, 44, 255]));
        let marker = "local-test-metadata";
        {
            let mut enc = png::Encoder::new(fs::File::create(&path).unwrap(), 1024, 768);
            enc.set_color(png::ColorType::Rgba);
            enc.add_text_chunk("Comment".into(), marker.into()).unwrap();
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(rgba.as_raw()).unwrap();
            writer.finish().unwrap();
        }
        let (_, _, _, preview) = read_frame(&path).unwrap();
        let has_marker = |bytes: &[u8]| bytes.windows(marker.len()).any(|w| w == marker.as_bytes());
        assert!(has_marker(&fs::read(&path).unwrap()));
        assert!(!has_marker(&preview));
        assert!(image::load_from_memory(&preview).unwrap().to_rgba8() == rgba);
        rgba.put_pixel(0, 0, image::Rgba([1, 2, 3, 0]));
        rgba.save(&path).unwrap();
        assert!(read_frame(&path).is_err());
    }

    #[test]
    fn never_open_hidden_aliases_animated_or_oversized_files() {
        let tmp = crate::store::private_test_dir();
        let dir = tmp.path().canonicalize().unwrap();
        let path = dir.join("frame.png");
        let hidden = dir.join(".frame.png");
        let link = dir.join("other.png");
        let mut pixels = image::RgbImage::new(1024, 768);
        pixels.put_pixel(8, 8, image::Rgb([128, 22, 57]));
        pixels.save(&path).unwrap();
        let (meta, w, h, _) = read_frame(&path).unwrap();
        assert_eq!((w, h), (1024, 768));
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(read_frame(&link).is_err());
        fs::copy(&path, &hidden).unwrap();
        assert!(read_frame(&hidden).is_err());
        let mut animated = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut animated, 1024, 768);
            enc.set_color(png::ColorType::Rgb);
            enc.set_animated(2, 0).unwrap();
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(pixels.as_raw()).unwrap();
            writer.write_image_data(pixels.as_raw()).unwrap();
            writer.finish().unwrap();
        }
        fs::write(&path, animated).unwrap();
        assert!(read_frame(&path).is_err());
        assert!(unchanged(&path, &meta).is_err());
        image::RgbImage::new(5, 5).save(&path).unwrap();
        assert!(read_frame(&path).is_err());
        image::RgbImage::new(1024, 768).save(&path).unwrap();
        assert!(read_frame(&path).is_err());
        fs::File::create(&path)
            .unwrap()
            .set_len(6 * 1024 * 1024 + 1)
            .unwrap();
        assert!(read_frame(&path).is_err());
        assert_eq!(
            predict(&path, "Click", &AtomicBool::new(true)).unwrap_err(),
            STOPPED
        );
        assert!(predict(&path, "A\nB", &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn canonical_home_trims_slashes_and_excludes_aliases_and_data() {
        let tmp = crate::store::private_test_dir();
        let dir = tmp.path().canonicalize().unwrap();
        let root = dir.join("Models");
        let data = dir.join("Data");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir(&data).unwrap();
        let with_slash = PathBuf::from(format!("{}/", root.display()));
        assert_eq!(
            canonical_root(&with_slash, &data).unwrap().as_os_str(),
            root.as_os_str()
        );
        assert!(canonical_root(&root, &root).is_err());
        assert!(canonical_root(&root, &root.join("private")).is_err());
        assert!(canonical_root(&root.join("sub"), &root).is_err());
        let alias = dir.join("Alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        assert!(canonical_root(&alias.join("sub"), &data).is_err());
        assert!(canonical_root(&root, &alias.join("private")).is_err());
        assert_eq!(instruction("  Click  ").unwrap(), "Click");
        for prompt in ["Click\u{a0}Save", "Click\u{3000}Save", "Click\u{200b}Save"] {
            assert!(instruction(prompt).is_err());
        }
    }

    #[test]
    fn reject_shared_installation_or_interpreter_outside_managed_root() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = crate::store::private_test_dir();
        let dir = tmp.path().canonicalize().unwrap();
        for part in [
            ".venv/bin",
            "checkpoint/pretrained_model",
            "checkpoint/processor",
            "python",
        ] {
            fs::create_dir_all(dir.join(part)).unwrap();
        }
        let interpreter = dir.join("python/test-fixture");
        fs::write(&interpreter, "Not a program").unwrap();
        fs::set_permissions(&interpreter, fs::Permissions::from_mode(0o700)).unwrap();
        let target = dir.join(".venv/bin/python");
        std::os::unix::fs::symlink(&interpreter, &target).unwrap();
        installation(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(installation(&dir).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink("/usr/bin/false", &target).unwrap();
        assert!(installation(&dir).is_err());
    }

    #[test]
    #[ignore = "requires pinned local Dexter MLX and the generated Save fixture"]
    fn offline_synthetic_save_suggestion_and_cancellation() {
        let image = PathBuf::from(std::env::var_os("CMSPARK_TEST_DEXTER_PNG").unwrap());
        let stop = AtomicBool::new(false);
        let instruction = "Click the Save button.";
        let answer = predict(&image, instruction, &stop).unwrap();
        assert_eq!((answer.width, answer.height), (1280, 800));
        assert_eq!(answer.intent, "点击");
        assert_eq!(
            image::load_from_memory(&answer.preview_png)
                .unwrap()
                .width(),
            answer.width
        );
        assert!((902..=1086).contains(&answer.x) && (157..=217).contains(&answer.y));
        std::thread::scope(|scope| {
            let task = scope.spawn(|| predict(&image, instruction, &stop));
            std::thread::sleep(std::time::Duration::from_secs(1));
            assert!(crate::execution::dexter_job::claim().is_err());
            stop.store(true, Ordering::Release);
            assert_eq!(task.join().unwrap().unwrap_err(), STOPPED);
            assert!(crate::execution::dexter_job::claim().is_ok());
        });
    }
}
