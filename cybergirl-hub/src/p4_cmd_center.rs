use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use tracing::{info, warn};

use crate::state::AppState;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ace2ProTelemetry {
    pub online: bool,
    pub battery_pct: i32,
    pub temp_c: f32,
    pub last_decode_tps: f32,
    pub avail_ram_mb: i32,
    pub in_flight: i32,
    pub model: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct P4TuyaEntry {
    pub id: String,
    pub name: String,
    pub switch_code: String,
    pub on: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct P4PowerEntry {
    pub status: String,
    pub next: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct P4UserSideEntry {
    pub active_count: usize,
    pub top_task: String,
}

#[derive(Debug, Clone)]
pub struct P4CmdCenterCache {
    pub p4_http_port: u16,
    pub ace2pro: Ace2ProTelemetry,
    pub tuya: Vec<P4TuyaEntry>,
    pub power: P4PowerEntry,
    pub userside: P4UserSideEntry,
}

impl Default for P4CmdCenterCache {
    fn default() -> Self {
        Self {
            p4_http_port: 8080,
            ace2pro: Ace2ProTelemetry::default(),
            tuya: Vec::new(),
            power: P4PowerEntry {
                status: "Черга 3.1: нет данных".to_string(),
                next: String::new(),
            },
            userside: P4UserSideEntry::default(),
        }
    }
}

/// Find connected ESP32-P4 LAN IP + HTTP upload port.
pub async fn resolve_p4_endpoint(state: &AppState) -> Option<(String, u16)> {
    let port = state.p4_cmd_cache.read().await.p4_http_port;
    let port = if port == 0 { 8080 } else { port };
    let devs = state.devices.read().await;
    // Prefer a device explicitly identifying as P4 / Sophia
    for d in devs.values() {
        let low = d.name.to_lowercase();
        if (low.contains("p4") || low.contains("sophia")) && !d.ip.trim().is_empty() {
            return Some((d.ip.clone(), port));
        }
    }
    // Fallback to any connected ESP32 device
    for d in devs.values() {
        if !d.ip.trim().is_empty() {
            return Some((d.ip.clone(), port));
        }
    }
    None
}

/// Build the `p4_cmd_center` JSON payload consumed by ESP32-P4 r26 (`GET /api/status` & WS `cmd_center`).
pub async fn build_p4_cmd_center_json(state: &AppState) -> Value {
    let cache = state.p4_cmd_cache.read().await.clone();
    let cfg = state.config.read().await.clone();
    let alert = state.alert_status.read().await.clone();
    let threat = state.latest_threat.read().await.clone();
    let music = state.music.status(&cfg.yt_dlp_path, &cfg.ffmpeg_path).await;

    let sky_active = threat.severity.eq_ignore_ascii_case("CRITICAL")
        || threat.severity.eq_ignore_ascii_case("HIGH")
        || alert.active;
    let sky_text = if threat.severity.eq_ignore_ascii_case("CRITICAL")
        || threat.severity.eq_ignore_ascii_case("HIGH")
    {
        let mut s = String::new();
        if !threat.label.trim().is_empty() {
            s.push_str(threat.label.trim());
        }
        if !threat.summary.trim().is_empty() {
            if !s.is_empty() {
                s.push_str(": ");
            }
            s.push_str(threat.summary.trim());
        }
        if s.is_empty() {
            "КРИТИЧЕСКАЯ УГРОЗА".to_string()
        } else {
            s
        }
    } else if alert.active {
        format!("ПОВІТРЯНА ТРИВОГА ({})", alert.region)
    } else {
        String::new()
    };

    let music_track = if music.playing && !music.title.trim().is_empty() {
        music.title.clone()
    } else if music.playing && !music.query.trim().is_empty() {
        music.query.clone()
    } else {
        String::new()
    };

    let tuya_arr: Vec<Value> = cache
        .tuya
        .iter()
        .take(12)
        .map(|d| {
            json!({
                "id": d.id,
                "name": d.name,
                "on": d.on
            })
        })
        .collect();

    json!({
        "ace2pro": {
            "online": cache.ace2pro.online,
            "battery_pct": cache.ace2pro.battery_pct,
            "temp_c": cache.ace2pro.temp_c,
            "last_decode_tps": cache.ace2pro.last_decode_tps,
            "avail_ram_mb": cache.ace2pro.avail_ram_mb,
            "in_flight": cache.ace2pro.in_flight,
            "model": cache.ace2pro.model
        },
        "sky_critical": {
            "active": sky_active,
            "text": sky_text
        },
        "tuya": tuya_arr,
        "power": {
            "status": cache.power.status,
            "next": cache.power.next
        },
        "music_track": music_track,
        "userside": {
            "active_count": cache.userside.active_count,
            "top_task": cache.userside.top_task
        }
    })
}

/// Push current command center state to all connected ESP32-P4 devices over WebSocket.
pub async fn broadcast_cmd_center_to_p4(state: &AppState) {
    if state.devices.read().await.is_empty() || state.is_voice_speaking_now() {
        return;
    }
    let payload = build_p4_cmd_center_json(state).await;
    state.send_device_json(&json!({
        "type": "cmd_center",
        "data": payload
    }));
}

async fn refresh_ace2pro(state: &AppState) {
    let (base, gallery_api_key) = {
        let c = state.config.read().await;
        (c.gallery_llm_url.trim().trim_end_matches('/').to_string(), c.gallery_llm_api_key.clone())
    };
    if base.is_empty() {
        return;
    }
    let url = format!("{}/health", base);
    let res = crate::config::apply_bearer_auth(
        state
            .http_lan
            .get(&url)
            .timeout(std::time::Duration::from_millis(2500)),
        &gallery_api_key,
    )
    .send()
    .await;
    let mut tele = Ace2ProTelemetry::default();
    if let Ok(resp) = res {
        if resp.status().is_success() {
            if let Ok(v) = resp.json::<Value>().await {
                tele.online = true;
                tele.battery_pct = v
                    .get("battery_pct")
                    .or_else(|| v.get("battery"))
                    .and_then(|x| x.as_i64())
                    .unwrap_or(-1) as i32;
                let mut tc = v
                    .get("temp_c")
                    .or_else(|| v.get("battery_temp_c"))
                    .or_else(|| v.get("battery_temp"))
                    .or_else(|| v.get("temperature_c"))
                    .or_else(|| v.get("soc_temp_c"))
                    .or_else(|| v.get("thermal_temp_c"))
                    .or_else(|| v.get("battery").and_then(|b| b.get("temp_c").or_else(|| b.get("temperature"))))
                    .or_else(|| v.get("thermal").and_then(|t| t.get("temp_c").or_else(|| t.get("soc_temp_c"))))
                    .and_then(|x| x.as_f64())
                    .unwrap_or(0.0);
                if tc > 100.0 {
                    tc /= 10.0;
                }
                tele.temp_c = tc as f32;
                tele.last_decode_tps = v
                    .get("last_decode_tps")
                    .or_else(|| v.get("decode_tps"))
                    .or_else(|| v.get("tokens_per_sec"))
                    .and_then(|x| x.as_f64())
                    .unwrap_or(0.0) as f32;
                tele.avail_ram_mb = v
                    .get("avail_ram_mb")
                    .or_else(|| v.get("free_ram_mb"))
                    .or_else(|| v.get("free_mem_mb"))
                    .and_then(|x| x.as_i64())
                    .unwrap_or(0) as i32;
                tele.in_flight = v
                    .get("in_flight")
                    .and_then(|x| x.as_i64())
                    .unwrap_or(0) as i32;
                tele.model = v
                    .get("loaded_model")
                    .or_else(|| v.get("model"))
                    .or_else(|| v.get("active_model"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("Gemma 4 E4B")
                    .to_string();
            }
        }
    }
    state.p4_cmd_cache.write().await.ace2pro = tele;
}

async fn refresh_tuya(state: &AppState) {
    let cfg = state.config.read().await.clone();
    if cfg.tuya_access_id.trim().is_empty() || cfg.tuya_access_secret.trim().is_empty() {
        return;
    }
    if let Ok(devs) = crate::tuya::list_devices_cached(&cfg, false).await {
        let mut out = Vec::new();
        for d in devs {
            let cat = d.category.to_lowercase();
            let nm_low = d.name.to_lowercase();
            if matches!(cat.as_str(), "wsdcg" | "pir" | "mcs" | "ywbj" | "rqbj" | "sj" | "hps")
                || nm_low.contains("sensor")
                || nm_low.contains("датчик")
            {
                continue;
            }
            if d.switch_code.is_empty() && d.switch_codes.is_empty() {
                continue;
            }
            let sw = if !d.switch_code.is_empty() {
                d.switch_code.clone()
            } else {
                d.switch_codes[0].clone()
            };
            out.push(P4TuyaEntry {
                id: d.id,
                name: d.name,
                switch_code: sw,
                on: d.is_on.unwrap_or(false),
            });
            if out.len() >= 12 {
                break;
            }
        }
        state.p4_cmd_cache.write().await.tuya = out;
    }
}

async fn refresh_power(state: &AppState) {
    let sched_opt = crate::zoe_power::get_live_schedule().await.ok();
    let raw = crate::zoe_power::format_queue_status("3.1", sched_opt.as_deref(), None);
    let clean = raw.replace(['⚡', '💡', '🔌', '🟢', '🔴', '🟡'], "");
    let mut lines = clean.lines().map(|l| l.trim()).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("Черга 3.1: ок").to_string();
    let second = lines.next().unwrap_or("").to_string();
    state.p4_cmd_cache.write().await.power = P4PowerEntry {
        status: first.chars().take(60).collect(),
        next: second.chars().take(60).collect(),
    };
}

async fn refresh_userside(state: &AppState) {
    let cfg = state.config.read().await.clone();
    if !cfg.userside_enabled || cfg.userside_api_key.trim().is_empty() {
        return;
    }
    if let Ok((tasks, _)) = crate::userside::fetch_open_tasks(&cfg, 20, None).await {
        let count = tasks.len();
        let top = tasks
            .first()
            .map(|t| {
                let addr = if !t.address.trim().is_empty() {
                    t.address.trim()
                } else {
                    t.type_name.trim()
                };
                format!("#{} {}", t.id, addr).chars().take(58).collect::<String>()
            })
            .unwrap_or_else(|| "Нет активных задач".to_string());
        state.p4_cmd_cache.write().await.userside = P4UserSideEntry {
            active_count: count,
            top_task: top,
        };
    }
}

/// Background poller keeping P4 Command Center telemetry fresh with minimal load.
pub fn spawn_p4_cmd_center_poller(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick_count: u64 = 0;
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(15));
        loop {
            interval.tick().await;
            refresh_ace2pro(&state).await;
            if tick_count % 2 == 0 {
                refresh_tuya(&state).await;
            }
            let _ = (&refresh_userside, &refresh_power);
            tick_count = tick_count.wrapping_add(1);
            // Do NOT blast cmd_center over real-time audio /ws/device every 15s (P4 polls GET /api/status over HTTP).
        }
    });
}

/// Handle interactive touch actions sent from ESP32-P4 Right Tile (`cmd_action`).
pub async fn handle_p4_cmd_action(state: Arc<AppState>, val: &Value) {
    let action = val.get("action").and_then(|v| v.as_str()).unwrap_or("");
    match action {
        "tuya_toggle" => {
            let dev_id = val.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            if dev_id.is_empty() {
                return;
            }
            let cfg = state.config.read().await.clone();
            let cached = state
                .p4_cmd_cache
                .read()
                .await
                .tuya
                .iter()
                .find(|d| d.id == dev_id)
                .cloned();
            let (sw_code, cur_on, name) = if let Some(c) = cached {
                (c.switch_code, c.on, c.name)
            } else {
                match crate::tuya::get_device_info(&cfg, dev_id).await {
                    Ok(d) => (
                        if !d.switch_code.is_empty() {
                            d.switch_code
                        } else {
                            "switch_1".to_string()
                        },
                        d.is_on.unwrap_or(false),
                        d.name,
                    ),
                    Err(e) => {
                        warn!("[P4 CMD] Tuya lookup {} failed: {}", dev_id, e);
                        return;
                    }
                }
            };
            let target = !cur_on;
            match crate::tuya::send_switch_command(&cfg, dev_id, &sw_code, target).await {
                Ok(_) => {
                    info!("[P4 CMD] Tuya '{}' -> {}", name, if target { "ON" } else { "OFF" });
                    state
                        .push_log(
                            "tool",
                            format!("📱 P4 Tuya: «{}» → {}", name, if target { "ВКЛ" } else { "ВЫКЛ" }),
                        )
                        .await;
                    {
                        let mut c = state.p4_cmd_cache.write().await;
                        if let Some(item) = c.tuya.iter_mut().find(|d| d.id == dev_id) {
                            item.on = target;
                        }
                    }
                    broadcast_cmd_center_to_p4(&state).await;
                }
                Err(e) => {
                    warn!("[P4 CMD] Tuya toggle '{}' failed: {}", name, e);
                    state
                        .push_log("system", format!("❌ P4 Tuya «{}»: {}", name, e))
                        .await;
                }
            }
        }
        "music_toggle" => {
            if state.music.is_pc_playing().await {
                state.music.stop().await;
                state.push_log("tool", "📱 P4 Музыка: стоп").await;
            } else {
                let cfg = state.config.read().await.clone();
                let st = state.music.status(&cfg.yt_dlp_path, &cfg.ffmpeg_path).await;
                let q = if !st.query.trim().is_empty() && !crate::music::is_cliche_cyberpunk_music_query(&st.query) {
                    st.query
                } else if let Some(hist_q) = state.music.pick_history_query().await {
                    hist_q
                } else {
                    let mem_music = {
                        let mem = state.memory.read().await;
                        mem.facts
                            .iter()
                            .rev()
                            .find(|m| {
                                if m.invalidated_at.is_some() { return false; }
                                let low = m.fact.to_lowercase();
                                low.contains("музык") || low.contains("песн") || low.contains("трек") || low.contains("слуша")
                            })
                            .map(|m| m.fact.chars().take(60).collect::<String>())
                    };
                    mem_music.unwrap_or_else(|| "популярные хиты микс".to_string())
                };
                let _ = state.music.play(q.clone(), cfg.yt_dlp_path.clone(), cfg.ffmpeg_path.clone(), cfg.music_volume, cfg.music_output.clone(), state.device_audio_tx.clone()).await;
                state.push_log("tool", format!("📱 P4 Музыка: запуск «{}»", q)).await;
            }
            broadcast_cmd_center_to_p4(&state).await;
        }
        "music_next" => {
            match state.music.next_track().await {
                Ok(msg) => {
                    state.push_log("tool", format!("📱 P4 Музыка: {}", msg)).await;
                }
                Err(e) => {
                    state.push_log("system", format!("❌ P4 Следующий трек: {}", e)).await;
                }
            }
            broadcast_cmd_center_to_p4(&state).await;
        }
        _ => {}
    }
}

fn sanitize_clip_stem(raw: &str) -> String {
    let mut trimmed = raw.trim();
    for ext in [".mjpg", ".mjpeg", ".mp4", ".gif", ".webm", ".mov"] {
        if trimmed.len() > ext.len() && trimmed[trimmed.len() - ext.len()..].eq_ignore_ascii_case(ext) {
            trimmed = &trimmed[..trimmed.len() - ext.len()];
            break;
        }
    }
    let mut out = String::new();
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            if out.len() >= 28 {
                break;
            }
        } else if ch == ' ' && !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    if out.is_empty() {
        format!("clip_{}", chrono::Local::now().format("%H%M%S"))
    } else {
        out
    }
}

/// Transcode arbitrary video/GIF bytes into ESP32-P4 HW-JPEG Baseline SOF0 YUV420 352x352@25fps MJPEG
/// and stream over Wi-Fi to `POST http://<p4_ip>:8080/api/anim/upload?name=<stem>`.
pub async fn push_clip_bytes_to_p4(
    state: Arc<AppState>,
    input_bytes: Vec<u8>,
    input_ext: &str,
    clip_name: &str,
) -> Result<Value, String> {
    let (p4_ip, p4_port) = resolve_p4_endpoint(&state)
        .await
        .ok_or_else(|| "ESP32-P4 не подключён к CyberGirl Hub (нет активного WebSocket)".to_string())?;
    let stem = sanitize_clip_stem(clip_name);
    let ext_low = input_ext.trim().trim_start_matches('.').to_lowercase();

    let mjpg_bytes = if ext_low == "mjpg" || ext_low == "mjpeg" {
        input_bytes
    } else {
        let cfg = state.config.read().await.clone();
        let ffmpeg = if cfg.ffmpeg_path.trim().is_empty() {
            "ffmpeg".to_string()
        } else {
            cfg.ffmpeg_path.clone()
        };
        let tmp_dir = std::env::temp_dir();
        let uid = uuid::Uuid::new_v4().to_string();
        let in_path = tmp_dir.join(format!("p4_in_{}.{}", uid, if ext_low.is_empty() { "mp4" } else { &ext_low }));
        let out_path = tmp_dir.join(format!("p4_out_{}.mjpg", uid));
        tokio::fs::write(&in_path, &input_bytes)
            .await
            .map_err(|e| format!("Не удалось записать временный видеофайл: {}", e))?;

        let status = tokio::process::Command::new(&ffmpeg)
            .args([
                "-y",
                "-i",
                &in_path.to_string_lossy(),
                "-vf",
                "scale=352:352:force_original_aspect_ratio=increase,crop=352:352,fps=25",
                "-c:v",
                "mjpeg",
                "-q:v",
                "6",
                "-pix_fmt",
                "yuvj420p",
                "-an",
                "-f",
                "mjpeg",
                &out_path.to_string_lossy(),
            ])
            .output()
            .await
            .map_err(|e| format!("Ошибка запуска ffmpeg ({}): {}", ffmpeg, e))?;

        let _ = tokio::fs::remove_file(&in_path).await;
        if !status.status.success() {
            let _ = tokio::fs::remove_file(&out_path).await;
            let err_s = String::from_utf8_lossy(&status.stderr);
            let tail: String = err_s.chars().rev().take(240).collect::<String>().chars().rev().collect();
            return Err(format!("ffmpeg не смог перекодировать клип: {}", tail.trim()));
        }
        let bytes = tokio::fs::read(&out_path)
            .await
            .map_err(|e| format!("Не удалось прочитать выходной MJPEG: {}", e))?;
        let _ = tokio::fs::remove_file(&out_path).await;
        bytes
    };

    if mjpg_bytes.len() < 1024 {
        return Err("Получился слишком маленький MJPEG-файл (<1 КБ)".to_string());
    }
    let total_kb = mjpg_bytes.len() / 1024;
    let url = format!("http://{}:{}/api/anim/upload?name={}", p4_ip, p4_port, stem);
    info!("[P4 CLIP] Pushing {}.mjpg ({} KB) -> {}", stem, total_kb, url);

    let resp = state
        .http_lan
        .post(&url)
        .header("Content-Type", "application/octet-stream")
        .timeout(std::time::Duration::from_secs(90))
        .body(mjpg_bytes)
        .send()
        .await
        .map_err(|e| format!("Не удалось отправить клип на ESP32-P4 ({}): {}", url, e))?;

    let status_code = resp.status();
    let body_text = resp.text().await.unwrap_or_default();
    if !status_code.is_success() {
        return Err(format!("ESP32-P4 отклонил загрузку (HTTP {}): {}", status_code, body_text));
    }
    let parsed = serde_json::from_str::<Value>(&body_text)
        .unwrap_or_else(|_| json!({ "ok": true, "raw": body_text }));

    state
        .push_log(
            "system",
            format!("🎬 Клип {}.mjpg ({} КБ) загружен на ESP32-P4 ({})", stem, total_kb, p4_ip),
        )
        .await;

    Ok(json!({
        "ok": true,
        "name": format!("{}.mjpg", stem),
        "kb": total_kb,
        "p4_ip": p4_ip,
        "p4_response": parsed
    }))
}

/// Read a local file from PC disk, transcode to 352x352 25fps MJPEG if needed, and push to P4 over Wi-Fi.
pub async fn push_clip_file_to_p4(
    state: Arc<AppState>,
    path: &str,
    clip_name: Option<&str>,
) -> Result<Value, String> {
    let p = Path::new(path.trim());
    if !p.exists() {
        return Err(format!("Файл не найден: {}", p.display()));
    }
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("mp4")
        .to_string();
    let stem = clip_name
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .or_else(|| p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string()))
        .unwrap_or_else(|| "clip".to_string());
    let bytes = tokio::fs::read(p)
        .await
        .map_err(|e| format!("Ошибка чтения {}: {}", p.display(), e))?;
    push_clip_bytes_to_p4(state, bytes, &ext, &stem).await
}

/// Fetch list of MJPEG clips currently stored on ESP32-P4 `/sdcard/anim/`.
pub async fn list_p4_clips(state: Arc<AppState>) -> Result<Value, String> {
    let (p4_ip, p4_port) = resolve_p4_endpoint(&state)
        .await
        .ok_or_else(|| "ESP32-P4 не подключён".to_string())?;
    let url = format!("http://{}:{}/api/anim/list", p4_ip, p4_port);
    let resp = state
        .http_lan
        .get(&url)
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await
        .map_err(|e| format!("Ошибка запроса {}: {}", url, e))?;
    let txt = resp.text().await.unwrap_or_default();
    serde_json::from_str::<Value>(&txt).map_err(|_| format!("Невалидный ответ от P4: {}", txt))
}
