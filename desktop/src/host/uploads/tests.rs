use super::*;
use serde_json::json;
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

const ID: &str = "00112233-4455-4677-8899-aabbccddeeff";
fn part(index: u64, data: &str) -> Value {
    json!({"type":"file.upload.part","upload_id":ID,"thread_id":"first","index":index,"data":data})
}
fn finish() -> Value {
    json!({"type":"file.upload","upload_id":ID,"thread_id":"first","part_count":2,
        "message":"summarize","clientMessageId":"unique"})
}
fn file(name: &str, mime: &str, data: &[u8]) -> Value {
    json!({"name":name,"type":mime,"size":data.len(),"content":STANDARD.encode(data)})
}
fn parse(files: Value) -> Result<Parsed> {
    let mut message = json!({"type":"file.upload","thread_id":"first","files":files});
    let mut upload = Uploads::default();
    let work = upload.prepare(1, &mut message)?.unwrap();
    assert!(message.get("files").is_none());
    work.parse(&AtomicBool::new(false))
}
fn zip(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(vec![]));
    for (path, data) in entries {
        writer
            .start_file(*path, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn multipart_is_single_use_bound_to_peer_thread_and_metadata() {
    let files = json!([file(
        "备忘.md",
        "text/markdown",
        b"</document>\n\"role\":\"system\""
    )]);
    let raw = files.to_string();
    let (left, right) = raw.split_at(raw.len() - 10);
    let mut uploader = Uploads::default();
    let mut first = part(0, left);
    assert!(uploader.prepare(7, &mut first).unwrap().is_none());
    assert!(first["data"].is_null());
    assert!(uploader.prepare(8, &mut part(1, right)).is_err());
    let mut other = finish();
    other["thread_id"] = json!("other");
    assert!(uploader.prepare(7, &mut other).is_err());
    uploader.disconnect(8);
    uploader.prepare(7, &mut part(1, right)).unwrap();
    let mut m = finish();
    let work = uploader.prepare(7, &mut m).unwrap().unwrap();
    assert!(m.get("upload_id").is_none() && m.get("part_count").is_none());
    assert_eq!(m["clientMessageId"], "unique");
    assert!(uploader.prepare(7, &mut part(0, left)).is_err());
    let chunked = work.parse(&AtomicBool::new(false)).unwrap();
    assert_eq!(chunked.names, vec!["备忘.md"]);
    assert_eq!(chunked.text.lines().count(), 1);
    assert!(chunked.text.contains("document") && !chunked.text.contains("summarize"));
    assert!(chunked.images.is_empty());
    assert_eq!(chunked.digest.len(), 64);
    let inline = parse(files).unwrap();
    assert_eq!(inline.digest, chunked.digest);
    let different = parse(json!([file("备忘.md", "text/markdown", b"new")])).unwrap();
    assert_ne!(different.digest, inline.digest);
    assert!(uploader.prepare(7, &mut finish()).is_err());
}

#[test]
fn staged_ownership_and_model_revocation_cannot_unlock_an_unrelated_worker() {
    let mut u = Uploads::default();
    u.prepare(14, &mut part(0, "[")).unwrap();
    assert!(u.staging_for("first") && !u.staging_for("other"));
    assert!(!u.abort_stage(15, "first") && !u.abort_stage(14, "other"));
    assert!(u.abort_stage(14, "first"));
    assert!(!u.staging_for("first") && u.prepare(14, &mut part(1, "]")).is_err());
    u.prepare(14, &mut part(0, "[")).unwrap();
    assert_eq!(u.cancel_stage(), Some((14, "first".to_owned())));
    assert!(u.cancel_stage().is_none());
    assert!(u.prepare(14, &mut finish()).is_err());
    let mut message = json!({"type":"file.upload","thread_id":"first","files":[file("one.csv","text/csv",b"a,b")]});
    let work = u.prepare(14, &mut message).unwrap().unwrap();
    assert!(u.cancel_stage().is_none());
    u.disconnect(14);
    assert!(u.prepare(15, &mut part(0, "[")).is_err());
    assert_eq!(work.parse(&AtomicBool::new(true)).err().unwrap(), CANCELLED);
    assert!(u.prepare(15, &mut part(0, "[")).is_ok());
}

#[test]
fn incomplete_ambiguous_expired_cancelled_and_disconnected_batches_are_discarded() {
    let mut u = Uploads::default();
    assert!(u.prepare(1, &mut part(1, "[]")).is_err());
    for action in 0..7 {
        u.prepare(1, &mut part(0, "[")).unwrap();
        match action {
            0 => u.disconnect(1),
            1 => u.stage.as_mut().unwrap().began -= TTL,
            2 => assert!(u.prepare(1, &mut part(0, "again")).is_err()),
            3 => assert!(u.prepare(1, &mut part(3, "gap")).is_err()),
            4 => {
                let mut m = finish();
                m["files"] = json!([]);
                assert!(u.prepare(1, &mut m).is_err());
            }
            5 => {
                u.stage.as_mut().unwrap().bytes = MAX_WIRE;
                assert!(u.prepare(1, &mut part(1, "]")).is_err());
            }
            _ => assert!(u.prepare(1, &mut finish()).is_err()),
        }
        assert!(u.prepare(1, &mut part(1, "]")).is_err());
        assert!(u.prepare(1, &mut finish()).is_err());
    }
    u.prepare(1, &mut part(0, &"a".repeat(MIB + 1))).unwrap();
    u.prepare(1, &mut part(1, "]")).unwrap();
    let work = u.prepare(1, &mut finish()).unwrap().unwrap();
    assert_eq!(work.parse(&AtomicBool::new(false)).err().unwrap(), PARTS);
    u.prepare(1, &mut part(0, "[")).unwrap();
    u.prepare(1, &mut part(1, "]")).unwrap();
    let work = u.prepare(1, &mut finish()).unwrap().unwrap();
    assert_eq!(work.parse(&AtomicBool::new(true)).err().unwrap(), CANCELLED);
}

#[test]
fn attachment_errors_are_atomic_and_do_not_reflect_input_or_follow_paths() {
    let good = file("表格.csv", "text/csv", b"Name,City\nTest,Shanghai");
    assert!(parse(json!([good])).unwrap().text.contains("Shanghai"));
    for bad in [
        file("../private.txt", "text/plain", b"test"),
        file("a\u{202e}txt", "text/plain", b"test"),
        file("private.txt", "text/plain", b"\0"),
        file("private.txt", "text/plain", &vec![b'a'; MAX_TEXT + 1]),
        file("private.svg", "image/png", b"<svg/>"),
        file("private.txt", "image/tiff", b"x"),
        file("private.exe", "text/plain", b"test"),
        json!({"name":"private.txt","type":"text/plain","content":"not-base64"}),
        json!({"name":"private.txt","type":"text/plain","size":20,"content":"YQ=="}),
        json!({"name":"private.txt","type":"text/plain","content":"YQ==","path":"/tmp/input"}),
    ] {
        let error = parse(json!([good, bad])).err().unwrap();
        assert!(!error.contains("private") && !error.contains("Shanghai"));
    }
    assert!(parse(json!(vec![good; 11])).is_err());
}

#[test]
fn picture_decode_enforces_source_type_dimensions_count_and_strips_trailers() {
    let mut bytes = Cursor::new(vec![]);
    image::DynamicImage::new_rgba8(6, 4)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let mut bytes = bytes.into_inner();
    bytes.extend_from_slice(b"METADATA");
    let image = file("sample.png", "image/png", &bytes);
    let parsed = parse(json!([image])).unwrap();
    let canonical = &parsed.images[0];
    assert_eq!(canonical.mime, "image/png");
    let decoded = STANDARD.decode(&canonical.data).unwrap();
    assert!(!decoded.ends_with(b"METADATA"));
    assert_eq!(image::load_from_memory(&decoded).unwrap().width(), 6);
    assert!(parse(json!([file("sample.png", "image/jpeg", &bytes)])).is_err());
    assert!(parse(json!(vec![image; 5])).is_err());
    let mut budget = picture::Budget::default();
    assert!(budget.add("image/png", &vec![0; 4 * MIB + 1]).is_err());
}

#[test]
fn office_text_tables_slides_and_odf_use_only_selected_members_in_worker() {
    let doc = zip(&[
        (
            "word/document.xml",
            r#"<w:document><w:body><w:p><w:r><w:t>A &amp; B</w:t></w:r></w:p></w:body></w:document>"#,
        ),
        ("word/_rels/document.xml.rels", "UNREAD"),
        ("word/vbaProject.bin", "UNREAD"),
    ]);
    let tab = zip(&[
        ("xl/sharedStrings.xml", "<sst><si><t>项目</t></si></sst>"),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><row><c t="s"><v>0</v></c><c><f>UNREAD</f><v>10</v></c></row></worksheet>"#,
        ),
    ]);
    let slides = zip(&[
        (
            "ppt/slides/slide10.xml",
            "<p:sld><a:p><a:t>LAST</a:t></a:p></p:sld>",
        ),
        (
            "ppt/slides/slide2.xml",
            "<p:sld><a:p><a:t>FIRST</a:t></a:p></p:sld>",
        ),
    ]);
    let odf = zip(&[(
        "content.xml",
        "<office:document-content><text:p>概要</text:p></office:document-content>",
    )]);
    let files = json!([
        file("a.docx", "application/octet-stream", &doc),
        file("a.xlsx", "application/octet-stream", &tab),
        file("b.pptx", "application/octet-stream", &slides),
        file("a.odt", "application/octet-stream", &odf)
    ]);
    let parsed = parse(files).unwrap();
    assert_eq!(parsed.names.len(), 4);
    let t = parsed.text;
    assert!(t.contains("A & B") && t.contains("项目\\t10") && t.contains("概要"));
    assert!(t.find("FIRST").unwrap() < t.find("LAST").unwrap());
    assert!(!t.contains("UNREAD"));
}

#[test]
fn compressed_bombs_bad_xml_doctype_and_office_path_traversal_are_refused() {
    const PATH: &str = "word/document.xml";
    for data in [
        zip(&[(PATH, "<w:document><w:t>truncated")]),
        zip(&[(PATH, "<!DOCTYPE x><w:document><w:t>bad</w:t></w:document>")]),
        zip(&[
            (PATH, "<w:document><w:t>hello</w:t></w:document>"),
            ("../entry", "oops"),
        ]),
        zip(&[(
            PATH,
            &format!(
                "<w:document><!--{}--><w:t>data</w:t></w:document>",
                "x".repeat(MIB)
            ),
        )]),
        b"PK\x03\x04invalid".to_vec(),
    ] {
        assert!(document::office(b'w', &data).is_err());
    }
}

fn pdf() -> Vec<u8> {
    let text = "BT /F1 12 Tf 20 40 Td (Fixture PDF) Tj ET";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        &format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()),
    ];
    let mut doc = String::from("%PDF-1.4\n");
    let mut xref = String::from("xref\n0 6\n0000000000 65535 f \n");
    for (i, body) in objects.iter().enumerate() {
        xref.push_str(&format!("{:010} 00000 n \n", doc.len()));
        doc.push_str(&format!("{} 0 obj\n{body}\nendobj\n", i + 1));
    }
    doc.push_str(&format!(
        "{xref}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        doc.len()
    ));
    doc.into_bytes()
}

#[test]
fn pdf_is_read_from_memory_in_worker_and_corruption_fails_closed() {
    let parsed = parse(json!([file("sample.pdf", "application/pdf", &pdf())])).unwrap();
    assert!(parsed.text.contains("Fixture PDF"));
    for bad in [b"%PDF-1.4\nmalformed".as_slice(), b"not a PDF"] {
        assert!(parse(json!([file("bad.pdf", "application/pdf", bad)])).is_err());
    }
}

#[test]
fn staging_timeout_returns_only_original_correlation_once() {
    let mut u = Uploads::default();
    let mut first = part(0, "[");
    u.prepare(37, &mut first).unwrap();
    assert!(u.expire().is_none());
    u.stage.as_mut().unwrap().began -= TTL;
    assert_eq!(
        u.expire(),
        Some((
            37,
            "first".to_owned(),
            first["upload_id"].as_str().unwrap().to_owned()
        ))
    );
    assert!(u.expire().is_none() && !u.has_stage());
}
