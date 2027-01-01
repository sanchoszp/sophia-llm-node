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
    had_photo: bool,
    source: &str,
) {
    // 1. Update relationship state
    let mood_now = {
        let mut rel = state.relationship.write().await;
        rel.on_user_message(user_text, had_photo);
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

    // 3. Spawn background local Gemma fact/diary extraction (yields automatically if chat is active)
    if u_clean.chars().count() >= 14 && assistant_reply.trim().chars().count() >= 10 {
        let transcript = vec![
            format!("Саша: {}", u_clean.chars().take(360).collect::<String>()),
            format!(
                "София: {}",
                assistant_reply.trim().chars().take(360).collect::<String>()
            ),
        ];
        tokio::spawn(async move {
            // Brief settle delay so immediate follow-up messages are never blocked
            tokio::time::sleep(std::time::Duration::from_secs(16)).await;
            crate::memory_auto::extract_and_save_memories(state, transcript).await;
        });
    }
}
