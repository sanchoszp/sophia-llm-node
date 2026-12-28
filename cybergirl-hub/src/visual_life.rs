use crate::state::AppState;
use chrono::Timelike;
use image::imageops::FilterType;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{info, warn};

pub const P4_LOOK_W: u32 = 340;
pub const P4_LOOK_H: u32 = 340;

fn owner_tg_target(cfg: &crate::config::AppConfig) -> Option<(String, i64)> {
    let token = cfg.telegram_bot_token.trim().to_string();
    if token.is_empty() {
        return None;
    }
    let chat_id = cfg
        .telegram_allowed_chat_ids
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .find_map(|s| s.trim().parse::<i64>().ok())?;
    Some((token, chat_id))
}

fn live_look_disk_path() -> PathBuf {
    crate::config::data_dir().join("p4_live_look.rgb565")
}

pub fn load_saved_live_look() -> Vec<u8> {
    let p = live_look_disk_path();
    let expected = (P4_LOOK_W * P4_LOOK_H * 2) as usize;
    if let Ok(b) = std::fs::read(&p) {
        if b.len() == expected {
            return b;
        }
    }
    Vec::new()
}

/// Convert raw PNG/JPEG bytes into center-cropped 340x340 RGB565 little-endian buffer for ESP32-P4 LVGL.
pub fn encode_rgb565_340(img_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let dyn_img = image::load_from_memory(img_bytes).map_err(|e| format!("decode image: {}", e))?;
    let rgb = dyn_img.to_rgb8();
    let (w, h) = rgb.dimensions();
    let side = w.min(h);
    let x0 = (w - side) / 2;
    // Slightly bias crop upward on tall portraits to keep Sophia's face centered
    let y0 = if h > w { (h - side) / 4 } else { (h - side) / 2 };
    let cropped = image::imageops::crop_imm(&rgb, x0, y0, side, side).to_image();
    let resized = image::imageops::resize(&cropped, P4_LOOK_W, P4_LOOK_H, FilterType::Lanczos3);

    let mut out = Vec::with_capacity((P4_LOOK_W * P4_LOOK_H * 2) as usize);
    for px in resized.pixels() {
        let r = px[0] as u16;
        let g = px[1] as u16;
        let b = px[2] as u16;
        let v: u16 = ((r & 0xF8) << 8) | ((g & 0xFC) << 3) | (b >> 3);
        out.extend_from_slice(&v.to_le_bytes());
    }
    Ok(out)
}

async fn translate_to_en_visual_prompt(state: &Arc<AppState>, instruction: &str, ru_input: &str) -> String {
    match crate::telegram::run_background_llm(state, instruction, ru_input, 90, 0.5).await {
        Ok(s) if s.trim().len() >= 10 => s
            .trim()
            .replace(['\n', '\r', '"', '`', '*'], " ")
            .chars()
            .take(260)
            .collect(),
        _ => ru_input.chars().take(180).collect(),
    }
}

/// #1 Dream Visualizer: turns Sophia's REM dream into surreal digital art via Nightmare NPU and sends to Telegram.
pub async fn visualize_and_send_dream(
    state: Arc<AppState>,
    dream_text: String,
    summary_text: String,
    target_chat_id: Option<i64>,
) -> Result<(), String> {
    if dream_text.trim().is_empty() {
        return Err("Сон ещё не сгенерирован".to_string());
    }
    let cfg = state.config.read().await.clone();
    if cfg.nightmare_api_url.trim().is_empty() {
        return Err("Nightmare API не настроен".to_string());
    }
    let (token, default_chat) = owner_tg_target(&cfg).ok_or_else(|| "Telegram не настроен".to_string())?;
    let chat_id = target_chat_id.unwrap_or(default_chat);

    let en_prompt = translate_to_en_visual_prompt(
        &state,
        "Convert this Russian dream into a concise 18-28 word surreal atmospheric cyberpunk digital art prompt in English. Output ONLY the English prompt.",
        &dream_text,
    )
    .await;
    let final_prompt = format!(
        "surreal dreamscape digital painting, cinematic atmospheric lighting, ethereal cyberpunk mood, {}",
        en_prompt
    );

    let img = crate::nightmare::generate_image(&cfg, &final_prompt, false).await?;
    let client = state.http_ext.clone();
    let mut cap = format!("🌙 Картина сна Софии:\n{}", dream_text);
    if !summary_text.is_empty() {
        cap.push_str(&format!("\n\n🧠 NREM-итог: {}", summary_text));
    }
    let cap_trim: String = cap.chars().take(950).collect();
    let _ = crate::telegram::send_telegram_photo(&client, &token, chat_id, img, &cap_trim).await;
    state
        .push_log("info", "[VisualLife] Картина сна отправлена в Telegram".to_string())
        .await;
    Ok(())
}

/// #2 Dynamic Live Look on 7" P4-V3 Screen (`/p4look [описание|auto]` + REST `/api/p4/live_look`).
pub async fn push_live_look_to_p4(
    state: Arc<AppState>,
    custom_desc: &str,
    target_chat_id: Option<i64>,
) -> Result<String, String> {
    let cfg = state.config.read().await.clone();
    if cfg.nightmare_api_url.trim().is_empty() {
        return Err("Nightmare Mobile API не настроен".to_string());
    }

    let trimmed = custom_desc.trim();
    let (en_scene, ru_label) = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        let (temp_c, cond) = {
            let w = state.weather.read().await;
            (w.temp_c, w.cond.clone())
        };
        let mood = state.thought_stream.read().await.last_mood.clone();
        let hr = chrono::Local::now().hour();
        let time_lighting = match hr {
            6..=11 => "soft morning sunlight through window, holding warm coffee mug",
            12..=17 => "bright natural daylight in cozy cyberpunk room",
            18..=22 => "warm evening neon cyan and pink ambient room lighting",
            _ => "late night cozy neon glow, soft lamp light",
        };
        let outfit = if temp_c <= 2 {
            "wearing cozy oversized knit sweater and warm scarf"
        } else if temp_c <= 12 {
            "wearing stylish oversized cyberpunk hoodie"
        } else {
            "wearing light casual streetwear top and neon accessories"
        };
        let expr = match mood.as_str() {
            "happy" | "playful" => "warm playful smile, looking at camera",
            "cozy" => "relaxed gentle smile, cozy vibe",
            "curious" => "curious expressive eyes, slight head tilt",
            _ => "soft confident smile, looking at camera",
        };
        (
            format!("{}, {}, {}, close-up portrait centered", outfit, time_lighting, expr),
            format!("авто-образ ({}°C {}, настроение: {})", temp_c, cond, mood),
        )
    } else {
        let en = translate_to_en_visual_prompt(
            &state,
            "Translate this Russian outfit/scene request for a portrait selfie into concise English (8-18 words, describe ONLY outfit, pose, lighting, mood). Output ONLY English.",
            trimmed,
        )
        .await;
        (format!("{}, close-up portrait centered", en), trimmed.to_string())
    };

    info!("[VisualLife] Generating P4 Live Look: {}", en_scene);
    let img = crate::nightmare::generate_image(&cfg, &en_scene, true).await?;
    let rgb565 = tokio::task::spawn_blocking({
        let img_c = img.clone();
        move || encode_rgb565_340(&img_c)
    })
    .await
    .map_err(|e| format!("join error: {}", e))??;

    {
        let mut buf = state.p4_live_look_rgb565.write().await;
        *buf = rgb565.clone();
    }
    let _ = tokio::fs::write(live_look_disk_path(), &rgb565).await;

    // Notify ESP32-P4 to pull `/api/p4/live_look.rgb565` and showcase it
    state.send_device_json(&json!({ "type": "live_look" }));
    state
        .push_log("info", format!("[VisualLife] Новый образ отправлен на P4-V3: {}", ru_label))
        .await;

    if let Some((token, default_chat)) = owner_tg_target(&cfg) {
        let chat_id = target_chat_id.unwrap_or(default_chat);
        let client = state.http_ext.clone();
        let cap = format!("✨ Новый образ Софии на 7\" экране P4-V3 ({})", ru_label);
        let _ = crate::telegram::send_telegram_photo(&client, &token, chat_id, img, &cap).await;
    }

    Ok(ru_label)
}

/// #3 Morning Weather Look-Check (`/lookcheck` + automatic once per morning).
pub async fn send_weather_look_check(
    state: Arc<AppState>,
    target_chat_id: Option<i64>,
) -> Result<(), String> {
    let cfg = state.config.read().await.clone();
    if cfg.nightmare_api_url.trim().is_empty() {
        return Err("Nightmare Mobile API не настроен".to_string());
    }
    let (token, default_chat) = owner_tg_target(&cfg).ok_or_else(|| "Telegram не настроен".to_string())?;
    let chat_id = target_chat_id.unwrap_or(default_chat);

    let (temp_c, cond) = {
        let w = state.weather.read().await;
        (w.temp_c, w.cond.clone())
    };
    let alert_active = state.alert_status.read().await.active;
    let cond_low = cond.to_lowercase();

    let (en_outfit, ru_tip) = if cond_low.contains("дожд") || cond_low.contains("rain") {
        (
            "wearing sleek dark waterproof cyberpunk windbreaker with hood, raindrops on city window behind, morning daylight, warm smile",
            "За окном дождь — прихвати непромокаемую куртку или зонт.",
        )
    } else if temp_c <= 0 {
        (
            "wearing warm dark winter parka with faux fur collar, cozy knit scarf, frosty morning window light behind, holding warm coffee cup, gentle smile",
            "На улице морозно — одевайся тепло, куртка и шарф точно пригодятся.",
        )
    } else if temp_c <= 9 {
        (
            "wearing cozy oversized dark hoodie under stylish autumn jacket, soft cool morning window light, holding warm mug, playful smile",
            "Довольно прохладно — тёплое худи и куртка будут в самый раз.",
        )
    } else if temp_c <= 18 {
        (
            "wearing stylish layered denim cyberpunk jacket over light top, pleasant morning sunlight, upbeat smile",
            "Погода комфортная — лёгкой куртки или кофты хватит.",
        )
    } else {
        (
            "wearing light casual summer streetwear top, bright sunny morning light by window, happy bright smile",
            "Тепло и светло — можно одеваться совсем налегке!",
        )
    };

    let img = crate::nightmare::generate_image(&cfg, en_outfit, true).await?;
    let alert_line = if alert_active {
        "⚠️ Сейчас активна воздушная тревога — будь осторожен!"
    } else {
        "🟢 По тревоге в Запорожье спокойно."
    };
    let cap = format!(
        "☀️ Утренний лук-чек Софии · Запорожье: {}°C ({})\n{}\n{}",
        temp_c, cond, ru_tip, alert_line
    );
    let img_for_p4 = img.clone();
    let client = state.http_ext.clone();
    let _ = crate::telegram::send_telegram_photo(&client, &token, chat_id, img, &cap).await;

    // Also push this morning's look straight to the 7" P4 screen!
    if let Ok(Ok(rgb565)) = tokio::task::spawn_blocking(move || encode_rgb565_340(&img_for_p4)).await {
        {
            let mut buf = state.p4_live_look_rgb565.write().await;
            *buf = rgb565.clone();
        }
        let _ = tokio::fs::write(live_look_disk_path(), &rgb565).await;
        state.send_device_json(&json!({ "type": "live_look" }));
    }
    state
        .push_log("info", format!("[VisualLife] Утренний лук-чек отправлен ({}°C)", temp_c))
        .await;
    Ok(())
}

/// #4 Project Concept Sketch (`/sketch <идея>` / `/эскиз <идея>`).
pub async fn generate_project_sketch(
    state: Arc<AppState>,
    idea_ru: &str,
    chat_id: i64,
) -> Result<(), String> {
    let cfg = state.config.read().await.clone();
    if cfg.nightmare_api_url.trim().is_empty() {
        return Err("Nightmare Mobile API не настроен".to_string());
    }
    let (token, _) = owner_tg_target(&cfg).ok_or_else(|| "Telegram не настроен".to_string())?;

    let en_core = translate_to_en_visual_prompt(
        &state,
        "Convert this Russian hardware/3D-printing/FPV/UI design idea into a clean concise English industrial design concept render prompt (15-25 words). Output ONLY English.",
        idea_ru,
    )
    .await;
    let prompt = format!(
        "clean industrial product design concept render, studio lighting, sharp technical details, subtle cyberpunk aesthetic, {}",
        en_core
    );

    let img = crate::nightmare::generate_image(&cfg, &prompt, false).await?;
    let client = state.http_ext.clone();
    let cap = format!("🎨 Концепт-эскиз по идее: {}", idea_ru);
    let _ = crate::telegram::send_telegram_photo(&client, &token, chat_id, img, &cap).await;

    {
        let mut d = state.diary.write().await;
        d.add(format!("🎨 Сделала концепт-эскиз для Саши: {}", idea_ru));
    }
    state
        .push_log("info", format!("[VisualLife] Концепт-эскиз готов: {}", idea_ru))
        .await;
    Ok(())
}

/// #5 Spontaneous Thought-to-Selfie (max 1/day from Shadow Thought Stream).
pub async fn maybe_send_thought_selfie(state: Arc<AppState>, thought: String, mood: String) {
    let cfg = state.config.read().await.clone();
    if cfg.nightmare_api_url.trim().is_empty() {
        return;
    }
    let Some((token, chat_id)) = owner_tg_target(&cfg) else {
        return;
    };
    let (temp_c, cond) = {
        let w = state.weather.read().await;
        (w.temp_c, w.cond.clone())
    };
    let ru_ctx = format!(
        "Настроение: {}. Погода: {}°C {}. Мысль: {}",
        mood, temp_c, cond, thought
    );
    let en_scene = translate_to_en_visual_prompt(
        &state,
        "Turn this mood and moment into a short English candid selfie scene prompt (10-18 words, describe ONLY outfit, pose, room lighting, expression). Output ONLY English.",
        &ru_ctx,
    )
    .await;

    match crate::nightmare::generate_image(&cfg, &en_scene, true).await {
        Ok(img) => {
            let client = state.http_ext.clone();
            // v53.218: Never leak raw 3rd-person internal thoughts ("он ... его ...") as photo captions
            let low_th = thought.to_lowercase();
            let looks_third_person = low_th.starts_with("он ")
                || low_th.contains(" он ")
                || low_th.contains(" его ")
                || low_th.contains(" ему ")
                || low_th.contains(" саша ");
            let cap = if looks_third_person || thought.trim().is_empty() {
                "Просто захотелось скинуть тебе фото 💫".to_string()
            } else {
                format!("💭 {}", thought.trim())
            };
            let _ = crate::telegram::send_telegram_photo(&client, &token, chat_id, img, &cap).await;
            state
                .push_log("info", "[VisualLife] Спонтанное селфи из Потока Сознания отправлено".to_string())
                .await;
        }
        Err(e) => {
            warn!("[VisualLife] Thought-to-Selfie skipped: {}", e);
        }
    }
}

/// Background daily scheduler for Morning Weather Look-Check (08:10..09:30, once per day).
pub fn spawn_visual_life_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(120)).await;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(300)).await;
            let now = chrono::Local::now();
            let hr = now.hour();
            if !(hr == 8 || hr == 9) {
                continue;
            }
            let today = now.format("%Y-%m-%d").to_string();
            let should_run = {
                let ts = state.thought_stream.read().await;
                ts.auto_selfie_enabled && ts.last_lookcheck_date != today
            };
            if !should_run {
                continue;
            }
            {
                let mut ts = state.thought_stream.write().await;
                ts.last_lookcheck_date = today;
                ts.save();
            }
            if let Err(e) = send_weather_look_check(state.clone(), None).await {
                warn!("[VisualLife] Morning look-check skipped: {}", e);
            }
        }
    });
}
