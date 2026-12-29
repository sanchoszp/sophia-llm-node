//! Sophia PC Bridge (:8790) — zero-dependency Rust Windows LAN server for Sophia OS on Galaxy S25.
//!
//! Endpoints:
//!   GET /health
//!   GET /v1/pc/status
//!   GET /v1/pc/files?path=...
//!   GET /v1/pc/read?path=...&max_chars=12000
//!   GET /v1/pc/screenshot?max_w=1024&quality=75
//!
//! Usage on Windows PC:
//!   sophia-pc-bridge.exe --roots "C:\mcp;D:\Projects" --port 8790

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SENSITIVE_KEYWORDS: &[&str] = &[
    "privat24", "приват24", "monobank", "монобанк", "oschad", "ощад",
    "парол", "password", "keepass", "bitwarden", "1password", "lastpass",
    "incognito", "инкогнито", "інкогніто", "inprivate", "seed phrase",
    "metamask", "trust wallet", "binance", "bybit", "okx",
];

struct Config {
    host: String,
    port: u16,
    roots: Vec<PathBuf>,
    token: String,
}

fn sanitize_title(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let low = t.to_lowercase();
    if SENSITIVE_KEYWORDS.iter().any(|k| low.contains(k)) {
        return None;
    }
    Some(t.chars().take(100).collect())
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(qs: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in qs.split('&') {
        if pair.is_empty() {
            continue;
        }
        let mut it = pair.splitn(2, '=');
        let k = url_decode(it.next().unwrap_or(""));
        let v = url_decode(it.next().unwrap_or(""));
        map.insert(k, v);
    }
    map
}

fn normalize_path_for_cmp(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    #[cfg(windows)]
    {
        stripped.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        stripped.to_string()
    }
}

fn resolve_allowed_path(roots: &[PathBuf], raw_path: &str) -> Option<PathBuf> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return roots.first().cloned();
    }
    let cand = fs::canonicalize(Path::new(trimmed)).ok()?;
    let cand_cmp = normalize_path_for_cmp(&cand);
    for root in roots {
        let root_canon = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        let root_cmp = normalize_path_for_cmp(&root_canon);
        let root_prefix = if root_cmp.ends_with(std::path::MAIN_SEPARATOR) {
            root_cmp.clone()
        } else {
            format!("{}{}", root_cmp, std::path::MAIN_SEPARATOR)
        };
        if cand_cmp == root_cmp || cand_cmp.starts_with(&root_prefix) {
            return Some(cand);
        }
    }
    None
}

#[cfg(windows)]
mod win_api {
    use super::sanitize_title;
    use std::mem::size_of;
    use std::os::raw::c_int;

    #[repr(C)]
    struct LastInputInfo {
        cb_size: u32,
        dw_time: u32,
    }

    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    type EnumWindowsProc = unsafe extern "system" fn(isize, isize) -> c_int;

    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> isize;
        fn IsWindowVisible(hwnd: isize) -> c_int;
        fn GetWindowTextLengthW(hwnd: isize) -> c_int;
        fn GetWindowTextW(hwnd: isize, lp_string: *mut u16, n_max_count: c_int) -> c_int;
        fn EnumWindows(lp_enum_func: EnumWindowsProc, l_param: isize) -> c_int;
        fn GetLastInputInfo(plii: *mut LastInputInfo) -> c_int;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount() -> u32;
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> c_int;
    }

    unsafe extern "system" fn enum_cb(hwnd: isize, l_param: isize) -> c_int {
        if IsWindowVisible(hwnd) != 0 {
            let len = GetWindowTextLengthW(hwnd);
            if len > 0 {
                let cap = (len as usize + 1).min(256);
                let mut buf = vec![0u16; cap];
                let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), cap as c_int);
                if got > 0 {
                    let raw = String::from_utf16_lossy(&buf[..got as usize]);
                    if let Some(clean) = sanitize_title(&raw) {
                        let list = &mut *(l_param as *mut Vec<String>);
                        if list.len() < 25 && !list.contains(&clean) {
                            list.push(clean);
                        }
                    }
                }
            }
        }
        1
    }

    pub fn collect_status() -> (String, Vec<String>, u64, f64, f64, f64) {
        let mut active = String::new();
        let mut windows: Vec<String> = Vec::new();
        let mut idle_secs = 0u64;
        let mut ram_used_gb = 0.0;
        let mut ram_total_gb = 0.0;
        let mut ram_pct = 0.0;

        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd != 0 {
                let mut buf = [0u16; 256];
                let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as c_int);
                if len > 0 {
                    let raw = String::from_utf16_lossy(&buf[..len as usize]);
                    if let Some(clean) = sanitize_title(&raw) {
                        active = clean;
                    }
                }
            }

            let ptr = &mut windows as *mut Vec<String> as isize;
            EnumWindows(enum_cb, ptr);

            let mut lii = LastInputInfo {
                cb_size: size_of::<LastInputInfo>() as u32,
                dw_time: 0,
            };
            if GetLastInputInfo(&mut lii) != 0 {
                let diff = GetTickCount().wrapping_sub(lii.dw_time);
                idle_secs = (diff / 1000) as u64;
            }

            let mut ms = MemoryStatusEx {
                dw_length: size_of::<MemoryStatusEx>() as u32,
                dw_memory_load: 0,
                ull_total_phys: 0,
                ull_avail_phys: 0,
                ull_total_page_file: 0,
                ull_avail_page_file: 0,
                ull_total_virtual: 0,
                ull_avail_virtual: 0,
                ull_avail_extended_virtual: 0,
            };
            if GlobalMemoryStatusEx(&mut ms) != 0 {
                let gb = (1024.0_f64).powi(3);
                ram_total_gb = ((ms.ull_total_phys as f64 / gb) * 10.0).round() / 10.0;
                ram_used_gb = (((ms.ull_total_phys.saturating_sub(ms.ull_avail_phys)) as f64 / gb) * 10.0).round() / 10.0;
                ram_pct = ms.dw_memory_load as f64;
            }
        }
        (active, windows, idle_secs, ram_used_gb, ram_total_gb, ram_pct)
    }

    pub fn capture_screenshot_jpeg(max_w: u32, quality: u32) -> Result<Vec<u8>, String> {
        let mw = max_w.clamp(320, 1920);
        let q = quality.clamp(30, 95);
        let ps = format!(
            r#"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
$maxW = {mw}
if ($bmp.Width -gt $maxW) {{
    $newH = [int]($bmp.Height * ($maxW / $bmp.Width))
    $small = New-Object System.Drawing.Bitmap $maxW, $newH
    $g2 = [System.Drawing.Graphics]::FromImage($small)
    $g2.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::Bilinear
    $g2.DrawImage($bmp, 0, 0, $maxW, $newH)
    $g2.Dispose(); $bmp.Dispose(); $bmp = $small
}}
$ms = New-Object System.IO.MemoryStream
$enc = [System.Drawing.Imaging.ImageCodecInfo]::GetImageEncoders() | Where-Object {{ $_.MimeType -eq 'image/jpeg' }}
$ep = New-Object System.Drawing.Imaging.EncoderParameters 1
$ep.Param[0] = New-Object System.Drawing.Imaging.EncoderParameter ([System.Drawing.Imaging.Encoder]::Quality), {q}L
$bmp.Save($ms, $enc, $ep)
$g.Dispose(); $bmp.Dispose()
[Convert]::ToBase64String($ms.ToArray())
"#
        );
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .output()
            .map_err(|e| format!("PowerShell error: {}", e))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        let b64 = String::from_utf8_lossy(&out.stdout);
        base64_decode(b64.trim())
    }

    fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(input.len() * 3 / 4);
        let mut buf: u32 = 0;
        let mut bits: u8 = 0;
        for b in input.bytes() {
            let val = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
                _ => return Err("Invalid base64 character".to_string()),
            };
            buf = (buf << 6) | (val as u32);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push(((buf >> bits) & 0xFF) as u8);
            }
        }
        Ok(out)
    }
}

#[cfg(not(windows))]
mod win_api {
    pub fn collect_status() -> (String, Vec<String>, u64, f64, f64, f64) {
        (String::new(), Vec::new(), 0, 0.0, 0.0, 0.0)
    }

    pub fn capture_screenshot_jpeg(_max_w: u32, _quality: u32) -> Result<Vec<u8>, String> {
        Err("Screenshot capture is supported on Windows hosts".to_string())
    }
}

fn build_status_json(cfg: &Config) -> String {
    let (active, windows, idle_secs, ram_used_gb, ram_total_gb, ram_pct) = win_api::collect_status();
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let pc_name = env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".to_string());
    let os_label = if cfg!(windows) {
        format!("Windows ({})", pc_name)
    } else {
        std::env::consts::OS.to_string()
    };
    let win_arr = windows
        .iter()
        .map(|w| json_escape(w))
        .collect::<Vec<_>>()
        .join(",");
    let roots_arr = cfg
        .roots
        .iter()
        .map(|r| json_escape(&r.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(",");

    format!(
        r#"{{"ok":true,"active_window":{},"open_windows":[{}],"idle_secs":{},"ram_used_gb":{:.1},"ram_total_gb":{:.1},"ram_percent":{:.1},"ram_pct":{:.1},"os":{},"roots":[{}],"ts":{}}}"#,
        json_escape(&active),
        win_arr,
        idle_secs,
        ram_used_gb,
        ram_total_gb,
        ram_pct,
        ram_pct,
        json_escape(&os_label),
        roots_arr,
        ts
    )
}

fn send_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn send_json(stream: &mut TcpStream, status: &str, json: &str) {
    send_response(stream, status, "application/json; charset=utf-8", json.as_bytes());
}

fn handle_client(mut stream: TcpStream, cfg: Arc<Config>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }

    let mut headers: HashMap<String, String> = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let t = line.trim();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }

    if !cfg.token.is_empty() {
        let auth = headers.get("authorization").map(String::as_str).unwrap_or("");
        let xtok = headers.get("x-bridge-token").map(String::as_str).unwrap_or("");
        let expected = format!("Bearer {}", cfg.token);
        if auth != expected && xtok != cfg.token {
            send_json(&mut stream, "401 Unauthorized", r#"{"ok":false,"error":"unauthorized"}"#);
            return;
        }
    }

    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        send_json(&mut stream, "400 Bad Request", r#"{"ok":false,"error":"bad request"}"#);
        return;
    }
    let method = parts[0];
    let raw_target = parts[1];
    let (path, qs_str) = raw_target.split_once('?').unwrap_or((raw_target, ""));
    let qs = parse_query(qs_str);

    if method != "GET" {
        send_json(&mut stream, "405 Method Not Allowed", r#"{"ok":false,"error":"GET only"}"#);
        return;
    }

    match path {
        "/health" | "/v1/pc/status" => {
            let body = build_status_json(&cfg);
            send_json(&mut stream, "200 OK", &body);
        }
        "/v1/pc/files" => {
            let req_path = qs.get("path").map(String::as_str).unwrap_or("").trim();
            if req_path.is_empty() {
                let roots_arr = cfg
                    .roots
                    .iter()
                    .map(|r| json_escape(&r.to_string_lossy()))
                    .collect::<Vec<_>>()
                    .join(",");
                send_json(&mut stream, "200 OK", &format!(r#"{{"ok":true,"roots":[{}]}}"#, roots_arr));
                return;
            }
            let Some(resolved) = resolve_allowed_path(&cfg.roots, req_path) else {
                send_json(&mut stream, "403 Forbidden", r#"{"ok":false,"error":"path not allowed or not found"}"#);
                return;
            };
            if !resolved.is_dir() {
                send_json(&mut stream, "400 Bad Request", r#"{"ok":false,"error":"not a directory"}"#);
                return;
            }
            let mut entries: Vec<(bool, String, u64)> = Vec::new();
            if let Ok(rd) = fs::read_dir(&resolved) {
                for ent in rd.flatten() {
                    let name = ent.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') && name != ".github" && name != ".env.example" {
                        continue;
                    }
                    if let Ok(meta) = ent.metadata() {
                        let is_dir = meta.is_dir();
                        let sz = if is_dir { 0 } else { meta.len() };
                        entries.push((is_dir, name, sz));
                    }
                }
            }
            entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
            entries.truncate(150);
            let items = entries
                .iter()
                .map(|(is_dir, name, sz)| {
                    format!(
                        r#"{{"name":{},"type":{},"size":{}}}"#,
                        json_escape(name),
                        if *is_dir { r#""dir""# } else { r#""file""# },
                        sz
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let res_str = resolved.to_string_lossy();
            let clean_res = res_str.strip_prefix(r"\\?\").unwrap_or(&res_str);
            send_json(
                &mut stream,
                "200 OK",
                &format!(r#"{{"ok":true,"path":{},"items":[{}]}}"#, json_escape(clean_res), items),
            );
        }
        "/v1/pc/read" => {
            let req_path = qs.get("path").map(String::as_str).unwrap_or("").trim();
            let max_chars: usize = qs
                .get("max_chars")
                .and_then(|s| s.parse().ok())
                .unwrap_or(12000)
                .clamp(500, 40000);
            let Some(resolved) = resolve_allowed_path(&cfg.roots, req_path) else {
                send_json(&mut stream, "403 Forbidden", r#"{"ok":false,"error":"file not allowed or not found"}"#);
                return;
            };
            if !resolved.is_file() {
                send_json(&mut stream, "400 Bad Request", r#"{"ok":false,"error":"not a file"}"#);
                return;
            }
            let total_size = fs::metadata(&resolved).map(|m| m.len()).unwrap_or(0);
            match fs::File::open(&resolved) {
                Ok(f) => {
                    let mut buf = Vec::new();
                    let _ = f.take((max_chars * 2) as u64).read_to_end(&mut buf);
                    let text: String = String::from_utf8_lossy(&buf).chars().take(max_chars).collect();
                    let res_str = resolved.to_string_lossy();
                    let clean_res = res_str.strip_prefix(r"\\?\").unwrap_or(&res_str);
                    send_json(
                        &mut stream,
                        "200 OK",
                        &format!(
                            r#"{{"ok":true,"path":{},"size":{},"content":{}}}"#,
                            json_escape(clean_res),
                            total_size,
                            json_escape(&text)
                        ),
                    );
                }
                Err(e) => {
                    send_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &format!(r#"{{"ok":false,"error":{}}}"#, json_escape(&e.to_string())),
                    );
                }
            }
        }
        "/v1/pc/screenshot" => {
            let max_w: u32 = qs.get("max_w").and_then(|s| s.parse().ok()).unwrap_or(1024);
            let quality: u32 = qs.get("quality").and_then(|s| s.parse().ok()).unwrap_or(75);
            match win_api::capture_screenshot_jpeg(max_w, quality) {
                Ok(jpg) => send_response(&mut stream, "200 OK", "image/jpeg", &jpg),
                Err(e) => send_json(
                    &mut stream,
                    "500 Internal Server Error",
                    &format!(r#"{{"ok":false,"error":{}}}"#, json_escape(&e)),
                ),
            }
        }
        _ => send_json(&mut stream, "404 Not Found", r#"{"ok":false,"error":"not found"}"#),
    }
}

fn parse_args() -> Config {
    let mut host = "0.0.0.0".to_string();
    let mut port: u16 = 8790;
    let mut roots_raw = env::var("SOPHIA_PC_ROOTS")
        .unwrap_or_else(|_| r"C:\mcp;C:\Users;D:\Projects".to_string());
    let mut token = env::var("SOPHIA_PC_TOKEN").unwrap_or_default();

    let args: Vec<String> = env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--host" if i + 1 < args.len() => {
                host = args[i + 1].clone();
                i += 2;
            }
            "--port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse() {
                    port = p;
                }
                i += 2;
            }
            "--roots" if i + 1 < args.len() => {
                roots_raw = args[i + 1].clone();
                i += 2;
            }
            "--token" if i + 1 < args.len() => {
                token = args[i + 1].clone();
                i += 2;
            }
            _ => i += 1,
        }
    }

    let mut roots: Vec<PathBuf> = roots_raw
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect();
    if roots.is_empty() {
        if let Ok(home) = env::var("USERPROFILE").or_else(|_| env::var("HOME")) {
            roots.push(PathBuf::from(home));
        } else if let Ok(cwd) = env::current_dir() {
            roots.push(cwd);
        }
    }

    Config {
        host,
        port,
        roots,
        token: token.trim().to_string(),
    }
}

fn main() {
    let cfg = Arc::new(parse_args());
    let addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = TcpListener::bind(&addr).unwrap_or_else(|e| {
        eprintln!("Failed to bind {}: {}", addr, e);
        std::process::exit(1);
    });
    println!("Sophia PC Bridge (Rust) listening on http://{}", addr);
    println!("Allowed roots (read-only): {:?}", cfg.roots);

    for stream in listener.incoming().flatten() {
        let c = Arc::clone(&cfg);
        thread::spawn(move || handle_client(stream, c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_privacy_filter() {
        assert_eq!(sanitize_title("VS Code — main.rs").as_deref(), Some("VS Code — main.rs"));
        assert!(sanitize_title("Приват24 — Вход").is_none());
        assert!(sanitize_title("Bitwarden Vault").is_none());
        assert!(sanitize_title("Chrome (Incognito)").is_none());
    }

    #[test]
    fn test_url_decode_and_json_escape() {
        assert_eq!(url_decode("C%3A%5Cmcp%20test+1"), r"C:\mcp test 1");
        assert_eq!(json_escape("a\"b\\c\nd"), r#""a\"b\\c\nd""#);
    }

    #[test]
    fn test_resolve_allowed_path_blocks_escape() {
        let tmp = env::temp_dir();
        let roots = vec![tmp.clone()];
        assert!(resolve_allowed_path(&roots, &tmp.to_string_lossy()).is_some());
        assert!(resolve_allowed_path(&roots, "/etc/passwd").is_none());
    }
}
