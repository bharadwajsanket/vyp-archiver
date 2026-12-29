//! High-level transactional VYP 3.0 archive engine + VYP2 compatibility + QR transport.

pub mod qr;
pub mod transfer;

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;
use vyp_compression::{
    CompressionError, DEFAULT_ZSTD_LEVEL, compress_chunk, decompress_chunk,
    decompress_zstd_stream_bounded, validate_level,
};
use vyp_crypto::{
    CryptoError, HybridPublicKey, HybridSecretKey, SecretKey256, aead_decrypt, aead_encrypt,
    chunk_nonce_24, create_hybrid_recipient_slot, create_password_slot, derive_entry_key,
    derive_index_key, fill_random, unwrap_dek_with_hybrid_key, unwrap_dek_with_password,
};
use vyp_format::vyp2::{Vyp2Entry, read_vyp2_index};
use vyp_format::{
    ArchiveIndex, CHUNK_HEADER_SIZE, ChunkHeader, CipherSuite, CompressionMethod,
    DEFAULT_CHUNK_SIZE, EntryType, FLAG_ENCRYPTED, FLAG_FINALIZED, FLAG_PASSWORD_SLOT,
    FLAG_RECIPIENT_SLOT, FormatError, IndexEntry, KdfId, KeyEnvelope, MAX_INDEX_SIZE,
    MAX_KEY_ENVELOPE_SIZE, VYP3_FOOTER_MAGIC, VYP3_FOOTER_SIZE, VYP3_FORMAT_VERSION,
    VYP3_HEADER_SIZE, VYP3_MAGIC, VYP3_MIN_READER_VERSION, Vyp3Footer, Vyp3Header,
    normalize_archive_path, validate_archive_path,
};

#[derive(Debug, Error)]
pub enum VypError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("format error: {0}")]
    Format(#[from] FormatError),
    #[error("compression error: {0}")]
    Compression(#[from] CompressionError),
    #[error("cryptographic error: {0}")]
    Crypto(#[from] CryptoError),
    #[error("QR transport error: {0}")]
    Qr(#[from] qr::QrError),
    #[error("entry already exists in archive: {0}")]
    DuplicateEntry(String),
    #[error("entry not found in archive: {0}")]
    EntryNotFound(String),
    #[error("destination already exists: {0}")]
    DestinationExists(String),
    #[error("archive integrity verification failed: {0}")]
    IntegrityFailed(String),
    #[error("archive requires credentials (password or recipient key)")]
    CredentialsRequired,
    #[error("operation cancelled")]
    Cancelled,
    #[error("unsafe operation: {0}")]
    UnsafeOperation(String),
}

pub type Result<T> = std::result::Result<T, VypError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverwritePolicy {
    Fail,
    Skip,
    Overwrite,
}

#[derive(Clone)]
pub enum UnlockCredential {
    None,
    Password(String),
    HybridKey(HybridSecretKey),
}

#[derive(Clone)]
pub struct CreateOptions {
    pub cipher_suite: CipherSuite,
    pub password: Option<String>,
    pub recipients: Vec<HybridPublicKey>,
    pub compression_level: i32,
}

impl Default for CreateOptions {
    fn default() -> Self {
        Self {
            cipher_suite: CipherSuite::None,
            password: None,
            recipients: Vec::new(),
            compression_level: DEFAULT_ZSTD_LEVEL,
        }
    }
}

pub const TLV_TAG_ARCHIVE_NOTE: u16 = 0x0001;
pub const MAX_ARCHIVE_NOTE_BYTES: usize = 65_535;

#[derive(Debug, Clone)]
pub struct ArchiveSummary {
    pub format_version: u16,
    pub encrypted: bool,
    pub cipher_suite: CipherSuite,
    pub has_password_slot: bool,
    pub recipient_count: u32,
    pub entry_count: u64,
    pub total_original_bytes: u64,
    pub total_stored_bytes: u64,
    pub space_saved_bytes: u64,
    pub space_saved_percent: f64,
    pub compression_ratio: f64,
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct EntrySummary {
    pub entry_id: u64,
    pub path: String,
    pub entry_type: EntryType,
    pub compression: CompressionMethod,
    pub original_size: u64,
    pub stored_size: u64,
    pub mtime_unix_ns: i64,
    pub mode: u32,
}

#[derive(Debug, Clone)]
pub struct VerifyReport {
    pub ok: bool,
    pub checked_entries: u64,
    pub total_bytes_verified: u64,
    pub message: String,
}

pub type ProgressFn<'a> = &'a dyn Fn(u64, u64, &str);

fn now_unix_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

fn check_cancel(cancel: Option<&AtomicBool>) -> Result<()> {
    if let Some(c) = cancel
        && c.load(Ordering::Relaxed)
    {
        return Err(VypError::Cancelled);
    }
    Ok(())
}

fn make_temp_sibling(target: &Path) -> Result<PathBuf> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("archive.vyp");
    let mut rand_bytes = [0u8; 6];
    fill_random(&mut rand_bytes)?;
    let hex: String = rand_bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(parent.join(format!(".{file_name}.tmp.{hex}")))
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Create a new, empty VYP 3.0 archive atomically.
pub fn create_archive(path: &Path, opts: &CreateOptions) -> Result<()> {
    validate_level(opts.compression_level)?;
    let has_pw = opts.password.as_ref().is_some_and(|p| !p.is_empty());
    let has_rec = !opts.recipients.is_empty();
    let encrypted = has_pw || has_rec;

    let cipher_suite = if encrypted {
        if opts.cipher_suite == CipherSuite::None {
            CipherSuite::XChaCha20Poly1305
        } else {
            opts.cipher_suite
        }
    } else {
        CipherSuite::None
    };

    let mut archive_id = [0u8; 16];
    fill_random(&mut archive_id)?;

    let mut flags = FLAG_FINALIZED;
    let mut envelope = KeyEnvelope::default();
    let mut dek: Option<SecretKey256> = None;

    if encrypted {
        flags |= FLAG_ENCRYPTED;
        let master = SecretKey256::random()?;
        if let Some(pw) = &opts.password
            && !pw.is_empty()
        {
            flags |= FLAG_PASSWORD_SLOT;
            envelope
                .slots
                .push(create_password_slot(&master, pw.as_bytes(), &archive_id)?);
        }
        for rec in &opts.recipients {
            flags |= FLAG_RECIPIENT_SLOT;
            envelope
                .slots
                .push(create_hybrid_recipient_slot(&master, rec, &archive_id)?);
        }
        dek = Some(master);
    }

    let env_bytes = envelope.encode()?;
    let env_len: u32 = env_bytes
        .len()
        .try_into()
        .map_err(|_| FormatError::LimitExceeded("key envelope too large"))?;

    let index_offset = (VYP3_HEADER_SIZE + 4 + env_bytes.len()) as u64;
    let index = ArchiveIndex::default();

    let mut header = Vyp3Header {
        magic: VYP3_MAGIC,
        format_version: VYP3_FORMAT_VERSION,
        min_reader_version: VYP3_MIN_READER_VERSION,
        flags,
        cipher_suite,
        kdf_id: if has_pw { KdfId::Argon2id } else { KdfId::None },
        compression_default: CompressionMethod::Zstd,
        reserved_u8: 0,
        archive_id,
        index_offset,
        index_length: 0,
        created_unix_ns: now_unix_ns(),
        reserved: [0u8; 8],
    };

    let index_plain = index.encode()?;
    header.index_length = if header.is_encrypted() {
        (24 + index_plain.len() + 16) as u64
    } else {
        (index_plain.len() + 32) as u64
    };

    let index_envelope = encode_index_envelope(&header, &index_plain, dek.as_ref())?;
    debug_assert_eq!(index_envelope.len() as u64, header.index_length);

    let tmp_path = make_temp_sibling(path)?;
    let mut guard = TempFileGuard::new(tmp_path.clone());

    {
        let f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let mut w = BufWriter::new(f);
        header.write_to(&mut w)?;
        w.write_all(&env_len.to_le_bytes())?;
        w.write_all(&env_bytes)?;
        w.write_all(&index_envelope)?;
        let footer = Vyp3Footer {
            magic: VYP3_FOOTER_MAGIC,
            index_offset_copy: header.index_offset,
        };
        w.write_all(&footer.encode())?;
        w.flush()?;
        w.get_ref().sync_all()?;
    }

    fs::rename(&tmp_path, path)?;
    guard.disarm();
    Ok(())
}

fn encode_index_envelope(
    header: &Vyp3Header,
    plain: &[u8],
    dek: Option<&SecretKey256>,
) -> Result<Vec<u8>> {
    if header.is_encrypted() {
        let dek = dek.ok_or(VypError::CredentialsRequired)?;
        let idx_key = derive_index_key(dek, &header.archive_id)?;
        let mut nonce = [0u8; 24];
        fill_random(&mut nonce)?;
        let header_bytes = header.encode();
        let ct = aead_encrypt(header.cipher_suite, &idx_key, &nonce, plain, &header_bytes)?;
        let mut out = Vec::with_capacity(24 + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(out)
    } else {
        let hash = blake3::hash(plain);
        let mut out = Vec::with_capacity(plain.len() + 32);
        out.extend_from_slice(plain);
        out.extend_from_slice(hash.as_bytes());
        Ok(out)
    }
}

fn decode_index_envelope(
    header: &Vyp3Header,
    envelope_bytes: &[u8],
    dek: Option<&SecretKey256>,
) -> Result<ArchiveIndex> {
    if header.is_encrypted() {
        if envelope_bytes.len() < 24 + 16 {
            return Err(FormatError::Corrupted("truncated encrypted index").into());
        }
        let dek = dek.ok_or(VypError::CredentialsRequired)?;
        let idx_key = derive_index_key(dek, &header.archive_id)?;
        let mut nonce = [0u8; 24];
        nonce.copy_from_slice(&envelope_bytes[..24]);
        let header_bytes = header.encode();
        let plain = aead_decrypt(
            header.cipher_suite,
            &idx_key,
            &nonce,
            &envelope_bytes[24..],
            &header_bytes,
        )?;
        Ok(ArchiveIndex::decode(&plain)?)
    } else {
        if envelope_bytes.len() < 32 {
            return Err(FormatError::Corrupted("truncated plaintext index").into());
        }
        let split = envelope_bytes.len() - 32;
        let plain = &envelope_bytes[..split];
        let expected_hash = &envelope_bytes[split..];
        let actual = blake3::hash(plain);
        if actual.as_bytes() != expected_hash {
            return Err(VypError::IntegrityFailed(
                "index BLAKE3 checksum mismatch".into(),
            ));
        }
        Ok(ArchiveIndex::decode(plain)?)
    }
}

struct LoadedArchive {
    file: BufReader<File>,
    header: Vyp3Header,
    envelope: KeyEnvelope,
    key_envelope_end: u64,
    dek: Option<SecretKey256>,
    index: ArchiveIndex,
}

fn open_and_parse(path: &Path, cred: &UnlockCredential) -> Result<LoadedArchive> {
    let f = File::open(path)?;
    let file_len = f.metadata()?.len();
    if file_len < (VYP3_HEADER_SIZE + 4 + VYP3_FOOTER_SIZE) as u64 {
        return Err(FormatError::Corrupted("file too small to be a VYP3 archive").into());
    }
    let mut r = BufReader::new(f);
    let header = Vyp3Header::read_from(&mut r)?;
    if !header.is_finalized() {
        return Err(FormatError::Corrupted("archive not finalized").into());
    }

    // Verify footer
    r.seek(SeekFrom::Start(file_len - VYP3_FOOTER_SIZE as u64))?;
    let mut fbuf = [0u8; VYP3_FOOTER_SIZE];
    r.read_exact(&mut fbuf)?;
    let footer = Vyp3Footer::decode(&fbuf)?;
    if footer.index_offset_copy != header.index_offset {
        return Err(FormatError::Corrupted(
            "footer index_offset mismatch (incomplete or truncated write)",
        )
        .into());
    }

    // Read key envelope
    r.seek(SeekFrom::Start(VYP3_HEADER_SIZE as u64))?;
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let env_len = u32::from_le_bytes(len_buf);
    if env_len > MAX_KEY_ENVELOPE_SIZE {
        return Err(FormatError::LimitExceeded("key envelope exceeds maximum").into());
    }
    let key_envelope_end = (VYP3_HEADER_SIZE + 4) as u64 + env_len as u64;
    if key_envelope_end > header.index_offset {
        return Err(FormatError::Corrupted("key envelope overlaps index").into());
    }
    let mut env_bytes = vec![0u8; env_len as usize];
    r.read_exact(&mut env_bytes)?;
    let envelope = KeyEnvelope::decode(&env_bytes)?;

    // Validate index bounds
    if header.index_length > MAX_INDEX_SIZE {
        return Err(FormatError::LimitExceeded("index exceeds maximum").into());
    }
    let index_end = header
        .index_offset
        .checked_add(header.index_length)
        .ok_or(FormatError::Overflow)?;
    if index_end != file_len - VYP3_FOOTER_SIZE as u64 {
        return Err(FormatError::Corrupted("index bounds do not match footer").into());
    }

    // Unlock DEK if encrypted
    let dek = if header.is_encrypted() {
        match cred {
            UnlockCredential::None => return Err(VypError::CredentialsRequired),
            UnlockCredential::Password(pw) => Some(unwrap_dek_with_password(
                &envelope,
                pw.as_bytes(),
                &header.archive_id,
            )?),
            UnlockCredential::HybridKey(sk) => Some(unwrap_dek_with_hybrid_key(
                &envelope,
                sk,
                &header.archive_id,
            )?),
        }
    } else {
        None
    };

    // Read and authenticate index
    r.seek(SeekFrom::Start(header.index_offset))?;
    let mut idx_bytes = vec![0u8; header.index_length as usize];
    r.read_exact(&mut idx_bytes)?;
    let index = decode_index_envelope(&header, &idx_bytes, dek.as_ref())?;

    // Validate every entry's payload bounds
    for entry in &index.entries {
        if entry.entry_type == EntryType::File && entry.chunk_count > 0 {
            if entry.data_offset < key_envelope_end {
                return Err(FormatError::Corrupted("entry data_offset before payload").into());
            }
            let end = entry
                .data_offset
                .checked_add(entry.stored_size)
                .ok_or(FormatError::Overflow)?;
            if end > header.index_offset {
                return Err(FormatError::Corrupted("entry data extends past index_offset").into());
            }
        }
    }

    Ok(LoadedArchive {
        file: r,
        header,
        envelope,
        key_envelope_end,
        dek,
        index,
    })
}

/// Inspect archive header and (if unlocked or unencrypted) entry summary.
pub fn inspect_archive(
    path: &Path,
    cred: &UnlockCredential,
) -> Result<(ArchiveSummary, Vec<EntrySummary>)> {
    let loaded = open_and_parse(path, cred)?;
    let mut total_original = 0u64;
    let mut total_stored = 0u64;
    let mut entries = Vec::with_capacity(loaded.index.entries.len());

    for e in &loaded.index.entries {
        total_original = total_original.saturating_add(e.original_size);
        total_stored = total_stored.saturating_add(e.stored_size);
        entries.push(EntrySummary {
            entry_id: e.entry_id,
            path: e.path.clone(),
            entry_type: e.entry_type,
            compression: e.compression,
            original_size: e.original_size,
            stored_size: e.stored_size,
            mtime_unix_ns: e.mtime_unix_ns,
            mode: e.mode,
        });
    }

    let recipient_count = loaded
        .envelope
        .slots
        .iter()
        .filter(|s| matches!(s, vyp_format::KeySlot::HybridPqRecipient { .. }))
        .count() as u32;

    let note = loaded
        .index
        .extensions
        .iter()
        .find(|t| t.tag == TLV_TAG_ARCHIVE_NOTE)
        .and_then(|t| std::str::from_utf8(&t.value).ok())
        .map(|s| s.to_string());

    let space_saved_bytes = total_original.saturating_sub(total_stored);
    let space_saved_percent = if total_original > 0 && total_stored < total_original {
        (space_saved_bytes as f64 / total_original as f64) * 100.0
    } else {
        0.0
    };
    let compression_ratio = if total_stored > 0 {
        total_original as f64 / total_stored as f64
    } else {
        1.0
    };

    let summary = ArchiveSummary {
        format_version: loaded.header.format_version,
        encrypted: loaded.header.is_encrypted(),
        cipher_suite: loaded.header.cipher_suite,
        has_password_slot: (loaded.header.flags & FLAG_PASSWORD_SLOT) != 0,
        recipient_count,
        entry_count: loaded.index.entries.len() as u64,
        total_original_bytes: total_original,
        total_stored_bytes: total_stored,
        space_saved_bytes,
        space_saved_percent,
        compression_ratio,
        note,
    };

    Ok((summary, entries))
}

/// Set or clear the optional UTF-8 archive note stored in `ArchiveIndex.extensions` (TLV tag 0x0001).
/// Preserves all unrelated TLV extensions and encrypts the note inside the Index Envelope when encrypted.
pub fn set_archive_note(
    archive_path: &Path,
    cred: &UnlockCredential,
    note: Option<&str>,
) -> Result<()> {
    let mut loaded = open_and_parse(archive_path, cred)?;
    loaded
        .index
        .extensions
        .retain(|t| t.tag != TLV_TAG_ARCHIVE_NOTE);
    if let Some(text) = note.filter(|s| !s.is_empty()) {
        let bytes = text.as_bytes();
        if bytes.len() > MAX_ARCHIVE_NOTE_BYTES {
            return Err(FormatError::LimitExceeded("archive note exceeds 65535 bytes").into());
        }
        loaded.index.extensions.push(vyp_format::TlvRecord {
            tag: TLV_TAG_ARCHIVE_NOTE,
            value: bytes.to_vec(),
        });
    }

    let tmp_path = make_temp_sibling(archive_path)?;
    let mut guard = TempFileGuard::new(tmp_path.clone());
    let mut new_header = loaded.header.clone();

    {
        let out_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let mut w = BufWriter::new(out_file);
        loaded.file.seek(SeekFrom::Start(0))?;
        copy_exact(&mut loaded.file, &mut w, loaded.header.index_offset, None)?;

        let idx_plain = loaded.index.encode()?;
        new_header.index_length = if new_header.is_encrypted() {
            (24 + idx_plain.len() + 16) as u64
        } else {
            (idx_plain.len() + 32) as u64
        };
        let idx_env = encode_index_envelope(&new_header, &idx_plain, loaded.dek.as_ref())?;
        w.write_all(&idx_env)?;
        let footer = Vyp3Footer {
            magic: VYP3_FOOTER_MAGIC,
            index_offset_copy: new_header.index_offset,
        };
        w.write_all(&footer.encode())?;
        w.seek(SeekFrom::Start(0))?;
        new_header.write_to(&mut w)?;
        w.flush()?;
        w.get_ref().sync_all()?;
    }

    fs::rename(&tmp_path, archive_path)?;
    guard.disarm();
    Ok(())
}

/// Input specification for adding files/directories/bytes to an archive.
pub enum AddSource {
    FilePath {
        disk_path: PathBuf,
        archive_path: String,
    },
    Directory {
        archive_path: String,
    },
    Bytes {
        archive_path: String,
        data: Vec<u8>,
    },
}

/// Collect files and subdirectories recursively from `disk_path`, preserving relative paths.
pub fn collect_directory_sources(disk_path: &Path, archive_prefix: &str) -> Result<Vec<AddSource>> {
    let mut out = Vec::new();
    let prefix = normalize_archive_path(archive_prefix)?;
    collect_recursive(disk_path, &prefix, &mut out)?;
    Ok(out)
}

fn collect_recursive(disk_dir: &Path, archive_dir: &str, out: &mut Vec<AddSource>) -> Result<()> {
    out.push(AddSource::Directory {
        archive_path: archive_dir.to_string(),
    });
    let mut entries: Vec<_> = fs::read_dir(disk_dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_symlink() {
            // Security policy: skip symlinks when recursively archiving directories
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let child_archive = format!("{archive_dir}/{name}");
        if meta.is_dir() {
            collect_recursive(&entry.path(), &child_archive, out)?;
        } else if meta.is_file() {
            out.push(AddSource::FilePath {
                disk_path: entry.path(),
                archive_path: child_archive,
            });
        }
    }
    Ok(())
}

/// Add one or more sources to an existing VYP 3.0 archive transactionally.
pub fn add_sources(
    archive_path: &Path,
    cred: &UnlockCredential,
    sources: &[AddSource],
    compression_level: i32,
    cancel: Option<&AtomicBool>,
    progress: Option<ProgressFn<'_>>,
) -> Result<()> {
    validate_level(compression_level)?;
    let mut loaded = open_and_parse(archive_path, cred)?;

    let mut existing_paths: HashSet<String> = loaded
        .index
        .entries
        .iter()
        .map(|e| e.path.clone())
        .collect();
    let mut next_entry_id = loaded
        .index
        .entries
        .iter()
        .map(|e| e.entry_id)
        .max()
        .unwrap_or(0)
        + 1;

    // Validate all new paths before writing anything
    for src in sources {
        let ap = match src {
            AddSource::FilePath { archive_path, .. } => archive_path,
            AddSource::Directory { archive_path } => archive_path,
            AddSource::Bytes { archive_path, .. } => archive_path,
        };
        let norm = normalize_archive_path(ap)?;
        if existing_paths.contains(&norm) {
            return Err(VypError::DuplicateEntry(norm));
        }
        existing_paths.insert(norm);
    }

    let tmp_path = make_temp_sibling(archive_path)?;
    let mut guard = TempFileGuard::new(tmp_path.clone());

    let mut new_header = loaded.header.clone();
    new_header.flags |= FLAG_FINALIZED;

    {
        let out_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let mut w = BufWriter::new(out_file);

        // Copy header + key envelope + existing payload verbatim
        loaded.file.seek(SeekFrom::Start(0))?;
        copy_exact(&mut loaded.file, &mut w, loaded.header.index_offset, cancel)?;

        let total_items = sources.len() as u64;
        for (idx, src) in sources.iter().enumerate() {
            check_cancel(cancel)?;
            match src {
                AddSource::Directory { archive_path } => {
                    let norm = normalize_archive_path(archive_path)?;
                    if let Some(cb) = progress {
                        cb(idx as u64 + 1, total_items, &norm);
                    }
                    loaded.index.entries.push(IndexEntry {
                        entry_id: next_entry_id,
                        entry_type: EntryType::Directory,
                        compression: CompressionMethod::Store,
                        flags: 0,
                        original_size: 0,
                        stored_size: 0,
                        data_offset: 0,
                        chunk_count: 0,
                        mtime_unix_ns: now_unix_ns() as i64,
                        mode: 0o755,
                        blake3: [0u8; 32],
                        path: norm,
                        extensions: Vec::new(),
                    });
                    next_entry_id += 1;
                }
                AddSource::FilePath {
                    disk_path,
                    archive_path,
                } => {
                    let norm = normalize_archive_path(archive_path)?;
                    if let Some(cb) = progress {
                        cb(idx as u64 + 1, total_items, &norm);
                    }
                    let meta = fs::metadata(disk_path)?;
                    let mtime = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos() as i64)
                        .unwrap_or(0);
                    let f = File::open(disk_path)?;
                    let mut reader = BufReader::new(f);
                    let entry = write_streamed_entry(
                        &mut reader,
                        &mut w,
                        next_entry_id,
                        &norm,
                        mtime,
                        0o644,
                        &new_header,
                        loaded.dek.as_ref(),
                        compression_level,
                        cancel,
                    )?;
                    loaded.index.entries.push(entry);
                    next_entry_id += 1;
                }
                AddSource::Bytes { archive_path, data } => {
                    let norm = normalize_archive_path(archive_path)?;
                    if let Some(cb) = progress {
                        cb(idx as u64 + 1, total_items, &norm);
                    }
                    let mut cursor = std::io::Cursor::new(data.as_slice());
                    let entry = write_streamed_entry(
                        &mut cursor,
                        &mut w,
                        next_entry_id,
                        &norm,
                        now_unix_ns() as i64,
                        0o644,
                        &new_header,
                        loaded.dek.as_ref(),
                        compression_level,
                        cancel,
                    )?;
                    loaded.index.entries.push(entry);
                    next_entry_id += 1;
                }
            }
        }

        let new_index_offset = w.stream_position()?;
        new_header.index_offset = new_index_offset;
        let idx_plain = loaded.index.encode()?;
        new_header.index_length = if new_header.is_encrypted() {
            (24 + idx_plain.len() + 16) as u64
        } else {
            (idx_plain.len() + 32) as u64
        };
        let idx_env = encode_index_envelope(&new_header, &idx_plain, loaded.dek.as_ref())?;
        debug_assert_eq!(idx_env.len() as u64, new_header.index_length);

        w.write_all(&idx_env)?;
        let footer = Vyp3Footer {
            magic: VYP3_FOOTER_MAGIC,
            index_offset_copy: new_header.index_offset,
        };
        w.write_all(&footer.encode())?;

        // Rewrite updated header at byte 0
        w.seek(SeekFrom::Start(0))?;
        new_header.write_to(&mut w)?;
        w.flush()?;
        w.get_ref().sync_all()?;
    }

    fs::rename(&tmp_path, archive_path)?;
    guard.disarm();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_streamed_entry<R: Read, W: Write + Seek>(
    reader: &mut R,
    writer: &mut W,
    entry_id: u64,
    archive_path: &str,
    mtime_unix_ns: i64,
    mode: u32,
    header: &Vyp3Header,
    dek: Option<&SecretKey256>,
    compression_level: i32,
    cancel: Option<&AtomicBool>,
) -> Result<IndexEntry> {
    let data_offset = writer.stream_position()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; DEFAULT_CHUNK_SIZE];
    let mut original_size = 0u64;
    let mut stored_size = 0u64;
    let mut chunk_count = 0u32;
    let mut used_zstd = false;

    let entry_key = if header.is_encrypted() {
        let dek = dek.ok_or(VypError::CredentialsRequired)?;
        Some(derive_entry_key(dek, &header.archive_id, entry_id)?)
    } else {
        None
    };

    loop {
        check_cancel(cancel)?;
        let n = read_full_chunk(reader, &mut buf)?;
        if n == 0 {
            break;
        }
        let plain_slice = &buf[..n];
        hasher.update(plain_slice);
        original_size = original_size
            .checked_add(n as u64)
            .ok_or(FormatError::Overflow)?;

        let (compressed, method) = compress_chunk(plain_slice, compression_level)?;
        if method == CompressionMethod::Zstd {
            used_zstd = true;
        }

        let payload = if let Some(ref ekey) = entry_key {
            let nonce = chunk_nonce_24(entry_id, chunk_count as u64);
            let aad = chunk_aad(
                &header.archive_id,
                entry_id,
                chunk_count as u64,
                n as u32,
                method,
            );
            aead_encrypt(header.cipher_suite, ekey, &nonce, &compressed, &aad)?
        } else {
            compressed
        };

        let ch = ChunkHeader {
            plain_len: n as u32,
            stored_len: payload.len() as u32,
            compression: method,
            flags: 0,
        };
        writer.write_all(&ch.encode())?;
        writer.write_all(&payload)?;

        stored_size = stored_size
            .checked_add((CHUNK_HEADER_SIZE + payload.len()) as u64)
            .ok_or(FormatError::Overflow)?;
        chunk_count = chunk_count.checked_add(1).ok_or(FormatError::Overflow)?;
    }

    let digest = hasher.finalize();
    Ok(IndexEntry {
        entry_id,
        entry_type: EntryType::File,
        compression: if used_zstd {
            CompressionMethod::Zstd
        } else {
            CompressionMethod::Store
        },
        flags: 0,
        original_size,
        stored_size,
        data_offset,
        chunk_count,
        mtime_unix_ns,
        mode,
        blake3: *digest.as_bytes(),
        path: archive_path.to_string(),
        extensions: Vec::new(),
    })
}

fn read_full_chunk<R: Read>(r: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = r.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

fn chunk_aad(
    archive_id: &[u8; 16],
    entry_id: u64,
    chunk_index: u64,
    plain_len: u32,
    method: CompressionMethod,
) -> [u8; 37] {
    let mut aad = [0u8; 37];
    aad[0..16].copy_from_slice(archive_id);
    aad[16..24].copy_from_slice(&entry_id.to_le_bytes());
    aad[24..32].copy_from_slice(&chunk_index.to_le_bytes());
    aad[32..36].copy_from_slice(&plain_len.to_le_bytes());
    aad[36] = method as u8;
    aad
}

fn copy_exact<R: Read, W: Write>(
    r: &mut R,
    w: &mut W,
    mut remaining: u64,
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        check_cancel(cancel)?;
        let to_read = remaining.min(buf.len() as u64) as usize;
        r.read_exact(&mut buf[..to_read])?;
        w.write_all(&buf[..to_read])?;
        remaining -= to_read as u64;
    }
    Ok(())
}

/// Delete entries by archive path and compact the archive transactionally.
pub fn delete_entries(
    archive_path: &Path,
    cred: &UnlockCredential,
    paths_to_delete: &[String],
    cancel: Option<&AtomicBool>,
) -> Result<usize> {
    let loaded = open_and_parse(archive_path, cred)?;
    let targets: HashSet<String> = paths_to_delete
        .iter()
        .map(|p| normalize_archive_path(p))
        .collect::<std::result::Result<_, _>>()?;

    let mut kept = Vec::new();
    let mut removed = 0usize;
    for entry in loaded.index.entries {
        if targets.contains(&entry.path) {
            removed += 1;
        } else {
            kept.push(entry);
        }
    }
    if removed == 0 {
        return Err(VypError::EntryNotFound(
            paths_to_delete.first().cloned().unwrap_or_default(),
        ));
    }

    let tmp_path = make_temp_sibling(archive_path)?;
    let mut guard = TempFileGuard::new(tmp_path.clone());
    let mut new_header = loaded.header.clone();
    let mut reader = loaded.file;

    {
        let out_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let mut w = BufWriter::new(out_file);

        // Copy header + key envelope
        reader.seek(SeekFrom::Start(0))?;
        copy_exact(&mut reader, &mut w, loaded.key_envelope_end, cancel)?;

        let mut new_entries = Vec::with_capacity(kept.len());
        for mut entry in kept {
            check_cancel(cancel)?;
            if entry.entry_type == EntryType::File && entry.chunk_count > 0 {
                let new_offset = w.stream_position()?;
                reader.seek(SeekFrom::Start(entry.data_offset))?;
                copy_exact(&mut reader, &mut w, entry.stored_size, cancel)?;
                entry.data_offset = new_offset;
            }
            new_entries.push(entry);
        }

        let new_index = ArchiveIndex {
            entries: new_entries,
            extensions: loaded.index.extensions,
        };
        new_header.index_offset = w.stream_position()?;
        let idx_plain = new_index.encode()?;
        new_header.index_length = if new_header.is_encrypted() {
            (24 + idx_plain.len() + 16) as u64
        } else {
            (idx_plain.len() + 32) as u64
        };
        let idx_env = encode_index_envelope(&new_header, &idx_plain, loaded.dek.as_ref())?;
        debug_assert_eq!(idx_env.len() as u64, new_header.index_length);
        w.write_all(&idx_env)?;
        let footer = Vyp3Footer {
            magic: VYP3_FOOTER_MAGIC,
            index_offset_copy: new_header.index_offset,
        };
        w.write_all(&footer.encode())?;
        w.seek(SeekFrom::Start(0))?;
        new_header.write_to(&mut w)?;
        w.flush()?;
        w.get_ref().sync_all()?;
    }

    fs::rename(&tmp_path, archive_path)?;
    guard.disarm();
    Ok(removed)
}

/// Safely resolve `archive_path` under `dest_dir`, preventing path traversal.
fn safe_resolve_dest(dest_dir: &Path, archive_path: &str) -> Result<PathBuf> {
    validate_archive_path(archive_path)?;
    let mut out = dest_dir.to_path_buf();
    for part in archive_path.split('/') {
        let mut comps = Path::new(part).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(os)), None) => out.push(os),
            _ => return Err(FormatError::UnsafePath(archive_path.to_string()).into()),
        }
    }
    Ok(out)
}

fn extract_entry_to_writer<W: Write>(
    reader: &mut BufReader<File>,
    header: &Vyp3Header,
    dek: Option<&SecretKey256>,
    entry: &IndexEntry,
    writer: &mut W,
    cancel: Option<&AtomicBool>,
) -> Result<u64> {
    if entry.entry_type != EntryType::File {
        return Ok(0);
    }
    let entry_key = if header.is_encrypted() {
        let dek = dek.ok_or(VypError::CredentialsRequired)?;
        Some(derive_entry_key(dek, &header.archive_id, entry.entry_id)?)
    } else {
        None
    };

    reader.seek(SeekFrom::Start(entry.data_offset))?;
    let mut hasher = blake3::Hasher::new();
    let mut total_written = 0u64;
    let mut total_read = 0u64;

    for chunk_idx in 0..entry.chunk_count {
        check_cancel(cancel)?;
        let mut ch_buf = [0u8; CHUNK_HEADER_SIZE];
        reader.read_exact(&mut ch_buf)?;
        let ch = ChunkHeader::decode(&ch_buf)?;
        let mut payload = vec![0u8; ch.stored_len as usize];
        reader.read_exact(&mut payload)?;
        total_read = total_read
            .checked_add((CHUNK_HEADER_SIZE + payload.len()) as u64)
            .ok_or(FormatError::Overflow)?;
        if total_read > entry.stored_size {
            return Err(FormatError::Corrupted("chunk data exceeds entry stored_size").into());
        }

        let compressed = if let Some(ref ekey) = entry_key {
            let nonce = chunk_nonce_24(entry.entry_id, chunk_idx as u64);
            let aad = chunk_aad(
                &header.archive_id,
                entry.entry_id,
                chunk_idx as u64,
                ch.plain_len,
                ch.compression,
            );
            aead_decrypt(header.cipher_suite, ekey, &nonce, &payload, &aad)?
        } else {
            payload
        };

        let plain = decompress_chunk(&compressed, ch.plain_len as usize, ch.compression)?;
        hasher.update(&plain);
        total_written = total_written
            .checked_add(plain.len() as u64)
            .ok_or(FormatError::Overflow)?;
        if total_written > entry.original_size {
            return Err(CompressionError::SizeMismatch {
                expected: entry.original_size,
                actual: total_written,
            }
            .into());
        }
        writer.write_all(&plain)?;
    }

    if total_written != entry.original_size || total_read != entry.stored_size {
        return Err(VypError::IntegrityFailed(format!(
            "size mismatch for '{}'",
            entry.path
        )));
    }
    let digest = hasher.finalize();
    if digest.as_bytes() != &entry.blake3 {
        return Err(VypError::IntegrityFailed(format!(
            "BLAKE3 mismatch for '{}'",
            entry.path
        )));
    }
    Ok(total_written)
}

/// Extract selected entries (or all if `selected_paths` is `None`) into `dest_dir`.
pub fn extract_entries(
    archive_path: &Path,
    cred: &UnlockCredential,
    dest_dir: &Path,
    selected_paths: Option<&[String]>,
    overwrite: OverwritePolicy,
    cancel: Option<&AtomicBool>,
    progress: Option<ProgressFn<'_>>,
) -> Result<Vec<PathBuf>> {
    let mut loaded = open_and_parse(archive_path, cred)?;
    fs::create_dir_all(dest_dir)?;

    let filter: Option<HashSet<String>> = selected_paths
        .map(|list| {
            list.iter()
                .map(|p| normalize_archive_path(p))
                .collect::<std::result::Result<HashSet<_>, _>>()
        })
        .transpose()?;

    let mut targets: Vec<IndexEntry> = Vec::new();
    for e in loaded.index.entries {
        if let Some(ref f) = filter {
            if f.contains(&e.path) {
                targets.push(e);
            }
        } else {
            targets.push(e);
        }
    }

    if let Some(ref f) = filter
        && targets.is_empty()
        && !f.is_empty()
    {
        return Err(VypError::EntryNotFound(
            f.iter().next().cloned().unwrap_or_default(),
        ));
    }

    let mut extracted_paths = Vec::new();
    let total = targets.len() as u64;

    for (idx, entry) in targets.iter().enumerate() {
        check_cancel(cancel)?;
        if let Some(cb) = progress {
            cb(idx as u64 + 1, total, &entry.path);
        }
        let target_path = safe_resolve_dest(dest_dir, &entry.path)?;

        match entry.entry_type {
            EntryType::Directory => {
                fs::create_dir_all(&target_path)?;
                extracted_paths.push(target_path);
            }
            EntryType::Symlink => {
                // Security policy: never create symlinks automatically during extraction
                continue;
            }
            EntryType::File => {
                if let Some(parent) = target_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                if target_path.exists() {
                    match overwrite {
                        OverwritePolicy::Fail => {
                            return Err(VypError::DestinationExists(
                                target_path.display().to_string(),
                            ));
                        }
                        OverwritePolicy::Skip => continue,
                        OverwritePolicy::Overwrite => {}
                    }
                }

                // Write to sibling temp file and only rename after full AEAD + BLAKE3 verification
                let tmp = make_temp_sibling(&target_path)?;
                let mut guard = TempFileGuard::new(tmp.clone());
                {
                    let f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
                    let mut bw = BufWriter::new(f);
                    extract_entry_to_writer(
                        &mut loaded.file,
                        &loaded.header,
                        loaded.dek.as_ref(),
                        entry,
                        &mut bw,
                        cancel,
                    )?;
                    bw.flush()?;
                }
                fs::rename(&tmp, &target_path)?;
                guard.disarm();
                extracted_paths.push(target_path);
            }
        }
    }

    Ok(extracted_paths)
}

/// Extract a single file's bytes in memory (for quick preview).
pub fn read_entry_bytes(
    archive_path: &Path,
    cred: &UnlockCredential,
    entry_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    let mut loaded = open_and_parse(archive_path, cred)?;
    let norm = normalize_archive_path(entry_path)?;
    let entry = loaded
        .index
        .entries
        .into_iter()
        .find(|e| e.path == norm)
        .ok_or(VypError::EntryNotFound(norm))?;
    if entry.original_size > max_bytes as u64 {
        return Err(FormatError::LimitExceeded("preview exceeds max_bytes").into());
    }
    let mut out = Vec::with_capacity(entry.original_size as usize);
    extract_entry_to_writer(
        &mut loaded.file,
        &loaded.header,
        loaded.dek.as_ref(),
        &entry,
        &mut out,
        None,
    )?;
    Ok(out)
}

/// Verify structural, cryptographic (AEAD), decompression, and BLAKE3 integrity of every entry.
pub fn verify_archive(
    archive_path: &Path,
    cred: &UnlockCredential,
    cancel: Option<&AtomicBool>,
    progress: Option<ProgressFn<'_>>,
) -> Result<VerifyReport> {
    let mut loaded = open_and_parse(archive_path, cred)?;
    let total = loaded.index.entries.len() as u64;
    let mut total_bytes = 0u64;

    for (idx, entry) in loaded.index.entries.iter().enumerate() {
        check_cancel(cancel)?;
        if let Some(cb) = progress {
            cb(idx as u64 + 1, total, &entry.path);
        }
        let mut sink = std::io::sink();
        let written = extract_entry_to_writer(
            &mut loaded.file,
            &loaded.header,
            loaded.dek.as_ref(),
            entry,
            &mut sink,
            cancel,
        )?;
        total_bytes = total_bytes.saturating_add(written);
    }

    Ok(VerifyReport {
        ok: true,
        checked_entries: total,
        total_bytes_verified: total_bytes,
        message: format!("Verified {total} entries ({total_bytes} bytes) OK"),
    })
}

/// Inspect a legacy VYP2 archive without modifying it.
pub fn list_vyp2_archive(path: &Path) -> Result<Vec<Vyp2Entry>> {
    let f = File::open(path)?;
    let mut r = BufReader::new(f);
    let (_hdr, entries) = read_vyp2_index(&mut r)?;
    Ok(entries)
}

/// Import a legacy VYP2 archive into a new VYP 3.0 archive (never modifies the original VYP2 file).
pub fn import_vyp2_archive(
    vyp2_path: &Path,
    vyp3_dest_path: &Path,
    opts: &CreateOptions,
    cancel: Option<&AtomicBool>,
) -> Result<u64> {
    let f = File::open(vyp2_path)?;
    let mut r = BufReader::new(f);
    let (_hdr, entries) = read_vyp2_index(&mut r)?;

    create_archive(vyp3_dest_path, opts)?;
    let cred = match &opts.password {
        Some(pw) if !pw.is_empty() => UnlockCredential::Password(pw.clone()),
        _ => UnlockCredential::None,
    };

    // Stream each VYP2 entry to a temporary buffer/file and add to VYP3
    let mut sources = Vec::with_capacity(entries.len());
    for e in &entries {
        check_cancel(cancel)?;
        r.seek(SeekFrom::Start(e.offset))?;
        let mut compressed = vec![0u8; e.compressed_size as usize];
        r.read_exact(&mut compressed)?;
        let mut plain = Vec::with_capacity(e.original_size as usize);
        decompress_zstd_stream_bounded(
            std::io::Cursor::new(&compressed),
            &mut plain,
            e.original_size,
            cancel,
        )?;
        sources.push(AddSource::Bytes {
            archive_path: e.path.clone(),
            data: plain,
        });
    }

    if !sources.is_empty() {
        add_sources(
            vyp3_dest_path,
            &cred,
            &sources,
            opts.compression_level,
            cancel,
            None,
        )?;
    }
    Ok(entries.len() as u64)
}

/// Recompress all file entries in an existing VYP 3.0 archive at `compression_level`
/// (e.g. level 19 for Ultra compression) transactionally.
pub fn recompress_archive(
    archive_path: &Path,
    cred: &UnlockCredential,
    compression_level: i32,
    cancel: Option<&AtomicBool>,
    progress: Option<ProgressFn<'_>>,
) -> Result<()> {
    validate_level(compression_level)?;
    let mut loaded = open_and_parse(archive_path, cred)?;

    let tmp_path = make_temp_sibling(archive_path)?;
    let mut guard = TempFileGuard::new(tmp_path.clone());
    let mut new_header = loaded.header.clone();

    {
        let out_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let mut w = BufWriter::new(out_file);

        // Copy header + key envelope
        loaded.file.seek(SeekFrom::Start(0))?;
        copy_exact(&mut loaded.file, &mut w, loaded.key_envelope_end, cancel)?;

        let total = loaded.index.entries.len() as u64;
        let mut new_entries = Vec::with_capacity(loaded.index.entries.len());

        for (idx, entry) in loaded.index.entries.iter().enumerate() {
            check_cancel(cancel)?;
            if let Some(cb) = progress {
                cb(idx as u64 + 1, total, &entry.path);
            }
            if entry.entry_type != EntryType::File || entry.chunk_count == 0 {
                new_entries.push(entry.clone());
                continue;
            }
            // Stream entry through a temporary file so memory stays O(1 MiB) even for multi-GB files
            let entry_tmp = make_temp_sibling(archive_path)?;
            let mut entry_guard = TempFileGuard::new(entry_tmp.clone());
            {
                let ef = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&entry_tmp)?;
                let mut ebw = BufWriter::new(ef);
                extract_entry_to_writer(
                    &mut loaded.file,
                    &loaded.header,
                    loaded.dek.as_ref(),
                    entry,
                    &mut ebw,
                    cancel,
                )?;
                ebw.flush()?;
            }
            let ef_read = File::open(&entry_tmp)?;
            let mut ebr = BufReader::new(ef_read);
            let updated = write_streamed_entry(
                &mut ebr,
                &mut w,
                entry.entry_id,
                &entry.path,
                entry.mtime_unix_ns,
                entry.mode,
                &new_header,
                loaded.dek.as_ref(),
                compression_level,
                cancel,
            )?;
            drop(ebr);
            let _ = fs::remove_file(&entry_tmp);
            entry_guard.disarm();
            new_entries.push(updated);
        }

        let new_index = ArchiveIndex {
            entries: new_entries,
            extensions: loaded.index.extensions,
        };
        new_header.index_offset = w.stream_position()?;
        let idx_plain = new_index.encode()?;
        new_header.index_length = if new_header.is_encrypted() {
            (24 + idx_plain.len() + 16) as u64
        } else {
            (idx_plain.len() + 32) as u64
        };
        let idx_env = encode_index_envelope(&new_header, &idx_plain, loaded.dek.as_ref())?;
        w.write_all(&idx_env)?;
        let footer = Vyp3Footer {
            magic: VYP3_FOOTER_MAGIC,
            index_offset_copy: new_header.index_offset,
        };
        w.write_all(&footer.encode())?;
        w.seek(SeekFrom::Start(0))?;
        new_header.write_to(&mut w)?;
        w.flush()?;
        w.get_ref().sync_all()?;
    }

    fs::rename(&tmp_path, archive_path)?;
    guard.disarm();
    Ok(())
}

/// Add, change, or remove encryption on an existing VYP 3.0 archive transactionally.
/// Streams every entry through a temporary file so memory stays O(1 MiB).
pub fn rekey_archive(
    archive_path: &Path,
    current_cred: &UnlockCredential,
    new_opts: &CreateOptions,
    cancel: Option<&AtomicBool>,
    progress: Option<ProgressFn<'_>>,
) -> Result<()> {
    validate_level(new_opts.compression_level)?;
    let mut loaded = open_and_parse(archive_path, current_cred)?;

    let has_pw = new_opts.password.as_ref().is_some_and(|p| !p.is_empty());
    let has_rec = !new_opts.recipients.is_empty();
    let encrypted = has_pw || has_rec;

    let cipher_suite = if encrypted {
        if new_opts.cipher_suite == CipherSuite::None {
            CipherSuite::XChaCha20Poly1305
        } else {
            new_opts.cipher_suite
        }
    } else {
        CipherSuite::None
    };

    let mut new_archive_id = [0u8; 16];
    fill_random(&mut new_archive_id)?;

    let mut flags = FLAG_FINALIZED;
    let mut envelope = KeyEnvelope::default();
    let mut new_dek: Option<SecretKey256> = None;

    if encrypted {
        flags |= FLAG_ENCRYPTED;
        let master = SecretKey256::random()?;
        if let Some(pw) = &new_opts.password
            && !pw.is_empty()
        {
            flags |= FLAG_PASSWORD_SLOT;
            envelope.slots.push(create_password_slot(
                &master,
                pw.as_bytes(),
                &new_archive_id,
            )?);
        }
        for rec in &new_opts.recipients {
            flags |= FLAG_RECIPIENT_SLOT;
            envelope
                .slots
                .push(create_hybrid_recipient_slot(&master, rec, &new_archive_id)?);
        }
        new_dek = Some(master);
    }

    let env_bytes = envelope.encode()?;
    let env_len: u32 = env_bytes
        .len()
        .try_into()
        .map_err(|_| FormatError::LimitExceeded("key envelope too large"))?;

    let mut new_header = Vyp3Header {
        magic: VYP3_MAGIC,
        format_version: VYP3_FORMAT_VERSION,
        min_reader_version: VYP3_MIN_READER_VERSION,
        flags,
        cipher_suite,
        kdf_id: if has_pw { KdfId::Argon2id } else { KdfId::None },
        compression_default: CompressionMethod::Zstd,
        reserved_u8: 0,
        archive_id: new_archive_id,
        index_offset: 0,
        index_length: 0,
        created_unix_ns: loaded.header.created_unix_ns,
        reserved: [0u8; 8],
    };

    let tmp_path = make_temp_sibling(archive_path)?;
    let mut guard = TempFileGuard::new(tmp_path.clone());

    {
        let out_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let mut w = BufWriter::new(out_file);

        new_header.write_to(&mut w)?;
        w.write_all(&env_len.to_le_bytes())?;
        w.write_all(&env_bytes)?;

        let total = loaded.index.entries.len() as u64;
        let mut new_entries = Vec::with_capacity(loaded.index.entries.len());

        for (idx, entry) in loaded.index.entries.iter().enumerate() {
            check_cancel(cancel)?;
            if let Some(cb) = progress {
                cb(idx as u64 + 1, total, &entry.path);
            }
            if entry.entry_type != EntryType::File || entry.chunk_count == 0 {
                new_entries.push(entry.clone());
                continue;
            }
            let entry_tmp = make_temp_sibling(archive_path)?;
            let mut entry_guard = TempFileGuard::new(entry_tmp.clone());
            {
                let ef = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&entry_tmp)?;
                let mut ebw = BufWriter::new(ef);
                extract_entry_to_writer(
                    &mut loaded.file,
                    &loaded.header,
                    loaded.dek.as_ref(),
                    entry,
                    &mut ebw,
                    cancel,
                )?;
                ebw.flush()?;
            }
            let ef_read = File::open(&entry_tmp)?;
            let mut ebr = BufReader::new(ef_read);
            let updated = write_streamed_entry(
                &mut ebr,
                &mut w,
                entry.entry_id,
                &entry.path,
                entry.mtime_unix_ns,
                entry.mode,
                &new_header,
                new_dek.as_ref(),
                new_opts.compression_level,
                cancel,
            )?;
            drop(ebr);
            let _ = fs::remove_file(&entry_tmp);
            entry_guard.disarm();
            new_entries.push(updated);
        }

        let new_index = ArchiveIndex {
            entries: new_entries,
            extensions: loaded.index.extensions,
        };
        new_header.index_offset = w.stream_position()?;
        let idx_plain = new_index.encode()?;
        new_header.index_length = if new_header.is_encrypted() {
            (24 + idx_plain.len() + 16) as u64
        } else {
            (idx_plain.len() + 32) as u64
        };
        let idx_env = encode_index_envelope(&new_header, &idx_plain, new_dek.as_ref())?;
        w.write_all(&idx_env)?;
        let footer = Vyp3Footer {
            magic: VYP3_FOOTER_MAGIC,
            index_offset_copy: new_header.index_offset,
        };
        w.write_all(&footer.encode())?;
        w.seek(SeekFrom::Start(0))?;
        new_header.write_to(&mut w)?;
        w.flush()?;
        w.get_ref().sync_all()?;
    }

    fs::rename(&tmp_path, archive_path)?;
    guard.disarm();
    Ok(())
}

/// Export a VYP 3.0 archive to a standard `.zip` file atomically.
pub fn export_to_zip(
    archive_path: &Path,
    cred: &UnlockCredential,
    zip_dest_path: &Path,
    cancel: Option<&AtomicBool>,
    progress: Option<ProgressFn<'_>>,
) -> Result<u64> {
    let mut loaded = open_and_parse(archive_path, cred)?;
    let tmp_path = make_temp_sibling(zip_dest_path)?;
    let mut guard = TempFileGuard::new(tmp_path.clone());
    let total = loaded.index.entries.len() as u64;
    let mut count = 0u64;

    {
        let f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let mut zw = zip::ZipWriter::new(BufWriter::new(f));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        for (idx, entry) in loaded.index.entries.iter().enumerate() {
            check_cancel(cancel)?;
            if let Some(cb) = progress {
                cb(idx as u64 + 1, total, &entry.path);
            }
            match entry.entry_type {
                EntryType::Directory => {
                    let dir_name = if entry.path.ends_with('/') {
                        entry.path.clone()
                    } else {
                        format!("{}/", entry.path)
                    };
                    zw.add_directory(dir_name, options)
                        .map_err(|e| VypError::Io(std::io::Error::other(e.to_string())))?;
                    count += 1;
                }
                EntryType::File => {
                    zw.start_file(&entry.path, options)
                        .map_err(|e| VypError::Io(std::io::Error::other(e.to_string())))?;
                    extract_entry_to_writer(
                        &mut loaded.file,
                        &loaded.header,
                        loaded.dek.as_ref(),
                        entry,
                        &mut zw,
                        cancel,
                    )?;
                    count += 1;
                }
                EntryType::Symlink => continue,
            }
        }
        let writer = zw
            .finish()
            .map_err(|e| VypError::Io(std::io::Error::other(e.to_string())))?;
        writer
            .into_inner()
            .map_err(|e| e.into_error())?
            .sync_all()?;
    }

    fs::rename(&tmp_path, zip_dest_path)?;
    guard.disarm();
    Ok(count)
}

/// Import a standard `.zip` archive into a new VYP 3.0 archive.
pub fn import_zip(
    zip_path: &Path,
    vyp_dest_path: &Path,
    opts: &CreateOptions,
    cancel: Option<&AtomicBool>,
) -> Result<u64> {
    let f = File::open(zip_path)?;
    let mut zr = zip::ZipArchive::new(BufReader::new(f))
        .map_err(|e| VypError::Io(std::io::Error::other(e.to_string())))?;

    create_archive(vyp_dest_path, opts)?;
    let cred = match &opts.password {
        Some(pw) if !pw.is_empty() => UnlockCredential::Password(pw.clone()),
        _ => UnlockCredential::None,
    };

    let mut sources = Vec::new();
    for i in 0..zr.len() {
        check_cancel(cancel)?;
        let mut entry = zr
            .by_index(i)
            .map_err(|e| VypError::Io(std::io::Error::other(e.to_string())))?;
        let raw_name = entry.name().to_string();
        let norm = normalize_archive_path(&raw_name)?;
        if entry.is_dir() {
            sources.push(AddSource::Directory { archive_path: norm });
        } else {
            let mut data = Vec::with_capacity(entry.size().min(64 * 1024 * 1024) as usize);
            entry.read_to_end(&mut data)?;
            sources.push(AddSource::Bytes {
                archive_path: norm,
                data,
            });
        }
    }

    let count = sources.len() as u64;
    if !sources.is_empty() {
        add_sources(
            vyp_dest_path,
            &cred,
            &sources,
            opts.compression_level,
            cancel,
            None,
        )?;
    }
    Ok(count)
}
