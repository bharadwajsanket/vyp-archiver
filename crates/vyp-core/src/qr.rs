//! QR multi-part transport protocol for VYP archives.
//!
//! Frame format (binary, then Base64URL-no-pad with `VYPQ1:` prefix):
//! - magic: `[u8; 4]` = `b"VQ1\0"`
//! - session_id: `[u8; 8]` (first 8 bytes of BLAKE3(archive_bytes))
//! - chunk_index: `u32` LE (0-based)
//! - total_chunks: `u32` LE (>= 1)
//! - total_bytes: `u64` LE
//! - chunk_blake3_8: `[u8; 8]` (first 8 bytes of BLAKE3(chunk_payload))
//! - payload: `[u8]`

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64_URL};
use qrcode::{Color, EcLevel, QrCode};
use std::collections::{BTreeMap, HashSet};
use thiserror::Error;

pub const QR_URI_PREFIX: &str = "VYPQ1:";
pub const QR_FRAME_MAGIC: [u8; 4] = *b"VQ1\0";
pub const QR_FRAME_HEADER_LEN: usize = 4 + 8 + 4 + 4 + 8 + 8; // 36 bytes
pub const DEFAULT_QR_CHUNK_BYTES: usize = 600;
pub const MAX_QR_ARCHIVE_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB sanity cap for QR transport

#[derive(Debug, Error)]
pub enum QrError {
    #[error("archive too large for QR transport ({0} bytes, max {MAX_QR_ARCHIVE_BYTES})")]
    ArchiveTooLarge(u64),
    #[error("empty archive cannot be chunked")]
    EmptyInput,
    #[error("invalid QR payload format")]
    InvalidFormat,
    #[error("QR chunk integrity check failed")]
    ChecksumMismatch,
    #[error("session ID mismatch (expected {expected}, got {actual})")]
    SessionMismatch { expected: String, actual: String },
    #[error("incomplete transfer: missing {0} chunks")]
    Incomplete(u32),
    #[error("reconstructed size mismatch")]
    SizeMismatch,
    #[error("QR encoding error: {0}")]
    QrEncode(String),
}

pub type Result<T> = std::result::Result<T, QrError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrChunk {
    pub session_id_hex: String,
    pub chunk_index: u32,
    pub total_chunks: u32,
    pub total_bytes: u64,
    pub text_payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub width: usize,
    /// Row-major booleans: `true` = dark module, `false` = light module.
    pub modules: Vec<bool>,
}

/// Split raw archive bytes into self-describing QR text payloads (`VYPQ1:...`).
pub fn encode_archive_to_qr_chunks(
    archive_bytes: &[u8],
    max_chunk_bytes: usize,
) -> Result<Vec<QrChunk>> {
    if archive_bytes.is_empty() {
        return Err(QrError::EmptyInput);
    }
    if archive_bytes.len() as u64 > MAX_QR_ARCHIVE_BYTES {
        return Err(QrError::ArchiveTooLarge(archive_bytes.len() as u64));
    }
    let chunk_size = max_chunk_bytes.clamp(64, 1400);
    let total_bytes = archive_bytes.len() as u64;
    let archive_hash = blake3::hash(archive_bytes);
    let mut session_id = [0u8; 8];
    session_id.copy_from_slice(&archive_hash.as_bytes()[..8]);
    let session_id_hex = hex_encode(&session_id);

    let slices: Vec<&[u8]> = archive_bytes.chunks(chunk_size).collect();
    let total_chunks = slices.len() as u32;

    let mut out = Vec::with_capacity(slices.len());
    for (idx, slice) in slices.into_iter().enumerate() {
        let chunk_index = idx as u32;
        let chunk_hash = blake3::hash(slice);
        let mut frame = Vec::with_capacity(QR_FRAME_HEADER_LEN + slice.len());
        frame.extend_from_slice(&QR_FRAME_MAGIC);
        frame.extend_from_slice(&session_id);
        frame.extend_from_slice(&chunk_index.to_le_bytes());
        frame.extend_from_slice(&total_chunks.to_le_bytes());
        frame.extend_from_slice(&total_bytes.to_le_bytes());
        frame.extend_from_slice(&chunk_hash.as_bytes()[..8]);
        frame.extend_from_slice(slice);

        let text_payload = format!("{QR_URI_PREFIX}{}", B64_URL.encode(&frame));
        out.push(QrChunk {
            session_id_hex: session_id_hex.clone(),
            chunk_index,
            total_chunks,
            total_bytes,
            text_payload,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct DecodedQrChunk {
    pub session_id: [u8; 8],
    pub session_id_hex: String,
    pub chunk_index: u32,
    pub total_chunks: u32,
    pub total_bytes: u64,
    pub payload: Vec<u8>,
}

pub fn decode_qr_chunk(text_payload: &str) -> Result<DecodedQrChunk> {
    let encoded = text_payload
        .trim()
        .strip_prefix(QR_URI_PREFIX)
        .ok_or(QrError::InvalidFormat)?;
    let frame = B64_URL
        .decode(encoded)
        .map_err(|_| QrError::InvalidFormat)?;
    if frame.len() < QR_FRAME_HEADER_LEN {
        return Err(QrError::InvalidFormat);
    }
    if frame[0..4] != QR_FRAME_MAGIC {
        return Err(QrError::InvalidFormat);
    }
    let mut session_id = [0u8; 8];
    session_id.copy_from_slice(&frame[4..12]);
    let chunk_index = u32::from_le_bytes(frame[12..16].try_into().unwrap());
    let total_chunks = u32::from_le_bytes(frame[16..20].try_into().unwrap());
    let total_bytes = u64::from_le_bytes(frame[20..28].try_into().unwrap());
    let expected_hash = &frame[28..36];
    let payload = &frame[36..];

    if total_chunks == 0 || chunk_index >= total_chunks || total_bytes > MAX_QR_ARCHIVE_BYTES {
        return Err(QrError::InvalidFormat);
    }
    let actual_hash = blake3::hash(payload);
    if &actual_hash.as_bytes()[..8] != expected_hash {
        return Err(QrError::ChecksumMismatch);
    }

    Ok(DecodedQrChunk {
        session_id,
        session_id_hex: hex_encode(&session_id),
        chunk_index,
        total_chunks,
        total_bytes,
        payload: payload.to_vec(),
    })
}

/// Stateful, out-of-order QR chunk reassembler with duplicate & integrity checks.
#[derive(Debug, Default)]
pub struct QrReassembler {
    session_id: Option<[u8; 8]>,
    total_chunks: Option<u32>,
    total_bytes: Option<u64>,
    chunks: BTreeMap<u32, Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestStatus {
    Added,
    Duplicate,
}

impl QrReassembler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ingest(&mut self, text_payload: &str) -> Result<IngestStatus> {
        let decoded = decode_qr_chunk(text_payload)?;
        match self.session_id {
            None => {
                self.session_id = Some(decoded.session_id);
                self.total_chunks = Some(decoded.total_chunks);
                self.total_bytes = Some(decoded.total_bytes);
            }
            Some(sid) => {
                if sid != decoded.session_id {
                    return Err(QrError::SessionMismatch {
                        expected: hex_encode(&sid),
                        actual: decoded.session_id_hex,
                    });
                }
                if self.total_chunks != Some(decoded.total_chunks)
                    || self.total_bytes != Some(decoded.total_bytes)
                {
                    return Err(QrError::InvalidFormat);
                }
            }
        }

        if self.chunks.contains_key(&decoded.chunk_index) {
            return Ok(IngestStatus::Duplicate);
        }
        self.chunks.insert(decoded.chunk_index, decoded.payload);
        Ok(IngestStatus::Added)
    }

    pub fn session_id_hex(&self) -> Option<String> {
        self.session_id.map(|s| hex_encode(&s))
    }

    pub fn received_count(&self) -> u32 {
        self.chunks.len() as u32
    }

    pub fn total_chunks(&self) -> u32 {
        self.total_chunks.unwrap_or(0)
    }

    pub fn missing_indices(&self) -> Vec<u32> {
        let Some(total) = self.total_chunks else {
            return Vec::new();
        };
        let present: HashSet<u32> = self.chunks.keys().copied().collect();
        (0..total).filter(|i| !present.contains(i)).collect()
    }

    pub fn is_complete(&self) -> bool {
        matches!(self.total_chunks, Some(total) if self.chunks.len() as u32 == total)
    }

    pub fn assemble(&self) -> Result<Vec<u8>> {
        let total = self.total_chunks.ok_or(QrError::EmptyInput)?;
        let expected_bytes = self.total_bytes.ok_or(QrError::EmptyInput)?;
        let missing = self.missing_indices();
        if !missing.is_empty() {
            return Err(QrError::Incomplete(missing.len() as u32));
        }

        let mut out = Vec::with_capacity(expected_bytes as usize);
        for idx in 0..total {
            let part = self.chunks.get(&idx).ok_or(QrError::Incomplete(1))?;
            out.extend_from_slice(part);
        }
        if out.len() as u64 != expected_bytes {
            return Err(QrError::SizeMismatch);
        }
        if let Some(sid) = self.session_id {
            let actual = blake3::hash(&out);
            if actual.as_bytes()[..8] != sid {
                return Err(QrError::ChecksumMismatch);
            }
        }
        Ok(out)
    }
}

pub fn render_qr_matrix(text_payload: &str) -> Result<QrMatrix> {
    let code = QrCode::with_error_correction_level(text_payload.as_bytes(), EcLevel::M)
        .map_err(|e| QrError::QrEncode(e.to_string()))?;
    let width = code.width();
    let modules = code
        .into_colors()
        .into_iter()
        .map(|c| c == Color::Dark)
        .collect();
    Ok(QrMatrix { width, modules })
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}
