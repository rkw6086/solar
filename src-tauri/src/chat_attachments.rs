//! User-selected chat files. Bytes are copied into private Solar storage;
//! callers never supply a host path for the backend to open.
use crate::{
    engine::{Engine, validate_id},
    model::{ChatAttachment, Conversation, Message, id},
    profile_config::{secure_directory, secure_file},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use solar_agent_core::{ContentPart, MessageContent};
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
};

pub(crate) use crate::chat_upload::{AttachmentUpload, MAX_ATTACHMENTS};
const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 20 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 256 * 1024;
const MAX_IMAGE_PIXELS: u64 = 25_000_000;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredAttachment {
    attachment: ChatAttachment,
    conversation_id: String,
    sha256: String,
    text_sha256: Option<String>,
}

struct PreparedAttachment {
    stored: StoredAttachment,
    bytes: Vec<u8>,
    text: Option<String>,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn clean_name(name: &str) -> Result<String, String> {
    if name.is_empty()
        || name.len() > 255
        || name.chars().any(char::is_control)
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
    {
        return Err("Choose a file with a short, ordinary filename.".into());
    }
    Ok(name.to_owned())
}

struct TextSink(Vec<u8>);
impl Write for TextSink {
    fn write(&mut self, value: &[u8]) -> std::io::Result<usize> {
        if self.0.len().saturating_add(value.len()) > MAX_TEXT_BYTES {
            return Err(std::io::Error::other(
                "Document text exceeds the attachment limit",
            ));
        }
        self.0.extend_from_slice(value);
        Ok(value.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn pdf_text(bytes: &[u8]) -> Result<String, String> {
    // PDF parsing is local, with no JavaScript, external programs or URL loads.
    let parsed = std::panic::catch_unwind(|| {
        let document = pdf_extract::Document::load_mem(bytes)
            .map_err(|_| "This PDF could not be read. Try exporting it as a new PDF or text file.".to_owned())?;
        if document.is_encrypted() {
            return Err("Unlock this PDF before attaching it.".to_owned());
        }
        if document.get_pages().len() > 200 {
            return Err("Attach a PDF with 200 pages or fewer.".to_owned());
        }
        let mut text = TextSink(Vec::new());
        let writer: &mut dyn Write = &mut text;
        let mut output = pdf_extract::PlainTextOutput::new(writer);
        pdf_extract::output_doc(&document, &mut output)
            .map_err(|_| "This PDF could not be read, or contains too much text. Attach a smaller PDF or a text export.".to_owned())?;
        String::from_utf8(text.0).map_err(|_| "This PDF's text encoding is unsupported.".to_owned())
    }).map_err(|_| "This PDF could not be read. Try exporting it as a new PDF or text file.".to_owned())??;
    if parsed.trim().is_empty() {
        return Err("This PDF has no readable text. For a scanned document, attach page images or an OCR text export.".into());
    }
    Ok(parsed)
}

fn prepare(upload: AttachmentUpload, conversation_id: &str) -> Result<PreparedAttachment, String> {
    let name = clean_name(&upload.name)?;
    if upload.data_base64.len() > MAX_FILE_BYTES.div_ceil(3) * 4 {
        return Err("Each attachment must be 10 MiB or smaller.".into());
    }
    let bytes = BASE64_STANDARD
        .decode(upload.data_base64)
        .map_err(|_| "The attachment could not be decoded. Please choose it again.".to_owned())?;
    if bytes.is_empty() || bytes.len() > MAX_FILE_BYTES {
        return Err("Choose a non-empty attachment of 10 MiB or smaller.".into());
    }
    let image_format = image::guess_format(&bytes).ok().filter(|format| {
        matches!(
            format,
            image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::Gif
                | image::ImageFormat::WebP
        )
    });
    let (mime_type, kind, text) = if let Some(format) = image_format {
        let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let decoded = reader.decode().map_err(|_| "This image is invalid or too large. Use a PNG, JPEG, GIF or WebP image up to 25 megapixels.".to_owned())?;
        if u64::from(decoded.width()) * u64::from(decoded.height()) > MAX_IMAGE_PIXELS {
            return Err("Use an image up to 25 megapixels.".into());
        }
        (format.to_mime_type().to_owned(), "image", None)
    } else if bytes.starts_with(b"%PDF-") {
        ("application/pdf".into(), "text", Some(pdf_text(&bytes)?))
    } else {
        let text = std::str::from_utf8(&bytes).map_err(|_| "This file type is not supported yet. Attach images, a PDF, or a UTF-8 text/code file.".to_owned())?;
        if text.len() > MAX_TEXT_BYTES
            || text
                .chars()
                .any(|c| c == '\0' || (c.is_control() && !matches!(c, '\n' | '\r' | '\t')))
        {
            return Err("Attach a UTF-8 text/code file with at most 256 KiB of readable text, or export this file as PDF.".into());
        }
        ("text/plain".into(), "text", Some(text.to_owned()))
    };
    Ok(PreparedAttachment {
        stored: StoredAttachment {
            attachment: ChatAttachment {
                id: id(),
                name,
                mime_type,
                size: bytes.len(),
                kind: kind.into(),
            },
            conversation_id: conversation_id.into(),
            sha256: digest(&bytes),
            text_sha256: text.as_ref().map(|value| digest(value.as_bytes())),
        },
        bytes,
        text,
    })
}

fn private_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .and_then(|mut file| file.write_all(bytes).and_then(|_| file.sync_all()))
        .map_err(|_| "Solar could not save the attachment. Check available disk space.".into())
}

fn read_file(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    secure_file(path)
        .map_err(|_| "This attachment is unavailable or its storage is unsafe.".to_owned())?;
    let file =
        fs::File::open(path).map_err(|_| "This attachment is no longer available.".to_owned())?;
    let mut bytes = Vec::new();
    file.take((max + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "This attachment could not be read.".to_owned())?;
    if bytes.len() > max {
        return Err("This attachment exceeds the file size limit.".into());
    }
    Ok(bytes)
}

impl Engine {
    fn attachment_conversation(&self, conversation_id: &str) -> Result<Conversation, String> {
        validate_id(conversation_id)?;
        self.ensure_running()?;
        let conversation: Conversation = self
            .store
            .get("conversations", conversation_id)?
            .ok_or("Conversation not found")?;
        if conversation.sprite_ids.iter().any(|orbit| {
            self.resetting_orbits
                .lock()
                .map(|items| items.contains(orbit))
                .unwrap_or(true)
        }) {
            return Err("This Sprite is clearing its data. Try again in a moment.".into());
        }
        Ok(conversation)
    }

    fn attachment_directory(&self, conversation_id: &str) -> Result<PathBuf, String> {
        validate_id(conversation_id)?;
        // Check every managed component before following it; filenames supplied
        // by users are metadata only and are never used as filesystem paths.
        secure_directory(&self.data_dir)
            .map_err(|_| "Solar's attachment storage is unavailable.".to_owned())?;
        let root = self.data_dir.join("attachments");
        secure_directory(&root)
            .map_err(|_| "Solar's attachment storage is unavailable.".to_owned())?;
        let conversation = root.join(conversation_id);
        secure_directory(&conversation)
            .map_err(|_| "Solar's attachment storage is unavailable.".to_owned())?;
        Ok(conversation)
    }

    fn stored_attachment(
        &self,
        conversation_id: &str,
        attachment_id: &str,
    ) -> Result<(StoredAttachment, PathBuf), String> {
        validate_id(attachment_id)?;
        let directory = self
            .attachment_directory(conversation_id)?
            .join(attachment_id);
        let metadata = fs::symlink_metadata(&directory)
            .map_err(|_| "This attachment is no longer available.".to_owned())?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err("This attachment's storage is unsafe.".into());
        }
        let record: StoredAttachment =
            serde_json::from_slice(&read_file(&directory.join("metadata.json"), 4096)?)
                .map_err(|_| "This attachment's metadata could not be read.".to_owned())?;
        if record.conversation_id != conversation_id || record.attachment.id != attachment_id {
            return Err("This attachment belongs to a different conversation.".into());
        }
        Ok((record, directory))
    }

    pub fn stage_chat_files(
        &self,
        conversation_id: &str,
        files: Vec<AttachmentUpload>,
    ) -> Result<Vec<ChatAttachment>, String> {
        let _reset = self
            .reset_operations
            .try_read()
            .map_err(|_| "Solar is resetting its data. Try again in a moment.")?;
        self.attachment_conversation(conversation_id)?;
        if files.is_empty() || files.len() > MAX_ATTACHMENTS {
            return Err("Attach between 1 and 8 files at a time.".into());
        }
        if files.iter().fold(0usize, |sum, file| {
            sum.saturating_add(file.data_base64.len())
        }) > MAX_TOTAL_BYTES.div_ceil(3) * 4 + MAX_ATTACHMENTS * 3
        {
            return Err("Attachments must total 20 MiB or less per message.".into());
        }
        let prepared = files
            .into_iter()
            .map(|file| prepare(file, conversation_id))
            .collect::<Result<Vec<_>, _>>()?;
        if prepared.iter().map(|file| file.bytes.len()).sum::<usize>() > MAX_TOTAL_BYTES {
            return Err("Attachments must total 20 MiB or less per message.".into());
        }
        if prepared
            .iter()
            .filter_map(|file| file.text.as_ref())
            .map(String::len)
            .sum::<usize>()
            > MAX_TEXT_BYTES
        {
            return Err("Attach at most 256 KiB of combined document text per message.".into());
        }
        // Decode and parse away from the storage gate: a PDF in one chat must
        // not hold up another chat's send or preview on the UI thread.
        let _gate = self
            .attachment_write
            .lock()
            .map_err(|_| "Attachment storage is busy.")?;
        self.attachment_conversation(conversation_id)?;
        let root = self.attachment_directory(conversation_id)?;
        let mut created = Vec::new();
        let outcome = (|| {
            for file in &prepared {
                let directory = root.join(&file.stored.attachment.id);
                secure_directory(&directory)
                    .map_err(|_| "Solar could not prepare attachment storage.".to_owned())?;
                created.push(directory.clone());
                private_write(&directory.join("content"), &file.bytes)?;
                if let Some(text) = &file.text {
                    private_write(&directory.join("text"), text.as_bytes())?;
                }
                private_write(
                    &directory.join("metadata.json"),
                    &serde_json::to_vec(&file.stored)
                        .map_err(|_| "Could not encode attachment metadata")?,
                )?;
            }
            Ok(prepared
                .iter()
                .map(|file| file.stored.attachment.clone())
                .collect())
        })();
        if outcome.is_err() {
            for path in created {
                let _ = fs::remove_dir_all(path);
            }
        }
        outcome
    }

    /// Load a privately stored attachment, verifying the size and digest before
    /// handing it to an authenticated endpoint.
    pub fn read_chat_file(
        &self,
        conversation_id: &str,
        attachment_id: &str,
    ) -> Result<(ChatAttachment, Vec<u8>), String> {
        let _gate = self
            .attachment_write
            .lock()
            .map_err(|_| "Attachment storage is busy.")?;
        self.attachment_conversation(conversation_id)?;
        let (record, directory) = self.stored_attachment(conversation_id, attachment_id)?;
        let bytes = read_file(&directory.join("content"), MAX_FILE_BYTES)?;
        if bytes.len() != record.attachment.size || digest(&bytes) != record.sha256 {
            return Err("An attachment changed on disk. Please attach it again.".into());
        }
        Ok((record.attachment, bytes))
    }

    pub(crate) fn attachment_preview(
        &self,
        conversation_id: &str,
        attachment_id: &str,
    ) -> Result<Option<String>, String> {
        let _gate = self
            .attachment_write
            .lock()
            .map_err(|_| "Attachment storage is busy.")?;
        self.attachment_conversation(conversation_id)?;
        let (stored, directory) = self.stored_attachment(conversation_id, attachment_id)?;
        if stored.attachment.kind != "image" {
            return Ok(None);
        }
        let bytes = read_file(&directory.join("content"), MAX_FILE_BYTES)?;
        if digest(&bytes) != stored.sha256 {
            return Err("This attachment changed on disk. Please attach it again.".into());
        }
        Ok(Some(format!(
            "data:{};base64,{}",
            stored.attachment.mime_type,
            BASE64_STANDARD.encode(bytes)
        )))
    }

    pub(crate) fn discard_chat_file(
        &self,
        conversation_id: &str,
        attachment_id: &str,
    ) -> Result<(), String> {
        let _gate = self
            .attachment_write
            .lock()
            .map_err(|_| "Attachment storage is busy.")?;
        self.attachment_conversation(conversation_id)?;
        let (_, directory) = self.stored_attachment(conversation_id, attachment_id)?;
        if self.messages(conversation_id)?.iter().any(|message| {
            message
                .attachments
                .iter()
                .any(|file| file.id == attachment_id)
        }) {
            return Err(
                "This attachment is part of a sent message and cannot be removed from its history."
                    .into(),
            );
        }
        fs::remove_dir_all(directory).map_err(|_| "The attachment could not be removed.".into())
    }

    /// Called under attachment_write while the new user message is committed.
    pub(crate) fn attachments_for_send(
        &self,
        conversation_id: &str,
        ids: &[String],
    ) -> Result<Vec<ChatAttachment>, String> {
        if ids.len() > MAX_ATTACHMENTS || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
            return Err("Attach at most 8 distinct files to a message.".into());
        }
        let mut total_bytes = 0;
        let mut total_text = 0;
        let mut attachments = Vec::new();
        for id in ids {
            let (record, directory) = self.stored_attachment(conversation_id, id)?;
            let bytes = read_file(&directory.join("content"), MAX_FILE_BYTES)?;
            if bytes.len() != record.attachment.size || digest(&bytes) != record.sha256 {
                return Err("An attachment changed on disk. Please attach it again.".into());
            }
            total_bytes += bytes.len();
            if let Some(hash) = record.text_sha256 {
                let bytes = read_file(&directory.join("text"), MAX_TEXT_BYTES)?;
                if digest(&bytes) != hash {
                    return Err("An attachment changed on disk. Please attach it again.".into());
                }
                total_text += bytes.len();
            }
            attachments.push(record.attachment);
        }
        if total_bytes > MAX_TOTAL_BYTES || total_text > MAX_TEXT_BYTES {
            return Err(
                "Use at most 20 MiB of files and 256 KiB of document text per message.".into(),
            );
        }
        Ok(attachments)
    }

    pub(crate) fn attachment_message_content(
        &self,
        message: &Message,
    ) -> Result<MessageContent, String> {
        if message.attachments.is_empty() {
            return Ok(MessageContent::Text(message.content.clone()));
        }
        let _gate = self
            .attachment_write
            .lock()
            .map_err(|_| "Attachment storage is busy.")?;
        let mut parts = Vec::new();
        if !message.content.trim().is_empty() {
            parts.push(ContentPart::Text(message.content.clone()));
        }
        for attachment in &message.attachments {
            let (record, directory) =
                self.stored_attachment(&message.conversation_id, &attachment.id)?;
            if &record.attachment != attachment {
                return Err("An attachment's metadata changed. Please attach it again.".into());
            }
            let label = serde_json::to_string(&attachment.name)
                .map_err(|_| "Invalid attachment filename")?;
            if attachment.kind == "image" {
                let bytes = read_file(&directory.join("content"), MAX_FILE_BYTES)?;
                if digest(&bytes) != record.sha256 {
                    return Err("An attachment changed on disk. Please attach it again.".into());
                }
                parts.push(ContentPart::Text(format!(
                    "Image attached by the user: {label}"
                )));
                parts.push(ContentPart::Image {
                    data: bytes,
                    mime_type: attachment.mime_type.clone(),
                });
            } else {
                let bytes = read_file(&directory.join("text"), MAX_TEXT_BYTES)?;
                if Some(digest(&bytes)) != record.text_sha256 {
                    return Err("An attachment changed on disk. Please attach it again.".into());
                }
                let text = String::from_utf8(bytes)
                    .map_err(|_| "An attachment's text encoding changed.")?;
                parts.push(ContentPart::Text(format!("Document attached by the user: {label}\n<attached_document>\n{text}\n</attached_document>")));
            }
        }
        Ok(MessageContent::MultiPart(parts))
    }

    pub(crate) fn clear_conversation_attachments(
        &self,
        conversation_id: &str,
    ) -> Result<(), String> {
        let _gate = self
            .attachment_write
            .lock()
            .map_err(|_| "Attachment storage is busy.")?;
        self.remove_thread_attachment_directory(conversation_id)
    }

    /// Hold attachment_write through this call and the corresponding database deletion.
    pub(crate) fn remove_thread_attachment_directory(
        &self,
        conversation_id: &str,
    ) -> Result<(), String> {
        if let Some(path) = self.thread_attachment_directory(conversation_id)? {
            fs::remove_dir_all(path)
                .map_err(|_| "Conversation attachments could not be removed.".to_owned())?;
        }
        Ok(())
    }

    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn remove_thread_attachment_directories(
        &self,
        ids: &[String],
    ) -> Result<(), String> {
        // Check the entire tree before removing anything from a Team's attachments.
        let paths: Vec<_> = ids
            .iter()
            .map(|id| self.thread_attachment_directory(id))
            .collect::<Result<_, _>>()?;
        for path in paths.into_iter().flatten() {
            fs::remove_dir_all(path)
                .map_err(|_| "Conversation attachments could not be removed.".to_owned())?;
        }
        Ok(())
    }

    fn thread_attachment_directory(
        &self,
        conversation_id: &str,
    ) -> Result<Option<PathBuf>, String> {
        validate_id(conversation_id)?;
        let root = self.data_dir.join("attachments");
        if !root.exists() {
            return Ok(None);
        }
        secure_directory(&root).map_err(|_| "Solar's attachment storage is unsafe.".to_owned())?;
        let path = root.join(conversation_id);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                Ok(Some(path))
            }
            Ok(_) => Err("Conversation attachment storage is unsafe.".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Conversation attachments could not be read.".into()),
        }
    }
}

#[cfg(feature = "desktop")]
pub(crate) fn require_chat_window(
    window: &tauri::WebviewWindow,
    engine: &Engine,
    conversation_id: &str,
) -> Result<(), String> {
    let conversation = engine.attachment_conversation(conversation_id)?;
    if window.label() == "main"
        || conversation
            .sprite_ids
            .iter()
            .any(|orbit| window.label() == format!("chat-{orbit}"))
    {
        Ok(())
    } else {
        Err("Open this conversation in Solar to attach or view files.".into())
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn choose_chat_attachments(
    window: tauri::WebviewWindow,
    engine: tauri::State<'_, std::sync::Arc<Engine>>,
    conversation_id: String,
) -> Result<Option<Vec<ChatAttachment>>, String> {
    use tauri_plugin_dialog::DialogExt;
    require_chat_window(&window, &engine, &conversation_id)?;
    // A native file dialog takes focus away from popup chats. Keep the chat
    // alive through selection and staging, then release the ordinary hold.
    let _hold = crate::desktop_popup::hold(&window);
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Attach images or files")
        .pick_files(move |files| {
            let _ = send.send(files);
        });
    let Some(files) = receive
        .await
        .map_err(|_| "The attachment picker closed unexpectedly.")?
    else {
        return Ok(None);
    };
    if files.is_empty() || files.len() > MAX_ATTACHMENTS {
        return Err("Choose between 1 and 8 attachments.".into());
    }
    let engine = engine.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut uploads = Vec::new();
        let mut total = 0usize;
        for file in files {
            let path = file
                .into_path()
                .map_err(|_| "Choose a local attachment file.")?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("Choose a file with a readable filename.")?
                .to_owned();
            // Check before opening: opening a selected FIFO would otherwise
            // wait for a writer and leave the file picker hold active.
            if !fs::metadata(&path)
                .map_err(|_| "The selected file could not be inspected.")?
                .is_file()
            {
                return Err(
                    "Choose regular files, not folders or special files, to attach to chat.".into(),
                );
            }
            let file =
                fs::File::open(path).map_err(|_| "The selected file could not be opened.")?;
            if !file
                .metadata()
                .map_err(|_| "The selected file could not be inspected.")?
                .is_file()
            {
                return Err("Choose files, not folders, to attach to chat.".into());
            }
            let mut bytes = Vec::new();
            file.take((MAX_FILE_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .map_err(|_| "The selected file could not be read.")?;
            total = total.saturating_add(bytes.len());
            if bytes.len() > MAX_FILE_BYTES || total > MAX_TOTAL_BYTES {
                return Err("Use files up to 10 MiB each, totaling at most 20 MiB.".into());
            }
            uploads.push(AttachmentUpload {
                name,
                data_base64: BASE64_STANDARD.encode(bytes),
            });
        }
        engine.stage_chat_files(&conversation_id, uploads).map(Some)
    })
    .await
    .map_err(|_| "Attachment processing could not finish.".to_owned())?
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn stage_chat_attachments(
    window: tauri::WebviewWindow,
    engine: tauri::State<'_, std::sync::Arc<Engine>>,
    conversation_id: String,
    files: Vec<AttachmentUpload>,
) -> Result<Vec<ChatAttachment>, String> {
    require_chat_window(&window, &engine, &conversation_id)?;
    let engine = engine.inner().clone();
    tauri::async_runtime::spawn_blocking(move || engine.stage_chat_files(&conversation_id, files))
        .await
        .map_err(|_| "Attachment processing could not finish.".to_owned())?
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn get_chat_attachment_preview(
    window: tauri::WebviewWindow,
    engine: tauri::State<'_, std::sync::Arc<Engine>>,
    conversation_id: String,
    attachment_id: String,
) -> Result<Option<String>, String> {
    require_chat_window(&window, &engine, &conversation_id)?;
    let engine = engine.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        engine.attachment_preview(&conversation_id, &attachment_id)
    })
    .await
    .map_err(|_| "Attachment preview could not finish.".to_owned())?
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn discard_chat_attachment(
    window: tauri::WebviewWindow,
    engine: tauri::State<'_, std::sync::Arc<Engine>>,
    conversation_id: String,
    attachment_id: String,
) -> Result<(), String> {
    require_chat_window(&window, &engine, &conversation_id)?;
    engine.discard_chat_file(&conversation_id, &attachment_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upload(name: &str, bytes: &[u8]) -> AttachmentUpload {
        AttachmentUpload {
            name: name.into(),
            data_base64: BASE64_STANDARD.encode(bytes),
        }
    }

    fn image_bytes() -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    }

    fn pdf_bytes(text: &str) -> Vec<u8> {
        use pdf_extract::{Document, Object, Stream, dictionary};
        let mut doc = Document::with_version("1.5");
        let pages = doc.new_object_id();
        let font = doc
            .add_object(dictionary! {"Type"=>"Font", "Subtype"=>"Type1", "BaseFont"=>"Helvetica"});
        let resources = doc.add_object(dictionary! {"Font"=>dictionary! {"F1"=>font}});
        let content = pdf_extract::content::Content {
            operations: vec![
                pdf_extract::content::Operation::new("BT", vec![]),
                pdf_extract::content::Operation::new("Tf", vec!["F1".into(), 12.into()]),
                pdf_extract::content::Operation::new("Td", vec![72.into(), 720.into()]),
                pdf_extract::content::Operation::new("Tj", vec![Object::string_literal(text)]),
                pdf_extract::content::Operation::new("ET", vec![]),
            ],
        }
        .encode()
        .unwrap();
        let content = doc.add_object(Stream::new(dictionary! {}, content));
        let page = doc.add_object(dictionary! {"Type"=>"Page", "Parent"=>pages, "Contents"=>content, "Resources"=>resources, "MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()]});
        doc.objects.insert(
            pages,
            Object::Dictionary(
                dictionary! {"Type"=>"Pages", "Kids"=>vec![page.into()], "Count"=>1},
            ),
        );
        let catalog = doc.add_object(dictionary! {"Type"=>"Catalog", "Pages"=>pages});
        doc.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    }

    fn engine_chat() -> (tempfile::TempDir, std::sync::Arc<Engine>, Conversation) {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let chat = engine
            .create_conversation(
                vec!["assistant".into()],
                "assistant".into(),
                "Files".into(),
                None,
            )
            .unwrap();
        (directory, engine, chat)
    }

    #[test]
    fn detects_actual_images_and_extracts_text_and_pdf() {
        let image = prepare(upload("wrong.txt", &image_bytes()), "chat").unwrap();
        assert_eq!(image.stored.attachment.kind, "image");
        assert_eq!(image.stored.attachment.mime_type, "image/png");
        let text = prepare(upload("source.rs", b"fn main() {}"), "chat").unwrap();
        assert_eq!(text.text.as_deref(), Some("fn main() {}"));
        let pdf = prepare(
            upload("document.pdf", &pdf_bytes("Attachment fixture")),
            "chat",
        )
        .unwrap();
        assert_eq!(pdf.stored.attachment.mime_type, "application/pdf");
        assert!(pdf.text.unwrap().contains("Attachment fixture"));
    }

    #[test]
    fn rejects_unsupported_empty_malformed_and_oversized_files() {
        assert!(prepare(upload("empty.txt", b""), "chat").is_err());
        assert!(prepare(upload("binary.zip", b"PK\x03\x04\0binary"), "chat").is_err());
        assert!(prepare(upload("bad.pdf", b"%PDF-1.7 not a PDF"), "chat").is_err());
        assert!(prepare(upload("text.txt", &vec![b'a'; MAX_TEXT_BYTES + 1]), "chat").is_err());
        assert!(prepare(upload("image.png", b"\x89PNG\r\n\x1a\ninvalid"), "chat").is_err());
        assert!(prepare(upload("../outside.txt", b"no"), "chat").is_err());
        assert!(prepare(upload("scan.pdf", &pdf_bytes("")), "chat").is_err());
    }

    #[test]
    fn files_are_private_scoped_persistent_and_become_real_model_content() {
        let (directory, engine, chat) = engine_chat();
        let attachments = engine
            .stage_chat_files(
                &chat.id,
                vec![
                    upload("notes.txt", b"private fixture"),
                    upload("picture.png", &image_bytes()),
                ],
            )
            .unwrap();
        let metadata = serde_json::to_string(&attachments).unwrap();
        assert!(!metadata.contains("private fixture"));
        assert!(!metadata.contains(&directory.path().display().to_string()));
        let message = engine
            .message_with_attachments(
                &chat.id,
                None,
                "user",
                "Please inspect these".into(),
                attachments.clone(),
            )
            .unwrap();
        assert!(
            engine
                .discard_chat_file(&chat.id, &attachments[0].id)
                .is_err()
        );
        assert!(
            engine
                .attachment_preview(&chat.id, &attachments[1].id)
                .unwrap()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        let content = engine.attachment_message_content(&message).unwrap();
        let MessageContent::MultiPart(parts) = content else {
            panic!("Expected multimodal user content")
        };
        assert!(parts.iter().any(|part| matches!(part, ContentPart::Image { data, mime_type } if data == &image_bytes() && mime_type == "image/png")));
        assert!(parts.iter().any(
            |part| matches!(part, ContentPart::Text(text) if text.contains("private fixture"))
        ));
        drop(engine);
        let engine = Engine::open(directory.path().into()).unwrap();
        assert_eq!(
            engine.messages(&chat.id).unwrap()[0].attachments,
            attachments
        );
        assert!(
            engine
                .attachment_message_content(&engine.messages(&chat.id).unwrap()[0])
                .is_ok()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let root = directory
                .path()
                .join("attachments")
                .join(&chat.id)
                .join(&attachments[0].id);
            assert_eq!(
                fs::metadata(&root).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(root.join("content"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn prevents_cross_conversation_reads_and_modified_attachments() {
        let (directory, engine, chat) = engine_chat();
        let files = engine
            .stage_chat_files(&chat.id, vec![upload("note.txt", b"original")])
            .unwrap();
        let mut other_orbit = engine.orbit("assistant").unwrap();
        other_orbit.id = "other".into();
        other_orbit.name = "Other".into();
        engine.save_orbit(other_orbit).unwrap();
        let other = engine
            .create_conversation(vec!["other".into()], "other".into(), "Other".into(), None)
            .unwrap();
        assert!(engine.attachment_preview(&other.id, &files[0].id).is_err());
        assert!(
            engine
                .attachments_for_send(&other.id, &[files[0].id.clone()])
                .is_err()
        );
        assert!(
            engine
                .attachments_for_send(&chat.id, &[files[0].id.clone(), files[0].id.clone()])
                .is_err()
        );
        fs::write(
            directory
                .path()
                .join("attachments")
                .join(&chat.id)
                .join(&files[0].id)
                .join("content"),
            "changed",
        )
        .unwrap();
        assert!(
            engine
                .attachments_for_send(&chat.id, &[files[0].id.clone()])
                .is_err()
        );
    }

    #[tokio::test]
    async fn sprite_reset_removes_private_attachments_and_keeps_shared_files() {
        let (directory, engine, chat) = engine_chat();
        let mut other = engine.orbit("assistant").unwrap();
        other.id = "other".into();
        other.name = "Other".into();
        engine.save_orbit(other).unwrap();
        let group = engine
            .create_conversation(
                vec!["assistant".into(), "other".into()],
                "assistant".into(),
                "Group".into(),
                None,
            )
            .unwrap();
        let private = engine
            .stage_chat_files(&chat.id, vec![upload("private.txt", b"private")])
            .unwrap();
        let shared = engine
            .stage_chat_files(&group.id, vec![upload("shared.txt", b"shared")])
            .unwrap();
        engine.reset_orbit_data("assistant", true).await.unwrap();
        assert!(!directory.path().join("attachments").join(chat.id).exists());
        assert!(
            engine
                .attachments_for_send(&group.id, &[shared[0].id.clone()])
                .is_ok()
        );
        assert_eq!(private.len(), 1);
    }

    #[test]
    fn failed_batch_saves_nothing_and_unused_files_can_be_discarded() {
        let (directory, engine, chat) = engine_chat();
        assert!(
            engine
                .stage_chat_files(
                    &chat.id,
                    vec![upload("fine.txt", b"text"), upload("bad.bin", &[0xff])]
                )
                .is_err()
        );
        assert!(!directory.path().join("attachments").exists());
        let files = engine
            .stage_chat_files(&chat.id, vec![upload("draft.txt", b"draft")])
            .unwrap();
        engine.discard_chat_file(&chat.id, &files[0].id).unwrap();
        assert!(
            engine
                .attachments_for_send(&chat.id, &[files[0].id.clone()])
                .is_err()
        );
    }

    #[tokio::test]
    async fn rejected_attachments_never_persist_a_user_message_or_task() {
        let (_directory, engine, chat) = engine_chat();
        assert!(
            engine
                .send_message_with_attachments(&chat.id, String::new(), vec!["missing-file".into()])
                .is_err()
        );
        assert!(engine.messages(&chat.id).unwrap().is_empty());
        assert!(
            engine
                .store
                .list::<crate::model::Task>("tasks")
                .unwrap()
                .is_empty()
        );
        assert!(
            engine
                .send_message_with_attachments(&chat.id, String::new(), Vec::new())
                .is_err()
        );
    }

    #[test]
    fn older_text_messages_deserialize_without_attachments() {
        let message: Message = serde_json::from_value(serde_json::json!({
            "id":"before", "conversationId":"chat", "spriteId":null,
            "role":"user", "content":"An older message", "createdAt":"2026-11-30T00:00:00Z"
        }))
        .unwrap();
        assert!(message.attachments.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_attachment_payload_is_never_followed() {
        let (directory, engine, chat) = engine_chat();
        let files = engine
            .stage_chat_files(&chat.id, vec![upload("draft.txt", b"draft")])
            .unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        fs::write(outside.path(), "outside secret").unwrap();
        let path = directory
            .path()
            .join("attachments")
            .join(&chat.id)
            .join(&files[0].id)
            .join("content");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(outside.path(), &path).unwrap();
        assert!(
            engine
                .attachments_for_send(&chat.id, &[files[0].id.clone()])
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(outside.path()).unwrap(),
            "outside secret"
        );
    }
}
