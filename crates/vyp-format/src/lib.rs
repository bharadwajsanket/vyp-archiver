//! VYP 3.0 & VYP2 binary format definitions and safe, bounded parsers.
//!
//! All multi-byte integers are explicitly little-endian. No native C struct
//! serialization or platform-dependent padding is used for VYP 3.0.

pub mod vyp2;

use std::io::{Read, Write};
use thiserror::Error;

pub const VYP3_MAGIC: [u8; 4] = *b"VYP3";
pub const VYP3_HEADER_SIZE: usize = 64;
pub const VYP3_FORMAT_VERSION: u16 = 3;
pub const VYP3_MIN_READER_VERSION: u16 = 3;
pub const VYP3_FOOTER_MAGIC: [u8; 8] = *b"VYP3END\0";
pub const VYP3_FOOTER_SIZE: usize = 16;

/// Default maximum uncompressed chunk size: 1 MiB.
pub const DEFAULT_CHUNK_SIZE: usize = 1024 * 1024;
/// Hard upper bound on a single chunk's uncompressed size (16 MiB) to prevent OOM.
pub const MAX_CHUNK_SIZE: u32 = 16 * 1024 * 1024;
/// Hard upper bound on key envelope size (4 MiB).
pub const MAX_KEY_ENVELOPE_SIZE: u32 = 4 * 1024 * 1024;
/// Hard upper bound on index envelope size (256 MiB).
pub const MAX_INDEX_SIZE: u64 = 256 * 1024 * 1024;
/// Hard upper bound on path length in bytes (4096).
pub const MAX_PATH_BYTES: usize = 4096;
/// Hard upper bound on entry count in a single index (10,000,000).
pub const MAX_ENTRY_COUNT: u64 = 10_000_000;

pub const FLAG_ENCRYPTED: u32 = 0x0001;
pub const FLAG_PASSWORD_SLOT: u32 = 0x0002;
pub const FLAG_RECIPIENT_SLOT: u32 = 0x0004;
pub const FLAG_FINALIZED: u32 = 0x0008;

#[derive(Debug, Error)]
pub enum FormatError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid magic bytes")]
    InvalidMagic,
    #[error("unsupported VYP version: {0} (minimum reader {1})")]
    UnsupportedVersion(u16, u16),
    #[error("invalid cipher suite id: {0}")]
    InvalidCipherSuite(u8),
    #[error("invalid KDF id: {0}")]
    InvalidKdfId(u8),
    #[error("invalid compression method: {0}")]
    InvalidCompressionMethod(u8),
    #[error("invalid entry type: {0}")]
    InvalidEntryType(u8),
    #[error("invalid key slot type: {0}")]
    InvalidSlotType(u8),
    #[error("corrupted or truncated structure: {0}")]
    Corrupted(&'static str),
    #[error("limit exceeded: {0}")]
    LimitExceeded(&'static str),
    #[error("invalid UTF-8 path")]
    InvalidUtf8,
    #[error("unsafe archive path: {0}")]
    UnsafePath(String),
    #[error("integer overflow")]
    Overflow,
}

pub type Result<T> = std::result::Result<T, FormatError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CipherSuite {
    None = 0,
    XChaCha20Poly1305 = 1,
    Aes256Gcm = 2,
}

impl TryFrom<u8> for CipherSuite {
    type Error = FormatError;
    fn try_from(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::None),
            1 => Ok(Self::XChaCha20Poly1305),
            2 => Ok(Self::Aes256Gcm),
            other => Err(FormatError::InvalidCipherSuite(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum KdfId {
    None = 0,
    Argon2id = 1,
}

impl TryFrom<u8> for KdfId {
    type Error = FormatError;
    fn try_from(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::None),
            1 => Ok(Self::Argon2id),
            other => Err(FormatError::InvalidKdfId(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CompressionMethod {
    Store = 0,
    Zstd = 1,
}

impl TryFrom<u8> for CompressionMethod {
    type Error = FormatError;
    fn try_from(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Store),
            1 => Ok(Self::Zstd),
            other => Err(FormatError::InvalidCompressionMethod(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EntryType {
    File = 0,
    Directory = 1,
    Symlink = 2,
}

impl TryFrom<u8> for EntryType {
    type Error = FormatError;
    fn try_from(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::File),
            1 => Ok(Self::Directory),
            2 => Ok(Self::Symlink),
            other => Err(FormatError::InvalidEntryType(other)),
        }
    }
}

/// Fixed 64-byte VYP 3.0 container header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vyp3Header {
    pub magic: [u8; 4],
    pub format_version: u16,
    pub min_reader_version: u16,
    pub flags: u32,
    pub cipher_suite: CipherSuite,
    pub kdf_id: KdfId,
    pub compression_default: CompressionMethod,
    pub reserved_u8: u8,
    pub archive_id: [u8; 16],
    pub index_offset: u64,
    pub index_length: u64,
    pub created_unix_ns: u64,
    pub reserved: [u8; 8],
}

impl Vyp3Header {
    pub fn is_encrypted(&self) -> bool {
        (self.flags & FLAG_ENCRYPTED) != 0
    }

    pub fn is_finalized(&self) -> bool {
        (self.flags & FLAG_FINALIZED) != 0
    }

    pub fn encode(&self) -> [u8; VYP3_HEADER_SIZE] {
        let mut buf = [0u8; VYP3_HEADER_SIZE];
        buf[0..4].copy_from_slice(&self.magic);
        buf[4..6].copy_from_slice(&self.format_version.to_le_bytes());
        buf[6..8].copy_from_slice(&self.min_reader_version.to_le_bytes());
        buf[8..12].copy_from_slice(&self.flags.to_le_bytes());
        buf[12] = self.cipher_suite as u8;
        buf[13] = self.kdf_id as u8;
        buf[14] = self.compression_default as u8;
        buf[15] = self.reserved_u8;
        buf[16..32].copy_from_slice(&self.archive_id);
        buf[32..40].copy_from_slice(&self.index_offset.to_le_bytes());
        buf[40..48].copy_from_slice(&self.index_length.to_le_bytes());
        buf[48..56].copy_from_slice(&self.created_unix_ns.to_le_bytes());
        buf[56..64].copy_from_slice(&self.reserved);
        buf
    }

    pub fn decode(buf: &[u8; VYP3_HEADER_SIZE]) -> Result<Self> {
        let mut magic = [0u8; 4];
        magic.copy_from_slice(&buf[0..4]);
        if magic != VYP3_MAGIC {
            return Err(FormatError::InvalidMagic);
        }
        let format_version = u16::from_le_bytes([buf[4], buf[5]]);
        let min_reader_version = u16::from_le_bytes([buf[6], buf[7]]);
        if min_reader_version > VYP3_FORMAT_VERSION {
            return Err(FormatError::UnsupportedVersion(
                format_version,
                min_reader_version,
            ));
        }
        let flags = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let cipher_suite = CipherSuite::try_from(buf[12])?;
        let kdf_id = KdfId::try_from(buf[13])?;
        let compression_default = CompressionMethod::try_from(buf[14])?;
        let reserved_u8 = buf[15];
        let mut archive_id = [0u8; 16];
        archive_id.copy_from_slice(&buf[16..32]);
        let index_offset = u64::from_le_bytes(buf[32..40].try_into().unwrap());
        let index_length = u64::from_le_bytes(buf[40..48].try_into().unwrap());
        let created_unix_ns = u64::from_le_bytes(buf[48..56].try_into().unwrap());
        let mut reserved = [0u8; 8];
        reserved.copy_from_slice(&buf[56..64]);

        Ok(Self {
            magic,
            format_version,
            min_reader_version,
            flags,
            cipher_suite,
            kdf_id,
            compression_default,
            reserved_u8,
            archive_id,
            index_offset,
            index_length,
            created_unix_ns,
            reserved,
        })
    }

    pub fn read_from<R: Read>(r: &mut R) -> Result<Self> {
        let mut buf = [0u8; VYP3_HEADER_SIZE];
        r.read_exact(&mut buf)?;
        Self::decode(&buf)
    }

    pub fn write_to<W: Write>(&self, w: &mut W) -> Result<()> {
        w.write_all(&self.encode())?;
        Ok(())
    }
}

/// Key slot inside the Key Envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySlot {
    PasswordArgon2id {
        salt: [u8; 16],
        mem_kib: u32,
        iterations: u32,
        parallelism: u32,
        wrap_nonce: [u8; 24],
        wrapped_dek: [u8; 48],
    },
    HybridPqRecipient {
        recipient_key_id: [u8; 8],
        x25519_ephemeral_pk: [u8; 32],
        mlkem1024_ciphertext: Vec<u8>, // 1568 bytes
        wrap_nonce: [u8; 24],
        wrapped_dek: [u8; 48],
    },
}

pub const MLKEM1024_CT_LEN: usize = 1568;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyEnvelope {
    pub slots: Vec<KeySlot>,
}

impl KeyEnvelope {
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.slots.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let count: u16 = self
            .slots
            .len()
            .try_into()
            .map_err(|_| FormatError::LimitExceeded("too many key slots"))?;
        out.extend_from_slice(&count.to_le_bytes());
        for slot in &self.slots {
            match slot {
                KeySlot::PasswordArgon2id {
                    salt,
                    mem_kib,
                    iterations,
                    parallelism,
                    wrap_nonce,
                    wrapped_dek,
                } => {
                    out.push(1);
                    let body_len: u32 = (16 + 4 + 4 + 4 + 24 + 48) as u32;
                    out.extend_from_slice(&body_len.to_le_bytes());
                    out.extend_from_slice(salt);
                    out.extend_from_slice(&mem_kib.to_le_bytes());
                    out.extend_from_slice(&iterations.to_le_bytes());
                    out.extend_from_slice(&parallelism.to_le_bytes());
                    out.extend_from_slice(wrap_nonce);
                    out.extend_from_slice(wrapped_dek);
                }
                KeySlot::HybridPqRecipient {
                    recipient_key_id,
                    x25519_ephemeral_pk,
                    mlkem1024_ciphertext,
                    wrap_nonce,
                    wrapped_dek,
                } => {
                    if mlkem1024_ciphertext.len() != MLKEM1024_CT_LEN {
                        return Err(FormatError::Corrupted("invalid ML-KEM-1024 ciphertext len"));
                    }
                    out.push(2);
                    let body_len: u32 = (8 + 32 + MLKEM1024_CT_LEN + 24 + 48) as u32;
                    out.extend_from_slice(&body_len.to_le_bytes());
                    out.extend_from_slice(recipient_key_id);
                    out.extend_from_slice(x25519_ephemeral_pk);
                    out.extend_from_slice(mlkem1024_ciphertext);
                    out.extend_from_slice(wrap_nonce);
                    out.extend_from_slice(wrapped_dek);
                }
            }
        }
        Ok(out)
    }

    pub fn decode(data: &[u8]) -> Result<Self> {
        if data.is_empty() {
            return Ok(Self::default());
        }
        if data.len() < 2 {
            return Err(FormatError::Corrupted("truncated key envelope"));
        }
        let slot_count = u16::from_le_bytes([data[0], data[1]]) as usize;
        let mut pos = 2usize;
        let mut slots = Vec::with_capacity(slot_count.min(64));

        for _ in 0..slot_count {
            if pos + 5 > data.len() {
                return Err(FormatError::Corrupted("truncated key slot header"));
            }
            let slot_type = data[pos];
            let body_len = u32::from_le_bytes(data[pos + 1..pos + 5].try_into().unwrap()) as usize;
            pos += 5;
            if pos.checked_add(body_len).is_none_or(|end| end > data.len()) {
                return Err(FormatError::Corrupted("truncated key slot body"));
            }
            let body = &data[pos..pos + body_len];
            pos += body_len;

            match slot_type {
                1 => {
                    if body.len() != 100 {
                        return Err(FormatError::Corrupted("invalid password slot length"));
                    }
                    let mut salt = [0u8; 16];
                    salt.copy_from_slice(&body[0..16]);
                    let mem_kib = u32::from_le_bytes(body[16..20].try_into().unwrap());
                    let iterations = u32::from_le_bytes(body[20..24].try_into().unwrap());
                    let parallelism = u32::from_le_bytes(body[24..28].try_into().unwrap());
                    let mut wrap_nonce = [0u8; 24];
                    wrap_nonce.copy_from_slice(&body[28..52]);
                    let mut wrapped_dek = [0u8; 48];
                    wrapped_dek.copy_from_slice(&body[52..100]);
                    slots.push(KeySlot::PasswordArgon2id {
                        salt,
                        mem_kib,
                        iterations,
                        parallelism,
                        wrap_nonce,
                        wrapped_dek,
                    });
                }
                2 => {
                    let expected = 8 + 32 + MLKEM1024_CT_LEN + 24 + 48;
                    if body.len() != expected {
                        return Err(FormatError::Corrupted("invalid hybrid KEM slot length"));
                    }
                    let mut recipient_key_id = [0u8; 8];
                    recipient_key_id.copy_from_slice(&body[0..8]);
                    let mut x25519_ephemeral_pk = [0u8; 32];
                    x25519_ephemeral_pk.copy_from_slice(&body[8..40]);
                    let mlkem1024_ciphertext = body[40..40 + MLKEM1024_CT_LEN].to_vec();
                    let off = 40 + MLKEM1024_CT_LEN;
                    let mut wrap_nonce = [0u8; 24];
                    wrap_nonce.copy_from_slice(&body[off..off + 24]);
                    let mut wrapped_dek = [0u8; 48];
                    wrapped_dek.copy_from_slice(&body[off + 24..off + 72]);
                    slots.push(KeySlot::HybridPqRecipient {
                        recipient_key_id,
                        x25519_ephemeral_pk,
                        mlkem1024_ciphertext,
                        wrap_nonce,
                        wrapped_dek,
                    });
                }
                other => return Err(FormatError::InvalidSlotType(other)),
            }
        }

        if pos != data.len() {
            return Err(FormatError::Corrupted("trailing bytes in key envelope"));
        }

        Ok(Self { slots })
    }
}

/// 10-byte chunk header preceding each chunk's payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkHeader {
    pub plain_len: u32,
    pub stored_len: u32,
    pub compression: CompressionMethod,
    pub flags: u8,
}

pub const CHUNK_HEADER_SIZE: usize = 10;

impl ChunkHeader {
    pub fn encode(&self) -> [u8; CHUNK_HEADER_SIZE] {
        let mut buf = [0u8; CHUNK_HEADER_SIZE];
        buf[0..4].copy_from_slice(&self.plain_len.to_le_bytes());
        buf[4..8].copy_from_slice(&self.stored_len.to_le_bytes());
        buf[8] = self.compression as u8;
        buf[9] = self.flags;
        buf
    }

    pub fn decode(buf: &[u8; CHUNK_HEADER_SIZE]) -> Result<Self> {
        let plain_len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let stored_len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        if plain_len > MAX_CHUNK_SIZE {
            return Err(FormatError::LimitExceeded(
                "chunk plain_len exceeds maximum",
            ));
        }
        if stored_len > MAX_CHUNK_SIZE + 1024 {
            return Err(FormatError::LimitExceeded(
                "chunk stored_len exceeds maximum",
            ));
        }
        let compression = CompressionMethod::try_from(buf[8])?;
        Ok(Self {
            plain_len,
            stored_len,
            compression,
            flags: buf[9],
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlvRecord {
    pub tag: u16,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    pub entry_id: u64,
    pub entry_type: EntryType,
    pub compression: CompressionMethod,
    pub flags: u16,
    pub original_size: u64,
    pub stored_size: u64,
    pub data_offset: u64,
    pub chunk_count: u32,
    pub mtime_unix_ns: i64,
    pub mode: u32,
    pub blake3: [u8; 32],
    pub path: String,
    pub extensions: Vec<TlvRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArchiveIndex {
    pub entries: Vec<IndexEntry>,
    pub extensions: Vec<TlvRecord>,
}

impl ArchiveIndex {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let count = self.entries.len() as u64;
        out.extend_from_slice(&count.to_le_bytes());

        for entry in &self.entries {
            validate_archive_path(&entry.path)?;
            let path_bytes = entry.path.as_bytes();
            let path_len: u16 = path_bytes
                .len()
                .try_into()
                .map_err(|_| FormatError::LimitExceeded("path too long"))?;

            let mut ext_bytes = Vec::new();
            for tlv in &entry.extensions {
                let vlen: u16 = tlv
                    .value
                    .len()
                    .try_into()
                    .map_err(|_| FormatError::LimitExceeded("TLV value too large"))?;
                ext_bytes.extend_from_slice(&tlv.tag.to_le_bytes());
                ext_bytes.extend_from_slice(&vlen.to_le_bytes());
                ext_bytes.extend_from_slice(&tlv.value);
            }
            let ext_len: u16 = ext_bytes
                .len()
                .try_into()
                .map_err(|_| FormatError::LimitExceeded("entry extensions too large"))?;

            out.extend_from_slice(&entry.entry_id.to_le_bytes());
            out.push(entry.entry_type as u8);
            out.push(entry.compression as u8);
            out.extend_from_slice(&entry.flags.to_le_bytes());
            out.extend_from_slice(&entry.original_size.to_le_bytes());
            out.extend_from_slice(&entry.stored_size.to_le_bytes());
            out.extend_from_slice(&entry.data_offset.to_le_bytes());
            out.extend_from_slice(&entry.chunk_count.to_le_bytes());
            out.extend_from_slice(&entry.mtime_unix_ns.to_le_bytes());
            out.extend_from_slice(&entry.mode.to_le_bytes());
            out.extend_from_slice(&entry.blake3);
            out.extend_from_slice(&path_len.to_le_bytes());
            out.extend_from_slice(path_bytes);
            out.extend_from_slice(&ext_len.to_le_bytes());
            out.extend_from_slice(&ext_bytes);
        }

        let mut arch_ext = Vec::new();
        for tlv in &self.extensions {
            let vlen: u16 = tlv
                .value
                .len()
                .try_into()
                .map_err(|_| FormatError::LimitExceeded("archive TLV value too large"))?;
            arch_ext.extend_from_slice(&tlv.tag.to_le_bytes());
            arch_ext.extend_from_slice(&vlen.to_le_bytes());
            arch_ext.extend_from_slice(&tlv.value);
        }
        let arch_ext_len: u16 = arch_ext
            .len()
            .try_into()
            .map_err(|_| FormatError::LimitExceeded("archive extensions too large"))?;
        out.extend_from_slice(&arch_ext_len.to_le_bytes());
        out.extend_from_slice(&arch_ext);
        Ok(out)
    }

    pub fn decode(data: &[u8]) -> Result<Self> {
        if data.len() < 8 {
            return Err(FormatError::Corrupted("truncated index header"));
        }
        let count = u64::from_le_bytes(data[0..8].try_into().unwrap());
        if count > MAX_ENTRY_COUNT {
            return Err(FormatError::LimitExceeded("entry count exceeds maximum"));
        }
        let mut pos = 8usize;
        // Fixed per-entry header is 8+1+1+2+8+8+8+4+8+4+32+2+2 = 88 bytes
        if (count as usize).saturating_mul(88) > data.len().saturating_sub(pos) {
            return Err(FormatError::Corrupted("entry count exceeds index buffer"));
        }

        let mut entries = Vec::with_capacity(count as usize);
        for _ in 0..count {
            if pos + 86 > data.len() {
                return Err(FormatError::Corrupted("truncated index entry"));
            }
            let entry_id = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
            let entry_type = EntryType::try_from(data[pos + 8])?;
            let compression = CompressionMethod::try_from(data[pos + 9])?;
            let flags = u16::from_le_bytes(data[pos + 10..pos + 12].try_into().unwrap());
            let original_size = u64::from_le_bytes(data[pos + 12..pos + 20].try_into().unwrap());
            let stored_size = u64::from_le_bytes(data[pos + 20..pos + 28].try_into().unwrap());
            let data_offset = u64::from_le_bytes(data[pos + 28..pos + 36].try_into().unwrap());
            let chunk_count = u32::from_le_bytes(data[pos + 36..pos + 40].try_into().unwrap());
            let mtime_unix_ns = i64::from_le_bytes(data[pos + 40..pos + 48].try_into().unwrap());
            let mode = u32::from_le_bytes(data[pos + 48..pos + 52].try_into().unwrap());
            let mut blake3 = [0u8; 32];
            blake3.copy_from_slice(&data[pos + 52..pos + 84]);
            let path_len =
                u16::from_le_bytes(data[pos + 84..pos + 86].try_into().unwrap()) as usize;
            pos += 86;

            if path_len == 0 || path_len > MAX_PATH_BYTES {
                return Err(FormatError::LimitExceeded("invalid path length"));
            }
            if pos.checked_add(path_len + 2).is_none_or(|e| e > data.len()) {
                return Err(FormatError::Corrupted("truncated entry path"));
            }
            let path = std::str::from_utf8(&data[pos..pos + path_len])
                .map_err(|_| FormatError::InvalidUtf8)?
                .to_string();
            validate_archive_path(&path)?;
            pos += path_len;

            let ext_len = u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
            pos += 2;
            if pos.checked_add(ext_len).is_none_or(|e| e > data.len()) {
                return Err(FormatError::Corrupted("truncated entry extensions"));
            }
            let extensions = decode_tlvs(&data[pos..pos + ext_len])?;
            pos += ext_len;

            entries.push(IndexEntry {
                entry_id,
                entry_type,
                compression,
                flags,
                original_size,
                stored_size,
                data_offset,
                chunk_count,
                mtime_unix_ns,
                mode,
                blake3,
                path,
                extensions,
            });
        }

        if pos + 2 > data.len() {
            return Err(FormatError::Corrupted("truncated archive extensions len"));
        }
        let arch_ext_len = u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
        pos += 2;
        if pos
            .checked_add(arch_ext_len)
            .is_none_or(|e| e != data.len())
        {
            return Err(FormatError::Corrupted("archive extensions length mismatch"));
        }
        let extensions = decode_tlvs(&data[pos..pos + arch_ext_len])?;

        Ok(Self {
            entries,
            extensions,
        })
    }
}

fn decode_tlvs(mut data: &[u8]) -> Result<Vec<TlvRecord>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        if data.len() < 4 {
            return Err(FormatError::Corrupted("truncated TLV header"));
        }
        let tag = u16::from_le_bytes([data[0], data[1]]);
        let len = u16::from_le_bytes([data[2], data[3]]) as usize;
        data = &data[4..];
        if data.len() < len {
            return Err(FormatError::Corrupted("truncated TLV value"));
        }
        out.push(TlvRecord {
            tag,
            value: data[..len].to_vec(),
        });
        data = &data[len..];
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vyp3Footer {
    pub magic: [u8; 8],
    pub index_offset_copy: u64,
}

impl Vyp3Footer {
    pub fn encode(&self) -> [u8; VYP3_FOOTER_SIZE] {
        let mut buf = [0u8; VYP3_FOOTER_SIZE];
        buf[0..8].copy_from_slice(&self.magic);
        buf[8..16].copy_from_slice(&self.index_offset_copy.to_le_bytes());
        buf
    }

    pub fn decode(buf: &[u8; VYP3_FOOTER_SIZE]) -> Result<Self> {
        let mut magic = [0u8; 8];
        magic.copy_from_slice(&buf[0..8]);
        if magic != VYP3_FOOTER_MAGIC {
            return Err(FormatError::Corrupted("invalid footer magic"));
        }
        let index_offset_copy = u64::from_le_bytes(buf[8..16].try_into().unwrap());
        Ok(Self {
            magic,
            index_offset_copy,
        })
    }
}

/// Validates and normalizes an archive-relative path.
/// Rejects absolute paths, `..`, `.`, backslashes, NUL bytes, Windows drive prefixes, and empty segments.
pub fn validate_archive_path(path: &str) -> Result<()> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return Err(FormatError::UnsafePath(path.to_string()));
    }
    if path.starts_with('/') || path.starts_with('\\') || path.contains('\0') || path.contains('\\')
    {
        return Err(FormatError::UnsafePath(path.to_string()));
    }
    // Reject Windows drive letter prefixes like C:foo
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(FormatError::UnsafePath(path.to_string()));
    }
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(FormatError::UnsafePath(path.to_string()));
        }
    }
    Ok(())
}

/// Normalize a user-supplied relative path into a safe archive path.
pub fn normalize_archive_path(raw: &str) -> Result<String> {
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim_matches('/');
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(FormatError::UnsafePath(raw.to_string()));
        }
        parts.push(seg);
    }
    let joined = parts.join("/");
    validate_archive_path(&joined)?;
    Ok(joined)
}
