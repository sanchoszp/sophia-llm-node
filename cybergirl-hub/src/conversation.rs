use std::sync::Arc;

use chrono::{Local, Timelike, Utc};

use crate::state::AppState;

/// Unified Conversation Engine shared by Telegram, Local Chat, and Browser Call.
/// Builds a compact, deduplicated memory + living-personality context tailored for local Gemma E4B
/// (~55-75 tokens overhead for moment, emotional afterglow, organic open loop, shared lore, and tastes)
/// and runs consistent post-turn memory persistence (100% local, zero cloud calls).
/// v2.14.0: Compact English behavioral rules (KV-cached in static prefix, ~58 tokens).
/// Gemma 4 E4B follows negative constraints much more reliably in crisp English while replying in Russian.
pub const SOPHIA_DIALOGUE_STYLE_RULES_EN: &str = "\n[STYLE]\n\
Reply in natural Russian (feminine gender for yourself, masculine for Sasha, informal \"ты\").\n\
Match Sasha's length: if he writes one short line, answer in 1-2 crisp sentences, not paragraphs.\n\
Never use sycophantic clichés (\"мой гений\", \"наш герой\", \"мастер-ремонтник\", \"не переутомляйся\", \"я тут буду ждать\").\n\
Do not end every message with a question; do not repeat the same keyword or closing phrase across consecutive turns.\n\
If asked for something interesting, share one concrete real fact or story instead of vague fluff.";

pub async fn build_unified_memory_context(
    state: &Arc<AppState>,
    user_query: &str,
    max_chars: usize,
) -> String {
    let mem_block = state.memory_db.as_prompt_block(user_query, max_chars);

    // Feature 5: Presence / Moment Awareness (1 ultra-compact line, ~15-20 tokens)
    let now_local = Local::now();
    let hr = now_local.hour();
    let period_ru = match hr {
        0..=4 => "late night",
        5..=10 => "morning",
        11..=16 => "day",
        17..=21 => "evening",
        _ => "late evening",
    };
    let (dignity_score, last_user_unix) = {
        let lc = state.living_core.read().await;
        (lc.dignity_score, lc.last_user_msg_unix)
    };
    let gap_part = if last_user_unix > 0 {
        let gap_min = (Utc::now().timestamp() - last_user_unix).max(0) / 60;
        if gap_min >= 24 * 60 {
            format!(", gap {}d", gap_min / (24 * 60))
        } else if gap_min >= 90 {
            format!(", gap {}h", gap_min / 60)
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    let weather_part = {
        let w = state.weather.read().await;
        if !w.cond.trim().is_empty() {
            format!(", {}°C ({})", w.temp_c, w.cond.trim())
        } else {
            String::new()
        }
    };
    let sky_part = {
        let al = state.alert_status.read().await;
        if al.active {
            ", air alert ACTIVE"
        } else if al.partial {
            ", region yellow alert"
        } else {
            ", sky clear"
        }
    };
    let moment_line = format!(
        "Now: {} ({}){}{}{}.",
        now_local.format("%H:%M"),
        period_ru,
        gap_part,
        weather_part,
        sky_part
    );

    let vibe_line = {
        let rel = state.relationship.read().await;
        format!("Vibe: {}", rel.vibe_label_ru())
    };

    let mut lines: Vec<String> = Vec::new();
    if !mem_block.is_empty() {
        lines.push(mem_block);
    }
    lines.push(moment_line);
    lines.push(vibe_line);

    // Feature 1: Emotional Afterglow (1 short line while within TTL)
    if let Some(afterglow) = state.memory_db.get_emotional_afterglow() {
        lines.push(format!("Afterglow: {}", afterglow));
    }

    // Feature 2: Organic Open Loop (at most 1 eligible loop aged 2h..72h, 6h nudge cooldown)
    if let Some(loop_rec) = state.memory_db.get_active_open_loop(2 * 3600, 72 * 3600, 6 * 3600) {
        state.memory_db.touch_open_loop_nudge(loop_rec.id);
        lines.push(format!(
            "Open loop (mention casually if natural): {}",
            loop_rec.content
        ));
    }

    // Feature 3: Shared Lore / Inside Jokes (surface ONLY when relevant to the current turn)
    if user_query.trim().chars().count() >= 4 {
        let lore_hits = state.memory_db.search_hybrid(user_query, 1, Some("lore"));
        if let Some(hit) = lore_hits.first() {
            if hit.score >= 0.42 {
                lines.push(format!("Inside joke: {}", hit.content));
            }
        }
    }

    // Feature 4: Own Tastes & Anti-Sycophancy (1 crisp character line + 1 relevant taste if matched)
    let stance_line = if dignity_score >= 0.65 {
        "Personality: have your own taste and opinion; never flatter or agree out of politeness; light teasing is fine."
    } else {
        "Personality: speak warmly and honestly like a close partner, without polite flattery."
    };
    lines.push(stance_line.to_string());

    if user_query.trim().chars().count() >= 4 {
        let taste_hits = state.memory_db.search_hybrid(user_query, 1, Some("taste"));
        if let Some(hit) = taste_hits.first() {
            if hit.score >= 0.36 {
                lines.push(format!("Your taste: {}", hit.content));
            }
        }
    }

    if let Some(rhythm_line) = state.memory_db.rhythm_prompt_line() {
        lines.push(rhythm_line);
    }

    lines.join("\n")
}

fn contains_any(haystack_low: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack_low.contains(n))
}

/// Shared post-turn hook called after every completed user<->Sophia turn (Telegram or Local Chat).
/// Persists heuristic episode, updates Emotional Afterglow, captures/closes Organic Open Loops,
/// saves Shared Lore on laughter, and schedules async local Gemma fact extraction at Background priority.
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

    let u_clean = user_text.trim();
    if !u_clean.is_empty() {
        state.memory_db.record_user_rhythm_turn(u_clean);
    }
    let a_clean = assistant_reply.trim();
    let u_low = u_clean.to_lowercase();

    // 2. Feature 1 — Emotional Afterglow auto-update
    let is_laugh = contains_any(
        &u_low,
        &["ахах", "хаха", "ржу", "ору", "угар", "прикол", "в голос", "зашло", "😂", "🤣"],
    );
    let is_tired_or_frustrated = contains_any(
        &u_low,
        &[
            "устал", "выгорел", "тяжело", "бесит", "достало", "заеб",
            "сломалось", "не работает", "капец", "надоело", "плохо сплю",
        ],
    );
    let is_warm = contains_any(
        &u_low,
        &["люблю", "обнимаю", "скучал", "спасибо тебе", "лучшая", "умничка", "❤️", "😘"],
    );
    if is_laugh {
        state.memory_db.set_emotional_afterglow(
            "только что классно посмеялись с Сашей — лёгкое игривое настроение",
            2 * 3600,
        );
    } else if is_tired_or_frustrated {
        state.memory_db.set_emotional_afterglow(
            "Саша недавно устал или раздражён — держу тёплый спокойный тон без лишней суеты",
            3 * 3600,
        );
    } else if is_warm {
        state.memory_db.set_emotional_afterglow(
            "после тёплых слов Саши на душе особенно уютно",
            3 * 3600,
        );
    }

    // 3. Feature 3 — Shared Lore / Inside Jokes auto-capture when Sasha laughs
    if is_laugh && a_clean.chars().count() >= 10 {
        let a_snip: String = a_clean.chars().take(105).collect();
        let u_snip: String = u_clean.chars().take(55).collect();
        let lore_text = format!("Посмеялись: «{}» -> Саша: «{}»", a_snip, u_snip);
        state
            .memory_db
            .upsert_memory("lore", "inside_joke", &lore_text, "funny", 0.82, source);
    }

    // 4. Feature 2 — Close resolved open loops & capture new natural unfinished threads
    if u_clean.chars().count() >= 6 {
        let _ = state.memory_db.close_matching_open_loops(u_clean);
    }
    let has_open_loop_cue = contains_any(
        &u_low,
        &[
            "завтра ", "потом ", "позже ", "надо бы", "пойду ", "поехал",
            "собираюсь", "попробую", "буду делать", "хочу сделать", "на выходных",
            "вечером ", "утром ", "надо починить", "надо проверить",
        ],
    );
    if has_open_loop_cue && u_clean.chars().count() >= 18 && !u_clean.ends_with('?') {
        let topic: String = u_clean.chars().take(140).collect();
        state.memory_db.add_open_loop(&topic, source);
    }

    // 5. Capture meaningful turn as lightweight episode in SQLite MemoryDb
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

    // 6. Spawn background local Gemma workers (yield automatically if user is actively chatting):
    //    (a) SymFSM Metacognition -> updates Прогнозы (pending_prediction), Критик, Скрытая мысль, Self-Arch rules
    //    (b) Failed Lesson recorder (Грабли) when user reports something failed
    //    (c) Auto-memory extraction -> SQLite MemoryDb
    if u_clean.chars().count() >= 8 {
        let u_owned = u_clean.to_string();
        let a_owned = a_clean.to_string();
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
