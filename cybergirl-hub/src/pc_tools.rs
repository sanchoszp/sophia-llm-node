use serde_json::{json, Value};
use sysinfo::System;
#[allow(unused_imports)]
use tokio::process::Command;

struct CachedPcTelemetry {
    sys: System,
    os_name: String,
    last_val: Option<Value>,
    last_at: Option<std::time::Instant>,
}

fn pc_telemetry_cache() -> &'static std::sync::Mutex<CachedPcTelemetry> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<CachedPcTelemetry>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let os_name = System::long_os_version().unwrap_or_else(|| "Windows".into());
        std::sync::Mutex::new(CachedPcTelemetry {
            sys,
            os_name,
            last_val: None,
            last_at: None,
        })
    })
}

/// v53.255: Fast cached PC telemetry (no System::new_all() process scan, 4s TTL cache).
/// First cold call samples CPU delta once; subsequent calls reuse live System state in <1 ms.
pub fn get_pc_status() -> Value {
    let mut guard = match pc_telemetry_cache().lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    if let (Some(ts), Some(val)) = (guard.last_at, guard.last_val.as_ref()) {
        if ts.elapsed() < std::time::Duration::from_secs(4) {
            return val.clone();
        }
    }
    if guard.last_at.is_none() {
        guard.sys.refresh_cpu_usage();
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    guard.sys.refresh_cpu_usage();
    guard.sys.refresh_memory();

    let cpu_usage = guard.sys.global_cpu_usage();
    let total_mem_gb = guard.sys.total_memory() as f64 / (1024.0 * 1024.0 * 1024.0);
    let used_mem_gb = guard.sys.used_memory() as f64 / (1024.0 * 1024.0 * 1024.0);
    let mem_pct = if total_mem_gb > 0.0 {
        (used_mem_gb / total_mem_gb) * 100.0
    } else {
        0.0
    };

    let cpu_r = (cpu_usage * 10.0).round() / 10.0;
    let ram_r = (mem_pct * 10.0).round() / 10.0;
    let idle_secs = get_pc_idle_secs().unwrap_or(9999);
    let active_window = get_active_window_title().unwrap_or_default();

    let val = json!({
        "cpu_percent": cpu_r,
        "cpu_pct": cpu_r,
        "ram_used_gb": (used_mem_gb * 10.0).round() / 10.0,
        "ram_total_gb": (total_mem_gb * 10.0).round() / 10.0,
        "ram_percent": ram_r,
        "ram_pct": ram_r,
        "idle_secs": idle_secs,
        "active_window": active_window,
        "os": guard.os_name,
        "uptime_minutes": System::uptime() / 60
    });
    guard.last_at = Some(std::time::Instant::now());
    guard.last_val = Some(val.clone());
    val
}

/// Non-blocking async wrapper for Tokio tasks (never stalls async worker threads).
pub async fn get_pc_status_async() -> Value {
    tokio::task::spawn_blocking(get_pc_status)
        .await
        .unwrap_or_else(|_| json!({}))
}

pub async fn pc_media_control(action: &str) -> Result<String, String> {
    let key_code = match action {
        "mute" => 173,
        "vol_down" | "volume_down" => 174,
        "vol_up" | "volume_up" => 175,
        "next" | "next_track" => 176,
        "prev" | "prev_track" => 177,
        "stop" => 178,
        "play_pause" | "pause" | "play" => 179,
        _ => return Err(format!("Unknown media action: {}", action)),
    };

    let repeat = if matches!(action, "vol_up" | "volume_up" | "vol_down" | "volume_down") {
        5
    } else {
        1
    };

    let ps_cmd = format!(
        "$w = New-Object -ComObject WScript.Shell; 1..{} | ForEach-Object {{ $w.SendKeys([char]{}) }}",
        repeat, key_code
    );

    #[cfg(target_os = "windows")]
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_cmd])
        .status()
        .await
        .map_err(|e| e.to_string())?;

    #[cfg(not(target_os = "windows"))]
    let _status = {
        let _ = ps_cmd;
        return Ok(format!("Simulated {} on non-Windows host", action));
    };

    #[cfg(target_os = "windows")]
    if status.success() {
        Ok(format!("Executed media action: {}", action))
    } else {
        Err(format!("PowerShell exited with {}", status))
    }
}

pub async fn open_on_pc(target: &str) -> Result<String, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() || trimmed.contains('&') || trimmed.contains('|') || trimmed.contains(';') {
        return Err("Invalid target string".to_string());
    }

    #[cfg(target_os = "windows")]
    {
        let status = Command::new("cmd")
            .args(["/C", "start", "", trimmed])
            .status()
            .await
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(format!("Opened: {}", trimmed))
        } else {
            Err(format!("Failed to open {}", trimmed))
        }
    }

    #[cfg(not(target_os = "windows"))]
    Ok(format!("Simulated open: {}", trimmed))
}

/// Captures primary Windows screen as a resized JPEG (max width 1024px) for Gemini Live vision
pub async fn capture_pc_screen_jpeg() -> Result<Vec<u8>, String> {
    #[cfg(target_os = "windows")]
    {
        let ps_script = r#"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
$maxW = 1024
if ($bmp.Width -gt $maxW) {
    $newH = [int]($bmp.Height * ($maxW / $bmp.Width))
    $small = New-Object System.Drawing.Bitmap $maxW, $newH
    $g2 = [System.Drawing.Graphics]::FromImage($small)
    $g2.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g2.DrawImage($bmp, 0, 0, $maxW, $newH)
    $g2.Dispose()
    $bmp.Dispose()
    $bmp = $small
}
$ms = New-Object System.IO.MemoryStream
$enc = [System.Drawing.Imaging.ImageCodecInfo]::GetImageEncoders() | Where-Object { $_.MimeType -eq 'image/jpeg' }
$ep = New-Object System.Drawing.Imaging.EncoderParameters 1
$ep.Param[0] = New-Object System.Drawing.Imaging.EncoderParameter ([System.Drawing.Imaging.Encoder]::Quality), 75L
$bmp.Save($ms, $enc, $ep)
$g.Dispose()
$bmp.Dispose()
[Convert]::ToBase64String($ms.ToArray())
"#;

        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", ps_script])
            .output()
            .await
            .map_err(|e| format!("PowerShell error: {}", e))?;

        if !output.status.success() {
            return Err(format!(
                "Screenshot failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }

        let b64 = String::from_utf8_lossy(&output.stdout).trim().to_string();
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("Base64 decode error: {}", e))
    }

    #[cfg(not(target_os = "windows"))]
    Err("Screen capture is supported on Windows hosts".to_string())
}

pub async fn capture_pc_screen_jpeg_sized(max_w: u32, quality: u32) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "windows")]
    {
        let ps_script = format!(r#"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
$maxW = {max_w}
if ($bmp.Width -gt $maxW) {{
    $newH = [int]($bmp.Height * ($maxW / $bmp.Width))
    $small = New-Object System.Drawing.Bitmap $maxW, $newH
    $g2 = [System.Drawing.Graphics]::FromImage($small)
    $g2.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::Bilinear
    $g2.DrawImage($bmp, 0, 0, $maxW, $newH)
    $g2.Dispose()
    $bmp.Dispose()
    $bmp = $small
}}
$ms = New-Object System.IO.MemoryStream
$enc = [System.Drawing.Imaging.ImageCodecInfo]::GetImageEncoders() | Where-Object {{ $_.MimeType -eq 'image/jpeg' }}
$ep = New-Object System.Drawing.Imaging.EncoderParameters 1
$ep.Param[0] = New-Object System.Drawing.Imaging.EncoderParameter ([System.Drawing.Imaging.Encoder]::Quality), {quality}L
$bmp.Save($ms, $enc, $ep)
$g.Dispose()
$bmp.Dispose()
[Convert]::ToBase64String($ms.ToArray())
"#);

        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_script])
            .output()
            .await
            .map_err(|e| format!("PowerShell error: {}", e))?;

        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).to_string());
        }
        let b64 = String::from_utf8_lossy(&output.stdout).trim().to_string();
        use base64::Engine;
        return base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("Base64 decode error: {}", e));
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (max_w, quality);
        Err("Screen capture is supported on Windows hosts".to_string())
    }
}

const SENSITIVE_WINDOW_KEYWORDS: &[&str] = &[
    "privat24", "приват24", "monobank", "монобанк", "oschad", "ощад",
    "парол", "password", "keepass", "bitwarden", "1password", "lastpass",
    "incognito", "инкогнито", "інкогніто", "inprivate", "seed phrase",
    "metamask", "trust wallet", "binance", "bybit", "okx",
];

pub fn sanitize_window_title(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let low = trimmed.to_lowercase();
    if SENSITIVE_WINDOW_KEYWORDS.iter().any(|k| low.contains(k)) {
        return None;
    }
    let clean: String = trimmed.chars().take(90).collect();
    Some(clean)
}

#[cfg(windows)]
pub fn get_active_window_title() -> Option<String> {
    extern "system" {
        fn GetForegroundWindow() -> isize;
        fn GetWindowTextW(hwnd: isize, lp_string: *mut u16, n_max_count: i32) -> i32;
    }
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd == 0 {
            return None;
        }
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        sanitize_window_title(&title)
    }
}

#[cfg(not(windows))]
pub fn get_active_window_title() -> Option<String> {
    None
}

#[cfg(windows)]
pub fn get_pc_idle_secs() -> Option<u64> {
    #[repr(C)]
    struct LastInputInfo {
        cb_size: u32,
        dw_time: u32,
    }
    extern "system" {
        fn GetLastInputInfo(plii: *mut LastInputInfo) -> i32;
        fn GetTickCount() -> u32;
    }
    unsafe {
        let mut lii = LastInputInfo {
            cb_size: std::mem::size_of::<LastInputInfo>() as u32,
            dw_time: 0,
        };
        if GetLastInputInfo(&mut lii) != 0 {
            let now_ms = GetTickCount();
            let diff_ms = now_ms.wrapping_sub(lii.dw_time);
            return Some((diff_ms / 1000) as u64);
        }
    }
    None
}

#[cfg(not(windows))]
pub fn get_pc_idle_secs() -> Option<u64> {
    None
}


fn normalize_bridge_url(raw: &str) -> Option<String> {
    let t = raw.trim().trim_end_matches('/');
    if t.is_empty() {
        return None;
    }
    if t.starts_with("http://") || t.starts_with("https://") {
        Some(t.to_string())
    } else {
        Some(format!("http://{}", t))
    }
}

fn bridge_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub async fn get_pc_status_with_bridge(bridge_url: &str, token: &str) -> Value {
    if let Some(base) = normalize_bridge_url(bridge_url) {
        let mut req = bridge_client(6).get(format!("{}/v1/pc/status", base));
        if !token.trim().is_empty() {
            req = req.header("Authorization", format!("Bearer {}", token.trim()));
        }
        if let Ok(resp) = req.send().await {
            if resp.status().is_success() {
                if let Ok(mut v) = resp.json::<Value>().await {
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert("source".to_string(), json!("pc_bridge"));
                    }
                    return v;
                }
            }
        }
    }
    get_pc_status_async().await
}

pub async fn capture_pc_screen_with_bridge(bridge_url: &str, token: &str, max_w: u32, quality: u32) -> Result<Vec<u8>, String> {
    if let Some(base) = normalize_bridge_url(bridge_url) {
        let mut req = bridge_client(15).get(format!(
            "{}/v1/pc/screenshot?max_w={}&quality={}",
            base, max_w, quality
        ));
        if !token.trim().is_empty() {
            req = req.header("Authorization", format!("Bearer {}", token.trim()));
        }
        let resp = req.send().await.map_err(|e| format!("PC Bridge error: {}", e))?;
        if !resp.status().is_success() {
            return Err(format!("PC Bridge screenshot HTTP {}", resp.status()));
        }
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        return Ok(bytes.to_vec());
    }
    capture_pc_screen_jpeg_sized(max_w, quality).await
}

pub async fn pc_bridge_list_files(bridge_url: &str, token: &str, path: &str) -> Value {
    let Some(base) = normalize_bridge_url(bridge_url) else {
        return json!({ "ok": false, "error": "PC Bridge URL не настроен в веб-панели CyberGirl Hub (pc_bridge_url)" });
    };
    let mut req = bridge_client(10)
        .get(format!("{}/v1/pc/files", base))
        .query(&[("path", path)]);
    if !token.trim().is_empty() {
        req = req.header("Authorization", format!("Bearer {}", token.trim()));
    }
    match req.send().await {
        Ok(r) if r.status().is_success() => r.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
        Ok(r) => json!({ "ok": false, "error": format!("PC Bridge HTTP {}", r.status()) }),
        Err(e) => json!({ "ok": false, "error": format!("PC Bridge недоступен: {}", e) }),
    }
}

pub async fn pc_bridge_read_file(bridge_url: &str, token: &str, path: &str, max_chars: usize) -> Value {
    let Some(base) = normalize_bridge_url(bridge_url) else {
        return json!({ "ok": false, "error": "PC Bridge URL не настроен в веб-панели CyberGirl Hub (pc_bridge_url)" });
    };
    let mut req = bridge_client(10)
        .get(format!("{}/v1/pc/read", base))
        .query(&[("path", path), ("max_chars", &max_chars.to_string())]);
    if !token.trim().is_empty() {
        req = req.header("Authorization", format!("Bearer {}", token.trim()));
    }
    match req.send().await {
        Ok(r) if r.status().is_success() => r.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
        Ok(r) => json!({ "ok": false, "error": format!("PC Bridge HTTP {}", r.status()) }),
        Err(e) => json!({ "ok": false, "error": format!("PC Bridge недоступен: {}", e) }),
    }
}

#[cfg(test)]
mod v53_234_window_tests {
    use super::*;

    #[test]
    fn test_sanitize_window_title_privacy_guard() {
        assert_eq!(
            sanitize_window_title("OLX AI Hunter — Google Chrome").as_deref(),
            Some("OLX AI Hunter — Google Chrome")
        );
        assert!(sanitize_window_title("Приват24 — Вход в личный кабинет").is_none());
        assert!(sanitize_window_title("Bitwarden Password Manager").is_none());
        assert!(sanitize_window_title("Google Chrome (Incognito)").is_none());
        assert!(sanitize_window_title("   ").is_none());
    }
}
