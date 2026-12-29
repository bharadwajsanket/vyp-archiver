//! VYP 3.0 Command-Line Interface (`vypack`).

use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use vyp_core::qr::{QrReassembler, encode_archive_to_qr_chunks};
use vyp_core::{
    AddSource, CreateOptions, OverwritePolicy, UnlockCredential, add_sources,
    collect_directory_sources, create_archive, delete_entries, extract_entries,
    import_vyp2_archive, inspect_archive, list_vyp2_archive, verify_archive,
};
use vyp_crypto::{HybridPublicKey, HybridSecretKey, generate_hybrid_keypair};
use vyp_format::CipherSuite;

fn print_usage() {
    eprintln!(
        "VYP 3.0 Archiver (vypack)
Usage:
  vypack init       <archive.vyp> [--password PW] [--recipient PK] [--cipher xchacha|aes]
  vypack add        <path...> <archive.vyp> [--password PW] [--key SK] [--level 1..22]
  vypack list       <archive.vyp> [--password PW] [--key SK]
  vypack extract    <entry> <archive.vyp> [--out DIR] [--password PW] [--key SK] [--overwrite]
  vypack extractall <archive.vyp> [--out DIR] [--password PW] [--key SK] [--overwrite]
  vypack delete     <entry> <archive.vyp> [--password PW] [--key SK]
  vypack test       <archive.vyp> [--password PW] [--key SK]
  vypack keygen
  vypack import-vyp2 <old.vyp> <new.vyp> [--password PW]
  vypack qr-export  <archive.vyp> [--chunk-bytes 600]
  vypack qr-import  <dest.vyp> <chunk_file_or_stdin>"
    );
}

struct ParsedArgs {
    positional: Vec<String>,
    password: Option<String>,
    secret_key: Option<String>,
    recipients: Vec<String>,
    out_dir: String,
    overwrite: OverwritePolicy,
    level: i32,
    cipher: CipherSuite,
    chunk_bytes: usize,
}

fn parse_flags(args: &[String]) -> Result<ParsedArgs, String> {
    let mut parsed = ParsedArgs {
        positional: Vec::new(),
        password: None,
        secret_key: None,
        recipients: Vec::new(),
        out_dir: ".".to_string(),
        overwrite: OverwritePolicy::Fail,
        level: 3,
        cipher: CipherSuite::XChaCha20Poly1305,
        chunk_bytes: 600,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--password" | "-p" => {
                i += 1;
                parsed.password = Some(args.get(i).ok_or("missing --password value")?.clone());
            }
            "--key" | "-k" => {
                i += 1;
                parsed.secret_key = Some(args.get(i).ok_or("missing --key value")?.clone());
            }
            "--recipient" | "-r" => {
                i += 1;
                parsed
                    .recipients
                    .push(args.get(i).ok_or("missing --recipient value")?.clone());
            }
            "--out" | "-o" => {
                i += 1;
                parsed.out_dir = args.get(i).ok_or("missing --out value")?.clone();
            }
            "--overwrite" => {
                parsed.overwrite = OverwritePolicy::Overwrite;
            }
            "--level" | "-l" => {
                i += 1;
                let v = args.get(i).ok_or("missing --level value")?;
                parsed.level = v.parse().map_err(|_| "invalid --level")?;
            }
            "--cipher" => {
                i += 1;
                let v = args.get(i).ok_or("missing --cipher value")?;
                parsed.cipher = match v.as_str() {
                    "xchacha" => CipherSuite::XChaCha20Poly1305,
                    "aes" => CipherSuite::Aes256Gcm,
                    _ => return Err("unknown cipher (use xchacha or aes)".into()),
                };
            }
            "--chunk-bytes" => {
                i += 1;
                let v = args.get(i).ok_or("missing --chunk-bytes value")?;
                parsed.chunk_bytes = v.parse().map_err(|_| "invalid --chunk-bytes")?;
            }
            other => parsed.positional.push(other.to_string()),
        }
        i += 1;
    }
    Ok(parsed)
}

fn make_cred(p: &ParsedArgs) -> Result<UnlockCredential, String> {
    if let Some(ref sk_s) = p.secret_key {
        let sk = HybridSecretKey::from_encoded_string(sk_s).map_err(|e| e.to_string())?;
        return Ok(UnlockCredential::HybridKey(sk));
    }
    if let Some(ref pw) = p.password {
        return Ok(UnlockCredential::Password(pw.clone()));
    }
    Ok(UnlockCredential::None)
}

fn run() -> Result<(), String> {
    let raw: Vec<String> = env::args().skip(1).collect();
    if raw.is_empty() {
        print_usage();
        return Err(String::new());
    }
    let cmd = raw[0].as_str();
    let p = parse_flags(&raw[1..])?;

    match cmd {
        "keygen" => {
            let (pk, sk) = generate_hybrid_keypair().map_err(|e| e.to_string())?;
            println!("PUBLIC_KEY={}", pk.to_encoded_string());
            println!("SECRET_KEY={}", sk.to_encoded_string());
        }
        "init" => {
            let archive = p.positional.first().ok_or("missing <archive.vyp>")?;
            let mut recs = Vec::new();
            for r in &p.recipients {
                recs.push(HybridPublicKey::from_encoded_string(r).map_err(|e| e.to_string())?);
            }
            let opts = CreateOptions {
                cipher_suite: p.cipher,
                password: p.password,
                recipients: recs,
                compression_level: p.level,
            };
            create_archive(Path::new(archive), &opts).map_err(|e| e.to_string())?;
            println!("Archive created: {archive}");
        }
        "add" => {
            if p.positional.len() < 2 {
                return Err("usage: vypack add <path...> <archive.vyp>".into());
            }
            let archive = p.positional.last().unwrap();
            let cred = make_cred(&p)?;
            let mut sources = Vec::new();
            for item in &p.positional[..p.positional.len() - 1] {
                let path = Path::new(item);
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or("invalid path")?
                    .to_string();
                if path.is_dir() {
                    sources
                        .extend(collect_directory_sources(path, &name).map_err(|e| e.to_string())?);
                } else {
                    sources.push(AddSource::FilePath {
                        disk_path: path.to_path_buf(),
                        archive_path: name,
                    });
                }
            }
            add_sources(Path::new(archive), &cred, &sources, p.level, None, None)
                .map_err(|e| e.to_string())?;
            println!("Added {} source(s) to {archive}", sources.len());
        }
        "list" => {
            let archive = p.positional.first().ok_or("missing <archive.vyp>")?;
            let cred = make_cred(&p)?;
            match inspect_archive(Path::new(archive), &cred) {
                Ok((summary, entries)) => {
                    println!(
                        "VYP3 Archive (encrypted={}, entries={}, original={} B, stored={} B)",
                        summary.encrypted,
                        summary.entry_count,
                        summary.total_original_bytes,
                        summary.total_stored_bytes
                    );
                    for e in entries {
                        println!("  {}  ({} bytes)", e.path, e.original_size);
                    }
                }
                Err(e) => {
                    // Fallback check for VYP2 inspection
                    if let Ok(v2) = list_vyp2_archive(Path::new(archive)) {
                        println!("VYP2 Legacy Archive (read-only, {} entries):", v2.len());
                        for e in v2 {
                            println!("  {}  ({} bytes)", e.path, e.original_size);
                        }
                    } else {
                        return Err(e.to_string());
                    }
                }
            }
        }
        "extract" => {
            if p.positional.len() < 2 {
                return Err("usage: vypack extract <entry> <archive.vyp>".into());
            }
            let entry = &p.positional[0];
            let archive = &p.positional[1];
            let cred = make_cred(&p)?;
            let out = extract_entries(
                Path::new(archive),
                &cred,
                Path::new(&p.out_dir),
                Some(std::slice::from_ref(entry)),
                p.overwrite,
                None,
                None,
            )
            .map_err(|e| e.to_string())?;
            println!("Extracted {} item(s)", out.len());
        }
        "extractall" => {
            let archive = p.positional.first().ok_or("missing <archive.vyp>")?;
            let cred = make_cred(&p)?;
            let out = extract_entries(
                Path::new(archive),
                &cred,
                Path::new(&p.out_dir),
                None,
                p.overwrite,
                None,
                None,
            )
            .map_err(|e| e.to_string())?;
            println!("Extracted {} item(s)", out.len());
        }
        "delete" => {
            if p.positional.len() < 2 {
                return Err("usage: vypack delete <entry> <archive.vyp>".into());
            }
            let entry = p.positional[0].clone();
            let archive = &p.positional[1];
            let cred = make_cred(&p)?;
            let n = delete_entries(Path::new(archive), &cred, &[entry], None)
                .map_err(|e| e.to_string())?;
            println!("Deleted {n} entry(ies)");
        }
        "test" => {
            let archive = p.positional.first().ok_or("missing <archive.vyp>")?;
            let cred = make_cred(&p)?;
            let rep =
                verify_archive(Path::new(archive), &cred, None, None).map_err(|e| e.to_string())?;
            println!("{}", rep.message);
        }
        "import-vyp2" => {
            if p.positional.len() < 2 {
                return Err("usage: vypack import-vyp2 <old.vyp> <new.vyp>".into());
            }
            let opts = CreateOptions {
                cipher_suite: p.cipher,
                password: p.password,
                recipients: Vec::new(),
                compression_level: p.level,
            };
            let n = import_vyp2_archive(
                Path::new(&p.positional[0]),
                Path::new(&p.positional[1]),
                &opts,
                None,
            )
            .map_err(|e| e.to_string())?;
            println!("Imported {n} entries from VYP2 into VYP3");
        }
        "qr-export" => {
            let archive = p.positional.first().ok_or("missing <archive.vyp>")?;
            let data = fs::read(archive).map_err(|e| e.to_string())?;
            let chunks =
                encode_archive_to_qr_chunks(&data, p.chunk_bytes).map_err(|e| e.to_string())?;
            for c in chunks {
                println!("{}", c.text_payload);
            }
        }
        "qr-import" => {
            if p.positional.len() < 2 {
                return Err("usage: vypack qr-import <dest.vyp> <chunks.txt>".into());
            }
            let text = fs::read_to_string(&p.positional[1]).map_err(|e| e.to_string())?;
            let mut rx = QrReassembler::new();
            for line in text.lines() {
                let t = line.trim();
                if !t.is_empty() {
                    rx.ingest(t).map_err(|e| e.to_string())?;
                }
            }
            let bytes = rx.assemble().map_err(|e| e.to_string())?;
            fs::write(&p.positional[0], bytes).map_err(|e| e.to_string())?;
            println!("Reconstructed archive: {}", p.positional[0]);
        }
        _ => {
            print_usage();
            return Err(format!("unknown command '{cmd}'"));
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("error: {msg}");
            }
            ExitCode::FAILURE
        }
    }
}
