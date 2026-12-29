//! Streaming Zstandard compression and decompression for VYP.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use thiserror::Error;
use vyp_format::CompressionMethod;

pub const DEFAULT_ZSTD_LEVEL: i32 = 3;
pub const MIN_ZSTD_LEVEL: i32 = 1;
pub const MAX_ZSTD_LEVEL: i32 = 22;

#[derive(Debug, Error)]
pub enum CompressionError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid compression level {0} (must be 1..=22)")]
    InvalidLevel(i32),
    #[error("decompression bomb or size mismatch: expected {expected} bytes, got {actual}")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("operation cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, CompressionError>;

pub fn validate_level(level: i32) -> Result<i32> {
    if !(MIN_ZSTD_LEVEL..=MAX_ZSTD_LEVEL).contains(&level) {
        return Err(CompressionError::InvalidLevel(level));
    }
    Ok(level)
}

/// Compresses a single chunk with Zstd. If Zstd does not shrink the data,
/// falls back to `CompressionMethod::Store` to avoid inflating incompressible inputs.
pub fn compress_chunk(input: &[u8], level: i32) -> Result<(Vec<u8>, CompressionMethod)> {
    let level = validate_level(level)?;
    if input.is_empty() {
        return Ok((Vec::new(), CompressionMethod::Store));
    }
    let compressed = zstd::bulk::compress(input, level)?;
    if compressed.len() < input.len() {
        Ok((compressed, CompressionMethod::Zstd))
    } else {
        Ok((input.to_vec(), CompressionMethod::Store))
    }
}

/// Decompresses a single chunk, strictly enforcing `expected_plain_len` to prevent
/// decompression bombs and truncated/inflated streams.
pub fn decompress_chunk(
    input: &[u8],
    expected_plain_len: usize,
    method: CompressionMethod,
) -> Result<Vec<u8>> {
    match method {
        CompressionMethod::Store => {
            if input.len() != expected_plain_len {
                return Err(CompressionError::SizeMismatch {
                    expected: expected_plain_len as u64,
                    actual: input.len() as u64,
                });
            }
            Ok(input.to_vec())
        }
        CompressionMethod::Zstd => {
            let mut decoder = zstd::stream::read::Decoder::new(input)?;
            let mut out = Vec::with_capacity(expected_plain_len);
            let mut buf = [0u8; 32 * 1024];
            let mut total = 0usize;
            loop {
                let n = decoder.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                total += n;
                if total > expected_plain_len {
                    return Err(CompressionError::SizeMismatch {
                        expected: expected_plain_len as u64,
                        actual: total as u64,
                    });
                }
                out.extend_from_slice(&buf[..n]);
            }
            if total != expected_plain_len {
                return Err(CompressionError::SizeMismatch {
                    expected: expected_plain_len as u64,
                    actual: total as u64,
                });
            }
            Ok(out)
        }
    }
}

/// Streams a Zstd-compressed input into `writer`, enforcing `expected_size` and
/// checking `cancel` periodically. Used for legacy VYP2 extraction/import.
pub fn decompress_zstd_stream_bounded<R: Read, W: Write>(
    reader: R,
    writer: &mut W,
    expected_size: u64,
    cancel: Option<&AtomicBool>,
) -> Result<u64> {
    let mut decoder = zstd::stream::read::Decoder::new(reader)?;
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        if let Some(flag) = cancel
            && flag.load(Ordering::Relaxed)
        {
            return Err(CompressionError::Cancelled);
        }
        let n = decoder.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .ok_or(CompressionError::SizeMismatch {
                expected: expected_size,
                actual: u64::MAX,
            })?;
        if total > expected_size {
            return Err(CompressionError::SizeMismatch {
                expected: expected_size,
                actual: total,
            });
        }
        writer.write_all(&buf[..n])?;
    }
    if total != expected_size {
        return Err(CompressionError::SizeMismatch {
            expected: expected_size,
            actual: total,
        });
    }
    Ok(total)
}
