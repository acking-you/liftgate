//! Image attachments: uploaded before the message that names them, in whichever mode
//! `BeginGrokBotAttachmentUpload` picks.

use base64::Engine as _;
use bytes::Bytes;
use liftgate_grok_bot_proto::messages::{
    AttachmentUploadMode, AttachmentUploadRefusal, BeginAttachmentUploadRequest,
    BeginAttachmentUploadResponse, CompleteAttachmentUploadRequest,
    CompleteAttachmentUploadResponse, PresignUploadPartsRequest, PresignUploadPartsResponse,
    UploadAttachmentChunkRequest, UploadAttachmentChunkResponse, UploadPartChecksum, rpc,
};
use liftgate_provider_chat::message::Image;
use sha2::{Digest as _, Sha256};

use crate::{
    client::{RpcClient, UNARY_TIMEOUT},
    config::GrokBotInstanceConfig,
    error::GrokBotRuntimeError,
};

const CHUNK_BYTES: usize = 2 * 1024 * 1024;
const MAX_PARTS: usize = 64;

/// Uploads `image` for `agent_id`, returning the path and file name a message attaches.
pub(crate) async fn upload(
    client: &RpcClient,
    cfg: &GrokBotInstanceConfig,
    agent_id: &str,
    session_id: &str,
    index: usize,
    image: &Image,
) -> Result<(String, String), GrokBotRuntimeError> {
    let encoded = image.data_base64.trim().trim_end_matches('=');
    let data = Bytes::from(
        base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(encoded)
            .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded))
            .map_err(|source| GrokBotRuntimeError::AttachmentBase64 { index, source })?,
    );
    let file_name = format!(
        "attachment-{}.{}",
        index.saturating_add(1),
        extension(&image.media_type)
    );
    let sha256_hex = hex(&Sha256::digest(&data));
    let begin = BeginAttachmentUploadRequest {
        agent_id: agent_id.to_owned(),
        file_name: file_name.clone(),
        size_bytes: i64::try_from(data.len()).unwrap_or(i64::MAX),
        supports_store_attachment_refs: true,
        supports_multipart: true,
        sha256_hex: Some(sha256_hex.clone()),
        supports_server_write: true,
    };
    let (begun, _) = client
        .unary::<BeginAttachmentUploadResponse>(
            cfg,
            rpc::BEGIN_ATTACHMENT_UPLOAD,
            &begin,
            UNARY_TIMEOUT,
        )
        .await?;
    let refused = |refusal| GrokBotRuntimeError::AttachmentRefused {
        file_name: file_name.clone(),
        refusal,
    };
    let parts: Vec<Bytes> = match begun.mode() {
        AttachmentUploadMode::Refused => return Err(refused(begun.refusal())),
        AttachmentUploadMode::SinglePut => vec![data],
        AttachmentUploadMode::Multipart => {
            let size = usize::try_from(begun.part_size_bytes)
                .ok()
                .filter(|&size| size > 0 && data.len().div_ceil(size) <= MAX_PARTS)
                .ok_or(GrokBotRuntimeError::Incomplete {
                    rpc: rpc::BEGIN_ATTACHMENT_UPLOAD,
                    missing: "a usable part size",
                })?;
            (0..data.len().max(1))
                .step_by(size)
                .map(|start| data.slice(start..start.saturating_add(size).min(data.len())))
                .collect()
        }
        AttachmentUploadMode::Unspecified
        | AttachmentUploadMode::UseBox
        | AttachmentUploadMode::ServerWrite => {
            let path = upload_chunks(
                client,
                cfg,
                agent_id,
                session_id,
                &file_name,
                &sha256_hex,
                data,
            )
            .await?;
            return Ok((path, file_name));
        }
    };

    let targets = if begun.mode() == AttachmentUploadMode::SinglePut {
        vec![begun.put.clone()]
    } else {
        let checksums = (1u32..)
            .zip(&parts)
            .map(|(part_number, part)| UploadPartChecksum {
                part_number,
                checksum_sha256: Bytes::copy_from_slice(&Sha256::digest(part)),
            })
            .collect();
        let (presigned, _) = client
            .unary::<PresignUploadPartsResponse>(
                cfg,
                rpc::PRESIGN_ATTACHMENT_UPLOAD_PARTS,
                &PresignUploadPartsRequest {
                    upload_token: begun.upload_token.clone(),
                    parts: checksums,
                },
                UNARY_TIMEOUT,
            )
            .await?;
        if presigned.refusal() != AttachmentUploadRefusal::Unspecified {
            return Err(refused(presigned.refusal()));
        }
        let mut targets = vec![None; parts.len()];
        for part in presigned.parts {
            let slot = usize::try_from(part.part_number)
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| targets.get_mut(i));
            if let Some(slot) = slot {
                *slot = part.target;
            }
        }
        targets
    };
    for (part, target) in parts.into_iter().zip(targets) {
        let target = target.ok_or(GrokBotRuntimeError::Incomplete {
            rpc: rpc::PRESIGN_ATTACHMENT_UPLOAD_PARTS,
            missing: "an upload target for every part",
        })?;
        client
            .put_presigned(cfg, &target.url, target.headers, part)
            .await?;
    }
    let (completed, _) = client
        .unary::<CompleteAttachmentUploadResponse>(
            cfg,
            rpc::COMPLETE_ATTACHMENT_UPLOAD,
            &CompleteAttachmentUploadRequest {
                upload_token: begun.upload_token,
            },
            UNARY_TIMEOUT,
        )
        .await?;
    if completed.refusal() != AttachmentUploadRefusal::Unspecified {
        return Err(refused(completed.refusal()));
    }
    if completed.alias.trim().is_empty() {
        return Err(GrokBotRuntimeError::Incomplete {
            rpc: rpc::COMPLETE_ATTACHMENT_UPLOAD,
            missing: "an attachment alias",
        });
    }
    Ok((completed.alias, file_name))
}

/// The upload mode that streams the file through Grok Bot itself.
async fn upload_chunks(
    client: &RpcClient,
    cfg: &GrokBotInstanceConfig,
    agent_id: &str,
    session_id: &str,
    file_name: &str,
    sha256_hex: &str,
    data: Bytes,
) -> Result<String, GrokBotRuntimeError> {
    let upload_id = uuid::Uuid::new_v4().to_string();
    let total_size = i64::try_from(data.len()).unwrap_or(i64::MAX);
    let mut path = None;
    for start in (0..data.len().max(1)).step_by(CHUNK_BYTES) {
        let chunk = UploadAttachmentChunkRequest {
            agent_id: agent_id.to_owned(),
            upload_id: upload_id.clone(),
            file_name: file_name.to_owned(),
            offset: i64::try_from(start).unwrap_or(i64::MAX),
            total_size,
            data: data.slice(start..start.saturating_add(CHUNK_BYTES).min(data.len())),
            sha256_hex: Some(sha256_hex.to_owned()),
            session_id: Some(session_id.to_owned()),
        };
        let (resp, _) = client
            .unary::<UploadAttachmentChunkResponse>(
                cfg,
                rpc::UPLOAD_ATTACHMENT_CHUNK,
                &chunk,
                UNARY_TIMEOUT,
            )
            .await?;
        path = resp.path.filter(|p| !p.trim().is_empty()).or(path);
    }
    path.ok_or(GrokBotRuntimeError::Incomplete {
        rpc: rpc::UPLOAD_ATTACHMENT_CHUNK,
        missing: "an attachment path",
    })
}

fn extension(media_type: &str) -> &'static str {
    let media_type = media_type.trim().to_ascii_lowercase();
    if media_type.contains("jpeg") || media_type.contains("jpg") {
        "jpg"
    } else if media_type.contains("webp") {
        "webp"
    } else if media_type.contains("gif") {
        "gif"
    } else {
        "png"
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
