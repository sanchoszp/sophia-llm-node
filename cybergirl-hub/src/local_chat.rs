use crate::state::{atomic_write_json, AppState, ForegroundLlmGuard};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const MAX_LOCAL_MESSAGES: usize = 500;
const MAX_DOC_TEXT_CHARS: usize = 24_000;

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
    pub attachment_name: Option<String>,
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

    #[allow(clippy::too_many_arguments)]
    pub fn push_message(
        &mut self,
        role: &str,
        text: String,
        image_file: Option<String>,
        attachment_name: Option<String>,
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
            attachment_name,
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
        let mut base_ts =
            chrono::Local::now().timestamp_millis() - ((state_turns.len() - start) as i64 * 60_000);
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
                attachment_name: None,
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

/// Mirror a live Telegram message (user prompt, Sophia reply, or photo) into the local messenger store.
pub fn mirror_telegram_message(role: &str, text: &str, image_file: Option<String>) {
    let trimmed = text.trim();
    if trimmed.is_empty() && image_file.is_none() {
        return;
    }
    let mut store = LocalChatStore::load();
    // Avoid immediate duplicate if the last message has the same role and text within 5 seconds
    if let Some(last) = store.messages.last() {
        let now_ms = chrono::Local::now().timestamp_millis();
        if last.role == role
            && last.text == trimmed
            && last.image_file == image_file
            && (now_ms - last.timestamp_ms).abs() < 5_000
        {
            return;
        }
    }
    store.push_message(
        role,
        trimmed.to_string(),
        image_file,
        None,
        None,
        None,
        false,
        "telegram",
    );
}

fn split_turn_time(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if let Some((d, t)) = trimmed.split_once(' ') {
        return (d.to_string(), t.chars().take(5).collect());
    }
    let now = chrono::Local::now();
    (
        now.format("%Y-%m-%d").to_string(),
        now.format("%H:%M").to_string(),
    )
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
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reply_to_id: Option<u64>,
    #[serde(default)]
    pub reply_preview: Option<String>,
    #[serde(default)]
    pub is_voice: bool,
    #[serde(default)]
    pub image_b64: Option<String>,
    #[serde(default)]
    pub attachment_name: Option<String>,
    #[serde(default)]
    pub document_text: Option<String>,
}

pub async fn get_messages_json(
    state: &Arc<AppState>,
    limit: usize,
    after_id: Option<u64>,
) -> Value {
    let mut store = LocalChatStore::load();
    if store.messages.is_empty() {
        let hist = state.chat_history.read().await;
        store.seed_from_chat_history_if_empty(&hist.turns);
    }

    let msgs: Vec<LocalChatMessage> = if let Some(aid) = after_id {
        store
            .messages
            .iter()
            .filter(|m| m.id > aid)
            .cloned()
            .collect()
    } else {
        let lim = limit.clamp(1, MAX_LOCAL_MESSAGES);
        let start = store.messages.len().saturating_sub(lim);
        store.messages[start..].to_vec()
    };

    let cfg = state.config.read().await.clone();
    let mood = state.relationship.read().await.mood.clone();
    let activity =
        crate::state::activity_label_ru(&state.living_core.read().await.current_routine)
            .to_string();
    let model = if cfg.gallery_llm_model.trim().is_empty() {
        "local-llm".to_string()
    } else {
        cfg.gallery_llm_model.clone()
    };

    json!({
        "ok": true,
        "messages": msgs,
        "sophia_status": {
            "online": true,
            "mood": mood,
            "activity": activity,
            "model": model,
            "tts_ready": crate::silero_onnx::is_available(),
            "tts_engine": crate::silero_onnx::active_engine_name(),
            "stt_ready": crate::gigaam_stt::is_available(),
            "sd_model": if cfg.nightmare_model.trim().is_empty() { "absolutereality" } else { cfg.nightmare_model.trim() },
        }
    })
}

pub async fn handle_send(state: Arc<AppState>, req: LocalChatSendReq) -> Value {
    let raw_trimmed = req.text.trim();
    let has_img = req
        .image_b64
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let has_doc = req
        .document_text
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);

    if raw_trimmed.is_empty() && !has_img && !has_doc {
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
    if !has_img && !has_doc && raw_trimmed.eq_ignore_ascii_case("/clear") {
        store.clear();
        let sys_msg = store.push_message(
            "system",
            "Лента локального чата очищена (долговременная память Софии сохранена).".to_string(),
            None,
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

    // Optional incoming image attachment -> decode & persist to local_chat_media/
    let mut saved_user_image: Option<String> = None;
    let mut clean_image_b64: Option<String> = None;
    if let Some(ref b64_raw) = req.image_b64 {
        let stripped = b64_raw
            .trim()
            .strip_prefix("data:image/jpeg;base64,")
            .or_else(|| b64_raw.trim().strip_prefix("data:image/png;base64,"))
            .or_else(|| b64_raw.trim().strip_prefix("data:image/webp;base64,"))
            .unwrap_or(b64_raw.trim());
        if !stripped.is_empty() {
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(stripped) {
                if let Ok(fname) = save_media_bytes("att", &bytes) {
                    saved_user_image = Some(fname);
                }
                clean_image_b64 = Some(stripped.to_string());
            }
        }
    }

    let att_name = req
        .attachment_name
        .as_deref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let display_text = if raw_trimmed.is_empty() {
        if has_doc {
            format!(
                "Проанализируй и кратко суммаризируй: {}",
                att_name.as_deref().unwrap_or("документ")
            )
        } else {
            "Посмотри на это изображение".to_string()
        }
    } else {
        raw_trimmed.to_string()
    };

    let user_msg = store.push_message(
        "user",
        display_text.clone(),
        saved_user_image,
        att_name.clone(),
        req.reply_to_id,
        req.reply_preview.clone(),
        req.is_voice,
        "local",
    );

    let cfg = state.config.read().await.clone();

    // Command: /status
    if !has_img && !has_doc && raw_trimmed.eq_ignore_ascii_case("/status") {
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
            match crate::silero_onnx::active_engine_name() { "supertonic-3" => "Supertonic 3 (Sarah)", "silero-v5" => "Silero v5", _ => "нет модели" },
            mem_cnt,
        );
        let assistant_msg = store.push_message(
            "assistant",
            status_text,
            None,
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

    // Command: /fix <правильный ответ> -> LoRA Flywheel DPO+SFT capture
    if !has_img && !has_doc && (raw_trimmed == "/fix" || raw_trimmed.starts_with("/fix ")) {
        let chosen = raw_trimmed.strip_prefix("/fix").unwrap_or("").trim();
        let reply = if chosen.is_empty() {
            "Использование: `/fix <как надо было ответить>` — сохранит пару (контекст, прошлый ответ → правильный ответ) в датасет для дообучения LoRA.".to_string()
        } else {
            let recent = store.messages.clone();
            let mut ctx_turns = Vec::new();
            let mut last_assistant = String::new();
            for m in recent.iter().rev() {
                if m.id == user_msg.id { continue; }
                if last_assistant.is_empty() && m.role == "assistant" {
                    last_assistant = m.text.clone();
                    continue;
                }
                if ctx_turns.len() < 4 {
                    ctx_turns.push(crate::lora_flywheel::ChatTurn {
                        role: m.role.clone(),
                        content: m.text.clone(),
                    });
                }
            }
            ctx_turns.reverse();
            match crate::lora_flywheel::record_fix(&cfg.system_prompt, &ctx_turns, &last_assistant, chosen, "local_chat") {
                Ok(v) => format!(
                    "✅ Правка сохранена в LoRA-датасет (ID `{}`).
• SFT-примеров: {}
• DPO/Regression-кейсов: {}
Экспорт: `/api/lora/export?format=sft` и `format=dpo`",
                    v["id"].as_str().unwrap_or(""),
                    v["stats"]["sft_count"].as_u64().unwrap_or(0),
                    v["stats"]["dpo_count"].as_u64().unwrap_or(0),
                ),
                Err(e) => format!("⚠️ Не удалось сохранить правку: {}", e),
            }
        };
        let assistant_msg = store.push_message("assistant", reply, None, None, Some(user_msg.id), None, false, "local");
        return json!({ "ok": true, "user_message": user_msg, "assistant_message": assistant_msg });
    }

    // Command: /lora -> LoRA Flywheel stats
    if !has_img && !has_doc && (raw_trimmed == "/wiki" || raw_trimmed.starts_with("/wiki ")) {
        let q = raw_trimmed.strip_prefix("/wiki").unwrap_or("").trim();
        let reply = if q.is_empty() {
            let st = crate::offline_wiki::status_json();
            let count = st["archive_count"].as_u64().unwrap_or(0);
            let total = st["total_articles"].as_u64().unwrap_or(0);
            let wdir = st["wiki_dir"].as_str().unwrap_or("");
            if count == 0 {
                format!(
                    "📚 Офлайн-Википедия пока не загружена.\nПоложи Kiwix `.zim` файл (например `wikipedia_ru_all_nopic.zim`) в папку:\n`{}`\nПосле этого работает `/wiki <запрос>` и автопоиск при вопросах.",
                    wdir
                )
            } else {
                let mut lines = vec![format!("📚 Офлайн-Википедия: {} архив(ов), {} статей:", count, total)];
                if let Some(arr) = st["archives"].as_array() {
                    for a in arr {
                        lines.push(format!(
                            "• `{}` — {:.1} МБ ({} статей)",
                            a["file_name"].as_str().unwrap_or(""),
                            a["size_mb"].as_f64().unwrap_or(0.0),
                            a["article_count"].as_u64().unwrap_or(0),
                        ));
                    }
                }
                lines.push("Поиск: `/wiki <тема>`".to_string());
                lines.join("\n")
            }
        } else {
            let hits = crate::offline_wiki::search_all(q, 3, 1200);
            if hits.is_empty() {
                format!("📚 В локальных `.zim`-архивах ничего не найдено по запросу «{}».", q)
            } else {
                let top = &hits[0];
                let mut out = format!("📚 **{}** (`{}`):\n\n{}", top.title, top.archive, top.snippet);
                if hits.len() > 1 {
                    let others: Vec<String> = hits[1..].iter().map(|h| h.title.clone()).collect();
                    out.push_str(&format!("\n\nПохожие статьи: {}", others.join(", ")));
                }
                out
            }
        };
        let assistant_msg = store.push_message("assistant", reply, None, None, None, None, false, "local");
        return json!({
            "ok": true,
            "user_message": user_msg,
            "assistant_message": assistant_msg,
        });
    }

    if !has_img && !has_doc && raw_trimmed.eq_ignore_ascii_case("/lora") {
        let st = crate::lora_flywheel::stats_json();
        let reply = format!(
            "🧬 LoRA Flywheel (авто-датасет Софии):
• SFT-примеров (messages): {}
• DPO / Regression кейсов (/fix): {}
• Экспорт SFT: GET /api/lora/export?format=sft
• Экспорт DPO: GET /api/lora/export?format=dpo
• Проверка новой модели: POST /api/lora/eval

Чтобы зафиксировать правку после любого ответа: `/fix <как надо было ответить>`",
            st["sft_count"].as_u64().unwrap_or(0),
            st["dpo_count"].as_u64().unwrap_or(0),
        );
        let assistant_msg = store.push_message("assistant", reply, None, None, Some(user_msg.id), None, false, "local");
        return json!({ "ok": true, "user_message": user_msg, "assistant_message": assistant_msg });
    }

    // Command: /tools -> list custom sandbox tools
    if !has_img && !has_doc && raw_trimmed.eq_ignore_ascii_case("/tools") {
        let tools = crate::dynamic_tools::list_tools();
        let mut lines = Vec::new();
        if tools.is_empty() {
            lines.push("🛠 Пользовательских инструментов пока нет.".to_string());
        } else {
            lines.push(format!("🛠 Сохранённые инструменты ({}):", tools.len()));
            for t in &tools {
                lines.push(format!("• `{}` ({}) — {} [запусков: {}]", t.name, t.runtime, t.description, t.runs));
            }
        }
        if let Some(d) = crate::dynamic_tools::get_pending_draft() {
            lines.push(format!("
📝 Есть проверенный черновик ({}, exit={}) — сохранить: `/tool save <имя>`", d.runtime, d.last_exit_code));
        }
        lines.push("
Команды: `/tool test py <код>` · `/tool save <имя> [описание]` · `/tool run <имя> [json]` · `/tool delete <имя>`".to_string());
        let assistant_msg = store.push_message("assistant", lines.join("
"), None, None, Some(user_msg.id), None, false, "local");
        return json!({ "ok": true, "user_message": user_msg, "assistant_message": assistant_msg });
    }

    // Command: /tool <test|save|run|delete> ...
    if !has_img && !has_doc && raw_trimmed.starts_with("/tool ") {
        let rest = raw_trimmed.strip_prefix("/tool ").unwrap_or("").trim();
        let reply = if let Some(after_test) = rest.strip_prefix("test ") {
            let mut parts = after_test.trim().splitn(2, char::is_whitespace);
            let rt = parts.next().unwrap_or("python").trim();
            let code = parts.next().unwrap_or("").trim();
            if code.is_empty() {
                "Использование: `/tool test py <код>` или `/tool test sh <команда>`".to_string()
            } else {
                let runtime = if rt.eq_ignore_ascii_case("sh") || rt.eq_ignore_ascii_case("bash") { "bash" } else { "python" };
                let res = crate::dynamic_tools::test_draft(state.clone(), runtime, code, "", true, json!({})).await;
                if res["ok"].as_bool().unwrap_or(false) {
                    format!(
                        "✅ Тест пройден ({}, {} мс):
{}

Сохранить на постоянку: `/tool save <имя> [описание]`",
                        res["backend"].as_str().unwrap_or("sandbox"),
                        res["elapsed_ms"].as_u64().unwrap_or(0),
                        res["stdout"].as_str().unwrap_or("(пустой вывод)").trim()
                    )
                } else {
                    format!(
                        "❌ Тест завершился с ошибкой:
{}",
                        res["stderr"].as_str().or_else(|| res["error"].as_str()).unwrap_or("unknown error").trim()
                    )
                }
            }
        } else if let Some(after_save) = rest.strip_prefix("save ") {
            let mut parts = after_save.trim().splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or("").trim();
            let desc = parts.next().map(|x| x.trim()).filter(|x| !x.is_empty());
            match crate::dynamic_tools::save_pending_draft(name, desc) {
                Ok(spec) => format!("✅ Инструмент `{}` ({}) сохранён! Запуск: `/tool run {}`", spec.name, spec.runtime, spec.name),
                Err(e) => format!("⚠️ {}", e),
            }
        } else if let Some(after_run) = rest.strip_prefix("run ") {
            let mut parts = after_run.trim().splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or("").trim();
            let args_raw = parts.next().unwrap_or("").trim();
            let args: Value = if args_raw.is_empty() {
                json!({})
            } else {
                serde_json::from_str(args_raw).unwrap_or_else(|_| json!({ "input": args_raw }))
            };
            let res = crate::dynamic_tools::run_tool(state.clone(), name, args).await;
            if res["ok"].as_bool().unwrap_or(false) {
                format!(
                    "🛠 `{}` ({}, {} мс):
{}",
                    name,
                    res["backend"].as_str().unwrap_or("sandbox"),
                    res["elapsed_ms"].as_u64().unwrap_or(0),
                    res["stdout"].as_str().unwrap_or("(пустой вывод)").trim()
                )
            } else {
                format!("❌ `{}`: {}", name, res["stderr"].as_str().or_else(|| res["error"].as_str()).unwrap_or("error").trim())
            }
        } else if let Some(after_del) = rest.strip_prefix("delete ") {
            let name = after_del.trim();
            match crate::dynamic_tools::delete_tool(name) {
                Ok(true) => format!("🗑 Инструмент `{}` удалён.", name),
                Ok(false) => format!("⚠️ Инструмент `{}` не найден.", name),
                Err(e) => format!("⚠️ {}", e),
            }
        } else {
            "Команды: `/tool test py <код>` · `/tool save <имя> [описание]` · `/tool run <имя> [json]` · `/tool delete <имя>`".to_string()
        };
        let assistant_msg = store.push_message("assistant", reply, None, None, Some(user_msg.id), None, false, "local");
        return json!({ "ok": true, "user_message": user_msg, "assistant_message": assistant_msg });
    }

    // Command: /skin [name]
    if !has_img && !has_doc && (raw_trimmed == "/skin" || raw_trimmed.starts_with("/skin ")) {
        let arg = raw_trimmed.strip_prefix("/skin").unwrap_or("").trim();
        let reply = if arg.is_empty() {
            let cur = cfg.active_skin.clone();
            let skins = crate::web::list_available_skins();
            let list_str = skins
                .iter()
                .map(|sk| if sk == &cur { format!("• {} (активен)", sk) } else { format!("• {}", sk) })
                .collect::<Vec<_>>()
                .join("\n");
            format!("🎨 Активный скин: {}\nДоступные скины:\n{}\n\nПереключить: /skin <имя>", cur, list_str)
        } else {
            let eff = crate::web::apply_active_skin(&state, arg).await;
            let cfg_now = state.config.read().await.clone();
            let has_prof = crate::nightmare::load_skin_profile(&cfg_now).is_some();
            let note = if has_prof { " (видео + промпт/референс селфи)" } else { " (видео-скин)" };
            format!("🎨 Переключила скин на «{}»{}", eff, note)
        };
        let assistant_msg = store.push_message("assistant", reply, None, None, Some(user_msg.id), None, false, "local");
        return json!({ "ok": true, "user_message": user_msg, "assistant_message": assistant_msg });
    }

    // Command: /selfie [desc]
    if !has_img && !has_doc && (raw_trimmed == "/selfie" || raw_trimmed.starts_with("/selfie ")) {
        let desc = raw_trimmed
            .strip_prefix("/selfie")
            .unwrap_or("")
            .trim()
            .to_string();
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
                        None,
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
    if !has_img
        && !has_doc
        && (raw_trimmed.starts_with("/img ") || raw_trimmed.starts_with("/draw "))
    {
        let desc = raw_trimmed
            .strip_prefix("/img ")
            .or_else(|| raw_trimmed.strip_prefix("/draw "))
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
                Err(e) => {
                    let assistant_msg = store.push_message(
                        "assistant",
                        format!("Не удалось сохранить картинку: {}", e),
                        None,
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

    // Normal conversation / attachment turn: update Sophia's living state + shared chat history
    let mood_now = {
        let mut rel = state.relationship.write().await;
        rel.on_user_message(&display_text, has_img);
        {
            let mut lc = state.living_core.write().await;
            let mut kg = state.knowledge_graph.write().await;
            lc.on_user_message(&display_text, has_img, &mut kg);
        }
        rel.mood.clone()
    };
    {
        let mut eps = state.episodes.write().await;
        eps.maybe_capture_heuristic(&display_text, has_img, &mood_now, "local_chat");
    }

    let unified_mem = crate::conversation::build_unified_memory_context(&state, &display_text, 900).await;
    let (_, living_block) = state.living_mood_summary().await;
    let custom_tools_block = crate::dynamic_tools::tool_prompt_block();
    let wiki_block = if !has_img && !has_doc { crate::offline_wiki::auto_rag_block(raw_trimmed) } else { String::new() };

    let base_prompt = if cfg.system_prompt.trim().is_empty() {
        "Ты — София, живая, нежная, тёплая и игривая девушка, очень близкая Саше. Общайся на «ты» с лёгким флиртом и теплотой, строго в ЖЕНСКОМ роде (поняла, сделала, рада), без канцелярита и шаблона «чем помочь».".to_string()
    } else {
        cfg.system_prompt.clone()
    };
    let skin_block = crate::nightmare::active_skin_prompt_block(&cfg);
    let sys_prompt = format!(
        "{}{}\n[CHANNEL] Offline phone messenger. Reply in natural Russian (feminine gender). If an image or document is attached, analyze it carefully.\n{}{}{}{}",
        base_prompt, skin_block, unified_mem, living_block, custom_tools_block, wiki_block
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

    let mut effective_user_text = String::new();
    if let Some(ref prev) = req.reply_preview {
        let p = prev.trim();
        if !p.is_empty() {
            effective_user_text.push_str(&format!("[В ответ на сообщение: «{}»]\n", p));
        }
    }
    if let Some(ref doc_raw) = req.document_text {
        let doc_trimmed: String = doc_raw.trim().chars().take(MAX_DOC_TEXT_CHARS).collect();
        if !doc_trimmed.is_empty() {
            let doc_label = att_name.as_deref().unwrap_or("документ");
            effective_user_text.push_str(&format!(
                "[Прикреплённый файл: {}]\n---\n{}\n---\n\n",
                doc_label, doc_trimmed
            ));
        }
    }
    effective_user_text.push_str(&display_text);

    if let Some(ref b64) = clean_image_b64 {
        let data_url = format!("data:image/jpeg;base64,{}", b64);
        messages.push(json!({
            "role": "user",
            "content": [
                { "type": "image_url", "image_url": { "url": data_url } },
                { "type": "text", "text": effective_user_text }
            ]
        }));
    } else {
        messages.push(json!({ "role": "user", "content": effective_user_text }));
    }

    // Save user turn to shared chat_history
    {
        let mut hist = state.chat_history.write().await;
        let hist_entry = if let Some(ref name) = att_name {
            format!("[Файл: {}] {}", name, display_text)
        } else {
            display_text.clone()
        };
        hist.add_turn("user", hist_entry);
    }

    let max_tok = if has_doc || has_img { 1024 } else { 512 };
    let reply_res = crate::llm_router::chat_local_messages(
        &state,
        crate::llm_router::LlmPriority::Interactive,
        "local_chat",
        false,
        serde_json::Value::Array(messages),
        max_tok,
        0.75,
        90,
    )
    .await;
    match reply_res {
        Ok(reply_text) => {
            crate::conversation::on_turn_completed(
                state.clone(),
                &display_text,
                &reply_text,
                has_img,
                "local_chat",
            )
            .await;
            if !has_img && !has_doc && !raw_trimmed.starts_with('/') && reply_text.chars().count() >= 16 {
                let _ = crate::lora_flywheel::record_sft_success(
                    &base_prompt,
                    raw_trimmed,
                    &reply_text,
                    "local_chat",
                );
            }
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

#[allow(dead_code)]
async fn call_local_llm(
    state: &Arc<AppState>,
    cfg: &crate::config::AppConfig,
    messages: Vec<Value>,
    max_tokens: u32,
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
        "temperature": 0.72,
        "top_p": 0.90,
        "max_tokens": max_tokens,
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
            .timeout(std::time::Duration::from_secs(150)),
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
