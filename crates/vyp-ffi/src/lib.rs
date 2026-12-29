//! UniFFI bindings for the VYP 3.0 archive, cryptography, and QR engine.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use thiserror::Error;
use vyp_core::qr::{IngestStatus, QrReassembler, encode_archive_to_qr_chunks, render_qr_matrix};
use vyp_core::transfer::{
    LocalTransferServer, SingleQrOutcome, prepare_single_qr as core_single_qr,
};
use vyp_core::{
    AddSource, CreateOptions, OverwritePolicy, UnlockCredential, VypError, add_sources,
    collect_directory_sources, create_archive as core_create, delete_entries as core_delete,
    export_to_zip as core_export_zip, extract_entries as core_extract, import_vyp2_archive,
    import_zip as core_import_zip, inspect_archive as core_inspect, read_entry_bytes,
    recompress_archive as core_recompress, rekey_archive as core_rekey,
    set_archive_note as core_set_note, verify_archive as core_verify,
};
use vyp_crypto::{HybridPublicKey, HybridSecretKey, generate_hybrid_keypair};
use vyp_format::{CipherSuite, CompressionMethod, EntryType};

uniffi::setup_scaffolding!();

#[derive(Debug, Error, uniffi::Error)]
pub enum VypFfiError {
    #[error("I/O error: {msg}")]
    Io { msg: String },
    #[error("Format error: {msg}")]
    Format { msg: String },
    #[error("Authentication failed: {msg}")]
    Auth { msg: String },
    #[error("Integrity failed: {msg}")]
    Integrity { msg: String },
    #[error("QR error: {msg}")]
    Qr { msg: String },
    #[error("{msg}")]
    General { msg: String },
}

impl From<VypError> for VypFfiError {
    fn from(e: VypError) -> Self {
        match e {
            VypError::Io(io) => Self::Io {
                msg: io.to_string(),
            },
            VypError::Format(f) => Self::Format { msg: f.to_string() },
            VypError::Crypto(c) => Self::Auth { msg: c.to_string() },
            VypError::CredentialsRequired => Self::Auth {
                msg: "Archive requires a password or recipient key".into(),
            },
            VypError::IntegrityFailed(m) => Self::Integrity { msg: m },
            VypError::Qr(q) => Self::Qr { msg: q.to_string() },
            other => Self::General {
                msg: other.to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiCipherSuite {
    None,
    XChaCha20Poly1305,
    Aes256Gcm,
}

impl From<CipherSuite> for FfiCipherSuite {
    fn from(c: CipherSuite) -> Self {
        match c {
            CipherSuite::None => Self::None,
            CipherSuite::XChaCha20Poly1305 => Self::XChaCha20Poly1305,
            CipherSuite::Aes256Gcm => Self::Aes256Gcm,
        }
    }
}

impl From<FfiCipherSuite> for CipherSuite {
    fn from(c: FfiCipherSuite) -> Self {
        match c {
            FfiCipherSuite::None => Self::None,
            FfiCipherSuite::XChaCha20Poly1305 => Self::XChaCha20Poly1305,
            FfiCipherSuite::Aes256Gcm => Self::Aes256Gcm,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiOverwritePolicy {
    Fail,
    Skip,
    Overwrite,
}

impl From<FfiOverwritePolicy> for OverwritePolicy {
    fn from(p: FfiOverwritePolicy) -> Self {
        match p {
            FfiOverwritePolicy::Fail => Self::Fail,
            FfiOverwritePolicy::Skip => Self::Skip,
            FfiOverwritePolicy::Overwrite => Self::Overwrite,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiCreateConfig {
    pub cipher_suite: FfiCipherSuite,
    pub password: Option<String>,
    pub recipient_public_keys: Vec<String>,
    pub compression_level: i32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiArchiveSummary {
    pub format_version: u16,
    pub encrypted: bool,
    pub cipher_suite: FfiCipherSuite,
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

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiEntrySummary {
    pub entry_id: u64,
    pub path: String,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub compressed: bool,
    pub original_size: u64,
    pub stored_size: u64,
    pub mtime_unix_ns: i64,
    pub mode: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiInspectResult {
    pub summary: FfiArchiveSummary,
    pub entries: Vec<FfiEntrySummary>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiVerifyReport {
    pub ok: bool,
    pub checked_entries: u64,
    pub total_bytes_verified: u64,
    pub message: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiHybridKeypair {
    pub public_key: String,
    pub secret_key: String,
    pub key_id_hex: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiQrChunk {
    pub session_id_hex: String,
    pub chunk_index: u32,
    pub total_chunks: u32,
    pub total_bytes: u64,
    pub text_payload: String,
    pub qr_width: u32,
    pub qr_modules: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiQrIngestState {
    pub duplicate: bool,
    pub session_id_hex: String,
    pub received_count: u32,
    pub total_chunks: u32,
    pub missing_indices: Vec<u32>,
    pub complete: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSingleQrResult {
    pub fits: bool,
    pub archive_bytes: u64,
    pub max_bytes: u64,
    pub text_payload: String,
    pub qr_width: u32,
    pub qr_modules: Vec<u8>,
}

#[uniffi::export(callback_interface)]
pub trait VypProgressListener: Send + Sync {
    fn on_progress(&self, completed: u64, total: u64, label: String);
}

#[derive(uniffi::Object)]
pub struct VypCancelToken {
    flag: Arc<AtomicBool>,
}

#[uniffi::export]
impl VypCancelToken {
    #[uniffi::constructor]
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }
}

impl Default for VypCancelToken {
    fn default() -> Self {
        Self::new()
    }
}
fn build_credential(
    password: Option<String>,
    secret_key: Option<String>,
) -> Result<UnlockCredential, VypFfiError> {
    if let Some(sk_str) = secret_key.filter(|s| !s.trim().is_empty()) {
        let sk = HybridSecretKey::from_encoded_string(&sk_str)
            .map_err(|e| VypFfiError::Auth { msg: e.to_string() })?;
        return Ok(UnlockCredential::HybridKey(sk));
    }
    if let Some(pw) = password.filter(|s| !s.is_empty()) {
        return Ok(UnlockCredential::Password(pw));
    }
    Ok(UnlockCredential::None)
}

fn build_create_opts(config: FfiCreateConfig) -> Result<CreateOptions, VypFfiError> {
    let mut recipients = Vec::with_capacity(config.recipient_public_keys.len());
    for pk_str in config.recipient_public_keys {
        if !pk_str.trim().is_empty() {
            let pk = HybridPublicKey::from_encoded_string(&pk_str)
                .map_err(|e| VypFfiError::Auth { msg: e.to_string() })?;
            recipients.push(pk);
        }
    }
    Ok(CreateOptions {
        cipher_suite: config.cipher_suite.into(),
        password: config.password,
        recipients,
        compression_level: config.compression_level,
    })
}

#[uniffi::export]
pub fn generate_recipient_keypair() -> Result<FfiHybridKeypair, VypFfiError> {
    let (pk, sk) =
        generate_hybrid_keypair().map_err(|e| VypFfiError::Auth { msg: e.to_string() })?;
    let id = pk.key_id();
    let key_id_hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
    Ok(FfiHybridKeypair {
        public_key: pk.to_encoded_string(),
        secret_key: sk.to_encoded_string(),
        key_id_hex,
    })
}

#[uniffi::export]
pub fn create_archive(archive_path: String, config: FfiCreateConfig) -> Result<(), VypFfiError> {
    let opts = build_create_opts(config)?;
    core_create(Path::new(&archive_path), &opts)?;
    Ok(())
}

#[uniffi::export]
pub fn inspect_archive(
    archive_path: String,
    password: Option<String>,
    secret_key: Option<String>,
) -> Result<FfiInspectResult, VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let (summary, entries) = core_inspect(Path::new(&archive_path), &cred)?;
    Ok(FfiInspectResult {
        summary: FfiArchiveSummary {
            format_version: summary.format_version,
            encrypted: summary.encrypted,
            cipher_suite: summary.cipher_suite.into(),
            has_password_slot: summary.has_password_slot,
            recipient_count: summary.recipient_count,
            entry_count: summary.entry_count,
            total_original_bytes: summary.total_original_bytes,
            total_stored_bytes: summary.total_stored_bytes,
            space_saved_bytes: summary.space_saved_bytes,
            space_saved_percent: summary.space_saved_percent,
            compression_ratio: summary.compression_ratio,
            note: summary.note,
        },
        entries: entries
            .into_iter()
            .map(|e| FfiEntrySummary {
                entry_id: e.entry_id,
                path: e.path,
                is_directory: e.entry_type == EntryType::Directory,
                is_symlink: e.entry_type == EntryType::Symlink,
                compressed: e.compression == CompressionMethod::Zstd,
                original_size: e.original_size,
                stored_size: e.stored_size,
                mtime_unix_ns: e.mtime_unix_ns,
                mode: e.mode,
            })
            .collect(),
    })
}

#[uniffi::export]
pub fn add_paths(
    archive_path: String,
    disk_paths: Vec<String>,
    password: Option<String>,
    secret_key: Option<String>,
    compression_level: i32,
) -> Result<(), VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let mut sources = Vec::new();
    for p_str in disk_paths {
        let p = Path::new(&p_str);
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| VypFfiError::General {
                msg: format!("Invalid file path: {p_str}"),
            })?
            .to_string();
        if p.is_dir() {
            sources.extend(collect_directory_sources(p, &name)?);
        } else {
            sources.push(AddSource::FilePath {
                disk_path: p.to_path_buf(),
                archive_path: name,
            });
        }
    }
    add_sources(
        Path::new(&archive_path),
        &cred,
        &sources,
        compression_level,
        None,
        None,
    )?;
    Ok(())
}

#[uniffi::export]
pub fn extract_archive(
    archive_path: String,
    dest_dir: String,
    selected_paths: Option<Vec<String>>,
    password: Option<String>,
    secret_key: Option<String>,
    overwrite: FfiOverwritePolicy,
) -> Result<Vec<String>, VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let paths = core_extract(
        Path::new(&archive_path),
        &cred,
        Path::new(&dest_dir),
        selected_paths.as_deref(),
        overwrite.into(),
        None,
        None,
    )?;
    Ok(paths
        .into_iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect())
}

#[uniffi::export]
pub fn delete_archive_entries(
    archive_path: String,
    entry_paths: Vec<String>,
    password: Option<String>,
    secret_key: Option<String>,
) -> Result<u32, VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let count = core_delete(Path::new(&archive_path), &cred, &entry_paths, None)?;
    Ok(count as u32)
}

#[uniffi::export]
pub fn verify_archive(
    archive_path: String,
    password: Option<String>,
    secret_key: Option<String>,
) -> Result<FfiVerifyReport, VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let report = core_verify(Path::new(&archive_path), &cred, None, None)?;
    Ok(FfiVerifyReport {
        ok: report.ok,
        checked_entries: report.checked_entries,
        total_bytes_verified: report.total_bytes_verified,
        message: report.message,
    })
}

#[uniffi::export]
pub fn add_paths_with_progress(
    archive_path: String,
    disk_paths: Vec<String>,
    password: Option<String>,
    secret_key: Option<String>,
    compression_level: i32,
    cancel_token: Option<Arc<VypCancelToken>>,
    listener: Option<Box<dyn VypProgressListener>>,
) -> Result<(), VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let mut sources = Vec::new();
    for p_str in disk_paths {
        let p = Path::new(&p_str);
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| VypFfiError::General {
                msg: format!("Invalid file path: {p_str}"),
            })?
            .to_string();
        if p.is_dir() {
            sources.extend(collect_directory_sources(p, &name)?);
        } else {
            sources.push(AddSource::FilePath {
                disk_path: p.to_path_buf(),
                archive_path: name,
            });
        }
    }
    let cancel_ref = cancel_token.as_ref().map(|t| t.flag.as_ref());
    let cb = |done: u64, total: u64, label: &str| {
        if let Some(ref l) = listener {
            l.on_progress(done, total, label.to_string());
        }
    };
    add_sources(
        Path::new(&archive_path),
        &cred,
        &sources,
        compression_level,
        cancel_ref,
        if listener.is_some() { Some(&cb) } else { None },
    )?;
    Ok(())
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn extract_archive_with_progress(
    archive_path: String,
    dest_dir: String,
    selected_paths: Option<Vec<String>>,
    password: Option<String>,
    secret_key: Option<String>,
    overwrite: FfiOverwritePolicy,
    cancel_token: Option<Arc<VypCancelToken>>,
    listener: Option<Box<dyn VypProgressListener>>,
) -> Result<Vec<String>, VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let cancel_ref = cancel_token.as_ref().map(|t| t.flag.as_ref());
    let cb = |done: u64, total: u64, label: &str| {
        if let Some(ref l) = listener {
            l.on_progress(done, total, label.to_string());
        }
    };
    let paths = core_extract(
        Path::new(&archive_path),
        &cred,
        Path::new(&dest_dir),
        selected_paths.as_deref(),
        overwrite.into(),
        cancel_ref,
        if listener.is_some() { Some(&cb) } else { None },
    )?;
    Ok(paths
        .into_iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect())
}

#[uniffi::export]
pub fn verify_archive_with_progress(
    archive_path: String,
    password: Option<String>,
    secret_key: Option<String>,
    cancel_token: Option<Arc<VypCancelToken>>,
    listener: Option<Box<dyn VypProgressListener>>,
) -> Result<FfiVerifyReport, VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let cancel_ref = cancel_token.as_ref().map(|t| t.flag.as_ref());
    let cb = |done: u64, total: u64, label: &str| {
        if let Some(ref l) = listener {
            l.on_progress(done, total, label.to_string());
        }
    };
    let report = core_verify(
        Path::new(&archive_path),
        &cred,
        cancel_ref,
        if listener.is_some() { Some(&cb) } else { None },
    )?;
    Ok(FfiVerifyReport {
        ok: report.ok,
        checked_entries: report.checked_entries,
        total_bytes_verified: report.total_bytes_verified,
        message: report.message,
    })
}

#[uniffi::export]
pub fn read_entry_preview(
    archive_path: String,
    entry_path: String,
    password: Option<String>,
    secret_key: Option<String>,
    max_bytes: u64,
) -> Result<Vec<u8>, VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let data = read_entry_bytes(
        Path::new(&archive_path),
        &cred,
        &entry_path,
        max_bytes as usize,
    )?;
    Ok(data)
}

#[uniffi::export]
pub fn set_archive_note(
    archive_path: String,
    password: Option<String>,
    secret_key: Option<String>,
    note: Option<String>,
) -> Result<(), VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    core_set_note(Path::new(&archive_path), &cred, note.as_deref())?;
    Ok(())
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn rekey_archive_with_progress(
    archive_path: String,
    current_password: Option<String>,
    current_secret_key: Option<String>,
    new_config: FfiCreateConfig,
    cancel_token: Option<Arc<VypCancelToken>>,
    listener: Option<Box<dyn VypProgressListener>>,
) -> Result<(), VypFfiError> {
    let cred = build_credential(current_password, current_secret_key)?;
    let opts = build_create_opts(new_config)?;
    let cancel_ref = cancel_token.as_ref().map(|t| t.flag.as_ref());
    let cb = |done: u64, total: u64, label: &str| {
        if let Some(ref l) = listener {
            l.on_progress(done, total, label.to_string());
        }
    };
    core_rekey(
        Path::new(&archive_path),
        &cred,
        &opts,
        cancel_ref,
        if listener.is_some() { Some(&cb) } else { None },
    )?;
    Ok(())
}

#[uniffi::export]
pub fn recompress_archive_with_progress(
    archive_path: String,
    password: Option<String>,
    secret_key: Option<String>,
    compression_level: i32,
    cancel_token: Option<Arc<VypCancelToken>>,
    listener: Option<Box<dyn VypProgressListener>>,
) -> Result<(), VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let cancel_ref = cancel_token.as_ref().map(|t| t.flag.as_ref());
    let cb = |done: u64, total: u64, label: &str| {
        if let Some(ref l) = listener {
            l.on_progress(done, total, label.to_string());
        }
    };
    core_recompress(
        Path::new(&archive_path),
        &cred,
        compression_level,
        cancel_ref,
        if listener.is_some() { Some(&cb) } else { None },
    )?;
    Ok(())
}

#[uniffi::export]
pub fn export_to_zip_with_progress(
    archive_path: String,
    zip_dest_path: String,
    password: Option<String>,
    secret_key: Option<String>,
    cancel_token: Option<Arc<VypCancelToken>>,
    listener: Option<Box<dyn VypProgressListener>>,
) -> Result<u64, VypFfiError> {
    let cred = build_credential(password, secret_key)?;
    let cancel_ref = cancel_token.as_ref().map(|t| t.flag.as_ref());
    let cb = |done: u64, total: u64, label: &str| {
        if let Some(ref l) = listener {
            l.on_progress(done, total, label.to_string());
        }
    };
    let count = core_export_zip(
        Path::new(&archive_path),
        &cred,
        Path::new(&zip_dest_path),
        cancel_ref,
        if listener.is_some() { Some(&cb) } else { None },
    )?;
    Ok(count)
}

#[uniffi::export]
pub fn import_zip(
    zip_path: String,
    vyp_dest_path: String,
    config: FfiCreateConfig,
) -> Result<u64, VypFfiError> {
    let opts = build_create_opts(config)?;
    let count = core_import_zip(Path::new(&zip_path), Path::new(&vyp_dest_path), &opts, None)?;
    Ok(count)
}

#[uniffi::export]
pub fn prepare_single_qr(archive_path: String) -> Result<FfiSingleQrResult, VypFfiError> {
    match core_single_qr(Path::new(&archive_path))? {
        SingleQrOutcome::TooLarge {
            archive_bytes,
            max_bytes,
        } => Ok(FfiSingleQrResult {
            fits: false,
            archive_bytes,
            max_bytes,
            text_payload: String::new(),
            qr_width: 0,
            qr_modules: Vec::new(),
        }),
        SingleQrOutcome::Ready {
            text_payload,
            matrix,
        } => {
            let size = std::fs::metadata(&archive_path)
                .map(|m| m.len())
                .unwrap_or(0);
            Ok(FfiSingleQrResult {
                fits: true,
                archive_bytes: size,
                max_bytes: vyp_core::transfer::SINGLE_QR_MAX_BYTES,
                text_payload,
                qr_width: matrix.width as u32,
                qr_modules: matrix
                    .modules
                    .into_iter()
                    .map(|b| if b { 1 } else { 0 })
                    .collect(),
            })
        }
    }
}

#[derive(uniffi::Object)]
pub struct FfiLocalTransferServer {
    inner: Mutex<Option<LocalTransferServer>>,
    url_str: String,
    raw_url_str: String,
    width: u32,
    modules: Vec<u8>,
}

#[uniffi::export]
impl FfiLocalTransferServer {
    #[uniffi::constructor]
    pub fn start(archive_path: String) -> Result<Self, VypFfiError> {
        let srv = LocalTransferServer::start(Path::new(&archive_path))?;
        let url_str = srv.url.clone();
        let raw_url_str = srv.raw_url.clone();
        let width = srv.qr_matrix.width as u32;
        let modules = srv
            .qr_matrix
            .modules
            .iter()
            .map(|&b| if b { 1 } else { 0 })
            .collect();
        Ok(Self {
            inner: Mutex::new(Some(srv)),
            url_str,
            raw_url_str,
            width,
            modules,
        })
    }

    pub fn url(&self) -> String {
        self.url_str.clone()
    }

    pub fn raw_url(&self) -> String {
        self.raw_url_str.clone()
    }

    pub fn qr_width(&self) -> u32 {
        self.width
    }

    pub fn qr_modules(&self) -> Vec<u8> {
        self.modules.clone()
    }

    pub fn download_count(&self) -> u64 {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.download_count()))
            .unwrap_or(0)
    }

    pub fn bytes_sent(&self) -> u64 {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.bytes_sent()))
            .unwrap_or(0)
    }

    pub fn active_connections(&self) -> u64 {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.active_connections()))
            .unwrap_or(0)
    }

    pub fn remaining_secs(&self) -> u64 {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.remaining_secs()))
            .unwrap_or(0)
    }

    pub fn stop(&self) {
        if let Ok(mut g) = self.inner.lock()
            && let Some(mut s) = g.take()
        {
            s.stop();
        }
    }
}

#[uniffi::export]
pub fn import_vyp2(
    vyp2_path: String,
    vyp3_dest_path: String,
    config: FfiCreateConfig,
) -> Result<u64, VypFfiError> {
    let opts = build_create_opts(config)?;
    let count = import_vyp2_archive(
        Path::new(&vyp2_path),
        Path::new(&vyp3_dest_path),
        &opts,
        None,
    )?;
    Ok(count)
}

#[uniffi::export]
pub fn encode_archive_qr_chunks(
    archive_path: String,
    max_chunk_bytes: u32,
) -> Result<Vec<FfiQrChunk>, VypFfiError> {
    let bytes = fs::read(&archive_path).map_err(|e| VypFfiError::Io { msg: e.to_string() })?;
    let chunks = encode_archive_to_qr_chunks(&bytes, max_chunk_bytes as usize)
        .map_err(|e| VypFfiError::Qr { msg: e.to_string() })?;
    let mut out = Vec::with_capacity(chunks.len());
    for c in chunks {
        let matrix = render_qr_matrix(&c.text_payload)
            .map_err(|e| VypFfiError::Qr { msg: e.to_string() })?;
        out.push(FfiQrChunk {
            session_id_hex: c.session_id_hex,
            chunk_index: c.chunk_index,
            total_chunks: c.total_chunks,
            total_bytes: c.total_bytes,
            text_payload: c.text_payload,
            qr_width: matrix.width as u32,
            qr_modules: matrix
                .modules
                .into_iter()
                .map(|b| if b { 1 } else { 0 })
                .collect(),
        });
    }
    Ok(out)
}

#[derive(uniffi::Object)]
pub struct QrReceiver {
    inner: Mutex<QrReassembler>,
}

#[uniffi::export]
impl QrReceiver {
    #[uniffi::constructor]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(QrReassembler::new()),
        }
    }

    pub fn ingest(&self, text_payload: String) -> Result<FfiQrIngestState, VypFfiError> {
        let mut guard = self.inner.lock().map_err(|_| VypFfiError::General {
            msg: "QR receiver lock poisoned".into(),
        })?;
        let status = guard
            .ingest(&text_payload)
            .map_err(|e| VypFfiError::Qr { msg: e.to_string() })?;
        Ok(FfiQrIngestState {
            duplicate: status == IngestStatus::Duplicate,
            session_id_hex: guard.session_id_hex().unwrap_or_default(),
            received_count: guard.received_count(),
            total_chunks: guard.total_chunks(),
            missing_indices: guard.missing_indices(),
            complete: guard.is_complete(),
        })
    }

    pub fn assemble_to_file(&self, dest_path: String) -> Result<(), VypFfiError> {
        let guard = self.inner.lock().map_err(|_| VypFfiError::General {
            msg: "QR receiver lock poisoned".into(),
        })?;
        let bytes = guard
            .assemble()
            .map_err(|e| VypFfiError::Qr { msg: e.to_string() })?;
        fs::write(&dest_path, &bytes).map_err(|e| VypFfiError::Io { msg: e.to_string() })?;
        // Validate that reconstructed bytes are a valid VYP3 archive header/footer
        let _ = core_inspect(Path::new(&dest_path), &UnlockCredential::None).or_else(|e| {
            // Encrypted archives return CredentialsRequired, which still proves valid VYP3 structure
            if matches!(e, VypError::CredentialsRequired) {
                Ok((
                    vyp_core::ArchiveSummary {
                        format_version: 3,
                        encrypted: true,
                        cipher_suite: CipherSuite::XChaCha20Poly1305,
                        has_password_slot: false,
                        recipient_count: 0,
                        entry_count: 0,
                        total_original_bytes: 0,
                        total_stored_bytes: 0,
                        space_saved_bytes: 0,
                        space_saved_percent: 0.0,
                        compression_ratio: 1.0,
                        note: None,
                    },
                    Vec::new(),
                ))
            } else {
                Err(e)
            }
        })?;
        Ok(())
    }
}

impl Default for QrReceiver {
    fn default() -> Self {
        Self::new()
    }
}
