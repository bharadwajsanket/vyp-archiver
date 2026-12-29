<div align="center">

<img src="assets/vyp_brand_master.png" alt="VYP Icon" width="112" />

# VYP 3.0

**Powerful underneath. Effortless on the surface.**

A local-first, cross-platform, encrypted archive ecosystem for **macOS** and **Android** — powered by one authoritative **Rust** engine.

[![Version](https://img.shields.io/badge/version-3.5.4-2563eb?style=flat-square)](https://github.com/bharadwajsanket/vyp-archiver/releases)
[![Package ID](https://img.shields.io/badge/id-bharadwaj.vyp.archiver-1e293b?style=flat-square)](https://github.com/bharadwajsanket/vyp-archiver)
[![Core](https://img.shields.io/badge/core-Rust%20%2B%20UniFFI-ea580c?style=flat-square)](crates/)
[![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Android-0f766e?style=flat-square)](apps/)

</div>

---

## Overview

**VYP** (`.vyp`) is a modern, general-purpose encrypted archive container comparable in purpose to `.zip` and `.7z`, built from the ground up for privacy, speed, and zero-cloud cross-device sharing.

- **No accounts, no cloud, no telemetry.** Everything runs locally on your device.
- **One authoritative Rust core.** Format parsing, Zstandard compression, cryptography, and local transfer live in Rust and bind natively to Swift and Kotlin via UniFFI.
- **Cross-platform parity.** Archives created on macOS open natively on Android, and vice versa — with legacy VYP2 read/import support preserved.

---

## Key Capabilities

| Area | Details |
| :--- | :--- |
| **Compression** | Streaming **Zstandard** (levels 1–22, default 3) with automatic `Store` fallback for incompressible media and decompression-bomb protection. |
| **Encryption** | **Argon2id** password key derivation + **XChaCha20-Poly1305** (default) or **AES-256-GCM** authenticated encryption, covering headers, indexes, and notes. |
| **Post-Quantum** | Hybrid recipient encryption combining **X25519** + **NIST FIPS 203 ML-KEM-1024** via transcript-bound HKDF-SHA256. |
| **Integrity** | Per-chunk AEAD authentication and **BLAKE3** digests with transactional atomic writes (failed updates never corrupt existing archives). |
| **QR + Web Portal** | Scan a single Wi-Fi QR code with the VYP Android app (512 KB buffered transfer) **or any phone camera** to open a zero-CDN local Web Portal with `.vyp` download, `.zip` export, and per-file preview. |
| **macOS Native** | SwiftUI + AppKit glassmorphic UI, `.vyp` Finder document association & icon, **Compress to VYP** Finder Quick Action, Quick Look, drag-and-drop, keyboard shortcuts (`⌘F`, `⌘A`, `Delete`), and `.dmg` installer. |
| **Android Native** | Kotlin + Jetpack Compose **Material 3** UI, Storage Access Framework, CameraX + ML Kit QR scanner, single-file Share & Save to Downloads, and adaptive Folded Ribbon V icon. |
| **Archive Notes** | Optional VYP 3.0 TLV metadata notes — encrypted alongside the index when the archive is protected. |

---

## Repository Structure

```text
vyp-archiver/
├── crates/
│   ├── vyp-format/       # VYP 3.0 binary format + VYP2 legacy parser
│   ├── vyp-compression/  # Streaming Zstandard + bomb protection
│   ├── vyp-crypto/       # Argon2id, HKDF, XChaCha20-Poly1305, AES-256-GCM, ML-KEM-1024 + X25519
│   ├── vyp-core/         # Transactional archive engine, ZIP export/import, local QR HTTP portal
│   ├── vyp-ffi/          # UniFFI 0.33 bindings for Swift & Kotlin
│   └── vyp-cli/          # `vypack` command-line utility
├── apps/
│   ├── macos/            # Native SwiftUI macOS application (bharadwaj.vyp.archiver)
│   └── android/          # Native Kotlin + Compose Android application (bharadwaj.vyp.archiver)
├── bindings/             # Generated Swift & Kotlin UniFFI bindings
├── assets/               # Official Folded Ribbon V brand master & DMG background
├── docs/                 # Format spec, security model, architecture, compatibility
├── release/              # Build metadata & SHA-256 checksums
└── scripts/              # macOS .app & .dmg packaging script
```

---

## Documentation

- [VYP 3.0 Format Specification](docs/VYP_FORMAT.md)
- [Security Threat Model & Cryptography](docs/SECURITY.md)
- [Cross-Platform Architecture](docs/ARCHITECTURE.md)
- [VYP2 Legacy Compatibility](docs/COMPATIBILITY.md)
- [Release Build Info & Checksums](release/BUILD_INFO.md)

---

## CLI Usage (`vypack`)

```bash
cargo build --release -p vyp-cli

./target/release/vypack keygen
./target/release/vypack init archive.vyp --password "secret"
./target/release/vypack add ./folder file.txt archive.vyp --password "secret"
./target/release/vypack list archive.vyp --password "secret"
./target/release/vypack test archive.vyp --password "secret"
./target/release/vypack extractall archive.vyp --password "secret" --out ./extracted
./target/release/vypack import-vyp2 old_v2.vyp new_v3.vyp
```

---

## Building & Testing

```bash
# 1. Rust formatting, lints, and full workspace test suite
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 2. Build macOS release app & DMG (Apple Silicon)
cargo build --release -p vyp-ffi
(cd apps/macos && swift build -c release)
./scripts/package_macos.sh

# 3. Build Android release APK (arm64-v8a)
(cd apps/android && gradle assembleRelease)
```

---

## Security & Known Limitations

- **Local Web Portal Transport:** Local Wi-Fi QR sharing serves over LAN HTTP with an unpredictable per-session token and instant teardown on close. Do not use unencrypted HTTP on untrusted public Wi-Fi networks for sensitive plaintext browser previews; download the encrypted `.vyp` container directly instead.
- **macOS Signing:** `VYP.app` and `VYP.dmg` are ad-hoc signed (`codesign --force --deep --sign -`) when built without an Apple Developer ID certificate.
- **Android Signing:** Release builds are signed locally with `apksigner` outside the repository (no keystore secrets are committed).
- **Legacy VYP2 C/Qt Sources:** Preserved in Git history prior to the VYP 3.0 Rust rewrite; VYP2 archives remain readable and importable via `vyp-format` / `import-vyp2`.
