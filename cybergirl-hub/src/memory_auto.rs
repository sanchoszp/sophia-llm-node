use std::sync::Arc;
use serde_json::Value;
use tracing::{info, warn};

use crate::llm_router::{chat_local_json_schema, LlmPriority};
use crate::state::AppState;

/// Extracts 0-2 enduring new facts + 1 short diary line from a finished conversation
/// using 100% local Gemma E4B (:8770) at Background priority, saving into SQLite MemoryDb
/// (and keeping legacy JSON stores in sync).
pub async fn extract_and_save_memories(state: Arc<AppState>, transcript: Vec<String>) {
    if transcript.len() < 2 {
        return;
    }

    let auto_enabled = state.config.read().await.auto_memory_enabled;
    if !auto_enabled {
        return;
    }

    let conv_text = transcript.join("\n");
    let existing = state.memory_db.search_hybrid(&conv_text, 6, Some("fact"));
    let existing_block = if existing.is_empty() {
        "Нет похожих фактов.".to_string()
    } else {
        existing
            .iter()
            .map(|f| format!("- [{}] {}", f.entity, f.content))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let sys = "Ты — модуль долгосрочной памяти Софии. Возвращай ТОЛЬКО валидный JSON без пояснений и без Markdown.";
    let prompt = format!(
        "Проанализируй фрагмент диалога Саши и Софии.\n\
         Верни строго JSON: {{\"facts\":[{{\"entity\":\"короткий_ключ\",\"fact\":\"долгосрочный факт\"}}],\"diary\":\"короткая фраза до 100 символов\"}}.\n\
         Правила:\n\
         - В facts добавляй 0..2 действительно важных факта (проекты, железо, предпочтения, планы, люди). Игнорируй приветствия, разовую еду, погоду и дубликаты.\n\
         - В diary — 1 живая фраза о чём говорили (или пустая строка, если разговор ни о чём).\n\n\
         Похожие факты в базе:\n{}\n\n\
         Диалог:\n{}",
        existing_block, conv_text
    );

    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "facts": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "entity": { "type": "string" },
                        "fact": { "type": "string" }
                    },
                    "required": ["entity", "fact"],
                    "additionalProperties": false
                }
            },
            "diary": { "type": "string" }
        },
        "required": ["facts", "diary"],
        "additionalProperties": false
    });
    let raw = match chat_local_json_schema(
        &state,
        LlmPriority::Background,
        "mem_extract",
        sys,
        &prompt,
        220,
        0.1,
        25,
        schema,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            if !e.contains("busy") {
                warn!("Auto-memory local Gemma error: {}", e);
            }
            return;
        }
    };

    let cleaned = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let json_slice = if let (Some(a), Some(b)) = (cleaned.find('{'), cleaned.rfind('}')) {
        if b >= a { &cleaned[a..=b] } else { cleaned }
    } else {
        cleaned
    };

    let Ok(parsed) = serde_json::from_str::<Value>(json_slice) else {
        return;
    };

    let mut saved_facts = 0usize;
    if let Some(arr) = parsed.get("facts").and_then(|v| v.as_array()) {
        for item in arr.iter().take(2) {
            let (entity, fact) = if let Some(s) = item.as_str() {
                ("", s.trim())
            } else {
                (
                    item.get("entity").and_then(|x| x.as_str()).unwrap_or("").trim(),
                    item.get("fact").and_then(|x| x.as_str()).unwrap_or("").trim(),
                )
            };
            if fact.chars().count() < 6 {
                continue;
            }
            state
                .memory_db
                .upsert_memory("fact", entity, fact, "", 0.85, "local_auto_memory");

            saved_facts += 1;
        }
    }

    if let Some(diary_line) = parsed.get("diary").and_then(|v| v.as_str()) {
        let dl = diary_line.trim();
        if dl.chars().count() >= 10 {
            state
                .memory_db
                .upsert_memory("diary", "", dl, "", 0.6, "local_auto_memory");
            let mut diary = state.diary.write().await;
            diary.add(dl.to_string());
        }
    }

    if saved_facts > 0 {
        info!("Auto-memory (local Gemma): saved {} fact(s) into SQLite MemoryDb", saved_facts);
    }
}
