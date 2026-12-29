use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use tempfile::TempDir;
use vyp_compression::{compress_chunk, decompress_chunk};
use vyp_core::qr::{IngestStatus, QrError, QrReassembler, encode_archive_to_qr_chunks};
use vyp_core::transfer::{LocalTransferServer, SingleQrOutcome, prepare_single_qr};
use vyp_core::{
    AddSource, CreateOptions, OverwritePolicy, UnlockCredential, VypError, add_sources,
    collect_directory_sources, create_archive, delete_entries, export_to_zip, extract_entries,
    import_vyp2_archive, import_zip, inspect_archive, list_vyp2_archive, read_entry_bytes,
    recompress_archive, rekey_archive, set_archive_note, verify_archive,
};
use vyp_crypto::generate_hybrid_keypair;
use vyp_format::{
    ArchiveIndex, CipherSuite, CompressionMethod, VYP3_HEADER_SIZE, Vyp3Header,
    normalize_archive_path, validate_archive_path,
};

#[test]
fn format_empty_archive_and_empty_file() {
    let dir = TempDir::new().unwrap();
    let arch = dir.path().join("empty.vyp");
    create_archive(&arch, &CreateOptions::default()).unwrap();

    let (sum, entries) = inspect_archive(&arch, &UnlockCredential::None).unwrap();
    assert_eq!(sum.entry_count, 0);
    assert!(!sum.encrypted);
    assert!(entries.is_empty());

    let rep = verify_archive(&arch, &UnlockCredential::None, None, None).unwrap();
    assert!(rep.ok);

    // Add empty file
    add_sources(
        &arch,
        &UnlockCredential::None,
        &[AddSource::Bytes {
            archive_path: "empty.txt".into(),
            data: Vec::new(),
        }],
        3,
        None,
        None,
    )
    .unwrap();

    let out_dir = dir.path().join("out");
    extract_entries(
        &arch,
        &UnlockCredential::None,
        &out_dir,
        None,
        OverwritePolicy::Fail,
        None,
        None,
    )
    .unwrap();
    let extracted = fs::read(out_dir.join("empty.txt")).unwrap();
    assert!(extracted.is_empty());
}

#[test]
fn format_nested_unicode_and_duplicate_basenames() {
    let dir = TempDir::new().unwrap();
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("a/sub")).unwrap();
    fs::create_dir_all(src.join("b/sub")).unwrap();
    fs::write(src.join("a/sub/notes.txt"), b"alpha").unwrap();
    fs::write(src.join("b/sub/notes.txt"), b"beta").unwrap();
    fs::write(src.join("a/日本語_🚀.txt"), "こんにちは".as_bytes()).unwrap();

    let arch = dir.path().join("nested.vyp");
    create_archive(&arch, &CreateOptions::default()).unwrap();
    let sources = collect_directory_sources(&src, "root").unwrap();
    add_sources(&arch, &UnlockCredential::None, &sources, 3, None, None).unwrap();

    let (sum, entries) = inspect_archive(&arch, &UnlockCredential::None).unwrap();
    assert!(sum.entry_count >= 5);
    assert!(entries.iter().any(|e| e.path == "root/a/sub/notes.txt"));
    assert!(entries.iter().any(|e| e.path == "root/b/sub/notes.txt"));
    assert!(entries.iter().any(|e| e.path == "root/a/日本語_🚀.txt"));

    let out = dir.path().join("out");
    extract_entries(
        &arch,
        &UnlockCredential::None,
        &out,
        None,
        OverwritePolicy::Fail,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        fs::read(out.join("root/a/sub/notes.txt")).unwrap(),
        b"alpha"
    );
    assert_eq!(fs::read(out.join("root/b/sub/notes.txt")).unwrap(), b"beta");
    assert_eq!(
        fs::read_to_string(out.join("root/a/日本語_🚀.txt")).unwrap(),
        "こんにちは"
    );
}

#[test]
fn format_many_small_files_over_1024_limit() {
    let dir = TempDir::new().unwrap();
    let arch = dir.path().join("many.vyp");
    create_archive(&arch, &CreateOptions::default()).unwrap();

    let sources: Vec<AddSource> = (0..1200)
        .map(|i| AddSource::Bytes {
            archive_path: format!("dir_{}/file_{i:04}.txt", i / 100),
            data: format!("payload-{i}").into_bytes(),
        })
        .collect();

    add_sources(&arch, &UnlockCredential::None, &sources, 3, None, None).unwrap();
    let (sum, _) = inspect_archive(&arch, &UnlockCredential::None).unwrap();
    assert_eq!(sum.entry_count, 1200);
    let rep = verify_archive(&arch, &UnlockCredential::None, None, None).unwrap();
    assert!(rep.ok);
    assert_eq!(rep.checked_entries, 1200);
}

#[test]
fn format_large_multichunk_streaming_and_delete() {
    let dir = TempDir::new().unwrap();
    let arch = dir.path().join("large.vyp");
    create_archive(&arch, &CreateOptions::default()).unwrap();

    // 2.6 MiB compressible + pseudo-random mix (> 2 chunks of 1 MiB)
    let mut big = vec![0x41u8; 2_600_000];
    for (i, b) in big.iter_mut().enumerate() {
        if i % 97 == 0 {
            *b = (i & 0xff) as u8;
        }
    }

    add_sources(
        &arch,
        &UnlockCredential::None,
        &[
            AddSource::Bytes {
                archive_path: "big.bin".into(),
                data: big.clone(),
            },
            AddSource::Bytes {
                archive_path: "keep.txt".into(),
                data: b"keep me".to_vec(),
            },
        ],
        3,
        None,
        None,
    )
    .unwrap();

    let read_back = read_entry_bytes(&arch, &UnlockCredential::None, "big.bin", 4_000_000).unwrap();
    assert_eq!(read_back, big);

    let deleted =
        delete_entries(&arch, &UnlockCredential::None, &["big.bin".into()], None).unwrap();
    assert_eq!(deleted, 1);

    let (sum, entries) = inspect_archive(&arch, &UnlockCredential::None).unwrap();
    assert_eq!(sum.entry_count, 1);
    assert_eq!(entries[0].path, "keep.txt");
    assert!(
        verify_archive(&arch, &UnlockCredential::None, None, None)
            .unwrap()
            .ok
    );
}

#[test]
fn compression_incompressible_and_bomb_protection() {
    // Pseudo-random incompressible bytes should fall back to Store
    let mut data = vec![0u8; 8192];
    let mut state = 0x1234_5678_9abc_def0u64;
    for b in &mut data {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *b = (state & 0xff) as u8;
    }
    let (out, method) = compress_chunk(&data, 3).unwrap();
    assert_eq!(method, CompressionMethod::Store);
    assert_eq!(out, data);

    // Decompression bomb: valid zstd frame of 100KB zeros, but caller expects only 1024 bytes
    let zeros = vec![0u8; 100_000];
    let (zbytes, zmethod) = compress_chunk(&zeros, 3).unwrap();
    assert_eq!(zmethod, CompressionMethod::Zstd);
    let err = decompress_chunk(&zbytes, 1024, CompressionMethod::Zstd).unwrap_err();
    assert!(err.to_string().contains("mismatch") || err.to_string().contains("bomb"));
}

#[test]
fn security_password_and_hybrid_pq_encryption_and_tampering() {
    let dir = TempDir::new().unwrap();
    let arch = dir.path().join("secret.vyp");
    let (pk, sk) = generate_hybrid_keypair().unwrap();

    let opts = CreateOptions {
        cipher_suite: CipherSuite::XChaCha20Poly1305,
        password: Some("correct-horse-battery-staple".into()),
        recipients: vec![pk.clone()],
        compression_level: 3,
    };
    create_archive(&arch, &opts).unwrap();
    add_sources(
        &arch,
        &UnlockCredential::Password("correct-horse-battery-staple".into()),
        &[AddSource::Bytes {
            archive_path: "top_secret.txt".into(),
            data: b"post-quantum protected payload".to_vec(),
        }],
        3,
        None,
        None,
    )
    .unwrap();

    // Unlock with hybrid PQ key
    let got = read_entry_bytes(
        &arch,
        &UnlockCredential::HybridKey(sk.clone()),
        "top_secret.txt",
        1024,
    )
    .unwrap();
    assert_eq!(got, b"post-quantum protected payload");

    // Wrong password rejected
    assert!(matches!(
        inspect_archive(&arch, &UnlockCredential::Password("wrong-pw".into())),
        Err(VypError::Crypto(_))
    ));

    // Wrong recipient key rejected
    let (_pk2, sk2) = generate_hybrid_keypair().unwrap();
    assert!(matches!(
        inspect_archive(&arch, &UnlockCredential::HybridKey(sk2)),
        Err(VypError::Crypto(_))
    ));

    // Tamper with a byte in the header -> AAD mismatch on index!
    let mut raw = fs::read(&arch).unwrap();
    raw[56] ^= 0x01; // flip reserved header byte
    let tampered = dir.path().join("tampered.vyp");
    fs::write(&tampered, &raw).unwrap();
    assert!(
        inspect_archive(
            &tampered,
            &UnlockCredential::Password("correct-horse-battery-staple".into())
        )
        .is_err()
    );

    // Truncated archive rejected
    let truncated = dir.path().join("truncated.vyp");
    fs::write(&truncated, &raw[..raw.len() - 5]).unwrap();
    assert!(
        inspect_archive(
            &truncated,
            &UnlockCredential::Password("correct-horse-battery-staple".into())
        )
        .is_err()
    );
}

#[test]
fn security_aes256gcm_mode() {
    let dir = TempDir::new().unwrap();
    let arch = dir.path().join("aes.vyp");
    let opts = CreateOptions {
        cipher_suite: CipherSuite::Aes256Gcm,
        password: Some("aes-pw".into()),
        recipients: Vec::new(),
        compression_level: 3,
    };
    create_archive(&arch, &opts).unwrap();
    add_sources(
        &arch,
        &UnlockCredential::Password("aes-pw".into()),
        &[AddSource::Bytes {
            archive_path: "doc.txt".into(),
            data: b"aes-256-gcm test".to_vec(),
        }],
        3,
        None,
        None,
    )
    .unwrap();
    assert!(
        verify_archive(
            &arch,
            &UnlockCredential::Password("aes-pw".into()),
            None,
            None
        )
        .unwrap()
        .ok
    );
}

#[test]
fn security_path_traversal_and_malformed_inputs() {
    for bad in [
        "../etc/passwd",
        "/etc/passwd",
        "a/../../b",
        "C:\\Windows\\system32",
        "foo\0bar",
        ".",
        "..",
        "",
    ] {
        assert!(validate_archive_path(bad).is_err(), "should reject {bad:?}");
    }
    assert!(normalize_archive_path("../evil").is_err());

    // Fuzz-style malformed index/header inputs
    assert!(Vyp3Header::decode(&[0u8; VYP3_HEADER_SIZE]).is_err());
    assert!(ArchiveIndex::decode(&[]).is_err());
    let mut bad_count = vec![0xffu8; 16];
    bad_count[0..8].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(ArchiveIndex::decode(&bad_count).is_err());
}

#[test]
fn safety_overwrite_and_cancellation() {
    let dir = TempDir::new().unwrap();
    let arch = dir.path().join("ow.vyp");
    create_archive(&arch, &CreateOptions::default()).unwrap();
    add_sources(
        &arch,
        &UnlockCredential::None,
        &[AddSource::Bytes {
            archive_path: "file.txt".into(),
            data: b"new".to_vec(),
        }],
        3,
        None,
        None,
    )
    .unwrap();

    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("file.txt"), b"existing").unwrap();

    // Fail policy protects existing file
    assert!(matches!(
        extract_entries(
            &arch,
            &UnlockCredential::None,
            &out,
            None,
            OverwritePolicy::Fail,
            None,
            None
        ),
        Err(VypError::DestinationExists(_))
    ));
    assert_eq!(fs::read(out.join("file.txt")).unwrap(), b"existing");

    // Cancellation stops cleanly without corrupting archive
    let cancel = AtomicBool::new(true);
    let res = add_sources(
        &arch,
        &UnlockCredential::None,
        &[AddSource::Bytes {
            archive_path: "second.txt".into(),
            data: b"2".to_vec(),
        }],
        3,
        Some(&cancel),
        None,
    );
    assert!(matches!(res, Err(VypError::Cancelled)));
    cancel.store(false, Ordering::Relaxed);
    let (sum, _) = inspect_archive(&arch, &UnlockCredential::None).unwrap();
    assert_eq!(sum.entry_count, 1);
}

#[test]
fn qr_multipart_out_of_order_and_corruption() {
    let dir = TempDir::new().unwrap();
    let arch = dir.path().join("qr.vyp");
    create_archive(
        &arch,
        &CreateOptions {
            cipher_suite: CipherSuite::XChaCha20Poly1305,
            password: Some("qr-pass".into()),
            recipients: Vec::new(),
            compression_level: 3,
        },
    )
    .unwrap();
    add_sources(
        &arch,
        &UnlockCredential::Password("qr-pass".into()),
        &[AddSource::Bytes {
            archive_path: "hello.txt".into(),
            data: vec![b'Z'; 3000],
        }],
        3,
        None,
        None,
    )
    .unwrap();

    let raw = fs::read(&arch).unwrap();
    let chunks = encode_archive_to_qr_chunks(&raw, 200).unwrap();
    assert!(chunks.len() >= 2);

    let mut rx = QrReassembler::new();
    // Feed in reverse order + duplicate
    for c in chunks.iter().rev() {
        assert_eq!(rx.ingest(&c.text_payload).unwrap(), IngestStatus::Added);
    }
    assert_eq!(
        rx.ingest(&chunks[0].text_payload).unwrap(),
        IngestStatus::Duplicate
    );
    assert!(rx.is_complete());
    assert!(rx.missing_indices().is_empty());

    let reconstructed = rx.assemble().unwrap();
    assert_eq!(reconstructed, raw);

    // Corrupted QR chunk rejected
    let mut bad_payload = chunks[0].text_payload.clone();
    let last = bad_payload.pop().unwrap();
    bad_payload.push(if last == 'A' { 'B' } else { 'A' });
    let mut rx2 = QrReassembler::new();
    assert!(matches!(
        rx2.ingest(&bad_payload),
        Err(QrError::ChecksumMismatch | QrError::InvalidFormat)
    ));
}

#[test]
fn vyp2_legacy_compatibility_and_import() {
    let dir = TempDir::new().unwrap();
    let vyp2_path = dir.path().join("legacy_v2.vyp");

    // Construct an exact VYP2 binary matching C VypHeader (16B) + VypFileEntry (32B w/ 6B pad)
    let payload_plain =
        b"Hello from VYP2 legacy archive! Repeated for zstd compression. ".repeat(4);
    let (compressed, method) = compress_chunk(&payload_plain, 3).unwrap();
    assert_eq!(method, CompressionMethod::Zstd);

    let mut buf = Vec::new();
    // VypHeader: magic[4], version u32, index_offset u64
    buf.extend_from_slice(b"VYP2");
    buf.extend_from_slice(&2u32.to_le_bytes());
    let data_offset = 16u64;
    let index_offset = data_offset + compressed.len() as u64;
    buf.extend_from_slice(&index_offset.to_le_bytes());
    buf.extend_from_slice(&compressed);

    // Index: count u64
    buf.extend_from_slice(&1u64.to_le_bytes());
    let name = b"legacy.txt";
    // VypFileEntry (32 bytes)
    buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
    buf.extend_from_slice(&[0u8; 6]); // 6 bytes C struct padding
    buf.extend_from_slice(&data_offset.to_le_bytes());
    buf.extend_from_slice(&(compressed.len() as u64).to_le_bytes());
    buf.extend_from_slice(&(payload_plain.len() as u64).to_le_bytes());
    buf.extend_from_slice(name);

    let mut f = fs::File::create(&vyp2_path).unwrap();
    f.write_all(&buf).unwrap();

    let listed = list_vyp2_archive(&vyp2_path).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].path, "legacy.txt");

    let vyp3_path = dir.path().join("migrated_v3.vyp");
    let imported =
        import_vyp2_archive(&vyp2_path, &vyp3_path, &CreateOptions::default(), None).unwrap();
    assert_eq!(imported, 1);

    let got = read_entry_bytes(&vyp3_path, &UnlockCredential::None, "legacy.txt", 4096).unwrap();
    assert_eq!(got.as_slice(), payload_plain.as_slice());
    assert!(Path::new(&vyp2_path).exists()); // original VYP2 untouched
}

#[test]
fn zip_export_import_recompress_and_single_qr_check() {
    let dir = TempDir::new().unwrap();
    let arch = dir.path().join("src.vyp");
    let opts = CreateOptions {
        cipher_suite: CipherSuite::XChaCha20Poly1305,
        password: Some("zip-pw".into()),
        recipients: Vec::new(),
        compression_level: 1,
    };
    create_archive(&arch, &opts).unwrap();
    let big_text = "VYP ultra compression test line!\n".repeat(400);
    add_sources(
        &arch,
        &UnlockCredential::Password("zip-pw".into()),
        &[AddSource::Bytes {
            archive_path: "docs/readme.txt".into(),
            data: big_text.as_bytes().to_vec(),
        }],
        1,
        None,
        None,
    )
    .unwrap();

    // Recompress at Ultra (19)
    recompress_archive(
        &arch,
        &UnlockCredential::Password("zip-pw".into()),
        19,
        None,
        None,
    )
    .unwrap();
    assert!(
        verify_archive(
            &arch,
            &UnlockCredential::Password("zip-pw".into()),
            None,
            None
        )
        .unwrap()
        .ok
    );

    // Export to .zip and import back to .vyp
    let zip_path = dir.path().join("exported.zip");
    let exported = export_to_zip(
        &arch,
        &UnlockCredential::Password("zip-pw".into()),
        &zip_path,
        None,
        None,
    )
    .unwrap();
    assert_eq!(exported, 1);

    let reimported = dir.path().join("reimported.vyp");
    let imported = import_zip(&zip_path, &reimported, &CreateOptions::default(), None).unwrap();
    assert_eq!(imported, 1);
    let got = read_entry_bytes(
        &reimported,
        &UnlockCredential::None,
        "docs/readme.txt",
        100_000,
    )
    .unwrap();
    assert_eq!(got, big_text.as_bytes());

    // Single-QR gentle check: small archive fits; large archive returns TooLarge gently
    let small = dir.path().join("small.vyp");
    create_archive(&small, &CreateOptions::default()).unwrap();
    add_sources(
        &small,
        &UnlockCredential::None,
        &[AddSource::Bytes {
            archive_path: "hi.txt".into(),
            data: b"hello".to_vec(),
        }],
        3,
        None,
        None,
    )
    .unwrap();
    assert!(matches!(
        prepare_single_qr(&small).unwrap(),
        SingleQrOutcome::Ready { .. }
    ));

    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let large_rand: Vec<u8> = (0..5000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state & 0xff) as u8
        })
        .collect();
    let large = dir.path().join("large_qr.vyp");
    create_archive(&large, &CreateOptions::default()).unwrap();
    add_sources(
        &large,
        &UnlockCredential::None,
        &[AddSource::Bytes {
            archive_path: "blob.bin".into(),
            data: large_rand,
        }],
        3,
        None,
        None,
    )
    .unwrap();
    assert!(matches!(
        prepare_single_qr(&large).unwrap(),
        SingleQrOutcome::TooLarge { .. }
    ));

    // LocalTransferServer starts and stops cleanly
    let mut srv = LocalTransferServer::start(&small).unwrap();
    assert!(srv.url.starts_with("http://"));
    assert_eq!(srv.download_count(), 0);
    srv.stop();

    // Post-creation encryption + Archive Notes (TLV 0x0001)
    rekey_archive(
        &small,
        &UnlockCredential::None,
        &CreateOptions {
            cipher_suite: CipherSuite::XChaCha20Poly1305,
            password: Some("added-later".into()),
            recipients: Vec::new(),
            compression_level: 3,
        },
        None,
        None,
    )
    .unwrap();
    assert!(inspect_archive(&small, &UnlockCredential::None).is_err());
    set_archive_note(
        &small,
        &UnlockCredential::Password("added-later".into()),
        Some("Confidential 🚀"),
    )
    .unwrap();
    let (sum, _) =
        inspect_archive(&small, &UnlockCredential::Password("added-later".into())).unwrap();
    assert_eq!(sum.note.as_deref(), Some("Confidential 🚀"));
    assert!(
        verify_archive(
            &small,
            &UnlockCredential::Password("added-later".into()),
            None,
            None
        )
        .unwrap()
        .ok
    );

    // Web Portal & instant shutdown test on encrypted archive
    let mut enc_srv = LocalTransferServer::start(&small).unwrap();
    let addr = enc_srv
        .url
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_string();
    let path_only = format!("/{}", enc_srv.url.splitn(4, '/').nth(3).unwrap());
    let mut tcp = std::net::TcpStream::connect(&addr).unwrap();
    use std::io::{Read as _, Write as _};
    let req = format!("GET {path_only} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    tcp.write_all(req.as_bytes()).unwrap();
    let mut html_resp = String::new();
    tcp.read_to_string(&mut html_resp).unwrap();
    assert!(html_resp.contains("Encrypted Archive"));
    assert!(!html_resp.contains("hi.txt")); // Never leak filenames before unlock

    let t0 = std::time::Instant::now();
    enc_srv.stop();
    assert!(t0.elapsed() < std::time::Duration::from_millis(500));
}
