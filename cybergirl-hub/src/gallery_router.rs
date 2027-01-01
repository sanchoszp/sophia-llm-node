//! v53.255: Extracted Gallery LLM Context Packer, Intent Classifier, Memory-Tier Router,
//! Tool Selector & System-1 Fast-Path (decomposed out of src/telegram.rs).

use crate::state::AppState;
use serde_json::Value;
use tracing::info;
use std::sync::Arc;

#[allow(dead_code)]
pub(crate) fn dedup_dynamic_context(raw: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut seen_exact: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut seen_word_sets: Vec<std::collections::HashSet<String>> = Vec::new();
    let mut prev_blank = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !prev_blank && !out_lines.is_empty() {
                out_lines.push(String::new());
                prev_blank = true;
            }
            continue;
        }
        prev_blank = false;

        // Always keep section headers and short status/time lines untouched
        if trimmed.starts_with('[')
            || trimmed.starts_with("Время:")
            || trimmed.starts_with("Тревога")
            || trimmed.starts_with("Time:")
            || trimmed.starts_with("AirAlert")
            || trimmed.chars().count() < 18
        {
            out_lines.push(trimmed.to_string());
            continue;
        }

        let norm_body = trimmed
            .trim_start_matches(['-', '•', '*', ' '])
            .to_lowercase();
        if !seen_exact.insert(norm_body.clone()) {
            continue;
        }

        let words: std::collections::HashSet<String> = norm_body
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .map(|w| w.to_string())
            .collect();

        if words.len() >= 4 {
            let is_dup = seen_word_sets.iter().any(|prev| {
                let overlap = words.iter().filter(|w| prev.contains(*w)).count();
                overlap * 100 >= words.len() * 75
            });
            if is_dup {
                continue;
            }
            seen_word_sets.push(words);
        }

        out_lines.push(trimmed.to_string());
    }

    // Trim trailing blank line
    while out_lines.last().map(|s| s.is_empty()).unwrap_or(false) {
        out_lines.pop();
    }
    out_lines.join("\n")
}

/// v53.209: Lightweight zero-LLM turn intent classifier for Context Packing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TurnIntent {
    Action,
    Technical,
    Support,
    Explain,
    Casual,
}

/// v53.217: Auto-enable short thinking (budget 320) only on analytical/comparative questions,
/// keeping casual chat instant without KV-cache resets.
pub(crate) fn should_auto_think(latest_low: &str, intent: TurnIntent, active_tools_count: usize) -> bool {
    if active_tools_count > 0 || matches!(intent, TurnIntent::Action | TurnIntent::Support) {
        return false;
    }
    const ANALYTICAL_KWS: &[&str] = &[
        "почему", "сравни", "рассчитай", "как лучше", "объясни",
        "в чём разница", "в чем разница", "проанализируй", "стоит ли",
        "плюсы и минусы", "разбери пошагово", "какой вариант лучше",
        "что выбрать", "в чём причина", "в чем причина",
    ];
    ANALYTICAL_KWS.iter().any(|k| has_word_prefix(latest_low, k))
}

/// v53.262: Fixed Russian INT4 sampling for Gemma 4 E4B (live-verified on Ace 2 Pro GPU):
/// constant (temperature=0.50, top_p=0.80, top_k=24) with zero dynamic drift.
/// `max_tokens` stays untouched (2048) for casual chat.
pub(crate) fn gemma_sampling_params(
    _intent: TurnIntent,
    _active_tools_count: usize,
    _round: usize,
    _enable_thinking: bool,
    _did_repeat_retry: bool,
    _base_temp: f32,
) -> (f32, f32, u32) {
    (0.50, 0.80, 24)
}

pub(crate) fn classify_turn_intent(query: &str, active_tools_count: usize) -> (TurnIntent, &'static str) {
    let low = query.trim().to_lowercase();
    if low.is_empty() {
        return (TurnIntent::Casual, "");
    }

    let support_kw = [
        "устал", "болит", "грустн", "тяжел", "пережив", "стресс", "тревож",
        "скучн", "одинок", "выгор", "плохо себя", "не спится", "заебал", "достал",
    ];
    if support_kw.iter().any(|k| low.contains(k)) {
        return (
            TurnIntent::Support,
            "Warm, empathetic, human tone; no dry advice or lecturing.",
        );
    }

    let action_kw = [
        "включи", "выключи", "поставь", "сделай", "нарисуй", "селфи", "покажи",
        "проверь", "найди", "погугл", "таймер", "засеки", "напомни", "создай",
        "закрой", "запусти", "пинг", "скрин", "тише", "громче", "стоп", "пауза",
    ];
    if active_tools_count > 0 && action_kw.iter().any(|k| low.contains(k)) && !low.contains("почему") {
        return (
            TurnIntent::Action,
            "Execute accurately and briefly, no filler.",
        );
    }

    let tech_kw = [
        "код", "rust", "python", "питон", "скрипт", "сервер", "хаб", "прошивк",
        "esp32", "p4", "linux", "termux", "android", "андроид", "модел", "озу",
        "память", "проц", "npu", "gpu", "сеть", "роутер", "порт", "api", "json",
        "ошибк", "баг", "лог", "сравни", "выбрать", "стоит ли", "посчитай",
    ];
    if tech_kw.iter().any(|k| low.contains(k)) {
        return (
            TurnIntent::Technical,
            "Structured, concrete, grounded in context facts.",
        );
    }

    let explain_kw = ["почему", "зачем", "как работает", "объясни", "расскажи", "что такое", "в чём разница", "в чем разница"];
    if low.contains('?') && (low.chars().count() >= 35 || explain_kw.iter().any(|k| low.contains(k))) {
        return (
            TurnIntent::Explain,
            "Clear, direct, substantive answer.",
        );
    }

    (TurnIntent::Casual, "")
}

pub(crate) fn extract_query_stems(text: &str) -> std::collections::HashSet<String> {
    const STOP: &[&str] = &[
        "привет", "можно", "нужно", "сейчас", "просто", "очень", "которы", "чтобы",
        "когда", "будет", "этого", "можешь", "давай", "потом", "сегодн", "вчера",
        "завтра", "скажи", "покажи", "сделай", "вообще", "короче", "ладно", "знаешь",
        "думаеш", "почему", "какие", "какой", "какая", "такое", "будут", "только",
    ];
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4)
        .map(|w| w.chars().take(6).collect::<String>())
        .filter(|stem| !STOP.iter().any(|s| stem == s))
        .collect()
}

/// v53.209: Query-aware Context Packer (<1ms, zero LLM cost).
/// 1) Preserves live status / alert / unshared research lines first.
/// 2) Deduplicates facts across all memory layers (>=70% word overlap).
/// 3) Scores each fact line by stem relevance to current + previous user turn and section priority.
/// 4) Packs highest-signal lines within a strict per-tier 4K-safe char budget and strips orphan headers.
pub(crate) fn pack_gallery_context(
    raw: &str,
    current_query: &str,
    prev_user_query: &str,
    mem_tier: u8,
) -> (String, usize) {
    pack_gallery_context_for_ctx(raw, current_query, prev_user_query, mem_tier, 6144)
}

pub(crate) fn pack_gallery_context_for_ctx(
    raw: &str,
    current_query: &str,
    prev_user_query: &str,
    mem_tier: u8,
    max_context_tokens: u32,
) -> (String, usize) {
    let budget_chars: usize = if max_context_tokens <= 4096 {
        match mem_tier {
            0 => 240,
            1 => 720,
            _ => 1050,
        }
    } else {
        match mem_tier {
            0 => 300,
            1 => 920,
            _ => 1400,
        }
    };

    let cur_stems = extract_query_stems(current_query);
    let prev_stems = extract_query_stems(prev_user_query);

    struct Candidate {
        idx: usize,
        section: String,
        text: String,
        score: i32,
        pinned: bool,
    }

    let mut current_section = String::new();
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut seen_exact: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut seen_word_sets: Vec<std::collections::HashSet<String>> = Vec::new();
    let mut dropped_count: usize = 0;

    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.chars().count() <= 64 {
            current_section = trimmed.to_string();
            continue;
        }

        let is_pinned = trimmed.starts_with("Время:")
            || trimmed.starts_with("Тревога")
            || trimmed.starts_with("Time:")
            || trimmed.starts_with("AirAlert")
            || trimmed.starts_with("[SOPHIA_ACTIVITY]")
            || trimmed.contains("Текущее занятие:")
            || trimmed.contains("Фоновое исследование");

        if !is_pinned && trimmed.chars().count() >= 18 {
            let norm_body = trimmed
                .trim_start_matches(['-', '•', '*', ' '])
                .to_lowercase();
            if !seen_exact.insert(norm_body.clone()) {
                dropped_count += 1;
                continue;
            }
            let words: std::collections::HashSet<String> = norm_body
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.chars().count() >= 3)
                .map(|w| w.to_string())
                .collect();
            if words.len() >= 4 {
                let is_dup = seen_word_sets.iter().any(|prev| {
                    let overlap = words.iter().filter(|w| prev.contains(*w)).count();
                    overlap * 100 >= words.len() * 70
                });
                if is_dup {
                    dropped_count += 1;
                    continue;
                }
                seen_word_sets.push(words);
            }
        }

        let sec_low = current_section.to_lowercase();
        let mut score: i32 = if is_pinned {
            1000
        } else if sec_low.contains("памят") || sec_low.contains("граф") || sec_low.contains("факт") {
            4
        } else if sec_low.contains("горизонт") || sec_low.contains("день") || sec_low.contains("задач") || sec_low.contains("состоян") {
            3
        } else {
            2
        };

        if !is_pinned {
            let line_low = trimmed.to_lowercase();
            let cur_hits = cur_stems.iter().filter(|s| line_low.contains(s.as_str())).count().min(5) as i32;
            let prev_hits = prev_stems.iter().filter(|s| line_low.contains(s.as_str())).count().min(3) as i32;
            // On 4K NPU context, drop unrelated memory/diary filler lines when query has concrete stems
            if max_context_tokens <= 4096 && !cur_stems.is_empty() && cur_hits == 0 && prev_hits == 0 {
                dropped_count += 1;
                continue;
            }
            score += cur_hits * 12 + prev_hits * 5;
            if trimmed.chars().count() <= 140 {
                score += 1;
            }
        }

        candidates.push(Candidate {
            idx,
            section: current_section.clone(),
            text: trimmed.to_string(),
            score,
            pinned: is_pinned,
        });
    }

    // Rank by relevance score DESC, preserving original order on ties
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by(|&a, &b| {
        candidates[b]
            .score
            .cmp(&candidates[a].score)
            .then_with(|| candidates[a].idx.cmp(&candidates[b].idx))
    });

    let mut chosen = vec![false; candidates.len()];
    let mut used_chars: usize = 0;
    let mut used_sections: std::collections::HashSet<String> = std::collections::HashSet::new();

    for i in order {
        let c = &candidates[i];
        let header_cost = if !c.section.is_empty() && !used_sections.contains(&c.section) {
            c.section.chars().count() + 2
        } else {
            0
        };
        let line_cost = c.text.chars().count() + 1;
        let total_cost = header_cost + line_cost;

        if c.pinned || used_chars + total_cost <= budget_chars {
            chosen[i] = true;
            used_chars += total_cost;
            if !c.section.is_empty() {
                used_sections.insert(c.section.clone());
            }
        } else {
            dropped_count += 1;
        }
    }

    // Reconstruct in natural section order, omitting empty/orphan headers
    let mut out_lines: Vec<String> = Vec::new();
    let mut last_sec = String::new();
    for (i, c) in candidates.iter().enumerate() {
        if !chosen[i] {
            continue;
        }
        if !c.section.is_empty() && c.section != last_sec {
            if !out_lines.is_empty() {
                out_lines.push(String::new());
            }
            out_lines.push(c.section.clone());
            last_sec = c.section.clone();
        }
        out_lines.push(c.text.clone());
    }

    (out_lines.join("\n"), dropped_count)
}

/// v53.209: Safely trims an overflowing last user message by shrinking [КОНТЕКСТ] first
/// so Sasha's actual message after [СООБЩЕНИЕ САШИ — ОТВЕТЬ ИМЕННО НА ЭТО]: is NEVER truncated.
pub(crate) fn trim_last_message_preserving_user(txt: &str, max_chars: usize) -> String {
    if txt.chars().count() <= max_chars {
        return txt.to_string();
    }
    const MARKER: &str = "\n\n[СООБЩЕНИЕ САШИ — ОТВЕТЬ ИМЕННО НА ЭТО]:\n";
    if let Some(pos) = txt.find(MARKER) {
        let prefix = &txt[..pos];
        let tail = &txt[pos..];
        let tail_len = tail.chars().count();
        if tail_len + 32 < max_chars {
            let prefix_cap = max_chars.saturating_sub(tail_len + 1);
            let cut_prefix: String = prefix.chars().take(prefix_cap).collect();
            return format!("{}…{}", cut_prefix.trim_end(), tail);
        }
        // Even if the user message itself is huge, keep the marker + latest part of user message
        let tail_keep = max_chars.saturating_sub(1);
        let cut_tail: String = tail.chars().take(tail_keep).collect();
        return format!("{}…", cut_tail);
    }
    let cut: String = txt.chars().take(max_chars).collect();
    format!("{}…", cut)
}

/// Lossless compact serializer for tool JSON outputs (strips null/empty fields and JSON punctuation noise).
pub(crate) fn compact_tool_json(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_string(),
        Value::Array(arr) => {
            let mut parts: Vec<String> = Vec::new();
            let mut has_objs = false;
            for item in arr {
                if item.is_object() {
                    has_objs = true;
                }
                let s = compact_tool_json(item);
                if !s.is_empty() {
                    parts.push(s);
                }
            }
            if parts.is_empty() {
                String::new()
            } else if has_objs {
                parts
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| format!("{}) {}", i + 1, s))
                    .collect::<Vec<_>>()
                    .join("\n  ")
            } else {
                parts.join("; ")
            }
        }
        Value::Object(map) => {
            let mut parts: Vec<String> = Vec::new();
            for (k, v) in map {
                let s = compact_tool_json(v);
                if !s.is_empty() {
                    parts.push(format!("{}={}", k, s));
                }
            }
            parts.join(", ")
        }
    }
}

/// Dynamically selects only the tool schemas relevant to the current user turn (Kompact-style schema routing),
/// saving ~800-1000 tokens per casual message and cutting false tool calls on 4B local models.
/// v53.168: Query-gated memory tier classifier (<1 ms, zero LLM cost).
/// Tier 0: short phatic or pure action command (minimal context).
/// Tier 1: standard chat (compact core + only query-matched heavy blocks).
/// Tier 2: deep/personal/recall/long query (all relevant memory layers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System1Intent {
    StopMusic,
    NextTrack,
    VolumeDown,
    VolumeUp,
    LedOn,
    LedOff,
}

/// v53.169: Deterministic System-1 Fast-Path classifier (<1ms, zero LLM calls).
/// Fires ONLY on short (<= 48 chars), unambiguous device/media commands without '?'.
pub fn classify_system1_intent(text: &str) -> Option<System1Intent> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 48 || trimmed.contains('?') {
        return None;
    }
    let low = trimmed.to_lowercase();
    // Avoid false triggers on multi-clause requests or negation ("не выключай")
    if low.contains(" не ") || low.starts_with("не ") || low.contains(" а ") || low.contains(" и ") {
        return None;
    }

    let stop_exact = [
        "стоп музыка", "выключи музыку", "останови музыку", "выруби музыку",
        "музыка стоп", "пауза", "стоп трек", "хватит музыки", "тишина",
    ];
    if stop_exact.iter().any(|p| low == *p || low.starts_with(&format!("{} ", p)) || low.ends_with(&format!(" {}", p))) {
        return Some(System1Intent::StopMusic);
    }

    let next_exact = [
        "следующий трек", "переключи трек", "дальше трек", "некст", "скип",
        "следующую песню", "переключи песню", "другой трек",
    ];
    if next_exact.iter().any(|p| low == *p || low.contains(p)) {
        return Some(System1Intent::NextTrack);
    }

    let vol_down = ["тише", "сделай тише", "потише", "убавь громкость", "убавь музыку"];
    if vol_down.iter().any(|p| low == *p || low.starts_with(&format!("{} ", p)) || low.ends_with(&format!(" {}", p))) {
        return Some(System1Intent::VolumeDown);
    }

    let vol_up = ["громче", "сделай громче", "погромче", "прибавь громкость", "прибавь музыку"];
    if vol_up.iter().any(|p| low == *p || low.starts_with(&format!("{} ", p)) || low.ends_with(&format!(" {}", p))) {
        return Some(System1Intent::VolumeUp);
    }

    let led_off = ["выключи ленту", "выруби ленту", "выключи подсветку", "выруби подсветку"];
    if led_off.iter().any(|p| low == *p || low.contains(p)) {
        return Some(System1Intent::LedOff);
    }

    let led_on = ["включи ленту", "вруби ленту", "включи подсветку", "вруби подсветку"];
    if led_on.iter().any(|p| low == *p || low.contains(p)) {
        return Some(System1Intent::LedOn);
    }

    None
}


/// Deterministic fast-path extractor for direct music playback requests
/// ("Включи украинские хиты 2026 ремикс", "А включи каспийский груз", "Поставь трек ...").
/// Excludes smart-home/device words (свет, лампа, лента, розетка, режим, таймер, камера)
/// so 4B local models never hallucinate "Включаю!" without actually calling play_music.
pub fn extract_play_music_query(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 90 || trimmed.contains('?') {
        return None;
    }
    let low = trimmed.to_lowercase();
    if low.starts_with("не ") || low.contains(" не ") {
        return None;
    }
    let non_music = [
        "свет", "ламп", "люстр", "розетк", "лент", "подсветк", "ночник",
        "обогреват", "кондицион", "чайник", "бойлер", "режим", "таймер",
        "будильник", "камер", "экран", "телевиз", "комп", "монитор", "микрофон",
        "уведомлен", "тревог", "голос", "перевод", "поиск", "браузер",
    ];
    if non_music.iter().any(|k| low.contains(k)) {
        return None;
    }

    let prefixes = [
        "а включи музыку ", "а включи трек ", "а включи песню ", "а включи ",
        "включи пожалуйста музыку ", "включи пожалуйста ",
        "включи музыку ", "включи трек ", "включи песню ", "включи ",
        "вруби музыку ", "вруби трек ", "вруби ",
        "поставь музыку ", "поставь трек ", "поставь песню ",
        "сыграй ",
    ];
    for pref in prefixes {
        if low.starts_with(pref) {
            let pref_chars = pref.chars().count();
            let q: String = trimmed.chars().skip(pref_chars).collect();
            let q = q.trim().trim_matches(|c: char| matches!(c, '.' | '!' | '"' | '«' | '»')).trim();
            if q.chars().count() >= 2 {
                return Some(q.to_string());
            }
        }
    }
    None
}

/// Executes unambiguous System-1 device/media command immediately without waking the phone GPU.
pub async fn try_system1_fast_path(
    state: &Arc<AppState>,
    cfg: &crate::config::AppConfig,
    user_text: &str,
) -> Option<String> {
    if let Some(music_q) = extract_play_music_query(user_text) {
        let t0 = std::time::Instant::now();
        return match state
            .music
            .play(
                music_q.clone(),
                cfg.yt_dlp_path.clone(),
                cfg.ffmpeg_path.clone(),
                cfg.music_volume,
                cfg.music_output.clone(),
                state.device_audio_tx.clone(),
            )
            .await
        {
            Ok(title) => {
                info!("[System-1 Fast-Path] PlayMusic '{}' -> '{}' in {}ms", music_q, title, t0.elapsed().as_millis());
                Some(format!("Включила! 🎶\n🎵 {}", title.trim()))
            }
            Err(e) => {
                tracing::warn!("[System-1 Fast-Path] PlayMusic '{}' failed: {}", music_q, e);
                Some(format!("Не удалось включить «{}»: {}", music_q, e))
            }
        };
    }

    let intent = classify_system1_intent(user_text)?;
    let t0 = std::time::Instant::now();
    let reply = match intent {
        System1Intent::StopMusic => {
            state.music.stop().await;
            "Остановила музыку, теперь тишина.".to_string()
        }
        System1Intent::NextTrack => {
            match state.music.next_track().await {
                Ok(title) if !title.trim().is_empty() => format!("Переключила на «{}»!", title.trim()),
                Ok(_) => "Переключила на следующий трек!".to_string(),
                Err(_) => return None, // Let LLM handle fresh music search if queue is empty
            }
        }
        System1Intent::VolumeDown => {
            let new_vol = cfg.music_volume.saturating_sub(15).max(5);
            {
                let mut c = state.config.write().await;
                c.music_volume = new_vol;
                let _ = c.save();
            }
            let _ = state.music.set_volume(new_vol, &cfg.music_output, &cfg.gallery_llm_url).await;
            format!("Сделала потише — {}%.", new_vol)
        }
        System1Intent::VolumeUp => {
            let new_vol = (cfg.music_volume + 15).min(100);
            {
                let mut c = state.config.write().await;
                c.music_volume = new_vol;
                let _ = c.save();
            }
            let _ = state.music.set_volume(new_vol, &cfg.music_output, &cfg.gallery_llm_url).await;
            format!("Прибавила громкость до {}%.", new_vol)
        }
        System1Intent::LedOff => {
            let _ = crate::led_strip::apply_led_command(state, "off").await;
            "Выключила подсветку.".to_string()
        }
        System1Intent::LedOn => {
            let _ = crate::led_strip::apply_led_command(state, "on").await;
            "Включила подсветку!".to_string()
        }
    };
    info!("[System-1 Fast-Path] {:?} executed in {}ms", intent, t0.elapsed().as_millis());
    Some(reply)
}

pub(crate) fn classify_gallery_memory_tier(query: &str) -> u8 {
    let q = query.trim();
    let low = q.to_lowercase();
    let char_len = q.chars().count();

    let deep_kw = [
        "помнишь", "раньше", "прошл", "вспомн", "проект", "план", "совет",
        "как думаешь", "почему", "зачем", "объясни", "работа",
        "учёб", "учеб", "колледж", "дрон", "прошивк", "хаб", "сервер",
        "отношен", "чувств", "настроен", "устал", "болит", "пережив",
        "купить", "выбрать", "сравни", "бюджет", "телефон", "p4", "esp32",
    ];
    if char_len > 90 || deep_kw.iter().any(|k| low.contains(k)) {
        return 2;
    }

    let action_kw = [
        "включи", "выключи", "музык", "трек", "песн", "поставь", "тише", "громче",
        "селфи", "сфотк", "нарисуй", "погод", "свет", "ламп", "подсветк",
        "скрин", "громкост", "таймер", "будильник", "стоп", "пауза", "следующ",
    ];
    let is_pure_action = action_kw.iter().any(|k| low.contains(k)) && !low.contains('?');
    let is_short_phatic = char_len <= 24 && !low.contains('?');
    if is_pure_action || is_short_phatic {
        return 0;
    }
    1
}

pub(crate) fn block_matches_query(query: &str, block: &str) -> bool {
    if block.trim().is_empty() {
        return false;
    }
    let low_block = block.to_lowercase();
    query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4)
        .map(|w| w.chars().take(6).collect::<String>())
        .any(|stem| low_block.contains(stem.as_str()))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn select_gallery_memory_layers(
    tier: u8,
    query: &str,
    now_str: &str,
    alert_region: &str,
    alert_active: bool,
    short_mem: &str,
    vault_block: &str,
    lc_slice: &str,
    sleep_memrl_block: &str,
    pgmem_block: &str,
    nuance_block: &str,
    act_block: &str,
) -> String {
    let mut out = format!(
        "Time: {}. AirAlert({}): {}.{}",
        now_str,
        alert_region,
        if alert_active { "ACTIVE" } else { "none" },
        act_block
    );

    // v53.227: Never inject background research notes into short phatic greetings/commands (tier 0)
    // so "Доброе утро" gets a clean reply without random out-of-context topics.
    if tier == 0 {
        return out;
    }

    out.push_str(short_mem);
    out.push_str(lc_slice);
    out.push_str(nuance_block);

    if tier == 2 {
        out.push_str(vault_block);
        out.push_str(sleep_memrl_block);
        out.push_str(pgmem_block);
    } else {
        if block_matches_query(query, vault_block) {
            out.push_str(vault_block);
        }
        if block_matches_query(query, sleep_memrl_block) {
            out.push_str(sleep_memrl_block);
        }
        if block_matches_query(query, pgmem_block) {
            out.push_str(pgmem_block);
        }
    }
    out
}

/// v53.168: Block-aligned rolling window start index (TokenPilot / RadixAttention style).
/// Keeps 7..=14 messages append-only inside a frozen 8-message block so KV-cache prefix
/// stays 100% intact for 4 consecutive exchanges instead of shifting every turn.
pub(crate) fn compute_block_window_start(len: usize) -> usize {
    if len <= 22 {
        0
    } else {
        ((len - 7) / 16) * 16
    }
}

pub(crate) fn compute_block_window_start_for_ctx(len: usize, max_ctx_tokens: u32) -> usize {
    if max_ctx_tokens <= 4096 {
        if len <= 12 {
            0
        } else {
            ((len - 5) / 10) * 10
        }
    } else {
        compute_block_window_start(len)
    }
}

/// v53.168: Deterministic zero-LLM rolling summary of the immediately evicted history block.
pub(crate) fn build_rolled_history_summary(evicted: &[Value]) -> String {
    if evicted.is_empty() {
        return String::new();
    }
    let mut lines: Vec<String> = Vec::new();
    for turn in evicted.iter().rev().take(6).rev() {
        let role = turn.get("role").and_then(|v| v.as_str()).unwrap_or("user");
        let who = if role == "model" || role == "assistant" { "S" } else { "U" };
        let txt = turn
            .get("parts")
            .and_then(|p| p.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|pt| pt.get("text").and_then(|v| v.as_str()))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let clean = txt.split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.chars().count() < 3 {
            continue;
        }
        let short: String = clean.chars().take(85).collect();
        let suffix = if clean.chars().count() > 85 { "…" } else { "" };
        lines.push(format!("- {}: {}{}", who, short, suffix));
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("\n\n[PRIOR]\n{}", lines.join("\n"))
    }
}

/// v53.168: Deterministic fluff/emoji trimmer for finished assistant history turns > 300 chars.
/// Applied consistently by turn length so formatted history stays immutable across KV-cached turns.
pub(crate) fn compact_history_assistant_turn(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= 300 {
        return trimmed.to_string();
    }
    let mut cleaned = String::with_capacity(trimmed.len().min(320));
    let mut sym_run = 0usize;
    for ch in trimmed.chars() {
        let is_emoji_or_sym = !ch.is_alphanumeric() && !ch.is_whitespace()
            && !matches!(ch, '.' | ',' | '!' | '?' | ':' | ';' | '-' | '—' | '(' | ')' | '"' | '«' | '»' | '/' | '%' | '+' | '=');
        if is_emoji_or_sym {
            sym_run += 1;
            if sym_run > 1 {
                continue;
            }
        } else {
            sym_run = 0;
        }
        cleaned.push(ch);
    }
    if cleaned.chars().count() <= 300 {
        return cleaned;
    }
    let prefix: String = cleaned.chars().take(295).collect();
    if let Some(pos) = prefix.rfind(|c| c == '.' || c == '!' || c == '?') {
        if pos >= 120 {
            return format!("{}…", prefix[..=pos].trim());
        }
    }
    format!("{}…", prefix.trim())
}

/// v53.216: Match keyword only at word start (prevents "шапка"->"пк", "кабель"->"каб", "спорт"->"порт", "насчёт"->"счёт").
pub(crate) fn has_word_prefix(haystack: &str, kw: &str) -> bool {
    if kw.is_empty() {
        return false;
    }
    let first = kw.chars().next().unwrap();
    if !first.is_alphanumeric() {
        return haystack.contains(kw);
    }
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(kw) {
        let idx = start + rel;
        let prev_ok = idx == 0 || !haystack[..idx].chars().next_back().unwrap().is_alphanumeric();
        if prev_ok {
            return true;
        }
        start = idx + first.len_utf8();
    }
    false
}

/// v53.216: Match exact standalone word (both left and right boundaries are non-alphanumeric).
pub(crate) fn has_exact_word(haystack: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(word) {
        let idx = start + rel;
        let end = idx + word.len();
        let prev_ok = idx == 0 || !haystack[..idx].chars().next_back().unwrap().is_alphanumeric();
        let next_ok = end == haystack.len() || !haystack[end..].chars().next().unwrap().is_alphanumeric();
        if prev_ok && next_ok {
            return true;
        }
        start = idx + word.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    false
}

pub(crate) fn select_gallery_tools(latest_low: &str) -> (String, usize) {
    // Compact English tool definitions (~30% fewer tokens on Gemma 4, cleaner JSON tool calls)
    let mut tools: Vec<&'static str> = Vec::new();

    let any_kw = |kws: &[&str]| kws.iter().any(|k| has_word_prefix(latest_low, k));

    if any_kw(&[
        "музык", "трек", "песн", "включ", "постав", "сыграй", "переключ", "вруби", "подруби",
        "следующ", "пауз", "стоп", "выключ", "тише", "громч", "звук", "громкост", "mute",
        "play", "skip", "next", "prev", "stop", "vol",
    ]) {
        tools.push(r#"- play_music: {"query":"2-5 YouTube words: artist+track or genre (no pet names/filler; if unnamed use Sasha's taste/history; NEVER generic Synthwave Retrowave Mix)"} (ONLY when asked to play/switch music)"#);
        tools.push(r#"- stop_music: {}"#);
        tools.push(r#"- set_music_volume: {"volume":50} or {"delta":-15/+15}"#);
        tools.push(r#"- pc_media_control: {"action":"vol_up|vol_down|mute|play_pause|next|prev|stop"}"#);
    }

    if any_kw(&[
        "просн", "разбуд", "экран", "ярк", "ночн", "скин", "образ", "наряд",
        "диспл", "подсветк",
    ]) {
        tools.push(r#"- wake_sophia: {} (pause music & open mic on AiKoder)"#);
        tools.push(r#"- set_activity: {"activity":"desk_work|reading|coffee|cooking|gaming|relax_sofa|balcony|tinkering|workout|sleeping|auto"}"#);
        tools.push(r#"- set_skin: {"skin":"anime|cyberpunk|hologram|neon_rouge|noir_glam|default"}"#);
        tools.push(r#"- set_display: {"brightness":80,"night_mode":false}"#);
    }

    if any_kw(&[
        "найд", "погугл", "поищ", "новост", "курс", "цен", "сколько стоит", "когда выш",
        "что нового", "в инет", "в интернет", "проверь", "узнай", "инфу", "рецепт",
        "расписан", "поезд", "матч", "счёт", "счет", "релиз", "характерист", "сравни",
        "гитхаб", "github", "сайт", "ссылк",
    ]) {
        tools.push(r#"- web_search: {"query":"search query"}"#);
    }

    if any_kw(&["погод", "прогноз", "дожд", "снег", "мороз", "градус", "температур", "зонт", "ветер", "тепло", "холодн"]) {
        tools.push(r#"- get_weather: {"city":"Запорожье"} (current + 7-day forecast)"#);
    }

    let air_exact = has_exact_word(latest_low, "каб") || has_exact_word(latest_low, "кабы") || has_exact_word(latest_low, "кабов");
    if air_exact
        || any_kw(&[
            "тревог", "сирен", "небо", "летит", "летить", "шахед", "ракет", "бпла",
            "обстрел", "отбой", "відбій", "чистое небо", "в небе чисто", "небо чисто",
            "запорож", "запоріж",
        ])
    {
        tools.push(r#"- check_air_raid_alert: {}"#);
    }

    // Word-boundary safe timer trigger (fixed UTF-8 "через")
    let wants_timer = any_kw(&["таймер", "напомн", "засеки", "будильник", "разбуди"])
        || (has_exact_word(latest_low, "через")
            && (has_exact_word(latest_low, "час")
                || any_kw(&["мин", "сек", "часа", "часов", "полчас"])));
    if wants_timer {
        tools.push(r#"- set_timer: {"seconds":300,"label":"<label>"} (ONLY if explicitly asked; seconds strictly in SECONDS)"#);
    }

    if has_exact_word(latest_low, "пк")
        || any_kw(&[
            "комп", "процессор", "память", "диск", "температур", "загрузк", "скрин",
            "монитор", "экран", "рабочий стол",
        ])
    {
        tools.push(r#"- get_pc_status: {}"#);
        tools.push(r#"- capture_pc_screen: {} (ONLY if explicitly asked for PC screenshot)"#);
    }

    let tuya_device = any_kw(&["люстр", "лент", "ламп", "розетк", "умный дом", "tuya", "подсветк"]);
    let tuya_action = any_kw(&["включ", "выключ", "потуш", "зажг", "выруб", "вруб"]);
    let tuya_light_word = (has_exact_word(latest_low, "свет") || has_exact_word(latest_low, "света")) && tuya_action;
    if tuya_device || tuya_light_word {
        tools.push(r#"- tuya_control: {"device":"лента","action":"on|off|status"} (room light/chandelier/strip = "лента")"#);
    }

    let us_noun = any_kw(&["userside", "юзерсайд", "заявк", "наряд", "абонент"]);
    let us_verb = any_kw(&[
        "покажи", "список", "какие", "сколько", "создай", "добавь", "оформи", "заведи",
        "закрой", "закры", "в работу", "возьми", "отлож", "коммент", "напиши в", "статус", "проверь", "открыт", "#",
    ]);
    if us_noun && us_verb {
        tools.push(r#"- userside_tasks: {"action":"list|add|done|work|hold|comment","type_filter":"ремонты|подключения|оптика|монтаж","task_id":0,"customer":"addr/client","description":"desc+phone","date_do":"завтра 17:00","assignee":"я|surname","comment":"..."} (NEVER modify/comment unless Sasha explicitly gave exact task_id)"#);
    }

    if has_exact_word(latest_low, "арт")
        || any_kw(&[
            "селфи", "фото", "фотк", "сфотк", "картинк", "нарисуй", "сгенерир", "покажи себя",
            "покажи комнат", "покажи квартир", "рисунок", "портрет", "выглядишь",
        ])
    {
        tools.push(r#"- generate_image: {"prompt":"<4-12 English words of Sasha request only>","is_selfie":true,"caption":"short Russian caption"} (selfie=true, other=false)"#);
    }

    if has_exact_word(latest_low, "код")
        || has_exact_word(latest_low, "порт")
        || has_exact_word(latest_low, "pip")
        || any_kw(&[
            "посчитай", "рассчитай", "вычисли", "проверь", "пинг", "ping", "порты",
            "скрипт", "python", "питон", "песочниц", "твбокс", "tvbox",
            "гипотез", "конвертир", "библиотек", "установи пакет",
        ])
    {
        tools.push(r#"- run_sandbox: {"mode":"python|shell|pip|skills|run_skill","payload":"Python 3 code / shell cmd / pip pkg / skill name"} (Armbian TV-Box 192.168.1.84)"#);
    }

    if any_kw(&["запомн", "не забудь", "сохрани в памят", "запиши в памят"]) {
        tools.push(r#"- remember_fact: {"fact":"short permanent fact about Sasha"} (ONLY if explicitly asked)"#);
    }

    let count = tools.len();
    if tools.is_empty() {
        return (String::new(), 0);
    }
    let block = format!("[EXTRA TOOLS]
{}", tools.join("
"));
    (block, count)
}

#[cfg(test)]
mod play_music_fast_path_tests {
    use super::*;

    #[test]
    fn test_extract_play_music_query() {
        assert_eq!(
            extract_play_music_query("Включи украинские хиты 2026 ремикс").as_deref(),
            Some("украинские хиты 2026 ремикс")
        );
        assert_eq!(
            extract_play_music_query("А включи русские хиты 2000х ремикс").as_deref(),
            Some("русские хиты 2000х ремикс")
        );
        assert_eq!(
            extract_play_music_query("Включи каспийский груз ремиксы").as_deref(),
            Some("каспийский груз ремиксы")
        );
        assert!(extract_play_music_query("Включи свет на кухне").is_none());
        assert!(extract_play_music_query("Включи ленту").is_none());
        assert!(extract_play_music_query("Включи камеру").is_none());
        assert!(extract_play_music_query("Не включай музыку").is_none());
    }
}
