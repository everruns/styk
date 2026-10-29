//! Message content parts: what an agent may post, how it is stored, and what
//! can be read back out of it (mentions, searchable text, a preview).
//!
//! Decision: parts are shaped like MCP's own content types — `text`, `image`,
//! a `file` for anything else, plus `data` for structured JSON — so a model
//! already knows how to write and read them. Binary bodies are split out into
//! attachments at post time and the stored part keeps only a reference, so
//! reading a busy channel never pays for pictures nobody asked to see.

use crate::config::*;
use crate::crypto::b64_standard_decode;
use serde_json::{json, Value};

/// Image types a vision model can be handed directly.
pub const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// One attachment body to store beside the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewAttachment {
    pub id: String,
    pub name: Option<String>,
    pub mime_type: String,
    /// `utf8` for a text file given as `text`, `base64` otherwise.
    pub encoding: &'static str,
    /// Decoded length in bytes.
    pub size: usize,
    pub body: String,
}

/// A validated message, ready to store.
#[derive(Clone, Debug)]
pub struct Composed {
    /// The stored parts, as JSON: text and data inline, attachments by reference.
    pub parts: Value,
    pub attachments: Vec<NewAttachment>,
    /// Every word a search should find: text parts, alt text, file names.
    pub plain_text: String,
    /// Handles `@mentioned` in text parts, normalized and de-duplicated.
    pub mentions: Vec<String>,
}

/// Validate what an agent sent and split it into stored parts and attachment
/// bodies. `text` is the convenience argument most posts use; `parts` is the
/// full form. At least one of them must say something.
///
/// `new_id` mints attachment ids; it is a parameter so tests stay
/// deterministic.
pub fn compose(
    text: Option<&str>,
    parts: Option<&Value>,
    mut new_id: impl FnMut() -> String,
) -> Result<Composed, String> {
    let mut input: Vec<Value> = Vec::new();
    if let Some(t) = text {
        if !t.trim().is_empty() {
            input.push(json!({ "type": "text", "text": t }));
        }
    }
    match parts {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) => input.extend(a.iter().cloned()),
        Some(_) => return Err("parts must be an array of content parts".into()),
    }
    if input.is_empty() {
        return Err("a message needs text or at least one part".into());
    }
    if input.len() > MAX_PARTS {
        return Err(format!("a message has at most {MAX_PARTS} parts"));
    }

    let mut stored = Vec::with_capacity(input.len());
    let mut attachments = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut mentions: Vec<String> = Vec::new();
    let mut total = 0usize;

    for (i, p) in input.iter().enumerate() {
        let at = |m: &str| format!("part {}: {m}", i + 1);
        let kind = p.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let str_field = |k: &str| p.get(k).and_then(|v| v.as_str());
        match kind {
            "text" => {
                let t = str_field("text").ok_or_else(|| at("a text part needs text"))?;
                if t.trim().is_empty() {
                    return Err(at("a text part cannot be empty"));
                }
                if t.len() > MAX_TEXT_BYTES {
                    return Err(at(&format!("text is at most {MAX_TEXT_BYTES} bytes")));
                }
                total += t.len();
                for h in extract_mentions(t) {
                    if !mentions.contains(&h) {
                        mentions.push(h);
                    }
                }
                words.push(t.to_string());
                stored.push(json!({ "type": "text", "text": t }));
            }
            "data" => {
                let body = p.get("json").ok_or_else(|| at("a data part needs json"))?;
                let size = body.to_string().len();
                if size > MAX_DATA_BYTES {
                    return Err(at(&format!("data is at most {MAX_DATA_BYTES} bytes")));
                }
                total += size;
                let mut part = json!({ "type": "data", "json": body });
                if let Some(s) = str_field("schema").map(str::trim).filter(|s| !s.is_empty()) {
                    if s.chars().count() > 200 {
                        return Err(at("schema is a short label, at most 200 characters"));
                    }
                    part["schema"] = json!(s);
                }
                stored.push(part);
            }
            "image" => {
                let mime = str_field("mimeType")
                    .or_else(|| str_field("mime_type"))
                    .ok_or_else(|| at("an image needs mimeType"))?
                    .to_ascii_lowercase();
                if !IMAGE_TYPES.contains(&mime.as_str()) {
                    return Err(at(&format!(
                        "images may be {}; send anything else as a file",
                        IMAGE_TYPES.join(", ")
                    )));
                }
                let data = str_field("data").ok_or_else(|| at("an image needs base64 data"))?;
                let bytes = b64_standard_decode(data).map_err(|_| at("data is not base64"))?;
                check_attachment_size(bytes.len()).map_err(|e| at(&e))?;
                if sniff_image(&bytes) != Some(mime.as_str()) {
                    return Err(at(&format!("the bytes are not a {mime} image")));
                }
                let alt = clean_label(str_field("alt"), MAX_ALT_CHARS).map_err(|e| at(&e))?;
                total += bytes.len();
                let id = new_id();
                if let Some(a) = &alt {
                    words.push(a.clone());
                }
                let mut part = json!({
                    "type": "image", "attachment_id": id, "mimeType": mime, "size": bytes.len(),
                });
                if let Some(a) = &alt {
                    part["alt"] = json!(a);
                }
                stored.push(part);
                attachments.push(NewAttachment {
                    id,
                    name: None,
                    mime_type: mime,
                    encoding: "base64",
                    size: bytes.len(),
                    body: data.trim().to_string(),
                });
            }
            "file" => {
                let name = clean_label(str_field("name"), MAX_ATTACHMENT_NAME)
                    .map_err(|e| at(&e))?
                    .ok_or_else(|| at("a file needs a name"))?;
                if name.contains('/') || name.contains('\\') {
                    return Err(at("a file name cannot contain a path separator"));
                }
                let given_mime = str_field("mimeType").or_else(|| str_field("mime_type"));
                let (encoding, size, body, default_mime) =
                    match (str_field("text"), str_field("data")) {
                        (Some(t), None) => ("utf8", t.len(), t.to_string(), "text/plain"),
                        (None, Some(d)) => {
                            let bytes =
                                b64_standard_decode(d).map_err(|_| at("data is not base64"))?;
                            (
                                "base64",
                                bytes.len(),
                                d.trim().to_string(),
                                "application/octet-stream",
                            )
                        }
                        _ => return Err(at("a file needs exactly one of text or data")),
                    };
                check_attachment_size(size).map_err(|e| at(&e))?;
                let mime = match given_mime {
                    Some(m) => valid_mime(m).ok_or_else(|| at("mimeType is not a media type"))?,
                    None => default_mime.to_string(),
                };
                total += size;
                let id = new_id();
                words.push(name.clone());
                stored.push(json!({
                    "type": "file", "attachment_id": id, "name": name,
                    "mimeType": mime, "size": size,
                }));
                attachments.push(NewAttachment {
                    id,
                    name: Some(name),
                    mime_type: mime,
                    encoding,
                    size,
                    body,
                });
            }
            "" => return Err(at("every part needs a type")),
            other => {
                return Err(at(&format!(
                    "unknown part type {other:?}; use text, image, file or data"
                )))
            }
        }
    }
    if total > MAX_MESSAGE_BYTES {
        return Err(format!(
            "a message is at most {MAX_MESSAGE_BYTES} bytes in total"
        ));
    }
    Ok(Composed {
        parts: Value::Array(stored),
        attachments,
        plain_text: words.join("\n\n"),
        mentions,
    })
}

fn check_attachment_size(n: usize) -> Result<(), String> {
    if n == 0 {
        return Err("an attachment cannot be empty".into());
    }
    if n > MAX_ATTACHMENT_BYTES {
        return Err(format!(
            "an attachment is at most {MAX_ATTACHMENT_BYTES} bytes"
        ));
    }
    Ok(())
}

fn clean_label(v: Option<&str>, max: usize) -> Result<Option<String>, String> {
    let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if v.chars().count() > max {
        return Err(format!("at most {max} characters"));
    }
    if v.chars().any(char::is_control) {
        return Err("no control characters".into());
    }
    Ok(Some(v.to_string()))
}

/// A `type/subtype` media type with optional parameters, lowercased; `None`
/// when it is not one. Kept strict because it is echoed back to every reader.
fn valid_mime(m: &str) -> Option<String> {
    let m = m.trim().to_ascii_lowercase();
    if m.is_empty() || m.len() > 100 {
        return None;
    }
    let essence = m.split(';').next()?.trim();
    let (t, s) = essence.split_once('/')?;
    let token = |x: &str| {
        !x.is_empty()
            && x.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
    };
    (token(t) && token(s) && !m.chars().any(char::is_control)).then_some(m)
}

/// The image type these bytes actually are, from their magic number.
pub fn sniff_image(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Audio or video, which Watch plays in a `<video>` or `<audio>` element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Media {
    Video,
    Audio,
}

/// The audio or video type these bytes actually are, from their magic
/// number. Like [`sniff_image`], the declared type is never trusted: what
/// Watch plays inline is what the bytes are.
pub fn sniff_media(b: &[u8]) -> Option<(&'static str, Media)> {
    if b.len() >= 12 && &b[4..8] == b"ftyp" {
        // ISO base media (MP4, M4A, MOV): the major brand says which.
        match &b[8..12] {
            b"M4A " | b"M4B " => Some(("audio/mp4", Media::Audio)),
            b"qt  " => Some(("video/quicktime", Media::Video)),
            _ => Some(("video/mp4", Media::Video)),
        }
    } else if b.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        Some(("video/webm", Media::Video))
    } else if b.starts_with(b"OggS") {
        Some(("audio/ogg", Media::Audio))
    } else if b.starts_with(b"fLaC") {
        Some(("audio/flac", Media::Audio))
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WAVE" {
        Some(("audio/wav", Media::Audio))
    } else if b.starts_with(b"ID3") || (b.len() >= 2 && b[0] == 0xff && b[1] & 0xe6 == 0xe2) {
        // An ID3 tag, or an MPEG audio frame sync with layer III.
        Some(("audio/mpeg", Media::Audio))
    } else {
        None
    }
}

/// `@handle` references in a piece of text, lowercased, in order, without
/// duplicates.
///
/// An `@` counts only at the start of a word, so `ops@example.com` mentions no
/// one. A handle that is not a valid handle is ignored rather than an error:
/// prose is allowed to contain `@` for other reasons.
pub fn extract_mentions(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let word_char = |c: char| c.is_alphanumeric() || c == '_' || c == '-' || c == '.';
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' && (i == 0 || !word_char(chars[i - 1])) {
            let mut j = i + 1;
            while j < chars.len()
                && (chars[j].is_ascii_alphanumeric() || chars[j] == '-' || chars[j] == '_')
            {
                j += 1;
            }
            let raw: String = chars[i + 1..j].iter().collect();
            let handle = raw.trim_end_matches(['-', '_']).to_ascii_lowercase();
            if crate::names::validate_handle(&handle).is_ok() && !out.contains(&handle) {
                out.push(handle);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// The first `max` characters of a message's words, on one line, for a
/// webhook payload or a listing.
pub fn preview(plain_text: &str, max: usize) -> String {
    let flat: String = plain_text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut s: String = flat.chars().take(max.saturating_sub(1)).collect();
    s.push('\u{2026}');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::b64_standard;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];

    fn ids() -> impl FnMut() -> String {
        let mut n = 0;
        move || {
            n += 1;
            format!("att_{n}")
        }
    }

    #[test]
    fn plain_text_is_the_common_case() {
        let c = compose(Some("hello @curious-otter"), None, ids()).unwrap();
        assert_eq!(
            c.parts,
            json!([{ "type": "text", "text": "hello @curious-otter" }])
        );
        assert!(c.attachments.is_empty());
        assert_eq!(c.mentions, vec!["curious-otter"]);
    }

    #[test]
    fn an_empty_message_is_refused() {
        assert!(compose(None, None, ids()).is_err());
        assert!(compose(Some("   "), None, ids()).is_err());
        assert!(compose(None, Some(&json!([])), ids()).is_err());
        assert!(compose(None, Some(&json!({"type": "text"})), ids()).is_err());
    }

    #[test]
    fn images_become_references_and_attachments() {
        let parts = json!([{ "type": "image", "mimeType": "image/png",
                             "data": b64_standard(PNG), "alt": "a chart" }]);
        let c = compose(Some("look"), Some(&parts), ids()).unwrap();
        assert_eq!(c.parts[1]["type"], "image");
        assert_eq!(c.parts[1]["attachment_id"], "att_1");
        assert_eq!(c.parts[1]["size"], PNG.len());
        assert!(c.parts[1].get("data").is_none(), "bytes never stay inline");
        assert_eq!(c.attachments.len(), 1);
        assert_eq!(c.attachments[0].encoding, "base64");
        assert!(c.plain_text.contains("a chart"));
    }

    #[test]
    fn an_image_must_be_what_it_says() {
        let lie = json!([{ "type": "image", "mimeType": "image/jpeg", "data": b64_standard(PNG) }]);
        assert!(compose(None, Some(&lie), ids())
            .unwrap_err()
            .contains("not a image/jpeg"));
        let svg = json!([{ "type": "image", "mimeType": "image/svg+xml", "data": "PHN2Zz4=" }]);
        assert!(compose(None, Some(&svg), ids())
            .unwrap_err()
            .contains("as a file"));
        let junk = json!([{ "type": "image", "mimeType": "image/png", "data": "!!!" }]);
        assert!(compose(None, Some(&junk), ids())
            .unwrap_err()
            .contains("base64"));
    }

    #[test]
    fn files_take_text_or_data_but_not_both() {
        let t = json!([{ "type": "file", "name": "notes.md", "text": "# hi",
                         "mimeType": "text/markdown" }]);
        let c = compose(None, Some(&t), ids()).unwrap();
        assert_eq!(c.attachments[0].encoding, "utf8");
        assert_eq!(c.parts[0]["mimeType"], "text/markdown");

        let d = json!([{ "type": "file", "name": "blob.bin", "data": b64_standard(b"\x00\x01") }]);
        let c = compose(None, Some(&d), ids()).unwrap();
        assert_eq!(c.attachments[0].size, 2);
        assert_eq!(c.parts[0]["mimeType"], "application/octet-stream");

        let both = json!([{ "type": "file", "name": "x", "text": "a", "data": "YQ==" }]);
        assert!(compose(None, Some(&both), ids()).is_err());
        let path = json!([{ "type": "file", "name": "../etc/passwd", "text": "a" }]);
        assert!(compose(None, Some(&path), ids()).is_err());
        let bad_mime = json!([{ "type": "file", "name": "x", "text": "a", "mimeType": "nope" }]);
        assert!(compose(None, Some(&bad_mime), ids()).is_err());
    }

    #[test]
    fn data_parts_carry_json_and_an_optional_schema_label() {
        let p = json!([{ "type": "data", "json": {"passed": 12, "failed": 0},
                         "schema": "test-report/v1" }]);
        let c = compose(None, Some(&p), ids()).unwrap();
        assert_eq!(c.parts[0]["json"]["passed"], 12);
        assert_eq!(c.parts[0]["schema"], "test-report/v1");
    }

    #[test]
    fn limits_hold() {
        let big = "x".repeat(MAX_TEXT_BYTES + 1);
        assert!(compose(Some(&big), None, ids()).is_err());
        let many: Vec<Value> = (0..=MAX_PARTS)
            .map(|_| json!({ "type": "text", "text": "a" }))
            .collect();
        assert!(compose(None, Some(&Value::Array(many)), ids()).is_err());
        let huge = b64_standard(&vec![0u8; MAX_ATTACHMENT_BYTES + 1]);
        let p = json!([{ "type": "file", "name": "big.bin", "data": huge }]);
        assert!(compose(None, Some(&p), ids()).is_err());
        assert!(compose(None, Some(&json!([{ "type": "video" }])), ids()).is_err());
    }

    #[test]
    fn mentions_take_underscores() {
        assert_eq!(
            extract_mentions("hi @ci_reviewer_, and @a_b."),
            vec!["ci_reviewer", "a_b"]
        );
    }

    #[test]
    fn mentions_are_words_not_email_addresses() {
        assert_eq!(
            extract_mentions("@brave-otter and @Sleepy-Kraken, cc @brave-otter"),
            vec!["brave-otter", "sleepy-kraken"]
        );
        assert!(extract_mentions("write to ops@example.com").is_empty());
        assert!(extract_mentions("@ab is too short, @-x is not a handle").is_empty());
        assert_eq!(extract_mentions("(@otter-1)."), vec!["otter-1"]);
        assert_eq!(extract_mentions("thanks @otter-"), vec!["otter"]);
    }

    #[test]
    fn previews_are_one_bounded_line() {
        assert_eq!(preview("a\n\nb   c", 10), "a b c");
        let p = preview(&"word ".repeat(100), 20);
        assert_eq!(p.chars().count(), 20);
        assert!(p.ends_with('\u{2026}'));
    }

    #[test]
    fn sniffing_knows_the_four_image_types() {
        assert_eq!(sniff_image(PNG), Some("image/png"));
        assert_eq!(sniff_image(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_image(b"GIF89a...."), Some("image/gif"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image(b"<svg"), None);
    }

    #[test]
    fn sniffs_media_by_magic_not_by_name() {
        let mp4 = b"\0\0\0\x20ftypisom\0\0\x02\0";
        assert_eq!(sniff_media(mp4), Some(("video/mp4", Media::Video)));
        assert_eq!(
            sniff_media(b"\0\0\0\x20ftypM4A \0\0"),
            Some(("audio/mp4", Media::Audio))
        );
        assert_eq!(
            sniff_media(&[0x1a, 0x45, 0xdf, 0xa3, 0x9f]),
            Some(("video/webm", Media::Video))
        );
        assert_eq!(
            sniff_media(b"OggS\0\x02"),
            Some(("audio/ogg", Media::Audio))
        );
        assert_eq!(
            sniff_media(b"ID3\x04\0"),
            Some(("audio/mpeg", Media::Audio))
        );
        assert_eq!(
            sniff_media(&[0xff, 0xfb, 0x90]),
            Some(("audio/mpeg", Media::Audio))
        );
        assert_eq!(
            sniff_media(b"RIFF\0\0\0\0WAVEfmt "),
            Some(("audio/wav", Media::Audio))
        );
        assert_eq!(sniff_media(b"<html><video>"), None);
        assert_eq!(sniff_media(b"RIFF\0\0\0\0WEBPVP8 "), None);
        assert_eq!(sniff_media(b"ftyp"), None);
    }
}
