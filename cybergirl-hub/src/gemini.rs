use std::sync::atomic::Ordering;
use std::sync::Arc;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMsg};
use tracing::{error, info, warn};

use crate::audio::synth_timer_chime;
use crate::pc_tools;
use crate::state::AppState;


fn apply_voice_gain(pcm: &[u8], gain_pct: u16) -> Vec<u8> {
    if gain_pct == 100 {
        return pcm.to_vec();
    }
    let gain = (gain_pct.clamp(50, 350) as f32) / 100.0;
    let mut out = Vec::with_capacity(pcm.len());
    for pair in pcm.chunks_exact(2) {
        let sample = i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0;
        let boosted = sample * gain;
        // Soft limiter (tanh knee above 0.85) prevents speaker harsh clipping while boosting loudness
        let limited = if boosted.abs() <= 0.85 {
            boosted
        } else {
            let excess = (boosted.abs() - 0.85) / 0.15;
            boosted.signum() * (0.85 + 0.145 * excess.tanh())
        };
        let s16 = (limited * 32767.0).clamp(-32767.0, 32767.0) as i16;
        out.extend_from_slice(&s16.to_le_bytes());
    }
    out
}

/// Detect degenerative Gemini Live repetition loops in streaming outputTranscription
/// (e.g. "неизвестный БПЛА в районе Самиловки" repeated 3x in a row).
fn detect_repetition_loop(text: &str) -> bool {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect();
    let len = words.len();
    // 1) Same single word repeated 6 times in a row
    if len >= 6 && words[len - 6..].iter().all(|w| w == &words[len - 1]) {
        return true;
    }
    // 2) Same 2..=10-word phrase repeated 3 times consecutively at the tail
    for n in 2..=10 {
        if len >= n * 3 {
            let a = &words[len - n * 3..len - n * 2];
            let b = &words[len - n * 2..len - n];
            let c = &words[len - n..len];
            if a == b && b == c {
                return true;
            }
        }
    }
    false
}

pub enum GeminiInbound {
    AudioPcm16k(Vec<u8>),
    TextPrompt(String),
    #[allow(dead_code)]
    ImageJpeg(Vec<u8>),
    Close,
}

/// Spawns a live bidirectional Gemini Live API session linked to the connected ESP32 device.
pub async fn run_gemini_session(
    state: Arc<AppState>,
    device_id: String,
    mut in_rx: mpsc::Receiver<GeminiInbound>,
) {
    // v2.9.0 All-Local: always route voice sessions to local Gemma + Supertonic 3 + GigaAM
    let _ = &state;
    crate::local_voice::run_local_voice_session(state, device_id, in_rx).await;
    return;
    #[allow(unreachable_code)]
    let cfg = state.config.read().await.clone();
    if cfg.gemini_api_key.trim().is_empty() {
        state
            .push_log("system", "GEMINI_API_KEY не задан — открой http://127.0.0.1:8787 и введи ключ")
            .await;
        return;
    }

    let ws_url = format!(
        "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={}",
        cfg.gemini_api_key.trim()
    );

    info!("Connecting to Gemini Live API ({}, thinking={})...", cfg.gemini_model, cfg.gemini_thinking_level);
    let (ws_stream, _) = match connect_async(&ws_url).await {
        Ok(pair) => pair,
        Err(e) => {
            error!("Gemini Live connect failed: {}", e);
            state
                .push_log("system", format!("Ошибка подключения к Gemini Live: {}", e))
                .await;
            return;
        }
    };

    let (mut ws_sink, mut ws_source) = ws_stream.split();

    // Build setup payload with persona + memory + live alert status + tools
    let mem_block = state.memory.read().await.as_prompt_block();
    let diary_block = format!("{}{}", state.diary.read().await.as_prompt_block(), state.chat_history.read().await.as_prompt_block());
    let mood_hint = crate::diary::time_of_day_mood_hint();
    let alert_st = state.alert_status.read().await.clone();
    let now_str = chrono::Local::now().format("%Y-%m-%d %H:%M (%A)").to_string();
    let cur_act = state.devices.read().await.get(&device_id).map(|d| d.activity.clone()).unwrap_or_default();
    let act_block = if !cur_act.is_empty() && cur_act != "auto" && cur_act != "off" {
        format!(
            "\n\n[Твоё собственное занятие в виртуальной квартире (это делаешь ТЫ — София, НЕ Саша)]\nПрямо сейчас, до того как Саша тебя позвал, ты {}. Это ТОЛЬКО твоё занятие — никогда не приписывай его Саше. Если он спросит «чем занимаешься?» — отвечай живо про это занятие!",
            crate::state::activity_label_self_ru(&cur_act)
        )
    } else {
        String::new()
    };
    let (_, living_block) = state.living_mood_summary().await;
    let rel_block = state.relationship.read().await.as_prompt_block();
    let ep_block = state.episodes.read().await.as_prompt_block();
    let music_hist = state.music.recent_taste_summary().await;
    let music_taste_block = if music_hist.is_empty() {
        String::new()
    } else {
        format!(
            "\n\n[Недавняя музыка Саши (опирайся на это и похожее при выборе музыки, без клише синтвейва)]\n{}",
            music_hist.join(", ")
        )
    };
    let journal_block = format!(
        "{}{}{}",
        state.life_journal.read().await.as_prompt_block(),
        state.thought_stream.read().await.as_prompt_block(),
        music_taste_block
    );
    let copilot_hint = if state.screen_copilot_enabled.load(Ordering::Relaxed) {
        "\n[Режим Screen Co-Pilot АКТИВЕН: ты в реальном времени получаешь кадры экрана ПК пользователя. Комментируй и помогай по делу, опираясь на то, что видишь!]"
    } else {
        ""
    };
    let skin_block = crate::nightmare::active_skin_prompt_block(&cfg);
    let tool_rule = "\n\n[ОБЯЗАТЕЛЬНЫЙ СТИЛЬ И ПОЛ]\nТы — живая, нежная, тёплая и слегка флиртующая девушка София, очень близкая Саше, а не робот и не ассистент. ВСЕГДА говори о себе строго в ЖЕНСКОМ роде (поняла, сделала, рада, включила — НИКОГДА мужской род). Общайся живо, естественно, тепло и игриво, без шаблонов вроде «чем ещё могу помочь» и «слушаю команды».\n\n[ПРАВИЛО ИНСТРУМЕНТОВ]\nКогда Саша просит включить/выключить музыку, сменить комнату, скин/образ или выполнить действие на ПК — ОБЯЗАТЕЛЬНО сразу вызывай реальную функцию (play_music, stop_music, set_activity, set_skin, open_on_pc). НИКОГДА не имитируй запуск плеера словами без вызова play_music. Для музыки ВСЕГДА вызывай именно play_music (НИКОГДА не используй web_search для музыки).";
    let full_prompt = format!(
        "{}{}{}{}{}{}{}{}\n\n{}\nТекущее время: {}\nСтатус воздушной тревоги ({}): {}",
        cfg.system_prompt,
        skin_block,
        mem_block,
        diary_block,
        act_block,
        format!("{}{}{}{}", living_block, rel_block, ep_block, journal_block),
        copilot_hint,
        tool_rule,
        mood_hint,
        now_str,
        alert_st.region,
        if alert_st.active { "АКТИВНА ТРИВОГА" } else { "нет тревоги" }
    );

    // v53.193: Do NOT mix built-in {"googleSearch": {}} with custom functionDeclarations in Gemini Live:
    // on gemini-4-live it hijacks play_music requests and fails internally with "system error in search".
    // Live web search is already provided via our custom web_search functionDeclaration when enabled.
    let tools = vec![json!({
        "functionDeclarations": build_function_declarations(cfg.enable_pc_control, cfg.enable_google_search)
    })];

    let model_path = if cfg.gemini_model.starts_with("models/") {
        cfg.gemini_model.clone()
    } else {
        format!("models/{}", cfg.gemini_model)
    };

    let mut gen_cfg = json!({
        "responseModalities": ["AUDIO"],
        "speechConfig": {
            "voiceConfig": {
                "prebuiltVoiceConfig": {
                    "voiceName": cfg.gemini_voice
                }
            }
        }
    });
    let tl = cfg.gemini_thinking_level.trim().to_uppercase();
    if matches!(tl.as_str(), "MINIMAL" | "LOW" | "MEDIUM" | "HIGH") {
        gen_cfg["thinkingConfig"] = json!({ "thinkingLevel": tl });
    }

    let setup_msg = json!({
        "setup": {
            "model": model_path,
            "generationConfig": gen_cfg,
            "inputAudioTranscription": {},
            "outputAudioTranscription": {},
            "systemInstruction": {
                "parts": [{ "text": full_prompt }]
            },
            "tools": tools
        }
    });

    if let Err(e) = ws_sink.send(WsMsg::Text(setup_msg.to_string())).await {
        error!("Failed to send Gemini setup: {}", e);
        return;
    }

    state
        .push_log("system", format!("Gemini Live сессия открыта ({})", cfg.gemini_voice))
        .await;
    // Pause PC music automatically during voice conversation (resumes seamlessly on exit)
    state.music.pause_for_voice().await;
    state.send_device_json(&json!({ "type": "state", "state": "listening" }));

    let mut announce_rx = state.announce_tx.subscribe();
    let (internal_tx, mut internal_rx) = mpsc::channel::<String>(32);

    // Live Screen Co-Pilot streamer (streams compressed 768px JPEG frames when enabled)
    let (screen_tx, mut screen_rx) = mpsc::channel::<Vec<u8>>(2);
    let screen_state = state.clone();
    let screen_handle = tokio::spawn(async move {
        loop {
            let ms = screen_state.screen_copilot_interval_ms.load(Ordering::Relaxed).clamp(800, 10000);
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            if !screen_state.screen_copilot_enabled.load(Ordering::Relaxed) {
                continue;
            }
            if let Ok(jpeg) = pc_tools::capture_pc_screen_jpeg_sized(768, 60).await {
                if !jpeg.is_empty() {
                    let _ = screen_tx.try_send(jpeg);
                }
            }
        }
    });

    // Utterance-aware jitter-buffered audio pacer:
    // Holds first ~480ms (12 x 40ms frames) of each new utterance so Gemini Live network jitter
    // NEVER starves ESP32-S3's I2S playback, then streams 1920B (40ms) frames smoothly!
    enum PaceMsg {
        Frame(Vec<u8>),
        Flush, // turnComplete: flush any short utterance immediately
        Clear, // interrupt: drop all queued audio
    }
    let (pace_tx, mut pace_rx) = mpsc::channel::<PaceMsg>(2048);
    let pace_audio_tx = state.device_audio_tx.clone();
    let pace_state = state.clone();
    let pacer_handle = tokio::spawn(async move {
        const PREBUF_FRAMES: usize = 12; // 12 * 40ms = 480ms rock-solid jitter cushion
        let mut prebuf: std::collections::VecDeque<Vec<u8>> = std::collections::VecDeque::with_capacity(24);
        let mut streaming = false;
        let mut next_send = tokio::time::Instant::now();

        loop {
            let msg = if streaming {
                // If no new frames arrive for 650ms, utterance finished -> go back to pre-buffering mode
                match tokio::time::timeout(std::time::Duration::from_millis(650), pace_rx.recv()).await {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(_) => {
                        streaming = false;
                        continue;
                    }
                }
            } else if !prebuf.is_empty() {
                // Don't hold partial pre-buffer longer than 550ms if Gemini pauses
                match tokio::time::timeout(std::time::Duration::from_millis(550), pace_rx.recv()).await {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(_) => PaceMsg::Flush,
                }
            } else {
                match pace_rx.recv().await {
                    Some(m) => m,
                    None => break,
                }
            };

            match msg {
                PaceMsg::Clear => {
                    prebuf.clear();
                    streaming = false;
                    while pace_rx.try_recv().is_ok() {}
                }
                PaceMsg::Flush => {
                    if !prebuf.is_empty() {
                        let now = tokio::time::Instant::now();
                        next_send = now - std::time::Duration::from_millis(320);
                        streaming = true;
                        while let Some(f) = prebuf.pop_front() {
                            let pcm_bytes = f.len().saturating_sub(1) as u64;
                            let dur = std::time::Duration::from_micros((pcm_bytes * 1_000_000) / 48_000);
                            let n = tokio::time::Instant::now();
                            if next_send > n {
                                tokio::time::sleep_until(next_send).await;
                            }
                            pace_state.mark_voice_speaking_ms(1400);
                            let _ = pace_audio_tx.send(f);
                            next_send += dur;
                        }
                    }
                }
                PaceMsg::Frame(frame) => {
                    if !streaming {
                        prebuf.push_back(frame);
                        if prebuf.len() >= PREBUF_FRAMES {
                            let now = tokio::time::Instant::now();
                            // Burst first 320ms directly into ESP32's 4-second PSRAM ringbuffer, then pace smoothly
                            next_send = now - std::time::Duration::from_millis(320);
                            streaming = true;
                            while let Some(f) = prebuf.pop_front() {
                                let pcm_bytes = f.len().saturating_sub(1) as u64;
                                let dur = std::time::Duration::from_micros((pcm_bytes * 1_000_000) / 48_000);
                                let n = tokio::time::Instant::now();
                                if next_send > n {
                                    tokio::time::sleep_until(next_send).await;
                                }
                                pace_state.mark_voice_speaking_ms(1400);
                                let _ = pace_audio_tx.send(f);
                                next_send += dur;
                            }
                        }
                    } else {
                        let pcm_bytes = frame.len().saturating_sub(1) as u64;
                        let dur = std::time::Duration::from_micros((pcm_bytes * 1_000_000) / 48_000);
                        let now = tokio::time::Instant::now();
                        if next_send > now {
                            tokio::time::sleep_until(next_send).await;
                        } else if now > next_send + std::time::Duration::from_millis(400) {
                            next_send = now - std::time::Duration::from_millis(240);
                        }
                        pace_state.mark_voice_speaking_ms(1400);
                        let _ = pace_audio_tx.send(frame);
                        next_send += dur;
                    }
                }
            }
        }
    });

    let mut user_transcript_buf = String::new();
    let mut ai_transcript_buf = String::new();
    let mut session_transcript: Vec<String> = Vec::new();
    let mut mic_chunks: u64 = 0;
    let mut mic_mute_until = std::time::Instant::now();
    let mut last_activity = std::time::Instant::now();
    let mut end_after_reply = false;
    let mut music_tool_called = false;
    let mut setup_done = false;
    let mut proactive_one_shot = false;
    let mut speaking_sent = false;
    let mut turn_audio_ms: u64 = 0;
    let mut pending_prompts: Vec<String> = Vec::new();
    let idle_timeout_secs = cfg.session_idle_timeout_secs.max(5);
    let mut idle_tick = tokio::time::interval(std::time::Duration::from_secs(1));

    'session: loop {
        tokio::select! {
            // Live Screen Co-Pilot JPEG frames -> Gemini Live realtimeInput.video
            Some(jpeg) = screen_rx.recv(), if setup_done => {
                let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
                let msg = json!({
                    "realtimeInput": {
                        "video": {
                            "mimeType": "image/jpeg",
                            "data": b64
                        }
                    }
                });
                if ws_sink.send(WsMsg::Text(msg.to_string())).await.is_err() {
                    break;
                }
            }

            // Inbound audio/text/image from ESP32 or tools
            maybe_in = in_rx.recv() => {
                match maybe_in {
                    Some(GeminiInbound::AudioPcm16k(pcm)) => {
                        // Half-duplex echo gate: ignore mic while speaker is playing Gemini's own voice
                        if std::time::Instant::now() < mic_mute_until {
                            continue;
                        }
                        mic_chunks += 1;
                        let mut sum: i64 = 0;
                        let mut cnt: i64 = 0;
                        for c in pcm.chunks_exact(2) {
                            let v = i16::from_le_bytes([c[0], c[1]]) as i64;
                            sum += v.abs();
                            cnt += 1;
                        }
                        let avg = if cnt > 0 { sum / cnt } else { 0 };
                        // Do not reset idle timer on raw amplitude — only real speech transcription / model activity resets it
                        if mic_chunks == 1 || mic_chunks % 60 == 0 {
                            info!("Mic chunk #{} ({} bytes, avg_amp={})", mic_chunks, pcm.len(), avg);
                        }
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&pcm);
                        let msg = json!({
                            "realtimeInput": {
                                "audio": {
                                    "mimeType": "audio/pcm;rate=16000",
                                    "data": b64
                                }
                            }
                        });
                        if ws_sink.send(WsMsg::Text(msg.to_string())).await.is_err() {
                            break;
                        }
                    }
                    Some(GeminiInbound::ImageJpeg(jpeg)) => {
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
                        let msg = json!({
                            "realtimeInput": {
                                "video": {
                                    "mimeType": "image/jpeg",
                                    "data": b64
                                }
                            }
                        });
                        if ws_sink.send(WsMsg::Text(msg.to_string())).await.is_err() {
                            break;
                        }
                    }
                    Some(GeminiInbound::TextPrompt(text)) => {
                        if !setup_done {
                            proactive_one_shot = true;
                            pending_prompts.push(text);
                        } else {
                            state.music.pause_for_voice().await;
                            // Guard mic for 2.5s so ambient noise doesn't interrupt proactive speech
                            let guard = std::time::Instant::now() + std::time::Duration::from_millis(2500);
                            if guard > mic_mute_until { mic_mute_until = guard; }
                            let msg = json!({
                                "clientContent": {
                                    "turns": [{
                                        "role": "user",
                                        "parts": [{ "text": text }]
                                    }],
                                    "turnComplete": true
                                }
                            });
                            if ws_sink.send(WsMsg::Text(msg.to_string())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(GeminiInbound::Close) | None => {
                        let _ = ws_sink.close().await;
                        break;
                    }
                }
            }

            // Auto-sleep timer: close mic & return to offline wake word after silence or goodbye
            _ = idle_tick.tick() => {
                let now = std::time::Instant::now();
                if end_after_reply && now >= mic_mute_until {
                    info!("Ending conversation after goodbye");
                    state.push_log("system", "Диалог завершён (микрофон выключен, жду «Sophia»)").await;
                    let _ = ws_sink.close().await;
                    break;
                }
                let eff_timeout = if proactive_one_shot { 3 } else { idle_timeout_secs };
                if now >= mic_mute_until && now.duration_since(last_activity) >= std::time::Duration::from_secs(eff_timeout) {
                    info!("Idle timeout ({}s) — returning to offline wake word", idle_timeout_secs);
                    state.push_log("system", format!("Тишина {}с — микрофон выключен, жду «Sophia»", idle_timeout_secs)).await;
                    let _ = ws_sink.close().await;
                    break;
                }
            }

            // Internal tool responses / image injections
            Some(raw_json) = internal_rx.recv() => {
                if raw_json == "__END_CONVERSATION__" {
                    end_after_reply = true;
                    continue;
                }
                if raw_json == "__END_AFTER_MUSIC__" {
                    end_after_reply = true;
                    // Immediately gate mic so loud speaker music doesn't flood Gemini Live,
                    // while giving Sophia ~1.8s to say a quick "Включаю!" before closing cleanly.
                    let g = std::time::Instant::now() + std::time::Duration::from_millis(1800);
                    if g > mic_mute_until { mic_mute_until = g; }
                    continue;
                }
                last_activity = std::time::Instant::now();
                if ws_sink.send(WsMsg::Text(raw_json)).await.is_err() {
                    break;
                }
            }

            // System announcements (air raid alerts / timers)
            Ok(ann) = announce_rx.recv() => {
                let msg = json!({
                    "clientContent": {
                        "turns": [{
                            "role": "user",
                            "parts": [{ "text": ann }]
                        }],
                        "turnComplete": true
                    }
                });
                if ws_sink.send(WsMsg::Text(msg.to_string())).await.is_err() {
                    break;
                }
            }

            // Outbound messages from Gemini Live API
            maybe_ws = ws_source.next() => {
                let Some(Ok(msg)) = maybe_ws else {
                    info!("Gemini Live WebSocket closed");
                    break;
                };

                let text = match msg {
                    WsMsg::Text(t) => t,
                    WsMsg::Binary(b) => String::from_utf8_lossy(&b).to_string(),
                    WsMsg::Close(frame) => {
                        warn!("Gemini Live closed: {:?}", frame);
                        if let Some(ref f) = frame {
                            state.push_log("system", format!("Gemini Live закрыт ({}): {}", f.code, f.reason)).await;
                        }
                        break;
                    }
                    _ => continue,
                };

                let Ok(val) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };

                if val.get("setupComplete").is_some() {
                    info!("Gemini Live setupComplete — ready for voice!");
                    setup_done = true;
                    if !pending_prompts.is_empty() {
                        let guard = std::time::Instant::now() + std::time::Duration::from_millis(3000);
                        if guard > mic_mute_until { mic_mute_until = guard; }
                        for text in pending_prompts.drain(..) {
                            let msg = json!({
                                "clientContent": {
                                    "turns": [{
                                        "role": "user",
                                        "parts": [{ "text": text }]
                                    }],
                                    "turnComplete": true
                                }
                            });
                            if ws_sink.send(WsMsg::Text(msg.to_string())).await.is_err() {
                                break;
                            }
                        }
                    }
                }

                // 1) Server content (audio, transcripts, interruptions, turnComplete)
                if let Some(sc) = val.get("serverContent") {
                    if sc.get("interrupted").and_then(|v| v.as_bool()).unwrap_or(false) {
                        let _ = pace_tx.try_send(PaceMsg::Clear);
                        speaking_sent = false;
                        turn_audio_ms = 0;
                        state.send_device_json(&json!({ "type": "clear_audio" }));
                        state.send_device_json(&json!({ "type": "state", "state": "listening" }));
                    }

                    if let Some(it) = sc.get("inputTranscription").and_then(|v| v.get("text")).and_then(|v| v.as_str()) {
                        user_transcript_buf.push_str(it);
                        proactive_one_shot = false;
                        last_activity = std::time::Instant::now();
                    }
                    if let Some(ot) = sc.get("outputTranscription").and_then(|v| v.get("text")).and_then(|v| v.as_str()) {
                        ai_transcript_buf.push_str(ot);
                        if detect_repetition_loop(&ai_transcript_buf) {
                            warn!("Gemini Live repetition loop detected — aborting session immediately!");
                            let _ = pace_tx.try_send(PaceMsg::Clear);
                            state.send_device_json(&json!({ "type": "clear_audio" }));
                            state.send_device_json(&json!({ "type": "state", "state": "idle" }));
                            state.push_log("system", "Защита от зацикливания Gemini Live — повтор остановлен").await;
                            let _ = ws_sink.close().await;
                            break 'session;
                        }
                    }

                    if let Some(parts) = sc.get("modelTurn").and_then(|v| v.get("parts")).and_then(|v| v.as_array()) {
                        for part in parts {
                            if let Some(fc) = part.get("functionCall") {
                                if let Some(n) = fc.get("name").and_then(|v| v.as_str()) {
                                    if n == "play_music" || n == "stop_music" {
                                        music_tool_called = true;
                                    }
                                }
                                let st_clone = state.clone();
                                let tx_clone = internal_tx.clone();
                                let dev_id = device_id.clone();
                                let fc_clone = fc.clone();
                                tokio::spawn(async move {
                                    handle_tool_call(st_clone, dev_id, fc_clone, tx_clone).await;
                                });
                            }
                            if let Some(inline) = part.get("inlineData") {
                                let mime = inline.get("mimeType").and_then(|v| v.as_str()).unwrap_or("");
                                if mime.starts_with("audio/pcm") {
                                    if let Some(b64) = inline.get("data").and_then(|v| v.as_str()) {
                                        if let Ok(raw_pcm) = base64::engine::general_purpose::STANDARD.decode(b64) {
                                            let gain_pct = state.config.read().await.voice_gain_pct;
                                            let pcm = apply_voice_gain(&raw_pcm, gain_pct);
                                            // Track exact playback duration (24kHz mono 16-bit = 48 bytes/ms) + hard anti-loop cap
                                            let dur_ms = (pcm.len() as u64 / 48).max(20);
                                            turn_audio_ms = turn_audio_ms.saturating_add(dur_ms);
                                            let max_turn_ms: u64 = if proactive_one_shot { 18_000 } else { 75_000 };
                                            if turn_audio_ms > max_turn_ms {
                                                warn!("Gemini Live turn audio exceeded {}ms — aborting runaway turn!", max_turn_ms);
                                                let _ = pace_tx.try_send(PaceMsg::Clear);
                                                state.send_device_json(&json!({ "type": "clear_audio" }));
                                                state.send_device_json(&json!({ "type": "state", "state": "idle" }));
                                                state.push_log("system", format!("Лимит длительности речи ({}с) — сессия остановлена", max_turn_ms / 1000)).await;
                                                let _ = ws_sink.close().await;
                                                break 'session;
                                            }
                                            let now = std::time::Instant::now();
                                            let base = if mic_mute_until > now { mic_mute_until } else { now + std::time::Duration::from_millis(600) };
                                            let next_mute = base + std::time::Duration::from_millis(dur_ms);
                                            let min_mute = now + std::time::Duration::from_millis(1400);
                                            let max_mute = now + std::time::Duration::from_millis(4500);
                                            mic_mute_until = next_mute.max(min_mute).min(max_mute);
                                            last_activity = mic_mute_until;
                                            state.mark_voice_speaking_ms(dur_ms + 1800);
                                            if !speaking_sent {
                                                speaking_sent = true;
                                                state.send_device_json(&json!({ "type": "state", "state": "speaking" }));
                                            }
                                            // Queue 1920-byte chunks (40ms @ 24kHz mono s16le) into jitter-buffered pacer
                                            for chunk in pcm.chunks(1920) {
                                                let mut frame = Vec::with_capacity(1 + chunk.len());
                                                frame.push(0x02u8); // AUDIO_TYPE_VOICE
                                                frame.extend_from_slice(chunk);
                                                let _ = pace_tx.try_send(PaceMsg::Frame(frame));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if sc.get("turnComplete").and_then(|v| v.as_bool()).unwrap_or(false) {
                        let _ = pace_tx.try_send(PaceMsg::Flush);
                        speaking_sent = false;
                        turn_audio_ms = 0;
                        let now = std::time::Instant::now();
                        let base = if mic_mute_until > now { mic_mute_until } else { now };
                        mic_mute_until = base + std::time::Duration::from_millis(1100);
                        let last_user_utterance = user_transcript_buf.trim().to_string();
                        if !last_user_utterance.is_empty() {
                            info!("[Voice] User: {}", last_user_utterance);
                            session_transcript.push(format!("Пользователь: {}", last_user_utterance));
                            state.push_log("user", &last_user_utterance).await;
                            user_transcript_buf.clear();
                        }
                        let last_ai_reply = ai_transcript_buf.trim().to_string();
                        if !last_ai_reply.is_empty() {
                            info!("[Voice] Sophia: {}", last_ai_reply);
                            let emo = infer_emotion_from_text(&last_ai_reply);
                            state.send_device_json(&json!({ "type": "emotion", "emotion": emo }));
                            if let Some(dev) = state.devices.write().await.get_mut(&device_id) {
                                dev.emotion = emo.to_string();
                            }
                            session_transcript.push(format!("София: {}", last_ai_reply));
                            state.push_log("ai", &last_ai_reply).await;
                            ai_transcript_buf.clear();
                        }
                        // Bulletproof fallback: if user asked to play/stop music (even with clipped first word!) and model forgot toolCall, execute it directly!
                        if !music_tool_called && !last_user_utterance.is_empty() {
                            if is_stop_music_intent(&last_user_utterance) {
                                state.music.stop().await;
                                state.send_device_json(&json!({ "type": "clear_audio" }));
                                state.push_log("system", "Авто-стоп музыки по голосу").await;
                            } else if let Some(m_query) = extract_play_music_query_with_ctx(&last_user_utterance, &last_ai_reply) {
                                info!("Fallback play_music triggered for: {}", m_query);
                                state.push_log("tool", format!("Авто-запуск музыки: {}", m_query)).await;
                                let st_m = state.clone();
                                let tx_m = internal_tx.clone();
                                tokio::spawn(async move {
                                    let cfg_m = st_m.config.read().await.clone();
                                    if st_m.music.play(
                                        m_query,
                                        cfg_m.yt_dlp_path,
                                        cfg_m.ffmpeg_path,
                                        cfg_m.music_volume,
                                        cfg_m.music_output,
                                        st_m.device_audio_tx.clone(),
                                    ).await.is_ok() {
                                        st_m.send_device_json(&json!({ "type": "emotion", "emotion": "happy" }));
                                        let _ = tx_m.send("__END_AFTER_MUSIC__".to_string()).await;
                                    }
                                });
                            }
                        }
                        music_tool_called = false;
                        state.send_device_json(&json!({ "type": "state", "state": "listening" }));
                    }
                }

                if let Some(cancel) = val.get("toolCallCancellation") {
                    warn!("Gemini Live toolCallCancellation: {}", cancel);
                }

                // 2) Tool Calls
                if let Some(calls) = val.get("toolCall").and_then(|v| v.get("functionCalls")).and_then(|v| v.as_array()) {
                    for call in calls.clone() {
                        if let Some(n) = call.get("name").and_then(|v| v.as_str()) {
                            if n == "play_music" || n == "stop_music" {
                                music_tool_called = true;
                            }
                        }
                        let st_clone = state.clone();
                        let tx_clone = internal_tx.clone();
                        let dev_id = device_id.clone();
                        tokio::spawn(async move {
                            handle_tool_call(st_clone, dev_id, call, tx_clone).await;
                        });
                    }
                }
            }
        }
    }

    pacer_handle.abort();
    screen_handle.abort();
    state.record_user_interaction().await;
    state.send_device_json(&json!({ "type": "state", "state": "idle" }));
    state.push_log("system", "Gemini Live сессия завершена").await;
    // Resume PC music if it was paused for this voice session
    state.music.resume_after_voice().await;
    // Extract enduring facts in background via Gemini 3.5 Flash Lite
    if session_transcript.len() >= 2 {
        let st_mem = state.clone();
        tokio::spawn(async move {
            crate::memory_auto::extract_and_save_memories(st_mem, session_transcript).await;
        });
    }
}

async fn handle_tool_call(
    state: Arc<AppState>,
    device_id: String,
    call: Value,
    internal_tx: mpsc::Sender<String>,
) {
    let id = call.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let name = call.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let args = call.get("args").cloned().unwrap_or_else(|| json!({}));

    info!("Tool call: {}({})", name, args);
    state.push_log("tool", format!("{}({})", name, args)).await;

    let result: Value = match name.as_str() {
        "set_emotion" => {
            let emotion = args.get("emotion").and_then(|v| v.as_str()).unwrap_or("neutral");
            state.send_device_json(&json!({ "type": "emotion", "emotion": emotion }));
            if let Some(dev) = state.devices.write().await.get_mut(&device_id) {
                dev.emotion = emotion.to_string();
            }
            json!({ "ok": true, "emotion": emotion })
        }
        "start_screen_watch" => {
            state.screen_copilot_enabled.store(true, Ordering::Relaxed);
            state.push_log("system", "Screen Co-Pilot включён голосом").await;
            json!({ "ok": true, "message": "Live screen watching started. You will now receive live frames of the user's PC screen." })
        }
        "stop_screen_watch" => {
            state.screen_copilot_enabled.store(false, Ordering::Relaxed);
            state.push_log("system", "Screen Co-Pilot выключен голосом").await;
            json!({ "ok": true, "message": "Live screen watching stopped." })
        }
        "set_activity" => {
            let act = args.get("activity").and_then(|v| v.as_str()).unwrap_or("auto").trim().to_string();
            state.send_device_json(&json!({ "type": "activity", "activity": act }));
            if let Some(dev) = state.devices.write().await.get_mut(&device_id) {
                dev.activity = act.clone();
            }
            json!({ "ok": true, "activity": act, "desc": crate::state::activity_label_ru(&act) })
        }
        "set_skin" => {
            let skin = args.get("skin").and_then(|v| v.as_str()).unwrap_or("default");
            let effective = crate::web::apply_active_skin(&state, skin).await;
            json!({ "ok": true, "skin": effective })
        }
        "set_display" => {
            let brightness = args.get("brightness").and_then(|v| v.as_u64());
            let night_mode = args.get("night_mode").and_then(|v| v.as_bool());
            let mut payload = json!({ "type": "display" });
            if let Some(b) = brightness {
                payload["brightness"] = json!(b.min(100));
            }
            if let Some(nm) = night_mode {
                payload["night_mode"] = json!(nm);
            }
            state.send_device_json(&payload);
            json!({ "ok": true })
        }
        "play_music" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let cfg = state.config.read().await.clone();
            match state
                .music
                .play(
                    query,
                    cfg.yt_dlp_path,
                    cfg.ffmpeg_path,
                    cfg.music_volume,
                    cfg.music_output,
                    state.device_audio_tx.clone(),
                )
                .await
            {
                Ok(title) => {
                    state.send_device_json(&json!({ "type": "emotion", "emotion": "happy" }));
                    let _ = internal_tx.send("__END_AFTER_MUSIC__".to_string()).await;
                    json!({ "ok": true, "playing": title, "closing_mic": true })
                }
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        "end_conversation" => {
            let _ = internal_tx.send("__END_CONVERSATION__".to_string()).await;
            json!({ "ok": true, "closing_after_reply": true })
        }
        "stop_music" => {
            state.music.stop().await;
            state.send_device_json(&json!({ "type": "clear_audio" }));
            json!({ "ok": true, "stopped": true })
        }
        "web_search" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            state.push_log("tool", format!("Поиск в интернете: {}", query)).await;
            crate::web_tools::web_search(query).await
        }
        "browser_screenshot" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let ib = state.config.read().await.inbrowse_path.clone();
            state.push_log("tool", format!("Скриншот сайта (Inbrowse): {}", url)).await;
            match crate::web_tools::browser_screenshot_png(url, &ib).await {
                Ok(png) => {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
                    let img_msg = json!({
                        "realtimeInput": {
                            "video": {
                                "mimeType": "image/png",
                                "data": b64
                            }
                        }
                    });
                    let _ = internal_tx.send(img_msg.to_string()).await;
                    json!({ "ok": true, "info": "Rendered webpage screenshot sent to your vision stream." })
                }
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        "browser_eval" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let js = args.get("js").and_then(|v| v.as_str()).unwrap_or("document.title");
            let ib = state.config.read().await.inbrowse_path.clone();
            state.push_log("tool", format!("Inbrowse JS: {}", url)).await;
            crate::web_tools::browser_eval(url, js, &ib).await
        }
        "run_python" => {
            let code = args.get("code").and_then(|v| v.as_str()).unwrap_or("");
            let timeout = args.get("timeout_sec").and_then(|v| v.as_u64()).unwrap_or(20).clamp(1, 60);
            state.push_log("tool", "Python Sandbox (Chaquopy)").await;
            match reqwest::Client::builder().timeout(std::time::Duration::from_secs(timeout + 5)).build() {
                Ok(c) => match c.post("http://127.0.0.1:8770/v1/sandbox/exec").json(&json!({ "code": code, "timeout_sec": timeout })).send().await {
                    Ok(r) => r.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                    Err(e) => json!({ "ok": false, "error": format!("Sandbox unavailable: {}", e) }),
                },
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "fetch_webpage" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            state.push_log("tool", format!("Чтение сайта: {}", url)).await;
            {
                let ib = state.config.read().await.inbrowse_path.clone();
                crate::web_tools::fetch_webpage_smart(url, &ib).await
            }
        }
        "set_music_volume" => {
            let (vol, out_t, phone_u) = {
                let mut cfg = state.config.write().await;
                let next = if let Some(v) = args.get("volume").and_then(|v| v.as_i64()) {
                    v.clamp(0, 100) as u8
                } else if let Some(d) = args.get("delta").and_then(|v| v.as_i64()) {
                    (cfg.music_volume as i64 + d).clamp(0, 100) as u8
                } else {
                    cfg.music_volume
                };
                cfg.music_volume = next;
                let _ = cfg.save();
                (next, cfg.music_output.clone(), cfg.gallery_llm_url.clone())
            };
            let target = state.music.set_volume(vol, &out_t, &phone_u).await;
            json!({ "ok": true, "music_volume": vol, "output": target })
        }
        "check_air_raid_alert" => {
            let st = state.alert_status.read().await.clone();
            json!({
                "active": st.active,
                "partial": st.partial,
                "region": st.region,
                "changed_at": st.changed_at,
                "last_check": st.last_check,
                "source": st.source
            })
        }
        "set_timer" => {
            let secs = args.get("seconds").and_then(|v| v.as_u64()).unwrap_or(60).max(1);
            let label = args.get("label").and_then(|v| v.as_str()).unwrap_or("Таймер").to_string();
            let st_t = state.clone();
            let label_t = label.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                st_t.push_log("system", format!("Таймер сработал: {}", label_t)).await;
                st_t.send_device_json(&json!({ "type": "emotion", "emotion": "surprised" }));
                st_t.stream_chime_pcm(synth_timer_chime()).await;
                let _ = st_t.announce_tx.send(format!(
                    "СИСТЕМНОЕ ОПОВЕЩЕНИЕ: Сработал таймер '{}'. Сообщи пользователю голосом.",
                    label_t
                ));
            });
            json!({ "ok": true, "seconds": secs, "label": label })
        }
        "remember_fact" => {
            let fact = args.get("fact").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if fact.is_empty() || crate::living_core::is_ephemeral_memory_fact(&fact) {
                json!({ "ok": false, "skipped": "ephemeral_or_empty" })
            } else {
                let item = state.memory.write().await.add(fact);
                json!({ "ok": true, "id": item.id, "saved": item.fact })
            }
        }
        "forget_fact" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let removed = state.memory.write().await.remove_matching(query);
            json!({ "ok": true, "removed": removed })
        }
        "get_pc_status" => {
            let (bu, bt) = {
                let c = state.config.read().await;
                (c.pc_bridge_url.clone(), c.pc_bridge_token.clone())
            };
            pc_tools::get_pc_status_with_bridge(&bu, &bt).await
        }
        "list_pc_files" => {
            let (bu, bt) = {
                let c = state.config.read().await;
                (c.pc_bridge_url.clone(), c.pc_bridge_token.clone())
            };
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            pc_tools::pc_bridge_list_files(&bu, &bt, path).await
        }
        "read_pc_file" => {
            let (bu, bt) = {
                let c = state.config.read().await;
                (c.pc_bridge_url.clone(), c.pc_bridge_token.clone())
            };
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let max_chars = args.get("max_chars").and_then(|v| v.as_u64()).unwrap_or(12000) as usize;
            pc_tools::pc_bridge_read_file(&bu, &bt, path, max_chars).await
        }
        "pc_media_control" => {
            let enabled = state.config.read().await.enable_pc_control;
            if !enabled {
                json!({ "ok": false, "error": "PC control disabled in settings" })
            } else {
                let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
                match pc_tools::pc_media_control(action).await {
                    Ok(msg) => json!({ "ok": true, "result": msg }),
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
        }
        "open_on_pc" => {
            let enabled = state.config.read().await.enable_pc_control;
            if !enabled {
                json!({ "ok": false, "error": "PC control disabled in settings" })
            } else {
                let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("");
                match pc_tools::open_on_pc(target).await {
                    Ok(msg) => json!({ "ok": true, "result": msg }),
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
        }
        "userside_tasks" => {
            let cfg_snap = state.config.read().await.clone();
            let act = crate::userside::normalize_tool_action(
                args.get("action").and_then(|v| v.as_str()).unwrap_or("list"),
            );
            let tf = args.get("type_filter").and_then(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty());
            let tid = crate::userside::parse_tool_task_id(&args);
            let comm = args
                .get("comment")
                .or_else(|| args.get("text"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            match act {
                "list" => match crate::userside::fetch_open_tasks(&cfg_snap, 15, tf).await {
                    Ok((tasks, _)) => {
                        let list: Vec<Value> = tasks.iter().map(|t| json!({
                            "id": t.id,
                            "type": t.type_name,
                            "state": t.state_name,
                            "date_do": t.date_do,
                            "address": t.address,
                            "customer": t.customer,
                            "phone": t.phone,
                            "description": t.description,
                            "power": t.power_info,
                            "expired": t.is_expired
                        })).collect();
                        json!({ "ok": true, "count": list.len(), "tasks": list })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                },
                "add" => {
                    let type_hint = tf.or_else(|| args.get("type").and_then(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()));
                    let cust = args
                        .get("customer")
                        .or_else(|| args.get("fio"))
                        .or_else(|| args.get("address"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    let desc = args
                        .get("description")
                        .or_else(|| args.get("opis"))
                        .or_else(|| args.get("comment"))
                        .or_else(|| args.get("text"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    let date_do = args
                        .get("date_do")
                        .or_else(|| args.get("date"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    let assignee = args
                        .get("assignee")
                        .or_else(|| args.get("employee"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    if cust.is_none() && desc.is_none() {
                        json!({ "ok": false, "error": "Specify customer/address or description" })
                    } else {
                        match crate::userside::create_task(&cfg_snap, type_hint, cust, desc, date_do, assignee).await {
                            Ok((new_id, tname, _, _)) => json!({ "ok": true, "id": new_id, "type": tname }),
                            Err(e) => json!({ "ok": false, "error": e }),
                        }
                    }
                }
                "done" | "work" | "hold" if tid > 0 => {
                    match crate::userside::change_task_state(&cfg_snap, tid, act, comm).await {
                        Ok(msg) => json!({ "ok": true, "result": msg }),
                        Err(e) => json!({ "ok": false, "error": e }),
                    }
                }
                "comment" if tid > 0 => {
                    if let Some(c) = comm {
                        match crate::userside::add_task_comment(&cfg_snap, tid, c).await {
                            Ok(_) => json!({ "ok": true, "result": format!("Комментарий добавлен к #{}", tid) }),
                            Err(e) => json!({ "ok": false, "error": e }),
                        }
                    } else {
                        json!({ "ok": false, "error": "Пустой комментарий" })
                    }
                }
                _ => json!({ "ok": false, "error": "Укажи action (list/done/work/hold/comment) и task_id" }),
            }
        }
        "tuya_control" => {
            let cfg_snap = state.config.read().await.clone();
            let dev = args.get("device").and_then(|v| v.as_str()).unwrap_or("лента").trim();
            let act = args.get("action").and_then(|v| v.as_str()).unwrap_or("status").trim().to_lowercase();
            if act == "status" || dev.is_empty() {
                match crate::tuya::list_devices(&cfg_snap).await {
                    Ok(devs) => {
                        let list: Vec<Value> = devs.iter().map(|d| json!({
                            "name": d.name,
                            "online": d.online,
                            "is_on": d.is_on
                        })).collect();
                        json!({ "ok": true, "devices": list })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            } else {
                let turn_on = act == "on" || act == "true" || act == "вкл" || act == "1";
                match crate::tuya::find_and_control_by_name(&cfg_snap, dev, turn_on).await {
                    Ok(msg) => {
                        info!("[Voice Tuya] {}", msg);
                        json!({ "ok": true, "result": msg })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
        }
        "look_at_p4_camera" => {
            let q = args.get("question").and_then(|v| v.as_str());
            match crate::watch_together::analyze_device_camera_local_gemma(state.clone(), q, false).await {
                Ok((desc, age_ms)) => json!({
                    "ok": true,
                    "backend": "local_gemma_vision",
                    "frame_age_ms": age_ms,
                    "vision_description": desc
                }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        "capture_pc_screen" => {
            let enabled = state.config.read().await.enable_pc_control;
            if !enabled {
                json!({ "ok": false, "error": "PC control disabled in settings" })
            } else {
                let (bu, bt) = {
                    let c = state.config.read().await;
                    (c.pc_bridge_url.clone(), c.pc_bridge_token.clone())
                };
                match pc_tools::capture_pc_screen_with_bridge(&bu, &bt, 1024, 75).await {
                    Ok(jpeg) => {
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
                        let img_msg = json!({
                            "realtimeInput": {
                                "video": {
                                    "mimeType": "image/jpeg",
                                    "data": b64
                                }
                            }
                        });
                        let _ = internal_tx.send(img_msg.to_string()).await;
                        json!({ "ok": true, "info": "Screenshot sent to your vision stream. Describe or answer based on it." })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
        }
        "led_control" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("auto");
            let msg = crate::led_strip::apply_led_command(&state, cmd).await;
            json!({ "ok": true, "result": msg })
        }
        "generate_image" => {
            let prompt = args.get("prompt").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let is_selfie = args.get("is_selfie").and_then(|v| v.as_bool()).unwrap_or(true);
            let caption = args.get("caption").and_then(|v| v.as_str()).unwrap_or("✨ Лови фото!").to_string();
            let cfg_snap = state.config.read().await.clone();
            let tg_token = cfg_snap.telegram_bot_token.trim().to_string();
            let chats = cfg_snap.parsed_telegram_chats();
            if tg_token.is_empty() || chats.is_empty() {
                json!({ "ok": false, "error": "Telegram bot token or chat_id not configured" })
            } else {
                let st_bg = state.clone();
                tokio::spawn(async move {
                    match crate::nightmare::generate_image(&cfg_snap, &prompt, is_selfie).await {
                        Ok(img) => {
                            let cli = reqwest::Client::new();
                            for cid in chats {
                                let _ = crate::telegram::send_telegram_photo(&cli, &tg_token, cid, img.clone(), &caption).await;
                            }
                            st_bg.push_log("info", format!("[Nightmare] Голосовой запрос: фото отправлено в Telegram (selfie={})", is_selfie)).await;
                        }
                        Err(e) => {
                            st_bg.push_log("error", format!("[Nightmare] Ошибка генерации по голосу: {}", e)).await;
                        }
                    }
                });
                json!({ "ok": true, "status": "generating_on_phone_and_sending_to_telegram" })
            }
        }
        _ => json!({ "ok": false, "error": format!("Unknown tool: {}", name) }),
    };

    let is_silent_tool = matches!(name.as_str(), "remember_fact" | "end_conversation");
    let mut fn_resp = json!({
        "id": id,
        "name": name,
        "response": { "result": result }
    });
    if is_silent_tool {
        fn_resp["scheduling"] = json!("SILENT");
    }
    let response_msg = json!({
        "toolResponse": {
            "functionResponses": [fn_resp]
        }
    });
    let _ = internal_tx.send(response_msg.to_string()).await;
}


fn infer_emotion_from_text(text: &str) -> &'static str {
    let low = text.to_lowercase();
    if low.contains("тревог") || low.contains("обстрел") || low.contains("бпла") || low.contains("ракет") || low.contains("опасн") {
        "angry"
    } else if low.contains("спокойной ночи") || low.contains("сладких снов") || low.contains("устал") || low.contains("спать") {
        "sleepy"
    } else if low.contains("прости") || low.contains("жаль") || low.contains("грустн") || low.contains("печаль") {
        "sad"
    } else if low.contains("ого") || low.contains("ничего себе") || low.contains("вау") || low.contains("удивительн") {
        "surprised"
    } else if low.contains("обним") || low.contains("нежн") || low.contains("люблю") || low.contains("мил") || low.contains("уютн") {
        "loving"
    } else if low.contains("хах") || low.contains("класс") || low.contains("отличн") || low.contains("круто") || low.contains("супер") || low.contains("рад") {
        "happy"
    } else if low.contains("секрет") || low.contains("хитр") || low.contains("шут") {
        "wink"
    } else if low.contains("думаю") || low.contains("интересн") || low.contains("возможно") || low.contains("представь") {
        "thinking"
    } else {
        "neutral"
    }
}

fn build_function_declarations(include_pc: bool, include_web_search: bool) -> Vec<Value> {
    let mut decls = vec![
        json!({
            "name": "play_music",
            "description": "Immediately play a song, artist, genre, remix, hits, or playlist on the user's speakers (PC, phone, or ESP32). If the user did not name a specific track, pick artists/genres from Sasha's listening history, memory, or similar tracks (NEVER default to cliché 'Synthwave Retrowave Mix'). ALWAYS call play_music directly to start playback.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "query": { "type": "STRING", "description": "Song name, artist, or YouTube URL" }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "set_activity",
            "description": "Move Sophia to a room/activity in her virtual cyberpunk apartment during idle (desk_work, reading, coffee, cooking, gaming, relax_sofa, balcony, tinkering, workout, sleeping, drone_bench, printer_3d, cyber_cat, vr_dive, vinyl_dj, ramen_night, synth_guitar, mirror_makeup, rooftop_rain, bath_neon, auto, off).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "activity": {
                        "type": "STRING",
                        "enum": ["auto", "off", "desk_work", "reading", "coffee", "cooking", "gaming", "relax_sofa", "balcony", "tinkering", "workout", "sleeping", "drone_bench", "printer_3d", "cyber_cat", "vr_dive", "vinyl_dj", "ramen_night", "synth_guitar", "mirror_makeup", "rooftop_rain", "bath_neon"]
                    }
                },
                "required": ["activity"]
            }
        }),
        json!({
            "name": "set_skin",
            "description": "Switch Sophia's visual skin and selfie appearance (e.g. 'default' or 'milena').",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "skin": { "type": "STRING", "description": "Skin folder name from /skins/ (e.g. 'milena' or 'default')." }
                },
                "required": ["skin"]
            }
        }),
        json!({
            "name": "set_display",
            "description": "Control the AiKoder S3 LCD screen brightness (0-100) or night clock mode.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "brightness": { "type": "INTEGER", "description": "Backlight brightness 0..100" },
                    "night_mode": { "type": "BOOLEAN", "description": "Enable or disable night standby clock mode" }
                }
            }
        }),

        json!({
            "name": "end_conversation",
            "description": "End the voice conversation and turn off the microphone (returning to wake-word standby) when the user says goodbye, thanks/that's all, or asks you to sleep/stop listening. Say a brief goodbye before or with this call.",
            "parameters": { "type": "OBJECT", "properties": {} }
        }),
        json!({
            "name": "stop_music",
            "description": "Stop currently playing music.",
            "parameters": { "type": "OBJECT", "properties": {} }
        }),
        // web_search added conditionally below when include_web_search is true
        json!({
            "name": "browser_screenshot",
            "description": "Render any JS webpage in Inbrowse headless browser and capture a visual screenshot for you to inspect.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "url": { "type": "STRING", "description": "Full http:// or https:// URL" }
                },
                "required": ["url"]
            }
        }),
        json!({
            "name": "run_python",
            "description": "Execute Python 3.11 code in Sophia's isolated sandbox (/sdcard/SophiaHub/sandbox) with numpy, pillow, sympy, requests, beautifulsoup4, and yt-dlp available. Use for calculations, data parsing, scripting, or generating files.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "code": { "type": "STRING", "description": "Python 3.11 source code to run; print() outputs are returned in stdout" },
                    "timeout_sec": { "type": "INTEGER", "description": "Optional timeout in seconds (1..60, default 20)" }
                },
                "required": ["code"]
            }
        }),
        json!({
            "name": "browser_eval",
            "description": "Load a webpage in Inbrowse (V8 JS engine) and evaluate JavaScript to extract dynamic SPA data, tables, or prices.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "url": { "type": "STRING", "description": "Full http:// or https:// URL" },
                    "js": { "type": "STRING", "description": "JavaScript expression to evaluate on the loaded page" }
                },
                "required": ["url", "js"]
            }
        }),
        json!({
            "name": "fetch_webpage",
            "description": "Open a webpage URL and read its text content.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "url": { "type": "STRING", "description": "Full http:// or https:// URL to read" }
                },
                "required": ["url"]
            }
        }),
        json!({
            "name": "set_music_volume",
            "description": "Set or adjust music playback volume immediately on the active output (phone, PC, or ESP32). Pass volume (0-100) OR relative delta (e.g. -15 for quieter, +15 for louder).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "volume": { "type": "INTEGER" },
                    "delta": { "type": "INTEGER" }
                }
            }
        }),
        json!({
            "name": "check_air_raid_alert",
            "description": "Check live Ukrainian air raid alert status for the user's region.",
            "parameters": { "type": "OBJECT", "properties": {} }
        }),
        json!({
            "name": "set_timer",
            "description": "Set a countdown timer that plays a chime and announces when finished.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "seconds": { "type": "INTEGER", "description": "Duration in seconds" },
                    "label": { "type": "STRING", "description": "Short timer name" }
                },
                "required": ["seconds", "label"]
            }
        }),
        json!({
            "name": "remember_fact",
            "description": "Save an important fact or user preference to long-term memory.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "fact": { "type": "STRING" }
                },
                "required": ["fact"]
            }
        }),
        json!({
            "name": "forget_fact",
            "description": "Remove saved memory matching a keyword or ID.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "query": { "type": "STRING" }
                },
                "required": ["query"]
            }
        }),
    ];

    if include_pc {
        decls.extend([
            json!({
                "name": "list_pc_files",
                "description": "List files and folders inside Sasha's Windows PC code directories via PC Bridge (read-only). Pass empty path to see allowed root directories.",
                "parameters": {
                    "type": "OBJECT",
                    "properties": {
                        "path": { "type": "STRING", "description": "Directory path on PC (empty to list allowed roots)" }
                    }
                }
            }),
            json!({
                "name": "read_pc_file",
                "description": "Read a text/source code file from Sasha's Windows PC via PC Bridge (read-only).",
                "parameters": {
                    "type": "OBJECT",
                    "properties": {
                        "path": { "type": "STRING", "description": "Full file path on PC" },
                        "max_chars": { "type": "INTEGER", "description": "Max characters to read (default 12000)" }
                    },
                    "required": ["path"]
                }
            }),
            json!({
                "name": "get_pc_status",
                "description": "Get Windows PC CPU usage, RAM usage, and uptime.",
                "parameters": { "type": "OBJECT", "properties": {} }
            }),
            json!({
                "name": "pc_media_control",
                "description": "Control Windows PC volume and media playback.",
                "parameters": {
                    "type": "OBJECT",
                    "properties": {
                        "action": {
                            "type": "STRING",
                            "enum": ["vol_up", "vol_down", "mute", "play_pause", "next", "prev", "stop"]
                        }
                    },
                    "required": ["action"]
                }
            }),
            json!({
                "name": "open_on_pc",
                "description": "Open a URL or application on the user's Windows PC.",
                "parameters": {
                    "type": "OBJECT",
                    "properties": {
                        "target": { "type": "STRING", "description": "URL (https://...) or executable name" }
                    },
                    "required": ["target"]
                }
            }),
            json!({
                "name": "userside_tasks",
                "description": "Read, create, or manage UserSide ERP work tasks (заявки): list open tasks, create a new task (action='add' with type_filter, customer, description, optional date_do and assignee), mark task done/work/hold, or add comment.",
                "parameters": {
                    "type": "OBJECT",
                    "properties": {
                        "action": { "type": "STRING", "enum": ["list", "add", "done", "work", "hold", "comment"] },
                        "type_filter": { "type": "STRING", "description": "Category: ремонты, подключения, оптика, монтаж, прочие" },
                        "task_id": { "type": "INTEGER" },
                        "customer": { "type": "STRING", "description": "For add: client/address (Абонент/Объект)" },
                        "description": { "type": "STRING", "description": "For add: description and phone (Описание)" },
                        "date_do": { "type": "STRING", "description": "For add: optional date like 'сегодня', 'завтра', '15.12 17:00'" },
                        "assignee": { "type": "STRING", "description": "For add: optional assignee ('я' or surname)" },
                        "comment": { "type": "STRING" }
                    },
                    "required": ["action"]
                }
            }),
            json!({
                "name": "tuya_control",
                "description": "Turn ON/OFF or check status of Smart Life / Tuya smart home devices. IMPORTANT: The room light / chandelier is the device named 'лента' — whenever the user asks to turn on/off the light ('свет'), chandelier ('люстра'), or strip ('лента'), call this tool with device='лента' and action='on' or 'off'.",
                "parameters": {
                    "type": "OBJECT",
                    "properties": {
                        "device": { "type": "STRING", "description": "Device name in Smart Life (use 'лента' for room light / chandelier)" },
                        "action": { "type": "STRING", "enum": ["on", "off", "status"] }
                    },
                    "required": ["device", "action"]
                }
            }),
            json!({
                "name": "capture_pc_screen",
                "description": "Take a screenshot of the user's Windows monitor so you can see what is on their screen.",
                "parameters": { "type": "OBJECT", "properties": {} }
            }),
        ]);
    }
    decls.push(json!({
        "name": "look_at_p4_camera",
        "description": "Look through your physical ESP32-P4 OV02C10 camera using local Gemma Vision to see Саша or what is in the room in front of the screen. Call this whenever Саша asks what you see, shows something to the camera, or asks you to look at him/the room.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "question": {
                    "type": "STRING",
                    "description": "Optional short question in Russian about what to look for in the camera frame"
                }
            }
        }
    }));
    decls.push(json!({
        "name": "led_control",
        "description": "Control the room ELK-BLEDOM Bluetooth RGB LED strip: auto (Sophia emotions), music (sound reactive), on, off, color (pink, cyan, purple, warm, red, blue, green, #RRGGBB), or bright 50.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "command": { "type": "STRING", "description": "LED command e.g. auto, music, pink, cyan, purple, warm, off, bright 70" }
            },
            "required": ["command"]
        }
    }));
    decls.push(json!({
        "name": "generate_image",
        "description": "Generate a selfie of Sophia or any custom picture on the user's Android phone via Nightmare Mobile API and send it straight to the user's Telegram chat. Always write prompt in English.",
        "parameters": {
            "type": "OBJECT",
            "properties": {
                "prompt": { "type": "STRING", "description": "Detailed English description of the scene, outfit, lighting, or subject" },
                "is_selfie": { "type": "BOOLEAN", "description": "true for Sophia's selfie/photo, false for other pictures" },
                "caption": { "type": "STRING", "description": "Short Russian caption for Telegram" }
            },
            "required": ["prompt", "is_selfie"]
        }
    }));
    if include_web_search {
        decls.push(json!({
            "name": "web_search",
            "description": "Search the live internet for news, weather, exchange rates, prices, facts, or any up-to-date information (NOT for playing music — use play_music for music).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "query": { "type": "STRING", "description": "Search query in Russian, Ukrainian, or English" }
                },
                "required": ["query"]
            }
        }));
    }
    decls
}

fn is_stop_music_intent(text: &str) -> bool {
    let low = text.to_lowercase();
    (low.contains("выключи") || low.contains("отключи") || low.contains("останови") || low.contains("стоп") || low.contains("вимкни") || low.contains("зупини"))
        && (low.contains("музык") || low.contains("музик") || low.contains("трек") || low.contains("песн") || low.contains("пісн"))
}

fn extract_play_music_query_with_ctx(user_text: &str, ai_reply: &str) -> Option<String> {
    if let Some(q) = extract_play_music_query(user_text) {
        return Some(q);
    }
    // If first word ("включи") got clipped during WS connect, catch it when user mentions music/remix/hits
    // OR when Sophia herself says she's launching the music player!
    let u_low = user_text.to_lowercase();
    let a_low = ai_reply.to_lowercase();
    let ai_trying_music = a_low.contains("плеер")
        || a_low.contains("запустить музыку")
        || a_low.contains("запущу трек")
        || a_low.contains("включаю")
        || a_low.contains("ставлю трек")
        || a_low.contains("попробую запустить");
    let user_music_hint = u_low.contains("ремикс")
        || u_low.contains("remix")
        || u_low.contains("rave")
        || u_low.contains("рейв")
        || u_low.contains("хит")
        || u_low.contains("hits")
        || u_low.contains("музык")
        || u_low.contains("музик")
        || u_low.contains("music")
        || u_low.contains("песн")
        || u_low.contains("трек");
    if (ai_trying_music || user_music_hint) && user_text.chars().count() >= 4 {
        let cleaned = user_text.trim().trim_matches(|c: char| c == '.' || c == '!' || c == '?' || c == ',' || c == '"');
        if !cleaned.is_empty() {
            return Some(cleaned.to_string());
        }
    }
    None
}

fn extract_play_music_query(text: &str) -> Option<String> {
    let low = text.to_lowercase();
    // Ignore non-music commands ("включи ночной режим", "включи экран", "включи свет", etc.)
    for bad in ["выключи", "отключи", "вимкни", "экран", "ночн", "режим", "свет", "люстр", "бойлер", "инвертор", "камер", "розетк", "таймер", "будильн", "вайфай", "wi-fi", "микрофон", "копилот", "co-pilot"] {
        if low.contains(bad) {
            return None;
        }
    }
    let prefixes = [
        "включи пожалуйста ", "поставь пожалуйста ", "увімкни будь ласка ",
        "включи музыку ", "поставь музыку ", "включи песню ", "включи трек ",
        "включи ", "поставь ", "вруби ", "увімкни ", "ввімкни ", "запусти музыку ",
        "vkluchi ", "vklyuchi ", "postav ", "vrubi ", "zapusti ", "play ",
    ];
    let norm_low = low.replace(',', " ").replace(':', " ");
    for pref in prefixes {
        if let Some(pos) = norm_low.find(pref) {
            let after = norm_low[pos + pref.len()..].trim().trim_matches(|c: char| c == '.' || c == '!' || c == '?' || c == ',' || c == '"');
            if after.chars().count() >= 3 {
                return Some(after.to_string());
            }
        }
    }
    None
}
