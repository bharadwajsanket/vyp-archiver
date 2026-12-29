# VYP Ecosystem Architecture

## 1. Three-Layer Design

```
+-----------------------------------------------------------------------+
|                    Native Applications                                |
|  macOS (SwiftUI + AppKit)            Android (Kotlin + Compose M3)    |
+-----------------------------------+-----------------------------------+
                                    |
                          UniFFI Bindings (Swift / Kotlin)
                                    |
+-----------------------------------v-----------------------------------+
|                         vyp-ffi (cdylib / staticlib)                  |
+-----------------------------------------------------------------------+
|                         vyp-core (Archive & QR Engine)                |
|   +-----------------+   +-------------------+   +-----------------+   |
|   |   vyp-format    |   |  vyp-compression  |   |   vyp-crypto    |   |
|   | VYP3 & VYP2 I/O |   |  Streaming Zstd   |   | AEAD/KDF/ML-KEM |   |
|   +-----------------+   +-------------------+   +-----------------+   |
+-----------------------------------------------------------------------+
```

## 2. Crate Responsibilities

- **`crates/vyp-format`**: Pure binary serialization/deserialization for VYP 3.0 headers, key envelopes, chunk headers, index envelopes, footers, TLV extensions, and legacy VYP2 read/import support. Fuzz-friendly, zero `unsafe`, bounded allocations.
- **`crates/vyp-compression`**: Streaming Zstandard compression and decompression with configurable levels (1–22, default 3), store-if-incompressible heuristic, cancellation flags, and decompression-bomb bounds.
- **`crates/vyp-crypto`**: Argon2id KDF, HKDF-SHA256 subkey derivation, XChaCha20-Poly1305 & AES-256-GCM AEAD, X25519 + FIPS 203 ML-KEM-1024 hybrid recipient encryption, BLAKE3 hashing, and `Zeroize` key wrappers.
- **`crates/vyp-core`**: High-level transactional archive API (`create`, `open`, `list`, `add`, `extract`, `extract_all`, `delete`, `verify`, `import_vyp2`), path safety validation, atomic temp-file writes, progress/cancellation callbacks, and the **QR multi-part transport protocol** (`vyp::qr`).
- **`crates/vyp-ffi`**: UniFFI proc-macro interface exposing archive operations, recipient key generation, verification, and QR chunk encoding/decoding to Swift and Kotlin.
- **`crates/vyp-cli`**: Command-line interface (`vypack`) supporting all VYP 3.0 operations, VYP2 import, QR export/import, key management, and benchmarks.

## 3. Local QR Sharing & VYP Web Portal (`vyp::transfer`)

In addition to offline chunked `VYPQ1:` QR codes (for small payloads `<= 1.8 KB`), VYP 3.0 includes an ephemeral LAN HTTP server (`LocalTransferServer`):
- **Single-QR URL:** `http://<lan-ip>:<port>/<128-bit-token>/` (15-minute default TTL).
- **Native VYP Receiver:** Requests `/<token>/raw` with `1 MiB` server / `512 KB` client buffers, live speed (`MB/s`), cancellation, and integrity verification.
- **Zero-Dependency Web Portal:** Normal phone cameras open a self-contained HTML5/CSS/JS portal (zero external CDNs) supporting **Download `.vyp`**, **Download All as `.zip`** (streamed on the fly), individual file **Preview** (images, video, audio, PDF, plain text) and **Download**, and password-gated unlock for encrypted archives.
- **Instant Teardown:** Closing the sharing sheet sets `shutdown`, calls `TcpStream::shutdown(Shutdown::Both)` on all active connections, and joins all worker threads.

QR sharing splits any `.vyp` archive (encrypted or plaintext) into self-describing chunks:
- Binary frame encoded as Base45 or Base64URL (`VYPQ1:` URI-safe prefix so standard phone cameras recognize it as VYP QR data).
- Each chunk carries:
  - `version` (1 byte)
  - `session_id` (8 bytes, derived from archive BLAKE3)
  - `chunk_index` (u32)
  - `total_chunks` (u32)
  - `total_bytes` (u64)
  - `chunk_crc32c` / `blake3_short` (8 bytes)
  - `payload` (bounded bytes, e.g. 512–900 bytes per QR code for reliable scanning)
- Reassembly validates session ID, deduplicates chunks, supports out-of-order import, tracks missing indices, verifies reconstructed archive BLAKE3 and full VYP3 structural/cryptographic integrity before accepting.
