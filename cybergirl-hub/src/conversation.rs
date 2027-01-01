use std::sync::Arc;

use crate::state::AppState;

/// Unified Conversation Engine shared by Telegram and Local Chat.
/// Builds a compact, deduplicated memory context tailored for local Gemma E4B
/// and runs consistent post-turn memory persistence (100% local, zero cloud calls).
pub async fn build_unified_memory_context(
    state: &Arc<AppState>,
    user_query: &str,
    max_chars: usize,
) -> String {
    let mem_block = state.memory_db.as_prompt_block(user_query, max_chars);
    let vibe_line = {
        let rel = state.relationship.read().await;
        format!("Настрой общения: {}", rel.vibe_label_ru())
    };
    if mem_block.is_empty() {
        vibe_line
    } else {
        format!("{}\n{}", mem_block, vibe_line)
    }
}

/// Shared post-turn hook called after every completed user<->Sophia turn (Telegram or Local Chat).
/// Persists heuristic episode immediately into SQLite MemoryDb and schedules async local Gemma
/// fact extraction at Background priority (never blocks foreground chat).
pub async fn on_turn_completed(
    state: Arc<AppState>,
    user_text: &str,
    assistant_reply: &str,
    _had_photo: bool,
    source: &str,
) {
    // 1. Read current relationship mood (callers already invoked rel.on_user_message before replying)
    let mood_now = {
        let rel = state.relationship.read().await;
        rel.vibe_label_ru().to_string()
    };

    // 2. Capture meaningful turn as lightweight episode in SQLite MemoryDb
    let u_clean = user_text.trim();
    if u_clean.chars().count() >= 18 {
        let snippet: String = u_clean.chars().take(150).collect();
        state.memory_db.upsert_memory(
            "episode",
            "",
            &format!("Саша: {}", snippet),
            &mood_now,
            0.55,
            source,
        );
    }

    // 3. Spawn background local Gemma workers (yield automatically if user is actively chatting):
    //    (a) SymFSM Metacognition -> updates Прогнозы (pending_prediction), Критик, Скрытая мысль, Self-Arch rules
    //    (b) Failed Lesson recorder (Грабли) when user reports something failed
    //    (c) Auto-memory extraction -> SQLite MemoryDb
    if u_clean.chars().count() >= 8 {
        let u_owned = u_clean.to_string();
        let a_owned = assistant_reply.trim().to_string();
        let src_owned = source.to_string();
        tokio::spawn(async move {
            // Settle delay so immediate follow-up messages get 100% GPU priority
            tokio::time::sleep(std::time::Duration::from_secs(16)).await;
            let _ = crate::living_core::run_symfsm_metacognition(&state, &u_owned).await;
            if src_owned != "telegram" {
                // telegram.rs already triggers maybe_record_failed_lesson; run it for local_chat too
                crate::living_core::maybe_record_failed_lesson(state.clone(), &u_owned).await;
            }
            if u_owned.chars().count() >= 14 && a_owned.chars().count() >= 10 {
                let transcript = vec![
                    format!("Саша: {}", u_owned.chars().take(360).collect::<String>()),
                    format!("София: {}", a_owned.chars().take(360).collect::<String>()),
                ];
                crate::memory_auto::extract_and_save_memories(state, transcript).await;
            }
        });
    }
}
