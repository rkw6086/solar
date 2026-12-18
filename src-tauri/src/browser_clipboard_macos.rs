//! Main-thread AppKit adapter. Only ordinary data leaves the main thread.
use super::{MAX_BYTES, MAX_COUNT, MAX_TEXT, Part, failure, file_url};
use objc2::{MainThreadMarker, runtime::ProtocolObject};
use objc2_app_kit::{
    NSApplication, NSBitmapImageFileType, NSBitmapImageRep, NSEventModifierFlags, NSEventType,
    NSPasteboard, NSPasteboardItem, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSProcessInfo, NSString};

const FILE_URL: &str = "public.file-url";
const PLAIN: &str = "public.utf8-plain-text";
// Prefer existing compressed representations over re-encoding a bitmap.
const TYPES: &[(&str, &str, &str)] = &[
    ("public.png", "image/png", "png"),
    ("public.jpeg", "image/jpeg", "jpg"),
    ("org.webmproject.webp", "image/webp", "webp"),
    ("com.compuserve.gif", "image/gif", "gif"),
    ("public.avif", "image/avif", "avif"),
    ("public.heic", "image/heic", "heic"),
    ("public.heif", "image/heif", "heif"),
    ("com.microsoft.bmp", "image/bmp", "bmp"),
    ("com.apple.quicktime-movie", "video/quicktime", "mov"),
    ("public.mpeg-4", "video/mp4", "mp4"),
    ("org.webmproject.webm", "video/webm", "webm"),
    ("public.tiff", "image/tiff", "tiff"),
];

pub(super) fn recent_gesture() -> Result<bool, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    // Never treat typing into a page as a request for the user's clipboard.
    // One key event or toolbar click may authorize at most one read.
    static LAST_GESTURE: AtomicU64 = AtomicU64::new(0);
    let main = MainThreadMarker::new().ok_or("The clipboard is unavailable.")?;
    Ok(NSApplication::sharedApplication(main)
        .currentEvent()
        .is_some_and(|event| {
            let paste = match event.r#type() {
                NSEventType::LeftMouseUp => true,
                NSEventType::KeyDown | NSEventType::KeyUp => {
                    event
                        .modifierFlags()
                        .intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control)
                        && event
                            .charactersIgnoringModifiers()
                            .is_some_and(|key| key.to_string().eq_ignore_ascii_case("v"))
                }
                _ => false,
            };
            let timestamp = event.timestamp();
            paste
                && (0.0..1.5).contains(&(NSProcessInfo::processInfo().systemUptime() - timestamp))
                && LAST_GESTURE.swap(timestamp.to_bits(), Ordering::Relaxed) != timestamp.to_bits()
        }))
}

fn png(data: &NSData) -> Result<objc2::rc::Retained<NSData>, String> {
    // AppKit commonly provides a large uncompressed TIFF for a screenshot.
    // Bound both the source bitmap and the actual PNG sent to the browser.
    if data.len() > 64 * 1024 * 1024 {
        return Err(failure("clipboard_size"));
    }
    let image =
        NSBitmapImageRep::imageRepWithData(data).ok_or_else(|| failure("clipboard_format"))?;
    if image.pixelsWide() <= 0
        || image.pixelsHigh() <= 0
        || image.pixelsWide().saturating_mul(image.pixelsHigh()) > 16_777_216
    {
        return Err(failure("clipboard_size"));
    }
    // SAFETY: An empty properties dictionary supplies no format-specific
    // keys or values. The declared generic parameters match the AppKit API.
    unsafe {
        image.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .ok_or_else(|| failure("clipboard_format"))
}

pub(super) fn unchanged(version: isize) -> Result<(), String> {
    if NSPasteboard::generalPasteboard().changeCount() != version {
        return Err("The clipboard changed. Paste again to review its new contents.".into());
    }
    Ok(())
}

pub(super) fn snapshot() -> Result<(isize, Vec<Part>), String> {
    let board = NSPasteboard::generalPasteboard();
    let version = board.changeCount();
    let entries = board
        .pasteboardItems()
        .ok_or_else(|| failure("clipboard_empty"))?;
    if entries.len() > MAX_COUNT {
        return Err(failure("clipboard_size"));
    }
    let mut remaining = MAX_BYTES;
    let mut parts = Vec::with_capacity(entries.len());
    for (index, item) in entries.iter().enumerate() {
        let types = item.types();
        let offers = |name: &str| types.iter().any(|ty| *ty == *NSString::from_str(name));
        let invalid = || failure("clipboard_format");
        if offers(FILE_URL) {
            let file = item
                .stringForType(&NSString::from_str(FILE_URL))
                .ok_or_else(invalid)?;
            if file.len() > 2048 {
                return Err(invalid());
            }
            parts.push(Part::File(file_url(&file.to_string())?));
            continue;
        }
        let (name, bytes) =
            if let Some(&(uti, _, suffix)) = TYPES.iter().find(|(uti, _, _)| offers(uti)) {
                let data = item
                    .dataForType(&NSString::from_str(uti))
                    .ok_or_else(invalid)?;
                let (data, suffix) = if suffix == "tiff" {
                    (png(&data)?, "png")
                } else {
                    (data, suffix)
                };
                if data.len() > remaining {
                    return Err(failure("clipboard_size"));
                }
                (format!("clipboard-{}.{}", index + 1, suffix), data.to_vec())
            } else if entries.len() == 1 && offers(PLAIN) {
                let text = item
                    .stringForType(&NSString::from_str(PLAIN))
                    .ok_or_else(invalid)?;
                if text.len() > MAX_TEXT {
                    return Err(failure("clipboard_size"));
                }
                (String::new(), text.to_string().into_bytes())
            } else {
                return Err(invalid());
            };
        remaining -= bytes.len();
        parts.push(Part::Data { name, bytes });
    }
    unchanged(version)?;
    Ok((version, parts))
}

pub(super) enum Output {
    Clipboard(String, Vec<u8>),
    SavedFile(url::Url),
}

pub(super) fn write(items: Vec<Output>) -> Result<(), String> {
    let mut objects = Vec::with_capacity(items.len());
    let invalid = || failure("clipboard_format");
    for item in items {
        let entry = NSPasteboardItem::new();
        let ok = match item {
            Output::SavedFile(url) => entry.setString_forType(
                &NSString::from_str(url.as_str()),
                &NSString::from_str(FILE_URL),
            ),
            Output::Clipboard(mime, bytes) if mime == "text/plain" => {
                let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
                entry.setString_forType(&NSString::from_str(text), &NSString::from_str(PLAIN))
            }
            Output::Clipboard(mime, bytes) => {
                let &(uti, _, _) = TYPES
                    .iter()
                    .find(|(_, kind, _)| *kind == mime)
                    .ok_or_else(invalid)?;
                entry.setData_forType(&NSData::from_vec(bytes), &NSString::from_str(uti))
            }
        };
        if !ok {
            return Err(invalid());
        }
        objects.push(ProtocolObject::<dyn NSPasteboardWriting>::from_retained(
            entry,
        ));
    }
    let objects = NSArray::from_retained_slice(&objects);
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    if !board.writeObjects(&objects) {
        return Err("This Mac couldn’t copy the browser selection.".into());
    }
    Ok(())
}
