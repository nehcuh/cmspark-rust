use super::{
    CLOSED, Error, MISSING, OptionalExtension, Result, STORAGE, Store, UNAVAILABLE, Uuid, Value,
    failure, fields, json, params, request_id, utc_now,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::digest::{SHA256, digest};
use std::io::Cursor;
use zeroize::Zeroizing;
#[cfg(target_os = "macos")]
pub(crate) mod scope;
#[cfg(target_os = "macos")]
mod vision;

const BAD: Error = Error(
    "INVALID_IMAGE",
    "仅支持完整的静态 PNG，每张不超过 6 MiB、8192 像素单边和 16777216 总像素。",
);
const NO_TEXT: Error = Error(
    "OCR_UNAVAILABLE",
    "截图已保存在本机，未获取有效文字。请打开来源，手动整理待办。",
);

pub(crate) struct Import {
    id: String,
    revision: u64,
    language: String,
    encoded: Zeroizing<String>,
}
struct Picture {
    bytes: Zeroizing<Vec<u8>>,
    hash: String,
    text: Zeroizing<String>,
}
pub(crate) struct Prepared {
    id: String,
    revision: u64,
    picture: Result<Picture>,
    origin: Option<Value>,
}

/// A local review has no database effect until the user accepts the title.
pub(crate) struct MiniTodo {
    picture: Picture,
    revision: u64,
}

impl MiniTodo {
    pub(crate) fn prepare(
        bytes: Zeroizing<Vec<u8>>,
        revision: u64,
        language: &str,
    ) -> crate::Result<Self> {
        #[cfg(target_os = "macos")]
        {
            Self::read(bytes, revision, language, vision::recognize)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::read(bytes, revision, language, |_, _| None)
        }
    }

    pub(super) fn read(
        bytes: Zeroizing<Vec<u8>>,
        revision: u64,
        language: &str,
        ocr: impl FnOnce(&[u8], &str) -> Option<String>,
    ) -> crate::Result<Self> {
        let picture = decode_png(bytes, language, ocr).map_err(|e| e.1)?;
        Ok(Self { picture, revision })
    }

    pub(crate) fn png(&self) -> &[u8] {
        &self.picture.bytes
    }
    pub(crate) fn text(&self) -> &str {
        &self.picture.text
    }

    pub(crate) fn save(&self, store: &Store, title: &str) -> crate::Result<()> {
        self.commit(store, title).map_err(|e| e.1.into())
    }

    fn commit(&self, store: &Store, title: &str) -> Result<()> {
        let tx = store.db.unchecked_transaction()?;
        store.ensure_activity_revision(self.revision)?;
        store.expire_sources()?;
        let (source, _) = store.save_activity_picture(&tx, &self.picture, None)?;
        // Reusing a hash may find an older scan in another language. Never
        // attach unreviewed text (or different bytes) to a new personal task.
        let same: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM panel_activity_images
             WHERE id=? AND transcript=? AND image=?)",
            params![source, self.text(), self.png()],
            |r| r.get(0),
        )?;
        if !same {
            return Err(Error(
                "SOURCE_CHANGED",
                "此截图已有其他识别结果，请重新框选或在个人待办中核对来源。",
            ));
        }
        let revision: u64 =
            tx.query_row("SELECT revision FROM panel_activity", [], |r| r.get(0))?;
        let request = json!({
            "source_id": source, "expected_revision": revision,
            "task": {"title": title, "owner": "我"}
        });
        store.change_todo("todo.create", &request)?;
        store.bump_activity()?;
        store.activity_state()?;
        tx.commit()?;
        Ok(())
    }
}

fn hash(bytes: &[u8]) -> String {
    hex::encode(digest(&SHA256, bytes).as_ref())
}

fn validate_image(bytes: &[u8]) -> Result<()> {
    if bytes.len() > 6 * 1024 * 1024 || !bytes.ends_with(b"\x00\x00\x00\x00IEND\xaeB\x60\x82") {
        return Err(BAD);
    }
    let mut input = Cursor::new(bytes);
    let mut decoder = png::Decoder::new(&mut input);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    decoder.set_limits(png::Limits {
        bytes: 96 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().map_err(|_| BAD)?;
    let info = reader.info();
    if info.width > 8192
        || info.height > 8192
        || info.width * info.height > 16_777_216
        || info.animation_control.is_some()
    {
        return Err(BAD);
    }
    let size = reader
        .output_buffer_size()
        .filter(|s| *s <= 64 * 1024 * 1024)
        .ok_or(BAD)?;
    let mut buffer = Zeroizing::new(vec![0; size]);
    reader.next_frame(&mut buffer).map_err(|_| BAD)?;
    reader.finish().map_err(|_| BAD)?;
    if input.position() != bytes.len() as u64 {
        return Err(BAD);
    }
    Ok(())
}

fn decode_png(
    bytes: Zeroizing<Vec<u8>>,
    language: &str,
    ocr: impl FnOnce(&[u8], &str) -> Option<String>,
) -> Result<Picture> {
    validate_image(&bytes)?;
    let text = ocr(&bytes, language)
        .filter(|v| !v.trim().is_empty() && v.encode_utf16().count() <= 24000)
        .unwrap_or_default();
    Ok(Picture {
        hash: hash(&bytes),
        bytes,
        text: Zeroizing::new(text),
    })
}

impl Import {
    pub(super) fn decode(self, ocr: impl FnOnce(&[u8], &str) -> Option<String>) -> Prepared {
        let picture = (|| {
            let bytes = Zeroizing::new(STANDARD.decode(self.encoded.as_bytes()).map_err(|_| BAD)?);
            decode_png(bytes, &self.language, ocr)
        })();
        Prepared {
            id: self.id,
            revision: self.revision,
            picture,
            origin: None,
        }
    }

    pub(crate) fn prepare(self) -> Prepared {
        #[cfg(target_os = "macos")]
        return self.decode(vision::recognize);
        #[cfg(not(target_os = "macos"))]
        self.decode(|_, _| None)
    }
}

impl Store {
    pub(crate) fn activity_import(&self, m: &Value) -> std::result::Result<Import, Value> {
        self.import_for_review(m, false)
    }
    pub(crate) fn import_for_review(
        &self,
        m: &Value,
        review: bool,
    ) -> std::result::Result<Import, Value> {
        let start = || -> Result<Import> {
            let id = request_id(m)?;
            if m["type"] != "activity.import"
                || m.get("expected_model_target").is_some() != review
                || (if review {
                    m["once"] != true
                } else {
                    m.get("once").is_some()
                })
            {
                return Err(UNAVAILABLE);
            }
            fields(
                m,
                &[
                    "type",
                    "id",
                    "image_base64",
                    "once",
                    "expected_model_target",
                ],
            )?;
            let encoded = m["image_base64"]
                .as_str()
                .filter(|s| (4..=8388608).contains(&s.len()) && s.len().is_multiple_of(4))
                .ok_or(BAD)?;
            let (revision, language) =
                self.db
                    .query_row("SELECT revision,language FROM panel_activity", [], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })?;
            Ok(Import {
                id: id.to_owned(),
                revision,
                language,
                encoded: Zeroizing::new(encoded.to_owned()),
            })
        };
        start().map_err(|e| failure(request_id(m).unwrap_or(""), e))
    }

    pub(crate) fn finish_activity_import(
        &self,
        pending: Prepared,
        current: impl Fn() -> bool,
    ) -> Value {
        let id = pending.id;
        let accept = || -> Result<Value> {
            if !current() {
                return Err(CLOSED);
            }
            let picture = pending.picture?;
            let tx = self.db.unchecked_transaction()?;
            self.ensure_activity_revision(pending.revision)?;
            self.expire_sources()?;
            let (source, read) =
                self.save_activity_picture(&tx, &picture, pending.origin.as_ref())?;
            let mut response = if read {
                json!({"type":"activity.result","id":id,"ok":true})
            } else {
                failure(&id, NO_TEXT)
            };
            response["source_id"] = json!(source);
            response["state"] = self.activity_state()?;
            if !current() {
                return Err(CLOSED);
            }
            tx.commit()?;
            Ok(response)
        };
        accept().unwrap_or_else(|error| failure(&id, error))
    }

    fn save_activity_picture(
        &self,
        tx: &rusqlite::Transaction<'_>,
        picture: &Picture,
        origin: Option<&Value>,
    ) -> Result<(String, bool)> {
        let existing: Option<(String, bool)> = tx
            .query_row(
                "SELECT id,transcript<>'' FROM panel_activity_images WHERE hash=?",
                [&picture.hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(if let Some(pair) = existing {
            pair
        } else {
            let source = Uuid::new_v4().to_string();
            let read = !picture.text.is_empty();
            let captured = utc_now();
            let recognition = if read {
                json!({"status":"saved","reason":"本机文字已识别，请核对后录入待办。"})
            } else {
                json!({"status":"failed","code":NO_TEXT.0,"reason":NO_TEXT.1,"completed_at":captured})
            };
            let n = tx.execute(
                "INSERT INTO panel_activity_images VALUES (?,?,?,?,?,?)",
                params![
                    source,
                    captured,
                    picture.hash,
                    picture.bytes.as_slice(),
                    picture.text.as_str(),
                    recognition.to_string()
                ],
            )?;
            if n != 1 {
                return Err(STORAGE);
            }
            if let Some(details) = origin {
                tx.execute(
                    "INSERT INTO panel_activity_window_source(source,details) VALUES (?,?)",
                    params![source, details.to_string()],
                )?;
            }
            self.prune_sources()?;
            self.bump_activity()?;
            (source, read)
        })
    }

    pub(super) fn activity_sources(&self) -> Result<Vec<Value>> {
        let mut stmt=self.db.prepare("SELECT id,captured,hash,length(image),recognition,details FROM panel_activity_images LEFT JOIN panel_activity_window_source ON source=id ORDER BY captured DESC,panel_activity_images.rowid DESC")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, usize>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?;
        rows.map(|item|{
            let (id,time,hash,bytes,raw,details)=item?;
            let result:Value=serde_json::from_str(&raw).map_err(|_|STORAGE)?;
            let mut source=json!({"id":id,"captured_at":time,"app_id":"manual.screenshot","app_name":"用户导入截图（应用未核实）",
                "window_title":"","origin":"manual_import","sha256":hash,"bytes":bytes,"recognition":result});
            if let Some(raw)=details {
                let meta:Value=serde_json::from_str(&raw).map_err(|_|STORAGE)?;
                for key in ["app_id","app_name","binding_id","conversation_title","origin"] {source[key]=meta[key].clone();}
            }
            Ok(source)
        }).collect()
    }

    pub(super) fn activity_source(&self, id: &str) -> Result<Value> {
        let mut source = self
            .activity_sources()?
            .into_iter()
            .find(|s| s["id"] == id)
            .ok_or(MISSING)?;
        let (bytes,text):(Vec<u8>,String)=self.db.query_row("SELECT image,transcript FROM panel_activity_images WHERE id=? AND length(image)<=6291456",
            [id],|r|Ok((r.get(0)?,r.get(1)?)))?;
        if hash(&bytes) != source["sha256"] {
            return Err(STORAGE);
        }
        source["ocr_text"] = Value::String(text);
        source["image_data_url"] =
            Value::String(format!("data:image/png;base64,{}", STANDARD.encode(bytes)));
        Ok(source)
    }

    pub(super) fn activity_quote(&self, id: &str) -> Result<String> {
        let raw: String = self
            .db
            .query_row(
                "SELECT transcript FROM panel_activity_images WHERE id=?",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(MISSING)?;
        let mut remaining = 2000usize;
        Ok(raw
            .chars()
            .take_while(|c| {
                let Some(next) = remaining.checked_sub(c.len_utf16()) else {
                    return false;
                };
                remaining = next;
                true
            })
            .collect())
    }

    pub(super) fn expire_sources(&self) -> Result<()> {
        let removed = self.db.execute(
            "DELETE FROM panel_activity_images WHERE captured <= (
                SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now', '-' || days || ' days') FROM panel_activity
            )", []
        )?;
        if removed > 0 {
            self.clear_evidence()?;
            self.bump_activity()?;
        }
        Ok(())
    }

    pub(super) fn prune_sources(&self) -> Result<()> {
        self.expire_sources()?;
        let removed = self.db.execute(
            "DELETE FROM panel_activity_images WHERE id IN (
            SELECT id FROM (
              SELECT id,row_number() OVER w AS n,
              sum(length(image)) OVER w AS total FROM panel_activity_images
              WINDOW w AS (ORDER BY captured DESC,rowid DESC)
            ) CROSS JOIN panel_activity
            WHERE total>mb*1048576 OR n>2000)",
            [],
        )?;
        if removed > 0 {
            self.clear_evidence()?;
            self.bump_activity()?;
        }
        Ok(())
    }

    pub(super) fn clear_evidence(&self) -> Result<()> {
        self.db.execute("DELETE FROM panel_todo_drafts WHERE NOT EXISTS(SELECT 1 FROM panel_activity_images i WHERE i.id=source)",[])?;
        self.db.execute(
            "UPDATE panel_personal_todos SET data=json_set(data,'$.evidence.quote','',
          '$.revision',json_extract(data,'$.revision')+1)
          WHERE json_extract(data,'$.evidence.quote')<>'' AND NOT EXISTS
         (SELECT 1 FROM panel_activity_images WHERE id=json_extract(data,'$.evidence.source_id'))",
            [],
        )?;
        Ok(())
    }
}

#[cfg(any(test, target_os = "macos"))]
fn region(rect: &Value, width: u32, height: u32) -> Option<(u32, u32, u32, u32)> {
    fields(rect, &["x", "y", "width", "height"]).ok()?;
    let part = |k: &str| u32::try_from(rect[k].as_u64()?).ok();
    let (x, y, w, h) = (part("x")?, part("y")?, part("width")?, part("height")?);
    (w > 0 && h > 0 && x.checked_add(w)? <= width && y.checked_add(h)? <= height)
        .then_some((x, y, w, h))
}

#[cfg(target_os = "macos")]
pub(crate) fn preview_ocr(m: &Value) -> Option<String> {
    fields(m, &["type", "id", "image_base64", "rect", "ocr_language"]).ok()?;
    let lang = m["ocr_language"]
        .as_str()
        .filter(|l| matches!(*l, "zh-Hans" | "zh-Hant" | "en-US"))?;
    let encoded = m["image_base64"]
        .as_str()
        .filter(|s| (4..=8388608).contains(&s.len()))?;
    let png = Zeroizing::new(STANDARD.decode(encoded).ok()?);
    validate_image(&png).ok()?;
    let pixels = ::image::load_from_memory_with_format(&png, ::image::ImageFormat::Png).ok()?;
    let (x, y, w, h) = region(&m["rect"], pixels.width(), pixels.height())?;
    let mut crop = Zeroizing::new(Vec::new());
    pixels
        .crop_imm(x, y, w, h)
        .write_to(&mut Cursor::new(&mut *crop), ::image::ImageFormat::Png)
        .ok()?;
    let text = vision::recognize(&crop, lang)?;
    let title = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!title.is_empty() && title.encode_utf16().count() <= 200).then_some(title)
}

#[cfg(test)]
#[test]
fn preview_rejects_overflow_out_of_frame_and_empty_crops() {
    let rect = |x: i64, w: u64| json!({"x":x,"y":2,"width":w,"height":8});
    assert_eq!(region(&rect(3, 7), 10, 10), Some((3, 2, 7, 8)));
    for r in [
        rect(-1, 1),
        rect(3, 8),
        rect(3, 0),
        rect(3, u32::MAX.into()),
        rect(0, u64::MAX),
    ] {
        assert!(region(&r, 10, 10).is_none());
    }
    assert!(region(&rect(3, 7), 10, 9).is_none());
}

pub(crate) fn checked_png(encoded: &str) -> Option<Zeroizing<Vec<u8>>> {
    if !(4..=8_388_608).contains(&encoded.len()) {
        return None;
    }
    let png = Zeroizing::new(STANDARD.decode(encoded).ok()?);
    validate_image(&png).ok()?;
    Some(png)
}

#[cfg(target_os = "macos")]
pub(crate) fn read_png(png: &[u8], language: &str) -> Option<String> {
    vision::recognize(png, language).filter(|s| !s.trim().is_empty() && s.len() <= 128 * 1024)
}
