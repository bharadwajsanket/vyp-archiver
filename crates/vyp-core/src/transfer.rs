//! Single-QR capacity check, instant-shutdown LAN server, and VYP Web Portal.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::qr::{QrMatrix, encode_archive_to_qr_chunks, render_qr_matrix};
use crate::{
    OverwritePolicy, Result, UnlockCredential, VypError, export_to_zip, extract_entries,
    inspect_archive,
};
use vyp_crypto::fill_random;
use vyp_format::{EntryType, Vyp3Header};

/// Practical upper bound (~1.8 KB) for a single, reliably scannable standard QR code.
pub const SINGLE_QR_MAX_BYTES: u64 = 1800;
/// Default LAN sharing session lifetime (15 minutes).
pub const DEFAULT_SESSION_TTL_SECS: u64 = 900;

pub enum SingleQrOutcome {
    Ready {
        text_payload: String,
        matrix: QrMatrix,
    },
    TooLarge {
        archive_bytes: u64,
        max_bytes: u64,
    },
}

/// Checks if an archive fits in a single standard QR code. Returns a gentle
/// `TooLarge` outcome instead of failing if it exceeds `SINGLE_QR_MAX_BYTES`.
pub fn prepare_single_qr(archive_path: &Path) -> Result<SingleQrOutcome> {
    let meta = fs::metadata(archive_path)?;
    let size = meta.len();
    if size == 0 || size > SINGLE_QR_MAX_BYTES {
        return Ok(SingleQrOutcome::TooLarge {
            archive_bytes: size,
            max_bytes: SINGLE_QR_MAX_BYTES,
        });
    }
    let bytes = fs::read(archive_path)?;
    let chunks = encode_archive_to_qr_chunks(&bytes, SINGLE_QR_MAX_BYTES as usize)?;
    if chunks.len() != 1 {
        return Ok(SingleQrOutcome::TooLarge {
            archive_bytes: size,
            max_bytes: SINGLE_QR_MAX_BYTES,
        });
    }
    let payload = chunks.into_iter().next().unwrap().text_payload;
    let matrix = render_qr_matrix(&payload)?;
    Ok(SingleQrOutcome::Ready {
        text_payload: payload,
        matrix,
    })
}

fn detect_lan_ip() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
        && sock.connect("1.1.1.1:80").is_ok()
        && let Ok(addr) = sock.local_addr()
    {
        let ip = addr.ip();
        if !ip.is_loopback() {
            return ip.to_string();
        }
    }
    "127.0.0.1".to_string()
}

struct SessionState {
    archive_path: PathBuf,
    file_name: String,
    token: String,
    is_encrypted: bool,
    unlocked_password: Mutex<Option<String>>,
    expires_at: Instant,
    downloads: AtomicU64,
    bytes_sent: AtomicU64,
    active_connections: AtomicU64,
    next_stream_id: AtomicU64,
    shutdown: AtomicBool,
    active_streams: Mutex<std::collections::HashMap<u64, TcpStream>>,
}

impl SessionState {
    fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }

    fn register_stream(&self, stream: &TcpStream) -> Option<u64> {
        let id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(cloned) = stream.try_clone()
            && let Ok(mut map) = self.active_streams.lock()
        {
            map.insert(id, cloned);
            return Some(id);
        }
        None
    }

    fn unregister_stream(&self, id: u64) {
        if let Ok(mut map) = self.active_streams.lock() {
            map.remove(&id);
        }
    }

    fn shutdown_all_streams(&self) {
        if let Ok(mut map) = self.active_streams.lock() {
            for (_, s) in map.drain() {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }
}

/// Ephemeral local-network HTTP server for 1-QR archive sharing & Web Portal.
pub struct LocalTransferServer {
    pub url: String,
    pub raw_url: String,
    pub qr_matrix: QrMatrix,
    pub expires_in_secs: u64,
    state: Arc<SessionState>,
    accept_handle: Option<JoinHandle<()>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl LocalTransferServer {
    pub fn start(archive_path: &Path) -> Result<Self> {
        Self::start_with_ttl(archive_path, DEFAULT_SESSION_TTL_SECS)
    }

    pub fn start_with_ttl(archive_path: &Path, ttl_secs: u64) -> Result<Self> {
        if !archive_path.is_file() {
            return Err(VypError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "archive not found",
            )));
        }

        // Check header encryption flag without requiring credentials
        let is_encrypted = {
            let mut f = File::open(archive_path)?;
            let hdr = Vyp3Header::read_from(&mut f)?;
            hdr.is_encrypted()
        };

        let listener = TcpListener::bind("0.0.0.0:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let ip = detect_lan_ip();

        let mut token_bytes = [0u8; 16];
        fill_random(&mut token_bytes)?;
        let token: String = token_bytes.iter().map(|b| format!("{b:02x}")).collect();
        let file_name = archive_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Archive.vyp")
            .replace(' ', "_");

        let url = format!("http://{ip}:{port}/{token}/");
        let raw_url = format!("http://{ip}:{port}/{token}/raw");
        let qr_matrix = render_qr_matrix(&url)?;

        let state = Arc::new(SessionState {
            archive_path: archive_path.to_path_buf(),
            file_name,
            token,
            is_encrypted,
            unlocked_password: Mutex::new(None),
            expires_at: Instant::now() + Duration::from_secs(ttl_secs),
            downloads: AtomicU64::new(0),
            bytes_sent: AtomicU64::new(0),
            active_connections: AtomicU64::new(0),
            next_stream_id: AtomicU64::new(1),
            shutdown: AtomicBool::new(false),
            active_streams: Mutex::new(std::collections::HashMap::new()),
        });

        let workers: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
        let state_accept = Arc::clone(&state);
        let workers_accept = Arc::clone(&workers);

        let accept_handle = thread::spawn(move || {
            while !state_accept.shutdown.load(Ordering::Acquire) && !state_accept.is_expired() {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if state_accept.shutdown.load(Ordering::Acquire) {
                            let _ = stream.shutdown(Shutdown::Both);
                            break;
                        }
                        let sid = state_accept.register_stream(&stream);
                        let st = Arc::clone(&state_accept);
                        let wh = thread::spawn(move || {
                            st.active_connections.fetch_add(1, Ordering::Relaxed);
                            let _ = handle_client(stream, &st);
                            if let Some(id) = sid {
                                st.unregister_stream(id);
                            }
                            st.active_connections.fetch_sub(1, Ordering::Relaxed);
                        });
                        if let Ok(mut wlist) = workers_accept.lock() {
                            wlist.retain(|h| !h.is_finished());
                            wlist.push(wh);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
            drop(listener);
        });

        Ok(Self {
            url,
            raw_url,
            qr_matrix,
            expires_in_secs: ttl_secs,
            state,
            accept_handle: Some(accept_handle),
            workers,
        })
    }

    pub fn download_count(&self) -> u64 {
        self.state.downloads.load(Ordering::Relaxed)
    }

    pub fn bytes_sent(&self) -> u64 {
        self.state.bytes_sent.load(Ordering::Relaxed)
    }

    pub fn active_connections(&self) -> u64 {
        self.state.active_connections.load(Ordering::Relaxed)
    }

    pub fn remaining_secs(&self) -> u64 {
        self.state
            .expires_at
            .saturating_duration_since(Instant::now())
            .as_secs()
    }

    pub fn stop(&mut self) {
        self.state.shutdown.store(true, Ordering::Release);
        self.state.shutdown_all_streams();
        if let Ok(mut pw) = self.state.unlocked_password.lock() {
            *pw = None;
        }
        if let Some(h) = self.accept_handle.take() {
            let _ = h.join();
        }
        if let Ok(mut wlist) = self.workers.lock() {
            for h in wlist.drain(..) {
                let _ = h.join();
            }
        }
    }
}

impl Drop for LocalTransferServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn send_http(
    stream: &mut TcpStream,
    status: &str,
    ctype: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(hdr.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn handle_client(mut stream: TcpStream, state: &SessionState) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(20)))?;

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return send_http(&mut stream, "400 Bad Request", "text/plain", b"Bad Request");
    }
    let method = parts[0];
    let full_target = parts[1];

    // Read headers to extract Content-Length if POST
    let mut content_len: usize = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("content-length:") {
            content_len = rest.trim().parse().unwrap_or(0).min(16 * 1024);
        }
    }

    if state.shutdown.load(Ordering::Acquire) {
        return Ok(());
    }
    if state.is_expired() {
        return send_http(
            &mut stream,
            "410 Gone",
            "text/plain",
            b"Sharing session expired",
        );
    }

    let (path, query) = match full_target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (full_target, ""),
    };

    let prefix = format!("/{}", state.token);
    let Some(subpath) = path.strip_prefix(&prefix) else {
        return send_http(&mut stream, "404 Not Found", "text/plain", b"Not Found");
    };

    if method == "POST" && subpath == "/unlock" {
        let mut body = vec![0u8; content_len];
        if content_len > 0 {
            reader.read_exact(&mut body)?;
        }
        let pw = String::from_utf8_lossy(&body).to_string();
        let cred = UnlockCredential::Password(pw.clone());
        return match inspect_archive(&state.archive_path, &cred) {
            Ok(_) => {
                if let Ok(mut guard) = state.unlocked_password.lock() {
                    *guard = Some(pw);
                }
                send_http(&mut stream, "200 OK", "text/plain", b"OK")
            }
            Err(_) => send_http(
                &mut stream,
                "401 Unauthorized",
                "text/plain",
                b"Incorrect password",
            ),
        };
    }

    if method != "GET" {
        return send_http(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain",
            b"Method Not Allowed",
        );
    }

    if subpath == "/raw" || subpath == format!("/{}", state.file_name) {
        return stream_file_with_shutdown(
            &mut stream,
            &state.archive_path,
            &state.file_name,
            "application/octet-stream",
            false,
            state,
        );
    }

    if subpath == "/" || subpath.is_empty() {
        let html = build_portal_html(state);
        return send_http(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            html.as_bytes(),
        );
    }

    // Protected routes below require unencrypted archive or unlocked session
    let cred = current_portal_cred(state);
    let Ok((_summary, entries)) = inspect_archive(&state.archive_path, &cred) else {
        return send_http(
            &mut stream,
            "401 Unauthorized",
            "text/plain",
            b"Archive is encrypted. Unlock in portal first.",
        );
    };

    if subpath == "/zip" {
        let tmp_zip = std::env::temp_dir().join(format!(
            "vyp_portal_{}_{}.zip",
            state.token,
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp_zip);
        if export_to_zip(
            &state.archive_path,
            &cred,
            &tmp_zip,
            Some(&state.shutdown),
            None,
        )
        .is_err()
        {
            let _ = fs::remove_file(&tmp_zip);
            return send_http(
                &mut stream,
                "500 Internal Server Error",
                "text/plain",
                b"ZIP generation failed",
            );
        }
        let zip_name = format!("{}.zip", state.file_name.trim_end_matches(".vyp"));
        let res = stream_file_with_shutdown(
            &mut stream,
            &tmp_zip,
            &zip_name,
            "application/zip",
            false,
            state,
        );
        let _ = fs::remove_file(&tmp_zip);
        return res;
    }

    if let Some(id_str) = subpath.strip_prefix("/file/")
        && let Ok(entry_id) = id_str.parse::<u64>()
        && let Some(entry) = entries
            .into_iter()
            .find(|e| e.entry_id == entry_id && e.entry_type == EntryType::File)
    {
        let tmp_dir = std::env::temp_dir().join(format!(
            "vyp_pfile_{}_{}_{}",
            state.token,
            entry_id,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        let extracted = extract_entries(
            &state.archive_path,
            &cred,
            &tmp_dir,
            Some(std::slice::from_ref(&entry.path)),
            OverwritePolicy::Overwrite,
            Some(&state.shutdown),
            None,
        );
        let res = match extracted {
            Ok(paths) if !paths.is_empty() => {
                let file_path = &paths[0];
                let fname = Path::new(&entry.path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file");
                let inline = query.contains("preview=1");
                let ctype = safe_mime_for_filename(fname, inline);
                stream_file_with_shutdown(&mut stream, file_path, fname, ctype, inline, state)
            }
            _ => send_http(
                &mut stream,
                "500 Internal Server Error",
                "text/plain",
                b"Extraction failed",
            ),
        };
        let _ = fs::remove_dir_all(&tmp_dir);
        return res;
    }

    send_http(&mut stream, "404 Not Found", "text/plain", b"Not Found")
}

fn current_portal_cred(state: &SessionState) -> UnlockCredential {
    if !state.is_encrypted {
        return UnlockCredential::None;
    }
    if let Ok(guard) = state.unlocked_password.lock()
        && let Some(ref pw) = *guard
    {
        return UnlockCredential::Password(pw.clone());
    }
    UnlockCredential::None
}

fn stream_file_with_shutdown(
    stream: &mut TcpStream,
    file_path: &Path,
    download_name: &str,
    content_type: &str,
    inline: bool,
    state: &SessionState,
) -> std::io::Result<()> {
    let meta = fs::metadata(file_path)?;
    let len = meta.len();
    let disp = if inline { "inline" } else { "attachment" };
    let safe_name = download_name.replace('"', "_");
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {len}\r\nContent-Disposition: {disp}; filename=\"{safe_name}\"\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(header.as_bytes())?;

    let mut file = File::open(file_path)?;
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        if state.shutdown.load(Ordering::Acquire) || state.is_expired() {
            let _ = stream.shutdown(Shutdown::Both);
            return Ok(());
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.write_all(&buf[..n])?;
        state.bytes_sent.fetch_add(n as u64, Ordering::Relaxed);
    }
    stream.flush()?;
    state.downloads.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

fn safe_mime_for_filename(name: &str, inline: bool) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if !inline {
        return "application/octet-stream";
    }
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "opus" | "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        // Never serve html/svg/js as active inline content to prevent XSS
        "txt" | "md" | "json" | "csv" | "log" | "rs" | "swift" | "kt" => {
            "text/plain; charset=utf-8"
        }
        _ => "application/octet-stream",
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn fmt_bytes(b: u64) -> String {
    if b < 1024 {
        format!("{b} B")
    } else if b < 1024 * 1024 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else if b < 1024 * 1024 * 1024 {
        format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn build_portal_html(state: &SessionState) -> String {
    let token = &state.token;
    let name = html_escape(&state.file_name);
    let archive_size = fs::metadata(&state.archive_path)
        .map(|m| m.len())
        .unwrap_or(0);
    let size_label = fmt_bytes(archive_size);
    let rem_mins = state
        .expires_at
        .saturating_duration_since(Instant::now())
        .as_secs()
        / 60;

    let cred = current_portal_cred(state);
    let unlocked = inspect_archive(&state.archive_path, &cred).ok();

    let body_section = match unlocked {
        None => format!(
            r#"<div class="card warn">
  <strong>Encrypted Archive</strong>
  <p>Filenames and contents are hidden until unlocked. Note: Local Wi-Fi HTTP does not encrypt traffic in transit; only unlock on a trusted private Wi-Fi network.</p>
  <form onsubmit="unlock(event)" class="row">
    <input id="pw" type="password" placeholder="Enter archive password" required />
    <button type="submit" class="btn primary">Unlock</button>
  </form>
  <div id="err" class="err"></div>
</div>
<script>
async function unlock(e) {{
  e.preventDefault();
  const pw = document.getElementById('pw').value;
  const r = await fetch('/{token}/unlock', {{ method: 'POST', body: pw }});
  if (r.ok) {{ location.reload(); }}
  else {{ document.getElementById('err').textContent = 'Incorrect password'; }}
}}
</script>"#
        ),
        Some((summary, entries)) => {
            let mut rows = String::new();
            for e in entries.iter().filter(|e| e.entry_type == EntryType::File) {
                let p = html_escape(&e.path);
                let sz = fmt_bytes(e.original_size);
                let id = e.entry_id;
                let previewable =
                    safe_mime_for_filename(&e.path, true) != "application/octet-stream";
                let prev_btn = if previewable {
                    format!(
                        "<a class=\"btn small\" href=\"/{token}/file/{id}?preview=1\" target=\"_blank\" rel=\"noopener\">Preview</a>"
                    )
                } else {
                    String::new()
                };
                rows.push_str(&format!(
                    "<div class=\"item\"><div class=\"meta\"><div class=\"fname\">{p}</div><div class=\"fsub\">{sz}</div></div><div class=\"actions\">{prev_btn}<a class=\"btn small\" href=\"/{token}/file/{id}\">Download</a></div></div>"
                ));
            }
            format!(
                r#"<div class="row wrap">
  <a class="btn primary" href="/{token}/zip">Download All (.zip)</a>
  <span class="pill">{count} items • {orig}</span>
</div>
<div class="list">{rows}</div>"#,
                count = summary.entry_count,
                orig = fmt_bytes(summary.total_original_bytes)
            )
        }
    };

    // Folded Ribbon V inline SVG matching official brand identity
    let logo_svg = r##"<svg width="36" height="36" viewBox="0 0 100 100" xmlns="http://www.w3.org/2000/svg"><rect width="100" height="100" rx="22" fill="#12151B"/><polygon points="22,26 36,26 54,60 44,74" fill="#4B525C"/><polygon points="78,26 64,26 46,60 56,74" fill="#ECEFF4"/><polygon points="44,74 56,74 50,58" fill="#2563EB"/></svg>"##;

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>{name} — VYP Share</title>
<style>
:root{{color-scheme:dark;}}
body{{margin:0;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif;background:#0e1118;color:#eceff4;padding:24px 16px;}}
.wrap-main{{max-width:720px;margin:0 auto;display:flex;flex-direction:column;gap:16px;}}
.hdr{{display:flex;align-items:center;gap:14px;background:#161b26;padding:18px;border-radius:20px;border:1px solid rgba(255,255,255,.08);}}
.title{{font-size:1.15rem;font-weight:600;word-break:break-all;}}
.sub{{font-size:.85rem;color:#9aa4b2;margin-top:2px;}}
.card{{background:#161b26;padding:18px;border-radius:20px;border:1px solid rgba(255,255,255,.08);display:flex;flex-direction:column;gap:12px;}}
.warn{{border-color:rgba(245,158,11,.35);}}
.row{{display:flex;gap:10px;align-items:center;}}
.wrap{{flex-wrap:wrap;}}
input{{flex:1;padding:11px 14px;border-radius:999px;border:1px solid rgba(255,255,255,.15);background:#0e1118;color:#fff;font-size:.95rem;}}
.btn{{display:inline-flex;align-items:center;justify-content:center;padding:11px 18px;border-radius:999px;text-decoration:none;font-weight:600;font-size:.92rem;border:1px solid rgba(255,255,255,.14);color:#eceff4;background:#202736;cursor:pointer;}}
.btn.primary{{background:#2563eb;border-color:#2563eb;color:#fff;}}
.btn.small{{padding:7px 13px;font-size:.82rem;}}
.pill{{font-size:.84rem;color:#9aa4b2;}}
.list{{display:flex;flex-direction:column;gap:8px;}}
.item{{display:flex;align-items:center;justify-content:space-between;gap:12px;background:#161b26;padding:14px 16px;border-radius:16px;border:1px solid rgba(255,255,255,.06);}}
.meta{{min-width:0;flex:1;}}
.fname{{font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}}
.fsub{{font-size:.8rem;color:#9aa4b2;margin-top:2px;}}
.actions{{display:flex;gap:8px;flex-shrink:0;}}
.err{{color:#f87171;font-size:.85rem;}}
</style>
</head>
<body>
<div class="wrap-main">
  <div class="hdr">
    {logo_svg}
    <div>
      <div class="title">{name}</div>
      <div class="sub">{size_label} • Session expires in ~{rem_mins} min</div>
    </div>
  </div>
  <div class="row wrap">
    <a class="btn primary" href="/{token}/raw">Download .vyp ({size_label})</a>
  </div>
  {body_section}
</div>
</body>
</html>"#
    )
}
