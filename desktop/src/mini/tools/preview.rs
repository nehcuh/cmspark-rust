//! A local derivative belongs only to the current tool window. Choosing a
//! smaller preview never starts a model request or replaces the clipboard.
use super::*;
use crate::mini::shot::{PNG_LIMIT, PREVIEW_LIMIT};
use ::image::{ImageEncoder, codecs::png::PngEncoder, imageops::FilterType};

pub(super) const LIMIT: usize = 4 * 1024 * 1024;

pub(crate) fn choose_screenshot(s: &mut Workspace, cx: &mut Context<Workspace>) {
    if s.studio.quitting || s.studio.migration.busy() || s.local.is_none() {
        return;
    }
    let files = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("预览 PNG 截图".into()),
    });
    cx.spawn(async move |this, cx| {
        let result = match files.await {
            Ok(Ok(Some(paths))) if paths.len() == 1 => {
                cx.background_executor()
                    .spawn(async move { read_screenshot(&paths[0]) })
                    .await
            }
            Ok(Ok(_)) => return,
            _ => Err("无法打开截图选择器。".into()),
        };
        let _ = this.update(cx, |s, cx| {
            if s.studio.quitting || s.studio.migration.busy() || s.local.is_none() {
                return;
            }
            match result {
                Ok(bytes) => open(Kind::Ocr, Some(bytes), cx),
                Err(e) => {
                    s.notice = e;
                    cx.notify();
                }
            }
        });
    })
    .detach();
}

// A screenshot from disk must cross the same pixel boundary as a selection.
// Re-encode only decoded pixels: never forward file metadata or a path.
fn read_screenshot(path: &std::path::Path) -> crate::Result<Zeroizing<Vec<u8>>> {
    use ::image::{ImageDecoder, codecs::png::PngDecoder};
    use std::io::{Cursor, Read};
    const MAX: u64 = PREVIEW_LIMIT as u64;
    let bad = "请选择有效的静态 PNG 截图，文件最大 64 MiB。";
    let metadata = path.symlink_metadata().map_err(|_| bad)?;
    if !metadata.is_file() || metadata.len() > MAX {
        return Err(bad.into());
    }
    let file = std::fs::File::open(path).map_err(|_| bad)?;
    let mut source = Zeroizing::new(Vec::new());
    file.take(MAX + 1)
        .read_to_end(&mut source)
        .map_err(|_| bad)?;
    if source.len() as u64 > MAX {
        return Err(bad.into());
    }
    let decoder = PngDecoder::new(Cursor::new(source.as_slice())).map_err(|_| bad)?;
    let (w, h) = decoder.dimensions();
    if w > 8192 || h > 8192 || w * h > 16_000_000 {
        return Err("截图超过 1600 万像素或长边超过 8192，请先裁剪。".into());
    }
    if decoder.is_apng().map_err(|_| bad)? {
        return Err(bad.into());
    }
    let rgba = ::image::DynamicImage::from_decoder(decoder)
        .map_err(|_| bad)?
        .into_rgba8();
    let pixels = Zeroizing::new(rgba.into_raw());
    let mut buf = Zeroizing::new(Vec::new());
    PngEncoder::new(&mut *buf)
        .write_image(&pixels, w, h, ::image::ExtendedColorType::Rgba8)
        .map_err(|_| bad)?;
    Ok(buf)
}

fn smaller(png: &[u8]) -> crate::Result<Vec<u8>> {
    let fail = "无法压缩这张图片，原图仍在。请重新框选较小范围。";
    let image =
        ::image::load_from_memory_with_format(png, ::image::ImageFormat::Png).map_err(|_| fail)?;
    // Keep the original aspect ratio. Try the least reduction first, then
    // cap pixel count so even a noisy RGBA selection fits the wire limit.
    let (w, h) = (image.width(), image.height());
    let factor = (LIMIT as f64 / png.len() as f64).sqrt() * 0.94;
    for scale in [
        factor,
        (940_000.0 / (w as f64 * h as f64))
            .sqrt()
            .min(factor * 0.82),
    ] {
        let copy = image.resize(
            ((w as f64 * scale) as u32).max(1),
            ((h as f64 * scale) as u32).max(1),
            FilterType::Triangle,
        );
        let mut buf = Zeroizing::new(Vec::new());
        PngEncoder::new(&mut *buf)
            .write_image(
                copy.as_bytes(),
                copy.width(),
                copy.height(),
                copy.color().into(),
            )
            .map_err(|_| fail)?;
        if buf.len() <= LIMIT {
            return Ok(std::mem::take(&mut *buf));
        }
    }
    Err(fail.into())
}

impl Tool {
    pub(super) fn oversized(&self) -> bool {
        let max = match self.request_mode() {
            "read-image" | "ask" | "layout" => LIMIT,
            "ocr" => PNG_LIMIT,
            _ => return false,
        };
        self.image.as_ref().is_some_and(|p| p.bytes.len() > max)
    }

    pub(super) fn resize_preview(&mut self, cx: &mut Context<Self>) {
        if self.stop.is_some() || self.resizing {
            return;
        }
        self.error.clear();
        self.output.clear();
        if let Some(original) = self.original.take() {
            self.image = Some(original);
            self.recognized = None;
            self.target_revision = self.target_revision.wrapping_add(1);
            cx.notify();
            return;
        }
        if !self.oversized() {
            return;
        }
        let Some(image) = self.image.clone() else {
            return;
        };
        self.resizing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { smaller(&image.bytes) })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.resizing = false;
                match result {
                    Ok(png) => {
                        s.original = s
                            .image
                            .replace(Arc::new(Image::from_bytes(ImageFormat::Png, png)));
                        s.recognized = None;
                        s.target_revision = s.target_revision.wrapping_add(1);
                    }
                    Err(e) => s.error = e,
                }
                cx.notify()
            });
        })
        .detach();
    }

    pub(super) fn settings(&mut self, cx: &mut Context<Self>) {
        if let Some(app) = self.owner.upgrade()
            && app
                .read(cx)
                .tx
                .try_send(crate::Event::MiniModelSettings)
                .is_err()
        {
            self.error = "请从主窗口打开设置，选择支持图片输入的本机模型。".into();
            cx.notify();
        }
    }
}

#[cfg(test)]
pub(super) fn noisy_region() -> Vec<u8> {
    let mut n = 7u32;
    let data = (0..1600 * 1400 * 3)
        .map(|_| {
            n ^= n << 13;
            n ^= n >> 17;
            n ^= n << 5;
            n as u8
        })
        .collect::<Vec<_>>();
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&data, 1600, 1400, ::image::ExtendedColorType::Rgb8)
        .unwrap();
    png
}

#[cfg(test)]
mod tests {
    use super::{LIMIT, STANDARD, noisy_region, smaller};
    use crate::mini::{Shot, shot::capture_limit};
    use base64::Engine as _;

    #[test]
    fn resize_noisy_region_retains_shape_and_passes_host_png_checks() {
        let png = noisy_region();
        assert!(png.len() > 6 * 1024 * 1024);
        for purpose in [Shot::Ocr, Shot::Ask, Shot::Translate] {
            assert!(png.len() <= capture_limit(purpose));
        }
        for purpose in [Shot::Copy, Shot::Todo] {
            assert!(png.len() > capture_limit(purpose));
        }
        let dir = crate::store::private_test_dir();
        let src = dir.path().join("sample.png");
        std::fs::write(&src, &png).unwrap();
        let preview = super::read_screenshot(&src).unwrap();
        assert!(preview.len() > LIMIT);
        assert_eq!(std::fs::read(&src).unwrap(), png);
        std::fs::write(&src, b"broken").unwrap();
        assert!(super::read_screenshot(&src).is_err());
        let copy = smaller(&png).unwrap();
        assert!(copy.len() <= LIMIT);
        let decoded = ::image::load_from_memory(&copy).unwrap();
        assert!((decoded.width() as i64 * 7 - decoded.height() as i64 * 8).abs() <= 8);
        assert!(crate::store::host_activity::checked_png(&STANDARD.encode(copy)).is_some());
        assert!(smaller(b"broken").is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn appkit_keeps_large_previews_but_checks_pixel_and_output_limits() {
        use crate::meeting::snapshot::encode_limited;
        use objc2::{AnyThread, rc::autoreleasepool};
        use objc2_app_kit::NSBitmapImageRep;
        use objc2_foundation::NSData;
        autoreleasepool(|_| {
            let data = NSData::with_bytes(&noisy_region());
            let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data).unwrap();
            let image = rep.CGImage().unwrap();
            let limit = capture_limit(Shot::Ocr);
            let (width, height, png) = encode_limited(&image, 8192, 16_000_000, limit).unwrap();
            assert_eq!((width, height), (1600, 1400));
            assert!(png.len() > 6 * 1024 * 1024);
            assert!(encode_limited(&image, 1599, 16_000_000, limit).is_none());
            assert!(encode_limited(&image, 8192, width * height - 1, limit).is_none());
            assert!(encode_limited(&image, 8192, 16_000_000, capture_limit(Shot::Copy)).is_none());
            assert!(smaller(&png).unwrap().len() <= LIMIT);
        });
    }
}
