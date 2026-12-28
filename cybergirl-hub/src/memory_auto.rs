use std::sync::Arc;
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::state::AppState;

/// Extracts 0-2 enduring new facts from a finished voice conversation using Gemini 3.5 Flash Lite
/// (or any configured lightweight model) and saves them to memory.json.
pub async fn extract_and_save_memories(state: Arc<AppState>, transcript: Vec<String>) {
    if transcript.len() < 2 {
        return;
    }

    let cfg = state.config.read().await.clone();
    if !cfg.auto_memory_enabled || cfg.gemini_api_key.trim().is_empty() {
        return;
    }

    let model = if cfg.auto_memory_model.trim().is_empty() {
        "gemini-3.5-flash-lite".to_string()
    } else {
        cfg.auto_memory_model.trim().to_string()
    };

    let existing_facts: Vec<String> = {
        let mem = state.memory.read().await;
        mem.active_facts().into_iter().map(|f| f.fact.clone()).collect()
    };

    let existing_block = if existing_facts.is_empty() {
        "Нет сохранённых фактов.".to_string()
    } else {
        existing_facts
            .iter()
            .map(|f| format!("- {}", f))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let conv_text = transcript.join("\n");
    let prompt = format!(
        "Проанализируй диалог пользователя с ассистентом Софией.\n\
         Верни СТРОГО JSON-объект вида {{\"facts\": [...], \"diary\": \"...\"}}:\n\
         1) \"facts\" — массив из 0..2 объектов {{\"entity\":\"короткий_ключ_темы\",\"fact\":\"долгосрочный факт\"}} (если факт обновляет старый статус по той же теме, укажи тот же entity; СТРОГО без разовой еды, усталости, погоды и приветствий).\n\
         2) \"diary\" — 1 короткая живая фраза (до 110 символов) для дневника дня: о чём именно вы только что говорили или что сделали (или пустая строка, если это был пустой тест).\n\n\
         Уже сохранённые факты:\n{}\n\n\
         Диалог:\n{}",
        existing_block, conv_text
    );

    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
        model,
        cfg.gemini_api_key.trim()
    );

    let body = json!({
        "contents": [{ "role": "user", "parts": [{ "text": prompt }] }],
        "generationConfig": {
            "temperature": 0.1,
            "responseMimeType": "application/json"
        }
    });

    let resp = match state
        .http_ext
        .post(&url)
        .timeout(std::time::Duration::from_secs(20))
        .json(&body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            warn!("Auto-memory request failed: {}", e);
            return;
        }
    };

    let Ok(val) = resp.json::<Value>().await else {
        return;
    };

    let Some(raw_text) = val
        .pointer("/candidates/0/content/parts/0/text")
        .and_then(|v| v.as_str())
    else {
        return;
    };

    // Parse JSON array (strip markdown fences if model included them)
    let cleaned = raw_text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    let parsed_val: Value = match serde_json::from_str::<Value>(cleaned) {
        Ok(v) => v,
        Err(_) => return,
    };

    let facts: Vec<(String, Option<String>)> = if let Some(arr) = parsed_val.get("facts").and_then(|v| v.as_array()) {
        arr.iter()
            .filter_map(|x| {
                if let Some(s) = x.as_str() {
                    Some((s.to_string(), None))
                } else if let Some(f) = x.get("fact").and_then(|v| v.as_str()) {
                    let ent = x.get("entity").and_then(|v| v.as_str()).map(|s| s.to_string());
                    Some((f.to_string(), ent))
                } else {
                    None
                }
            })
            .collect()
    } else if let Some(arr) = parsed_val.as_array() {
        arr.iter().filter_map(|x| x.as_str().map(|s| (s.to_string(), None))).collect()
    } else {
        Vec::new()
    };

    if let Some(diary_line) = parsed_val.get("diary").and_then(|v| v.as_str()) {
        let dl = diary_line.trim();
        if dl.len() >= 6 {
            state.diary.write().await.add(dl.to_string());
            state.push_log("system", format!("Дневник: {}", dl)).await;
        }
    }

    let mut added = Vec::new();
    {
        let mut mem = state.memory.write().await;
        for (f, ent) in facts.into_iter().take(2) {
            let trimmed = f.trim();
            if trimmed.len() < 4 || trimmed.len() > 200 || crate::living_core::is_ephemeral_memory_fact(trimmed) {
                continue;
            }
            let lower = trimmed.to_lowercase();
            let dup = mem
                .active_facts()
                .iter()
                .any(|ex| ex.fact.to_lowercase() == lower);
            if !dup {
                mem.add_bitemporal(trimmed.to_string(), ent);
                added.push(trimmed.to_string());
            }
        }
    }

    if !added.is_empty() {
        info!("Auto-memory ({}) saved {} fact(s): {:?}", model, added.len(), added);
        state
            .push_log("system", format!("Авто-память (+{}): {}", added.len(), added.join("; ")))
            .await;
    }
}
