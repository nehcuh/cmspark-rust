//! The title and the stored crop must come from the very same pixels.
//! A missing layout, changed title or failed OCR never widens the selection.
use super::*;
use crate::meeting::snapshot::Shot;
use ::image::{DynamicImage, ImageFormat};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const BAD_SCOPE: &str = "请核对允许的聊天标题和两个取景框。标题框必须完全在聊天内容框内。";
const MISMATCH: &str = "窗口布局变化、标题不匹配或无法识别，本次没有保存。";

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scope {
    pub app_id: String,
    profiles: Vec<Profile>,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Profile {
    window_class: String,
    width: u32,
    height: u32,
    title: Value,
    content: Value,
    allowed_titles: Vec<String>,
}

impl Scope {
    fn valid(&self) -> bool {
        let mut layouts = HashSet::new();
        (3..=200).contains(&self.app_id.len()) && self.app_id.as_bytes()[0].is_ascii_alphanumeric()
        && self.app_id.bytes().all(|b|b.is_ascii_alphanumeric()||b".-".contains(&b))
        && (1..=8).contains(&self.profiles.len()) && self.profiles.iter().all(|p|{
            let Some((x,y,w,h))=region(&p.content,p.width,p.height) else{return false;};
            let Some((a,b,c,d))=region(&p.title,p.width,p.height) else{return false;};
            p.window_class=="selected-window" && p.width<=1920 && p.height<=1920
                && layouts.insert((p.width,p.height)) && a>=x && b>=y && a+c<=x+w && b+d<=y+h
                && (1..=20).contains(&p.allowed_titles.len()) && p.allowed_titles.iter().all(|s|
                    s.trim()==s && !s.is_empty() && !s.contains('…') && !s.contains("...") && s.encode_utf16().count()<=200 && !s.chars().any(|c|
                        c.is_control() || matches!(c,'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')))
        })
    }
    pub(crate) fn parse(value: &Value) -> crate::Result<Vec<Self>> {
        if value.as_array().is_none_or(|a| a.len() > 8) || value.to_string().len() > 64 * 1024 {
            return Err(BAD_SCOPE.into());
        }
        let scopes: Vec<Self> = serde_json::from_value(value.clone()).map_err(|_| BAD_SCOPE)?;
        let mut seen = HashSet::new();
        if scopes.iter().all(|s| s.valid() && seen.insert(&s.app_id)) {
            Ok(scopes)
        } else {
            Err(BAD_SCOPE.into())
        }
    }
    pub(crate) fn description(&self) -> String {
        self.profiles
            .iter()
            .map(|p| {
                format!(
                    "{} × {}  ·  内容 {}  ·  标题 {}\n{}",
                    p.width,
                    p.height,
                    p.content,
                    p.title,
                    p.allowed_titles.join("、")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn process(
        &self,
        shot: Shot,
        language: &str,
        mut recognize: impl FnMut(&[u8], &str) -> Option<String>,
    ) -> Option<(Picture, String)> {
        if !self.valid() || self.app_id != shot.app_id {
            return None;
        }
        validate_image(&shot.png).ok()?;
        let image = ::image::load_from_memory_with_format(&shot.png, ImageFormat::Png).ok()?;
        let p = self.profiles.iter().find(|p| {
            p.width == image.width()
                && p.height == image.height()
                && shot.width == p.width as usize
                && shot.height == p.height as usize
        })?;
        let header = crop(&image, &p.title)?;
        let title = recognize(&header, language)?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !p.allowed_titles.contains(&title) {
            return None;
        }
        // An overly narrow calibration can turn one conversation's name
        // into another permitted prefix. Re-read the entire row inside
        // the approved content area before processing any of its body.
        let (x, _, width, _) = region(&p.content, p.width, p.height)?;
        let (left, y, w, height) = region(&p.title, p.width, p.height)?;
        if left != x || w != width {
            let row = crop(&image, &json!({"x":x,"y":y,"width":width,"height":height}))?;
            let full = recognize(&row, language)?;
            if !full.split_whitespace().eq(title.split_whitespace()) {
                return None;
            }
        }
        let bytes = crop(&image, &p.content)?;
        let text = recognize(&bytes, language)
            .filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 24000)?;
        Some((
            Picture {
                hash: hash(&bytes),
                bytes,
                text: Zeroizing::new(text),
            },
            title,
        ))
    }
    pub(crate) fn prepare(
        &self,
        shot: Shot,
        language: &str,
        binding: &str,
        request: String,
        revision: u64,
    ) -> crate::Result<Prepared> {
        let name = shot.name.clone();
        let (picture, title) = self
            .process(shot, language, vision::recognize)
            .ok_or(MISMATCH)?;
        Ok(Prepared {
            id: request,
            revision,
            picture: Ok(picture),
            origin: Some(json!({
                "app_id":self.app_id,"app_name":name,"conversation_title":title,"binding_id":binding,"origin":"fixed_window"
            })),
        })
    }
}
fn crop(image: &DynamicImage, r: &Value) -> Option<Zeroizing<Vec<u8>>> {
    let (x, y, w, h) = region(r, image.width(), image.height())?;
    let mut bytes = Zeroizing::new(Vec::new());
    image
        .crop_imm(x, y, w, h)
        .write_to(&mut Cursor::new(&mut *bytes), ImageFormat::Png)
        .ok()?;
    validate_image(&bytes).ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope() -> Value {
        json!([{"app_id":"org.example.Chat","profiles":[{"window_class":"selected-window","width":20,"height":20,
        "content":{"x":5,"y":2,"width":15,"height":18},"title":{"x":7,"y":3,"width":10,"height":3},"allowed_titles":["目标群"]}]}])
    }
    fn shot() -> Shot {
        let mut img = ::image::RgbImage::new(20, 20);
        for y in 0..20 {
            for x in 0..5 {
                img.put_pixel(x, y, ::image::Rgb([255, 0, 0]));
            }
        }
        let mut png = Zeroizing::new(Vec::new());
        img.write_to(&mut Cursor::new(&mut *png), ImageFormat::Png)
            .unwrap();
        Shot {
            png,
            app_id: "org.example.Chat".into(),
            name: "Chat".into(),
            width: 20,
            height: 20,
        }
    }
    #[test]
    fn changed_app_or_title_cannot_leak_another_chat_or_the_sidebar() {
        let p = Scope::parse(&scope()).unwrap().remove(0);
        let mut other = shot();
        other.app_id = "org.other".into();
        assert!(p.process(other, "en-US", |_, _| panic!()).is_none());
        for mismatch in ["目标群二", "目 标群", "其他"] {
            let mut reads = 0;
            assert!(
                p.process(shot(), "zh-Hans", |_, _| {
                    reads += 1;
                    Some(mismatch.into())
                })
                .is_none()
            );
            assert_eq!(reads, 1);
        }
        let (result, _) = p
            .process(shot(), "zh-Hans", |data, _| {
                let img = ::image::load_from_memory(data).unwrap().to_rgb8();
                assert!(img.pixels().all(|v| v[0] == 0));
                Some(
                    if matches!(img.dimensions(), (10 | 15, 3)) {
                        "目标群"
                    } else {
                        "消息内容"
                    }
                    .into(),
                )
            })
            .unwrap();
        assert_eq!(
            ::image::load_from_memory(&result.bytes)
                .unwrap()
                .to_rgb8()
                .dimensions(),
            (15, 18)
        );
        assert_eq!(&*result.text, "消息内容");
    }
    #[test]
    fn truncated_header_is_not_a_match_for_a_shorter_conversation() {
        let p = Scope::parse(&scope()).unwrap().remove(0);
        let mut reads = 0;
        assert!(
            p.process(shot(), "zh-Hans", |data, _| {
                reads += 1;
                match ::image::load_from_memory(data)
                    .unwrap()
                    .to_rgb8()
                    .dimensions()
                {
                    (10, 3) => Some("目标群".into()),
                    (15, 3) => Some("目标群二".into()),
                    _ => panic!("must not process the body"),
                }
            })
            .is_none()
        );
        assert_eq!(reads, 2);
        for clipped in ["目标群…", "目标群..."] {
            let mut profile = scope();
            profile[0]["profiles"][0]["allowed_titles"] = json!([clipped]);
            assert!(Scope::parse(&profile).is_err());
        }
    }
    #[test]
    fn no_fallback_on_overlapping_layouts_or_title_outside_the_crop() {
        let mut data = scope();
        let extra = data[0]["profiles"][0].clone();
        data[0]["profiles"][0]["title"]["x"] = json!(0);
        assert!(Scope::parse(&data).is_err());
        let mut data = scope();
        data[0]["profiles"].as_array_mut().unwrap().push(extra);
        assert!(Scope::parse(&data).is_err());
    }
}
