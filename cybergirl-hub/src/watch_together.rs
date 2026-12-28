use crate::state::AppState;
use base64::Engine;
use chrono::Timelike;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tracing::{info, warn};

#[cfg(target_os = "windows")]
#[link(name = "winmm")]
extern "system" {
    fn PlaySoundA(pszSound: *const u8, hmod: *mut std::ffi::c_void, fdwSound: u32) -> i32;
}

/// Plays a WAV buffer asynchronously on Windows PC speakers via native winmm PlaySoundA(SND_MEMORY).
fn spawn_play_wav_on_pc(wav: Vec<u8>) {
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(move || {
            // SND_SYNC (0x0) | SND_MEMORY (0x4) | SND_NODEFAULT (0x2)
            const SND_MEMORY_SYNC: u32 = 0x0000_0004 | 0x0000_0002;
            unsafe {
                let _ = PlaySoundA(wav.as_ptr(), std::ptr::null_mut(), SND_MEMORY_SYNC);
            }
        });
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = wav;
    }
}


/// Plays a WAV buffer on the Android phone running AI Edge Gallery v6+ (:8770/v1/audio/play).
pub fn spawn_play_wav_on_phone(gallery_url: String, wav: Vec<u8>, volume_pct: u8) {
    let base = gallery_url.trim().trim_end_matches('/').to_string();
    if base.is_empty() || wav.len() < 44 {
        return;
    }
    let vol = (volume_pct.min(100) as f32) / 100.0;
    let url = format!("{}/v1/audio/play?volume={:.2}", base, vol);
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(12))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        match client
            .post(&url)
            .header("Content-Type", "audio/wav")
            .body(wav)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => {
                info!("Phone speaker played voice WAV ({})", url);
            }
            Ok(r) => {
                warn!("Phone speaker voice error HTTP {} ({})", r.status(), url);
            }
            Err(e) => {
                warn!("Phone speaker unreachable ({}): {}", url, e);
            }
        }
    });
}

/// Streams 24kHz mono s16le PCM voice to connected AiKoder S3 LCD (type 0x02).
fn spawn_stream_voice_to_esp32(state: Arc<AppState>, pcm24k: Vec<u8>) {
    tokio::spawn(async move {
        let dur_ms = ((pcm24k.len() as u64) * 1000) / (24_000 * 2);
        state.mark_voice_speaking_ms(dur_ms + 800);
        state.send_device_json(&json!({ "type": "state", "state": "speaking" }));
        let mut next_tick = tokio::time::Instant::now();
        for (idx, chunk) in pcm24k.chunks(1920).enumerate() {
            let mut frame = Vec::with_capacity(1 + chunk.len());
            frame.push(0x02u8);
            frame.extend_from_slice(chunk);
            let _ = state.device_audio_tx.send(frame);
            if idx >= 4 {
                next_tick += std::time::Duration::from_millis(40);
                tokio::time::sleep_until(next_tick).await;
            } else if idx == 3 {
                next_tick = tokio::time::Instant::now();
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(280)).await;
        state.send_device_json(&json!({ "type": "state", "state": "idle" }));
    });
}

/// Read the active foreground Windows window title via lightweight PowerShell Win32 call.
pub async fn get_active_window_title() -> String {
    #[cfg(target_os = "windows")]
    {
        let ps = r#"Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public class WinTitle {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
}
"@
$h = [WinTitle]::GetForegroundWindow()
$sb = New-Object System.Text.StringBuilder 256
[void][WinTitle]::GetWindowText($h, $sb, 256)
$sb.ToString()"#;
        let out = tokio::process::Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", ps])
            .output()
            .await;
        if let Ok(o) = out {
            return String::from_utf8_lossy(&o.stdout).trim().to_string();
        }
    }
    String::new()
}

fn strip_thought_tags(raw: &str) -> String {
    let mut s = raw.to_string();
    while let Some(start) = s.find("<thought>") {
        if let Some(end_rel) = s[start..].find("</thought>") {
            let end = start + end_rel + "</thought>".len();
            s.replace_range(start..end, "");
        } else {
            s.truncate(start);
            break;
        }
    }
    s.trim()
        .trim_matches('"')
        .trim_matches('«')
        .trim_matches('»')
        .trim()
        .to_string()
}

/// Fast sampled fingerprint of a JPEG buffer to skip unchanged/idle screens.
fn quick_jpeg_fingerprint(jpg: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325 ^ (jpg.len() as u64);
    let step = (jpg.len() / 256).max(1);
    let mut i = 0usize;
    while i < jpg.len() {
        h ^= jpg[i] as u64;
        h = h.wrapping_mul(0x100000001b3);
        i += step;
    }
    h
}

fn detect_context_hint(win_title: &str) -> &'static str {
    let low = win_title.to_lowercase();
    const CODING: &[&str] = &[
        "visual studio", "vs code", " - code", "cursor", "powershell", "cmd.exe",
        "terminal", "putty", "openscad", "kicad", "freecad", "arduino", "esp-idf",
        "cargo", "rustc", "github", "gitlab", "clion", "pycharm", "intellij", "notepad++",
    ];
    const VIDEO: &[&str] = &[
        "youtube", "twitch", "netflix", "rezka", "hdrezka", "megogo", "kinopoisk",
        "vlc", "mpc-hc", "potplayer", "фильм", "сериал",
    ];
    const GAMING: &[&str] = &[
        "steam", "dota", "counter-strike", "cs2", "stalker", "s.t.a.l.k.e.r",
        "cyberpunk", "valorant", "minecraft", "gta", "war thunder", "world of tanks",
        "elden ring", "witcher", "metro",
    ];
    if CODING.iter().any(|k| low.contains(k)) {
        "coding"
    } else if VIDEO.iter().any(|k| low.contains(k)) {
        "video"
    } else if GAMING.iter().any(|k| low.contains(k)) {
        "gaming"
    } else {
        "general"
    }
}

/// Calls free local AI Edge Gallery v5 Vision (:8770/v1/chat/completions) on OnePlus Ace 2 Pro.
async fn call_gallery_e4b_vision(
    client: &reqwest::Client,
    cfg: &crate::config::AppConfig,
    instruction: &str,
    jpg_b64: &str,
) -> Result<String, String> {
    let raw_url = cfg.gallery_llm_url.trim().trim_end_matches('/');
    if raw_url.is_empty() {
        return Err("gallery_llm_url empty".to_string());
    }
    let url = format!("{}/v1/chat/completions", raw_url);
    let model = if cfg.gallery_llm_model.trim().is_empty() {
        "default"
    } else {
        cfg.gallery_llm_model.trim()
    };

    let mut body = json!({
        "model": model,
        "messages": [
            {
                "role": "system",
                "content": "Ты — София, 18-летняя девушка-компаньон (о себе СТРОГО женский род). Твой пользователь — парень Саша (обращайся к нему на «ты» СТРОГО в мужском роде). Отвечай по-русски ОДНОЙ короткой живой фразой (8-18 слов) без канцеляризмов и без рассуждений вслух."
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "image_url",
                        "image_url": { "url": format!("data:image/jpeg;base64,{}", jpg_b64) }
                    },
                    {
                        "type": "text",
                        "text": instruction
                    }
                ]
            }
        ],
        "session_id": "bg_worker",
        "ephemeral": true,
        "reset_session": true,
        "enable_thinking": false,
        "thinking_budget": 0,
        "temperature": 0.8,
        "max_tokens": 96
    });
    cfg.apply_gallery_params(&mut body, true);

    let resp = crate::config::apply_bearer_auth(
        client.post(&url),
        &cfg.gallery_llm_api_key,
    )
        .json(&body)
        .timeout(std::time::Duration::from_secs(28))
        .send()
        .await
        .map_err(|e| format!("Gallery E4B Vision network error: {}", e))?;

    if !resp.status().is_success() {
        let st = resp.status();
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("Gallery E4B Vision HTTP {}: {}", st, txt));
    }

    let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let raw = v["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("");
    Ok(strip_thought_tags(raw))
}

/// Fallback to Gemini cloud Vision only if local Gallery E4B is unavailable and API key is set.
async fn call_gemini_vision_fallback(
    client: &reqwest::Client,
    cfg: &crate::config::AppConfig,
    instruction: &str,
    jpg_b64: &str,
) -> Result<String, String> {
    if cfg.gemini_api_key.trim().is_empty() {
        return Err("GEMINI_API_KEY not configured".to_string());
    }
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent?key={}",
        cfg.gemini_api_key.trim()
    );
    let body = json!({
        "contents": [{
            "role": "user",
            "parts": [
                { "text": instruction },
                { "inline_data": { "mime_type": "image/jpeg", "data": jpg_b64 } }
            ]
        }],
        "generationConfig": {
            "temperature": 0.85,
            "maxOutputTokens": 90
        }
    });

    let resp = client
        .post(&url)
        .json(&body)
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("Gemini Vision HTTP error: {}", e))?;

    if !resp.status().is_success() {
        let st = resp.status();
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("Gemini Vision HTTP {}: {}", st, txt));
    }

    let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let raw = v["candidates"][0]["content"]["parts"][0]["text"]
        .as_str()
        .unwrap_or("");
    Ok(strip_thought_tags(raw))
}

/// Run one Watch & Code Together observation cycle using FREE local E4B Vision (:8770) first,
/// with automatic fallback to Gemini Vision if phone Gallery is unreachable.
pub async fn run_watch_together_once(state: Arc<AppState>, force: bool) -> Result<Option<String>, String> {
    let cfg = state.config.read().await.clone();
    let win_title = get_active_window_title().await;
    let jpg = crate::pc_tools::capture_pc_screen_jpeg_sized(768, 55).await?;
    let jpg_b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);

    let rel = state.relationship.read().await.clone();
    let ctx_kind = detect_context_hint(&win_title);
    let ctx_extra = match ctx_kind {
        "coding" => "Сейчас открыт код, терминал или CAD. Если на экране есть красная ошибка компиляции/терминала/баг — коротко подскажи, что там сломалось! Если всё чисто — подбодри или подколи по делу.",
        "video" => "Сейчас идёт видео, YouTube или фильм. Реагируй живо на сцену или тему ролика, как подруга рядом на диване.",
        "gaming" => "Сейчас игра. Поболей за него, прокомментируй момент на экране или по-доброму подколи.",
        _ => "Прокомментируй то, что реально видишь на экране (сайт, чат, картинку, музыку или работу).",
    };

    let instruction = if force {
        format!(
            "Активное окно Windows: «{}». Твой вайб: {}, настроение: {}.\n{}\nПосмотри на скриншот и скажи ОДНУ короткую, живую, естественную реплику (8-18 слов) на «ты» от женского лица. Без «чем помочь» и без воды.",
            if win_title.is_empty() { "рабочий стол" } else { &win_title },
            rel.vibe_label_ru(),
            rel.mood,
            ctx_extra,
        )
    } else {
        format!(
            "Режим «смотрим и кодим вместе». Активное окно Windows: «{}». Твой вайб: {}, настроение: {}.\n{}\nЕсли на экране есть что-то интересное (сцена в видео, ошибка в терминале/коде, игра, мем, интересный сайт) — скажи ОДНУ короткую живую реплику (до 16 слов) на «ты». Если экран пустой или ничего нового — ответь ровно одним словом: SKIP",
            if win_title.is_empty() { "рабочий стол" } else { &win_title },
            rel.vibe_label_ru(),
            rel.mood,
            ctx_extra,
        )
    };

    let client = state.http_lan.clone();
    // v53.186: Never block active TG chat from background Screen Co-Pilot
    if state.llm_foreground_count.load(std::sync::atomic::Ordering::Acquire) > 0
        || state.seconds_since_user_activity() < 120
    {
        return Ok(None);
    }
    let _wt_permit = match tokio::time::timeout(
        std::time::Duration::from_secs(2),
        state.llm_bg_sem.acquire(),
    )
    .await
    {
        Ok(Ok(p)) => p,
        _ => return Ok(None),
    };
    let _wt_guard = crate::state::BackgroundLlmGuard::enter(state.clone());
    let (reply, backend) = match call_gallery_e4b_vision(&client, &cfg, &instruction, &jpg_b64).await {
        Ok(r) if !r.is_empty() => (r, "E4B Vision"),
        Err(e4b_err) => {
            warn!("Watch-Together E4B Vision unavailable ({}), trying Gemini fallback", e4b_err);
            match call_gemini_vision_fallback(&client, &cfg, &instruction, &jpg_b64).await {
                Ok(r) => (r, "Gemini Vision"),
                Err(gem_err) => {
                    return Err(format!("E4B Vision: {} | Gemini: {}", e4b_err, gem_err));
                }
            }
        }
        Ok(_) => (String::new(), "E4B Vision"),
    };

    if reply.is_empty() || reply.eq_ignore_ascii_case("SKIP") || reply.to_uppercase().starts_with("SKIP") {
        return Ok(None);
    }

    info!("Watch-Together [{}] ({}): {}", backend, win_title, reply);
    // push_log("ai", ...) also updates live_reply_text/live_reply_seq so sophia-pet pops up the bubble automatically!
    state
        .push_log("ai", format!("👀 {}", reply))
        .await;

    // Synthesize short voice WAV (with micro-ambience) and play it out loud!
    let w_cond = state.weather.read().await.cond.clone();
    let audio_b64 = match crate::telegram::synthesize_voice_pcm24k_pub(&cfg, &reply).await {
        Ok(pcm) => {
            let hr = chrono::Local::now().hour();
            let amb = crate::lipsync::mix_room_ambient_pcm24k(&pcm, &w_cond, &rel.vibe, hr);
            let wav = crate::lipsync::build_wav_24k_pub(&amb);
            let has_esp = !state.devices.read().await.is_empty();
            if cfg.music_output.eq_ignore_ascii_case("phone") && !cfg.gallery_llm_url.trim().is_empty() {
                spawn_play_wav_on_phone(cfg.gallery_llm_url.clone(), wav.clone(), 100);
            } else if cfg.music_output.eq_ignore_ascii_case("esp32") && has_esp {
                spawn_stream_voice_to_esp32(state.clone(), amb);
            } else {
                spawn_play_wav_on_pc(wav.clone());
            }
            Some(base64::engine::general_purpose::STANDARD.encode(&wav))
        }
        Err(_) => None,
    };

    let emotion = detect_simple_emotion(&reply, &rel.vibe);
    let ev = json!({
        "type": "speak",
        "source": "watch_together",
        "backend": backend,
        "text": reply,
        "emotion": emotion,
        "audio_wav_b64": audio_b64,
    })
    .to_string();
    let _ = state.pet_tx.send(ev);

    // Update ESP32-S3 emotion so AiKoder S3 reacts simultaneously
    let _ = state
        .device_cmd_tx
        .send(json!({ "type": "emotion", "emotion": emotion }).to_string());

    Ok(Some(reply))
}

fn detect_simple_emotion(text: &str, vibe: &str) -> &'static str {
    let low = text.to_lowercase();
    if low.contains("хах") || low.contains("круто") || low.contains("клас") || low.contains("😂") || low.contains("😄") || vibe == "flirt" {
        "happy"
    } else if low.contains("ошибк") || low.contains("error") || low.contains("баг") || low.contains("ого") || low.contains("вау") || low.contains("?!") || low.contains("😮") {
        "surprised"
    } else if low.contains("хм") || low.contains("интерес") || low.contains("🤔") {
        "thinking"
    } else {
        "wink"
    }
}

/// Background Watch & Code Together loop (runs only when toggled ON in Web UI, sophia-pet menu, or `/watch on`).
pub fn spawn_watch_together_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut last_fp: u64 = 0;
        let mut last_title = String::new();
        let mut unchanged_skips: u32 = 0;

        loop {
            let interval = state
                .watch_together_interval_sec
                .load(Ordering::Relaxed)
                .clamp(20, 600);
            tokio::time::sleep(std::time::Duration::from_secs(interval)).await;

            if !state.watch_together_enabled.load(Ordering::Relaxed) {
                continue;
            }
            if state.alert_status.read().await.active {
                continue;
            }

            let cur_title = get_active_window_title().await;
            if cur_title.is_empty() {
                continue;
            }

            // Lightweight pre-check: skip static AFK screen without waking the phone GPU
            if let Ok(jpg) = crate::pc_tools::capture_pc_screen_jpeg_sized(320, 40).await {
                let fp = quick_jpeg_fingerprint(&jpg);
                if fp == last_fp && cur_title == last_title && unchanged_skips < 3 {
                    unchanged_skips += 1;
                    continue;
                }
                last_fp = fp;
                unchanged_skips = 0;
            }
            last_title = cur_title;

            if let Err(e) = run_watch_together_once(state.clone(), false).await {
                warn!("Watch-Together tick skipped: {}", e);
            }
        }
    });
}


/// Analyzes the latest ESP32-P4 OV02C10 camera JPEG frame strictly via FREE local Gemma Vision
/// (`gallery_llm_url`, e.g. http://<phone>:8770/v1/chat/completions).
pub async fn analyze_device_camera_local_gemma(
    state: Arc<AppState>,
    custom_prompt: Option<&str>,
    speak: bool,
) -> Result<(String, u64), String> {
    let snap = state.device_cam_jpeg.read().await.clone();
    let Some((jpg, ts_ms, dev_name)) = snap else {
        return Err("Камера ESP32-P4 ещё не прислала кадр — нажми кнопку CAM на экране платы".to_string());
    };
    if jpg.len() < 100 {
        return Err("Пустой кадр с камеры ESP32-P4".to_string());
    }
    let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
    let age_ms = now_ms.saturating_sub(ts_ms);

    let cfg = state.config.read().await.clone();
    if cfg.gallery_llm_url.trim().is_empty() {
        return Err("Локальная Gemma (gallery_llm_url) не настроена в конфиге хаба".to_string());
    }

    let jpg_b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
    let q = custom_prompt.map(|s| s.trim()).filter(|s| !s.is_empty());
    let instruction = if let Some(question) = q {
        format!(
            "Это живой кадр с твоей камеры ESP32-P4 (OV02C10) на столе у Саши. Вопрос Саши: «{}». Ответь по-русски коротко, конкретно и естественно (1-2 фразы) о том, что ты реально видишь на фото.",
            question
        )
    } else {
        "Это живой кадр с твоей камеры ESP32-P4 (OV02C10) на столе у Саши. Опиши коротко, живо и естественно (1-2 фразы по-русски), что или кого ты видишь перед собой в комнате.".to_string()
    };

    let client = state.http_lan.clone();
    let reply = call_gallery_e4b_vision(&client, &cfg, &instruction, &jpg_b64).await?;
    if reply.is_empty() {
        return Err("Локальная Gemma Vision вернула пустой ответ".to_string());
    }

    *state.device_cam_last_desc.write().await = reply.clone();
    info!("P4 Camera [{}] -> Local Gemma ({}ms old): {}", dev_name, age_ms, reply);
    state.push_log("ai", format!("📷 {}", reply)).await;

    if speak {
        let rel = state.relationship.read().await.clone();
        let w_cond = state.weather.read().await.cond.clone();
        let audio_b64 = match crate::telegram::synthesize_voice_pcm24k_pub(&cfg, &reply).await {
            Ok(pcm) => {
                let hr = chrono::Local::now().hour();
                let amb = crate::lipsync::mix_room_ambient_pcm24k(&pcm, &w_cond, &rel.vibe, hr);
                let wav = crate::lipsync::build_wav_24k_pub(&amb);
                let has_esp = !state.devices.read().await.is_empty();
                if cfg.music_output.eq_ignore_ascii_case("phone") && !cfg.gallery_llm_url.trim().is_empty() {
                    spawn_play_wav_on_phone(cfg.gallery_llm_url.clone(), wav.clone(), 100);
                } else if cfg.music_output.eq_ignore_ascii_case("esp32") && has_esp {
                    spawn_stream_voice_to_esp32(state.clone(), amb);
                } else {
                    spawn_play_wav_on_pc(wav.clone());
                }
                Some(base64::engine::general_purpose::STANDARD.encode(&wav))
            }
            Err(_) => None,
        };
        let emotion = detect_simple_emotion(&reply, &rel.vibe);
        let ev = json!({
            "type": "speak",
            "source": "p4_camera",
            "backend": "Local Gemma Vision",
            "text": reply,
            "emotion": emotion,
            "audio_wav_b64": audio_b64,
        })
        .to_string();
        let _ = state.pet_tx.send(ev);
        let _ = state
            .device_cmd_tx
            .send(json!({ "type": "emotion", "emotion": emotion }).to_string());
    }

    Ok((reply, age_ms))
}
