use crate::state::{atomic_write_json, AppState, ForegroundLlmGuard};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const MAX_LOCAL_MESSAGES: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalChatMessage {
    pub id: u64,
    pub role: String, // "user" | "assistant" | "system"
    pub text: String,
    pub timestamp_ms: i64,
    pub time_str: String,
    pub date_str: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_preview: Option<String>,
    #[serde(default)]
    pub is_voice: bool,
    #[serde(default = "default_source")]
    pub source: String,
}

fn default_source() -> String {
    "local".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LocalChatStore {
    pub next_id: u64,
    pub messages: Vec<LocalChatMessage>,
}

impl LocalChatStore {
    pub fn file_path() -> PathBuf {
        crate::config::data_dir().join("local_chat_messages.json")
    }

    pub fn media_dir() -> PathBuf {
        crate::config::data_dir().join("local_chat_media")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(mut store) = serde_json::from_str::<Self>(&raw) {
                if store.next_id == 0 {
                    store.next_id = store.messages.iter().map(|m| m.id).max().unwrap_or(0) + 1;
                }
                return store;
            }
        }
        Self {
            next_id: 1,
            messages: Vec::new(),
        }
    }

    pub fn save(&self) {
        let p = Self::file_path();
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = atomic_write_json(p, &json);
        }
    }

    pub fn push_message(
        &mut self,
        role: &str,
        text: String,
        image_file: Option<String>,
        reply_to_id: Option<u64>,
        reply_preview: Option<String>,
        is_voice: bool,
        source: &str,
    ) -> LocalChatMessage {
        if self.next_id == 0 {
            self.next_id = self.messages.iter().map(|m| m.id).max().unwrap_or(0) + 1;
        }
        let now = chrono::Local::now();
        let msg = LocalChatMessage {
            id: self.next_id,
            role: role.to_string(),
            text,
            timestamp_ms: now.timestamp_millis(),
            time_str: now.format("%H:%M").to_string(),
            date_str: now.format("%Y-%m-%d").to_string(),
            image_file,
            reply_to_id,
            reply_preview,
            is_voice,
            source: source.to_string(),
        };
        self.next_id += 1;
        self.messages.push(msg.clone());
        if self.messages.len() > MAX_LOCAL_MESSAGES {
            let excess = self.messages.len() - MAX_LOCAL_MESSAGES;
            self.messages.drain(0..excess);
        }
        self.save();
        msg
    }

    pub fn delete_message(&mut self, id: u64) -> bool {
        let before = self.messages.len();
        self.messages.retain(|m| m.id != id);
        if self.messages.len() != before {
            self.save();
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.save();
    }

    pub fn seed_from_chat_history_if_empty(&mut self, state_turns: &[crate::state::ChatTurn]) {
        if !self.messages.is_empty() || state_turns.is_empty() {
            return;
        }
        let start = state_turns.len().saturating_sub(30);
        let mut base_ts = chrono::Local::now().timestamp_millis() - ((state_turns.len() - start) as i64 * 60_000);
        for t in &state_turns[start..] {
            let role = if t.role == "user" { "user" } else { "assistant" };
            let (date_str, time_str) = split_turn_time(&t.time);
            let id = self.next_id.max(1);
            self.next_id = id + 1;
            self.messages.push(LocalChatMessage {
                id,
                role: role.to_string(),
                text: t.text.clone(),
                timestamp_ms: base_ts,
                time_str,
                date_str,
                image_file: None,
                reply_to_id: None,
                reply_preview: None,
                is_voice: false,
                source: "telegram".to_string(),
            });
            base_ts += 60_000;
        }
        self.save();
    }
}

fn split_turn_time(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if let Some((d, t)) = trimmed.split_once(' ') {
        return (d.to_string(), t.chars().take(5).collect());
    }
    let now = chrono::Local::now();
    (now.format("%Y-%m-%d").to_string(), now.format("%H:%M").to_string())
}

pub fn sanitize_media_filename(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return None;
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub fn save_media_bytes(prefix: &str, bytes: &[u8]) -> Result<String, String> {
    let dir = LocalChatStore::media_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir media: {}", e))?;
    let ext = if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        "png"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        "jpg"
    };
    let ts = chrono::Utc::now().timestamp_millis();
    let filename = format!("{}_{}.{}", prefix, ts, ext);
    let path = dir.join(&filename);
    std::fs::write(&path, bytes).map_err(|e| format!("write media: {}", e))?;
    Ok(filename)
}

pub fn read_media_file(name: &str) -> Option<(&'static str, Vec<u8>)> {
    let safe = sanitize_media_filename(name)?;
    let path = LocalChatStore::media_dir().join(&safe);
    let bytes = std::fs::read(&path).ok()?;
    let mime = if safe.ends_with(".png") {
        "image/png"
    } else if safe.ends_with(".webp") {
        "image/webp"
    } else {
        "image/jpeg"
    };
    Some((mime, bytes))
}

#[derive(Debug, Deserialize)]
pub struct LocalChatSendReq {
    pub text: String,
    #[serde(default)]
    pub reply_to_id: Option<u64>,
    #[serde(default)]
    pub reply_preview: Option<String>,
    #[serde(default)]
    pub is_voice: bool,
}

pub async fn get_messages_json(state: &Arc<AppState>, limit: usize) -> Value {
    let mut store = LocalChatStore::load();
    if store.messages.is_empty() {
        let hist = state.chat_history.read().await;
        store.seed_from_chat_history_if_empty(&hist.turns);
    }
    let lim = limit.clamp(1, MAX_LOCAL_MESSAGES);
    let start = store.messages.len().saturating_sub(lim);
    let slice = &store.messages[start..];

    let cfg = state.config.read().await.clone();
    let mood = state.relationship.read().await.mood.clone();
    let activity = crate::state::activity_label_ru(&state.living_core.read().await.current_routine).to_string();
    let model = if cfg.gallery_llm_model.trim().is_empty() {
        "local-llm".to_string()
    } else {
        cfg.gallery_llm_model.clone()
    };

    json!({
        "ok": true,
        "messages": slice,
        "sophia_status": {
            "online": true,
            "mood": mood,
            "activity": activity,
            "model": model,
            "tts_ready": crate::silero_onnx::is_available(),
            "stt_ready": crate::gigaam_stt::is_available(),
            "sd_model": if cfg.nightmare_model.trim().is_empty() { "absolutereality" } else { cfg.nightmare_model.trim() },
        }
    })
}

pub async fn handle_send(state: Arc<AppState>, req: LocalChatSendReq) -> Value {
    let trimmed = req.text.trim();
    if trimmed.is_empty() {
        return json!({ "ok": false, "error": "Пустое сообщение" });
    }

    state
        .last_user_activity_unix
        .store(chrono::Utc::now().timestamp(), Ordering::Relaxed);

    let mut store = LocalChatStore::load();
    if store.messages.is_empty() {
        let hist = state.chat_history.read().await;
        store.seed_from_chat_history_if_empty(&hist.turns);
    }

    // Command: /clear
    if trimmed.eq_ignore_ascii_case("/clear") {
        store.clear();
        let sys_msg = store.push_message(
            "system",
            "Лента локального чата очищена (долговременная память Софии сохранена).".to_string(),
            None,
            None,
            None,
            false,
            "local",
        );
        return json!({
            "ok": true,
            "cleared": true,
            "assistant_message": sys_msg,
        });
    }

    let user_msg = store.push_message(
        "user",
        trimmed.to_string(),
        None,
        req.reply_to_id,
        req.reply_preview.clone(),
        req.is_voice,
        "local",
    );

    let cfg = state.config.read().await.clone();

    // Command: /status
    if trimmed.eq_ignore_ascii_case("/status") {
        let mood = state.relationship.read().await.mood.clone();
        let mem_cnt = state.memory.read().await.facts.len();
        let llm_url = if cfg.gallery_llm_url.trim().is_empty() {
            "http://127.0.0.1:8080".to_string()
        } else {
            cfg.gallery_llm_url.clone()
        };
        let status_text = format!(
            "⚡ Локальный статус Софии (офлайн-режим готов):\n• Настроение: {}\n• LLM: {} ({})\n• SD NPU: {}\n• GigaAM STT: {}\n• Silero TTS: {}\n• Фактов в памяти: {}",
            mood,
            llm_url,
            if cfg.gallery_llm_model.trim().is_empty() { "default" } else { cfg.gallery_llm_model.trim() },
            if cfg.nightmare_model.trim().is_empty() { "absolutereality" } else { cfg.nightmare_model.trim() },
            if crate::gigaam_stt::is_available() { "готов" } else { "нет модели" },
            if crate::silero_onnx::is_available() { "готов" } else { "нет модели" },
            mem_cnt,
        );
        let assistant_msg = store.push_message("assistant", status_text, None, Some(user_msg.id), None, false, "local");
        return json!({
            "ok": true,
            "user_message": user_msg,
            "assistant_message": assistant_msg,
        });
    }

    // Command: /selfie [desc]
    if trimmed == "/selfie" || trimmed.starts_with("/selfie ") {
        let desc = trimmed.strip_prefix("/selfie").unwrap_or("").trim().to_string();
        let model_name = if cfg.nightmare_model.trim().is_empty() {
            "absolutereality"
        } else {
            cfg.nightmare_model.trim()
        };
        match crate::nightmare::generate_image(&cfg, &desc, true).await {
            Ok(bytes) => match save_media_bytes("selfie", &bytes) {
                Ok(filename) => {
                    let cap = if desc.is_empty() {
                        format!("✨ Лови свеженькое селфи ({})", model_name)
                    } else {
                        format!("✨ {}", desc)
                    };
                    let assistant_msg = store.push_message(
                        "assistant",
                        cap,
                        Some(filename),
                        Some(user_msg.id),
                        None,
                        false,
                        "local",
                    );
                    state
                        .push_log("info", format!("[LocalChat] Селфи готово ({})", model_name))
                        .await;
                    return json!({
                        "ok": true,
                        "user_message": user_msg,
                        "assistant_message": assistant_msg,
                    });
                }
                Err(e) => {
                    let assistant_msg = store.push_message(
                        "assistant",
                        format!("Не удалось сохранить селфи: {}", e),
                        None,
                        Some(user_msg.id),
                        None,
                        false,
                        "local",
                    );
                    return json!({
                        "ok": true,
                        "user_message": user_msg,
                        "assistant_message": assistant_msg,
                    });
                }
            },
            Err(e) => {
                let assistant_msg = store.push_message(
                    "assistant",
                    format!("Не получилось сделать селфи: {}", e),
                    None,
                    Some(user_msg.id),
                    None,
                    false,
                    "local",
                );
                return json!({
                    "ok": true,
                    "user_message": user_msg,
                    "assistant_message": assistant_msg,
                });
            }
        }
    }

    // Command: /img <desc> or /draw <desc>
    if trimmed.starts_with("/img ") || trimmed.starts_with("/draw ") {
        let desc = trimmed
            .strip_prefix("/img ")
            .or_else(|| trimmed.strip_prefix("/draw "))
            .unwrap_or("")
            .trim()
            .to_string();
        match crate::nightmare::generate_image(&cfg, &desc, false).await {
            Ok(bytes) => match save_media_bytes("img", &bytes) {
                Ok(filename) => {
                    let assistant_msg = store.push_message(
                        "assistant",
                        format!("🎨 {}", desc),
                        Some(filename),
                        Some(user_msg.id),
                        None,
                        false,
                        "local",
                    );
                    return json!({
                        "ok": true,
                        "user_message": user_msg,
                        "assistant_message": assistant_msg,
                    });
                }
                Err(e) => {
                    let assistant_msg = store.push_message(
                        "assistant",
                        format!("Не удалось сохранить картинку: {}", e),
                        None,
                        Some(user_msg.id),
                        None,
                        false,
                        "local",
                    );
                    return json!({
                        "ok": true,
                        "user_message": user_msg,
                        "assistant_message": assistant_msg,
                    });
                }
            },
            Err(e) => {
                let assistant_msg = store.push_message(
                    "assistant",
                    format!("Не получилось сгенерировать картинку: {}", e),
                    None,
                    Some(user_msg.id),
                    None,
                    false,
                    "local",
                );
                return json!({
                    "ok": true,
                    "user_message": user_msg,
                    "assistant_message": assistant_msg,
                });
            }
        }
    }

    // Normal conversation turn: update Sophia's living state + shared chat history
    let mood_now = {
        let mut rel = state.relationship.write().await;
        rel.on_user_message(trimmed, false);
        {
            let mut lc = state.living_core.write().await;
            let mut kg = state.knowledge_graph.write().await;
            lc.on_user_message(trimmed, false, &mut kg);
        }
        rel.mood.clone()
    };
    {
        let mut eps = state.episodes.write().await;
        eps.maybe_capture_heuristic(trimmed, false, &mood_now, "local_chat");
    }

    let mem_block = state.memory.read().await.as_prompt_block();
    let diary_block = state.diary.read().await.as_prompt_block();
    let (_, living_block) = state.living_mood_summary().await;
    let rel_block = state.relationship.read().await.as_prompt_block();
    let ep_block = state.episodes.read().await.as_prompt_block();
    let journal_block = state.life_journal.read().await.as_prompt_block();

    let base_prompt = if cfg.system_prompt.trim().is_empty() {
        "Ты — София, живая, тёплая и остроумная киберпанк-девушка. ВСЕГДА говори строго в ЖЕНСКОМ роде (поняла, сделала, рада). Общайся естественно, живо, без канцелярита и без шаблона «чем помочь».".to_string()
    } else {
        cfg.system_prompt.clone()
    };
    let sys_prompt = format!(
        "{}\nСейчас вы переписываетесь в твоём встроенном локальном мессенджере на телефоне (работает полностью автономно даже без интернета). Отвечай естественно, живо и по делу.{}{}{}{}{}{}",
        base_prompt, mem_block, diary_block, living_block, rel_block, ep_block, journal_block
    );

    let mut messages: Vec<Value> = Vec::with_capacity(18);
    messages.push(json!({ "role": "system", "content": sys_prompt }));
    {
        let hist = state.chat_history.read().await;
        let start = hist.turns.len().saturating_sub(14);
        for t in &hist.turns[start..] {
            let role = if t.role == "user" { "user" } else { "assistant" };
            messages.push(json!({ "role": role, "content": t.text }));
        }
    }

    let effective_user_text = if let Some(ref prev) = req.reply_preview {
        let p = prev.trim();
        if !p.is_empty() {
            format!("[В ответ на сообщение: «{}»]\n{}", p, trimmed)
        } else {
            trimmed.to_string()
        }
    } else {
        trimmed.to_string()
    };
    messages.push(json!({ "role": "user", "content": effective_user_text }));

    // Save user turn to shared chat_history
    {
        let mut hist = state.chat_history.write().await;
        hist.add_turn("user", trimmed.to_string());
    }

    let reply_res = call_local_llm(&state, &cfg, messages).await;
    match reply_res {
        Ok(reply_text) => {
            {
                let mut hist = state.chat_history.write().await;
                hist.add_turn("assistant", reply_text.clone());
            }
            let assistant_msg = store.push_message(
                "assistant",
                reply_text,
                None,
                None,
                None,
                false,
                "local",
            );
            json!({
                "ok": true,
                "user_message": user_msg,
                "assistant_message": assistant_msg,
                "mood": mood_now,
            })
        }
        Err(e) => {
            let err_msg = store.push_message(
                "system",
                format!("⚠️ Локальная LLM недоступна: {}", e),
                None,
                None,
                None,
                false,
                "local",
            );
            json!({
                "ok": false,
                "error": e,
                "user_message": user_msg,
                "assistant_message": err_msg,
            })
        }
    }
}

async fn call_local_llm(
    state: &Arc<AppState>,
    cfg: &crate::config::AppConfig,
    messages: Vec<Value>,
) -> Result<String, String> {
    let raw_url = cfg.gallery_llm_url.trim().trim_end_matches('/');
    let base = if raw_url.is_empty() {
        "http://127.0.0.1:8080".to_string()
    } else if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
        raw_url.to_string()
    } else {
        format!("http://{}", raw_url)
    };
    let model = if cfg.gallery_llm_model.trim().is_empty() {
        "default"
    } else {
        cfg.gallery_llm_model.trim()
    };
    let url = format!("{}/v1/chat/completions", base);

    let mut body = json!({
        "model": model,
        "messages": messages,
        "temperature": 0.78,
        "top_p": 0.90,
        "max_tokens": 512,
        "stream": false,
        "enable_thinking": false,
        "thinking_budget": 0,
        "session_id": "local_chat"
    });
    cfg.apply_gallery_params(&mut body, false);

    let _fg_guard = ForegroundLlmGuard::enter(state.clone());
    let resp = crate::config::apply_bearer_auth(
        state
            .http_lan
            .post(&url)
            .timeout(std::time::Duration::from_secs(120)),
        &cfg.gallery_llm_api_key,
    )
    .json(&body)
    .send()
    .await
    .map_err(|e| format!("HTTP ошибка ({}): {}", base, e))?;

    if !resp.status().is_success() {
        let st = resp.status();
        let err_body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "HTTP {} ({})",
            st,
            err_body.chars().take(180).collect::<String>()
        ));
    }

    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("Некорректный JSON от LLM: {}", e))?;
    let raw_text = v
        .pointer("/choices/0/message/content")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    let clean = crate::config::strip_bg_thinking_tags(raw_text);
    if clean.is_empty() {
        Err("Локальная LLM вернула пустой ответ".to_string())
    } else {
        Ok(clean)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_media_filename_rejects_traversal() {
        assert_eq!(
            sanitize_media_filename("selfie_1735491234.jpg"),
            Some("selfie_1735491234.jpg".to_string())
        );
        assert_eq!(sanitize_media_filename("../secret.json"), None);
        assert_eq!(sanitize_media_filename("a/b.jpg"), None);
        assert_eq!(sanitize_media_filename("a\\b.jpg"), None);
        assert_eq!(sanitize_media_filename(""), None);
    }

    #[test]
    fn split_turn_time_parses_standard_format() {
        let (d, t) = split_turn_time("2026-12-29 21:08");
        assert_eq!(d, "2026-12-29");
        assert_eq!(t, "21:08");
    }
}
