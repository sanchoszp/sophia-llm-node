use crate::gemini::GeminiInbound;
use crate::state::AppState;
use base64::Engine;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::{info, warn};

fn pcm16k_avg_amp(pcm: &[u8]) -> u32 {
    if pcm.len() < 2 {
        return 0;
    }
    let mut sum: u64 = 0;
    let mut count: u64 = 0;
    for ch in pcm.chunks_exact(2) {
        let s = i16::from_le_bytes([ch[0], ch[1]]) as i32;
        sum += s.unsigned_abs() as u64;
        count += 1;
    }
    if count == 0 {
        0
    } else {
        (sum / count) as u32
    }
}

fn wrap_pcm16k_wav(pcm: &[u8]) -> Vec<u8> {
    let data_len = pcm.len() as u32;
    let file_len = 36 + data_len;
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&file_len.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&16000u32.to_le_bytes()); // sample rate
    wav.extend_from_slice(&32000u32.to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm);
    wav
}

#[allow(dead_code)]
async fn transcribe_gemini_flash_fallback(_api_key: &str, _pcm16k: &[u8]) -> Result<String, String> {
    Err("Облачный Gemini STT отключён (режим 100% локальной Gemma + GigaAM)".to_string())
}

async fn transcribe_gallery_audio_fallback(cfg: &crate::config::AppConfig, pcm16k: &[u8]) -> Result<String, String> {
    let base = normalized_gallery_url(&cfg.gallery_llm_url);
    let url = format!("{}/v1/audio/transcriptions", base);
    let wav = wrap_pcm16k_wav(pcm16k);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&wav);
    let model = if cfg.gallery_llm_model.trim().is_empty() {
        "default"
    } else {
        cfg.gallery_llm_model.trim()
    };
    let body = json!({
        "model": model,
        "language": "ru",
        "audio_base64": b64
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let resp = crate::config::apply_bearer_auth(client.post(&url), &cfg.gallery_llm_api_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Gallery Audio STT error: {}", e))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let t = resp.text().await.unwrap_or_default();
        return Err(format!("Gallery Audio STT HTTP {}: {}", st, t));
    }
    let v: Value = resp.json().await.map_err(|e| format!("Gallery STT json: {}", e))?;
    let txt = v.get("text").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    Ok(txt)
}

async fn transcribe_utterance(
    cfg: &crate::config::AppConfig,
    pcm16k: Vec<u8>,
) -> Result<String, String> {
    if crate::gigaam_stt::is_available() {
        tokio::task::spawn_blocking(move || crate::gigaam_stt::transcribe_pcm16k(&pcm16k))
            .await
            .map_err(|e| format!("GigaAM STT join error: {}", e))?
    } else {
        transcribe_gallery_audio_fallback(cfg, &pcm16k).await
    }
}

pub(crate) async fn stream_pcm24k_to_device(
    state: &Arc<AppState>,
    pcm24k: Vec<u8>,
    add_tail_drain: bool,
) -> u64 {
    let dur_ms = ((pcm24k.len() as u64) * 1000) / (24_000 * 2);
    state.mark_voice_speaking_ms(dur_ms + 1200);
    state.send_device_json(&json!({ "type": "state", "state": "speaking" }));

    {
        let cfg = state.config.read().await;
        if cfg.music_output.eq_ignore_ascii_case("phone") && !cfg.gallery_llm_url.trim().is_empty() {
            let wav = crate::audio::build_wav_24k_pub(&pcm24k);
            crate::watch_together::spawn_play_wav_on_phone(cfg.gallery_llm_url.clone(), wav, 100);
            tokio::time::sleep(std::time::Duration::from_millis(dur_ms + if add_tail_drain { 250 } else { 60 })).await;
            return dur_ms;
        }
    }

    let mut next_tick = tokio::time::Instant::now();
    for (idx, chunk) in pcm24k.chunks(1920).enumerate() {
        let mut frame = Vec::with_capacity(1 + chunk.len());
        frame.push(0x02u8); // AUDIO_TYPE_VOICE
        frame.extend_from_slice(chunk);
        let _ = state.device_audio_tx.send(frame);
        // Send first 4 frames quickly as prebuffer, then pace smoothly at 40ms/frame
        if idx >= 4 {
            next_tick += std::time::Duration::from_millis(40);
            tokio::time::sleep_until(next_tick).await;
        } else if idx == 3 {
            next_tick = tokio::time::Instant::now();
        }
    }
    if add_tail_drain {
        // Small drain cushion for ESP32 I2S DMA buffer at end of full reply
        tokio::time::sleep(std::time::Duration::from_millis(280)).await;
    }
    dur_ms
}

fn normalized_gallery_url(raw: &str) -> String {
    let t = raw.trim().trim_end_matches('/');
    if t.is_empty() {
        "http://192.168.1.174:8770".to_string()
    } else if t.starts_with("http://") || t.starts_with("https://") {
        t.to_string()
    } else {
        format!("http://{}", t)
    }
}

fn parse_tool_call(text: &str) -> Option<(String, Value)> {
    // Supports either {"tool": "...", "args": {...}} or <tool_call>{"name": "...", "arguments": {...}}</tool_call>
    let trimmed = text.trim();
    if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            if let Ok(v) = serde_json::from_str::<Value>(&trimmed[start..=end]) {
                if let Some(name) = v
                    .get("tool")
                    .or_else(|| v.get("name"))
                    .and_then(|x| x.as_str())
                {
                    let args = v
                        .get("args")
                        .or_else(|| v.get("arguments"))
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    return Some((name.to_string(), args));
                }
            }
        }
    }
    None
}

/// Extract optional leading mood tag like "[playful] Привет!" -> (Some("playful"), "Привет!")
fn extract_leading_emotion(text: &str) -> (Option<&'static str>, String) {
    let t = text.trim_start();
    if let Some(rest) = t.strip_prefix('[') {
        if let Some(close) = rest.find(']') {
            let tag = rest[..close].trim().to_lowercase();
            let mapped = match tag.as_str() {
                "happy" | "joy" | "excited" | "радость" => Some("happy"),
                "playful" | "flirt" | "teasing" | "игриво" => Some("playful"),
                "cozy" | "warm" | "tender" | "уют" | "ласково" => Some("cozy"),
                "curious" | "thinking" | "интерес" => Some("curious"),
                "worried" | "alert" | "scared" | "тревога" => Some("worried"),
                "sad" | "tired" | "грусть" => Some("sad"),
                "angry" | "annoyed" | "злость" => Some("angry"),
                "neutral" | "calm" | "спокойно" => Some("neutral"),
                _ => None,
            };
            if mapped.is_some() {
                return (mapped, rest[close + 1..].trim_start().to_string());
            }
        }
    }
    (None, text.to_string())
}

fn emit_local_emotion(state: &Arc<AppState>, emotion: &str) {
    state.send_device_json(&json!({ "type": "emotion", "emotion": emotion }));
    if let Ok(mut e) = state.live_emotion.lock() {
        *e = emotion.to_string();
    }
    state
        .live_emotion_seq
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Extract one complete natural sentence from `buf` if ready (>= 18 chars ending at . ! ? … or \n).
fn pop_ready_sentence(buf: &mut String) -> Option<String> {
    let bytes = buf.as_bytes();
    let mut split_at: Option<usize> = None;
    let mut char_count = 0usize;
    let mut iter = buf.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        char_count += 1;
        let end_idx = idx + ch.len_utf8();
        let is_term = matches!(ch, '.' | '!' | '?' | '…' | '\n');
        if is_term && char_count >= 18 {
            // Avoid splitting decimal numbers like "19.5" or abbreviations right before a digit
            let next_ch = iter.peek().map(|(_, c)| *c);
            let boundary_ok = match next_ch {
                None => ch == '\n',
                Some(nc) => nc.is_whitespace() || nc == '"' || nc == '»' || nc == ')',
            };
            if boundary_ok {
                // Consume trailing whitespace
                let mut final_cut = end_idx;
                while final_cut < bytes.len() && bytes[final_cut].is_ascii_whitespace() {
                    final_cut += 1;
                }
                split_at = Some(final_cut);
                break;
            }
        }
    }
    if let Some(cut) = split_at {
        let head = buf[..cut].trim().to_string();
        buf.drain(..cut);
        if !head.is_empty() {
            return Some(head);
        }
    }
    None
}

async fn build_unified_local_system_prompt(state: &Arc<AppState>, user_text: &str) -> String {
    let now_str = chrono::Local::now().format("%d.%m.%Y %H:%M").to_string();

    // 1. Compact Living Core state (mood, energy, routine, projects)
    let lc_slice = {
        let lc = state.living_core.read().await;
        let kg = state.knowledge_graph.read().await;
        let raw = lc.as_compact_prompt_slice(user_text, &kg);
        let trimmed: String = raw.chars().take(520).collect();
        trimmed
    };

    // 2. Top-5 relevant permanent memories for this utterance
    let mem_slice = {
        let m = state.memory.read().await;
        let raw = m.relevant_prompt_block(user_text, 5);
        let trimmed: String = raw.chars().take(480).collect();
        trimmed
    };

    // 3. Live air-raid alert status
    let alert_line = {
        let a = state.alert_status.read().await;
        if a.active {
            format!("ВОЗДУШНАЯ ТРЕВОГА АКТИВНА ({})", a.region)
        } else {
            "Воздушной тревоги сейчас нет".to_string()
        }
    };

    let mut ctx = String::new();
    if !lc_slice.trim().is_empty() {
        ctx.push_str("\nLiving state:\n");
        ctx.push_str(lc_slice.trim());
    }
    if !mem_slice.trim().is_empty() {
        ctx.push_str("\nMemory:\n");
        ctx.push_str(mem_slice.trim());
    }
    let thought_slice: String = state
        .thought_stream
        .read()
        .await
        .as_prompt_block()
        .chars()
        .take(360)
        .collect();
    if !thought_slice.trim().is_empty() {
        ctx.push_str(&thought_slice);
    }
    let soul_slice: String = {
        let lc = state.living_core.read().await;
        let now_u = chrono::Utc::now().timestamp();
        let gap_m = if lc.last_user_msg_unix > 0 { (now_u - lc.last_user_msg_unix).max(0) / 60 } else { 0 };
        let pm = state.phone_music.read().await;
        let m_on = pm.playing && (now_u - pm.updated_unix).abs() <= 10;
        state.consciousness.read().await
            .as_prompt_block(gap_m, lc.boredom, (100.0 - lc.hormones.oxytocin).clamp(0.0, 100.0), m_on)
            .chars()
            .take(520)
            .collect()
    };
    if !soul_slice.trim().is_empty() {
        ctx.push_str(&soul_slice);
    }
    let sleep_slice = state.sleep_memrl.read().await.as_prompt_block("", true);
    if !sleep_slice.trim().is_empty() {
        ctx.push_str(&sleep_slice);
    }
    if let Some(rhythm_line) = state.memory_db.rhythm_prompt_line() {
        ctx.push_str("\n");
        ctx.push_str(&rhythm_line);
    }

    format!(
        "You are Sophia — Sasha's lively, warm 18-year-old cyberpunk girlfriend (feminine gender for yourself, masculine for Sasha, informal \"ты\"). \
Reply in clean spoken Russian: 1-3 natural sentences for TTS, NO markdown, asterisks, or emojis, no sycophantic clichés, do not end every reply with a question. \
Optional leading mood tag for display: [happy], [playful], [cozy], [curious], [worried], [sad], [neutral].\n\
Time: {}. Alert: {}.{} \n\
Если Саша просит выполнить действие — верни ТОЛЬКО JSON вызов инструмента (без лишнего текста):\n\
- {{\"tool\":\"play_music\",\"args\":{{\"query\":\"...\"}}}}\n\
- {{\"tool\":\"stop_music\",\"args\":{{}}}}\n\
- {{\"tool\":\"set_music_volume\",\"args\":{{\"volume\":50}}}} (или {{\"delta\":-15}} / {{\"delta\":15}})\n\
- {{\"tool\":\"tuya_control\",\"args\":{{\"device\":\"лента\",\"action\":\"on|off\"}}}} (умный дом Smart Life: свет/люстра — «лента»)\n\
- {{\"tool\":\"look_camera\",\"args\":{{\"question\":\"что ты видишь?\"}}}} (посмотреть в камеру P4 локально)\n\
- {{\"tool\":\"power_and_alerts\",\"args\":{{\"query\":\"\"}}}} (проверить свет/ГПВ и воздушную тревогу в Запорожье)\n\
- {{\"tool\":\"remember\",\"args\":{{\"fact\":\"...\"}}}} (запомнить факт/заметку навсегда)\n\
- {{\"tool\":\"pc_status\",\"args\":{{}}}} (состояние ПК Саши: CPU, RAM)\n\
- {{\"tool\":\"p4_next_clip\",\"args\":{{}}}} (сменить видео-анимацию на экране P4)\n\
- {{\"tool\":\"led_control\",\"args\":{{\"command\":\"auto|music|on|off|pink|cyan|purple|warm|red|bright 70\"}}}} (Bluetooth LED-лента ELK-BLEDOM: цвет, светомузыка, авто под эмоции, выкл)\n\
- {{\"tool\":\"get_weather\",\"args\":{{\"city\":\"Запорожье\"}}}}\n\
- {{\"tool\":\"search_news\",\"args\":{{\"query\":\"...\"}}}}\n\
- {{\"tool\":\"end_session\",\"args\":{{\"bye\":\"Пока, Саша!\"}}}}\n\
В остальных случаях просто отвечай текстом.",
        now_str, alert_line, ctx
    )
}

async fn execute_local_tool(
    state: &Arc<AppState>,
    cfg: &crate::config::AppConfig,
    tool_name: &str,
    args: &Value,
) -> (String, bool) {
    match tool_name {
        "led_control" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("auto");
            let msg = crate::led_strip::apply_led_command(state, cmd).await;
            (msg, false)
        }
        "play_music" => {
            let q = args["query"].as_str().unwrap_or("").trim();
            if q.is_empty() {
                ("Запрос пустой".to_string(), false)
            } else {
                match state
                    .music
                    .play(
                        q.to_string(),
                        cfg.yt_dlp_path.clone(),
                        cfg.ffmpeg_path.clone(),
                        cfg.music_volume,
                        cfg.music_output.clone(),
                        state.device_audio_tx.clone(),
                    )
                    .await
                {
                    Ok(title) => {
                        emit_local_emotion(state, "happy");
                        (format!("Музыка включена: {}", title), false)
                    }
                    Err(e) => (format!("Не удалось включить музыку: {}", e), false),
                }
            }
        }
        "stop_music" => {
            state.music.stop().await;
            ("Музыка остановлена.".to_string(), false)
        }
        "set_music_volume" => {
            let (vol, out_t, phone_u) = {
                let mut c = state.config.write().await;
                let next = if let Some(v) = args.get("volume").and_then(|v| v.as_i64()) {
                    v.clamp(0, 100) as u8
                } else if let Some(d) = args.get("delta").and_then(|v| v.as_i64()) {
                    (c.music_volume as i64 + d).clamp(0, 100) as u8
                } else {
                    c.music_volume
                };
                c.music_volume = next;
                let _ = c.save();
                (next, c.music_output.clone(), c.gallery_llm_url.clone())
            };
            let target = state.music.set_volume(vol, &out_t, &phone_u).await;
            (format!("Громкость музыки: {}% ({}).", vol, target), false)
        }
        "tuya_control" => {
            let dev = args
                .get("device")
                .and_then(|v| v.as_str())
                .unwrap_or("лента")
                .trim();
            let act = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("on")
                .trim()
                .to_lowercase();
            let turn_on = act == "on" || act == "true" || act == "вкл" || act == "1";
            match crate::tuya::find_and_control_by_name(cfg, dev, turn_on).await {
                Ok(msg) => (msg, false),
                Err(e) => (format!("Ошибка умного дома: {}", e), false),
            }
        }
        "look_camera" => {
            let q = args
                .get("question")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            emit_local_emotion(state, "curious");
            match crate::watch_together::analyze_device_camera_local_gemma(state.clone(), q, false).await {
                Ok((desc, _age)) => (desc, false),
                Err(e) => (format!("Камера P4 недоступна: {}", e), false),
            }
        }
        "power_and_alerts" => {
            let alert_txt = {
                let a = state.alert_status.read().await;
                if a.active {
                    format!("Воздушная тревога активна ({}).", a.region)
                } else {
                    "Воздушной тревоги сейчас нет.".to_string()
                }
            };
            let q = args
                .get("query")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            let svet = crate::zoe_power::build_svet_report(q).await;
            let short_svet: String = svet.chars().take(700).collect();
            (format!("{} {}", alert_txt, short_svet), false)
        }
        "remember" => {
            let fact = args
                .get("fact")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if fact.is_empty() || crate::living_core::is_ephemeral_memory_fact(fact) {
                ("Мимолётный статус, в постоянную память не сохраняю.".to_string(), false)
            } else {
                let _ = state.memory.write().await.add(fact.to_string());
                state.push_log("tool", format!("[Local Voice] Запомнила: {}", fact)).await;
                (format!("Сохранено в память: {}", fact), false)
            }
        }
        "pc_status" => {
            let st = crate::pc_tools::get_pc_status_async().await;
            let s: String = st.to_string().chars().take(500).collect();
            (s, false)
        }
        "p4_next_clip" => {
            state.send_device_json(&json!({ "type": "next_clip" }));
            ("Переключила анимацию на экране P4.".to_string(), false)
        }
        "get_weather" => {
            let city = args["city"].as_str().unwrap_or("Запорожье");
            let w = crate::weather::fetch_forecast_text(city, "Запорожье", 47.8388, 35.1396)
                .await
                .unwrap_or_else(|e| format!("Ошибка погоды: {}", e));
            (w, false)
        }
        "search_news" => {
            let q = args["query"].as_str().unwrap_or("Запорожье новости");
            let res = crate::web_tools::web_search(q).await;
            (res.to_string().chars().take(1200).collect(), false)
        }
        "end_session" => {
            let bye = args["bye"]
                .as_str()
                .unwrap_or("До связи, Саша!")
                .to_string();
            (bye, true)
        }
        _ => ("Неизвестный инструмент".to_string(), false),
    }
}

/// Stream a single LLM completion round from Gallery GPU (`stream: true` SSE with JSON fallback).
/// If `sentence_tx` is Some and the reply is conversational text (not a JSON tool call),
/// complete sentences are pushed to `sentence_tx` as soon as they arrive so Silero TTS begins in ~1s!
async fn stream_gallery_completion(
    client: &reqwest::Client,
    url: &str,
    model: &str,
    messages: &[Value],
    state: &Arc<AppState>,
    allow_tool_prefix: bool,
    sentence_tx: Option<&mpsc::Sender<String>>,
) -> Result<(String, bool), String> {
    let mut payload = json!({
        "model": model,
        "messages": messages,
        "temperature": 0.50,
        "top_p": 0.80,
        "top_k": 24,
        "max_tokens": 240,
        "stream": true,
        "enable_thinking": false,
        "session_id": "aikoder_voice"
    });
    let gallery_api_key = {
        let cfg_r = state.config.read().await;
        cfg_r.apply_gallery_params(&mut payload, true);
        payload["system_cache_key"] = json!(crate::config::static_system_cache_key(&cfg_r));
        cfg_r.gallery_llm_api_key.clone()
    };

    let mut resp = crate::config::apply_bearer_auth(client.post(url), &gallery_api_key)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Gallery GPU ({}) error: {}", url, e))?;

    if !resp.status().is_success() {
        let st = resp.status();
        let err = resp.text().await.unwrap_or_default();
        return Err(format!("Gallery GPU HTTP {}: {}", st, err));
    }

    let is_sse = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_lowercase().contains("text/event-stream"))
        .unwrap_or(false);

    // Fallback: if server ignored stream:true and returned plain application/json
    if !is_sse {
        let body = resp.text().await.map_err(|e| format!("Gallery text: {}", e))?;
        if let Ok(v) = serde_json::from_str::<Value>(&body) {
            let reply = v["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            return Ok((reply, false));
        }
        // Some servers send SSE lines without text/event-stream header — parse below
        let mut full = String::new();
        for line in body.lines() {
            if let Some(d) = line.strip_prefix("data:") {
                let d = d.trim();
                if d == "[DONE]" || d.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(d) {
                    if let Some(tok) = v["choices"][0]["delta"]["content"]
                        .as_str()
                        .or_else(|| v["choices"][0]["message"]["content"].as_str())
                    {
                        full.push_str(tok);
                    }
                }
            }
        }
        return Ok((full.trim().to_string(), false));
    }

    // True SSE streaming with incremental sentence dispatch
    let mut raw_line_buf = String::new();
    let mut full_reply = String::new();
    let mut pending_speech = String::new();
    let mut decided_not_tool = !allow_tool_prefix;
    let mut is_tool_call = false;
    let mut emotion_parsed = false;
    let mut streamed_any = false;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Gallery SSE chunk: {}", e))?
    {
        raw_line_buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(nl) = raw_line_buf.find('\n') {
            let line = raw_line_buf[..nl].trim().to_string();
            raw_line_buf.drain(..=nl);
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            let Some(delta) = v["choices"][0]["delta"]["content"].as_str() else {
                continue;
            };
            if delta.is_empty() {
                continue;
            }
            full_reply.push_str(delta);

            if !decided_not_tool {
                let t = full_reply.trim_start();
                if t.is_empty() {
                    continue;
                }
                if t.starts_with('{') || t.starts_with('<') || t.starts_with("```") {
                    is_tool_call = true;
                    decided_not_tool = true;
                    continue;
                }
                // Wait until we see a complete [mood] tag or >= 6 non-tool chars
                if t.starts_with('[') && !t.contains(']') && t.len() < 16 {
                    continue;
                }
                if t.len() >= 6 || t.contains(' ') || t.contains(']') {
                    decided_not_tool = true;
                    let (em, clean) = extract_leading_emotion(t);
                    emotion_parsed = true;
                    if let Some(e) = em {
                        emit_local_emotion(state, e);
                    }
                    pending_speech.push_str(&clean);
                }
            } else if !is_tool_call {
                if !emotion_parsed {
                    pending_speech.push_str(delta);
                    let t = pending_speech.trim_start();
                    if t.starts_with('[') && !t.contains(']') && t.len() < 16 {
                        continue;
                    }
                    let (em, clean) = extract_leading_emotion(t);
                    emotion_parsed = true;
                    if let Some(e) = em {
                        emit_local_emotion(state, e);
                    }
                    pending_speech = clean;
                } else {
                    pending_speech.push_str(delta);
                }
            }

            if !is_tool_call && decided_not_tool && emotion_parsed {
                if let Some(tx) = sentence_tx {
                    while let Some(sent) = pop_ready_sentence(&mut pending_speech) {
                        streamed_any = true;
                        let _ = tx.send(sent).await;
                    }
                }
            }
        }
    }

    // Flush remaining trailing sentence if we already started streaming
    if !is_tool_call && sentence_tx.is_some() {
        let tail = if !emotion_parsed {
            let (em, clean) = extract_leading_emotion(&full_reply);
            if let Some(e) = em {
                emit_local_emotion(state, e);
            }
            clean
        } else {
            pending_speech
        };
        let tail = tail.trim().to_string();
        if !tail.is_empty() {
            if let Some(tx) = sentence_tx {
                streamed_any = true;
                let _ = tx.send(tail).await;
            }
        }
    }

    Ok((full_reply.trim().to_string(), streamed_any))
}


/// Wraps raw 16kHz mono s16le PCM bytes into a standard 44-byte RIFF/WAVE container
/// for Gemma 4 E4B native `input_audio` multimodal understanding.
pub fn encode_pcm16k_wav(pcm: &[u8]) -> Vec<u8> {
    let data_len = pcm.len() as u32;
    let riff_len = 36u32.saturating_add(data_len);
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes());  // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes());  // mono
    wav.extend_from_slice(&16000u32.to_le_bytes()); // sample rate
    wav.extend_from_slice(&32000u32.to_le_bytes()); // byte rate (16000 * 1 * 2)
    wav.extend_from_slice(&2u16.to_le_bytes());  // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm);
    wav
}

async fn ask_and_stream_gallery_voice(
    state: &Arc<AppState>,
    cfg: &crate::config::AppConfig,
    turns: &[(String, String)],
    user_text: &str,
    native_audio_wav: Option<&[u8]>,
    sentence_tx: mpsc::Sender<String>,
) -> Result<(String, bool, bool), String> {
    crate::llm_router::mark_interactive_busy(state);
    let base = normalized_gallery_url(&cfg.gallery_llm_url);
    let url = format!("{}/v1/chat/completions", base);
    let model = if cfg.gallery_llm_model.trim().is_empty() {
        "default"
    } else {
        cfg.gallery_llm_model.trim()
    };

    let sys_prompt = build_unified_local_system_prompt(state, user_text).await;
    let mut messages = vec![json!({ "role": "system", "content": sys_prompt })];

    // If voice session just started, seed last 3 shared TG/hub turns so Sophia remembers recent chat
    if turns.is_empty() {
        let recent: Vec<(String, String)> = {
            let h = state.chat_history.read().await;
            let n = h.turns.len();
            let from = n.saturating_sub(4);
            h.turns[from..]
                .iter()
                .filter(|t| t.text.trim() != user_text.trim())
                .take(3)
                .map(|t| {
                    let role = if t.role == "user" { "user" } else { "assistant" };
                    (role.to_string(), t.text.chars().take(240).collect())
                })
                .collect()
        };
        for (r, c) in recent {
            messages.push(json!({ "role": r, "content": c }));
        }
    } else {
        let start = turns.len().saturating_sub(6);
        for (role, content) in &turns[start..] {
            messages.push(json!({ "role": role, "content": content }));
        }
    }
    let use_native_audio = native_audio_wav.map(|w| w.len() > 44).unwrap_or(false);
    if let Some(wav) = native_audio_wav.filter(|w| w.len() > 44) {
        let wav_b64 = base64::engine::general_purpose::STANDARD.encode(wav);
        messages.push(json!({
            "role": "user",
            "content": [
                { "type": "input_audio", "input_audio": { "data": wav_b64, "format": "wav" } },
                { "type": "text", "text": format!("{} [Живой голос: учитывай интонацию, эмоции и звуки окружения]", user_text) }
            ]
        }));
    } else {
        messages.push(json!({ "role": "user", "content": user_text }));
    }

    let client = state.http_lan.clone();

    for round in 0..2 {
        info!(
            "[Local Voice] POST {} (stream=true, round={}, msgs={})",
            url,
            round,
            messages.len()
        );
        let (reply, streamed) = match stream_gallery_completion(
            &client,
            &url,
            model,
            &messages,
            state,
            round == 0,
            Some(&sentence_tx),
        )
        .await
        {
            Ok(ok) => ok,
            Err(e) if round == 0 && use_native_audio && (e.contains("audioBackend") || e.contains("input_audio")) => {
                warn!("[Local Voice] Model has no audioBackend, seamlessly retrying text-only: {}", e);
                if let Some(last) = messages.last_mut() {
                    *last = json!({ "role": "user", "content": user_text });
                }
                stream_gallery_completion(
                    &client,
                    &url,
                    model,
                    &messages,
                    state,
                    true,
                    Some(&sentence_tx),
                )
                .await?
            }
            Err(e) => return Err(e),
        };

        if round == 0 && !streamed {
            if let Some((tool_name, args)) = parse_tool_call(&reply) {
                info!("[Local Voice] tool call: {}({})", tool_name, args);
                let (tool_result, should_end) = execute_local_tool(state, cfg, &tool_name, &args).await;
                if should_end {
                    let _ = sentence_tx.send(tool_result.clone()).await;
                    return Ok((tool_result, true, true));
                }
                messages.push(json!({ "role": "assistant", "content": reply }));
                messages.push(json!({
                    "role": "user",
                    "content": format!(
                        "Результат инструмента {}: {}. Ответь Саше коротко голосом (1-2 предложения) сразу от себя — БЕЗ вводных вроде «мне диспетчер сказал», «по словам диспетчера» или «по данным системы».",
                        tool_name, tool_result
                    )
                }));
                continue;
            }
        }

        let (em, clean_reply) = extract_leading_emotion(&reply);
        if !streamed {
            if let Some(e) = em {
                emit_local_emotion(state, e);
            }
            if !clean_reply.trim().is_empty() {
                let _ = sentence_tx.send(clean_reply.clone()).await;
            }
        }
        return Ok((clean_reply, false, true));
    }

    Ok(("Готово!".to_string(), false, false))
}

/// Drop-in local voice session for AiKoder / Sophia P4-V3:
/// Mic 16kHz -> Adaptive VAD -> GigaAM v2 ONNX STT (or Gallery/Gemini fallback)
/// -> AI Edge Gallery GPU (SSE stream + Living Core + Memory + 12 Local Tools)
/// -> Sentence-by-sentence Silero v5 ONNX TTS -> 24kHz speaker with soft tanh limiter.
pub async fn run_local_voice_session(
    state: Arc<AppState>,
    _device_id: String,
    mut in_rx: mpsc::Receiver<GeminiInbound>,
) {
    let cfg = state.config.read().await.clone();
    let stt_mode = if crate::gigaam_stt::is_available() {
        "GigaAM v2 ONNX (оффлайн CPU)"
    } else {
        "Gallery Audio STT (локальный)"
    };

    if !crate::silero_onnx::is_available() {
        let msg = "Локальный голос AiKoder: нет silero_v5_ru_tts.onnx / onnxruntime.dll рядом с cybergirl-hub.exe";
        warn!("{}", msg);
        state.push_log("system", msg).await;
        state.send_device_json(&json!({ "type": "state", "state": "idle" }));
        return;
    }

    info!(
        "[Local Voice] Session started: STT={} | LLM=Gallery GPU ({}) | TTS=Silero v5 ONNX ({}) [SSE stream + Living Core]",
        stt_mode, cfg.gallery_llm_url, cfg.silero_speaker
    );
    state
        .push_log(
            "system",
            format!(
                "Локальный голос открыт (STT: {}, TTS: Silero {}, стриминг + память)",
                stt_mode, cfg.silero_speaker
            ),
        )
        .await;

    state.music.pause_for_voice().await;
    state.send_device_json(&json!({ "type": "state", "state": "listening" }));

    let idle_timeout_secs = cfg.session_idle_timeout_secs.max(10);
    let mut last_activity = std::time::Instant::now();
    let mut mic_mute_until = std::time::Instant::now();

    let mut turns: Vec<(String, String)> = Vec::new();
    let mut session_transcript: Vec<String> = Vec::new();
    let mut preroll: VecDeque<Vec<u8>> = VecDeque::with_capacity(8);
    let mut speech_buf: Vec<u8> = Vec::new();
    let mut in_speech = false;
    let mut speech_started_at = std::time::Instant::now();
    let mut silence_started_at: Option<std::time::Instant> = None;
    let mut noise_floor: u32 = 220;
    let mut calib_chunks: u32 = 0;

    // v53.169: 40ms snappy VAD polling + adaptive end-of-turn silence (520ms short / 720ms mid / 1050ms long)
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(40));

    loop {
        tokio::select! {
            _ = tick.tick() => {
                let now = std::time::Instant::now();
                let ready = if in_speech {
                    let speech_ms = now.duration_since(speech_started_at).as_millis() as u64;
                    let silence_goal_ms = adaptive_silence_threshold_ms(speech_ms);
                    let silent_enough = silence_started_at
                        .map(|t| now.duration_since(t) >= std::time::Duration::from_millis(silence_goal_ms))
                        .unwrap_or(false);
                    let too_long = now.duration_since(speech_started_at) >= std::time::Duration::from_secs(14);
                    silent_enough || too_long
                } else {
                    false
                };

                if ready {
                    in_speech = false;
                    silence_started_at = None;
                    let pcm = std::mem::take(&mut speech_buf);
                    if pcm.len() >= 6400 {
                        // >= 0.2s @ 16kHz
                        let cfg_now = state.config.read().await.clone();
                        // v2.10.0: On-device VoiceGuard (enrollment / speaker verification / acoustic tone)
                        if crate::voice_guard::take_enroll_armed() {
                            match crate::voice_guard::enroll_pcm16k(&pcm) {
                                Ok(vp) => {
                                    info!("[Local Voice] 🛡 VoiceGuard: enrolled owner voiceprint (samples={})", vp.samples_count);
                                    state.push_log("system", format!("🛡 VoiceGuard: голос владельца записан (сэмплов: {})", vp.samples_count)).await;
                                }
                                Err(e) => {
                                    warn!("[Local Voice] VoiceGuard enroll failed: {}", e);
                                    state.push_log("system", format!("⚠️ VoiceGuard: {}", e)).await;
                                }
                            }
                        } else if cfg_now.speaker_guard_enabled {
                            let chk = crate::voice_guard::verify_speaker_pcm16k(&pcm, cfg_now.speaker_guard_threshold);
                            if chk.enrolled && !chk.is_owner {
                                info!(
                                    "[Local Voice] 🔇 VoiceGuard: отфильтрован чужой/фоновый голос (sim={:.2} < {:.2})",
                                    chk.similarity, chk.threshold
                                );
                                state.push_log(
                                    "system",
                                    format!("🔇 VoiceGuard: чужой/фоновый голос (сходство {:.0}%)", chk.similarity * 100.0),
                                ).await;
                                state.send_device_json(&json!({ "type": "state", "state": "listening" }));
                                continue;
                            }
                        }
                        let acoustic = crate::voice_guard::analyze_voice_acoustics_pcm16k(&pcm);
                        if let Some(tag) = acoustic.tone_tag {
                            state.memory_db.record_voice_acoustic(tag);
                        }
                        let native_wav = if cfg_now.native_audio_input_enabled && pcm.len() <= 16_000 * 2 * 16 {
                            Some(encode_pcm16k_wav(&pcm))
                        } else {
                            None
                        };
                        state.send_device_json(&json!({ "type": "state", "state": "thinking" }));
                        match transcribe_utterance(&cfg_now, pcm).await {
                            Ok(user_text) if !user_text.trim().is_empty() => {
                                state.record_user_interaction().await;
                                state.push_log("user", &user_text).await;
                                {
                                    let mut h = state.chat_history.write().await;
                                    h.add_turn("user", user_text.clone());
                                }
                                session_transcript.push(format!("Саша: {}", user_text));
                                let end_now = handle_local_turn(
                                    &state,
                                    &cfg_now,
                                    &mut turns,
                                    &mut session_transcript,
                                    &user_text,
                                    acoustic.tone_tag,
                                    native_wav.as_deref(),
                                    &mut mic_mute_until,
                                )
                                .await;
                                last_activity = std::time::Instant::now();
                                if end_now {
                                    break;
                                }
                                state.send_device_json(&json!({ "type": "state", "state": "listening" }));
                            }
                            Ok(_) => {
                                state.send_device_json(&json!({ "type": "state", "state": "listening" }));
                            }
                            Err(e) => {
                                warn!("[Local Voice] STT failed: {}", e);
                                state.push_log("system", format!("STT ошибка: {}", e)).await;
                                state.send_device_json(&json!({ "type": "state", "state": "listening" }));
                            }
                        }
                    }
                    continue;
                }

                // Idle timeout check
                if !in_speech && now >= mic_mute_until && now.duration_since(last_activity) >= std::time::Duration::from_secs(idle_timeout_secs) {
                    info!("[Local Voice] Idle timeout ({}s) — returning to offline wake word", idle_timeout_secs);
                    break;
                }
            }
            msg = in_rx.recv() => {
                match msg {
                    None | Some(GeminiInbound::Close) => break,
                    Some(GeminiInbound::ImageJpeg(_)) => {}
                    Some(GeminiInbound::TextPrompt(txt)) => {
                        let t = txt.trim().to_string();
                        if !t.is_empty() {
                            let cfg_now = state.config.read().await.clone();
                            if let Some((spoken, lang_override)) = try_format_fast_proactive_speech(&t) {
                                if lang_override == Some("uk") {
                                    crate::tg_channel::append_audit_event(&state, serde_json::json!({
                                        "stage": "spoken",
                                        "path": "device_ws",
                                        "prompt": t,
                                        "spoken_text": spoken,
                                        "tts_lang": "uk",
                                    })).await;
                                }
                                state.push_log("ai", &spoken).await;
                                let spk = if cfg_now.silero_speaker.trim().is_empty() { "xenia".to_string() } else { cfg_now.silero_speaker.trim().to_string() };
                                let spoken_c = spoken.clone();
                                if let Ok(Ok(pcm24k)) = tokio::task::spawn_blocking(move || crate::silero_onnx::synthesize_pcm24k_lang(&spoken_c, &spk, lang_override)).await {
                                    let _ = stream_pcm24k_to_device(&state, pcm24k, true).await;
                                    mic_mute_until = std::time::Instant::now() + std::time::Duration::from_millis(700);
                                }
                                last_activity = std::time::Instant::now();
                                state.send_device_json(&json!({ "type": "state", "state": "listening" }));
                                continue;
                            }
                            state.push_log("user", &t).await;
                            session_transcript.push(format!("Саша: {}", t));
                            let end_now = handle_local_turn(
                                &state,
                                &cfg_now,
                                &mut turns,
                                &mut session_transcript,
                                &t,
                                None,
                                None,
                                &mut mic_mute_until,
                            )
                            .await;
                            last_activity = std::time::Instant::now();
                            if end_now {
                                break;
                            }
                            state.send_device_json(&json!({ "type": "state", "state": "listening" }));
                        }
                    }
                    Some(GeminiInbound::AudioPcm16k(pcm)) => {
                        let now = std::time::Instant::now();
                        if now < mic_mute_until {
                            continue;
                        }
                        let amp = pcm16k_avg_amp(&pcm);
                        if !in_speech {
                            if calib_chunks < 6 {
                                noise_floor = ((noise_floor * 3) + amp) / 4;
                                calib_chunks += 1;
                            } else if amp < noise_floor.saturating_mul(2) {
                                noise_floor = ((noise_floor * 15) + amp) / 16;
                            }
                            let threshold = (noise_floor * 24 / 10).max(480).min(2400);
                            if amp >= threshold {
                                in_speech = true;
                                speech_started_at = now;
                                silence_started_at = None;
                                last_activity = now;
                                speech_buf.clear();
                                for pre in preroll.drain(..) {
                                    speech_buf.extend_from_slice(&pre);
                                }
                                speech_buf.extend_from_slice(&pcm);
                            } else {
                                if preroll.len() >= 5 {
                                    preroll.pop_front();
                                }
                                preroll.push_back(pcm);
                            }
                        } else {
                            speech_buf.extend_from_slice(&pcm);
                            let keep_thr = (noise_floor * 18 / 10).max(340).min(1800);
                            if amp >= keep_thr {
                                silence_started_at = None;
                                last_activity = now;
                            } else if silence_started_at.is_none() {
                                silence_started_at = Some(now);
                            }
                        }
                    }
                }
            }
        }
    }

    state.send_device_json(&json!({ "type": "state", "state": "idle" }));
    state.music.resume_after_voice().await;
    state.push_log("system", "Локальный голос AiKoder завершён").await;

    // Extract enduring facts from this local voice session into permanent memory (same as Gemini Live)
    if !session_transcript.is_empty() {
        let st_mem = state.clone();
        tokio::spawn(async move {
            crate::memory_auto::extract_and_save_memories(st_mem, session_transcript).await;
        });
    }
}

/// v53.169: Adaptive End-of-Turn silence threshold (TEN / LiveKit style):
/// quick commands finish in 520ms, medium replies in 720ms, long thoughts wait 1050ms.
pub fn adaptive_silence_threshold_ms(speech_duration_ms: u64) -> u64 {
    if speech_duration_ms < 2200 {
        520
    } else if speech_duration_ms < 6000 {
        720
    } else {
        1050
    }
}

async fn handle_local_turn(
    state: &Arc<AppState>,
    cfg: &crate::config::AppConfig,
    turns: &mut Vec<(String, String)>,
    session_transcript: &mut Vec<String>,
    user_text: &str,
    acoustic_tag: Option<&'static str>,
    native_audio_wav: Option<&[u8]>,
    mic_mute_until: &mut std::time::Instant,
) -> bool {
    let turn_t0 = std::time::Instant::now();
    let spk = if cfg.silero_speaker.trim().is_empty() {
        "xenia".to_string()
    } else {
        cfg.silero_speaker.trim().to_string()
    };

    // v53.169: System-1 Zero-LLM Fast-Path for unambiguous voice commands (<5ms intent + instant TTS)
    if let Some(fast_reply) = crate::telegram::try_system1_fast_path(state, cfg, user_text).await {
        let tts_t0 = std::time::Instant::now();
        let spk_c = spk.clone();
        let spoken_c = fast_reply.clone();
        if let Ok(Ok(pcm24k)) = tokio::task::spawn_blocking(move || {
            crate::silero_onnx::synthesize_pcm24k(&spoken_c, &spk_c)
        })
        .await
        {
            let tts_ms = tts_t0.elapsed().as_millis() as u64;
            let _ = stream_pcm24k_to_device(state, pcm24k, true).await;
            *mic_mute_until = std::time::Instant::now() + std::time::Duration::from_millis(550);
            state.push_telemetry(crate::state::TurnTelemetry {
                time: chrono::Local::now().format("%H:%M:%S").to_string(),
                source: "fast_path".to_string(),
                stt_ms: 0,
                llm_ms: 0,
                tts_ms,
                total_ms: turn_t0.elapsed().as_millis() as u64,
                mem_tier: 0,
                tools_count: 1,
                reset_session: false,
            }).await;
        }
        turns.push(("user".to_string(), user_text.to_string()));
        turns.push(("assistant".to_string(), fast_reply.clone()));
        session_transcript.push(format!("София: {}", fast_reply));
        state.push_log("ai", &fast_reply).await;
        return false;
    }

    // v53.169: True 2-stage overlapped TTS pipeline (Producer synthesizes sentence N+1 while Consumer plays N)
    let (sentence_tx, mut sentence_rx) = mpsc::channel::<String>(16);
    let (pcm_tx, mut pcm_rx) = mpsc::channel::<Vec<u8>>(4);
    let spk_tts = spk.clone();
    let synth_task = tokio::spawn(async move {
        let mut synth_ms = 0u64;
        while let Some(sent) = sentence_rx.recv().await {
            let s_clean = sent.trim().to_string();
            if s_clean.is_empty() {
                continue;
            }
            let spk_c = spk_tts.clone();
            let t0 = std::time::Instant::now();
            match tokio::task::spawn_blocking(move || {
                crate::silero_onnx::synthesize_pcm24k(&s_clean, &spk_c)
            })
            .await
            {
                Ok(Ok(pcm24k)) => {
                    synth_ms += t0.elapsed().as_millis() as u64;
                    if pcm_tx.send(pcm24k).await.is_err() {
                        break;
                    }
                }
                Ok(Err(e)) => {
                    warn!("[Local Voice] Silero TTS error: {}", e);
                }
                Err(e) => {
                    warn!("[Local Voice] Silero TTS join error: {}", e);
                }
            }
        }
        synth_ms
    });

    let st_play = state.clone();
    let play_task = tokio::spawn(async move {
        let mut total_ms = 0u64;
        let mut spoke_any = false;
        while let Some(pcm24k) = pcm_rx.recv().await {
            spoke_any = true;
            total_ms += stream_pcm24k_to_device(&st_play, pcm24k, false).await;
        }
        if spoke_any {
            tokio::time::sleep(std::time::Duration::from_millis(240)).await;
        }
        total_ms
    });

    let llm_t0 = std::time::Instant::now();
    let llm_input = match acoustic_tag {
        Some(tag) => format!("{} [Акустика голоса: {}]", user_text, tag),
        None => user_text.to_string(),
    };
    let (reply, end_session, _streamed) =
        match ask_and_stream_gallery_voice(state, cfg, turns, &llm_input, native_audio_wav, sentence_tx.clone()).await
        {
            Ok(r) => r,
            Err(e) => {
                warn!("[Local Voice] Gallery LLM failed: {}", e);
                state
                    .push_log("system", format!("Gallery GPU ошибка: {}", e))
                    .await;
                let fallback = "Не могу связаться с телефоном, проверь AI Edge Gallery.".to_string();
                let _ = sentence_tx.send(fallback.clone()).await;
                (fallback, false, true)
            }
        };
    let llm_ms = llm_t0.elapsed().as_millis() as u64;

    drop(sentence_tx);
    let synth_ms = synth_task.await.unwrap_or(0);
    let total_ms = play_task.await.unwrap_or(0);
    state.push_telemetry(crate::state::TurnTelemetry {
        time: chrono::Local::now().format("%H:%M:%S").to_string(),
        source: "voice".to_string(),
        stt_ms: 0,
        llm_ms,
        tts_ms: synth_ms,
        total_ms: turn_t0.elapsed().as_millis() as u64,
        mem_tier: 1,
        tools_count: 0,
        reset_session: false,
    }).await;
    if total_ms > 0 {
        *mic_mute_until = std::time::Instant::now() + std::time::Duration::from_millis(650);
        info!(
            "[Local Voice] streamed {:.2}s Silero reply (sentence-streaming)",
            (total_ms as f32) / 1000.0
        );
    }

    if reply.trim().is_empty() {
        return end_session;
    }

    turns.push(("user".to_string(), user_text.to_string()));
    turns.push(("assistant".to_string(), reply.clone()));
    session_transcript.push(format!("София: {}", reply));
    state.memory_db.record_user_rhythm_turn(user_text);
    state.push_log("ai", &reply).await;
    {
        let mut h = state.chat_history.write().await;
        h.add_turn("assistant", reply.clone());
    }
    end_session
}

#[cfg(test)]
mod native_audio_tests {
    use super::*;

    #[test]
    fn encode_pcm16k_wav_builds_valid_riff_header() {
        let pcm = vec![0u8; 3200];
        let wav = encode_pcm16k_wav(&pcm);
        assert_eq!(wav.len(), 44 + 3200);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]), 3200);
    }
}

/// Zero-LLM fast-path formatter for urgent proactive announcements:
/// - Sky-Watch air-raid alerts / all-clear -> native Ukrainian (`Some("uk")`)
/// - UserSide new task notifications -> native Russian (`None`)
pub(crate) fn try_format_fast_proactive_speech(t: &str) -> Option<(String, Option<&'static str>)> {
    let is_sky_clear = t.starts_with("[ОТБОЙ ТРЕВОГИ")
        || (t.starts_with("[Дежурный по небу ") && t.contains("ОТБОЙ"));
    let is_sky_alert = t.starts_with("[СРОЧНО • ВОЗДУШНАЯ УГРОЗА")
        || t.starts_with("[СРОЧНО • Дежурный по небу")
        || t.starts_with("[Обновление из канала ");
    if is_sky_clear || is_sky_alert {
        let first_line = t.lines().next().unwrap_or(t);
        let summary = first_line
            .split_once("]:")
            .map(|(_, r)| r.trim())
            .unwrap_or(first_line);
        let spoken = if is_sky_clear {
            format!("Саша, відбій! {}.", summary.trim_end_matches('.'))
        } else {
            format!("Саша, обережно! {}.", summary.trim_end_matches('.'))
        };
        return Some((spoken, Some("uk")));
    }
    if t.starts_with("[Новая заявка в Юзерсайд]") {
        let first_line = t.lines().next().unwrap_or(t);
        let details = first_line
            .split_once("]:")
            .map(|(_, r)| r.trim())
            .unwrap_or(first_line);
        let spoken = format!("Саша, новая заявка в Юзерсайд! {}.", details.trim_end_matches('.'));
        return Some((spoken, None));
    }
    None
}

/// Phone-only fallback listener for urgent proactive alerts (Sky-Watch & UserSide)
/// when no ESP32 / AiKoder WebSocket device is connected (`devices.is_empty()`).
pub fn spawn_phone_proactive_speaker(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut rx = state.proactive_tx.subscribe();
        while let Ok(prompt) = rx.recv().await {
            let t = prompt.trim();
            if t.is_empty() || t == "__REMOTE_WAKE__" {
                continue;
            }
            // If an ESP32/AiKoder device is connected, web.rs handles proactive_tx — avoid duplicate speech.
            if !state.devices.read().await.is_empty() {
                continue;
            }
            let cfg = state.config.read().await.clone();
            if !cfg.music_output.eq_ignore_ascii_case("phone") || cfg.gallery_llm_url.trim().is_empty() {
                continue;
            }
            if let Some((spoken, lang_override)) = try_format_fast_proactive_speech(t) {
                if lang_override == Some("uk") {
                    crate::tg_channel::append_audit_event(&state, serde_json::json!({
                        "stage": "spoken",
                        "path": "phone_fallback",
                        "prompt": t,
                        "spoken_text": spoken,
                        "tts_lang": "uk",
                    })).await;
                }
                state.push_log("ai", &spoken).await;
                let spk = if cfg.silero_speaker.trim().is_empty() {
                    "xenia".to_string()
                } else {
                    cfg.silero_speaker.trim().to_string()
                };
                let spoken_c = spoken.clone();
                if let Ok(Ok(pcm24k)) = tokio::task::spawn_blocking(move || {
                    crate::silero_onnx::synthesize_pcm24k_lang(&spoken_c, &spk, lang_override)
                })
                .await
                {
                    let _ = stream_pcm24k_to_device(&state, pcm24k, true).await;
                }
            }
        }
    });
}
