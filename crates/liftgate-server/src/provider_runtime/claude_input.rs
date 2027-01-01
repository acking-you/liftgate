//! Plan the Claude CLI copy only. Prefix hashes, saved responses and possible
//! subsequent routes must all retain the caller's unmodified messages.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use liftgate_claude_tui::{MAX_IMAGE_BYTES, MAX_IMAGES, MAX_INPUT};
use liftgate_recovery::{Failure, Transfer, Trigger};
use liftgate_types::canonical::{
    AuxiliaryTaskKind, CanonicalMessage, CanonicalPart, CanonicalRole, NormalizedTurnRequest,
};
use std::borrow::Cow;
use std::io::{Read, Write};

/// Some Claude Code compactions retain the caller's tool catalogue and
/// append a text-only task to an already delivered result. Only a trailing
/// user instruction counts. Never classify by inspecting tool output.
pub(super) fn auxiliary_history(req: &mut NormalizedTurnRequest) -> bool {
    if !req
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .any(|p| matches!(p, CanonicalPart::ToolResult { .. }))
    {
        return false;
    }
    if req.auxiliary_task.is_none() {
        let compaction = req
            .messages
            .iter()
            .rev()
            .take_while(|m| m.role == CanonicalRole::User)
            .flat_map(|m| &m.parts)
            .any(|p| {
                let CanonicalPart::Text(text) = p else {
                    return false;
                };
                if text.len() > 64 * 1024 {
                    return false;
                }
                let lower = text.to_ascii_lowercase();
                lower.contains("create a detailed summary of the conversation so far")
                    && lower.contains("respond with text only")
                    && lower.contains("do not call any tools")
                    && lower.contains("<summary>")
            });
        if !compaction
            || req
                .tool_constraints
                .as_deref()
                .is_some_and(|c| c.requires_call())
        {
            return false;
        }
        // Routing has already selected the model. This only makes the
        // remaining transport a one-shot with no shared session lookup.
        req.auxiliary_task = Some(AuxiliaryTaskKind::AwayRecapOrSuggestion);
    }
    req.client_tools.clear();
    req.retain_response_history = false;
    req.tool_constraints = None;
    req.enable_native_web_search = false;
    req.enable_native_web_fetch = false;
    req.force_native_web_search = false;
    req.force_native_web_fetch = false;
    req.gateway_web_search_injected = false;
    req.gateway_web_fetch_injected = false;
    true
}

pub(super) fn plan(messages: &[CanonicalMessage], trigger: Trigger) -> Transfer {
    let mut stats = Transfer {
        trigger,
        method: liftgate_recovery::Method::Direct,
        delta_messages: messages.len(),
        input_limit: MAX_INPUT,
        image_count_limit: MAX_IMAGES,
        image_bytes_limit: MAX_IMAGE_BYTES,
        ..Default::default()
    };
    for part in messages.iter().flat_map(|m| &m.parts) {
        if let CanonicalPart::ImageBase64 { data, .. } = part {
            stats.image_count += 1;
            stats.image_bytes = stats.image_bytes.saturating_add(data.len());
        }
    }
    stats.count_exceeded = stats.image_count > MAX_IMAGES;
    stats.bytes_exceeded = stats.image_bytes > MAX_IMAGE_BYTES;
    stats
}

pub(super) async fn prepare<'a>(
    messages: &'a [CanonicalMessage],
    stats: &mut Transfer,
) -> Result<Cow<'a, [CanonicalMessage]>, Failure> {
    if !stats.count_exceeded && !stats.bytes_exceeded {
        stats.prepared_count = stats.image_count;
        stats.prepared_bytes = stats.image_bytes;
        return Ok(Cow::Borrowed(messages));
    }
    let mut selected = messages.to_owned();
    let mut count = stats.image_count;
    let mut bytes = stats.image_bytes;
    // Never evict the current user input (including following tool images).
    // Pure tool replies in earlier user-role messages belong to old turns.
    let current = messages
        .iter()
        .rposition(|m| {
            m.role == CanonicalRole::User
                && m.parts.iter().any(|p| {
                    matches!(p,
        CanonicalPart::Text(t) if !t.trim().is_empty())
                        || matches!(
                            p,
                            CanonicalPart::ImageBase64 {
                                in_tool_result: false,
                                ..
                            }
                        )
                })
        })
        .unwrap_or_else(|| messages.len().saturating_sub(1));
    'prune: for message in selected.iter_mut().take(current) {
        for part in &mut message.parts {
            if count <= MAX_IMAGES && bytes <= MAX_IMAGE_BYTES {
                break 'prune;
            }
            if let CanonicalPart::ImageBase64 {
                data,
                in_tool_result,
                ..
            } = part
            {
                count -= 1;
                bytes -= data.len();
                stats.removed += 1;
                stats.removed_bytes += data.len();
                let note = if *in_tool_result {
                    "[Earlier tool result image omitted to fit the attachment limit]"
                } else {
                    "[Earlier image omitted to fit the attachment limit]"
                };
                *part = CanonicalPart::Text(note.into());
            }
        }
    }
    // No lossless recompression can make 17 separate, required images into 16.
    if count > MAX_IMAGES {
        return Err(Failure::AttachmentLimit);
    }
    if bytes > MAX_IMAGE_BYTES {
        let task = tokio::task::spawn_blocking(move || {
            let mut optimized = 0;
            let mut remaining = bytes;
            let mut budget = 96 * 1024 * 1024;
            for part in selected.iter_mut().flat_map(|m| &mut m.parts) {
                if remaining <= MAX_IMAGE_BYTES {
                    break;
                }
                let CanonicalPart::ImageBase64 {
                    data, media_type, ..
                } = part
                else {
                    continue;
                };
                if let Some(smaller) = lossless(data, media_type, &mut budget) {
                    remaining -= data.len() - smaller.len();
                    *data = smaller;
                    optimized += 1;
                }
            }
            (selected, optimized, remaining)
        });
        (selected, stats.optimized, bytes) = task.await.map_err(|_| Failure::AttachmentLimit)?;
        if bytes > MAX_IMAGE_BYTES {
            return Err(Failure::AttachmentLimit);
        }
    }
    stats.prepared_count = count;
    stats.prepared_bytes = bytes;
    Ok(Cow::Owned(selected))
}

fn lossless(data: &str, media: &str, budget: &mut usize) -> Option<String> {
    let compact = data
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect::<Vec<_>>();
    let raw = STANDARD.decode(&compact).ok()?;
    let bytes = if media == "image/png" {
        repack_png(&raw, budget).unwrap_or(raw)
    } else {
        raw
    };
    let candidate = STANDARD.encode(bytes);
    (candidate.len() < data.len()).then_some(candidate)
}

// Recompress the exact filtered IDAT stream, without touching IHDR, Exif,
// color profiles, transparency or any other chunk. Never decode to RGB,
// resize or drop frames. Invalid and animated inputs are left alone.
fn repack_png(raw: &[u8], budget: &mut usize) -> Option<Vec<u8>> {
    use flate2::{Compression, Crc, bufread::ZlibDecoder, write::ZlibEncoder};
    let signature = b"\x89PNG\r\n\x1a\n";
    if !raw.starts_with(signature) || *budget == 0 {
        return None;
    }
    let mut pos = 8;
    let mut range = None;
    let mut compressed = Vec::new();
    let mut finished = false;
    while let Some(header) = raw.get(pos..pos + 8) {
        let size = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
        let next = pos.checked_add(size)?.checked_add(12)?;
        let block = raw.get(pos..next)?;
        let mut crc = Crc::new();
        crc.update(&block[4..size + 8]);
        if crc.sum().to_be_bytes() != block[size + 8..] {
            return None;
        }
        match &header[4..] {
            b"acTL" | b"fcTL" | b"fdAT" => return None,
            b"IDAT" => {
                let (first, end) = *range.get_or_insert((pos, pos));
                if end != pos {
                    return None;
                }
                compressed.extend_from_slice(&block[8..size + 8]);
                range = Some((first, next));
            }
            b"IEND" => {
                finished = next == raw.len() && size == 0;
                break;
            }
            _ => {}
        }
        pos = next;
    }
    if !finished {
        return None;
    }
    let (first, end) = range?;
    let mut stream = ZlibDecoder::new(compressed.as_slice());
    let mut output = ZlibEncoder::new(Vec::new(), Compression::best());
    let mut block = [0u8; 32768];
    loop {
        let n = stream.read(&mut block).ok()?;
        if n == 0 {
            break;
        }
        if n > *budget {
            *budget = 0;
            return None;
        }
        *budget -= n;
        output.write_all(&block[..n]).ok()?;
    }
    if stream.total_in() != compressed.len() as u64 {
        return None;
    }
    let idat = output.finish().ok()?;
    if idat.len() >= compressed.len() {
        return None;
    }
    let mut out = raw[..first].to_vec();
    out.extend_from_slice(&u32::try_from(idat.len()).ok()?.to_be_bytes());
    out.extend_from_slice(b"IDAT");
    out.extend_from_slice(&idat);
    let mut crc = Crc::new();
    crc.update(&out[first + 4..]);
    out.extend_from_slice(&crc.sum().to_be_bytes());
    out.extend_from_slice(&raw[end..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image(data: String, tool: bool) -> CanonicalPart {
        CanonicalPart::ImageBase64 {
            media_type: "image/png".into(),
            data,
            declared_media_type: None,
            in_tool_result: tool,
        }
    }
    fn user(parts: Vec<CanonicalPart>) -> CanonicalMessage {
        CanonicalMessage {
            role: CanonicalRole::User,
            parts,
        }
    }

    #[tokio::test]
    async fn attachments_are_pruned_only_on_the_selected_copy_before_json_import() {
        use liftgate_recovery::{History, Stage, Store, Turn};
        use liftgate_types::anthropic::normalize_anthropic_request;
        use serde_json::json;
        let mut req = normalize_anthropic_request(
            serde_json::from_value(json!({
            "model":"claude-opus-5-6","max_tokens":32,
            "messages":[{"role":"user","content":"review"}]}))
            .unwrap(),
        )
        .unwrap();
        let mut old = vec![CanonicalPart::Text("preserve description".into())];
        for i in 1..=17 {
            old.push(image(format!("attachment{i}"), false));
        }
        req.messages = vec![
            user(old),
            CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts: vec![CanonicalPart::ToolCall {
                    call_id: "call_a".into(),
                    name: "inspect".into(),
                    arguments: "{}".into(),
                    is_custom: false,
                }],
            },
            user(vec![
                CanonicalPart::ToolResult {
                    call_id: "call_a".into(),
                    output: "result".into(),
                    is_error: true,
                },
                image("from-tool".into(), true),
            ]),
            user(vec![
                CanonicalPart::Text("inspect".into()),
                image("newest".into(), false),
            ]),
        ];
        let original = req.messages.clone();
        let mut stats = plan(&original, Trigger::Both);
        let copy = prepare(&req.messages, &mut stats).await.unwrap();
        assert_eq!(
            (stats.image_count, stats.removed, stats.prepared_count),
            (19, 3, 16)
        );
        assert!(matches!(&copy[0].parts[0],CanonicalPart::Text(t) if t=="preserve description"));
        assert!(matches!(&copy[0].parts[3],CanonicalPart::Text(t) if t.contains("omitted")));
        assert_eq!(copy[0].parts[4], original[0].parts[4]);
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(Some(root.path()));
        let session = store
            .begin(Turn {
                request: &req,
                link: None,
                model: "claude-opus-5-6",
                instance: "claude-code",
                protocol: "anthropic_messages",
            })
            .unwrap();
        session.classify(Stage::P2);
        session.transfer(stats);
        let imported = session
            .import(History {
                messages: &copy,
                tools: &[],
                system_bytes: 0,
                context_tokens: 200_000,
                output_tokens: 256,
                input_bytes: MAX_INPUT,
            })
            .await
            .unwrap();
        assert_eq!(imported.images.len(), 16);
        assert_eq!(imported.images[0].data, "attachment4");
        assert_eq!(imported.images[14].data, "from-tool");
        assert_eq!(imported.images[15].data, "newest");
        assert!(
            imported.text.contains("\"is_error\":true")
                && imported.text.contains("preserve description")
        );
        assert_eq!(original, req.messages);
        session.accepted().await;
    }

    #[tokio::test]
    async fn keeps_exact_limits_and_evicts_by_count_and_bytes_independently() {
        let mut history = vec![
            user(vec![
                image("x".repeat(32), false),
                image("y".repeat(32), false),
            ]),
            user((0..15).map(|_| image("z".repeat(4), false)).collect()),
        ];
        let mut stats = plan(&history, Trigger::Ordinary);
        let copy = prepare(&history, &mut stats).await.unwrap();
        assert_eq!(stats.removed, 1);
        assert_eq!(copy[0].parts[1], history[0].parts[1]);
        history[0].parts[1] = image("m".repeat(MAX_IMAGE_BYTES - 60), false);
        let mut stats = plan(&history, Trigger::Ordinary);
        let _ = prepare(&history, &mut stats).await.unwrap();
        assert!(stats.count_exceeded && stats.bytes_exceeded);
        assert_eq!(
            (stats.prepared_count, stats.prepared_bytes),
            (16, MAX_IMAGE_BYTES)
        );
        history[0].parts.remove(0);
        let mut stats = plan(&history, Trigger::Ordinary);
        assert!(matches!(
            prepare(&history, &mut stats).await.unwrap(),
            Cow::Borrowed(_)
        ));
        history[0].parts[0] = image("m".repeat(MAX_IMAGE_BYTES), false);
        let mut stats = plan(&history, Trigger::Ordinary);
        let _ = prepare(&history, &mut stats).await.unwrap();
        assert!(!stats.count_exceeded && stats.bytes_exceeded);
        assert_eq!((stats.prepared_count, stats.removed), (15, 1));
    }

    #[tokio::test]
    async fn current_only_overflow_rejects_instead_of_dropping_images() {
        for current in [
            user(vec![image("aaaa".into(), false); 17]),
            user(vec![image("!".repeat(MAX_IMAGE_BYTES + 1), false)]),
        ] {
            let source = [current];
            let mut stats = plan(&source, Trigger::Resume);
            assert_eq!(
                prepare(&source, &mut stats).await.unwrap_err(),
                Failure::AttachmentLimit
            );
            assert_eq!((stats.removed, stats.prepared_count), (0, 0));
        }
    }

    #[test]
    fn recompression_roundtrips_exact_pixel_data_and_rejects_malformed_chunks() {
        use image::{
            ExtendedColorType, ImageEncoder,
            codecs::png::{CompressionType, FilterType, PngEncoder},
        };
        let source = vec![127; 192 * 192 * 4];
        let mut data = Vec::new();
        PngEncoder::new_with_quality(&mut data, CompressionType::Fast, FilterType::NoFilter)
            .write_image(&source, 192, 192, ExtendedColorType::Rgba8)
            .unwrap();
        let mut budget = 256 * 1024;
        let smaller = repack_png(&data, &mut budget).unwrap();
        assert!(smaller.len() < data.len());
        assert_eq!(
            image::load_from_memory(&smaller)
                .unwrap()
                .to_rgba8()
                .as_raw(),
            &source
        );
        assert!(repack_png(&data, &mut 2).is_none());
        data[28] ^= 1;
        assert!(repack_png(&data, &mut budget).is_none());
    }
}
