use std::collections::VecDeque;
use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};

static LAST_PHONE_URL: OnceLock<std::sync::Mutex<String>> = OnceLock::new();

fn remember_phone_url(url: &str) {
    let clean = url.trim().trim_end_matches('/').to_string();
    if clean.is_empty() {
        return;
    }
    let m = LAST_PHONE_URL.get_or_init(|| std::sync::Mutex::new(String::new()));
    if let Ok(mut guard) = m.lock() {
        *guard = clean;
    }
}

/// Fast synchronous raw-TCP POST /v1/audio/music/stop for Windows console close / Ctrl+C handler.
/// Works in ~5ms on LAN without needing tokio runtime.
#[allow(dead_code)]
pub fn stop_phone_music_sync() {
    let base = LAST_PHONE_URL
        .get()
        .and_then(|m| m.lock().ok().map(|s| s.clone()))
        .unwrap_or_default();
    if base.is_empty() {
        return;
    }
    let without_scheme = base
        .strip_prefix("http://")
        .or_else(|| base.strip_prefix("https://"))
        .unwrap_or(&base);
    let host_port = without_scheme.split('/').next().unwrap_or("").trim();
    if host_port.is_empty() {
        return;
    }
    let addr_str = if host_port.contains(':') {
        host_port.to_string()
    } else {
        format!("{}:80", host_port)
    };
    if let Ok(mut addrs) = addr_str.to_socket_addrs() {
        if let Some(sock_addr) = addrs.next() {
            if let Ok(mut stream) = TcpStream::connect_timeout(&sock_addr, std::time::Duration::from_millis(800)) {
                let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(800)));
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                let req = format!(
                    "POST /v1/audio/music/stop HTTP/1.1
Host: {}
Content-Length: 0
Connection: close

",
                    host_port
                );
                let _ = stream.write_all(req.as_bytes());
                let _ = stream.flush();
                let mut buf = [0u8; 64];
                let _ = std::io::Read::read(&mut stream, &mut buf);
            }
        }
    }
}
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

#[derive(Debug, Clone, serde::Serialize)]
pub struct MusicStatus {
    pub playing: bool,
    pub title: String,
    pub query: String,
    pub yt_dlp_ok: bool,
    pub ffmpeg_ok: bool,
}

pub struct MusicManager {
    state: Arc<Mutex<MusicInner>>,
}

struct MusicInner {
    playing: bool,
    title: String,
    query: String,
    webpage_url: String,
    stream_url: String,
    yt_dlp_bin: String,
    ffmpeg_bin: String,
    volume_pct: u8,
    output_target: String,
    phone_url: String,
    started_at: Option<std::time::Instant>,
    offset_secs: u64,
    paused_for_voice: bool,
    play_gen: u64,
    child_pids: Vec<u32>,
    queue: VecDeque<(String, String)>,
    recent_ids: VecDeque<String>,
    recent_queries: VecDeque<String>,
    task: Option<JoinHandle<()>>,
}

fn music_history_path() -> std::path::PathBuf {
    crate::config::data_dir().join("music_history.json")
}

fn load_music_history() -> VecDeque<String> {
    let p = music_history_path();
    if let Ok(txt) = std::fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<Vec<String>>(&txt) {
            return v.into_iter().take(100).collect();
        }
    }
    VecDeque::new()
}

fn save_music_history(ids: &VecDeque<String>) {
    let p = music_history_path();
    let v: Vec<&String> = ids.iter().collect();
    if let Ok(json) = serde_json::to_string(&v) {
        let _ = crate::state::atomic_write_json(&p, &json);
    }
}

fn record_recent_id(recent: &mut VecDeque<String>, id: &str) {
    let clean = id.trim();
    if clean.len() < 8 {
        return;
    }
    recent.retain(|x| x != clean);
    recent.push_back(clean.to_string());
    while recent.len() > 100 {
        recent.pop_front();
    }
    save_music_history(recent);
}

fn music_queries_history_path() -> std::path::PathBuf {
    crate::config::data_dir().join("music_queries_history.json")
}

fn load_music_queries_history() -> VecDeque<String> {
    let p = music_queries_history_path();
    if let Ok(txt) = std::fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<Vec<String>>(&txt) {
            return v.into_iter().take(30).collect();
        }
    }
    VecDeque::new()
}

fn save_music_queries_history(qs: &VecDeque<String>) {
    let p = music_queries_history_path();
    let v: Vec<&String> = qs.iter().collect();
    if let Ok(json) = serde_json::to_string_pretty(&v) {
        let _ = crate::state::atomic_write_json(&p, &json);
    }
}

pub(crate) fn is_cliche_cyberpunk_music_query(q: &str) -> bool {
    let low = q.trim().to_lowercase();
    low == "synthwave retrowave mix"
        || low == "lofi synthwave chill"
        || low == "cyberpunk synthwave mix"
        || low == "retrowave mix"
}

fn record_recent_query(recent: &mut VecDeque<String>, query: &str) {
    let clean = query.trim();
    if clean.len() < 2
        || clean.starts_with("http://")
        || clean.starts_with("https://")
        || is_cliche_cyberpunk_music_query(clean)
    {
        return;
    }
    recent.retain(|x| !x.eq_ignore_ascii_case(clean));
    recent.push_back(clean.chars().take(80).collect());
    while recent.len() > 30 {
        recent.pop_front();
    }
    save_music_queries_history(recent);
}

fn extract_yt_id(url: &str) -> Option<String> {
    if let Some(pos) = url.find("v=") {
        let rest = &url[pos + 2..];
        let id: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_').collect();
        if id.len() >= 8 {
            return Some(id);
        }
    }
    if let Some(pos) = url.find("youtu.be/") {
        let rest = &url[pos + 9..];
        let id: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_').collect();
        if id.len() >= 8 {
            return Some(id);
        }
    }
    None
}

fn is_mix_or_genre_query(q: &str) -> bool {
    let low = q.to_lowercase();
    let kw = [
        "хит", "90", "80", "2000", "70", "микс", "mix", "подборк", "сборник",
        "плейлист", "playlist", "музык", "рок", "поп", "рэп", "реп", "диско",
        "шансон", "техно", "синт", "synth", "lofi", "lo-fi", "chill", "фон",
        "танц", "вечер", "радио", "best", "top", "топ", "лучш", "клуб", "дэнс",
        "dance", "jazz", "джаз", "blues", "блюз", "metal", "метал", "фонк",
        "phonk", "релакс", "грустн", "весел", "бодр", "утрен", "ночн",
        "для работы", "для души", "кайф", "русск", "украин", "зарубеж",
        "retro", "ретро", "eurodance", "транс", "trance", "house", "хаус",
    ];
    kw.iter().any(|k| low.contains(k))
}

fn shuffle_slice<T>(items: &mut [T]) {
    let len = items.len();
    if len <= 1 {
        return;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let mut seed = nanos ^ ((len as u64).wrapping_mul(0x517C_C1B7_2722_0A95));
    if seed == 0 {
        seed = 0xCAFE_BABE_DEAD_BEEF;
    }
    for i in (1..len).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let j = (seed as usize) % (i + 1);
        items.swap(i, j);
    }
}

fn force_kill_pid(pid: u32) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn kill_all_children(pids: &mut Vec<u32>) {
    for pid in pids.drain(..) {
        force_kill_pid(pid);
    }
}

fn resolve_ffmpeg_dir(ffmpeg_bin: &str) -> String {
    let p = std::path::Path::new(ffmpeg_bin);
    if p.is_absolute() {
        return p.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_else(|| ffmpeg_bin.to_string());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("ffmpeg.exe").exists() || dir.join("ffmpeg").exists() {
                return dir.to_string_lossy().to_string();
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("ffmpeg.exe").exists() || cwd.join("ffmpeg").exists() {
            return cwd.to_string_lossy().to_string();
        }
    }
    ffmpeg_bin.to_string()
}

fn resolve_ffplay_path(ffmpeg_bin: &str) -> String {
    if ffmpeg_bin.ends_with("ffmpeg.exe") {
        format!("{}ffplay.exe", &ffmpeg_bin[..ffmpeg_bin.len() - "ffmpeg.exe".len()])
    } else if ffmpeg_bin.ends_with("ffmpeg") {
        format!("{}ffplay", &ffmpeg_bin[..ffmpeg_bin.len() - "ffmpeg".len()])
    } else {
        "ffplay".to_string()
    }
}

/// Plays audio on PC speakers by piping `yt-dlp -o - <webpage_url>` directly into `ffplay -i pipe:0`.
/// This bypasses YouTube's direct-URL 403 Forbidden / SABR / expired-token failures that caused
/// `ffplay <raw_url>` to abort after ~5 seconds.


fn music_cache_path(key: &str) -> std::path::PathBuf {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in key.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let dir = std::env::temp_dir().join("cybergirl_music_cache");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!("track_{:016x}.audio", h))
}

/// Downloads a YouTube audio stream at full speed in 2 MB Range chunks into %TEMP%/cybergirl_music_cache
/// so ffplay plays 100% locally from disk with ZERO TLS 10054 drops and instant pause/resume!
static LAST_RESOLVED_UA: std::sync::OnceLock<std::sync::Mutex<String>> = std::sync::OnceLock::new();

fn set_last_resolved_ua(ua: &str) {
    let lock = LAST_RESOLVED_UA.get_or_init(|| std::sync::Mutex::new(String::new()));
    if let Ok(mut g) = lock.lock() {
        *g = ua.trim().to_string();
    }
}

fn get_last_resolved_ua() -> Option<String> {
    let lock = LAST_RESOLVED_UA.get_or_init(|| std::sync::Mutex::new(String::new()));
    lock.lock().ok().and_then(|g| if g.is_empty() { None } else { Some(g.clone()) })
}

fn pick_googlevideo_ua(url: &str) -> &'static str {
    if url.contains("c=VISIONOS") {
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15"
    } else if url.contains("c=ANDROID_VR") {
        "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; en_US; Quest 3; Build/SQ3A.220605.009.A1) gzip"
    } else if url.contains("c=IOS") {
        "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
    } else if url.contains("c=ANDROID") {
        "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip"
    } else {
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36"
    }
}

async fn download_stream_to_cache(cache_key: &str, stream_url: &str) -> Option<std::path::PathBuf> {
    if stream_url.is_empty() || stream_url.contains(".m3u8") || stream_url.contains("manifest") {
        warn!("Music cache skip: empty or HLS/manifest stream URL");
        return None;
    }
    let path = music_cache_path(cache_key);
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 65_536 {
            info!("Music cache hit ({} KB): {}", meta.len() / 1024, path.display());
            return Some(path);
        }
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(14))
        .build()
        .ok()?;

    // v2.14.5: Prefer exact User-Agent returned by Chaquopy yt-dlp, then client-matched fallbacks.
    let resolved_ua = get_last_resolved_ua();
    let primary_ua = pick_googlevideo_ua(stream_url);
    let mut ua_candidates: Vec<String> = Vec::with_capacity(5);
    if let Some(u) = resolved_ua {
        ua_candidates.push(u);
    }
    for cand in [
        primary_ua,
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15",
        "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
        "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36",
    ] {
        if !ua_candidates.iter().any(|x| x == cand) {
            ua_candidates.push(cand.to_string());
        }
    }
    let mut active_ua: String = ua_candidates[0].clone();

    // Fast Range-chunked download (2 MB chunks never hit YouTube's long-socket 10054 reset!)
    const CHUNK: u64 = 2 * 1024 * 1024;
    const MAX_BYTES: u64 = 180 * 1024 * 1024;
    let mut buf: Vec<u8> = Vec::new();
    let mut offset: u64 = 0;
    let mut total_size: Option<u64> = None;

    while offset < MAX_BYTES {
        let end = match total_size {
            Some(tot) if tot > 0 => (offset + CHUNK - 1).min(tot - 1),
            _ => offset + CHUNK - 1,
        };
        let mut chunk_ok = false;
        let max_tries = if offset == 0 { ua_candidates.len() } else { 3 };
        for attempt in 0..max_tries {
            if offset == 0 {
                active_ua = ua_candidates[attempt].clone();
            }
            let range_hdr = format!("bytes={}-{}", offset, end);
            let resp = match client
                .get(stream_url)
                .header(reqwest::header::USER_AGENT, active_ua.as_str())
                .header("Range", &range_hdr)
                .send()
                .await
            {
                Ok(r) => r,
                Err(_) => continue,
            };
            let st = resp.status();
            if st.as_u16() == 403 && offset == 0 && attempt + 1 < max_tries {
                continue;
            }
            if !st.is_success() && st.as_u16() != 206 {
                warn!("Music cache download HTTP {} (offset={})", st, offset);
                return None;
            }
            if let Some(cr) = resp.headers().get("content-range").and_then(|v| v.to_str().ok()) {
                if let Some(tot_str) = cr.rsplit('/').next() {
                    if let Ok(tot) = tot_str.trim().parse::<u64>() {
                        if tot > MAX_BYTES {
                            warn!("Music cache skip: stream size {} MB > {} MB cap", tot / (1024 * 1024), MAX_BYTES / (1024 * 1024));
                            return None; // very long mix -> stream directly
                        }
                        total_size = Some(tot);
                    }
                }
            }
            match resp.bytes().await {
                Ok(b) => {
                    if b.is_empty() {
                        chunk_ok = true;
                        total_size = Some(offset);
                        break;
                    }
                    let got = b.len() as u64;
                    buf.extend_from_slice(&b);
                    offset += got;
                    if st.as_u16() == 200 || got < CHUNK {
                        total_size = Some(offset);
                    }
                    chunk_ok = true;
                    break;
                }
                Err(_) => continue,
            }
        }
        if !chunk_ok {
            return None;
        }
        if let Some(tot) = total_size {
            if offset >= tot {
                break;
            }
        }
    }

    if buf.len() < 32_768 {
        return None;
    }

    // Prune old cache files (>15 tracks)
    if let Some(dir) = path.parent() {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let mut entries: Vec<(std::time::SystemTime, std::path::PathBuf)> = rd
                .flatten()
                .filter_map(|e| {
                    let m = e.metadata().ok()?;
                    let mod_t = m.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    Some((mod_t, e.path()))
                })
                .collect();
            if entries.len() > 15 {
                entries.sort_by_key(|(t, _)| *t);
                for (_, old_p) in entries.iter().take(entries.len() - 15) {
                    let _ = std::fs::remove_file(old_p);
                }
            }
        }
    }

    let tmp_path = path.with_extension("part");
    if std::fs::write(&tmp_path, &buf).is_ok() {
        let _ = std::fs::rename(&tmp_path, &path);
        info!("Cached audio track locally ({} KB) -> playing from disk (zero 10054 drops)", buf.len() / 1024);
        return Some(path);
    }
    None
}


fn extract_youtube_id(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if let Some(idx) = trimmed.find("v=") {
        let rest = &trimmed[idx + 2..];
        let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        if id.len() == 11 { return Some(id); }
    }
    if let Some(idx) = trimmed.find("youtu.be/") {
        let rest = &trimmed[idx + 9..];
        let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        if id.len() == 11 { return Some(id); }
    }
    if trimmed.len() == 11 && trimmed.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Some(trimmed.to_string());
    }
    None
}

/// Resolve YouTube audio via embedded Chaquopy yt-dlp on Sophia Node (:8770) first, falling back to InnerTube.
#[cfg(target_os = "android")]
async fn fetch_youtube_oembed_title(watch_url: &str) -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .ok()?;
    let url = format!("https://www.youtube.com/oembed?url={}&format=json", watch_url);
    let val: serde_json::Value = client.get(&url).send().await.ok()?.json().await.ok()?;
    val.get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

async fn resolve_youtube_innertube(query_or_url: &str) -> Result<(String, String, String, Vec<(String, String)>), String> {
    // v2.15.0 Android fast-path: Sophia LLM Node plays YouTube directly via background Chromium WebView
    // (music.youtube.com with shared Premium cookies), so we only need video IDs + titles — ZERO 403s!
    #[cfg(target_os = "android")]
    {
        if let Some(vid) = extract_youtube_id(query_or_url) {
            let web_url = format!("https://www.youtube.com/watch?v={}", vid);
            let yt_music_url = format!("https://music.youtube.com/watch?v={}", vid);
            let title = fetch_youtube_oembed_title(&web_url)
                .await
                .unwrap_or_else(|| format!("YouTube ({})", vid));
            return Ok((title, web_url, yt_music_url, Vec::new()));
        }
        if let Ok(search_client) = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(12))
            .build()
        {
            let search_body = serde_json::json!({
                "context": {
                    "client": {
                        "clientName": "WEB",
                        "clientVersion": "2.20261201.00.00",
                        "hl": "ru",
                        "gl": "UA"
                    }
                },
                "query": query_or_url
            });
            if let Ok(resp) = search_client
                .post("https://www.youtube.com/youtubei/v1/search?prettyPrint=false")
                .header(
                    reqwest::header::USER_AGENT,
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36",
                )
                .json(&search_body)
                .send()
                .await
            {
                if let Ok(text) = resp.text().await {
                    let mut found: Vec<String> = Vec::new();
                    let needle = "\"videoId\":\"";
                    let mut pos = 0usize;
                    while let Some(idx) = text[pos..].find(needle) {
                        let start = pos + idx + needle.len();
                        if start + 11 <= text.len() {
                            let id = &text[start..start + 11];
                            if id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                                && !found.iter().any(|x| x == id)
                            {
                                found.push(id.to_string());
                                if found.len() >= 12 {
                                    break;
                                }
                            }
                        }
                        pos = start;
                    }
                    if let Some(first_vid) = found.first() {
                        let web_url = format!("https://www.youtube.com/watch?v={}", first_vid);
                        let yt_music_url = format!("https://music.youtube.com/watch?v={}", first_vid);
                        let title = fetch_youtube_oembed_title(&web_url)
                            .await
                            .unwrap_or_else(|| query_or_url.to_string());
                        let queue: Vec<(String, String)> = found
                            .iter()
                            .skip(1)
                            .map(|id| {
                                let u = format!("https://www.youtube.com/watch?v={}", id);
                                (u.clone(), u)
                            })
                            .collect();
                        info!("[Music] Android WebView fast-search matched '{}' -> {} (+{} queued)", title, first_vid, queue.len());
                        return Ok((title, web_url, yt_music_url, queue));
                    }
                }
            }
        }
    }

    // Priority 1: Embedded Chaquopy yt-dlp inside Sophia LLM Node (http://127.0.0.1:8770/v1/audio/youtube/resolve)
    if let Ok(local_client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(26))
        .build()
    {
        if let Ok(resp) = local_client
            .post("http://127.0.0.1:8770/v1/audio/youtube/resolve")
            .json(&serde_json::json!({ "query": query_or_url }))
            .send()
            .await
        {
            if let Ok(val) = resp.json::<serde_json::Value>().await {
                if val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    if let Some(stream_url) = val.get("stream_url").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                        if let Some(ua) = val.get("user_agent").and_then(|v| v.as_str()) {
                            set_last_resolved_ua(ua);
                        }
                        let title = val.get("title").and_then(|v| v.as_str()).unwrap_or(query_or_url).to_string();
                        let webpage_url = val.get("webpage_url").and_then(|v| v.as_str()).unwrap_or(query_or_url).to_string();
                        let mut queued = Vec::new();
                        if let Some(arr) = val.get("queue").and_then(|v| v.as_array()) {
                            for item in arr {
                                if let Some(u) = item.get("url").and_then(|v| v.as_str()) {
                                    let t = item.get("title").and_then(|v| v.as_str()).unwrap_or(u);
                                    queued.push((t.to_string(), u.to_string()));
                                }
                            }
                        }
                        return Ok((title, webpage_url, stream_url.to_string(), queued));
                    }
                } else if let Some(err) = val.get("error").and_then(|v| v.as_str()) {
                    tracing::warn!("[Music] Chaquopy yt-dlp error: {}", err);
                }
            }
        }
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(18))
        .user_agent("com.google.android.apps.youtube.vr.oculus/1.60.19 (Linux; U; Android 12L; en_US; Quest 3; Build/SQ3A.220605.009.A1)")
        .build()
        .map_err(|e| format!("InnerTube HTTP client error: {}", e))?;

    let candidates: Vec<String> = if let Some(vid) = extract_youtube_id(query_or_url) {
        vec![vid]
    } else {
        let search_body = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20260101.00.00",
                    "hl": "ru",
                    "gl": "UA"
                }
            },
            "query": query_or_url
        });
        let resp = client
            .post("https://www.youtube.com/youtubei/v1/search?prettyPrint=false")
            .header(
                reqwest::header::USER_AGENT,
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36",
            )
            .json(&search_body)
            .send()
            .await
            .map_err(|e| format!("YouTube search failed: {}", e))?;
        let text = resp.text().await.map_err(|e| format!("YouTube search read failed: {}", e))?;
        let mut found: Vec<String> = Vec::new();
        let needle = "\"videoId\":\"";
        let mut pos = 0usize;
        while let Some(idx) = text[pos..].find(needle) {
            let start = pos + idx + needle.len();
            if start + 11 <= text.len() {
                let id = &text[start..start + 11];
                if id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    && !found.iter().any(|x| x == id)
                {
                    found.push(id.to_string());
                    if found.len() >= 15 {
                        break;
                    }
                }
            }
            pos = start;
        }
        if found.is_empty() {
            return Err(format!("Трек '{}' не найден через YouTube InnerTube", query_or_url));
        }
        found
    };

    let clients: [(&str, &str, serde_json::Value); 4] = [
        (
            "ANDROID_VR",
            "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; en_US; Quest 3; Build/SQ3A.220605.009.A1) gzip",
            serde_json::json!({
                "clientName": "ANDROID_VR",
                "clientVersion": "1.65.10",
                "deviceMake": "Oculus",
                "deviceModel": "Quest 3",
                "osName": "Android",
                "osVersion": "12L",
                "androidSdkVersion": 32,
                "hl": "en",
                "gl": "US"
            }),
        ),
        (
            "IOS",
            "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
            serde_json::json!({
                "clientName": "IOS",
                "clientVersion": "20.10.4",
                "deviceMake": "Apple",
                "deviceModel": "iPhone16,2",
                "osName": "iPhone",
                "osVersion": "18.3.2.22D82",
                "hl": "en",
                "gl": "US"
            }),
        ),
        (
            "ANDROID",
            "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip",
            serde_json::json!({
                "clientName": "ANDROID",
                "clientVersion": "20.10.38",
                "androidSdkVersion": 34,
                "hl": "en",
                "gl": "US"
            }),
        ),
        (
            "TVHTML5_SIMPLY_EMBEDDED_PLAYER",
            "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version",
            serde_json::json!({
                "clientName": "TVHTML5_SIMPLY_EMBEDDED_PLAYER",
                "clientVersion": "2.0",
                "hl": "en",
                "gl": "US"
            }),
        ),
    ];

    let mut last_err = String::from("no playable audio format");
    // Try up to 4 search candidates so a single restricted/age-gated top result never kills playback
    for (cand_idx, video_id) in candidates.iter().take(4).enumerate() {
        let webpage_url = format!("https://www.youtube.com/watch?v={}", video_id);
        for (cname, ua, ctx) in &clients {
            let body = serde_json::json!({
                "context": { "client": ctx },
                "videoId": video_id,
                "contentCheckOk": true,
                "racyCheckOk": true
            });
            let Ok(resp) = client
                .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
                .header(reqwest::header::USER_AGENT, *ua)
                .json(&body)
                .send()
                .await
            else {
                continue;
            };
            let Ok(val) = resp.json::<serde_json::Value>().await else {
                continue;
            };
            let title = val
                .pointer("/videoDetails/title")
                .and_then(|v| v.as_str())
                .unwrap_or(video_id)
                .to_string();
            if let Some(formats) = val.pointer("/streamingData/adaptiveFormats").and_then(|v| v.as_array()) {
                // Prefer audio/mp4 (AAC M4A, natively playable by Android MediaPlayer) then any audio/*
                let best_m4a = formats
                    .iter()
                    .filter(|f| {
                        f.get("mimeType").and_then(|m| m.as_str()).unwrap_or("").starts_with("audio/mp4")
                            && f.get("url").and_then(|u| u.as_str()).map(|s| !s.is_empty()).unwrap_or(false)
                    })
                    .max_by_key(|f| f.get("bitrate").and_then(|b| b.as_u64()).unwrap_or(0));
                let best_any = formats
                    .iter()
                    .filter(|f| {
                        f.get("mimeType").and_then(|m| m.as_str()).unwrap_or("").starts_with("audio/")
                            && f.get("url").and_then(|u| u.as_str()).map(|s| !s.is_empty()).unwrap_or(false)
                    })
                    .max_by_key(|f| f.get("bitrate").and_then(|b| b.as_u64()).unwrap_or(0));
                if let Some(picked) = best_m4a.or(best_any) {
                    if let Some(u) = picked.get("url").and_then(|x| x.as_str()) {
                        info!("YouTube InnerTube ({}) resolved '{}' -> audio stream", cname, title);
                        let mut queued: Vec<(String, String)> = Vec::new();
                        for next_id in candidates.iter().skip(cand_idx + 1).take(10) {
                            let full_url = format!("https://www.youtube.com/watch?v={}", next_id);
                            queued.push((full_url.clone(), full_url));
                        }
                        return Ok((title, webpage_url, u.to_string(), queued));
                    }
                }
            }
            last_err = format!(
                "{}: {}",
                cname,
                val.pointer("/playabilityStatus/reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("no audio url")
            );
        }
    }
    Err(format!("YouTube InnerTube error: {}", last_err))
}

async fn resolve_single_track(yt_dlp_bin: &str, url: &str) -> Option<(String, String)> {
    if let Some(p) = url.strip_prefix("local://") {
        let name = std::path::Path::new(p)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Локальный трек")
            .to_string();
        return Some((name, url.to_string()));
    }
    let normalized_url = if let Some(vid) = extract_youtube_id(url) {
        format!("https://www.youtube.com/watch?v={}", vid)
    } else {
        url.to_string()
    };
    if let Ok(out) = Command::new(yt_dlp_bin)
        .args([
            "-f",
            "bestaudio[ext=m4a]/bestaudio/best",
            "--no-playlist",
            "--no-warnings",
            "--force-ipv4",
            "--print",
            "title",
            "--print",
            "url",
            &normalized_url,
        ])
        .output()
        .await
    {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
            if lines.len() >= 2 {
                return Some((lines[0].trim().to_string(), lines[1].trim().to_string()));
            }
        }
    }
    // v2.13.3: On Android there is no system yt-dlp binary — fall back to Chaquopy + Rust InnerTube!
    match resolve_youtube_innertube(&normalized_url).await {
        Ok((title, _webpage, stream_url, _q)) => Some((title, stream_url)),
        Err(e) => {
            warn!("[Music] InnerTube fallback failed for queued track {}: {}", normalized_url, e);
            None
        }
    }
}

/// v53.197: Endless radio auto-refill so music never stops until user explicitly presses STOP.
async fn refill_music_queue(state_ref: &Arc<Mutex<MusicInner>>, my_gen: u64) -> usize {
    let (yt_b, raw_q, recent_snap) = {
        let st = state_ref.lock().await;
        if st.play_gen != my_gen || st.paused_for_voice {
            return 0;
        }
        let q = if !st.query.trim().is_empty() && !st.query.starts_with("http") {
            st.query.trim().to_string()
        } else if !st.title.trim().is_empty() {
            st.title.trim().to_string()
        } else {
            return 0;
        };
        (st.yt_dlp_bin.clone(), q, st.recent_ids.iter().cloned().collect::<Vec<String>>())
    };

    let search_q = format!("ytsearch25:{} mix", raw_q);
    let mut cmd = Command::new(&yt_b);
    cmd.args([
        "--flat-playlist",
        "--no-warnings",
        "--force-ipv4",
        "--print",
        "%(id)s\t%(duration)s\t%(title)s",
        &search_q,
    ]);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);

    let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(20), cmd.output()).await else {
        return 0;
    };
    if !out.status.success() {
        return 0;
    }

    let txt = String::from_utf8_lossy(&out.stdout);
    let mut fresh: Vec<(String, String)> = Vec::new();
    let mut fallback: Vec<(String, String)> = Vec::new();
    for line in txt.lines() {
        let mut parts = line.splitn(3, '\t');
        let id = parts.next().unwrap_or("").trim();
        let dur_s = parts.next().unwrap_or("").trim();
        let t = parts.next().unwrap_or("").trim();
        let dur_sec: f64 = dur_s.parse().unwrap_or(0.0);
        if id.len() < 8 || dur_sec > 4500.0 {
            continue;
        }
        let url = format!("https://www.youtube.com/watch?v={}", id);
        if !recent_snap.iter().any(|x| x == id) {
            if !fresh.iter().any(|(u, _)| u == &url) {
                fresh.push((url, t.to_string()));
            }
        } else if !fallback.iter().any(|(u, _)| u == &url) {
            fallback.push((url, t.to_string()));
        }
    }
    let mut picked = if !fresh.is_empty() { fresh } else { fallback };
    shuffle_slice(&mut picked);

    let mut st = state_ref.lock().await;
    if st.play_gen != my_gen || st.paused_for_voice {
        return 0;
    }
    let mut added = 0usize;
    for it in picked.into_iter().take(20) {
        st.queue.push_back(it);
        added += 1;
    }
    if added > 0 {
        info!("Music endless-radio refilled {} fresh tracks for '{}'", added, raw_q);
    }
    added
}

fn spawn_pc_player(
    state_ref: Arc<Mutex<MusicInner>>,
    yt_dlp_bin: String,
    ffmpeg_bin: String,
    webpage_url: String,
    stream_url: String,
    vol_pct: u8,
    start_secs: u64,
    my_gen: u64,
) -> JoinHandle<()> {
    let ffplay_bin = resolve_ffplay_path(&ffmpeg_bin);
    tokio::spawn(async move {
        let mut played_ok = false;

        // 0. Best path: direct local file (C:\mcp\media\) OR fast Range-chunked download to %TEMP% cache -> local disk ffplay!
        let local_direct = webpage_url
            .strip_prefix("local://")
            .or_else(|| stream_url.strip_prefix("local://"))
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_file());
        let cache_key = if !webpage_url.is_empty() { &webpage_url } else { &stream_url };
        let play_local_file = if local_direct.is_some() {
            local_direct
        } else {
            download_stream_to_cache(cache_key, &stream_url).await
        };
        if let Some(local_file) = play_local_file {
            let still_mine_before = { state_ref.lock().await.play_gen == my_gen };
            if !still_mine_before {
                return;
            }
            let mut args: Vec<String> = vec![
                "-nodisp".into(),
                "-autoexit".into(),
                "-loglevel".into(),
                "error".into(),
                "-volume".into(),
                vol_pct.to_string(),
            ];
            if start_secs > 0 {
                args.push("-ss".into());
                args.push(start_secs.to_string());
            }
            args.push(local_file.to_string_lossy().to_string());
            if let Ok(mut child) = Command::new(&ffplay_bin)
                .args(&args)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
            {
                let pid = child.id();
                {
                    let mut st = state_ref.lock().await;
                    if let Some(p) = pid { st.child_pids.push(p); }
                }
                let _ = child.wait().await;
                {
                    let mut st = state_ref.lock().await;
                    st.child_pids.retain(|p| Some(*p) != pid);
                }
                played_ok = true;
            }
        }

        // 1. Fallback path (live streams / HLS / >32MB mixes): direct ffplay on stream_url with TLS -10054 auto-resume
        if !played_ok && !stream_url.is_empty() {
            let mut cur_seek = start_secs;
            for attempt in 0..5u8 {
                let mut args: Vec<String> = vec![
                    "-nodisp".into(),
                    "-autoexit".into(),
                    "-loglevel".into(),
                    "error".into(),
                    "-reconnect".into(),
                    "1".into(),
                    "-reconnect_streamed".into(),
                    "1".into(),
                    "-reconnect_at_eof".into(),
                    "1".into(),
                    "-reconnect_delay_max".into(),
                    "5".into(),
                    "-user_agent".into(),
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36".into(),
                    "-volume".into(),
                    vol_pct.to_string(),
                ];
                if cur_seek > 0 {
                    args.push("-ss".into());
                    args.push(cur_seek.to_string());
                }
                args.push(stream_url.clone());

                let t_start = std::time::Instant::now();
                match Command::new(&ffplay_bin)
                    .args(&args)
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()
                {
                    Ok(mut child) => {
                        let pid = child.id();
                        {
                            let mut st = state_ref.lock().await;
                            if let Some(p) = pid { st.child_pids.push(p); }
                        }
                        let mut err_r = child.stderr.take();
                        let status = child.wait().await;
                        let elapsed = t_start.elapsed().as_secs_f32();
                        let mut msg = String::new();
                        if let Some(mut r) = err_r.take() {
                            let _ = r.read_to_string(&mut msg).await;
                        }
                        let msg_trim = msg.trim();
                        if !msg_trim.is_empty() {
                            warn!("ffplay direct stderr: {}", msg_trim);
                        }
                        let still_mine = {
                            let mut st = state_ref.lock().await;
                            st.child_pids.retain(|p| Some(*p) != pid);
                            st.play_gen == my_gen
                        };
                        let ok_exit = status.as_ref().map(|s| s.success()).unwrap_or(false);
                        let net_drop = msg_trim.contains("-10054")
                            || msg_trim.contains("pull function")
                            || msg_trim.contains("IO error")
                            || msg_trim.contains("Connection reset");

                        if !still_mine {
                            played_ok = true;
                            break;
                        }
                        if net_drop && elapsed >= 3.0 && attempt < 4 {
                            cur_seek = cur_seek.saturating_add(elapsed as u64);
                            warn!(
                                "YouTube TLS reset (-10054) at {}s (attempt {}/4) — auto-resuming stream...",
                                cur_seek,
                                attempt + 1
                            );
                            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                            continue;
                        }
                        if elapsed >= 5.0 || (ok_exit && msg_trim.is_empty()) {
                            played_ok = true;
                            break;
                        } else {
                            warn!(
                                "Direct ffplay failed fast ({:.1}s), falling back to yt-dlp pipe...",
                                elapsed
                            );
                            break;
                        }
                    }
                Err(e) => {
                    warn!(
                        "ffplay ({}) not available ({}), falling back to Windows MediaPlayer",
                        ffplay_bin, e
                    );
                    let safe_url = stream_url.replace('\'', "''");
                    let vol_dec = (vol_pct as f32) / 100.0;
                    let ps_script = format!(
                        "Add-Type -AssemblyName presentationCore;                          $p = New-Object System.Windows.Media.MediaPlayer;                          $p.Volume = {:.2};                          $p.Open([uri]'{}');                          $p.Play();                          Start-Sleep -Seconds 2;                          while ($p.Position -lt $p.NaturalDuration.TimeSpan -or -not $p.NaturalDuration.HasTimeSpan) {{ Start-Sleep -Milliseconds 500 }}",
                        vol_dec, safe_url
                    );
                    if let Ok(mut ps_child) = Command::new("powershell")
                        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_script])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .kill_on_drop(true)
                        .spawn()
                    {
                        let _ = ps_child.wait().await;
                    } else {
                        error!("Failed to start fallback Windows MediaPlayer");
                    }
                    played_ok = true;
                    break;
                }
                }
            }
        }

        // 2. Fallback path: yt-dlp pipe (35s startup watchdog to survive Windows PyInstaller unpack)
        if !played_ok && !webpage_url.is_empty() {
            let ff_dir = resolve_ffmpeg_dir(&ffmpeg_bin);
            let mut yt_args: Vec<String> = vec![
                "-f".into(),
                "bestaudio[ext=m4a]/bestaudio/best".into(),
                "--no-playlist".into(),
                "--no-part".into(),
                "--no-progress".into(),
                "--no-warnings".into(),
                "--force-ipv4".into(),
                "--ffmpeg-location".into(),
                ff_dir,
            ];
            if start_secs > 0 {
                yt_args.push("--download-sections".into());
                yt_args.push(format!("*{}-inf", start_secs));
                // Crucial: m4a/ipod muxer rejects non-seekable stdout (-o -), so force streamable Matroska container
                yt_args.push("--downloader-args".into());
                yt_args.push("ffmpeg_o:-f matroska".into());
            }
            yt_args.push("-o".into());
            yt_args.push("-".into());
            yt_args.push(webpage_url.clone());

            let ff_args: Vec<String> = vec![
                "-nodisp".into(),
                "-autoexit".into(),
                "-loglevel".into(),
                "error".into(),
                "-volume".into(),
                vol_pct.to_string(),
                "-i".into(),
                "pipe:0".into(),
            ];

            let yt_res = Command::new(&yt_dlp_bin)
                .args(&yt_args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn();

            let ff_res = Command::new(&ffplay_bin)
                .args(&ff_args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn();

            match (yt_res, ff_res) {
                (Ok(mut yt_child), Ok(mut ff_child)) => {
                    let yt_pid = yt_child.id();
                    let ff_pid = ff_child.id();
                    {
                        let mut st = state_ref.lock().await;
                        if let Some(p) = yt_pid { st.child_pids.push(p); }
                        if let Some(p) = ff_pid { st.child_pids.push(p); }
                    }

                    let yt_out = yt_child.stdout.take();
                    let ff_in = ff_child.stdin.take();
                    let yt_err = yt_child.stderr.take();
                    let ff_err = ff_child.stderr.take();

                    let yt_err_task = tokio::spawn(async move {
                        use tokio::io::{AsyncBufReadExt, BufReader};
                        if let Some(r) = yt_err {
                            let mut lines = BufReader::new(r).lines();
                            while let Ok(Some(line)) = lines.next_line().await {
                                let t = line.trim();
                                if !t.is_empty() { warn!("yt-dlp: {}", t); }
                            }
                        }
                    });
                    let ff_err_task = tokio::spawn(async move {
                        use tokio::io::{AsyncBufReadExt, BufReader};
                        if let Some(r) = ff_err {
                            let mut lines = BufReader::new(r).lines();
                            while let Ok(Some(line)) = lines.next_line().await {
                                let t = line.trim();
                                if !t.is_empty() { warn!("ffplay: {}", t); }
                            }
                        }
                    });

                    let bytes_streamed = Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let bs_clone = bytes_streamed.clone();
                    let pump = tokio::spawn(async move {
                        use std::sync::atomic::Ordering;
                        use tokio::io::AsyncWriteExt;
                        if let (Some(mut r), Some(mut w)) = (yt_out, ff_in) {
                            let mut buf = vec![0u8; 16384];
                            let mut first = true;
                            loop {
                                match r.read(&mut buf).await {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        bs_clone.fetch_add(n as u64, Ordering::Relaxed);
                                        if first {
                                            info!("Music pipe active: streaming audio ({} B first chunk)", n);
                                            first = false;
                                        }
                                        if w.write_all(&buf[..n]).await.is_err() { break; }
                                    }
                                    Err(_) => break,
                                }
                            }
                            let _ = w.shutdown().await;
                        }
                    });

                    let bs_wd = bytes_streamed.clone();
                    let watchdog = async move {
                        for _ in 0..70 {
                            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                            if bs_wd.load(std::sync::atomic::Ordering::Relaxed) > 0 {
                                std::future::pending::<()>().await;
                            }
                        }
                    };

                    let mut timed_out = false;
                    tokio::select! {
                        _ = ff_child.wait() => {}
                        _ = watchdog => { timed_out = true; }
                    };
                    pump.abort();
                    if timed_out {
                        warn!("yt-dlp fallback pipe timed out after 35s");
                        if let Some(p) = yt_pid { force_kill_pid(p); }
                        if let Some(p) = ff_pid { force_kill_pid(p); }
                    }
                    let _ = yt_child.kill().await;
                    let _ = yt_child.wait().await;
                    let _ = ff_child.kill().await;
                    let _ = ff_child.wait().await;
                    yt_err_task.abort();
                    ff_err_task.abort();

                    let mut st = state_ref.lock().await;
                    st.child_pids.retain(|p| Some(*p) != yt_pid && Some(*p) != ff_pid);
                }
                (yt_r, ff_r) => {
                    if let Ok(mut c) = yt_r { let _ = c.kill().await; }
                    if let Ok(mut c) = ff_r { let _ = c.kill().await; }
                    warn!("yt-dlp|ffplay fallback pipe unavailable");
                }
            }
        }

        let mut started_next = false;
        for _attempt in 0..5 {
            let need_refill = {
                let st = state_ref.lock().await;
                st.play_gen == my_gen && !st.paused_for_voice && st.queue.is_empty()
            };
            if need_refill {
                refill_music_queue(&state_ref, my_gen).await;
            }
            let next_item: Option<(String, String, String, String, u8)> = {
                let mut st = state_ref.lock().await;
                if st.play_gen == my_gen && !st.paused_for_voice {
                    if let Some((n_url, n_title)) = st.queue.pop_front() {
                        if let Some(vid) = extract_yt_id(&n_url) {
                            record_recent_id(&mut st.recent_ids, &vid);
                        }
                        Some((n_url, n_title, st.yt_dlp_bin.clone(), st.ffmpeg_bin.clone(), st.volume_pct))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            let Some((next_url, fallback_title, yt_b, ff_b, vol_b)) = next_item else {
                break;
            };
            info!("Auto-advancing to next track in queue: {}", fallback_title);
            if let Some((res_title, res_stream)) = resolve_single_track(&yt_b, &next_url).await {
                let mut st = state_ref.lock().await;
                if st.play_gen == my_gen && !st.paused_for_voice {
                    let final_title = if res_title.is_empty() { fallback_title } else { res_title };
                    st.title = final_title.clone();
                    st.webpage_url = next_url.clone();
                    st.stream_url = res_stream.clone();
                    st.started_at = Some(std::time::Instant::now());
                    st.offset_secs = 0;
                    st.playing = true;
                    let remaining = st.queue.len();
                    info!("Playing next track on PC: {} (vol={}%, {} left in queue)", final_title, vol_b, remaining);
                    let handle = spawn_pc_player(
                        state_ref.clone(),
                        yt_b,
                        ff_b,
                        next_url,
                        res_stream,
                        vol_b,
                        0,
                        my_gen,
                    );
                    st.task = Some(handle);
                }
                started_next = true;
                break;
            } else {
                warn!("Skipping unresolvable queued PC track: {}", fallback_title);
            }
        }
        if !started_next {
            let mut st = state_ref.lock().await;
            if st.play_gen == my_gen && !st.paused_for_voice {
                st.playing = false;
                st.title.clear();
                st.webpage_url.clear();
                st.stream_url.clear();
                st.started_at = None;
                st.offset_secs = 0;
                info!("PC music playback ended (queue empty)");
            }
        }
    })
}


/// Android MediaPlayer.setVolume() is linear in amplitude while human hearing is logarithmic.
/// A 2.2 power curve makes 50% (~0.22) sound genuinely half as loud and 20% (~0.03) a soft night background.
fn phone_perceptual_gain(volume_pct: u8) -> f32 {
    let x = (volume_pct.min(100) as f32) / 100.0;
    if x <= 0.0 { 0.0 } else { x.powf(2.2).clamp(0.0, 1.0) }
}

fn spawn_phone_control(phone_url: String, endpoint: &'static str) {
    let base = phone_url.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        return;
    }
    let url = format!("{}{}", base, endpoint);
    tokio::spawn(async move {
        let _ = music_lan_client().post(&url).timeout(std::time::Duration::from_secs(5)).send().await;
    });
}

fn music_lan_client() -> &'static reqwest::Client {
    static LAN: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    LAN.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .pool_max_idle_per_host(4)
            .timeout(std::time::Duration::from_secs(45))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn spawn_phone_volume(phone_url: String, volume_pct: u8) {
    let base = phone_url.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        warn!("Cannot set Phone music volume: gallery_llm_url is empty");
        return;
    }
    let gain = phone_perceptual_gain(volume_pct);
    let url = format!("{}/v1/audio/music/volume?volume={:.4}", base, gain);
    tokio::spawn(async move {
        match music_lan_client()
            .post(&url)
            .json(&serde_json::json!({ "volume": gain }))
            .send()
            .await
        {
            Ok(resp) => info!("Phone music volume -> {}% (gain={:.3}) HTTP {}", volume_pct, gain, resp.status()),
            Err(e) => warn!("Phone music volume POST failed ({}): {}", url, e),
        }
    });
}

fn spawn_phone_player(
    state_ref: Arc<Mutex<MusicInner>>,
    phone_url: String,
    webpage_url: String,
    stream_url: String,
    volume_pct: u8,
    offset_secs: u64,
    my_gen: u64,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let base = phone_url.trim().trim_end_matches('/').to_string();
        if base.is_empty() {
            warn!("Phone music output selected, but gallery_llm_url is empty");
            let mut st = state_ref.lock().await;
            if st.play_gen == my_gen {
                st.playing = false;
            }
            return;
        }

        let vol = phone_perceptual_gain(volume_pct);
        let seek_ms = offset_secs.saturating_mul(1000);
        let client = music_lan_client().clone();

        // Download to local cache (fast 2MB Range chunks) then upload raw audio file to phone MediaPlayer
        let play_url = format!("{}/v1/audio/music/play?volume={:.4}&seek_ms={}", base, vol, seek_ms);
        let started_ok = if let Some(local_p) = stream_url.strip_prefix("local://") {
            if let Ok(bytes) = tokio::fs::read(local_p).await {
                client
                    .post(&play_url)
                    .header("Content-Type", "application/octet-stream")
                    .body(bytes)
                    .send()
                    .await
                    .map(|r| r.status().is_success())
                    .unwrap_or(false)
            } else {
                false
            }
        } else if extract_youtube_id(&stream_url).is_some()
            || (cfg!(target_os = "android") && extract_youtube_id(&webpage_url).is_some())
        {
            let vid = extract_youtube_id(&stream_url)
                .or_else(|| extract_youtube_id(&webpage_url))
                .unwrap_or_default();
            let yt_url = format!("https://music.youtube.com/watch?v={}", vid);
            let body = serde_json::json!({
                "youtube_url": yt_url,
                "video_id": vid,
                "volume": vol,
                "seek_ms": seek_ms
            });
            info!("Starting background YouTube Music WebView on phone ({}): {}", base, yt_url);
            match client.post(&play_url).json(&body).send().await {
                Ok(r) if r.status().is_success() => true,
                Ok(r) => {
                    let st = r.status();
                    let body_t = r.text().await.unwrap_or_default();
                    warn!("Phone WebView YouTube play HTTP {}: {}", st, body_t.chars().take(160).collect::<String>());
                    false
                }
                Err(e) => {
                    warn!("Phone WebView YouTube play error: {}", e);
                    false
                }
            }
        } else {
            let cache_key = if webpage_url.is_empty() { &stream_url } else { &webpage_url };
            let mut cached_opt = download_stream_to_cache(cache_key, &stream_url).await;

            // Fallback to system yt-dlp direct download (desktop only; Android has no yt-dlp binary)
            #[cfg(not(target_os = "android"))]
            if cached_opt.is_none() && !webpage_url.is_empty() {
                let yt_bin = state_ref.lock().await.yt_dlp_bin.clone();
                let dst = music_cache_path(cache_key);
                let tmp = dst.with_extension("ytdl.part");
                let _ = std::fs::remove_file(&tmp);
                info!("Music cache fallback via yt-dlp for phone speaker: {}", webpage_url);
                let mut cmd = Command::new(&yt_bin);
                cmd.args([
                    "--force-ipv4",
                    "--no-playlist",
                    "-f", "bestaudio[ext=m4a]/bestaudio[ext=webm]/bestaudio/best",
                    "--max-filesize", "180M",
                    "--no-part",
                    "-o",
                ])
                .arg(&tmp)
                .arg(&webpage_url)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped());
                #[cfg(target_os = "windows")]
                cmd.creation_flags(0x08000000);
                if let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(40), cmd.output()).await {
                    if out.status.success() {
                        if let Ok(meta) = std::fs::metadata(&tmp) {
                            if meta.len() > 32_768 {
                                let _ = std::fs::rename(&tmp, &dst);
                                cached_opt = Some(dst);
                            }
                        }
                    } else {
                        let err_s = String::from_utf8_lossy(&out.stderr);
                        warn!("yt-dlp cache fallback failed: {}", err_s.chars().take(180).collect::<String>());
                    }
                } else {
                    warn!("yt-dlp cache fallback timed out (40s)");
                }
                let _ = std::fs::remove_file(&tmp);
            }

            if let Some(cached_path) = cached_opt {
                if let Ok(bytes) = tokio::fs::read(&cached_path).await {
                    info!("Uploading {} KB cached audio to phone speaker ({})", bytes.len() / 1024, base);
                    match client
                        .post(&play_url)
                        .header("Content-Type", "application/octet-stream")
                        .body(bytes)
                        .send()
                        .await
                    {
                        Ok(r) if r.status().is_success() => true,
                        Ok(r) => {
                            let st = r.status();
                            let body_t = r.text().await.unwrap_or_default();
                            warn!("Phone music upload HTTP {}: {}", st, body_t.chars().take(160).collect::<String>());
                            false
                        }
                        Err(e) => {
                            warn!("Phone music upload error: {}", e);
                            false
                        }
                    }
                } else {
                    false
                }
            } else {
                // Last-resort fallback: send direct URL to phone MediaPlayer
                let body = serde_json::json!({
                    "url": stream_url,
                    "user_agent": get_last_resolved_ua().unwrap_or_else(|| pick_googlevideo_ua(&stream_url).to_string()),
                    "volume": vol,
                    "seek_ms": seek_ms
                });
                match client.post(&play_url).json(&body).send().await {
                    Ok(r) if r.status().is_success() => true,
                    Ok(r) => {
                        let st = r.status();
                        let body_t = r.text().await.unwrap_or_default();
                        warn!("Phone direct URL play HTTP {}: {}", st, body_t.chars().take(160).collect::<String>());
                        false
                    }
                    Err(e) => {
                        warn!("Phone direct URL play error: {}", e);
                        false
                    }
                }
            }
        };

        if !started_ok {
            warn!("Phone music start failed for current track ({}) — auto-skipping to next track", play_url);
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        } else {
            // Poll phone playback status until track finishes or generation changes
            let status_url = format!("{}/v1/audio/music/status", base);
            let mut consecutive_idle = 0u8;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                {
                    let st = state_ref.lock().await;
                    if st.play_gen != my_gen {
                        return;
                    }
                    if st.paused_for_voice {
                        continue;
                    }
                }
                let Ok(resp) = client
                    .get(&status_url)
                    .timeout(std::time::Duration::from_secs(5))
                    .send()
                    .await
                else {
                    consecutive_idle += 1;
                    if consecutive_idle >= 4 {
                        break;
                    }
                    continue;
                };
                if let Ok(v) = resp.json::<serde_json::Value>().await {
                    let is_playing = v.get("playing").and_then(|x| x.as_bool()).unwrap_or(false);
                    let is_paused = v.get("paused").and_then(|x| x.as_bool()).unwrap_or(false);
                    if is_playing || is_paused {
                        consecutive_idle = 0;
                    } else {
                        consecutive_idle += 1;
                        if consecutive_idle >= 2 {
                            break;
                        }
                    }
                }
            }
        }

        // Auto-advance to next track in queue on phone (endless radio + skip bad links)
        let mut started_next = false;
        for _attempt in 0..5 {
            let need_refill = {
                let st = state_ref.lock().await;
                st.play_gen == my_gen && !st.paused_for_voice && st.queue.is_empty()
            };
            if need_refill {
                refill_music_queue(&state_ref, my_gen).await;
            }
            let next_item: Option<(String, String, String, u8, String)> = {
                let mut st = state_ref.lock().await;
                if st.play_gen == my_gen && !st.paused_for_voice {
                    if let Some((n_url, n_title)) = st.queue.pop_front() {
                        if let Some(vid) = extract_yt_id(&n_url) {
                            record_recent_id(&mut st.recent_ids, &vid);
                        }
                        Some((n_url, n_title, st.yt_dlp_bin.clone(), st.volume_pct, st.phone_url.clone()))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            let Some((next_url, fallback_title, yt_b, vol_b, p_url)) = next_item else {
                break;
            };
            info!("Auto-advancing next track on Phone: {}", fallback_title);
            if let Some((res_title, res_stream)) = resolve_single_track(&yt_b, &next_url).await {
                let mut st = state_ref.lock().await;
                if st.play_gen == my_gen && !st.paused_for_voice {
                    let final_title = if res_title.is_empty() { fallback_title } else { res_title };
                    st.title = final_title.clone();
                    st.webpage_url = next_url.clone();
                    st.stream_url = res_stream.clone();
                    st.started_at = Some(std::time::Instant::now());
                    st.offset_secs = 0;
                    st.playing = true;
                    let handle = spawn_phone_player(
                        state_ref.clone(),
                        p_url,
                        next_url,
                        res_stream,
                        vol_b,
                        0,
                        my_gen,
                    );
                    st.task = Some(handle);
                }
                started_next = true;
                break;
            } else {
                warn!("Skipping unresolvable queued Phone track: {}", fallback_title);
            }
        }
        if !started_next {
            let mut st = state_ref.lock().await;
            if st.play_gen == my_gen && !st.paused_for_voice {
                st.playing = false;
                st.title.clear();
                st.webpage_url.clear();
                st.stream_url.clear();
                st.started_at = None;
                st.offset_secs = 0;
                info!("Phone music playback ended (queue empty)");
            }
        }
    })
}

impl MusicManager {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(MusicInner {
                playing: false,
                title: String::new(),
                query: String::new(),
                webpage_url: String::new(),
                stream_url: String::new(),
                yt_dlp_bin: "yt-dlp".to_string(),
                ffmpeg_bin: "ffmpeg".to_string(),
                volume_pct: 65,
                output_target: "pc".to_string(),
                phone_url: String::new(),
                started_at: None,
                offset_secs: 0,
                paused_for_voice: false,
                play_gen: 0,
                child_pids: Vec::new(),
                queue: VecDeque::new(),
                recent_ids: load_music_history(),
                recent_queries: load_music_queries_history(),
                task: None,
            })),
        }
    }

    /// v53.252: Returns up to 5 recent real music queries/tracks Sasha actually played.
    pub async fn recent_taste_summary(&self) -> Vec<String> {
        let st = self.state.lock().await;
        st.recent_queries.iter().rev().take(5).cloned().collect()
    }

    /// v53.252: Picks a query from Sasha's real listening history (for P4 Play button when queue is empty).
    pub async fn pick_history_query(&self) -> Option<String> {
        let st = self.state.lock().await;
        if st.recent_queries.is_empty() {
            return None;
        }
        let idx = (chrono::Utc::now().timestamp().unsigned_abs() as usize) % st.recent_queries.len();
        st.recent_queries.get(idx).cloned()
    }

    pub async fn set_phone_url(&self, url: String) {
        remember_phone_url(&url);
        let mut inner = self.state.lock().await;
        inner.phone_url = url.trim().trim_end_matches('/').to_string();
    }

    /// Applies new music volume immediately to the currently active output (Phone, PC, or ESP32).
    pub async fn set_volume(&self, volume_pct: u8, output_target: &str, phone_url: &str) -> String {
        let vol = volume_pct.min(100);
        let mut inner = self.state.lock().await;
        inner.volume_pct = vol;
        if !output_target.trim().is_empty() {
            inner.output_target = output_target.trim().to_string();
        }
        if !phone_url.trim().is_empty() {
            remember_phone_url(phone_url);
            inner.phone_url = phone_url.trim().trim_end_matches('/').to_string();
        }
        let target = inner.output_target.clone();
        if target.eq_ignore_ascii_case("phone") {
            spawn_phone_volume(inner.phone_url.clone(), vol);
            return "phone".to_string();
        }
        if target.eq_ignore_ascii_case("pc")
            && inner.playing
            && !inner.paused_for_voice
            && (!inner.webpage_url.is_empty() || !inner.stream_url.is_empty())
        {
            if let Some(started) = inner.started_at.take() {
                inner.offset_secs = inner.offset_secs.saturating_add(started.elapsed().as_secs());
            }
            inner.play_gen = inner.play_gen.wrapping_add(1);
            let my_gen = inner.play_gen;
            kill_all_children(&mut inner.child_pids);
            if let Some(handle) = inner.task.take() {
                handle.abort();
            }
            inner.started_at = Some(std::time::Instant::now());
            let handle = spawn_pc_player(
                self.state.clone(),
                inner.yt_dlp_bin.clone(),
                inner.ffmpeg_bin.clone(),
                inner.webpage_url.clone(),
                inner.stream_url.clone(),
                vol,
                inner.offset_secs,
                my_gen,
            );
            inner.task = Some(handle);
            info!("Live PC music volume -> {}% (resumed at {}s)", vol, inner.offset_secs);
            return "pc".to_string();
        }
        target
    }

    pub async fn check_binaries(yt_dlp: &str, ffmpeg: &str) -> (bool, bool) {
        #[cfg(target_os = "android")]
        {
            let _ = (yt_dlp, ffmpeg);
            return (true, true);
        }
        static CACHE: std::sync::OnceLock<
            std::sync::Mutex<Option<(String, String, bool, bool, std::time::Instant)>>,
        > = std::sync::OnceLock::new();
        let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
        if let Ok(guard) = cache.lock() {
            if let Some((ref prev_yt, ref prev_ff, yt_ok, ff_ok, ts)) = *guard {
                if prev_yt == yt_dlp
                    && prev_ff == ffmpeg
                    && ts.elapsed() < std::time::Duration::from_secs(300)
                {
                    return (yt_ok, ff_ok);
                }
            }
        }
        let yt = Command::new(yt_dlp)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false);
        let ff = Command::new(ffmpeg)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false);
        if let Ok(mut guard) = cache.lock() {
            *guard = Some((
                yt_dlp.to_string(),
                ffmpeg.to_string(),
                yt,
                ff,
                std::time::Instant::now(),
            ));
        }
        (yt, ff)
    }

    pub async fn status(&self, yt_dlp: &str, ffmpeg: &str) -> MusicStatus {
        let (yt_ok, ff_ok) = Self::check_binaries(yt_dlp, ffmpeg).await;
        let inner = self.state.lock().await;
        MusicStatus {
            playing: inner.playing || inner.paused_for_voice,
            title: inner.title.clone(),
            query: inner.query.clone(),
            yt_dlp_ok: yt_ok,
            ffmpeg_ok: ff_ok,
        }
    }

    pub async fn is_pc_playing(&self) -> bool {
        let inner = self.state.lock().await;
        inner.playing && !inner.output_target.eq_ignore_ascii_case("esp32")
    }

    pub async fn stop(&self) {
        let mut inner = self.state.lock().await;
        if inner.output_target.eq_ignore_ascii_case("phone") && !inner.phone_url.is_empty() {
            spawn_phone_control(inner.phone_url.clone(), "/v1/audio/music/stop");
        }
        inner.play_gen = inner.play_gen.wrapping_add(1);
        inner.paused_for_voice = false;
        kill_all_children(&mut inner.child_pids);
        if let Some(handle) = inner.task.take() {
            handle.abort();
        }
        inner.playing = false;
        inner.title.clear();
        inner.query.clear();
        inner.webpage_url.clear();
        inner.stream_url.clear();
        inner.started_at = None;
        inner.offset_secs = 0;
        inner.queue.clear();
    }

    pub async fn next_track(&self) -> Result<String, String> {
        let next_item = {
            let mut inner = self.state.lock().await;
            if let Some((n_url, n_title)) = inner.queue.pop_front() {
                inner.play_gen = inner.play_gen.wrapping_add(1);
                inner.paused_for_voice = false;
                kill_all_children(&mut inner.child_pids);
                if let Some(h) = inner.task.take() {
                    h.abort();
                }
                Some((
                    n_url,
                    n_title,
                    inner.yt_dlp_bin.clone(),
                    inner.ffmpeg_bin.clone(),
                    inner.volume_pct,
                    inner.play_gen,
                ))
            } else {
                None
            }
        };
        let Some((next_url, fallback_title, yt_b, ff_b, vol_b, my_gen)) = next_item else {
            return Err("В очереди больше нет треков".to_string());
        };
        let (res_title, res_stream) = resolve_single_track(&yt_b, &next_url)
            .await
            .ok_or_else(|| "Не удалось загрузить следующий трек".to_string())?;
        let final_title = if res_title.is_empty() { fallback_title } else { res_title };
        let state_ref = self.state.clone();
        let mut inner = self.state.lock().await;
        if inner.play_gen != my_gen {
            return Ok(final_title);
        }
        inner.title = final_title.clone();
        inner.webpage_url = next_url.clone();
        inner.stream_url = res_stream.clone();
        inner.started_at = Some(std::time::Instant::now());
        inner.offset_secs = 0;
        inner.playing = true;
        let handle = if inner.output_target.eq_ignore_ascii_case("phone") && !inner.phone_url.is_empty() {
            spawn_phone_player(state_ref, inner.phone_url.clone(), next_url, res_stream, vol_b, 0, my_gen)
        } else {
            spawn_pc_player(state_ref, yt_b, ff_b, next_url, res_stream, vol_b, 0, my_gen)
        };
        inner.task = Some(handle);
        info!("Skipped to next track on PC: {}", final_title);
        Ok(final_title)
    }


    /// Pauses PC music automatically during a voice conversation so speakers don't interfere with the mic.
    pub async fn pause_for_voice(&self) {
        let mut inner = self.state.lock().await;
        if !inner.playing || inner.paused_for_voice || inner.output_target.eq_ignore_ascii_case("esp32") {
            return;
        }
        if let Some(started) = inner.started_at.take() {
            inner.offset_secs = inner.offset_secs.saturating_add(started.elapsed().as_secs());
        }
        inner.paused_for_voice = true;
        if inner.output_target.eq_ignore_ascii_case("phone") && !inner.phone_url.is_empty() {
            spawn_phone_control(inner.phone_url.clone(), "/v1/audio/music/pause");
            info!("Paused Phone music for voice conversation ({})", inner.title);
            return;
        }
        inner.playing = false;
        inner.play_gen = inner.play_gen.wrapping_add(1);
        kill_all_children(&mut inner.child_pids);
        if let Some(handle) = inner.task.take() {
            handle.abort();
        }
        info!("Paused PC music for voice conversation at {}s ({})", inner.offset_secs, inner.title);
    }

    /// Resumes PC music from the exact paused second once the voice conversation finishes.
    pub async fn resume_after_voice(&self) {
        let mut inner = self.state.lock().await;
        if !inner.paused_for_voice || (inner.webpage_url.is_empty() && inner.stream_url.is_empty()) {
            return;
        }
        inner.paused_for_voice = false;
        if inner.output_target.eq_ignore_ascii_case("phone") && !inner.phone_url.is_empty() {
            spawn_phone_control(inner.phone_url.clone(), "/v1/audio/music/resume");
            info!("Resumed Phone music ({})", inner.title);
            return;
        }
        inner.playing = true;
        inner.play_gen = inner.play_gen.wrapping_add(1);
        let my_gen = inner.play_gen;
        inner.started_at = Some(std::time::Instant::now());
        let handle = spawn_pc_player(
            self.state.clone(),
            inner.yt_dlp_bin.clone(),
            inner.ffmpeg_bin.clone(),
            inner.webpage_url.clone(),
            inner.stream_url.clone(),
            inner.volume_pct,
            inner.offset_secs,
            my_gen,
        );
        inner.task = Some(handle);
        info!("Resumed PC music from {}s ({})", inner.offset_secs, inner.title);
    }

    /// Searches via yt-dlp and plays music on Windows PC speakers (piped via yt-dlp -> ffplay)
    /// or streams to ESP32 if output_target == "esp32".
    pub async fn play(
        &self,
        query: String,
        yt_dlp_bin: String,
        ffmpeg_bin: String,
        volume_pct: u8,
        output_target: String,
        audio_tx: broadcast::Sender<Vec<u8>>,
    ) -> Result<String, String> {
        self.stop().await;
        let my_gen = { self.state.lock().await.play_gen };

        let query = if query.starts_with("http://") || query.starts_with("https://") {
            query
        } else {
            let cleaned = sanitize_music_query(&query);
            if cleaned != query {
                info!("Music query sanitized: '{}' -> '{}'", query, cleaned);
            }
            cleaned
        };
        let mut pre_queued: Vec<(String, String)> = Vec::new();
        let search_arg = if query.starts_with("http://") || query.starts_with("https://") {
            query.clone()
        } else {
            // Fast flat-playlist discovery of 18 candidates to avoid repeating the same #1 YouTube hit
            let flat_query = format!("ytsearch25:{}", query);
            let mut chosen_url: Option<String> = None;
            if let Ok(flat_out) = Command::new(&yt_dlp_bin)
                .args([
                    "--flat-playlist",
                    "--no-warnings",
                    "--force-ipv4",
                    "--print",
                    "%(id)s\t%(duration)s\t%(title)s",
                    &flat_query,
                ])
                .output()
                .await
            {
                if flat_out.status.success() {
                    let txt = String::from_utf8_lossy(&flat_out.stdout);
                    let mut short_cands: Vec<(String, String)> = Vec::new();
                    let mut long_cands: Vec<(String, String)> = Vec::new();
                    for line in txt.lines() {
                        let mut parts = line.splitn(3, '\t');
                        let id = parts.next().unwrap_or("").trim();
                        let dur_s = parts.next().unwrap_or("").trim();
                        let t = parts.next().unwrap_or("").trim();
                        let dur_sec: f64 = dur_s.parse().unwrap_or(0.0);
                        if id.len() >= 8
                            && !short_cands.iter().any(|(x, _)| x == id)
                            && !long_cands.iter().any(|(x, _)| x == id)
                        {
                            // Keep normal tracks (<20 min) separate from giant 1-2h mixes (>120 MB)
                            if dur_sec > 4500.0 {
                                long_cands.push((id.to_string(), t.to_string()));
                            } else {
                                short_cands.push((id.to_string(), t.to_string()));
                            }
                        }
                    }
                    let all_cands = if !short_cands.is_empty() { short_cands } else { long_cands };
                    if !all_cands.is_empty() {
                        let recent_snap: Vec<String> = {
                            self.state.lock().await.recent_ids.iter().cloned().collect()
                        };
                        let mut fresh: Vec<(String, String)> = all_cands
                            .iter()
                            .filter(|(id, _)| !recent_snap.contains(id))
                            .cloned()
                            .collect();
                        if fresh.is_empty() {
                            // All 18 were played recently — fall back to full list shuffled
                            fresh = all_cands.clone();
                        }
                        let top_was_played = recent_snap.contains(&all_cands[0].0);
                        let is_mix = is_mix_or_genre_query(&query);

                        let (picked_id, rest) = if is_mix || top_was_played {
                            shuffle_slice(&mut fresh);
                            let first = fresh.remove(0);
                            (first.0, fresh)
                        } else {
                            // Exact song request not recently played: keep #1 exact, shuffle the rest
                            let first = all_cands[0].0.clone();
                            let mut rem: Vec<(String, String)> = fresh
                                .into_iter()
                                .filter(|(id, _)| id != &first)
                                .collect();
                            shuffle_slice(&mut rem);
                            (first, rem)
                        };

                        chosen_url = Some(format!("https://www.youtube.com/watch?v={}", picked_id));
                        for (id, t) in rest.into_iter().take(20) {
                            pre_queued.push((format!("https://www.youtube.com/watch?v={}", id), t));
                        }
                        info!(
                            "Music smart-pick for '{}' (mix={}, top_played={}): {} (+{} shuffled in queue)",
                            query, is_mix, top_was_played, picked_id, pre_queued.len()
                        );
                    }
                }
            }
            chosen_url.unwrap_or_else(|| format!("ytsearch1:{}", query))
        };

        info!("Resolving YouTube stream: {}", search_arg);
        let yt_attempt = Command::new(&yt_dlp_bin)
            .args([
                "-f",
                "bestaudio[ext=m4a]/bestaudio/best",
                "--no-playlist",
                "--no-warnings",
                "--force-ipv4",
                "--print",
                "title",
                "--print",
                "webpage_url",
                "--print",
                "url",
                &search_arg,
            ])
            .output()
            .await;

        let (title, webpage_url, stream_url) = match yt_attempt {
            Ok(out) if out.status.success() => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
                if lines.len() >= 2 {
                    let t = lines[0].trim().to_string();
                    let (wu, su) = if lines.len() >= 3 {
                        (lines[1].trim().to_string(), lines[2].trim().to_string())
                    } else {
                        (search_arg.clone(), lines[1].trim().to_string())
                    };
                    (t, wu, su)
                } else {
                    let (t, wu, su, q) = resolve_youtube_innertube(&query).await?;
                    if pre_queued.is_empty() { pre_queued = q; }
                    (t, wu, su)
                }
            }
            _ => {
                info!("yt-dlp unavailable, using built-in Rust YouTube InnerTube resolver for '{}'", query);
                let (t, wu, su, q) = resolve_youtube_innertube(&query).await?;
                if pre_queued.is_empty() { pre_queued = q; }
                (t, wu, su)
            }
        };
        let vol_pct = volume_pct.min(100);
        let play_on_esp32 = output_target.eq_ignore_ascii_case("esp32");
        #[allow(unused_mut)]
        let mut phone_url_cur = { self.state.lock().await.phone_url.clone() };
        #[cfg(target_os = "android")]
        if phone_url_cur.is_empty() {
            phone_url_cur = "http://127.0.0.1:8770".to_string();
            self.state.lock().await.phone_url = phone_url_cur.clone();
        }
        let play_on_phone = (output_target.eq_ignore_ascii_case("phone") || cfg!(target_os = "android")) && !phone_url_cur.is_empty();

        info!(
            "Playing music on {}: {} (vol={}%)",
            if play_on_phone { "Phone" } else if play_on_esp32 { "ESP32" } else { "PC" },
            title,
            vol_pct
        );

        let state_ref = self.state.clone();
        let title_ret = title.clone();
        let query_store = query.clone();
        let web_store = webpage_url.clone();
        let url_store = stream_url.clone();
        let yt_store = yt_dlp_bin.clone();
        let ff_store = ffmpeg_bin.clone();
        let out_store = output_target.clone();

        // Abort if stop() or a newer play() ran while yt-dlp was searching
        {
            let mut inner = self.state.lock().await;
            if inner.play_gen != my_gen {
                return Ok(title_ret);
            }
            kill_all_children(&mut inner.child_pids);
            if let Some(h) = inner.task.take() {
                h.abort();
            }
        }

        let handle = if play_on_phone {
            spawn_phone_player(
                state_ref,
                phone_url_cur,
                webpage_url,
                stream_url,
                vol_pct,
                0,
                my_gen,
            )
        } else if !play_on_esp32 {
            spawn_pc_player(
                state_ref,
                yt_dlp_bin,
                ffmpeg_bin,
                webpage_url,
                stream_url,
                vol_pct,
                0,
                my_gen,
            )
        } else {
            let vol_f = (vol_pct as f32) / 100.0;
            tokio::spawn(async move {
                let mut child = match Command::new(&ffmpeg_bin)
                    .args([
                        "-reconnect",
                        "1",
                        "-reconnect_streamed",
                        "1",
                        "-reconnect_delay_max",
                        "5",
                        "-i",
                        &stream_url,
                        "-vn",
                        "-f",
                        "s16le",
                        "-acodec",
                        "pcm_s16le",
                        "-ar",
                        "24000",
                        "-ac",
                        "1",
                        "-af",
                        &format!("volume={:.2}", vol_f),
                        "-loglevel",
                        "error",
                        "pipe:1",
                    ])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                {
                    Ok(c) => c,
                    Err(e) => {
                        error!("Failed to spawn ffmpeg: {}", e);
                        let mut st = state_ref.lock().await;
                        st.playing = false;
                        return;
                    }
                };

                let Some(mut stdout) = child.stdout.take() else {
                    let mut st = state_ref.lock().await;
                    st.playing = false;
                    return;
                };

                let chunk_bytes = 1920; // 40ms @ 24kHz mono s16le
                let mut buf = vec![0u8; chunk_bytes];
                let mut next_send = tokio::time::Instant::now() - std::time::Duration::from_millis(240);

                loop {
                    let mut filled = 0;
                    while filled < chunk_bytes {
                        match stdout.read(&mut buf[filled..]).await {
                            Ok(0) => break,
                            Ok(n) => filled += n,
                            Err(e) => {
                                warn!("ffmpeg read error: {}", e);
                                filled = 0;
                                break;
                            }
                        }
                    }
                    if filled == 0 {
                        break;
                    }
                    let now = tokio::time::Instant::now();
                    if next_send > now {
                        tokio::time::sleep_until(next_send).await;
                    } else if now > next_send + std::time::Duration::from_millis(400) {
                        next_send = now - std::time::Duration::from_millis(240);
                    }
                    let mut frame = Vec::with_capacity(1 + filled);
                    frame.push(0x03u8);
                    frame.extend_from_slice(&buf[..filled]);
                    let _ = audio_tx.send(frame);
                    let dur = std::time::Duration::from_micros((filled as u64 * 1_000_000) / 48_000);
                    next_send += dur;
                }

                let _ = child.kill().await;
                let mut st = state_ref.lock().await;
                st.playing = false;
                st.title.clear();
                info!("ESP32 music playback ended");
            })
        };

        {
            let mut inner = self.state.lock().await;
            inner.playing = true;
            inner.title = title;
            inner.query = query_store.clone();
            inner.webpage_url = web_store.clone();
            inner.stream_url = url_store;
            inner.yt_dlp_bin = yt_store.clone();
            inner.ffmpeg_bin = ff_store;
            inner.volume_pct = vol_pct;
            inner.output_target = out_store;
            inner.started_at = Some(std::time::Instant::now());
            inner.offset_secs = 0;
            inner.paused_for_voice = false;
            inner.task = Some(handle);
        }

        // Record played track into persistent music_history.json & load pre-shuffled queue
        {
            let mut inner = self.state.lock().await;
            if let Some(vid) = extract_yt_id(&web_store).or_else(|| extract_yt_id(&search_arg)) {
                record_recent_id(&mut inner.recent_ids, &vid);
            }
            record_recent_query(&mut inner.recent_queries, &query_store);
            if !play_on_esp32 && !pre_queued.is_empty() && inner.play_gen == my_gen {
                let cnt = pre_queued.len();
                for it in pre_queued.drain(..) {
                    inner.queue.push_back(it);
                }
                info!("Music auto-playlist queued {} shuffled fresh tracks for '{}'", cnt, query_store);
            }
        }

        // Fallback background auto-playlist only if pre_queued was empty
        if false && !play_on_esp32 && !query_store.starts_with("http://") && !query_store.starts_with("https://") {
            let st_q = self.state.clone();
            let q_bg = query_store.clone();
            let yt_bg = yt_store.clone();
            let first_url = web_store.clone();
            tokio::spawn(async move {
                let search10 = format!("ytsearch10:{}", q_bg);
                if let Ok(out) = Command::new(&yt_bg)
                    .args([
                        "--flat-playlist",
                        "--no-warnings",
                        "--force-ipv4",
                        "--print",
                        "%(id)s\t%(title)s",
                        &search10,
                    ])
                    .output()
                    .await
                {
                    if out.status.success() {
                        let txt = String::from_utf8_lossy(&out.stdout);
                        let mut items = Vec::new();
                        for line in txt.lines() {
                            let mut parts = line.splitn(2, '\t');
                            let id = parts.next().unwrap_or("").trim();
                            let t = parts.next().unwrap_or("").trim();
                            if id.len() >= 8 {
                                let url = format!("https://www.youtube.com/watch?v={}", id);
                                if !first_url.contains(id) {
                                    items.push((url, t.to_string()));
                                }
                            }
                        }
                        if !items.is_empty() {
                            let mut inner = st_q.lock().await;
                            if inner.play_gen == my_gen {
                                let cnt = items.len();
                                for it in items {
                                    inner.queue.push_back(it);
                                }
                                info!("Music auto-playlist queued {} more tracks for '{}'", cnt, q_bg);
                            }
                        }
                    }
                }
            });
        }

        Ok(title_ret)
    }
}

/// v53.185: Strip conversational LLM fluff ("милый", "чтобы было уютно", "любая") from YouTube music queries.
pub fn sanitize_music_query(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return trimmed.to_string();
    }
    let mut s = trimmed.to_string();
    // Strip multi-word conversational phrases first (case-insensitive via lowercase match)
    let multi_phrases = [
        "чтобы было уютно",
        "чтобы было приятно",
        "чтобы было",
        "чтоб было",
        "под настроение",
        "для настроения",
        "для души",
        "для тебя",
        "для саши",
        "для нас",
        "что-нибудь",
        "что нибудь",
        "какую-нибудь",
        "какую нибудь",
        "какой-нибудь",
        "какой нибудь",
    ];
    for ph in multi_phrases {
        loop {
            let low = s.to_lowercase();
            if let Some(pos) = low.find(ph) {
                let end = pos + ph.len();
                if s.is_char_boundary(pos) && s.is_char_boundary(end) {
                    s.replace_range(pos..end, " ");
                    continue;
                }
            }
            break;
        }
    }

    let stop_words = [
        "милый", "дорогой", "хороший", "родной", "солнышко", "зай", "зайка",
        "пожалуйста", "любая", "любую", "любой", "уютно", "уютную", "уютная",
        "включи", "поставь", "сыграй", "запусти", "чтобы", "чтоб", "было",
    ];
    let mut kept: Vec<String> = Vec::new();
    for tok in s.split_whitespace() {
        let clean_tok = tok.trim_matches(|c: char| matches!(c, ',' | '.' | '!' | '?' | ';' | ':' | '"' | '«' | '»' | '(' | ')' | '…'));
        if clean_tok.is_empty() {
            continue;
        }
        let low_tok = clean_tok.to_lowercase();
        if stop_words.iter().any(|w| *w == low_tok) {
            continue;
        }
        kept.push(clean_tok.to_string());
    }

    let mut out = kept.join(" ");
    let low_out = out.to_lowercase();
    if out.is_empty() {
        return "популярная музыка хиты".to_string();
    }
    // If only a single bare mood adjective remained ("спокойная", "весёлая"), append "музыка" for clean YouTube results
    let single_moods = [
        "спокойная", "спокойную", "спокойный", "веселая", "весёлая", "веселую",
        "грустная", "грустную", "красивая", "хорошая", "бодрая", "энергичная",
        "тихая", "нежная", "романтичная", "атмосферная", "душевная",
    ];
    if kept.len() == 1 && single_moods.iter().any(|m| *m == low_out) {
        out.push_str(" музыка");
    }
    out
}

#[cfg(test)]
mod music_query_tests {
    use super::sanitize_music_query;

    #[test]
    fn test_sanitize_music_query_strips_fluff() {
        assert_eq!(
            sanitize_music_query("любая спокойная, чтобы было уютно, милый"),
            "спокойная музыка"
        );
        assert_eq!(sanitize_music_query("Bearwolf - Феникс"), "Bearwolf - Феникс");
        assert_eq!(
            sanitize_music_query("русские хиты 2000х ремиксы"),
            "русские хиты 2000х ремиксы"
        );
        assert_eq!(
            sanitize_music_query("что-нибудь под настроение, милый!"),
            "популярная музыка хиты"
        );
    }
}

#[cfg(test)]
mod music_v2133_tests {
    use super::*;

    #[test]
    fn extract_youtube_id_handles_urls_and_bare_ids() {
        assert_eq!(
            extract_youtube_id("https://www.youtube.com/watch?v=2WOx450fopI&t=10"),
            Some("2WOx450fopI".to_string())
        );
        assert_eq!(
            extract_youtube_id("https://youtu.be/tE4jIDLQoWc"),
            Some("tE4jIDLQoWc".to_string())
        );
        assert_eq!(
            extract_youtube_id("-TQ4xnkICp0"),
            Some("-TQ4xnkICp0".to_string())
        );
        assert_eq!(extract_youtube_id("atlantida project лучшие песни"), None);
    }

    #[test]
    fn pick_googlevideo_ua_matches_innertube_client_param() {
        assert!(pick_googlevideo_ua("https://rr1.googlevideo.com/videoplayback?c=ANDROID_VR&id=1").contains("vr.oculus"));
        assert!(pick_googlevideo_ua("https://rr1.googlevideo.com/videoplayback?c=IOS&id=1").contains("ios.youtube"));
        assert!(pick_googlevideo_ua("https://rr1.googlevideo.com/videoplayback?c=ANDROID&id=1").contains("android.youtube"));
    }
}
