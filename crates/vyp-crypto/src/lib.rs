//! Cryptographic primitives for VYP 3.0:
//! - XChaCha20-Poly1305 and AES-256-GCM AEAD
//! - Argon2id password KDF
//! - HKDF-SHA256 subkey and domain separation
//! - Hybrid X25519 + FIPS 203 ML-KEM-1024 recipient key encapsulation
//! - BLAKE3 hashing and Zeroize key wrappers

use aes_gcm::Aes256Gcm;
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64_STD};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use ml_kem::{
    Decapsulate, DecapsulationKey, Encapsulate, EncapsulationKey, Kem, KeyExport, MlKem1024,
    TryKeyInit,
};
use sha2::Sha256;
use thiserror::Error;
use vyp_format::{CipherSuite, KeyEnvelope, KeySlot, MLKEM1024_CT_LEN};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const DEFAULT_ARGON2_MEM_KIB: u32 = 65_536; // 64 MiB
pub const DEFAULT_ARGON2_ITERS: u32 = 3;
pub const DEFAULT_ARGON2_PARALLELISM: u32 = 1;
pub const MLKEM1024_EK_LEN: usize = 1568;
pub const MLKEM1024_SEED_LEN: usize = 64;

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("random number generation failed")]
    Rng,
    #[error("AEAD encryption failed")]
    AeadEncrypt,
    #[error("authentication failed (wrong password/key or corrupted data)")]
    AuthenticationFailed,
    #[error("key derivation failed: {0}")]
    Kdf(String),
    #[error("invalid key material: {0}")]
    InvalidKey(String),
    #[error("no matching key slot found")]
    NoMatchingSlot,
    #[error("unsupported cipher suite")]
    UnsupportedCipher,
}

pub type Result<T> = std::result::Result<T, CryptoError>;

/// 256-bit secret key zeroized on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SecretKey256(pub [u8; 32]);

impl SecretKey256 {
    pub fn random() -> Result<Self> {
        let mut key = [0u8; 32];
        fill_random(&mut key)?;
        Ok(Self(key))
    }
}

pub fn fill_random(dest: &mut [u8]) -> Result<()> {
    getrandom::fill(dest).map_err(|_| CryptoError::Rng)
}

/// Hybrid recipient public key: X25519 (32B) + ML-KEM-1024 encapsulation key (1568B).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HybridPublicKey {
    pub x25519_pk: [u8; 32],
    pub mlkem_ek: Vec<u8>,
}

/// Hybrid recipient secret keypair: X25519 secret (32B) + ML-KEM-1024 64B seed.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct HybridSecretKey {
    pub x25519_sk: [u8; 32],
    pub mlkem_seed: [u8; MLKEM1024_SEED_LEN],
}

impl HybridPublicKey {
    /// 8-byte key identifier = first 8 bytes of BLAKE3(x25519_pk || mlkem_ek).
    pub fn key_id(&self) -> [u8; 8] {
        let mut h = blake3::Hasher::new();
        h.update(&self.x25519_pk);
        h.update(&self.mlkem_ek);
        let digest = h.finalize();
        let mut id = [0u8; 8];
        id.copy_from_slice(&digest.as_bytes()[..8]);
        id
    }

    /// Encode as `vyp3pk1:<base64>`.
    pub fn to_encoded_string(&self) -> String {
        let mut raw = Vec::with_capacity(32 + self.mlkem_ek.len());
        raw.extend_from_slice(&self.x25519_pk);
        raw.extend_from_slice(&self.mlkem_ek);
        format!("vyp3pk1:{}", B64_STD.encode(raw))
    }

    pub fn from_encoded_string(s: &str) -> Result<Self> {
        let b64 = s
            .strip_prefix("vyp3pk1:")
            .ok_or_else(|| CryptoError::InvalidKey("missing vyp3pk1: prefix".into()))?;
        let raw = B64_STD
            .decode(b64.trim())
            .map_err(|_| CryptoError::InvalidKey("invalid base64 public key".into()))?;
        if raw.len() != 32 + MLKEM1024_EK_LEN {
            return Err(CryptoError::InvalidKey(format!(
                "invalid hybrid public key length: {}",
                raw.len()
            )));
        }
        let mut x25519_pk = [0u8; 32];
        x25519_pk.copy_from_slice(&raw[..32]);
        Ok(Self {
            x25519_pk,
            mlkem_ek: raw[32..].to_vec(),
        })
    }
}

impl HybridSecretKey {
    pub fn to_encoded_string(&self) -> String {
        let mut raw = Vec::with_capacity(32 + MLKEM1024_SEED_LEN);
        raw.extend_from_slice(&self.x25519_sk);
        raw.extend_from_slice(&self.mlkem_seed);
        format!("vyp3sk1:{}", B64_STD.encode(raw))
    }

    pub fn from_encoded_string(s: &str) -> Result<Self> {
        let b64 = s
            .strip_prefix("vyp3sk1:")
            .ok_or_else(|| CryptoError::InvalidKey("missing vyp3sk1: prefix".into()))?;
        let raw = B64_STD
            .decode(b64.trim())
            .map_err(|_| CryptoError::InvalidKey("invalid base64 secret key".into()))?;
        if raw.len() != 32 + MLKEM1024_SEED_LEN {
            return Err(CryptoError::InvalidKey(format!(
                "invalid hybrid secret key length: {}",
                raw.len()
            )));
        }
        let mut x25519_sk = [0u8; 32];
        x25519_sk.copy_from_slice(&raw[..32]);
        let mut mlkem_seed = [0u8; MLKEM1024_SEED_LEN];
        mlkem_seed.copy_from_slice(&raw[32..]);
        Ok(Self {
            x25519_sk,
            mlkem_seed,
        })
    }

    pub fn public_key(&self) -> Result<HybridPublicKey> {
        let x_sk = X25519StaticSecret::from(self.x25519_sk);
        let x_pk = X25519PublicKey::from(&x_sk);
        let dk = DecapsulationKey::<MlKem1024>::new((&self.mlkem_seed).into());
        let ek = dk.encapsulation_key();
        Ok(HybridPublicKey {
            x25519_pk: x_pk.to_bytes(),
            mlkem_ek: ek.to_bytes().as_slice().to_vec(),
        })
    }
}

/// Generate a fresh hybrid X25519 + ML-KEM-1024 recipient keypair.
pub fn generate_hybrid_keypair() -> Result<(HybridPublicKey, HybridSecretKey)> {
    let mut x_sk_bytes = [0u8; 32];
    fill_random(&mut x_sk_bytes)?;
    let x_sk = X25519StaticSecret::from(x_sk_bytes);
    let x_pk = X25519PublicKey::from(&x_sk);

    let (dk, ek) = MlKem1024::generate_keypair();
    let seed_bytes = dk.to_bytes();
    let mut mlkem_seed = [0u8; MLKEM1024_SEED_LEN];
    mlkem_seed.copy_from_slice(seed_bytes.as_slice());

    let pub_key = HybridPublicKey {
        x25519_pk: x_pk.to_bytes(),
        mlkem_ek: ek.to_bytes().as_slice().to_vec(),
    };
    let sec_key = HybridSecretKey {
        x25519_sk: x_sk_bytes,
        mlkem_seed,
    };
    Ok((pub_key, sec_key))
}

/// Derive a 256-bit key-wrapping key from password using Argon2id.
pub fn derive_password_kek(
    password: &[u8],
    salt: &[u8; 16],
    mem_kib: u32,
    iterations: u32,
    parallelism: u32,
) -> Result<SecretKey256> {
    let params = Params::new(mem_kib, iterations, parallelism, Some(32))
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; 32];
    argon2
        .hash_password_into(password, salt, &mut out)
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    Ok(SecretKey256(out))
}

/// Derive a 256-bit subkey via HKDF-SHA256 with domain separation.
pub fn hkdf_subkey(ikm: &[u8], salt: &[u8], info: &[u8]) -> Result<SecretKey256> {
    let hk = Hkdf::<Sha256>::new(Some(salt), ikm);
    let mut okm = [0u8; 32];
    hk.expand(info, &mut okm)
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    Ok(SecretKey256(okm))
}

/// Derive the index subkey from the archive DEK.
pub fn derive_index_key(dek: &SecretKey256, archive_id: &[u8; 16]) -> Result<SecretKey256> {
    hkdf_subkey(&dek.0, archive_id, b"vyp3-index-v1")
}

/// Derive the per-entry subkey from the archive DEK.
pub fn derive_entry_key(
    dek: &SecretKey256,
    archive_id: &[u8; 16],
    entry_id: u64,
) -> Result<SecretKey256> {
    let mut info = Vec::with_capacity(13 + 8);
    info.extend_from_slice(b"vyp3-entry-v1");
    info.extend_from_slice(&entry_id.to_le_bytes());
    hkdf_subkey(&dek.0, archive_id, &info)
}

/// Construct a deterministic, never-repeating 24-byte nonce for per-entry chunks.
pub fn chunk_nonce_24(entry_id: u64, chunk_index: u64) -> [u8; 24] {
    let mut nonce = [0u8; 24];
    nonce[0..8].copy_from_slice(&entry_id.to_le_bytes());
    nonce[8..16].copy_from_slice(&chunk_index.to_le_bytes());
    nonce[16..24].copy_from_slice(b"VYP3CHNK");
    nonce
}

pub fn aead_encrypt(
    suite: CipherSuite,
    key: &SecretKey256,
    nonce24: &[u8; 24],
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>> {
    match suite {
        CipherSuite::XChaCha20Poly1305 => {
            let cipher = XChaCha20Poly1305::new((&key.0).into());
            let nonce: &XNonce = nonce24.into();
            cipher
                .encrypt(
                    nonce,
                    Payload {
                        msg: plaintext,
                        aad,
                    },
                )
                .map_err(|_| CryptoError::AeadEncrypt)
        }
        CipherSuite::Aes256Gcm => {
            let cipher = Aes256Gcm::new((&key.0).into());
            let nonce12: [u8; 12] = nonce24[..12].try_into().unwrap();
            cipher
                .encrypt(
                    (&nonce12).into(),
                    Payload {
                        msg: plaintext,
                        aad,
                    },
                )
                .map_err(|_| CryptoError::AeadEncrypt)
        }
        CipherSuite::None => Err(CryptoError::UnsupportedCipher),
    }
}

pub fn aead_decrypt(
    suite: CipherSuite,
    key: &SecretKey256,
    nonce24: &[u8; 24],
    ciphertext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>> {
    match suite {
        CipherSuite::XChaCha20Poly1305 => {
            let cipher = XChaCha20Poly1305::new((&key.0).into());
            let nonce: &XNonce = nonce24.into();
            cipher
                .decrypt(
                    nonce,
                    Payload {
                        msg: ciphertext,
                        aad,
                    },
                )
                .map_err(|_| CryptoError::AuthenticationFailed)
        }
        CipherSuite::Aes256Gcm => {
            let cipher = Aes256Gcm::new((&key.0).into());
            let nonce12: [u8; 12] = nonce24[..12].try_into().unwrap();
            cipher
                .decrypt(
                    (&nonce12).into(),
                    Payload {
                        msg: ciphertext,
                        aad,
                    },
                )
                .map_err(|_| CryptoError::AuthenticationFailed)
        }
        CipherSuite::None => Err(CryptoError::UnsupportedCipher),
    }
}

/// Create a PasswordArgon2id key slot wrapping `dek`, bound to `archive_id`.
pub fn create_password_slot(
    dek: &SecretKey256,
    password: &[u8],
    archive_id: &[u8; 16],
) -> Result<KeySlot> {
    let mut salt = [0u8; 16];
    fill_random(&mut salt)?;
    let mut wrap_nonce = [0u8; 24];
    fill_random(&mut wrap_nonce)?;

    let kek = derive_password_kek(
        password,
        &salt,
        DEFAULT_ARGON2_MEM_KIB,
        DEFAULT_ARGON2_ITERS,
        DEFAULT_ARGON2_PARALLELISM,
    )?;

    let mut aad = Vec::with_capacity(16 + 16);
    aad.extend_from_slice(archive_id);
    aad.extend_from_slice(&salt);
    let wrapped = aead_encrypt(
        CipherSuite::XChaCha20Poly1305,
        &kek,
        &wrap_nonce,
        &dek.0,
        &aad,
    )?;
    let wrapped_dek: [u8; 48] = wrapped.try_into().map_err(|_| CryptoError::AeadEncrypt)?;

    Ok(KeySlot::PasswordArgon2id {
        salt,
        mem_kib: DEFAULT_ARGON2_MEM_KIB,
        iterations: DEFAULT_ARGON2_ITERS,
        parallelism: DEFAULT_ARGON2_PARALLELISM,
        wrap_nonce,
        wrapped_dek,
    })
}

/// Create a Hybrid X25519 + ML-KEM-1024 recipient key slot wrapping `dek`.
pub fn create_hybrid_recipient_slot(
    dek: &SecretKey256,
    recipient: &HybridPublicKey,
    archive_id: &[u8; 16],
) -> Result<KeySlot> {
    let recipient_key_id = recipient.key_id();

    let mut eph_sk_bytes = [0u8; 32];
    fill_random(&mut eph_sk_bytes)?;
    let eph_sk = X25519StaticSecret::from(eph_sk_bytes);
    let eph_pk = X25519PublicKey::from(&eph_sk);
    let rec_x_pk = X25519PublicKey::from(recipient.x25519_pk);
    let ss_x = eph_sk.diffie_hellman(&rec_x_pk);

    let ek = EncapsulationKey::<MlKem1024>::new_from_slice(&recipient.mlkem_ek)
        .map_err(|_| CryptoError::InvalidKey("invalid ML-KEM-1024 encapsulation key".into()))?;
    let (ct_pq, ss_pq) = ek.encapsulate();

    let ct_bytes = ct_pq.as_slice();
    if ct_bytes.len() != MLKEM1024_CT_LEN {
        return Err(CryptoError::InvalidKey(
            "unexpected ML-KEM ciphertext len".into(),
        ));
    }

    let kek = derive_hybrid_kek(
        ss_pq.as_slice(),
        ss_x.as_bytes(),
        archive_id,
        ct_bytes,
        eph_pk.as_bytes(),
        &recipient_key_id,
    )?;

    let mut wrap_nonce = [0u8; 24];
    fill_random(&mut wrap_nonce)?;

    let mut aad = Vec::with_capacity(16 + 8 + 32);
    aad.extend_from_slice(archive_id);
    aad.extend_from_slice(&recipient_key_id);
    aad.extend_from_slice(eph_pk.as_bytes());
    let wrapped = aead_encrypt(
        CipherSuite::XChaCha20Poly1305,
        &kek,
        &wrap_nonce,
        &dek.0,
        &aad,
    )?;
    let wrapped_dek: [u8; 48] = wrapped.try_into().map_err(|_| CryptoError::AeadEncrypt)?;

    Ok(KeySlot::HybridPqRecipient {
        recipient_key_id,
        x25519_ephemeral_pk: *eph_pk.as_bytes(),
        mlkem1024_ciphertext: ct_bytes.to_vec(),
        wrap_nonce,
        wrapped_dek,
    })
}

fn derive_hybrid_kek(
    ss_pq: &[u8],
    ss_x: &[u8],
    archive_id: &[u8; 16],
    ct_pq: &[u8],
    eph_pk: &[u8; 32],
    recipient_key_id: &[u8; 8],
) -> Result<SecretKey256> {
    let mut ikm = Vec::with_capacity(ss_pq.len() + ss_x.len());
    ikm.extend_from_slice(ss_pq);
    ikm.extend_from_slice(ss_x);
    let mut info = Vec::with_capacity(32 + ct_pq.len() + 32 + 8);
    info.extend_from_slice(b"vyp3-hybrid-x25519-mlkem1024-v1");
    info.extend_from_slice(ct_pq);
    info.extend_from_slice(eph_pk);
    info.extend_from_slice(recipient_key_id);
    let res = hkdf_subkey(&ikm, archive_id, &info);
    ikm.zeroize();
    res
}

/// Attempt to unwrap the DEK from any matching slot in `envelope`.
pub fn unwrap_dek_with_password(
    envelope: &KeyEnvelope,
    password: &[u8],
    archive_id: &[u8; 16],
) -> Result<SecretKey256> {
    let mut saw_pw_slot = false;
    for slot in &envelope.slots {
        if let KeySlot::PasswordArgon2id {
            salt,
            mem_kib,
            iterations,
            parallelism,
            wrap_nonce,
            wrapped_dek,
        } = slot
        {
            saw_pw_slot = true;
            let kek = derive_password_kek(password, salt, *mem_kib, *iterations, *parallelism)?;
            let mut aad = Vec::with_capacity(32);
            aad.extend_from_slice(archive_id);
            aad.extend_from_slice(salt);
            if let Ok(plain) = aead_decrypt(
                CipherSuite::XChaCha20Poly1305,
                &kek,
                wrap_nonce,
                wrapped_dek,
                &aad,
            ) {
                let arr: [u8; 32] = plain
                    .try_into()
                    .map_err(|_| CryptoError::AuthenticationFailed)?;
                return Ok(SecretKey256(arr));
            }
        }
    }
    if saw_pw_slot {
        Err(CryptoError::AuthenticationFailed)
    } else {
        Err(CryptoError::NoMatchingSlot)
    }
}

/// Attempt to unwrap the DEK from a hybrid recipient slot.
pub fn unwrap_dek_with_hybrid_key(
    envelope: &KeyEnvelope,
    secret_key: &HybridSecretKey,
    archive_id: &[u8; 16],
) -> Result<SecretKey256> {
    let pub_key = secret_key.public_key()?;
    let my_id = pub_key.key_id();

    let x_sk = X25519StaticSecret::from(secret_key.x25519_sk);
    let dk = DecapsulationKey::<MlKem1024>::new((&secret_key.mlkem_seed).into());

    for slot in &envelope.slots {
        if let KeySlot::HybridPqRecipient {
            recipient_key_id,
            x25519_ephemeral_pk,
            mlkem1024_ciphertext,
            wrap_nonce,
            wrapped_dek,
        } = slot
        {
            if *recipient_key_id != my_id {
                continue;
            }
            let eph_pk = X25519PublicKey::from(*x25519_ephemeral_pk);
            let ss_x = x_sk.diffie_hellman(&eph_pk);

            let ct = ml_kem::Ciphertext::<MlKem1024>::try_from(mlkem1024_ciphertext.as_slice())
                .map_err(|_| CryptoError::InvalidKey("invalid ML-KEM-1024 ct".into()))?;
            let ss_pq = dk.decapsulate(&ct);

            let kek = derive_hybrid_kek(
                ss_pq.as_slice(),
                ss_x.as_bytes(),
                archive_id,
                mlkem1024_ciphertext,
                x25519_ephemeral_pk,
                recipient_key_id,
            )?;

            let mut aad = Vec::with_capacity(16 + 8 + 32);
            aad.extend_from_slice(archive_id);
            aad.extend_from_slice(recipient_key_id);
            aad.extend_from_slice(x25519_ephemeral_pk);

            let plain = aead_decrypt(
                CipherSuite::XChaCha20Poly1305,
                &kek,
                wrap_nonce,
                wrapped_dek,
                &aad,
            )?;
            let arr: [u8; 32] = plain
                .try_into()
                .map_err(|_| CryptoError::AuthenticationFailed)?;
            return Ok(SecretKey256(arr));
        }
    }

    Err(CryptoError::NoMatchingSlot)
}
