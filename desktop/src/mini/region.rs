//! Win32 and local X11 capture only physical pixels strictly inside the drag.
use gpui_kit::{Pixels, Point};
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use zeroize::Zeroizing;

#[cfg(target_os = "linux")]
pub(super) mod linux;
#[cfg(not(target_os = "macos"))]
mod picker;
#[cfg(windows)]
mod windows;
#[cfg(not(target_os = "macos"))]
pub(super) use picker::start;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Geometry {
    area: Rect,
    scale: f32,
    display: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

const CHANGED: &str = "显示器或选区已变化，请重新框选。";
const SMALLER: &str = "请缩小选区后重试。";

fn checked_len(rect: Rect, screen: Geometry) -> Result<usize, String> {
    let fits = |p: i32, n: u32, x: i32, total: u32| {
        let end = i64::from(p) + i64::from(n);
        p >= x && end <= i64::from(x) + i64::from(total) && end <= i64::from(i32::MAX)
    };
    let s = screen.area;
    if !screen.scale.is_finite()
        || screen.scale <= 0.
        || rect.width < 2
        || rect.height < 2
        || !fits(rect.x, rect.width, s.x, s.width)
        || !fits(rect.y, rect.height, s.y, s.height)
    {
        return Err(CHANGED.into());
    }
    if rect.width > 8192 || rect.height > 8192 || rect.width * rect.height > 16_000_000 {
        return Err(SMALLER.into());
    }
    Ok((rect.width * rect.height * 4) as usize)
}
impl Geometry {
    #[cfg(not(target_os = "macos"))]
    fn select_event(self, a: Point<Pixels>, b: Point<Pixels>) -> Option<Rect> {
        #[cfg(target_os = "linux")]
        {
            self.select_projected(a, b, linux::event_pixel)
        }
        #[cfg(not(target_os = "linux"))]
        self.select(a, b)
    }

    #[cfg(any(test, not(target_os = "linux")))]
    fn select(self, a: Point<Pixels>, b: Point<Pixels>) -> Option<Rect> {
        self.select_projected(a, b, |logical, scale| logical * scale)
    }

    fn select_projected(
        self,
        a: Point<Pixels>,
        b: Point<Pixels>,
        physical: impl Fn(f64, f64) -> f64,
    ) -> Option<Rect> {
        let axis = |a: Pixels, b: Pixels, origin: i32, span: u32| {
            let (a, b) = (f64::from(a.as_f32()), f64::from(b.as_f32()));
            if !a.is_finite() || !b.is_finite() || (a - b).abs() < 2. {
                return None;
            }
            let limit = f64::from(span);
            let scale = f64::from(self.scale);
            let low = physical(a.min(b), scale).ceil().clamp(0., limit);
            let high = physical(a.max(b), scale).floor().clamp(0., limit);
            let n = (high - low) as u32;
            let p = i32::try_from(i64::from(origin) + low as i64).ok()?;
            (n >= 2).then_some((p, n))
        };
        let (x, width) = axis(a.x, b.x, self.area.x, self.area.width)?;
        let (y, height) = axis(a.y, b.y, self.area.y, self.area.height)?;
        Some(Rect {
            x,
            y,
            width,
            height,
        })
    }
}

fn encode(
    rect: Rect,
    screen: Geometry,
    pixels: Zeroizing<Vec<u8>>,
    preview: bool,
) -> Result<Zeroizing<Vec<u8>>, String> {
    if pixels.len() != checked_len(rect, screen)? {
        return Err(CHANGED.into());
    }
    let mut png = Zeroizing::new(Vec::new());
    PngEncoder::new(&mut *png)
        .write_image(&pixels, rect.width, rect.height, ExtendedColorType::Rgba8)
        .map_err(|_| SMALLER)?;
    // Only the local tool preview can retain a larger capture for resizing.
    // The physical selection is still capped at 16 MP by checked_len.
    if !preview && png.len() > 6 * 1024 * 1024 {
        return Err(SMALLER.into());
    }
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, px};
    fn screen() -> Geometry {
        Geometry {
            area: Rect {
                x: -200,
                y: 30,
                width: 240,
                height: 180,
            },
            scale: 1.5,
            display: 1,
        }
    }
    #[test]
    fn only_fully_selected_pixels_inside_the_current_client() {
        let g = screen();
        let at = |x, y| point(px(x), px(y));
        let a = at(17., 20.5);
        let b = at(-2., 3.);
        let r = g.select(a, b).unwrap();
        assert_eq!(
            r,
            Rect {
                x: -200,
                y: 35,
                width: 25,
                height: 25
            }
        );
        assert_eq!(g.select(b, a), Some(r));
        for t in [a, at(f32::NAN, 0.), at(32., f32::INFINITY), at(16., 1.)] {
            assert!(g.select(a, t).is_none());
        }
        assert_eq!(checked_len(r, g).unwrap(), 2500);
        for q in [
            Rect { x: -201, ..r },
            Rect {
                width: u32::MAX,
                ..r
            },
            Rect { y: 197, ..r },
            Rect { x: i32::MAX, ..r },
        ] {
            assert!(checked_len(q, g).is_err());
        }
        assert!(
            checked_len(
                r,
                Geometry {
                    scale: f32::NAN,
                    ..g
                }
            )
            .is_err()
        );
    }
    #[test]
    fn captures_only_exact_bounded_pixel_buffers() {
        let g = screen();
        let r = Rect {
            x: -198,
            y: 31,
            width: 2,
            height: 3,
        };
        for n in [0, 23, 25] {
            assert!(encode(r, g, Zeroizing::new(vec![0; n]), false).is_err());
        }
        let input = (0..24).collect::<Vec<_>>();
        let png = encode(r, g, Zeroizing::new(input.clone()), false).unwrap();
        let img = image::load_from_memory(&png).unwrap();
        assert_eq!((img.width(), img.height()), (2, 3));
        assert_eq!(img.into_rgba8().as_raw(), &input);
    }
}
