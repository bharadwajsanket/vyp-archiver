# VYP 3.0 Archive Format Specification

**Status:** Normative (v3.0)  
**Magic:** `VYP3` (`0x56 0x59 0x50 0x33`)  
**Byte Order:** Little-endian for all multi-byte integers.  
**Encoding:** UTF-8 for all paths and text metadata.  
**Alignment:** Packed binary encoding with explicit field sizes; no native C struct padding or platform-dependent layout.

---

## 1. High-Level Container Layout

```
+-------------------------------------------------------------------+
| 1. Fixed Header (64 bytes, unencrypted, authenticated as AAD)     |
+-------------------------------------------------------------------+
| 2. Key Envelope Length (u32 LE) + Key Envelope (if encrypted)     |
+-------------------------------------------------------------------+
| 3. Payload Data Region                                            |
|    - Entry 0 chunks: [ChunkHeader | ChunkBytes] * chunk_count     |
|    - Entry 1 chunks: ...                                          |
+-------------------------------------------------------------------+
| 4. Index Envelope (at header.index_offset, header.index_length)   |
|    - Plaintext (with BLAKE3) or AEAD-encrypted Index              |
+-------------------------------------------------------------------+
| 5. Finalization Footer (16 bytes)                                 |
+-------------------------------------------------------------------+
```

---

## 2. Fixed Header (64 bytes)

| Offset | Size | Type | Field | Description |
|--------|------|------|-------|-------------|
| 0 | 4 | `[u8; 4]` | `magic` | Must be `b"VYP3"` (`0x56 0x59 0x50 0x33`) |
| 4 | 2 | `u16` | `format_version` | `3` |
| 6 | 2 | `u16` | `min_reader_version` | `3` |
| 8 | 4 | `u32` | `flags` | Bitfield (see below) |
| 12 | 1 | `u8` | `cipher_suite` | `0` = None, `1` = XChaCha20-Poly1305, `2` = AES-256-GCM |
| 13 | 1 | `u8` | `kdf_id` | `0` = None, `1` = Argon2id |
| 14 | 1 | `u8` | `compression_default` | `0` = Store, `1` = Zstd |
| 15 | 1 | `u8` | `reserved_u8` | Must be `0` |
| 16 | 16 | `[u8; 16]` | `archive_id` | Random 128-bit identifier for domain separation |
| 32 | 8 | `u64` | `index_offset` | Byte offset of the Index Envelope |
| 40 | 8 | `u64` | `index_length` | Byte length of the Index Envelope |
| 48 | 8 | `u64` | `created_unix_ns` | Creation timestamp (ns since Unix epoch) |
| 56 | 8 | `[u8; 8]` | `reserved` | Must be `0` |

### Header `flags` Bitfield
- `0x0001` (`FLAG_ENCRYPTED`): Archive payload and index are encrypted.
- `0x0002` (`FLAG_PASSWORD_SLOT`): At least one Argon2id password slot is present.
- `0x0004` (`FLAG_RECIPIENT_SLOT`): At least one recipient KEM slot is present.
- `0x0008` (`FLAG_FINALIZED`): Archive was cleanly finalized.

---

## 3. Key Envelope

Immediately follows the 64-byte header:
- `key_envelope_len`: `u32` (byte length of the following Key Envelope; `0` when `FLAG_ENCRYPTED` is unset).

When `key_envelope_len > 0`:
- `slot_count`: `u16`
- Repeated `slot_count` times:
  - `slot_type`: `u8`
    - `1` = Password (Argon2id + HKDF-SHA256 + XChaCha20-Poly1305 key wrap)
    - `2` = Hybrid Post-Quantum Recipient (X25519 + ML-KEM-1024 + HKDF-SHA256 + XChaCha20-Poly1305 key wrap)
  - `slot_body_len`: `u32`
  - `slot_body`: `[u8; slot_body_len]`

### Slot Type 1: Password (Argon2id)
| Size | Type | Field |
|------|------|-------|
| 16 | `[u8; 16]` | `salt` |
| 4 | `u32` | `mem_kib` |
| 4 | `u32` | `iterations` |
| 4 | `u32` | `parallelism` |
| 24 | `[u8; 24]` | `wrap_nonce` |
| 48 | `[u8; 48]` | `wrapped_dek` (32-byte DEK + 16-byte Poly1305 tag) |

### Slot Type 2: Hybrid Recipient (X25519 + ML-KEM-1024)
| Size | Type | Field |
|------|------|-------|
| 8 | `[u8; 8]` | `recipient_key_id` (first 8 bytes of `BLAKE3(x25519_pk \|\| mlkem_ek)`) |
| 32 | `[u8; 32]` | `x25519_ephemeral_pk` |
| 1568 | `[u8; 1568]` | `mlkem1024_ciphertext` (FIPS 203) |
| 24 | `[u8; 24]` | `wrap_nonce` |
| 48 | `[u8; 48]` | `wrapped_dek` (32-byte DEK + 16-byte Poly1305 tag) |

---

## 4. Payload Data Region (Streaming Chunks)

Each regular file entry with `chunk_count > 0` consists of `chunk_count` contiguous chunk records starting at `entry.data_offset`.
Default maximum uncompressed chunk size is `1 MiB` (`1,048,576` bytes).

Each chunk record:
| Size | Type | Field | Description |
|------|------|-------|-------------|
| 4 | `u32` | `plain_len` | Uncompressed byte length of this chunk (`<= MAX_CHUNK_SIZE`) |
| 4 | `u32` | `stored_len` | Byte length of `chunk_payload` |
| 1 | `u8` | `chunk_compression` | `0` = Store (raw), `1` = Zstd |
| 1 | `u8` | `chunk_flags` | `0` (reserved) |
| `stored_len` | `[u8]` | `chunk_payload` | Compressed/raw bytes (plaintext) or AEAD ciphertext (`len + 16` tag) |

When encrypted:
- A per-entry subkey is derived: `HKDF-SHA256(ikm=DEK, salt=archive_id, info="vyp3-entry-v1" || entry_id_le)`
- Nonce for chunk `i` is `24` bytes (XChaCha20-Poly1305): `entry_id_le (8B) || chunk_index_le (8B) || domain_tag (8B)` (or 12 bytes for AES-256-GCM: `chunk_index_le (8B) || 0x00000001 (4B)` with per-entry key).
- AAD is `archive_id (16B) || entry_id_le (8B) || chunk_index_le (8B) || plain_len_le (4B) || chunk_compression (1B)`.

---

## 5. Index Envelope

Located at `header.index_offset` with exact byte length `header.index_length`.

- If unencrypted: `index_plaintext || blake3_hash(index_plaintext) (32B)`.
- If encrypted: `index_nonce (24B) || AEAD_Encrypt(index_key, index_nonce, index_plaintext, aad=header_64B)`.

### `index_plaintext` Layout
| Size | Type | Field |
|------|------|-------|
| 8 | `u64` | `entry_count` |
| var | `[IndexEntry]` | `entry_count` entries |
| 2 | `u16` | `archive_ext_len` |
| `archive_ext_len` | `[u8]` | Archive-level TLV extensions |

### `IndexEntry` Layout
| Size | Type | Field |
|------|------|-------|
| 8 | `u64` | `entry_id` |
| 1 | `u8` | `entry_type` (`0` = File, `1` = Directory, `2` = Symlink) |
| 1 | `u8` | `compression` (`0` = Store, `1` = Zstd) |
| 2 | `u16` | `flags` |
| 8 | `u64` | `original_size` |
| 8 | `u64` | `stored_size` |
| 8 | `u64` | `data_offset` |
| 4 | `u32` | `chunk_count` |
| 8 | `i64` | `mtime_unix_ns` |
| 4 | `u32` | `mode` |
| 32 | `[u8; 32]` | `blake3` (BLAKE3 digest of uncompressed file bytes) |
| 2 | `u16` | `path_len` |
| `path_len` | `[u8]` | UTF-8 relative path |
| 2 | `u16` | `ext_len` |
| `ext_len` | `[u8]` | Entry-level TLV extensions |

### TLV Extension Record
| Size | Type | Field |
|------|------|-------|
| 2 | `u16` | `tag` |
| 2 | `u16` | `len` |
| `len` | `[u8]` | `value` |

### Defined Archive-Level TLV Tags
- `0x0001` (`TLV_TAG_ARCHIVE_NOTE`): Optional UTF-8 archive note (max 65,535 bytes). Stored inside `ArchiveIndex.extensions`, so it is BLAKE3-authenticated in plaintext archives and AEAD-encrypted + authenticated in encrypted archives.

---

## 6. Finalization Footer (16 bytes)

Appended immediately after the Index Envelope at EOF:
| Size | Type | Field | Description |
|------|------|-------|-------------|
| 8 | `[u8; 8]` | `footer_magic` | Must be `b"VYP3END\0"` |
| 8 | `u64` | `index_offset_copy` | Must equal `header.index_offset` |

Any archive missing a valid footer or where `index_offset_copy != header.index_offset` is rejected as incomplete or truncated.
