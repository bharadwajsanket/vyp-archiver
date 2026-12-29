# VYP Security Architecture & Threat Model

## 1. Cryptographic Primitives

VYP 3.0 uses only standard, peer-reviewed cryptographic constructions implemented by maintained RustCrypto crates:

| Purpose | Primitive | Standard / Crate |
|---------|-----------|------------------|
| Symmetric AEAD | XChaCha20-Poly1305 (default) / AES-256-GCM | `chacha20poly1305`, `aes-gcm` |
| Password KDF | Argon2id (64 MiB, 3 iterations, 1 lane default) | RFC 9106 / `argon2` |
| Key Derivation & Domain Separation | HKDF-SHA256 | RFC 5869 / `hkdf`, `sha2` |
| Classical Key Agreement | X25519 | RFC 7748 / `x25519-dalek` |
| Post-Quantum KEM | ML-KEM-1024 | NIST FIPS 203 / `ml-kem` |
| Content Integrity | BLAKE3 | `blake3` |
| CSPRNG | OS CSPRNG (`getrandom`) | `rand_core` / `getrandom` |
| Secret Zeroization | Memory zeroing on drop | `zeroize` |

---

## 2. Key Hierarchy & Domain Separation

1. **Data Encryption Key (DEK):** Fresh 256-bit random key generated per archive creation via OS CSPRNG.
2. **Key-Wrapping Key (KEK):**
   - **Password Slot:** `KEK = Argon2id(password, 16-byte random salt, m=65536 KiB, t=3, p=1)`.
   - **Hybrid Post-Quantum Slot:**
     - Ephemeral X25519 keypair `(ek_x, pk_x)` -> `ss_x25519 = X25519(ek_x, recipient_pk_x)`
     - ML-KEM-1024 encapsulation against `recipient_mlkem_ek` -> `(ct_pq, ss_pq)`
     - Explicit HKDF-SHA256 combiner bound to both ciphertexts and public keys:
       `KEK = HKDF-SHA256(ikm = ss_pq || ss_x25519, salt = archive_id, info = "vyp3-hybrid-x25519-mlkem1024-v1" || ct_pq || pk_x || recipient_key_id)`
     - Note: Combining `ss_pq || ss_x25519` with transcript binding (`ct_pq || pk_x`) via HKDF-SHA256 follows the standard dual-PRF / transcript-bound hybrid KEM pattern (analogous to X-Wing / IETF hybrid KEM drafts). It is explicitly documented as a custom HKDF-SHA256 combiner over FIPS 203 ML-KEM-1024 and RFC 7748 X25519, not an external standard like X-Wing (which uses ML-KEM-768).
3. **Subkey Separation:**
   - **Index Key:** `HKDF-SHA256(ikm = DEK, salt = archive_id, info = "vyp3-index-v1")`
   - **Per-Entry Key:** `HKDF-SHA256(ikm = DEK, salt = archive_id, info = "vyp3-entry-v1" || entry_id_le)`

---

## 3. Authenticated Metadata & Nonce Discipline

- The 64-byte `Vyp3Header` is passed as Associated Authenticated Data (AAD) when wrapping the DEK and when encrypting the Index Envelope. Any modification to `flags`, `cipher_suite`, `archive_id`, or `index_offset` causes AEAD authentication failure.
- Per-chunk AEAD binds `archive_id || entry_id || chunk_index || plain_len || chunk_compression` as AAD, preventing chunk reordering, truncation, or splicing.
- Because every entry derives a distinct 256-bit key (`entry_key`) and every chunk uses a monotonically increasing `chunk_index` starting at 0, nonces never repeat under the same key.

---

## 4. Archive Safety & Untrusted Input Hardening

Every `.vyp` file is treated as untrusted input:
- **Path Traversal Prevention:** Paths containing `..`, leading `/`, Windows drive prefixes (`C:`), NUL bytes, or backslashes are rejected before extraction or indexing.
- **Symlink Policy:** Symlinks are never automatically created or followed during extraction unless explicitly permitted, and symlink targets are validated not to escape the extraction root.
- **Decompression Bomb Protection:** Both per-chunk `plain_len <= 1 MiB` and total `entry.original_size` are enforced during streaming decompression; streams producing more bytes than declared are aborted immediately.
- **Bounded Allocations:** Header/index lengths and entry counts are validated against file size and configurable memory limits before allocating buffers.
- **Atomic Writes:** Archive creation and modification write to a sibling temporary file, flush/sync, and atomically rename, preserving the original archive on any failure or cancellation.
- **No Partial Plaintext Leakage:** On AEAD authentication failure or BLAKE3 mismatch, partially written extracted files are deleted and an error is returned.

---

## 5. Threat Model & Known Limitations

- **In Scope:** Confidentiality and integrity of archived files and index metadata (including TLV Archive Notes) against offline attackers; tamper detection for headers, indexes, and chunks; safe handling of maliciously crafted archives.
- **LAN Web Portal Transport:** Local Wi-Fi QR sharing uses HTTP over LAN protected by a 128-bit random session token and 15-minute TTL. Encrypted archives never expose filenames or contents before `POST /<token>/unlock` authentication. However, ordinary HTTP does not provide transport confidentiality on untrusted networks; users are explicitly warned to unlock encrypted archives in the browser only on trusted private Wi-Fi networks.
- **Out of Scope:** Side-channel attacks on compromised host OS; keyloggers or memory-scraping malware while the archive is unlocked; traffic analysis of total archive size or chunk count.
- **Sovereign Limitations:** VYP 3.0 does not currently embed asymmetric sender signatures (ML-DSA); integrity is symmetric/authenticated (AEAD + BLAKE3).
