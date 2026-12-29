# VYP 3.0 Release Build Information

- **Version:** `3.5.4`
- **Package Identifier:** `bharadwaj.vyp.archiver`
- **Repository:** `https://github.com/bharadwajsanket/vyp-archiver`
- **Build Date:** `2026-12-29`
- **Base Git Commit:** `7579f01`
- **Rust Toolchain:** `rustc 1.100.1` (`2026-11-25`), `cargo 1.100.1`
- **Swift Toolchain:** `Apple Swift 6.4.4` (`arm64-apple-macosx27.3.0`)
- **Android Toolchain:** `Gradle 8.11.1`, `OpenJDK 17.0.21`, `Android SDK 35`, `NDK 28.2.13676358`

## Supported Architectures
- **macOS:** `arm64` (Apple Silicon, macOS 14.0+)
- **Android:** `arm64-v8a` (Android 8.0 / API 26+)

## Signing Status
- **macOS (`VYP.app`, `VYP.dmg`):** Ad-hoc signed (`codesign --force --deep --sign -`). Not Developer ID signed or notarized (no Developer ID certificate configured).
- **Android (`VYP-android.apk`):** Signed with local release keystore (`~/vyp-release.jks`, alias `vyp`, SHA-256 `add8d716ffcd4b4c9bd01843c22877a5e12a3601397261fe68ce638770eef768`) via `apksigner`. Verified with `apksigner verify --print-certs`. No signing keystore is embedded in the repository.

## Artifact Sizes
- `release/VYP.app`: `6.4 MB`
- `release/VYP.dmg`: `9.5 MB` (`9,978,951` bytes)
- `release/VYP-android.apk`: `10 MB` (`10,279,679` bytes)

## Test Results
- `cargo fmt --all -- --check`: passed
- `cargo clippy --workspace --all-targets -- -D warnings`: passed
- `cargo test --workspace`: **12/12** comprehensive integration & security tests passed (format, streaming, >1,024 files, Unicode, nested dirs, Zstd & bomb protection, Argon2id + XChaCha20-Poly1305 + AES-256-GCM + ML-KEM-1024/X25519 hybrid PQ, tampering, path traversal, overwrite protection, cancellation, QR multi-part out-of-order & corruption, ZIP export/import/recompress, VYP2 compatibility & import).
- macOS package verification: `defaults read .../VYP.app/Contents/Info.plist CFBundleIdentifier` == `bharadwaj.vyp.archiver`
- Android APK verification: `aapt2 dump badging release/VYP-android.apk` == `package: name='bharadwaj.vyp.archiver' versionCode='354' versionName='3.5.4'`

## Known Limitations
- macOS `.app` and `.dmg` are ad-hoc signed rather than Apple Developer ID signed/notarized (no Developer ID identity installed).
- Android physical device (`35261FDH20068X`) received a clean fresh install of `release/VYP-android.apk` without launching so the user can manually test first-launch onboarding, permissions, and UI flows.
- Legacy C sources (`src/`, `include/`, `gui/`, `Makefile`) are preserved in the repository and Git history; `vyp2` read/import compatibility is provided in Rust.
