use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, DefaultBodyLimit, Path, Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    routing::{delete, get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::alerts::trigger_alert_notification;
use crate::config::AppConfig;
use crate::gemini::{run_gemini_session, GeminiInbound};
use crate::state::{AppState, DeviceInfo};

const DASHBOARD_HTML: &str = include_str!("dashboard.html");
const CALL_HTML: &str = include_str!("call.html");

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index_page))
        .route("/ws/device", get(ws_device_handler))
        .route("/api/status", get(api_status))
        .route("/api/config", get(api_get_config).post(api_save_config))
        .route("/api/memory", get(api_get_memory).post(api_add_memory))
        .route("/api/diary", get(api_get_diary).delete(api_clear_diary))
        .route("/api/memory/:id", delete(api_delete_memory))
        .route("/api/llm_router", get(api_llm_router_stats))
        .route("/api/memory_db/stats", get(api_memory_db_stats))
        .route("/api/memory_db/search", get(api_memory_db_search))
        .route("/api/memory_db/add", post(api_memory_db_add))
        .route("/api/memory_db/:id", delete(api_memory_db_delete))
        .route("/api/memory_db/compact", post(api_memory_db_compact))
        .route("/api/memory_db/consolidate", post(api_memory_db_consolidate))
        .route("/api/backup/export", post(api_backup_export))
        .route("/api/backup/import", post(api_backup_import))
        .route("/api/backup/download/:filename", get(api_backup_download))
        .route("/api/music/play", post(api_music_play))
        .route("/api/music/stop", post(api_music_stop))
        .route("/api/music/next", post(api_music_next))
        .route("/api/music/volume", post(api_music_volume))
        .route("/api/device/wake", post(api_device_wake))
        .route("/api/userside/test", post(api_userside_test))
        .route("/api/userside/notepad_sync", post(api_userside_notepad_sync))
        .route("/map", get(serve_task_map_page))
        .route("/api/userside/map_data", get(api_userside_map_data))
        .route("/api/tg_mtproto/status", get(api_tg_mtproto_status))
        .route("/api/tg_mtproto/send_code", post(api_tg_mtproto_send_code))
        .route("/api/tg_mtproto/sign_in", post(api_tg_mtproto_sign_in))
        .route("/api/tg_mtproto/sync_xlsx", post(api_tg_mtproto_sync_xlsx))
        .route("/api/alert/test", post(api_alert_test))
        .route("/api/device/emotion", post(api_device_emotion))
        .route("/api/device/display", post(api_device_display))
        .route("/api/device/skin", post(api_device_skin))
        .route("/api/device/activity", post(api_device_activity))
        .route("/api/ota/upload", post(api_ota_upload).layer(DefaultBodyLimit::max(8 * 1024 * 1024)))
        .route("/api/ota/firmware.bin", get(api_ota_download))
        .route("/api/dj", post(api_dj_config))
        .route("/api/weather", post(api_weather_config))
        .route("/api/copilot", post(api_copilot_config))
        .route("/api/proactive/living", post(api_test_living))
        .route("/api/telegram/spontaneous", post(api_tg_spontaneous))
        .route("/api/announce", post(api_announce))
        .route("/api/proactive/morning", post(api_test_morning))
        .route("/api/nvidia/models", get(api_nvidia_models))
        .route("/api/gallery/health", get(api_gallery_health))
        .route("/api/gallery/unload", post(api_gallery_unload))
        .route("/api/bg_llm/health", get(api_bg_llm_health))
        .route("/api/silero/health", get(api_silero_health))
        .route("/api/supertonic/health", get(api_supertonic_health))
        .route("/api/lora/stats", get(api_lora_stats))
        .route("/api/lora/export", get(api_lora_export))
        .route("/api/lora/fix", post(api_lora_fix))
        .route("/api/lora/eval", post(api_lora_eval))
        .route("/api/tools/custom", get(api_custom_tools_list))
        .route("/api/tools/custom/test", post(api_custom_tools_test))
        .route("/api/tools/custom/save", post(api_custom_tools_save))
        .route("/api/tools/custom/run", post(api_custom_tools_run))
        .route("/api/tools/custom/:name", axum::routing::delete(api_custom_tools_delete))
        .route("/api/wiki/status", get(api_wiki_status))
        .route("/api/wiki/search", get(api_wiki_search))
        .route("/api/stt/health", get(api_stt_health))
        .route("/api/nightmare/test", get(api_nightmare_test))
        .route("/api/llmhub_video/test", get(api_llmhub_video_test))
        .route("/api/llmhub_video/pet_clip", post(api_llmhub_pet_clip))
        .route("/api/facefusion/test", get(api_facefusion_test))
        .route("/api/channel/test", post(api_test_channel))
        .route("/call", get(call_page))
        .route("/api/avatar/meta", get(api_avatar_meta))
        .route("/api/avatar/base.jpg", get(api_avatar_base))
        .route("/api/avatar/patch/:name", get(api_avatar_patch))
        .route("/api/pet/interact", post(api_pet_interact))
        .route("/api/pet/launch", post(api_pet_launch))
        .route("/api/threat/latest", get(api_threat_latest))
        .route("/api/pet/live", get(api_pet_live))
        .route("/api/threat/test", post(api_threat_test))
        .route("/api/call/chat", post(api_call_chat))
        .route("/api/call/audio", post(api_call_audio).layer(axum::extract::DefaultBodyLimit::max(12 * 1024 * 1024)))
        .route("/api/life_journal", get(api_get_life_journal))
        .route("/api/life_journal/beat", post(api_trigger_life_beat))
        .route("/api/living_core", get(api_get_living_core))
        .route("/api/living_core/action", post(api_living_core_action))
        .route("/api/thoughts", get(api_get_thoughts))
        .route("/api/thoughts/now", post(api_trigger_thought_now))
        .route("/api/thoughts/config", post(api_set_thoughts_config))
        .route("/api/p4/live_look.rgb565", get(api_p4_live_look_rgb565))
        .route("/api/p4/live_look", post(api_p4_live_look_trigger))
        .route("/api/p4/push_clip", post(api_p4_push_clip))
        .route("/api/p4/clips", get(api_p4_list_clips))
        .route("/led-bridge", get(led_bridge_page))
        .route("/api/led/state", get(api_led_state))
        .route("/api/led", post(api_led_command))
        .route("/api/phone/music", post(api_post_phone_music))
        .route("/api/phone/notification", post(api_post_phone_notification))
        .route("/api/consciousness", get(api_get_consciousness))
        .route("/api/sleep_memrl", get(api_get_sleep_memrl))
        .route("/api/telemetry", get(api_get_telemetry))
        .route("/ws/led", get(ws_led_handler))
        .route("/api/vitals", get(api_get_vitals).post(api_post_vitals))
        .route("/api/self_arch", get(api_get_self_arch))
        .route("/api/modules", get(api_get_modules))
        .route("/api/self_arch/decision", post(api_self_arch_decision))
        .route("/api/watch_together", post(api_watch_together))
        .route("/api/agi/status", get(api_agi_status))
        .route("/api/camera/latest.jpg", get(api_camera_latest_jpg))
        .route("/api/camera/analyze", post(api_camera_analyze))
        .route("/api/tuya/devices", get(api_tuya_devices))
        .route("/api/zoe/schedule", get(api_zoe_schedule))
        .route("/api/tuya/sync_cloud", post(api_tuya_sync_cloud))
        .route("/api/tuya/local_device", post(api_tuya_save_local_device))
        .route("/api/tuya/toggle", post(api_tuya_toggle))
        .route("/api/tuya/schedules", get(api_tuya_get_schedules).post(api_tuya_add_schedule))
        .route("/api/tuya/schedules/:id", delete(api_tuya_delete_schedule))
        .route("/api/tuya/schedules/:id/toggle", post(api_tuya_toggle_schedule))
        .route("/api/tuya/cycles", post(api_tuya_add_cycle))
        .route("/api/tuya/cycles/:id", delete(api_tuya_delete_cycle))
        .route("/api/tuya/cycles/:id/toggle", post(api_tuya_toggle_cycle))
        .route("/api/tuya/cycles/:id/flip", post(api_tuya_flip_cycle))
        .route("/api/local_chat/messages", get(api_local_chat_messages))
        .route("/api/local_chat/messages/:id", delete(api_local_chat_delete))
        .route("/api/local_chat/send", post(api_local_chat_send).layer(DefaultBodyLimit::max(12 * 1024 * 1024)))
        .route("/api/local_chat/media/:name", get(api_local_chat_media))
        .route("/api/local_chat/voice", post(api_local_chat_voice).layer(DefaultBodyLimit::max(12 * 1024 * 1024)))
        .route("/api/local_chat/tts", post(api_local_chat_tts))
        .with_state(state)
}

async fn index_page() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

async fn api_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config.read().await.clone();
    let alert = state.alert_status.read().await.clone();
    let weather = state.weather.read().await.clone();
    let (living_mood, _) = state.living_mood_summary().await;
    let relationship = state.relationship.read().await.clone();
    let devices: Vec<DeviceInfo> = state.devices.read().await.values().cloned().collect();
    let logs: Vec<_> = state.logs.read().await.iter().cloned().collect();
    let music = state.music.status(&cfg.yt_dlp_path, &cfg.ffmpeg_path).await;
    let inbrowse_ok = crate::web_tools::check_inbrowse(&cfg.inbrowse_path).await;
    let mem_count = state.memory.read().await.facts.len();

    Json(json!({
        "platform": if cfg!(target_os = "android") { "android" } else { std::env::consts::OS },
        "data_dir": crate::config::data_dir().to_string_lossy(),
        "has_api_key": !cfg.gallery_llm_url.trim().is_empty(),
        "model": cfg.gemini_model,
        "voice": cfg.gemini_voice,
        "alert": alert,
        "weather": weather,
        "devices": devices,
        "music": music,
        "inbrowse_ok": inbrowse_ok,
        "memory_count": mem_count,
        "last_thought": state.thought_stream.read().await.last_thought_text.clone(),
        "dj_enabled": state.dj_enabled.load(Ordering::Relaxed),
        "dj_sensitivity": f32::from_bits(state.dj_sensitivity.load(Ordering::Relaxed)),
        "screen_copilot_enabled": state.screen_copilot_enabled.load(Ordering::Relaxed),
        "screen_copilot_interval_ms": state.screen_copilot_interval_ms.load(Ordering::Relaxed),
        "living_mood": living_mood,
        "relationship": relationship,
        "watch_together_enabled": state.watch_together_enabled.load(Ordering::Relaxed),
        "watch_together_interval_sec": state.watch_together_interval_sec.load(Ordering::Relaxed),
        "latest_threat": state.latest_threat.read().await.clone(),
        "life_journal": state.life_journal.read().await.clone(),
        "living_core": state.living_core.read().await.clone(),
        "knowledge_graph_count": state.knowledge_graph.read().await.triplets.len(),
        "self_arch": state.self_arch.read().await.clone(),
        "device_cam_frames": state.device_cam_frames.load(Ordering::Relaxed),
        "device_cam_age_ms": state.device_cam_jpeg.read().await.as_ref().map(|(_, ts, _)| {
            let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
            now.saturating_sub(*ts)
        }),
        "device_cam_active": state.device_cam_jpeg.read().await.as_ref().map(|(_, ts, _)| {
            let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
            now.saturating_sub(*ts) < 8000
        }).unwrap_or(false),
        "device_cam_last_desc": state.device_cam_last_desc.read().await.clone(),
        "p4_cmd_center": crate::p4_cmd_center::build_p4_cmd_center_json(&state).await,
        "logs": logs
    }))
}

async fn api_get_config(State(state): State<Arc<AppState>>) -> Json<AppConfig> {
    Json(state.config.read().await.clone())
}

async fn api_save_config(
    State(state): State<Arc<AppState>>,
    Json(new_cfg): Json<AppConfig>,
) -> Json<Value> {
    if let Err(e) = new_cfg.save() {
        return Json(json!({ "ok": false, "error": e }));
    }
    crate::tg_mtproto::set_runtime_creds(new_cfg.tg_mtproto_api_id, &new_cfg.tg_mtproto_api_hash).await;
    crate::supertonic_onnx::set_runtime_defaults(
        &new_cfg.supertonic_voice,
        new_cfg.supertonic_steps,
        new_cfg.supertonic_speed,
    );
    let phone_u = new_cfg.gallery_llm_url.clone();
    *state.config.write().await = new_cfg;
    state.music.set_phone_url(phone_u).await;
    state.push_log("system", "Настройки сохранены").await;
    Json(json!({ "ok": true }))
}


async fn api_get_diary(State(state): State<Arc<AppState>>) -> Json<Value> {
    let d = state.diary.read().await.clone();
    Json(json!({ "entries": d.entries }))
}

async fn api_clear_diary(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.diary.write().await.clear();
    Json(json!({ "ok": true }))
}

async fn api_get_memory(State(state): State<Arc<AppState>>) -> Json<Value> {
    let mem = state.memory.read().await.clone();
    Json(json!({ "facts": mem.facts }))
}

#[derive(Deserialize)]
struct AddMemReq {
    fact: String,
}

async fn api_add_memory(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AddMemReq>,
) -> Json<Value> {
    if req.fact.trim().is_empty() {
        return Json(json!({ "ok": false }));
    }
    let item = state.memory.write().await.add(req.fact.trim().to_string());
    Json(json!({ "ok": true, "item": item }))
}

async fn api_delete_memory(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Json<Value> {
    let removed = state.memory.write().await.remove_matching(&id);
    Json(json!({ "ok": true, "removed": removed }))
}

#[derive(Deserialize)]
struct MusicPlayReq {
    query: String,
}

async fn api_music_play(
    State(state): State<Arc<AppState>>,
    Json(req): Json<MusicPlayReq>,
) -> Json<Value> {
    let cfg = state.config.read().await.clone();
    match state
        .music
        .play(
            req.query,
            cfg.yt_dlp_path,
            cfg.ffmpeg_path,
            cfg.music_volume,
            cfg.music_output,
            state.device_audio_tx.clone(),
        )
        .await
    {
        Ok(title) => {
            state.push_log("system", format!("Музыка: {}", title)).await;
            Json(json!({ "ok": true, "title": title }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_music_stop(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.music.stop().await;
    state.send_device_json(&json!({ "type": "clear_audio" }));
    state.push_log("system", "Музыка остановлена").await;
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct AlertTestReq {
    active: bool,
}

async fn api_alert_test(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AlertTestReq>,
) -> Json<Value> {
    let region = state.alert_status.read().await.region.clone();
    let st = state.clone();
    tokio::spawn(async move {
        trigger_alert_notification(st, req.active, &region).await;
    });
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct EmotionReq {
    emotion: String,
}

async fn api_device_emotion(
    State(state): State<Arc<AppState>>,
    Json(req): Json<EmotionReq>,
) -> Json<Value> {
    state.send_device_json(&json!({ "type": "emotion", "emotion": req.emotion }));
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct DisplayReq {
    brightness: Option<u8>,
    night_mode: Option<bool>,
}

async fn api_device_display(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DisplayReq>,
) -> Json<Value> {
    let mut payload = json!({ "type": "display" });
    if let Some(b) = req.brightness {
        payload["brightness"] = json!(b.min(100));
    }
    if let Some(nm) = req.night_mode {
        payload["night_mode"] = json!(nm);
    }
    state.send_device_json(&payload);
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct SkinReq {
    skin: String,
}

pub fn list_available_skins() -> Vec<String> {
    let mut out = vec!["default".to_string()];
    let root = crate::config::data_dir().join("skins");
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    let n = name.trim();
                    if !n.is_empty() && !n.starts_with('.') && !out.iter().any(|x| x.eq_ignore_ascii_case(n)) {
                        out.push(n.to_string());
                    }
                }
            }
        }
    }
    out.sort();
    out
}

pub async fn apply_active_skin(state: &Arc<AppState>, raw_skin: &str) -> String {
    let skin = raw_skin.trim();
    let effective = if skin.is_empty() { "default".to_string() } else { skin.to_string() };
    {
        let mut cfg = state.config.write().await;
        cfg.active_skin = effective.clone();
        let _ = cfg.save();
    }
    state.send_device_json(&json!({ "type": "skin", "skin": effective }));
    for dev in state.devices.write().await.values_mut() {
        dev.skin = effective.clone();
    }
    state.push_log("system", format!("Скин экрана и селфи: {}", effective)).await;
    effective
}

async fn api_device_skin(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SkinReq>,
) -> Json<Value> {
    let effective = apply_active_skin(&state, &req.skin).await;
    Json(json!({ "ok": true, "skin": effective, "skins": list_available_skins() }))
}

#[derive(Deserialize)]
struct ActivityReq {
    activity: String,
}

async fn api_device_activity(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ActivityReq>,
) -> Json<Value> {
    let act = req.activity.trim().to_string();
    state.send_device_json(&json!({ "type": "activity", "activity": act }));
    for dev in state.devices.write().await.values_mut() {
        dev.activity = act.clone();
    }
    state.push_log("system", format!("Квартира: {}", crate::state::activity_label_ru(&act))).await;
    Json(json!({ "ok": true, "activity": act }))
}

async fn api_ota_upload(
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> Json<Value> {
    if body.len() < 100_000 || body[0] != 0xE9 {
        return Json(json!({
            "ok": false,
            "error": "Нужен файл прошивки приложения sophia-p4-v3-ota.bin или aikoder_gemini_client_ota.bin (не merged.bin! Первый байт должен быть 0xE9)."
        }));
    }
    let sz = body.len();
    *state.ota_firmware.write().await = Some(body.to_vec());
    state.send_device_json(&json!({ "type": "ota" }));
    state.push_log("system", format!("Запущено Wi-Fi OTA обновление ({:.2} МБ)...", sz as f64 / 1_048_576.0)).await;
    Json(json!({ "ok": true, "size": sz }))
}

async fn api_ota_download(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    if let Some(ref data) = *state.ota_firmware.read().await {
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/octet-stream")],
            data.clone(),
        )
            .into_response()
    } else {
        (StatusCode::NOT_FOUND, "No OTA firmware uploaded").into_response()
    }
}

#[derive(Deserialize)]
struct AnnounceReq {
    text: String,
}


fn normalized_gallery_url(raw: &str) -> String {
    let u = raw.trim().trim_end_matches('/');
    if u.is_empty() {
        "http://192.168.1.174:8770".to_string()
    } else if u.starts_with("http://") || u.starts_with("https://") {
        u.to_string()
    } else {
        format!("http://{}", u)
    }
}

async fn api_gallery_health(State(state): State<Arc<AppState>>) -> Json<Value> {
    let (raw_url, api_key) = {
        let c = state.config.read().await;
        (c.gallery_llm_url.clone(), c.gallery_llm_api_key.clone())
    };
    let norm = crate::config::normalize_openai_base_url(&raw_url);
    let base = if norm.is_empty() {
        normalized_gallery_url(&raw_url)
    } else {
        norm
    };
    // 1. Native AI Edge Gallery /health
    let health_res = crate::config::apply_bearer_auth(
        state.http_lan.get(format!("{}/health", base)).timeout(std::time::Duration::from_secs(8)),
        &api_key,
    )
    .send()
    .await;
    if let Ok(r) = &health_res {
        if r.status() == reqwest::StatusCode::UNAUTHORIZED || r.status() == reqwest::StatusCode::FORBIDDEN {
            return Json(json!({
                "ok": false,
                "error": format!("HTTP {} — проверь Bearer-токен основного узла", r.status())
            }));
        }
    }
    if let Ok(r) = health_res {
        if r.status().is_success() {
            let v: Value = r.json().await.unwrap_or_else(|_| json!({ "ok": true }));
            if v.get("available_models").is_some() || v.get("loaded_model").is_some() {
                return Json(v);
            }
        }
    }
    // 2. OpenAI-compatible /v1/models fallback (Tarkh Wi-Fi/LAN, PocketPal, llama.cpp, Ollama)
    match crate::config::apply_bearer_auth(
        state.http_lan.get(format!("{}/v1/models", base)).timeout(std::time::Duration::from_secs(8)),
        &api_key,
    )
    .send()
    .await
    {
        Ok(r) if r.status().is_success() => {
            let v: Value = r.json().await.unwrap_or_else(|_| json!({}));
            let models: Vec<String> = v
                .pointer("/data")
                .and_then(|d| d.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            Json(json!({
                "ok": true,
                "backend": "openai-api",
                "url": base,
                "available_models": models,
                "loaded_model": models.first().cloned().unwrap_or_default()
            }))
        }
        Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED || r.status() == reqwest::StatusCode::FORBIDDEN => {
            Json(json!({
                "ok": false,
                "error": format!("HTTP {} — проверь Bearer-токен основного узла", r.status())
            }))
        }
        Ok(r) => Json(json!({ "ok": false, "error": format!("HTTP {}", r.status()) })),
        Err(e) => Json(json!({ "ok": false, "error": format!("Нет связи с {}: {}", base, e) })),
    }
}

async fn api_stt_health(State(state): State<Arc<AppState>>) -> Json<Value> {
    if crate::gigaam_stt::is_available() {
        let v = tokio::task::spawn_blocking(crate::gigaam_stt::health_json)
            .await
            .unwrap_or_else(|e| json!({ "ok": false, "error": format!("join error: {}", e) }));
        return Json(v);
    }
    let has_local = !state.config.read().await.gallery_llm_url.trim().is_empty();
    Json(json!({
        "ok": has_local,
        "mode": if has_local { "gallery-audio-stt" } else { "missing" },
        "error": if has_local { "v2_ctc.int8.onnx не найден — используется локальный Gallery Audio STT" } else { "Положи v2_ctc.int8.onnx рядом с cybergirl-hub или настрой Gallery LLM URL" }
    }))
}

async fn api_supertonic_health() -> Json<Value> {
    let v = tokio::task::spawn_blocking(crate::supertonic_onnx::health_json)
        .await
        .unwrap_or_else(|e| json!({ "ok": false, "error": format!("join error: {}", e) }));
    Json(v)
}

async fn api_silero_health(State(state): State<Arc<AppState>>) -> Json<Value> {
    if crate::silero_onnx::is_available() {
        let v = tokio::task::spawn_blocking(crate::silero_onnx::health_json)
            .await
            .unwrap_or_else(|e| json!({ "ok": false, "error": format!("join error: {}", e) }));
        return Json(v);
    }
    let raw = state.config.read().await.silero_tts_url.trim().trim_end_matches('/').to_string();
    let base = if raw.is_empty() {
        "http://127.0.0.1:8788".to_string()
    } else if raw.starts_with("http://") || raw.starts_with("https://") {
        raw
    } else {
        format!("http://{}", raw)
    };
    match state.http_lan.get(format!("{}/health", base)).timeout(std::time::Duration::from_secs(6)).send().await {
        Ok(r) if r.status().is_success() => {
            let v: Value = r.json().await.unwrap_or_else(|_| json!({ "ok": true }));
            Json(v)
        }
        Ok(r) => Json(json!({ "ok": false, "error": format!("HTTP {}", r.status()) })),
        Err(e) => Json(json!({ "ok": false, "error": format!("Нет связи с {}: {}", base, e) })),
    }
}

async fn api_bg_llm_health(State(state): State<Arc<AppState>>) -> Json<Value> {
    let (raw, api_key) = {
        let c = state.config.read().await;
        (c.bg_llm_url.clone(), c.bg_llm_api_key.clone())
    };
    let base = crate::config::normalize_openai_base_url(&raw);
    if base.is_empty() {
        return Json(json!({
            "ok": false,
            "disabled": true,
            "error": "Не задан (все фоновые задачи идут на основной узел)"
        }));
    }
    // 1. Standard OpenAI /v1/models (Tarkh Wi-Fi/LAN, PocketPal, llama.cpp server, Ollama, LM Studio)
    if let Ok(r) = crate::config::apply_bearer_auth(
        state
            .http_lan
            .get(format!("{}/v1/models", base))
            .timeout(std::time::Duration::from_secs(8)),
        &api_key,
    )
    .send()
    .await
    {
        if r.status() == reqwest::StatusCode::UNAUTHORIZED || r.status() == reqwest::StatusCode::FORBIDDEN {
            return Json(json!({
                "ok": false,
                "error": format!("HTTP {} — проверь Bearer-токен фонового узла", r.status())
            }));
        }
        if r.status().is_success() {
            let v: Value = r.json().await.unwrap_or_else(|_| json!({}));
            let models: Vec<String> = v
                .pointer("/data")
                .and_then(|d| d.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            return Json(json!({
                "ok": true,
                "backend": "openai-api",
                "url": base,
                "available_models": models,
                "loaded_model": models.first().cloned().unwrap_or_default()
            }));
        }
    }
    // 2. Fallback /health (for a second AI Edge Gallery node)
    match crate::config::apply_bearer_auth(
        state
            .http_lan
            .get(format!("{}/health", base))
            .timeout(std::time::Duration::from_secs(8)),
        &api_key,
    )
    .send()
    .await
    {
        Ok(r) if r.status().is_success() => {
            let mut v: Value = r.json().await.unwrap_or_else(|_| json!({ "ok": true }));
            if let Some(obj) = v.as_object_mut() {
                obj.entry("ok".to_string()).or_insert(json!(true));
                obj.entry("url".to_string()).or_insert(json!(base));
            }
            Json(v)
        }
        Ok(r) => Json(json!({ "ok": false, "error": format!("HTTP {} ({})", r.status(), base) })),
        Err(e) => Json(json!({ "ok": false, "error": format!("Нет связи с {}: {}", base, e) })),
    }
}

async fn api_gallery_unload(State(state): State<Arc<AppState>>) -> Json<Value> {
    let (raw_url, api_key) = {
        let c = state.config.read().await;
        (c.gallery_llm_url.clone(), c.gallery_llm_api_key.clone())
    };
    let base = normalized_gallery_url(&raw_url);
    match crate::config::apply_bearer_auth(
        state.http_lan.post(format!("{}/unload", base)).timeout(std::time::Duration::from_secs(10)),
        &api_key,
    )
    .send()
    .await {
        Ok(r) if r.status().is_success() => Json(json!({ "ok": true, "unloaded": true })),
        Ok(r) => Json(json!({ "ok": false, "error": format!("HTTP {}", r.status()) })),
        Err(e) => Json(json!({ "ok": false, "error": format!("Ошибка: {}", e) })),
    }
}

async fn api_nvidia_models(State(_state): State<Arc<AppState>>) -> Json<Value> {
    return Json(json!({ "ok": false, "live": false, "count": 0, "models": [], "error": "Облачный NVIDIA API отключён (режим 100% локальной Gemma)" }));
    #[allow(unreachable_code)]
    let key = String::new();
    let state = _state;
    let mut req = state.http_ext.get("https://integrate.api.nvidia.com/v1/models").timeout(std::time::Duration::from_secs(12));
    if !key.is_empty() {
        req = req.bearer_auth(&key);
    }

    let mut models: Vec<String> = Vec::new();
    let mut live = false;
    if let Ok(resp) = req.send().await {
        if let Ok(val) = resp.json::<Value>().await {
            if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                        let low = id.to_lowercase();
                        // Filter out pure embedding / rerank / guard / image-gen endpoints so chat models are clean
                        if !low.contains("embed") && !low.contains("rerank") && !low.contains("bge-") {
                            models.push(id.to_string());
                        }
                    }
                }
                models.sort();
                models.dedup();
                live = !models.is_empty();
            }
        }
    }

    if models.is_empty() {
        models = vec![
            "meta/llama-3.3-70b-instruct".into(),
            "deepseek-ai/deepseek-v4.1-flash".into(),
            "nvidia/nemotron-3-ultra-550b-a55b".into(),
            "nvidia/nemotron-3.5-super-vl-120b-a12b".into(),
            "qwen/qwen2.5-72b-instruct".into(),
            "mistralai/mistral-large-2-instruct".into(),
            "google/gemma-3-27b-it".into(),
        ];
    }

    Json(json!({ "ok": true, "live": live, "count": models.len(), "models": models }))
}

async fn api_test_channel(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(crate::tg_channel::test_latest_channel_post(state).await)
}

async fn api_test_morning(State(state): State<Arc<AppState>>) -> Json<Value> {
    tokio::spawn(async move {
        crate::proactive::trigger_morning_briefing(state).await;
    });
    Json(json!({ "ok": true }))
}

async fn api_announce(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AnnounceReq>,
) -> Json<Value> {
    let _ = state.announce_tx.send(req.text);
    Json(json!({ "ok": true }))
}

/// WebSocket endpoint for AiKoder S3 LCD ESP32-S3 clients
async fn ws_device_handler(
    ws: WebSocketUpgrade,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_device_socket(socket, addr, state))
}

async fn handle_device_socket(socket: WebSocket, addr: SocketAddr, state: Arc<AppState>) {
    let dev_id = uuid::Uuid::new_v4().to_string()[..8].to_string();
    let ip_str = addr.ip().to_string();
    info!("ESP32 device connected: {} ({})", dev_id, ip_str);

    state.devices.write().await.insert(
        dev_id.clone(),
        DeviceInfo {
            id: dev_id.clone(),
            name: "AiKoder-S3-LCD".to_string(),
            ip: ip_str.clone(),
            state: "idle".to_string(),
            emotion: "neutral".to_string(),
            connected_at: chrono::Local::now().format("%H:%M:%S").to_string(),
            sd_ok: false,
            skin: "default".to_string(),
            skins: Vec::new(),
            activity: "auto".to_string(),
        },
    );
    state
        .push_log("system", format!("Подключено устройство AiKoder ({})", ip_str))
        .await;

    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut cmd_rx = state.device_cmd_tx.subscribe();
    let mut audio_rx = state.device_audio_tx.subscribe();
    let mut proactive_rx = state.proactive_tx.subscribe();
    let mut last_urgent_at: Option<std::time::Instant> = None;
    let mut status_tick = tokio::time::interval(std::time::Duration::from_secs(2));
    let mut last_pc_music_sent = false;

    // Send current alert status immediately upon connect
    {
        let alert = state.alert_status.read().await.clone();
        let init_msg = json!({
            "type": "alert",
            "active": alert.active,
            "region": alert.region,
            "title": if alert.active { "ПОВІТРЯНА ТРИВОГА" } else { "ВІДБІЙ" }
        });
        let _ = ws_tx.send(Message::Text(init_msg.to_string())).await;
        let weather_cmd = state.weather.read().await.to_device_cmd();
        let _ = ws_tx.send(Message::Text(weather_cmd)).await;
    }

    // Active Gemini Live session sender for this device
    let mut gemini_tx: Option<mpsc::Sender<GeminiInbound>> = None;

    loop {
        tokio::select! {
            // Keep ESP32 desk screen synced with PC music playback state (drives ambient neon EQ)
            _ = status_tick.tick() => {
                let is_pc_music = state.music.is_pc_playing().await;
                if is_pc_music != last_pc_music_sent {
                    last_pc_music_sent = is_pc_music;
                    let msg = json!({ "type": "status", "pc_music": is_pc_music });
                    if ws_tx.send(Message::Text(msg.to_string())).await.is_err() {
                        break;
                    }
                }
            }

            // Proactive companion speech trigger (morning greeting / PC alert / threat alerts / remote wake)
            res = proactive_rx.recv() => {
                if let Ok(prompt) = res {
                    if prompt == "__REMOTE_WAKE__" {
                        state.push_log("system", "🎤 Удалённая активация Софии (Telegram / Web)").await;
                        if state.config.read().await.music_output.eq_ignore_ascii_case("esp32") {
                            state.music.stop().await;
                        }
                        if let Some(old) = gemini_tx.take() {
                            let _ = old.send(GeminiInbound::Close).await;
                        }
                        let (tx, rx) = mpsc::channel::<GeminiInbound>(128);
                        gemini_tx = Some(tx);
                        let st_g = state.clone();
                        let dev_g = dev_id.clone();
                        tokio::spawn(async move {
                            run_gemini_session(st_g, dev_g, rx).await;
                        });
                        continue;
                    }
                    let low_p = prompt.to_lowercase();
                    let is_urgent = low_p.contains("угроз")
                        || low_p.contains("тревог")
                        || low_p.contains("тривог")
                        || low_p.contains("відбій")
                        || low_p.contains("отбой")
                        || low_p.contains("мониторингов")
                        || low_p.contains("шахед")
                        || low_p.contains("каб")
                        || low_p.contains("ракет") || low_p.contains("обновление из канала") || low_p.contains("бпла") || low_p.contains("реактив");
                    let active = gemini_tx.as_ref().map(|t| !t.is_closed()).unwrap_or(false);
                    let in_threat_cooldown = last_urgent_at
                        .map(|t| t.elapsed() < std::time::Duration::from_secs(180))
                        .unwrap_or(false);

                    if !is_urgent && (active || state.is_voice_speaking_now() || in_threat_cooldown) {
                        info!("Skipped non-urgent proactive prompt (active={}, speaking={}, threat_cooldown={})", active, state.is_voice_speaking_now(), in_threat_cooldown);
                    } else {
                        if is_urgent {
                            last_urgent_at = Some(std::time::Instant::now());
                        }
                        if active {
                            if let Some(ref tx) = gemini_tx {
                                let _ = tx.try_send(GeminiInbound::TextPrompt(prompt));
                            }
                        } else {
                            let (tx, rx) = mpsc::channel::<GeminiInbound>(128);
                            let _ = tx.try_send(GeminiInbound::TextPrompt(prompt));
                            gemini_tx = Some(tx);
                            let st_g = state.clone();
                            let dev_g = dev_id.clone();
                            tokio::spawn(async move {
                                run_gemini_session(st_g, dev_g, rx).await;
                            });
                        }
                    }
                }
            }
            // Broadcast JSON control commands -> ESP32
            res = cmd_rx.recv() => {
                if let Ok(cmd_str) = res {
                    if ws_tx.send(Message::Text(cmd_str)).await.is_err() {
                        break;
                    }
                }
            }

            // Broadcast binary audio frames ([0x02]=voice, [0x03]=music/chime) -> ESP32
            res = audio_rx.recv() => {
                if let Ok(audio_frame) = res {
                    if ws_tx.send(Message::Binary(audio_frame)).await.is_err() {
                        break;
                    }
                }
            }

            // Inbound messages from ESP32
            maybe_msg = ws_rx.next() => {
                let Some(Ok(msg)) = maybe_msg else {
                    break;
                };

                match msg {
                    Message::Binary(data) => {
                        // [0x01][PCM 16kHz mono s16le] = microphone audio from ESP32
                        if data.len() > 1 && data[0] == 0x01 {
                            if let Some(ref tx) = gemini_tx {
                                let _ = tx.try_send(GeminiInbound::AudioPcm16k(data[1..].to_vec()));
                            }
                        } else if data.len() > 4 && data[0] == 0x05 && data[1] == 0xFF && data[2] == 0xD8 {
                            // [0x05][JPEG] = live camera frame from ESP32-P4 OV02C10
                            let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
                            let dev_name = state
                                .devices
                                .read()
                                .await
                                .get(&dev_id)
                                .map(|d| d.name.clone())
                                .unwrap_or_else(|| "ESP32-P4".to_string());
                            let jpg_bytes = data[1..].to_vec();
                            let jpg_len = jpg_bytes.len();
                            *state.device_cam_jpeg.write().await = Some((jpg_bytes, now_ms, dev_name.clone()));
                            let cnt = state.device_cam_frames.fetch_add(1, Ordering::Relaxed) + 1;
                            if cnt == 1 {
                                state.push_log("system", format!("📷 Камера {} подключена ({} байт/кадр)", dev_name, jpg_len)).await;
                            }
                        }
                    }
                    Message::Text(text) => {
                        if let Ok(val) = serde_json::from_str::<Value>(&text) {
                            let msg_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
                            match msg_type {
                                "hello" => {
                                    let sd_ok = val.get("sd_ok").and_then(|v| v.as_bool()).unwrap_or(false);
                                    let skins: Vec<String> = val.get("skins")
                                        .and_then(|v| v.as_array())
                                        .map(|arr| arr.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
                                        .unwrap_or_default();
                                    if let Some(name) = val.get("device").and_then(|v| v.as_str()) {
                                        info!("Device hello: {} ({}) sd_ok={} skins={:?}", name, ip_str, sd_ok, skins);
                                        let saved_skin = {
                                            let s = state.config.read().await.active_skin.trim().to_string();
                                            if s.is_empty() { "default".to_string() } else { s }
                                        };
                                        if let Some(d) = state.devices.write().await.get_mut(&dev_id) {
                                            d.name = name.to_string();
                                            d.sd_ok = sd_ok;
                                            d.skins = skins.clone();
                                            d.skin = saved_skin.clone();
                                        }
                                        if saved_skin != "default" {
                                            state.send_device_json(&json!({ "type": "skin", "skin": saved_skin }));
                                        }
                                        if sd_ok {
                                            let sk_list = if skins.is_empty() { "нет".to_string() } else { skins.join(", ") };
                                            state.push_log("system", format!("microSD подключена (скины: {})", sk_list)).await;
                                        }
                                    }
                                    if let Some(hp) = val.get("http_port").and_then(|v| v.as_u64()) {
                                        if hp > 0 && hp < 65536 {
                                            state.p4_cmd_cache.write().await.p4_http_port = hp as u16;
                                        }
                                    }
                                    let fw = val.get("fw").and_then(|v| v.as_str()).unwrap_or("");
                                    let afe = val.get("afe").and_then(|v| v.as_bool()).unwrap_or(false);
                                    let ppa = val.get("ppa").and_then(|v| v.as_bool()).unwrap_or(false);
                                    if !fw.is_empty() {
                                        state.push_log("system", format!("ESP32-P4 {}: AFE={} PPA={} HTTP=:{}", fw, afe, ppa, state.p4_cmd_cache.read().await.p4_http_port)).await;
                                    }
                                    // P4 fetches p4_cmd_center cleanly via HTTP GET /api/status
                                }
                                "cmd_action" => {
                                    let st_act = state.clone();
                                    let v_act = val.clone();
                                    tokio::spawn(async move {
                                        crate::p4_cmd_center::handle_p4_cmd_action(st_act, &v_act).await;
                                    });
                                }
                                "activity" => {
                                    if let Some(act) = val.get("activity").and_then(|v| v.as_str()) {
                                        if let Some(d) = state.devices.write().await.get_mut(&dev_id) {
                                            d.activity = act.to_string();
                                        }
                                        state.push_log("system", format!("Квартира: София {}", crate::state::activity_label_ru(act))).await;
                                    }
                                }
                                "wake" | "session_start" => {
                                    state.push_log("system", "Активация голосом («Sophia»)").await;
                                    // Pause/stop music when user wakes Sophia
                                    if state.config.read().await.music_output.eq_ignore_ascii_case("esp32") {
                                        state.music.stop().await;
                                    } else {
                                        state.music.pause_for_voice().await;
                                    }
                                    // Close old session if any and open fresh Gemini Live session
                                    if let Some(old) = gemini_tx.take() {
                                        let _ = old.send(GeminiInbound::Close).await;
                                    }
                                    let (tx, rx) = mpsc::channel::<GeminiInbound>(128);
                                    gemini_tx = Some(tx);
                                    let st_g = state.clone();
                                    let dev_g = dev_id.clone();
                                    tokio::spawn(async move {
                                        run_gemini_session(st_g, dev_g, rx).await;
                                    });
                                }
                                "session_stop" => {
                                    if let Some(old) = gemini_tx.take() {
                                        let _ = old.send(GeminiInbound::Close).await;
                                    }
                                    state.send_device_json(&json!({ "type": "state", "state": "idle" }));
                                }
                                "button" => {
                                    let action = val.get("action").and_then(|v| v.as_str()).unwrap_or("toggle");
                                    if action == "toggle" {
                                        let mut stopped = false;
                                        if let Some(old) = gemini_tx.take() {
                                            if !old.is_closed() {
                                                let _ = old.send(GeminiInbound::Close).await;
                                                state.send_device_json(&json!({ "type": "state", "state": "idle" }));
                                                state.push_log("system", "Кнопка BOOT: диалог остановлен").await;
                                                stopped = true;
                                            }
                                        }
                                        if !stopped {
                                            state.push_log("system", "Кнопка BOOT: старт диалога с Gemini Live").await;
                                            if state.config.read().await.music_output.eq_ignore_ascii_case("esp32") { state.music.stop().await; }
                                            let (tx, rx) = mpsc::channel::<GeminiInbound>(128);
                                            gemini_tx = Some(tx);
                                            let st_g = state.clone();
                                            let dev_g = dev_id.clone();
                                            tokio::spawn(async move {
                                                run_gemini_session(st_g, dev_g, rx).await;
                                            });
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Message::Ping(p) => {
                        let _ = ws_tx.send(Message::Pong(p)).await;
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }

    if let Some(old) = gemini_tx.take() {
        let _ = old.send(GeminiInbound::Close).await;
    }
    state.devices.write().await.remove(&dev_id);
    warn!("ESP32 device disconnected: {} ({})", dev_id, ip_str);
    state
        .push_log("system", format!("Устройство отключено ({})", ip_str))
        .await;
}

#[derive(Deserialize)]
struct DjConfigReq {
    enabled: Option<bool>,
    sensitivity: Option<f32>,
}

async fn api_dj_config(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DjConfigReq>,
) -> Json<Value> {
    if let Some(en) = req.enabled {
        state.dj_enabled.store(en, Ordering::Relaxed);
        state
            .push_log("system", if en { "DJ-режим (WASAPI) включён" } else { "DJ-режим (WASAPI) выключен" })
            .await;
    }
    if let Some(sens) = req.sensitivity {
        let clamped = sens.clamp(0.3, 3.0);
        state.dj_sensitivity.store(clamped.to_bits(), Ordering::Relaxed);
    }
    Json(json!({
        "ok": true,
        "dj_enabled": state.dj_enabled.load(Ordering::Relaxed),
        "dj_sensitivity": f32::from_bits(state.dj_sensitivity.load(Ordering::Relaxed)),
    }))
}

#[derive(Deserialize)]
struct WeatherConfigReq {
    mode: Option<String>,
    city: Option<String>,
}

async fn api_weather_config(
    State(state): State<Arc<AppState>>,
    Json(req): Json<WeatherConfigReq>,
) -> Json<Value> {
    if let Some(city) = req.city {
        let c = city.trim().to_string();
        if !c.is_empty() {
            match crate::weather::geocode_city(&c).await {
                Ok((name, lat, lon)) => {
                    {
                        let mut w = state.weather.write().await;
                        w.city = name.clone();
                        w.lat = lat;
                        w.lon = lon;
                    }
                    crate::weather::refresh_and_broadcast(&state).await;
                    state.push_log("system", format!("Город погоды изменён: {}", name)).await;
                }
                Err(e) => {
                    return Json(json!({ "ok": false, "error": e }));
                }
            }
        }
    }
    if let Some(mode) = req.mode {
        let m = mode.trim().to_lowercase();
        let cmd = {
            let mut w = state.weather.write().await;
            w.mode = m.clone();
            w.to_device_cmd()
        };
        let _ = state.device_cmd_tx.send(cmd);
        state.push_log("system", format!("Погода на экране: {}", m)).await;
    }
    let w = state.weather.read().await.clone();
    Json(json!({ "ok": true, "weather": w }))
}

#[derive(Deserialize)]
struct CopilotConfigReq {
    enabled: Option<bool>,
    interval_ms: Option<u64>,
}

async fn api_copilot_config(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CopilotConfigReq>,
) -> Json<Value> {
    if let Some(en) = req.enabled {
        state.screen_copilot_enabled.store(en, Ordering::Relaxed);
        state
            .push_log("system", if en { "Screen Co-Pilot (живой экран) ВКЛ" } else { "Screen Co-Pilot ВЫКЛ" })
            .await;
    }
    if let Some(ms) = req.interval_ms {
        state.screen_copilot_interval_ms.store(ms.clamp(800, 10000), Ordering::Relaxed);
    }
    Json(json!({
        "ok": true,
        "screen_copilot_enabled": state.screen_copilot_enabled.load(Ordering::Relaxed),
        "screen_copilot_interval_ms": state.screen_copilot_interval_ms.load(Ordering::Relaxed),
    }))
}

async fn api_test_living(State(state): State<Arc<AppState>>) -> Json<Value> {
    tokio::spawn(crate::proactive::trigger_living_checkin(state.clone()));
    Json(json!({ "ok": true }))
}


async fn api_tg_spontaneous(State(state): State<Arc<AppState>>) -> Json<Value> {
    tokio::spawn(crate::telegram::send_spontaneous_telegram_message(state.clone()));
    Json(json!({ "ok": true }))
}

// ==================== v53 Living Companion Suite (/pet, /call, Watch-Together, Life Journal) ====================

async fn call_page() -> Html<&'static str> {
    Html(CALL_HTML)
}

async fn api_avatar_meta() -> Json<Value> {
    use crate::lipsync_assets::*;
    Json(json!({
        "canvas_size": CANVAS_SIZE,
        "mouth_x": MOUTH_X, "mouth_y": MOUTH_Y, "mouth_w": MOUTH_W, "mouth_h": MOUTH_H,
        "eye_x": EYE_X, "eye_y": EYE_Y, "eye_w": EYE_W, "eye_h": EYE_H,
    }))
}

async fn api_avatar_base() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "public, max-age=86400")],
        crate::lipsync_assets::BASE_JPG,
    )
}

async fn api_avatar_patch(Path(name): Path<String>) -> impl IntoResponse {
    use crate::lipsync_assets::*;
    let data: Option<&'static [u8]> = match name.as_str() {
        "a" => Some(VISEME_A),
        "o" => Some(VISEME_O),
        "e" => Some(VISEME_E),
        "s" => Some(VISEME_S),
        "blink" => Some(EYE_BLINK),
        "happy" => Some(EYE_HAPPY),
        "surprised" => Some(EYE_SURPRISED),
        "glance" => Some(EYE_GLANCE),
        _ => None,
    };
    match data {
        Some(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/octet-stream"), (header::CACHE_CONTROL, "public, max-age=86400")],
            bytes,
        ).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct PetInteractReq {
    #[allow(dead_code)]
    action: Option<String>,
}

async fn api_pet_interact(
    State(state): State<Arc<AppState>>,
    Json(_req): Json<PetInteractReq>,
) -> Json<Value> {
    let phrases = [
        "хихи, щекотно же! ✨",
        "мурр… вот так я люблю ❤️",
        "эй, аккуратнее с моей причёской! 😉",
        "ой, ты меня балуешь сегодня ~",
        "ты чего такой ласковый? мне нравится ❤️",
    ];
    let idx = (chrono::Utc::now().timestamp_subsec_nanos() as usize) % phrases.len();
    let reply = phrases[idx];
    let affection = {
        let mut rel = state.relationship.write().await;
        rel.affection = (rel.affection + 1).clamp(15, 100);
        rel.save();
        rel.affection
    };
    let _ = state.device_cmd_tx.send(json!({ "type": "emotion", "emotion": "loving" }).to_string());
    Json(json!({ "ok": true, "affection": affection, "reply": reply }))
}

#[derive(Deserialize)]
struct CallChatReq {
    text: String,
    #[serde(default)]
    with_audio: bool,
}

async fn api_call_chat(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CallChatReq>,
) -> Json<Value> {
    let user_text = req.text.trim();
    if user_text.is_empty() {
        return Json(json!({ "ok": false, "error": "empty text" }));
    }
    let cfg = state.config.read().await.clone();

    let mood_now = {
        let mut rel = state.relationship.write().await;
        rel.on_user_message(user_text, false);
        {
            let mut lc = state.living_core.write().await;
            let mut kg = state.knowledge_graph.write().await;
            lc.on_user_message(user_text, false, &mut kg);
        }
        rel.mood.clone()
    };
    {
        let mut eps = state.episodes.write().await;
        eps.maybe_capture_heuristic(user_text, false, &mood_now, "call");
    }

    let unified_mem = crate::conversation::build_unified_memory_context(&state, user_text, 900).await;
    let (_, living_block) = state.living_mood_summary().await;
    let sys = format!(
        "Ты — София, живая, тёплая и остроумная 18-летняя киберпанк-девушка. ВСЕГДА говори строго в ЖЕНСКОМ роде (поняла, сделала, рада). Вы сейчас общаетесь на рабочем столе ПК / в видеозвонке. Помни факты из памяти и прошлых диалогов. Отвечай коротко (1-3 живые фразы), естественно, с лёгким флиртом и юмором, без списков и без «чем помочь».{}{}",
        living_block,
        if unified_mem.is_empty() { String::new() } else { format!("
{}", unified_mem) }
    );

    let hist_text: String = {
        let hist = state.chat_history.read().await;
        hist.turns
            .iter()
            .rev()
            .take(6)
            .rev()
            .map(|t| format!("{}: {}", if t.role == "user" { "Саша" } else { "София" }, t.text))
            .collect::<Vec<_>>()
            .join("
")
    };
    let user_prompt = if hist_text.is_empty() {
        user_text.to_string()
    } else {
        format!("Недавний разговор:
{}
Саша: {}", hist_text, user_text)
    };
    let reply = crate::llm_router::chat_local_text(
        &state,
        crate::llm_router::LlmPriority::Interactive,
        "browser_call",
        false,
        &sys,
        &user_prompt,
        200,
        0.85,
        30,
    )
    .await
    .unwrap_or_else(|_| "Локальная Gemma чуть задумалась — скажи ещё разок?".to_string());

    {
        let mut hist = state.chat_history.write().await;
        hist.add_turn("user", user_text.to_string());
        hist.add_turn("assistant", reply.clone());
    }
    {
        let st_mem = state.clone();
        let transcript = vec![
            format!("Пользователь: {}", user_text),
            format!("София: {}", reply),
        ];
        tokio::spawn(async move {
            crate::memory_auto::extract_and_save_memories(st_mem, transcript).await;
        });
    }
    state.push_log("user", format!("Call/Pet: {}", user_text)).await;
    state.push_log("ai", format!("Call/Pet: {}", reply)).await;

    let low = reply.to_lowercase();
    let emotion = if low.contains("хах") || low.contains("мил") || low.contains("любл") || low.contains("❤️") || low.contains("😄") {
        "happy"
    } else if low.contains("ого") || low.contains("вау") || low.contains("?!") {
        "surprised"
    } else if low.contains("хм") || low.contains("дума") {
        "thinking"
    } else {
        "neutral"
    };

    let audio_wav_b64 = if req.with_audio {
        use base64::Engine;
        use chrono::Timelike;
        let w_cond = state.weather.read().await.cond.clone();
        let vibe = state.relationship.read().await.vibe.clone();
        match crate::telegram::synthesize_voice_pcm24k_pub(&cfg, &reply).await {
            Ok(pcm) => {
                let amb = crate::lipsync::mix_room_ambient_pcm24k(&pcm, &w_cond, &vibe, chrono::Local::now().hour());
                let wav = crate::lipsync::build_wav_24k_pub(&amb);
                Some(base64::engine::general_purpose::STANDARD.encode(wav))
            }
            Err(_) => None,
        }
    } else {
        None
    };

    Json(json!({
        "ok": true,
        "reply": reply,
        "emotion": emotion,
        "audio_wav_b64": audio_wav_b64,
    }))
}

async fn api_get_life_journal(State(state): State<Arc<AppState>>) -> Json<Value> {
    let j = state.life_journal.read().await.clone();
    Json(json!(j))
}

async fn api_trigger_life_beat(State(state): State<Arc<AppState>>) -> Json<Value> {
    let beat = crate::life_journal::record_current_beat(&state).await;
    Json(json!({ "ok": true, "beat": beat }))
}

#[derive(Deserialize)]
struct WatchTogetherReq {
    enabled: Option<bool>,
    interval_sec: Option<u64>,
    #[serde(default)]
    trigger_now: bool,
    #[serde(default)]
    action: Option<String>,
}

async fn api_watch_together(
    State(state): State<Arc<AppState>>,
    Json(req): Json<WatchTogetherReq>,
) -> Json<Value> {
    if let Some(en) = req.enabled {
        state.watch_together_enabled.store(en, Ordering::Relaxed);
        { let mut c = state.config.write().await; c.watch_together_enabled = en; let _ = c.save(); }
        state
            .push_log(
                "system",
                if en {
                    "👀 Режим «Смотрим и кодим вместе (E4B Vision)» включён"
                } else {
                    "👀 Режим «Смотрим и кодим вместе» выключен"
                },
            )
            .await;
    }
    if let Some(sec) = req.interval_sec {
        let clamped = sec.clamp(20, 600);
        state.watch_together_interval_sec.store(clamped, Ordering::Relaxed);
        { let mut c = state.config.write().await; c.watch_together_interval_sec = clamped; let _ = c.save(); }
    }
    let trigger = req.trigger_now || req.action.as_deref() == Some("now");
    if trigger {
        match crate::watch_together::run_watch_together_once(state.clone(), true).await {
            Ok(reply) => return Json(json!({ "ok": true, "reply": reply })),
            Err(e) => return Json(json!({ "ok": false, "error": e })),
        }
    }
    Json(json!({
        "ok": true,
        "enabled": state.watch_together_enabled.load(Ordering::Relaxed),
        "interval_sec": state.watch_together_interval_sec.load(Ordering::Relaxed),
    }))
}


async fn api_pet_launch() -> Json<Value> {
    match crate::launch_sophia_pet_exe() {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })),
        Err(err) => Json(json!({ "ok": false, "error": err })),
    }
}

#[derive(Deserialize)]
struct CallAudioReq {
    audio_b64: String,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    with_audio: bool,
}

async fn api_call_audio(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CallAudioReq>,
) -> Json<Value> {
    let b64 = req.audio_b64.trim();
    if b64.is_empty() {
        return Json(json!({ "ok": false, "error": "Пустое аудио" }));
    }
    let cfg = state.config.read().await.clone();

    let raw_mime = req.mime_type.split(';').next().unwrap_or("audio/webm").trim();
    let mime = if raw_mime.starts_with("audio/") { raw_mime } else { "audio/webm" };

    let (_, living_block) = state.living_mood_summary().await;
    let rel_block = state.relationship.read().await.as_prompt_block();
    let ep_block = state.episodes.read().await.as_prompt_block();
    let journal_block = state.life_journal.read().await.as_prompt_block();
    let sys = format!(
        "Ты — София, живая, тёплая и остроумная 18-летняя киберпанк-девушка. ВСЕГДА говори строго в ЖЕНСКОМ роде (поняла, сделала, рада). Вы сейчас на живом видеозвонке — пользователь только что сказал тебе голосовое сообщение. Отвечай коротко (1-3 живые фразы), естественно, с лёгким флиртом и юмором, без списков и без «чем помочь».{}{}{}{}",
        living_block, rel_block, ep_block, journal_block
    );

    let _ = (&mime, &b64);
    let reply = crate::llm_router::chat_local_text(
        &state,
        crate::llm_router::LlmPriority::Interactive,
        "browser_call_voice",
        false,
        &sys,
        "Пользователь прислал голосовое сообщение. Ответь коротко и тепло, что в 100% локальном режиме лучше писать текстом или говорить через GigaAM-микрофон.",
        140,
        0.7,
        25,
    )
    .await
    .unwrap_or_else(|_| "Я в 100% локальном режиме — напиши текстом или скажи через локальный микрофон!".to_string());

    state.push_log("user", "Call Voice (Android/Web)".to_string()).await;
    state.push_log("ai", format!("Call: {}", reply)).await;

    let low = reply.to_lowercase();
    let emotion = if low.contains("хах") || low.contains("мил") || low.contains("любл") || low.contains("❤️") || low.contains("😄") {
        "happy"
    } else if low.contains("ого") || low.contains("вау") || low.contains("?!") {
        "surprised"
    } else if low.contains("хм") || low.contains("дума") {
        "thinking"
    } else {
        "neutral"
    };

    let audio_wav_b64 = if req.with_audio {
        use base64::Engine;
        use chrono::Timelike;
        let w_cond = state.weather.read().await.cond.clone();
        let vibe = state.relationship.read().await.vibe.clone();
        match crate::telegram::synthesize_voice_pcm24k_pub(&cfg, &reply).await {
            Ok(pcm) => {
                let amb = crate::lipsync::mix_room_ambient_pcm24k(&pcm, &w_cond, &vibe, chrono::Local::now().hour());
                let wav = crate::lipsync::build_wav_24k_pub(&amb);
                Some(base64::engine::general_purpose::STANDARD.encode(wav))
            }
            Err(_) => None,
        }
    } else {
        None
    };

    Json(json!({
        "ok": true,
        "reply": reply,
        "emotion": emotion,
        "audio_wav_b64": audio_wav_b64,
        "vibe": state.relationship.read().await.vibe
    }))
}


async fn api_threat_latest(State(state): State<Arc<AppState>>) -> Json<Value> {
    let ev = state.latest_threat.read().await.clone();
    Json(json!({
        "id": ev.id,
        "kind": ev.kind,
        "label": ev.label,
        "summary": ev.summary,
        "count": ev.count,
        "severity": ev.severity,
        "zone": ev.zone
    }))
}

#[derive(Deserialize)]
struct ThreatTestReq {
    kind: String,
    #[serde(default)]
    count: Option<u32>,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    zone: Option<String>,
}

async fn api_threat_test(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ThreatTestReq>,
) -> Json<Value> {
    let (kind, label) = match req.kind.as_str() {
        "kab" => ("kab", "КАБ"),
        "shahed" => ("shahed", "Шахед"),
        "shahed_jet" => ("shahed_jet", "Реактивный Шахед"),
        "fpv" => ("fpv", "FPV-дрон"),
        "molniya" => ("molniya", "БПЛА Молния"),
        "ballistic" => ("ballistic", "Баллистика"),
        "cruise" => ("cruise", "Крылатая ракета"),
        "recon" => ("recon", "БПЛА-разведчик"),
        "clear" => ("clear", "Отбой / чисто"),
        _ => ("kab", "КАБ"),
    };
    let sev = req.severity.unwrap_or_else(|| {
        if kind == "clear" { "clear".to_string() }
        else if kind == "recon" { "warning".to_string() }
        else { "critical".to_string() }
    });
    let zone = req.zone.unwrap_or_else(|| {
        match sev.as_str() {
            "clear" => "Отбой / чисто".to_string(),
            "warning" => "Запорожская обл. / транзит".to_string(),
            _ => "Запорожье • Південний".to_string(),
        }
    });
    let summary = match sev.as_str() {
        "clear" => "Локационно чисто, отбой угрозы по Запорожью.".to_string(),
        "warning" => format!("Тест (область / транзит): {}", label),
        _ => format!("Тест (критично по городу): {}", label),
    };
    let ev = state
        .emit_threat_visual_ex(kind, label, &summary, req.count.unwrap_or(2), &sev, &zone)
        .await;
    Json(json!({ "ok": true, "event": ev }))
}

async fn api_pet_live(State(state): State<Arc<AppState>>) -> Json<Value> {
    let speaking = state.is_voice_speaking_now();
    let emotion = state
        .live_emotion
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| "neutral".to_string());
    let emotion_seq = state.live_emotion_seq.load(std::sync::atomic::Ordering::Relaxed);
    let reply = state
        .live_reply_text
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let reply_seq = state.live_reply_seq.load(std::sync::atomic::Ordering::Relaxed);
    let alert = state.alert_status.read().await.clone();
    let weather = state.weather.read().await.clone();
    let eff_cond = if weather.mode == "auto" {
        weather.cond.clone()
    } else {
        weather.mode.clone()
    };
    let w_low = eff_cond.to_lowercase();
    let weather_rain = w_low.contains("rain") || w_low.contains("storm") || w_low.contains("snow") || w_low.contains("drizzle");
    let weather_cold = !weather.updated_at.is_empty() && weather.temp_c <= 5;
    let pm = state.phone_music.read().await.clone();
    let now_u = chrono::Utc::now().timestamp();
    let phone_music_playing = pm.playing && (now_u - pm.updated_unix).abs() <= 7;
    Json(json!({
        "speaking": speaking,
        "emotion": emotion,
        "emotion_seq": emotion_seq,
        "reply_seq": reply_seq,
        "reply": reply,
        "alert_active": alert.active,
        "alert_region": alert.region,
        "weather_cond": eff_cond,
        "weather_temp": weather.temp_c,
        "weather_rain": weather_rain,
        "weather_cold": weather_cold,
        "phone_music_playing": phone_music_playing,
        "phone_music_vibe": pm.vibe,
        "phone_music_bpm": pm.bpm,
        "phone_music_energy": pm.energy,
        "weather_city": weather.city,
        "watch_together_enabled": state.watch_together_enabled.load(Ordering::Relaxed)
    }))
}

async fn api_llmhub_pet_clip(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let slot = body.get("slot").and_then(|v| v.as_str()).unwrap_or("idle").trim().to_string();
    let action = body.get("action").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let cfg = state.config.read().await.clone();
    match crate::nightmare::generate_pet_clip(&cfg, &slot, &action).await {
        Ok((path, _)) => {
            let file = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            state.push_log("info", format!("[LLMHub-Video] Сохранён клип пета (Web UI): {}", path.display())).await;
            Json(json!({ "ok": true, "file": file, "path": path.display().to_string(), "slot": slot }))
        }
        Err(e) => {
            state.push_log("error", format!("[LLMHub-Video] Ошибка клипа пета ({}): {}", slot, e)).await;
            Json(json!({ "ok": false, "error": e }))
        }
    }
}

async fn api_facefusion_test(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config.read().await.clone();
    match crate::nightmare::check_facefusion_health(&cfg).await {
        Ok(v) => Json(v),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_llmhub_video_test(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config.read().await.clone();
    match crate::nightmare::check_llmhub_video_health(&cfg).await {
        Ok(v) => Json(v),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_nightmare_test(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config.read().await.clone();
    match crate::nightmare::check_health(&cfg).await {
        Ok(v) => Json(v),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}


async fn api_zoe_schedule() -> Json<Value> {
    let report = crate::zoe_power::build_svet_report(None).await;
    Json(json!({ "ok": true, "report": report }))
}

async fn api_tuya_devices(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config.read().await.clone();
    match crate::tuya::list_devices_local_first(&cfg).await {
        Ok(devices) => Json(json!({ "ok": true, "devices": devices })),
        Err(e) => Json(json!({ "ok": false, "error": e, "devices": [] })),
    }
}

async fn api_tuya_sync_cloud(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config.read().await.clone();
    match crate::tuya::sync_cloud_devices(&cfg).await {
        Ok(devices) => Json(json!({ "ok": true, "devices": devices })),
        Err(e) => Json(json!({ "ok": false, "error": e, "devices": [] })),
    }
}

#[derive(Deserialize)]
struct TuyaLocalSaveReq {
    device_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    ip: String,
    #[serde(default)]
    local_key: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    dp_id: String,
}

async fn api_tuya_save_local_device(Json(req): Json<TuyaLocalSaveReq>) -> Json<Value> {
    match crate::tuya_local::upsert_manual_local_device(
        req.device_id,
        req.name,
        req.ip,
        req.local_key,
        req.version,
        req.dp_id,
    )
    .await
    {
        Ok(entry) => Json(json!({ "ok": true, "device": entry })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

#[derive(Deserialize)]
struct TuyaToggleReq {
    device_id: String,
    #[serde(default)]
    dp_code: String,
    on: bool,
}

async fn api_tuya_toggle(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TuyaToggleReq>,
) -> Json<Value> {
    let cfg = state.config.read().await.clone();
    match crate::tuya::send_switch_command(&cfg, &req.device_id, &req.dp_code, req.on).await {
        Ok(()) => Json(json!({ "ok": true })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_tuya_get_schedules(State(state): State<Arc<AppState>>) -> Json<Value> {
    let st = state.tuya_schedules.read().await;
    Json(json!({
        "ok": true,
        "rules": st.rules,
        "cycles": st.cycles,
        "now_unix": chrono::Utc::now().timestamp()
    }))
}

#[derive(Deserialize)]
struct TuyaAddCycleReq {
    device_id: String,
    device_name: String,
    #[serde(default)]
    dp_code: String,
    on_mins: u32,
    off_mins: u32,
    #[serde(default)]
    start_on: bool,
    #[serde(default)]
    monitor_url: String,
    #[serde(default)]
    min_pct: Option<u8>,
    #[serde(default)]
    max_pct: Option<u8>,
    #[serde(default)]
    max_temp_c: Option<f32>,
}

async fn api_tuya_add_cycle(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TuyaAddCycleReq>,
) -> Json<Value> {
    let dev_id = req.device_id.trim().to_string();
    if dev_id.is_empty() {
        return Json(json!({ "ok": false, "error": "Выбери устройство Tuya" }));
    }
    let cyc = crate::tuya::TuyaCycleRule {
        id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
        device_id: dev_id.clone(),
        device_name: req.device_name.trim().to_string(),
        dp_code: req.dp_code.trim().to_string(),
        on_mins: req.on_mins.clamp(5, 1440),
        off_mins: req.off_mins.clamp(5, 1440),
        enabled: true,
        phase_on: req.start_on,
        phase_started_unix: chrono::Utc::now().timestamp(),
        last_applied_phase: None,
        last_status: "Применяю...".to_string(),
        monitor_url: req.monitor_url.trim().to_string(),
        min_pct: req.min_pct.unwrap_or(40).clamp(10, 90),
        max_pct: req.max_pct.unwrap_or(80).clamp(20, 100),
        max_temp_c: req.max_temp_c.unwrap_or(43.0).clamp(35.0, 55.0),
        last_telemetry: None,
    };
    let mut store = state.tuya_schedules.write().await;
    store.cycles.retain(|c| c.device_id != dev_id);
    store.cycles.push(cyc.clone());
    if let Err(e) = store.save() {
        return Json(json!({ "ok": false, "error": e }));
    }
    Json(json!({ "ok": true, "cycle": cyc }))
}

async fn api_tuya_delete_cycle(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Json<Value> {
    let mut store = state.tuya_schedules.write().await;
    store.cycles.retain(|c| c.id != id);
    let _ = store.save();
    Json(json!({ "ok": true }))
}

async fn api_tuya_toggle_cycle(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Json<Value> {
    let mut store = state.tuya_schedules.write().await;
    if let Some(c) = store.cycles.iter_mut().find(|c| c.id == id) {
        c.enabled = !c.enabled;
        if c.enabled {
            c.phase_started_unix = chrono::Utc::now().timestamp();
            c.last_applied_phase = None;
            c.last_status = "Возобновлено...".to_string();
        } else {
            c.last_status = "На паузе".to_string();
        }
    }
    let _ = store.save();
    Json(json!({ "ok": true }))
}

async fn api_tuya_flip_cycle(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Json<Value> {
    let mut store = state.tuya_schedules.write().await;
    if let Some(c) = store.cycles.iter_mut().find(|c| c.id == id) {
        c.phase_on = !c.phase_on;
        c.phase_started_unix = chrono::Utc::now().timestamp();
        c.last_applied_phase = None;
        c.last_status = "Переключаю...".to_string();
    }
    let _ = store.save();
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct TuyaAddScheduleReq {
    device_id: String,
    device_name: String,
    #[serde(default)]
    dp_code: String,
    time_hhmm: String,
    target_on: bool,
    #[serde(default)]
    days: Vec<u8>,
    #[serde(default)]
    strict_hold: bool,
}

async fn api_tuya_add_schedule(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TuyaAddScheduleReq>,
) -> Json<Value> {
    let rule = crate::tuya::TuyaScheduleRule {
        id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
        device_id: req.device_id.trim().to_string(),
        device_name: req.device_name.trim().to_string(),
        dp_code: req.dp_code.trim().to_string(),
        time_hhmm: req.time_hhmm.trim().to_string(),
        target_on: req.target_on,
        days: req.days,
        enabled: true,
        strict_hold: req.strict_hold,
        last_applied_date: String::new(),
        last_status: "Ожидает".to_string(),
    };
    let mut store = state.tuya_schedules.write().await;
    store.rules.push(rule.clone());
    if let Err(e) = store.save() {
        return Json(json!({ "ok": false, "error": e }));
    }
    Json(json!({ "ok": true, "rule": rule }))
}

async fn api_tuya_delete_schedule(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Json<Value> {
    let mut store = state.tuya_schedules.write().await;
    store.rules.retain(|r| r.id != id);
    let _ = store.save();
    Json(json!({ "ok": true }))
}

async fn api_tuya_toggle_schedule(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Json<Value> {
    let mut store = state.tuya_schedules.write().await;
    for r in &mut store.rules {
        if r.id == id {
            r.enabled = !r.enabled;
            if r.enabled {
                r.last_applied_date.clear();
                r.last_status = "Ожидает".to_string();
            }
        }
    }
    let _ = store.save();
    Json(json!({ "ok": true }))
}

async fn api_music_next(State(state): State<Arc<AppState>>) -> Json<Value> {
    match state.music.next_track().await {
        Ok(title) => Json(json!({ "ok": true, "title": title })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_music_volume(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let (vol, out_t, phone_u) = {
        let mut cfg = state.config.write().await;
        let next = if let Some(v) = body.get("volume").and_then(|v| v.as_i64()) {
            v.clamp(0, 100) as u8
        } else if let Some(d) = body.get("delta").and_then(|v| v.as_i64()) {
            (cfg.music_volume as i64 + d).clamp(0, 100) as u8
        } else {
            cfg.music_volume
        };
        cfg.music_volume = next;
        let _ = cfg.save();
        (next, cfg.music_output.clone(), cfg.gallery_llm_url.clone())
    };
    let target = state.music.set_volume(vol, &out_t, &phone_u).await;
    Json(json!({ "ok": true, "volume": vol, "output": target }))
}

async fn api_device_wake(State(state): State<Arc<AppState>>) -> Json<Value> {
    if state.devices.read().await.is_empty() {
        return Json(json!({ "ok": false, "error": "AiKoder не подключён" }));
    }
    let _ = state.proactive_tx.send("__REMOTE_WAKE__".to_string());
    Json(json!({ "ok": true }))
}


async fn api_userside_notepad_sync(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    match crate::userside::sync_userside_notepad(&cfg).await {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_userside_test(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config.read().await.clone();
    match crate::userside::test_connection(&cfg).await {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}


async fn serve_task_map_page() -> axum::response::Html<&'static str> {
    axum::response::Html(crate::task_map::MAP_PAGE_HTML)
}

#[derive(serde::Deserialize)]
struct MapQuery {
    filter: Option<String>,
}

async fn api_userside_map_data(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<MapQuery>,
) -> Json<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let f = q.filter.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty());
    match crate::task_map::build_task_map_pins(&cfg, f).await {
        Ok((pins, unmapped)) => Json(serde_json::json!({
            "ok": true,
            "pins": pins,
            "unmapped": unmapped
        })),
        Err(e) => Json(serde_json::json!({
            "ok": false,
            "error": e
        })),
    }
}


async fn api_tg_mtproto_status(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    Json(crate::tg_mtproto::get_status(&cfg).await)
}

#[derive(serde::Deserialize)]
struct MtSendCodeReq {
    phone: String,
    api_id: Option<i32>,
    api_hash: Option<String>,
}

async fn api_tg_mtproto_send_code(
    State(state): State<Arc<AppState>>,
    Json(req): Json<MtSendCodeReq>,
) -> Json<serde_json::Value> {
    let mut cfg = state.config.write().await;
    if let Some(id) = req.api_id {
        if id > 0 { cfg.tg_mtproto_api_id = id; }
    }
    if let Some(ref h) = req.api_hash {
        if !h.trim().is_empty() { cfg.tg_mtproto_api_hash = h.trim().to_string(); }
    }
    let _ = cfg.save();
    let cfg_snap = cfg.clone();
    drop(cfg);
    crate::tg_mtproto::set_runtime_creds(cfg_snap.tg_mtproto_api_id, &cfg_snap.tg_mtproto_api_hash).await;

    match crate::tg_mtproto::send_login_code(&cfg_snap, &req.phone).await {
        Ok(msg) => Json(serde_json::json!({ "ok": true, "message": msg })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e })),
    }
}

#[derive(serde::Deserialize)]
struct MtSignInReq {
    code: Option<String>,
    password: Option<String>,
}

async fn api_tg_mtproto_sign_in(
    State(state): State<Arc<AppState>>,
    Json(req): Json<MtSignInReq>,
) -> Json<serde_json::Value> {
    match crate::tg_mtproto::complete_sign_in(
        req.code.as_deref().unwrap_or(""),
        req.password.as_deref().unwrap_or(""),
    ).await {
        Ok((msg, need_password)) => {
            if !need_password {
                crate::zoe_power::invalidate_planned_cache().await;
                let cfg = state.config.read().await.clone();
                let _ = crate::tg_mtproto::fetch_zoe_alarm_xlsx_outages(&cfg, true).await;
            }
            Json(serde_json::json!({ "ok": true, "message": msg, "need_password": need_password }))
        }
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e })),
    }
}

async fn api_tg_mtproto_sync_xlsx(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    crate::tg_mtproto::set_runtime_creds(cfg.tg_mtproto_api_id, &cfg.tg_mtproto_api_hash).await;
    crate::zoe_power::invalidate_planned_cache().await;
    match crate::tg_mtproto::fetch_zoe_alarm_xlsx_outages(&cfg, true).await {
        Ok(rows) => Json(serde_json::json!({
            "ok": true,
            "count": rows.len(),
            "message": format!("Загружено активных строк из .xlsx (@zoe_alarm): {}", rows.len())
        })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e })),
    }
}


async fn api_get_living_core(State(state): State<Arc<AppState>>) -> Json<Value> {
    let lc = state.living_core.read().await.clone();
    Json(json!({
        "ok": true,
        "living_core": lc,
        "bio_phase": lc.bio_cycle_phase(),
        "chronos": lc.chronos_perception(),
        "llm_temp": lc.llm_temperature(false),
        "routine_label": crate::state::activity_label_ru(&lc.current_routine),
        "recommended_emotion": lc.recommended_device_emotion()
    }))
}

#[derive(Deserialize)]
struct LivingCoreActionReq {
    action: String,
}

async fn api_living_core_action(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LivingCoreActionReq>,
) -> Json<Value> {
    let weather_cond = state.weather.read().await.cond.clone();
    let (msg, new_act, new_em) = {
        let mut lc = state.living_core.write().await;
        match req.action.as_str() {
            "toggle_audit" => {
                lc.audit_mode = !lc.audit_mode;
                lc.save();
                (
                    if lc.audit_mode { "Внутренний критик (SymFSM) включён" } else { "Внутренний критик (SymFSM) выключен" },
                    None,
                    None,
                )
            }
            "toggle_pause" => {
                lc.pause_mode = !lc.pause_mode;
                if lc.pause_mode {
                    lc.hormones.cortisol = (lc.hormones.cortisol - 12.0).max(5.0);
                    lc.stress = (lc.stress - 14.0).max(5.0);
                    lc.resonance_echo_nodes = lc.resonance_echo_nodes.saturating_add(1);
                }
                lc.save();
                (
                    if lc.pause_mode { "Протокол Паузы включён" } else { "Протокол Паузы выключен" },
                    None,
                    Some(lc.recommended_device_emotion()),
                )
            }
            "coffee" => {
                lc.caffeine = (lc.caffeine + 30.0).min(100.0);
                lc.energy = (lc.energy + 16.0).min(100.0);
                lc.hormones.oxytocin = (lc.hormones.oxytocin + 6.0).min(100.0);
                lc.current_routine = "coffee".to_string();
                lc.routine_until_unix = chrono::Utc::now().timestamp() + 45 * 60;
                lc.save();
                ("Кофе выпит (+энергия, +кофеин)", Some("coffee".to_string()), Some("happy"))
            }
            "soothe" => {
                lc.hormones.oxytocin = (lc.hormones.oxytocin + 18.0).min(100.0);
                lc.hormones.cortisol = (lc.hormones.cortisol - 20.0).max(8.0);
                lc.stress = (lc.stress - 22.0).max(8.0);
                lc.shadow_irritation = 0.0;
                lc.melancholia = false;
                lc.save();
                ("Тёплая перезагрузка (+окситоцин, -стресс)", None, Some("loving"))
            }
            "next_routine" => {
                lc.routine_until_unix = 0;
                let (rot, em) = lc.somatic_tick(false, &weather_cond);
                let act = rot.unwrap_or_else(|| lc.current_routine.clone());
                ("Занятие обновлено", Some(act), Some(em))
            }
            "new_dream" => {
                drop(lc);
                let _ = crate::living_core::run_nrem_rem_sleep_cycle(state.clone()).await;
                let em = state.living_core.read().await.recommended_device_emotion();
                state.send_device_json(&json!({ "type": "emotion", "emotion": em }));
                return Json(json!({ "ok": true, "message": "NREM/REM сон и граф знаний обновлены" }));
            }
            "reflect_now" => {
                drop(lc);
                let txt = crate::living_core::run_self_introspection(state.clone(), true).await;
                return Json(json!({ "ok": true, "message": txt }));
            }
            "arc_step" => {
                drop(lc);
                let summary = crate::living_core::run_daily_arc_step(state.clone(), false).await;
                return Json(json!({ "ok": true, "message": summary }));
            }
            "research_now" => {
                drop(lc);
                let (topic, summary, llm_ok) = crate::living_core::run_background_research(state.clone(), None).await;
                return Json(json!({ "ok": true, "message": format!("🔬 {} ({}): {}", topic, if llm_ok { "LLM" } else { "поиск" }, summary) }));
            }
            "dmn_now" => {
                drop(lc);
                let (thought, _) = crate::living_core::run_dmn_impulse(state.clone(), false).await;
                return Json(json!({ "ok": true, "message": thought }));
            }
            _ => ("Неизвестное действие", None, None),
        }
    };
    if let Some(act) = new_act {
        state.send_device_json(&json!({ "type": "activity", "activity": act }));
    }
    if let Some(em) = new_em {
        state.send_device_json(&json!({ "type": "emotion", "emotion": em }));
    }
    state.push_log("system", format!("LivingCore: {}", msg)).await;
    Json(json!({ "ok": true, "message": msg }))
}

#[derive(serde::Deserialize)]
struct SelfArchDecisionReq {
    id: u32,
    decision: String, // "approve" | "reject" | "rollback"
}

async fn api_get_self_arch(State(state): State<Arc<AppState>>) -> Json<Value> {
    let sa = state.self_arch.read().await.clone();
    Json(json!({
        "ok": true,
        "self_arch": sa,
    }))
}

async fn api_get_modules(State(state): State<Arc<AppState>>) -> Json<Value> {
    let sa = state.self_arch.read().await;
    Json(json!({
        "ok": true,
        "auto_enabled": sa.auto_enabled,
        "modules_count": sa.modules.len(),
        "rules_count": sa.rules.len(),
        "bricks_count": sa.brick_requests.len(),
        "modules": sa.modules,
        "rules": sa.rules,
        "brick_requests": sa.brick_requests,
    }))
}

async fn api_self_arch_decision(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SelfArchDecisionReq>,
) -> Json<Value> {
    let res = {
        let mut sa = state.self_arch.write().await;
        match req.decision.as_str() {
            "approve" => sa.approve(req.id),
            "reject" => sa.reject(req.id),
            "rollback" => sa.rollback(req.id),
            _ => Err("Неизвестное решение".to_string()),
        }
    };
    match res {
        Ok(msg) => {
            state.push_log("system", msg.clone()).await;
            Json(json!({ "ok": true, "message": msg }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}


async fn api_get_vitals(State(state): State<Arc<AppState>>) -> Json<Value> {
    let lc = state.living_core.read().await;
    Json(json!({
        "ok": true,
        "is_asleep": lc.is_user_asleep_now(),
        "vitals": lc.vitals,
    }))
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn verify_vitals_token(
    expected: &str,
    headers: &HeaderMap,
    query: &std::collections::HashMap<String, String>,
) -> bool {
    let exp = expected.trim();
    if exp.is_empty() {
        return false;
    }
    if let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let trimmed = auth.trim();
        let tok = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
            .unwrap_or(trimmed)
            .trim();
        if constant_time_eq(tok, exp) {
            return true;
        }
    }
    for hname in ["x-vitals-token", "x-webhook-token", "x-api-key"] {
        if let Some(val) = headers.get(hname).and_then(|v| v.to_str().ok()) {
            if constant_time_eq(val.trim(), exp) {
                return true;
            }
        }
    }
    if let Some(qtok) = query.get("token") {
        if constant_time_eq(qtok.trim(), exp) {
            return true;
        }
    }
    false
}

/// Isolated public-safe router bound to `vitals_bind_addr` (default 0.0.0.0:8788).
/// Exposes ONLY `POST /api/vitals` with mandatory token auth — zero access to dashboard/PC/Tuya/UserSide.
pub fn vitals_public_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/vitals", post(api_post_vitals_public))
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .with_state(state)
}

fn is_private_lan_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_private() || v4.is_loopback() || v4.is_link_local()
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

async fn api_post_vitals_public(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let expected = state.config.read().await.vitals_api_token.clone();
    if !verify_vitals_token(&expected, &headers, &query) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "unauthorized: invalid or missing vitals token" })),
        );
    }
    let from_lan = is_private_lan_ip(peer.ip());
    let is_test = body.get("test").and_then(|v| v.as_bool()) == Some(true);
    let (summary, vitals, is_asleep) = {
        let mut lc = state.living_core.write().await;
        let summary = lc.apply_vitals(&body);
        if !is_test && body.get("location").is_none() && body.get("place").is_none() {
            lc.update_location_from_vitals_ip(from_lan);
        }
        lc.save();
        (summary, lc.vitals.clone(), lc.is_user_asleep_now())
    };
    state
        .push_log(
            "system",
            format!("⌚ [{}] {}", if from_lan { "LAN" } else { "WAN" }, summary),
        )
        .await;
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "summary": summary,
            "is_asleep": is_asleep,
            "vitals": vitals,
        })),
    )
}

async fn api_post_vitals(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let expected = state.config.read().await.vitals_api_token.clone();
    // If a token is provided on LAN route, validate it; otherwise LAN route stays convenient for local tests
    let supplied = headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key("x-vitals-token")
        || headers.contains_key("x-webhook-token")
        || query.contains_key("token");
    if supplied && !verify_vitals_token(&expected, &headers, &query) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "unauthorized" })),
        );
    }
    let (summary, vitals, is_asleep) = {
        let mut lc = state.living_core.write().await;
        let summary = lc.apply_vitals(&body);
        lc.save();
        (summary, lc.vitals.clone(), lc.is_user_asleep_now())
    };
    state.push_log("system", format!("⌚ {}", summary)).await;
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "summary": summary,
            "is_asleep": is_asleep,
            "vitals": vitals,
        })),
    )
}


async fn api_camera_latest_jpg(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let snap = state.device_cam_jpeg.read().await.clone();
    if let Some((jpg, _, _)) = snap {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "no-store, no-cache, must-revalidate"),
            ],
            jpg,
        )
            .into_response()
    } else {
        (StatusCode::NOT_FOUND, "No camera frame yet").into_response()
    }
}

async fn api_camera_analyze(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Json<Value> {
    let prompt = payload.get("prompt").and_then(|v| v.as_str()).map(|s| s.to_string());
    let speak = payload.get("speak").and_then(|v| v.as_bool()).unwrap_or(false);
    match crate::watch_together::analyze_device_camera_local_gemma(state, prompt.as_deref(), speak).await {
        Ok((desc, age_ms)) => Json(json!({
            "ok": true,
            "description": desc,
            "age_ms": age_ms,
            "backend": "local_gemma"
        })),
        Err(e) => Json(json!({
            "ok": false,
            "error": e
        })),
    }
}


async fn api_get_thoughts(State(state): State<Arc<AppState>>) -> Json<Value> {
    let ts = state.thought_stream.read().await.clone();
    Json(json!({
        "ok": true,
        "enabled": ts.enabled,
        "speak_enabled": ts.speak_enabled,
        "interval_secs": ts.interval_secs,
        "last_thought": ts.last_thought_text,
        "last_mood": ts.last_mood,
        "intentions": ts.intentions,
        "entries": ts.entries,
    }))
}

async fn api_trigger_thought_now(State(state): State<Arc<AppState>>) -> Json<Value> {
    match crate::thought_stream::run_thought_tick(state, true).await {
        Ok(entry) => Json(json!({ "ok": true, "entry": entry })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

#[derive(Deserialize)]
struct ThoughtsConfigReq {
    enabled: Option<bool>,
    speak_enabled: Option<bool>,
    interval_secs: Option<u64>,
}

async fn api_set_thoughts_config(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ThoughtsConfigReq>,
) -> Json<Value> {
    let mut ts = state.thought_stream.write().await;
    if let Some(en) = req.enabled {
        ts.enabled = en;
    }
    if let Some(sp) = req.speak_enabled {
        ts.speak_enabled = sp;
    }
    if let Some(iv) = req.interval_secs {
        ts.interval_secs = iv.clamp(60, 3600);
    }
    ts.save();
    Json(json!({
        "ok": true,
        "enabled": ts.enabled,
        "speak_enabled": ts.speak_enabled,
        "interval_secs": ts.interval_secs,
    }))
}

async fn api_p4_live_look_rgb565(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let bytes = state.p4_live_look_rgb565.read().await.clone();
    if bytes.is_empty() {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain")],
            Vec::new(),
        );
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/octet-stream")],
        bytes,
    )
}

#[derive(Deserialize)]
struct LiveLookReq {
    #[serde(default)]
    prompt: String,
}

async fn api_p4_live_look_trigger(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LiveLookReq>,
) -> Json<Value> {
    match crate::visual_life::push_live_look_to_p4(state, &req.prompt, None).await {
        Ok(label) => Json(json!({ "ok": true, "label": label })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn led_bridge_page() -> Html<&'static str> {
    Html(include_str!("led_bridge.html"))
}

async fn api_led_state(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.led_strip.read().await.to_json())
}

#[derive(Deserialize)]
struct LedCmdReq {
    #[serde(default)]
    command: String,
}

async fn api_led_command(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LedCmdReq>,
) -> Json<Value> {
    let msg = crate::led_strip::apply_led_command(&state, &req.command).await;
    let st = state.led_strip.read().await.to_json();
    Json(json!({ "ok": true, "message": msg, "state": st }))
}

async fn ws_led_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |mut socket| async move {
        let init_msg = state.led_strip.read().await.to_json().to_string();
        if socket.send(Message::Text(init_msg)).await.is_err() {
            return;
        }
        let mut rx = state.led_tx.subscribe();
        loop {
            tokio::select! {
                res = rx.recv() => {
                    match res {
                        Ok(txt) => {
                            if socket.send(Message::Text(txt)).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
                msg = socket.recv() => {
                    match msg {
                        Some(Ok(Message::Close(_))) | None => break,
                        _ => {}
                    }
                }
            }
        }
    })
}


#[derive(Deserialize)]
struct PhoneMusicReq {
    playing: bool,
    #[serde(default)]
    vibe: u8,
    #[serde(default)]
    bpm: u16,
    #[serde(default)]
    energy: u8,
    #[serde(default)]
    bass: u8,
}

#[derive(Deserialize)]
struct PhoneNotificationReq {
    #[serde(default)]
    pkg: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    text: String,
}

async fn api_post_phone_notification(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PhoneNotificationReq>,
) -> Json<Value> {
    let title = req.title.trim();
    let text = req.text.trim();
    if title.is_empty() && text.is_empty() {
        return Json(json!({ "ok": false }));
    }
    let summary = if title.is_empty() {
        text.to_string()
    } else if text.is_empty() {
        title.to_string()
    } else {
        format!("{}: {}", title, text)
    };
    state
        .push_log("system", format!("🔔 Уведомление ({}): {}", req.pkg, summary))
        .await;
    let prompt = format!(
        "[Уведомление на телефоне Саши]: {}
         Коротко, в 1 живой фразе по-русски на «ты», сообщи Саше об этом уведомлении. Не вызывай инструменты.",
        summary
    );
    let _ = state.proactive_tx.send(prompt);
    Json(json!({ "ok": true }))
}

async fn api_post_phone_music(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PhoneMusicReq>,
) -> Json<Value> {
    let now_u = chrono::Utc::now().timestamp();
    let mut pm = state.phone_music.write().await;
    pm.playing = req.playing;
    pm.vibe = if req.vibe >= 1 && req.vibe <= 3 { req.vibe } else { 2 };
    pm.bpm = if req.bpm >= 55 && req.bpm <= 210 { req.bpm } else { 112 };
    pm.energy = req.energy.min(100);
    pm.bass = req.bass.min(100);
    pm.updated_unix = now_u;
    Json(json!({"ok": true}))
}

async fn api_get_consciousness(State(state): State<Arc<AppState>>) -> Json<Value> {
    let c = state.consciousness.read().await;
    Json(crate::consciousness::consciousness_json(&c))
}

async fn api_get_sleep_memrl(State(state): State<Arc<AppState>>) -> Json<Value> {
    let sm = state.sleep_memrl.read().await;
    Json(crate::sleep_memrl::sleep_memrl_json(&sm))
}

async fn api_get_telemetry(State(state): State<Arc<AppState>>) -> Json<Value> {
    let q = state.telemetry.read().await;
    let turns: Vec<_> = q.iter().cloned().collect();
    let count = turns.len();
    let fast_path_hits = turns.iter().filter(|t| t.source == "fast_path").count();
    let llm_turns: Vec<_> = turns.iter().filter(|t| t.llm_ms > 0).collect();
    let avg_llm_ms = if llm_turns.is_empty() {
        0
    } else {
        llm_turns.iter().map(|t| t.llm_ms).sum::<u64>() / llm_turns.len() as u64
    };
    let avg_total_ms = if count == 0 {
        0
    } else {
        turns.iter().map(|t| t.total_ms).sum::<u64>() / count as u64
    };
    let kv_hits = llm_turns.iter().filter(|t| !t.reset_session).count();
    let kv_hit_rate_pct = if llm_turns.is_empty() {
        0
    } else {
        (kv_hits * 100) / llm_turns.len()
    };
    Json(json!({
        "count": count,
        "fast_path_hits": fast_path_hits,
        "avg_llm_ms": avg_llm_ms,
        "avg_total_ms": avg_total_ms,
        "kv_hit_rate_pct": kv_hit_rate_pct,
        "turns": turns,
    }))
}


#[derive(Deserialize)]
struct P4PushClipReq {
    path: String,
    #[serde(default)]
    name: Option<String>,
}

async fn api_p4_push_clip(
    State(state): State<Arc<AppState>>,
    Json(req): Json<P4PushClipReq>,
) -> Json<Value> {
    match crate::p4_cmd_center::push_clip_file_to_p4(state, &req.path, req.name.as_deref()).await {
        Ok(v) => Json(v),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_p4_list_clips(State(state): State<Arc<AppState>>) -> Json<Value> {
    match crate::p4_cmd_center::list_p4_clips(state).await {
        Ok(v) => Json(v),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_agi_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let horizon_cards = state.horizon.read().await.cards.len();
    let timeline_events = state.daily_timeline.read().await.events.len();
    let playbooks = state.living_core.read().await.playbooks.len();
    let sandbox_url = state.config.read().await.sandbox_url.clone();
    Json(json!({
        "ok": true,
        "horizon_cards": horizon_cards,
        "timeline_events": timeline_events,
        "playbooks": playbooks,
        "sandbox_url": sandbox_url,
    }))
}

#[derive(Deserialize)]
struct LocalChatQuery {
    limit: Option<usize>,
    after_id: Option<u64>,
}

async fn api_local_chat_messages(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LocalChatQuery>,
) -> Json<Value> {
    Json(crate::local_chat::get_messages_json(&state, q.limit.unwrap_or(100), q.after_id).await)
}

async fn api_local_chat_delete(Path(id): Path<u64>) -> Json<Value> {
    let mut store = crate::local_chat::LocalChatStore::load();
    let deleted = store.delete_message(id);
    Json(json!({ "ok": deleted, "id": id }))
}

async fn api_local_chat_send(
    State(state): State<Arc<AppState>>,
    Json(req): Json<crate::local_chat::LocalChatSendReq>,
) -> Json<Value> {
    Json(crate::local_chat::handle_send(state, req).await)
}

async fn api_local_chat_media(Path(name): Path<String>) -> impl IntoResponse {
    match crate::local_chat::read_media_file(&name) {
        Some((mime, bytes)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "public, max-age=604800")],
            bytes,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn api_local_chat_voice(body: Bytes) -> Json<Value> {
    if body.len() < 1600 {
        return Json(json!({ "ok": false, "error": "Запись слишком короткая" }));
    }
    let raw = body.to_vec();
    match tokio::task::spawn_blocking(move || crate::gigaam_stt::transcribe_pcm16k(&raw)).await {
        Ok(Ok(transcript)) => Json(json!({ "ok": true, "transcript": transcript.trim() })),
        Ok(Err(e)) => Json(json!({ "ok": false, "error": e })),
        Err(e) => Json(json!({ "ok": false, "error": format!("stt task join: {}", e) })),
    }
}

#[derive(Deserialize)]
struct LocalChatTtsReq {
    text: String,
}

async fn api_local_chat_tts(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LocalChatTtsReq>,
) -> impl IntoResponse {
    let text = req.text.trim().to_string();
    if text.is_empty() {
        return (StatusCode::BAD_REQUEST, "empty text").into_response();
    }
    let speaker = {
        let cfg = state.config.read().await;
        crate::supertonic_onnx::set_runtime_defaults(
            &cfg.supertonic_voice,
            cfg.supertonic_steps,
            cfg.supertonic_speed,
        );
        if crate::supertonic_onnx::is_available() {
            if cfg.supertonic_voice.trim().is_empty() {
                "F1".to_string()
            } else {
                cfg.supertonic_voice.trim().to_string()
            }
        } else if cfg.silero_speaker.trim().is_empty() {
            "xenia".to_string()
        } else {
            cfg.silero_speaker.trim().to_string()
        }
    };
    match tokio::task::spawn_blocking(move || crate::silero_onnx::synthesize_pcm24k(&text, &speaker)).await {
        Ok(Ok(pcm)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "audio/pcm")],
            pcm,
        )
            .into_response(),
        Ok(Err(e)) => (StatusCode::SERVICE_UNAVAILABLE, e).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("tts join: {}", e)).into_response(),
    }
}


// ===== v2.7.0: LoRA Flywheel & Dynamic Custom Tools API =====

async fn api_lora_stats() -> Json<Value> {
    Json(crate::lora_flywheel::stats_json())
}

#[derive(Deserialize)]
struct LoraExportQuery {
    #[serde(default = "default_sft_fmt")]
    format: String,
}
fn default_sft_fmt() -> String { "sft".to_string() }

async fn api_lora_export(axum::extract::Query(q): axum::extract::Query<LoraExportQuery>) -> impl IntoResponse {
    let fmt = if q.format.eq_ignore_ascii_case("dpo") { "dpo" } else { "sft" };
    match crate::lora_flywheel::export_jsonl(fmt) {
        Ok(data) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    if fmt == "dpo" {
                        r#"attachment; filename="sophia_dpo.jsonl""#
                    } else {
                        r#"attachment; filename="sophia_sft.jsonl""#
                    },
                ),
            ],
            data,
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

#[derive(Deserialize)]
struct LoraFixReq {
    chosen: String,
    #[serde(default)]
    rejected: String,
    #[serde(default)]
    prompt: String,
}

async fn api_lora_fix(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LoraFixReq>,
) -> Json<Value> {
    let sys_prompt = state.config.read().await.system_prompt.clone();
    let ctx = if req.prompt.trim().is_empty() {
        Vec::new()
    } else {
        vec![crate::lora_flywheel::ChatTurn {
            role: "user".to_string(),
            content: req.prompt,
        }]
    };
    match crate::lora_flywheel::record_fix(&sys_prompt, &ctx, &req.rejected, &req.chosen, "api") {
        Ok(v) => Json(v),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

#[derive(Deserialize)]
struct LoraEvalReq {
    #[serde(default = "default_eval_limit")]
    limit: usize,
}
fn default_eval_limit() -> usize { 10 }

async fn api_lora_eval(
    State(state): State<Arc<AppState>>,
    body: Option<Json<LoraEvalReq>>,
) -> Json<Value> {
    let limit = body.map(|b| b.limit).unwrap_or(10);
    Json(crate::lora_flywheel::run_regression_eval(state, limit).await)
}

async fn api_custom_tools_list() -> Json<Value> {
    let tools = crate::dynamic_tools::list_tools();
    let pending = crate::dynamic_tools::get_pending_draft();
    Json(json!({
        "ok": true,
        "count": tools.len(),
        "tools": tools,
        "pending_draft": pending,
    }))
}

#[derive(Deserialize)]
struct CustomToolTestReq {
    #[serde(default = "default_py_rt")]
    runtime: String,
    code: String,
    #[serde(default)]
    description: String,
    #[serde(default = "default_ro_true")]
    read_only: bool,
    #[serde(default)]
    args: Value,
}
fn default_py_rt() -> String { "python".to_string() }
fn default_ro_true() -> bool { true }

async fn api_custom_tools_test(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CustomToolTestReq>,
) -> Json<Value> {
    Json(
        crate::dynamic_tools::test_draft(
            state,
            &req.runtime,
            &req.code,
            &req.description,
            req.read_only,
            req.args,
        )
        .await,
    )
}

#[derive(Deserialize)]
struct CustomToolSaveReq {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    runtime: String,
    #[serde(default)]
    code: String,
    #[serde(default = "default_ro_true")]
    read_only: bool,
}

async fn api_custom_tools_save(Json(req): Json<CustomToolSaveReq>) -> Json<Value> {
    let res = if req.code.trim().is_empty() {
        crate::dynamic_tools::save_pending_draft(
            &req.name,
            if req.description.trim().is_empty() { None } else { Some(&req.description) },
        )
    } else {
        crate::dynamic_tools::save_tool(crate::dynamic_tools::CustomToolSpec {
            name: req.name,
            description: req.description,
            runtime: if req.runtime.trim().is_empty() { "python".to_string() } else { req.runtime },
            code: req.code,
            parameters: json!({"type": "object"}),
            read_only: req.read_only,
            timeout_secs: 15,
            created_at: String::new(),
            runs: 0,
            failures: 0,
        })
    };
    match res {
        Ok(spec) => Json(json!({ "ok": true, "tool": spec })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

#[derive(Deserialize)]
struct CustomToolRunReq {
    name: String,
    #[serde(default)]
    args: Value,
}

async fn api_custom_tools_run(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CustomToolRunReq>,
) -> Json<Value> {
    Json(crate::dynamic_tools::run_tool(state, &req.name, req.args).await)
}

async fn api_custom_tools_delete(axum::extract::Path(name): axum::extract::Path<String>) -> Json<Value> {
    match crate::dynamic_tools::delete_tool(&name) {
        Ok(deleted) => Json(json!({ "ok": deleted, "deleted": deleted, "name": name })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

#[derive(Deserialize)]
struct WikiSearchQuery {
    q: String,
    limit: Option<usize>,
}

async fn api_wiki_status() -> Json<Value> {
    Json(crate::offline_wiki::status_json())
}

async fn api_wiki_search(Query(params): Query<WikiSearchQuery>) -> Json<Value> {
    let limit = params.limit.unwrap_or(5).clamp(1, 10);
    let q = params.q.clone();
    let hits = tokio::task::spawn_blocking(move || crate::offline_wiki::search_all(&q, limit, 1600))
        .await
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "query": params.q,
        "count": hits.len(),
        "hits": hits,
    }))
}


// --- v2.9.0 All-Local LlmRouter & Unified SQLite MemoryDb API ---

async fn api_llm_router_stats(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config.read().await;
    let mut snap = state.llm_router.snapshot_json();
    if let Some(obj) = snap.as_object_mut() {
        obj.insert("gallery_llm_url".to_string(), json!(cfg.gallery_llm_url));
        obj.insert("gallery_llm_model".to_string(), json!(cfg.gallery_llm_model));
        obj.insert("fg_active".to_string(), json!(state.llm_foreground_count.load(std::sync::atomic::Ordering::Relaxed)));
        obj.insert("bg_in_flight".to_string(), json!(state.llm_bg_in_flight.load(std::sync::atomic::Ordering::Relaxed)));
    }
    Json(snap)
}

async fn api_memory_db_stats(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.memory_db.stats_json())
}

#[derive(serde::Deserialize)]
struct MemSearchParams {
    q: Option<String>,
    kind: Option<String>,
    limit: Option<usize>,
}

async fn api_memory_db_search(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(p): axum::extract::Query<MemSearchParams>,
) -> Json<Value> {
    let q = p.q.unwrap_or_default();
    let kind_opt = p.kind.as_deref().filter(|k| !k.trim().is_empty() && *k != "all");
    let lim = p.limit.unwrap_or(25).clamp(1, 100);
    let items = if q.trim().is_empty() {
        state.memory_db.list_recent(kind_opt, lim)
    } else {
        state.memory_db.search_hybrid(q.trim(), lim, kind_opt)
    };
    Json(json!({
        "ok": true,
        "stats": state.memory_db.stats_json(),
        "items": items,
    }))
}

#[derive(serde::Deserialize)]
struct MemAddReq {
    kind: Option<String>,
    entity: Option<String>,
    content: String,
    tags: Option<String>,
    importance: Option<f32>,
}

async fn api_memory_db_add(
    State(state): State<Arc<AppState>>,
    Json(req): Json<MemAddReq>,
) -> Json<Value> {
    let kind = req.kind.as_deref().unwrap_or("fact");
    let entity = req.entity.as_deref().unwrap_or("");
    let tags = req.tags.as_deref().unwrap_or("");
    let imp = req.importance.unwrap_or(0.85);
    let id = state.memory_db.upsert_memory(kind, entity, &req.content, tags, imp, "web_ui");
    Json(json!({ "ok": id > 0, "id": id, "stats": state.memory_db.stats_json() }))
}

async fn api_memory_db_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Json<Value> {
    let deleted = state.memory_db.delete_by_id(id);
    Json(json!({ "ok": deleted, "id": id, "stats": state.memory_db.stats_json() }))
}

async fn api_memory_db_compact(State(state): State<Arc<AppState>>) -> Json<Value> {
    let st_bg = state.clone();
    let (archived, active) = tokio::task::spawn_blocking(move || st_bg.memory_db.compact_and_checkpoint())
        .await
        .unwrap_or((0, 0));
    Json(json!({
        "ok": true,
        "archived": archived,
        "active": active,
        "stats": state.memory_db.stats_json()
    }))
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Minimal dependency-free standard ZIP (STORE method) writer for Sophia backup export.
fn write_store_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let name_b = name.as_bytes();
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let offset = out.len() as u32;
        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes());  // flags
        out.extend_from_slice(&0u16.to_le_bytes());  // method = STORE
        out.extend_from_slice(&0u16.to_le_bytes());  // mod time
        out.extend_from_slice(&0u16.to_le_bytes());  // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_b);
        out.extend_from_slice(data);
        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_b);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let n = entries.len() as u16;
    out.extend_from_slice(&central);
    // End of central directory
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

async fn api_backup_export(State(state): State<Arc<AppState>>) -> Json<Value> {
    let st_bg = state.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<(String, usize, u64), String> {
        st_bg.memory_db.compact_and_checkpoint();
        let data_dir = crate::config::data_dir();
        let backup_dir = data_dir.join("backups");
        std::fs::create_dir_all(&backup_dir).map_err(|e| e.to_string())?;
        let fname = format!(
            "sophia-backup-{}.zip",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        );
        let zip_path = backup_dir.join(&fname);

        let candidates = [
            "sophia_memory.db",
            "config.json",
            "living_core.json",
            "relationship.json",
            "knowledge_graph.json",
            "episodes.json",
            "life_journal.json",
            "diary.json",
            "memory.json",
            "toponyms_ru.json",
            "thought_stream.json",
            "sleep_memrl.json",
            "self_arch.json",
        ];
        let mut entries: Vec<(&str, Vec<u8>)> = Vec::new();
        for name in candidates {
            let p = data_dir.join(name);
            if p.is_file() {
                if let Ok(bytes) = std::fs::read(&p) {
                    entries.push((name, bytes));
                }
            }
        }
        let zip_bytes = write_store_zip(&entries);
        std::fs::write(&zip_path, &zip_bytes).map_err(|e| e.to_string())?;
        Ok((fname, entries.len(), zip_bytes.len() as u64))
    })
    .await;

    match res {
        Ok(Ok((fname, count, size))) => Json(json!({
            "ok": true,
            "filename": fname,
            "files_count": count,
            "size_bytes": size,
            "download_url": format!("/api/backup/download/{}", fname)
        })),
        Ok(Err(e)) => Json(json!({ "ok": false, "error": e })),
        Err(e) => Json(json!({ "ok": false, "error": format!("join error: {}", e) })),
    }
}

async fn api_backup_download(Path(filename): Path<String>) -> impl axum::response::IntoResponse {
    use axum::http::{header, StatusCode};
    if filename.contains("..") || filename.contains('/') || filename.contains('\\') || !filename.ends_with(".zip") {
        return (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "text/plain")], Vec::new());
    }
    let path = crate::config::data_dir().join("backups").join(&filename);
    match tokio::fs::read(&path).await {
        Ok(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/zip")],
            bytes,
        ),
        Err(_) => (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "text/plain")], Vec::new()),
    }
}

async fn api_memory_db_consolidate(State(state): State<Arc<AppState>>) -> Json<Value> {
    match crate::memory_db::run_sleep_consolidation(&state, true).await {
        Ok((archived, created)) => Json(json!({
            "ok": true,
            "archived_episodes": archived,
            "created_facts": created,
            "stats": state.memory_db.stats_json()
        })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

/// Pure-Rust STORE-method ZIP reader matching `write_store_zip`, with CRC32 verification.
fn read_store_zip(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos + 30 <= bytes.len() {
        let sig = u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        if sig == 0x0201_4b50 || sig == 0x0605_4b50 {
            break;
        }
        if sig != 0x0403_4b50 {
            return Err("Некорректный формат ZIP-архива".to_string());
        }
        let method = u16::from_le_bytes([bytes[pos + 8], bytes[pos + 9]]);
        if method != 0 {
            return Err("Поддерживаются архивы, созданные кнопкой «Бэкап» Софии (метод STORE)".to_string());
        }
        let expected_crc = u32::from_le_bytes([bytes[pos + 14], bytes[pos + 15], bytes[pos + 16], bytes[pos + 17]]);
        let comp_size = u32::from_le_bytes([bytes[pos + 18], bytes[pos + 19], bytes[pos + 20], bytes[pos + 21]]) as usize;
        let name_len = u16::from_le_bytes([bytes[pos + 26], bytes[pos + 27]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[pos + 28], bytes[pos + 29]]) as usize;
        let data_start = pos + 30 + name_len + extra_len;
        let data_end = data_start.saturating_add(comp_size);
        if data_end > bytes.len() {
            return Err("ZIP-архив повреждён или обрезан".to_string());
        }
        let name = String::from_utf8_lossy(&bytes[pos + 30..pos + 30 + name_len]).to_string();
        let data = bytes[data_start..data_end].to_vec();
        if crc32_ieee(&data) != expected_crc {
            return Err(format!("Ошибка контрольной суммы CRC32 для файла {}", name));
        }
        out.push((name, data));
        pos = data_end;
    }
    if out.is_empty() {
        return Err("Архив пуст".to_string());
    }
    Ok(out)
}

async fn api_backup_import(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Json<Value> {
    if body.is_empty() || body.len() > 32 * 1024 * 1024 {
        return Json(json!({ "ok": false, "error": "Пустой или слишком большой архив (лимит 32 МБ)" }));
    }
    let bytes = body.to_vec();
    let st_bg = state.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<Vec<String>, String> {
        let entries = read_store_zip(&bytes)?;
        let allowed = [
            "sophia_memory.db",
            "config.json",
            "living_core.json",
            "relationship.json",
            "knowledge_graph.json",
            "episodes.json",
            "life_journal.json",
            "diary.json",
            "memory.json",
            "toponyms_ru.json",
            "thought_stream.json",
            "sleep_memrl.json",
            "self_arch.json",
        ];
        st_bg.memory_db.compact_and_checkpoint();
        let data_dir = crate::config::data_dir();
        let _ = std::fs::create_dir_all(&data_dir);
        let mut restored = Vec::new();
        for (name, data) in entries {
            let base = name.rsplit('/').next().unwrap_or(&name);
            if !allowed.contains(&base) {
                continue;
            }
            if base == "sophia_memory.db" {
                let _ = std::fs::remove_file(data_dir.join("sophia_memory.db-wal"));
                let _ = std::fs::remove_file(data_dir.join("sophia_memory.db-shm"));
            }
            std::fs::write(data_dir.join(base), &data).map_err(|e| format!("{}: {}", base, e))?;
            restored.push(base.to_string());
        }
        if restored.is_empty() {
            return Err("В архиве не найдено ни одного файла состояния Софии".to_string());
        }
        Ok(restored)
    })
    .await;

    match res {
        Ok(Ok(restored)) => Json(json!({
            "ok": true,
            "restored_files": restored,
            "note": "Восстановлено! Нажми «Hub ↻» в приложении, чтобы подхватить новую базу и конфиг."
        })),
        Ok(Err(e)) => Json(json!({ "ok": false, "error": e })),
        Err(e) => Json(json!({ "ok": false, "error": format!("join error: {}", e) })),
    }
}

#[cfg(test)]
mod backup_zip_tests {
    use super::*;

    #[test]
    fn store_zip_export_import_roundtrip_verifies_crc32() {
        let entries = vec![
            ("config.json", br#"{"ok":true}"#.to_vec()),
            ("toponyms_ru.json", r#"{"Мирне":"посёлок Мирный"}"#.as_bytes().to_vec()),
        ];
        let z = write_store_zip(&entries);
        let parsed = read_store_zip(&z).expect("valid zip roundtrip");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "config.json");
        assert_eq!(parsed[0].1, br#"{"ok":true}"#);
        assert_eq!(parsed[1].0, "toponyms_ru.json");
        assert_eq!(parsed[1].1, r#"{"Мирне":"посёлок Мирный"}"#.as_bytes());
    }
}
