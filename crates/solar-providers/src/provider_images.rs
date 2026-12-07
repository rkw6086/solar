//! Adapt the final model request, including images retained from earlier turns.
//! The attachment store and the agent's saved conversation keep their original bytes.

use image::{
    DynamicImage, ImageFormat, ImageReader, codecs::jpeg::JpegEncoder, imageops::FilterType,
};
use solar_agent_core::{AgentError, AgentErrorKind, ContentPart, MessageContent, TurnRequest};
use std::io::Cursor;

const OLD_IMAGE: &str = "[An older image was left out of this model request.]";
const UNAVAILABLE_IMAGE: &str = "[An image could not be prepared for this model request.]";

#[derive(Clone, Copy)]
pub(crate) struct ImageLimits {
    per_image: usize,
    // Leave room for JSON, tool definitions, and text after base64 encoding.
    total: usize,
    count: usize,
}

// 3.75 MB raw and 5 MB base64 per image. Bedrock InvokeModel allows a
// 25,000,000-byte request body, while Converse allows 20 images per message.
pub(crate) const BEDROCK_IMAGES: ImageLimits = ImageLimits {
    per_image: 3_700_000,
    total: 14_000_000,
    count: 20,
};

pub(crate) const ANTHROPIC_IMAGES: ImageLimits = ImageLimits {
    per_image: 7_400_000,
    total: 84_000_000,
    count: usize::MAX,
};

pub(crate) async fn prepare_images(
    request: TurnRequest,
    limits: ImageLimits,
) -> Result<TurnRequest, AgentError> {
    if !request.messages.iter().any(|message| {
        matches!(&message.content, MessageContent::MultiPart(parts)
            if parts.iter().any(|part| matches!(part, ContentPart::Image { .. })))
    }) {
        return Ok(request);
    }
    tokio::task::spawn_blocking(move || fit_images(request, limits))
        .await
        .map_err(|_| {
            AgentError::new(
                AgentErrorKind::InvalidRequest,
                "Solar could not prepare the images for this model",
            )
        })
}

fn fit_images(mut request: TurnRequest, limits: ImageLimits) -> TurnRequest {
    let (count, size) = request
        .messages
        .iter()
        .rev()
        .filter_map(|message| match &message.content {
            MessageContent::MultiPart(parts) => Some(parts),
            _ => None,
        })
        .flat_map(|parts| parts.iter().rev())
        .filter_map(|part| match part {
            ContentPart::Image { data, .. } => Some(data.len().min(limits.per_image)),
            _ => None,
        })
        .take(limits.count)
        .fold((0, 0usize), |(count, size), bytes| {
            (count + 1, size.saturating_add(bytes))
        });
    if count == 0 {
        return request;
    }
    // Claude tightens the dimension limit for requests with over 20 images.
    let max_edge = if count > 20 { 3000 } else { 8000 };
    let mut remaining = limits.total;
    let per_image = if size > remaining {
        limits.per_image.min(remaining / count)
    } else {
        limits.per_image
    };
    let mut seen = 0;
    for message in request.messages.iter_mut().rev() {
        let MessageContent::MultiPart(parts) = &mut message.content else {
            continue;
        };
        for part in parts.iter_mut().rev() {
            let ContentPart::Image { data, mime_type } = part else {
                continue;
            };
            seen += 1;
            if seen > limits.count || remaining == 0 {
                *part = ContentPart::Text(OLD_IMAGE.into());
                continue;
            }
            let max_bytes = per_image.min(remaining);
            match fit_image(data, max_edge, max_bytes) {
                Ok((new_bytes, format)) => {
                    if let Some(new_bytes) = new_bytes {
                        *data = new_bytes;
                    }
                    let actual_mime = format.to_mime_type();
                    if mime_type != actual_mime {
                        *mime_type = actual_mime.to_owned();
                    }
                    remaining -= data.len();
                }
                Err(_) => *part = ContentPart::Text(UNAVAILABLE_IMAGE.into()),
            }
        }
    }
    request
}

fn fit_image(
    data: &[u8],
    max_edge: u32,
    max_bytes: usize,
) -> image::ImageResult<(Option<Vec<u8>>, ImageFormat)> {
    let format = image::guess_format(data)?;
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let (width, height) = ImageReader::with_format(Cursor::new(data), format).into_dimensions()?;
    let supported = matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
    );
    if supported && width <= max_edge && height <= max_edge && data.len() <= max_bytes {
        return Ok((None, format));
    }

    // A compressed or malformed retained tool image must not allocate an
    // unbounded buffer while being downscaled.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(160 * 1024 * 1024);
    if u64::from(width) * u64::from(height) > 40_000_000 {
        return Err(image::ImageError::Limits(
            image::error::LimitError::from_kind(image::error::LimitErrorKind::InsufficientMemory),
        ));
    }
    reader.limits(limits);
    let mut image = reader.decode()?;
    if width > max_edge || height > max_edge {
        image = image.resize(max_edge, max_edge, FilterType::Triangle);
    }

    // Maintain transparency and sharp screenshot text where possible.
    if format == ImageFormat::Png && (image.color().has_alpha() || data.len() <= max_bytes) {
        let mut png = Cursor::new(Vec::new());
        image.write_to(&mut png, ImageFormat::Png)?;
        let png = png.into_inner();
        if png.len() <= max_bytes {
            return Ok((Some(png), ImageFormat::Png));
        }
    }

    let mut image = DynamicImage::ImageRgb8(image.into_rgb8());
    loop {
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, 88).encode_image(&image)?;
        if jpeg.len() <= max_bytes {
            return Ok((Some(jpeg), ImageFormat::Jpeg));
        }
        let edge = image.width().max(image.height());
        if edge <= 1 {
            return Err(image::ImageError::Limits(
                image::error::LimitError::from_kind(
                    image::error::LimitErrorKind::InsufficientMemory,
                ),
            ));
        }
        let edge = (edge * 3 / 4).max(1);
        image = image.resize(edge, edge, FilterType::Triangle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use solar_agent_core::{ConversationMessage, MessageRole};

    fn png(image: DynamicImage) -> Vec<u8> {
        let mut output = Cursor::new(Vec::new());
        image.write_to(&mut output, ImageFormat::Png).unwrap();
        output.into_inner()
    }

    fn noisy_png(width: u32, height: u32) -> Vec<u8> {
        let mut random = 987_654_321u32;
        let image = image::RgbImage::from_fn(width, height, |_, _| {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            let [r, g, b, _] = random.to_le_bytes();
            image::Rgb([r, g, b])
        });
        png(DynamicImage::ImageRgb8(image))
    }

    #[test]
    fn image_byte_limit_keeps_a_decodable_model_copy() {
        let original = noisy_png(1280, 1024);
        assert!(original.len() > BEDROCK_IMAGES.per_image);
        let (output, format) = fit_image(&original, 8000, BEDROCK_IMAGES.per_image).unwrap();
        let bytes = output.unwrap();
        assert!(bytes.len().div_ceil(3) * 4 < 5_000_000);
        assert_eq!(format, ImageFormat::Jpeg);
        let decoded = image::load_from_memory_with_format(&bytes, format).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1280, 1024));
    }

    #[test]
    fn combined_image_budget_resizes_even_individually_small_images() {
        let original = noisy_png(128, 128);
        let limits = ImageLimits {
            per_image: 64_000,
            total: 22_000,
            count: 20,
        };
        assert!(original.len() < limits.per_image && original.len() * 3 > limits.total);
        let parts = (0..3)
            .map(|_| ContentPart::Image {
                data: original.clone(),
                mime_type: "image/png".into(),
            })
            .collect();
        let request = fit_images(
            TurnRequest::new(
                "fixture",
                vec![ConversationMessage {
                    role: MessageRole::User,
                    content: MessageContent::MultiPart(parts),
                }],
            ),
            limits,
        );
        let MessageContent::MultiPart(parts) = &request.messages[0].content else {
            panic!("multipart model request");
        };
        let output_sizes = parts.iter().map(|part| match part {
            ContentPart::Image { data, .. } => data.len(),
            _ => panic!("all three images should fit"),
        });
        assert!(output_sizes.sum::<usize>() <= limits.total);
    }

    #[test]
    fn bedrock_budget_keeps_recent_images_and_preserves_tool_receipts() {
        let old = png(DynamicImage::new_rgb8(4, 4));
        let recent = png(DynamicImage::new_rgb8(5, 5));
        let mut parts = vec![ContentPart::ToolResult {
            tool_use_id: "screenshots".into(),
            content: "Captured screenshots".into(),
            is_error: false,
        }];
        for _ in 0..BEDROCK_IMAGES.count {
            parts.push(ContentPart::Image {
                data: old.clone(),
                mime_type: "image/png".into(),
            });
        }
        parts.push(ContentPart::Image {
            data: recent.clone(),
            mime_type: "image/png".into(),
        });
        let original = TurnRequest::new(
            "test-model",
            vec![ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::MultiPart(parts),
            }],
        );
        let request = fit_images(original.clone(), BEDROCK_IMAGES);
        let MessageContent::MultiPart(parts) = &request.messages[0].content else {
            panic!("multipart model request");
        };
        assert!(
            matches!(&parts[0], ContentPart::ToolResult { tool_use_id, .. } if tool_use_id == "screenshots")
        );
        assert!(matches!(&parts[1], ContentPart::Text(note) if note == OLD_IMAGE));
        assert_eq!(
            parts
                .iter()
                .filter(|part| matches!(part, ContentPart::Image { .. }))
                .count(),
            BEDROCK_IMAGES.count
        );
        assert!(
            matches!(parts.last().unwrap(), ContentPart::Image { data, mime_type } if data == &recent && mime_type == "image/png")
        );
        assert!(
            matches!(&original.messages[0].content, MessageContent::MultiPart(parts) if matches!(&parts[1], ContentPart::Image { data, .. } if data == &old))
        );
    }
}
