//! Explicit transfers between a human-controlled page and the viewer.
//! Only data travels over this interface. Neither endpoint accepts filesystem
//! paths or native pasteboard objects from the other device.
use super::{BrowserSession, failure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const MAX_BYTES: usize = 10 * 1024 * 1024;
const MAX_TEXT: usize = 1024 * 1024;
const MAX_ITEMS: usize = 8;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipboardItem {
    pub name: String,
    pub mime: String,
    pub data: String,
}

impl std::fmt::Debug for ClipboardItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClipboardItem")
    }
}

/// A name is a single portable label. Never turn URL strings, HTML, paths,
/// native file promises or executable types into a local file automatically.
pub fn clipboard_mime(name: &str) -> Option<&'static str> {
    if name.is_empty()
        || name.len() > 240
        || name.trim() != name
        || name.starts_with('.')
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    let stem = name.split('.').next()?.trim_end().to_ascii_lowercase();
    if matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || matches!(
            stem.as_bytes(),
            [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
        )
    {
        return None;
    }
    Some(
        match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "png" => "image/png",
            "jpeg" | "jpg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "avif" => "image/avif",
            "heic" => "image/heic",
            "heif" => "image/heif",
            "bmp" => "image/bmp",
            "tif" | "tiff" => "image/tiff",
            "mp4" => "video/mp4",
            "mov" => "video/quicktime",
            "webm" => "video/webm",
            "m4v" => "video/x-m4v",
            "mkv" => "video/x-matroska",
            "avi" => "video/x-msvideo",
            "wav" => "audio/wav",
            "mp3" => "audio/mpeg",
            "m4a" => "audio/mp4",
            "aac" => "audio/aac",
            "ogg" => "audio/ogg",
            "flac" => "audio/flac",
            "txt" | "log" => "text/plain",
            "md" => "text/markdown",
            "csv" => "text/csv",
            "tsv" => "text/tab-separated-values",
            "json" => "application/json",
            "xml" => "application/xml",
            "yml" | "yaml" => "application/yaml",
            "rtf" => "application/rtf",
            "pdf" => "application/pdf",
            "zip" => "application/zip",
            "gz" => "application/gzip",
            "doc" => "application/msword",
            "xls" => "application/vnd.ms-excel",
            "ppt" => "application/vnd.ms-powerpoint",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            _ => return None,
        },
    )
}

pub fn validate_clipboard(items: &[ClipboardItem]) -> Result<(), String> {
    if items.is_empty() {
        return Err(failure("clipboard_empty"));
    }
    if items.len() > MAX_ITEMS {
        return Err(failure("clipboard_size"));
    }
    let mut remaining = MAX_BYTES;
    for item in items {
        let text = item.name.is_empty();
        if text {
            if items.len() != 1 || item.mime != "text/plain" {
                return Err(failure("clipboard_format"));
            }
            remaining = MAX_TEXT;
        } else if clipboard_mime(&item.name) != Some(&item.mime) {
            return Err(failure("clipboard_format"));
        }
        if item.data.len() > remaining.div_ceil(3) * 4 {
            return Err(failure("clipboard_size"));
        }
        let bytes = STANDARD
            .decode(&item.data)
            .map_err(|_| failure("clipboard_format"))?;
        if bytes.is_empty() {
            return Err(failure("clipboard_empty"));
        }
        if text && (bytes.contains(&0) || std::str::from_utf8(&bytes).is_err()) {
            return Err(failure("clipboard_format"));
        }
        remaining = remaining
            .checked_sub(bytes.len())
            .ok_or_else(|| failure("clipboard_size"))?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct Copy {
    items: Vec<ClipboardItem>,
}

impl BrowserSession {
    pub(super) async fn clipboard_at(
        &mut self,
        document_id: &str,
        x: u32,
        y: u32,
    ) -> Result<Value, String> {
        self.transfer(document_id, None, Some([x, y])).await
    }

    pub(super) async fn clipboard(
        &mut self,
        document_id: &str,
        items: Option<Vec<ClipboardItem>>,
    ) -> Result<Value, String> {
        self.transfer(document_id, items, None).await
    }

    async fn transfer(
        &mut self,
        document_id: &str,
        mut items: Option<Vec<ClipboardItem>>,
        point: Option<[u32; 2]>,
    ) -> Result<Value, String> {
        let paste = items.is_some();
        if let Some(files) = &mut items {
            // File pickers disagree on MIME aliases. Use the vetted suffix
            // rather than data supplied by a site or platform.
            for item in files.iter_mut().filter(|i| !i.name.is_empty()) {
                item.mime = clipboard_mime(&item.name)
                    .ok_or_else(|| failure("clipboard_format"))?
                    .into();
            }
            validate_clipboard(files)?;
        }
        let params = serde_json::to_string(&(items, point, MAX_BYTES, MAX_TEXT))
            .map_err(|_| failure("clipboard_format"))?;
        let source = format!("{}({params})", include_str!("clipboard.js").trim());
        let result = self.evaluate_for_document(document_id, &source).await?;
        if let Some(code) = result["failure"].as_str() {
            return Err(failure(match code {
                "clipboard_empty"
                | "clipboard_protected"
                | "clipboard_size"
                | "clipboard_format"
                | "clipboard_media"
                | "clipboard_target"
                | "clipboard_multiple" => code,
                _ => "clipboard_format",
            }));
        }
        if paste {
            return if result["pasted"] == true {
                Ok(Value::Null)
            } else {
                Err(failure("clipboard_target"))
            };
        }
        let copy: Copy = serde_json::from_value(result).map_err(|_| failure("clipboard_format"))?;
        validate_clipboard(&copy.items)?;
        Ok(json!({"items":copy.items}))
    }
}

#[cfg(test)]
pub(super) async fn exercise_clipboard(
    broker: &crate::ToolBroker,
    ctx: &crate::ToolContext,
    _origin: &str,
) {
    use super::BrowserInput::*;
    let id = &ctx.sprite_id;
    let (lease, frame) = broker
        .open_browser_for_user(ctx)
        .await
        .unwrap()
        .into_parts();
    let meta = serde_json::to_value(frame).unwrap();
    let doc = meta["documentId"].as_str().unwrap();
    let send = |event| broker.browser_input(id, &lease, doc, event);
    let payload = |name: &str, mime: &str, bytes: &[u8]| ClipboardItem {
        name: name.into(),
        mime: mime.into(),
        data: STANDARD.encode(bytes),
    };
    let text = "hello from Solar 🌞\nwith \"quotes\" <em>text</em>";
    send(Click { x: 435, y: 411 }).await.unwrap();
    send(Paste {
        items: vec![payload("", "text/plain", text.as_bytes())],
    })
    .await
    .unwrap();
    send(Key {
        key: "a".into(),
        modifiers: 2,
    })
    .await
    .unwrap();
    let copied = send(Copy).await.unwrap();
    assert_eq!(copied["items"][0]["data"], STANDARD.encode(text));
    send(Click { x: 50, y: 120 }).await.unwrap();
    assert_eq!(
        send(Copy).await.unwrap_err(),
        failure("clipboard_protected")
    );
    send(Click { x: 435, y: 470 }).await.unwrap();
    send(Paste {
        items: vec![
            payload("image.png", "image/png", b"image"),
            payload("clip.mp4", "video/mp4", b"movie"),
        ],
    })
    .await
    .unwrap();
    {
        let mut slot = broker.browser.existing(id).await.unwrap();
        let session = slot.session.as_mut().unwrap();
        assert_eq!(
            session
                .evaluate("document.getElementById('paste-media').textContent")
                .await
                .unwrap(),
            "image.png|clip.mp4"
        );
        session.evaluate("(()=>{const c=document.createElement('canvas'); c.style.cssText='position:fixed;top:0;left:720px;z-index:999';document.body.append(c);return true;})()").await.unwrap();
    }
    let image = send(CopyAt { x: 745, y: 12 }).await.unwrap();
    assert_eq!(image["items"][0]["mime"], "image/png");
    assert!(
        image["items"][0]["data"]
            .as_str()
            .unwrap()
            .starts_with("iVBOR")
    );
    {
        let mut slot = broker.browser.existing(id).await.unwrap();
        let session = slot.session.as_mut().unwrap();
        session.evaluate("(()=>{const v=document.createElement('video'); v.preload='none'; v.src='data:video/mp4;base64,AAAAFGZ0eXBpc29tAAAAAGlzb20='; v.style.cssText='position:fixed;top:0;left:720px;width:100px;height:100px;z-index:1000';document.body.append(v);return true;})()").await.unwrap();
    }
    let video = send(CopyAt { x: 745, y: 12 }).await.unwrap();
    assert_eq!(video["items"][0]["mime"], "video/mp4");
    assert_eq!(video["items"][0]["data"], "AAAAFGZ0eXBpc29tAAAAAGlzb20=");
    assert!(
        broker
            .browser_input(id, &lease, "stale", Copy)
            .await
            .is_err()
    );
    broker.browser_release(id, &lease).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(name: &str, mime: &str, bytes: &[u8]) -> ClipboardItem {
        ClipboardItem {
            name: name.into(),
            mime: mime.into(),
            data: STANDARD.encode(bytes),
        }
    }
    #[test]
    fn clipboard_is_bounded_and_rejects_paths_and_native_objects() {
        for name in [
            "../private.jpg",
            "C:\\foo.png",
            "/tmp/test.mp4",
            "photo.jpg.exe",
            "a.app",
            "a.sh",
            "file:doc.txt",
            "CON.png",
            "picture.svg",
            "test.webloc",
            "page.html",
            "\u{202e}.png",
            "sample\0.png",
        ] {
            assert!(clipboard_mime(name).is_none(), "{name}");
        }
        assert_eq!(
            clipboard_mime("Camera roll 12.MOV"),
            Some("video/quicktime")
        );
        assert!(
            validate_clipboard(&[
                item("test.JPG", "image/jpeg", b"data"),
                item("a.mp4", "video/mp4", b"video")
            ])
            .is_ok()
        );
        assert!(
            validate_clipboard(&[item("test.jpg", "application/x-apple-binary-plist", b"x")])
                .is_err()
        );
        assert!(validate_clipboard(&[item("", "text/html", b"<script>")]).is_err());
        assert!(validate_clipboard(&[item("", "text/plain", b"\xff")]).is_err());
        assert!(
            validate_clipboard(&[
                item("", "text/plain", b"abc"),
                item("a.jpg", "image/jpeg", b"data")
            ])
            .is_err()
        );
        assert!(validate_clipboard(&[item("", "text/plain", &vec![65; MAX_TEXT + 1])]).is_err());
        assert!(
            validate_clipboard(&[
                item("x.mov", "video/quicktime", &vec![0; MAX_BYTES]),
                item("a.jpg", "image/jpeg", b"x")
            ])
            .is_err()
        );
        let secret = item("private.jpg", "image/jpeg", b"private");
        assert_eq!(format!("{secret:?}"), "ClipboardItem");
    }
}
