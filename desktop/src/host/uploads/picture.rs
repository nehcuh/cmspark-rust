//! Match the composer caps on source and normalized bytes. Decode only the
//! first frame. A fresh encoder drops metadata, ancillary chunks and trailers.
use super::{Image, MIB, Result, STANDARD};
use base64::Engine as _;
use image::{ImageFormat, ImageReader, Limits, codecs::jpeg::JpegEncoder};
use std::io::Cursor;

const INVALID: &str = "无法解码图片，请使用 PNG、JPEG、GIF 或 WebP。";
const SIZE: &str = "图片最多 4 张，单张 4 MiB，合计 6 MiB。请缩小后重试。";

#[derive(Default)]
pub(super) struct Budget {
    count: usize,
    source: usize,
    result: usize,
}

impl Budget {
    pub(super) fn add(&mut self, mime: &str, bytes: &[u8]) -> Result<Image> {
        self.count += 1;
        self.source += bytes.len();
        if self.count > 4 || bytes.len() > 4 * MIB || self.source > 6 * MIB {
            return Err(SIZE.into());
        }
        let format = match mime {
            "image/png" => ImageFormat::Png,
            "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
            "image/webp" => ImageFormat::WebP,
            "image/gif" => ImageFormat::Gif,
            _ => return Err(INVALID.into()),
        };
        if image::guess_format(bytes).ok() != Some(format) {
            return Err(INVALID.into());
        }
        let mut limits = Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(96 * MIB as u64);
        let reader = || {
            let mut r = ImageReader::with_format(Cursor::new(bytes), format);
            r.limits(limits.clone());
            r
        };
        let (w, h) = reader().into_dimensions().map_err(|_| INVALID)?;
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 16_000_000 {
            return Err(SIZE.into());
        }
        let mut image = reader().decode().map_err(|_| INVALID)?;
        if w.max(h) > 2048 {
            image = image.thumbnail(2048, 2048);
        }
        let mut out = Cursor::new(vec![]);
        let result_mime = if image.color().has_alpha() {
            image
                .write_to(&mut out, ImageFormat::Png)
                .map_err(|_| INVALID)?;
            "image/png"
        } else {
            JpegEncoder::new_with_quality(&mut out, 90)
                .encode_image(&image.to_rgb8())
                .map_err(|_| INVALID)?;
            "image/jpeg"
        };
        let data = out.into_inner();
        self.result += data.len();
        if self.result > 6 * MIB || data.len() > 4 * MIB {
            return Err(SIZE.into());
        }
        Ok(Image {
            mime: result_mime.into(),
            data: STANDARD.encode(data),
        })
    }
}
