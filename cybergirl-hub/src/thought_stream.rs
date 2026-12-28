use crate::state::AppState;
use chrono::{Datelike, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{info, warn};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyLesson {
    pub date: String,
    pub rule: String,
    #[serde(default = "default_lesson_cat")]
    pub category: String, // "behavior" | "perception"
    #[serde(default)]
    pub created_unix: i64,
}

fn default_lesson_cat() -> String {
    "behavior".to_string()
}

fn default_idle_unknown() -> u64 {
    9999
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThoughtEntry {
    pub date: String,
    pub time: String,
    pub thought: String,
    pub mood: String,
    pub desire_to_speak: u8,
    pub action: String, // "silent" | "emotion" | "spoke_p4"
    #[serde(default)]
    pub spoken_text: String,
    #[serde(default)]
    pub intention: String,
    // v53.251: Closed-loop reality anchoring (Thought -> Action -> Reality -> Outcome)
    #[serde(default)]
    pub unix_ts: i64,
    #[serde(default)]
    pub pc_window_at_tick: String,
    #[serde(default = "default_idle_unknown")]
    pub pc_idle_at_tick: u64,
    #[serde(default)]
    pub reality_checked: bool,
    #[serde(default)]
    pub reality_snapshot: String,
    #[serde(default)]
    pub outcome_tag: String, // "" | "hit" | "miss_timing" | "reality_mismatch" | "aligned"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThoughtStreamState {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub speak_enabled: bool,
    #[serde(default = "default_interval")]
    pub interval_secs: u64,
    #[serde(default)]
    pub last_tick_unix: i64,
    #[serde(default)]
    pub last_spoke_unix: i64,
    #[serde(default)]
    pub last_thought_text: String,
    #[serde(default)]
    pub last_mood: String,
    #[serde(default)]
    pub entries: Vec<ThoughtEntry>,
    #[serde(default)]
    pub intentions: Vec<String>,
    #[serde(default = "default_true")]
    pub auto_selfie_enabled: bool,
    #[serde(default)]
    pub last_selfie_date: String,
    #[serde(default)]
    pub last_lookcheck_date: String,
    // v53.251: Daily reflection takeaways (TTL 7d, never written to memory.json as world facts)
    #[serde(default)]
    pub daily_lessons: Vec<DailyLesson>,
    #[serde(default)]
    pub last_reflection_date: String,
    #[serde(default)]
    pub last_reflection_summary: String,
}

fn default_true() -> bool {
    true
}
fn default_interval() -> u64 {
    240 // 4 minutes
}

impl Default for ThoughtStreamState {
    fn default() -> Self {
        Self {
            enabled: true,
            speak_enabled: true,
            interval_secs: 240,
            last_tick_unix: 0,
            last_spoke_unix: 0,
            last_thought_text: String::new(),
            last_mood: "neutral".to_string(),
            entries: Vec::new(),
            intentions: Vec::new(),
            auto_selfie_enabled: true,
            last_selfie_date: String::new(),
            last_lookcheck_date: String::new(),
            daily_lessons: Vec::new(),
            last_reflection_date: String::new(),
            last_reflection_summary: String::new(),
        }
    }
}

impl ThoughtStreamState {
    pub fn file_path() -> PathBuf {
        crate::config::data_dir().join("thought_stream.json")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(s) = std::fs::read_to_string(&p) {
            if let Ok(mut st) = serde_json::from_str::<Self>(&s) {
                if st.interval_secs < 60 {
                    st.interval_secs = 240;
                }
                return st;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let p = Self::file_path();
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(p, &s);
        }
    }

    /// Compact block of recent inner thoughts + active intentions for chat/voice continuity.
    pub fn as_prompt_block(&self) -> String {
        if self.entries.is_empty() && self.intentions.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "\n\n[Твой текущий поток сознания (Shadow Thought Stream)]\n\
             Это твои настоящие тихие мысли прямо перед разговором. Если Саша спросит «о чём ты задумалась?» или тема перекликается — опирайся на них естественно, как на свои собственные мысли:\n",
        );
        if !self.entries.is_empty() {
            let start = self.entries.len().saturating_sub(3);
            for e in &self.entries[start..] {
                out.push_str(&format!("- [{} | {}] {}\n", e.time, e.mood, e.thought));
            }
        }
        if !self.intentions.is_empty() {
            out.push_str("Твои активные намерения («надо не забыть спросить/сказать Саше»):\n");
            for item in &self.intentions {
                out.push_str(&format!("- {}\n", item));
            }
        }
        let lessons_blk = self.active_lessons_prompt_block(chrono::Utc::now().timestamp());
        if !lessons_blk.is_empty() {
            out.push_str(&lessons_blk);
        }
        out
    }

    /// v53.251: Compact behavioral/perception takeaways from recent closed-loop daily reflections (TTL 7 days).
    pub fn active_lessons_prompt_block(&self, now_unix: i64) -> String {
        const LESSON_TTL_SECS: i64 = 7 * 86400;
        let active: Vec<&DailyLesson> = self
            .daily_lessons
            .iter()
            .filter(|l| !l.rule.trim().is_empty() && (l.created_unix == 0 || now_unix - l.created_unix <= LESSON_TTL_SECS))
            .rev()
            .take(3)
            .collect();
        if active.is_empty() {
            return String::new();
        }
        let mut out = String::from("\nТвои личные выводы из наблюдений за последние дни (учитывай в поведении):\n");
        for l in active.into_iter().rev() {
            out.push_str(&format!("- {}\n", l.rule.trim()));
        }
        out
    }

    /// Today's inner thoughts formatted for the nightly NREM/REM Dream Engine.
    pub fn todays_thoughts_for_dream(&self, today: &str) -> String {
        let matching: Vec<&ThoughtEntry> = self
            .entries
            .iter()
            .filter(|e| e.date == today)
            .collect();
        let slice = if matching.is_empty() {
            let start = self.entries.len().saturating_sub(6);
            &self.entries[start..]
        } else {
            let start = matching.len().saturating_sub(8);
            return matching[start..]
                .iter()
                .map(|e| format!("[{}] {}", e.time, e.thought))
                .collect::<Vec<_>>()
                .join(" | ");
        };
        slice
            .iter()
            .map(|e| format!("[{}] {}", e.time, e.thought))
            .collect::<Vec<_>>()
            .join(" | ")
    }

    pub fn format_mind_tg(&self) -> String {
        let status = if self.enabled { "ВКЛ" } else { "ВЫКЛ" };
        let voice = if self.speak_enabled { "ВКЛ" } else { "только про себя" };
        let mins = self.interval_secs / 60;
        let mut out = format!(
            "🧠 Shadow Thought Stream (Поток сознания)\n\
             Статус: {} | Интервал: {} мин | Спонтанный голос P4: {}\n",
            status, mins, voice
        );
        if !self.intentions.is_empty() {
            out.push_str("\n🎯 Намерения («надо не забыть»):\n");
            for item in &self.intentions {
                out.push_str(&format!("• {}\n", item));
            }
        }
        if self.entries.is_empty() {
            out.push_str("\nПока тихо — мыслей ещё не было. Напиши /mind now, чтобы заглянуть ей в голову прямо сейчас.");
        } else {
            out.push_str("\nПоследние мысли Софии:\n");
            let start = self.entries.len().saturating_sub(6);
            for e in self.entries[start..].iter().rev() {
                let badge = match e.action.as_str() {
                    "spoke_p4" => "🗣 сказала вслух",
                    "emotion" => "✨ сменила эмоцию",
                    _ => "💭 про себя",
                };
                out.push_str(&format!(
                    "\n• {} [{} | {}]\n{}",
                    e.time, e.mood, badge, e.thought
                ));
                if !e.intention.is_empty() {
                    out.push_str(&format!("\n  🎯 {}", e.intention));
                }
                if !e.spoken_text.is_empty() {
                    out.push_str(&format!("\n  ↳ «{}»", e.spoken_text));
                }
            }
        }
        out.push_str("\n\nКоманды: /mind now · /mind clear · /mind on|off · /mind voice on|off · /mind selfie on|off · /mind 5");
        out
    }
}

fn normalize_gallery_url(raw: &str) -> String {
    let t = raw.trim().trim_end_matches('/');
    if t.is_empty() {
        String::new()
    } else if t.starts_with("http://") || t.starts_with("https://") {
        t.to_string()
    } else {
        format!("http://{}", t)
    }
}

fn sanitize_mood(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        "happy" | "joy" | "excited" | "радость" => "happy",
        "playful" | "flirt" | "teasing" | "игриво" => "playful",
        "cozy" | "warm" | "tender" | "уют" => "cozy",
        "curious" | "thinking" | "интерес" => "curious",
        "worried" | "alert" | "тревога" => "worried",
        "sad" | "tired" | "грусть" => "sad",
        "angry" | "annoyed" => "angry",
        _ => "neutral",
    }
}

/// Extracts a JSON string field value even when the JSON object was truncated before '}'.
fn extract_json_string_field(raw: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let kpos = raw.find(&pat)?;
    let after_key = &raw[kpos + pat.len()..];
    let colon = after_key.find(':')?;
    let after_colon = after_key[colon + 1..].trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = after_colon[1..].chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(esc) = chars.next() {
                match esc {
                    'n' => out.push(' '),
                    't' => out.push(' '),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    other => out.push(other),
                }
            }
        } else if c == '"' {
            break;
        } else {
            out.push(c);
        }
    }
    let cleaned = out.trim().to_string();
    if cleaned.is_empty() { None } else { Some(cleaned) }
}

/// v53.249: Deterministic Russian feminine-gender repair for small 4B BG LLM slips
/// (e.g., "вроде и привык" -> "вроде и привыкла", "я устал" -> "я устала", "Паял дрон" -> "Паяла дрон").
/// Strictly preserves third-person masculine references to Sasha ("он привык", "Саша устал").
pub(crate) fn fix_first_person_feminine_ru(text: &str) -> String {
    const PAIRS: &[(&str, &str)] = &[
        ("привык", "привыкла"),
        ("подумал", "подумала"),
        ("устал", "устала"),
        ("сделал", "сделала"),
        ("вставил", "вставила"),
        ("паял", "паяла"),
        ("разбирался", "разбиралась"),
        ("сидел", "сидела"),
        ("ждал", "ждала"),
        ("хотел", "хотела"),
        ("забыл", "забыла"),
        ("понял", "поняла"),
        ("решил", "решила"),
        ("увидел", "увидела"),
        ("услышал", "услышала"),
        ("успел", "успела"),
        ("нашёл", "нашла"),
        ("нашел", "нашла"),
        ("проверил", "проверила"),
        ("заметил", "заметила"),
        ("почувствовал", "почувствовала"),
        ("собрал", "собрала"),
        ("перечитывал", "перечитывала"),
        ("смотрел", "смотрела"),
        ("слушал", "слушала"),
        ("скучал", "скучала"),
        ("рад", "рада"),
        ("готов", "готова"),
        ("должен", "должна"),
        ("сам", "сама"),
        ("мог", "могла"),
    ];
    const FIRST_PERSON_CUES: &[&str] = &[
        "я", "вроде", "уже", "почти", "всё", "все", "равно", "тоже", "даже", "теперь", "тихо",
        "просто", "опять", "снова", "сама", "тут", "здесь", "сегодня", "сейчас", "и", "а", "но",
    ];
    const MASC_THIRD_PERSON: &[&str] = &[
        "он", "саша", "сашка", "парень", "друг", "дрон", "дроночек", "мини-дрон", "комп", "пк",
        "ветер", "дождь", "чай", "кофе", "телефон", "экран", "свет", "день", "вечер", "паяльник",
    ];

    fn is_word_char(c: char) -> bool {
        c.is_alphabetic() || c == 'ё' || c == 'Ё' || c == '-'
    }

    fn apply_case(orig: &str, repl: &str) -> String {
        let mut chars = orig.chars();
        if let Some(first) = chars.next() {
            if first.is_uppercase() {
                let mut rc = repl.chars();
                if let Some(rf) = rc.next() {
                    let mut out = String::new();
                    for u in rf.to_uppercase() {
                        out.push(u);
                    }
                    out.push_str(rc.as_str());
                    return out;
                }
            }
        }
        repl.to_string()
    }

    // Split into alternating word and non-word tokens so punctuation/spacing stay verbatim
    let mut tokens: Vec<(bool, String)> = Vec::new();
    let mut cur = String::new();
    let mut cur_is_word: Option<bool> = None;
    for ch in text.chars() {
        let w = is_word_char(ch);
        match cur_is_word {
            Some(prev) if prev == w => cur.push(ch),
            Some(prev) => {
                tokens.push((prev, std::mem::take(&mut cur)));
                cur.push(ch);
                cur_is_word = Some(w);
            }
            None => {
                cur.push(ch);
                cur_is_word = Some(w);
            }
        }
    }
    if let Some(prev) = cur_is_word {
        tokens.push((prev, cur));
    }

    // Track words within the current clause (reset on sentence/clause punctuation . ! ? ; —)
    let mut clause_words: Vec<String> = Vec::new();
    for i in 0..tokens.len() {
        let (is_w, ref tok) = tokens[i];
        if !is_w {
            if tok.chars().any(|c| matches!(c, '.' | '!' | '?' | ';' | '—' | ',')) {
                clause_words.clear();
            }
            continue;
        }
        let low = tok.to_lowercase();
        if let Some(&(_, fem)) = PAIRS.iter().find(|&&(m, _)| m == low) {
            let has_masc_subj = clause_words.iter().any(|w| MASC_THIRD_PERSON.contains(&w.as_str()));
            let at_clause_start = clause_words.is_empty();
            let has_fp_cue = clause_words.iter().any(|w| FIRST_PERSON_CUES.contains(&w.as_str()));
            // Rewrite if no masculine 3rd-person subject in this clause AND (explicit 1st-person cue OR clause-initial verb like "Паял дрон")
            let safe_clause_start = at_clause_start && !matches!(low.as_str(), "рад" | "готов" | "сам" | "должен" | "мог");
            if !has_masc_subj && (has_fp_cue || safe_clause_start) {
                tokens[i].1 = apply_case(tok, fem);
            }
        }
        clause_words.push(low);
    }

    let out: String = tokens.into_iter().map(|(_, s)| s).collect();
    out.replace("не переписывался с нами", "не переписывался со мной")
        .replace("не писал нам", "не писал мне")
        .replace("или к нам?", "или ко мне?")
        .replace("к нам домой", "ко мне домой")
}

fn clean_thought_text(s: &str) -> String {
    let mut t = s
        .replace(['*', '`', '#'], "")
        .replace("\\n", " ")
        .replace('\n', " ")
        .trim()
        .to_string();
    // Never let raw JSON syntax leak onto P4 screen or Telegram
    if t.starts_with('{') || t.contains("\"thought\"") || t.contains("\"desire_to_speak\"") {
        if let Some(ext) = extract_json_string_field(&t, "thought") {
            t = ext;
        } else {
            t = t
                .trim_start_matches('{')
                .trim_end_matches('}')
                .trim()
                .to_string();
        }
    }
    t = fix_first_person_feminine_ru(&t);
    // v53.225: Never slice mid-word at 300 chars; allow up to 460 chars and trim cleanly on sentence/word boundary.
    const MAX_THOUGHT_CHARS: usize = 460;
    if t.chars().count() <= MAX_THOUGHT_CHARS {
        return t;
    }
    let slice: String = t.chars().take(MAX_THOUGHT_CHARS).collect();
    // Prefer trimming to the end of the last complete sentence (if >= 120 chars remain)
    if let Some(pos) = slice.rfind(['.', '!', '?', '…']) {
        let cand = slice[..=pos].trim();
        if cand.chars().count() >= 120 {
            return cand.to_string();
        }
    }
    // Otherwise trim at last word boundary and add ellipsis
    if let Some(sp) = slice.rfind(' ') {
        let cand = slice[..sp].trim_end_matches([',', ';', ':', '-', '—', ' ']);
        if !cand.is_empty() {
            return format!("{}…", cand);
        }
    }
    format!("{}…", slice.trim())
}

/// v53.259: Detect leaked XML tool-call tokens (e.g. MiniCPM5 `</param> <param name>...`)
/// or broken/collapsed JSON fragments (`привло {"type": "neutral", n", "po", "`) so they never
/// leak to ESP32-P4, logs, or thought_stream.json.
fn is_garbage_thought(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    let low = t.to_ascii_lowercase();
    const BAD_MARKERS: &[&str] = &[
        "<param",
        "</param",
        "<tool_call",
        "</tool_call",
        "<function",
        "</function",
        "<invoke",
        "</invoke",
        "<arg",
        "</arg",
        "</",
        "/>",
        "<|",
        "|>",
        r#"":"#,
        r#"","#,
        r#""type""#,
        r#""mood""#,
        r#""thought""#,
        r#""desire_to_speak""#,
        r#""speak_line""#,
    ];
    if BAD_MARKERS.iter().any(|m| low.contains(m)) {
        return true;
    }
    if t.contains('{') || t.contains('}') {
        return true;
    }
    let alpha_count = t.chars().filter(|c| c.is_alphabetic()).count();
    let word_count = t.split_whitespace().count();
    alpha_count < 8 || word_count < 2
}

fn parse_thought_json(raw: &str) -> (String, String, u8, String, String) {
    let trimmed = raw.trim();
    if let (Some(s), Some(e)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if e > s {
            if let Ok(v) = serde_json::from_str::<Value>(&trimmed[s..=e]) {
                let thought = clean_thought_text(
                    v.get("thought").and_then(|x| x.as_str()).unwrap_or(""),
                );
                let mood = sanitize_mood(v.get("mood").and_then(|x| x.as_str()).unwrap_or("neutral"))
                    .to_string();
                let desire = v
                    .get("desire_to_speak")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0)
                    .min(10) as u8;
                let speak_line = fix_first_person_feminine_ru(
                    v.get("speak_line")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .trim(),
                );
                let intention = v
                    .get("intention")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(120)
                    .collect::<String>();
                if !thought.is_empty() && !is_garbage_thought(&thought) {
                    return (thought, mood, desire, speak_line, intention);
                }
            }
        }
    }
    // Truncated JSON recovery: extract clean "thought", "mood", "intention" without leaking raw JSON tags!
    if let Some(thought_raw) = extract_json_string_field(trimmed, "thought") {
        let thought = clean_thought_text(&thought_raw);
        let mood = extract_json_string_field(trimmed, "mood")
            .map(|m| sanitize_mood(&m).to_string())
            .unwrap_or_else(|| "neutral".to_string());
        let speak_line = extract_json_string_field(trimmed, "speak_line").unwrap_or_default();
        let intention = extract_json_string_field(trimmed, "intention")
            .map(|s| s.chars().take(120).collect())
            .unwrap_or_default();
        if !thought.is_empty() && !is_garbage_thought(&thought) {
            return (thought, mood, 0, speak_line, intention);
        }
    }
    // Fallback if model replied with clean plain prose (reject XML tool-calls & broken JSON!)
    if is_garbage_thought(trimmed) {
        return (String::new(), "neutral".to_string(), 0, String::new(), String::new());
    }
    let clean = clean_thought_text(trimmed);
    if is_garbage_thought(&clean) {
        return (String::new(), "neutral".to_string(), 0, String::new(), String::new());
    }
    (clean, "neutral".to_string(), 0, String::new(), String::new())
}

pub async fn run_thought_tick(state: Arc<AppState>, force: bool) -> Result<ThoughtEntry, String> {
    let cfg = state.config.read().await.clone();
    let dedicated_bg = cfg.dedicated_bg_llm();
    let base = normalize_gallery_url(&cfg.gallery_llm_url);
    if dedicated_bg.is_none() && base.is_empty() {
        return Err("Локальная Gemma (gallery_llm_url) и фоновый узел (bg_llm_url) не настроены".to_string());
    }

    if !force {
        let enabled = state.thought_stream.read().await.enabled;
        if !enabled {
            return Err("disabled".to_string());
        }
        // v53.174 + v53.220: Only yield to foreground chat / 240s cooldown when sharing main Gallery GPU.
        // With a dedicated bg_llm_url (e.g. RM510B / PocketPal), thought_stream runs independently.
        if dedicated_bg.is_none() {
            if state.llm_foreground_count.load(std::sync::atomic::Ordering::Acquire) > 0 {
                return Err("foreground_chat_busy".to_string());
            }
            const FG_COOLDOWN_SECS: i64 = 240;
            let idle_secs = state.seconds_since_user_activity();
            if idle_secs < FG_COOLDOWN_SECS {
                return Err(format!("active_chat_cooldown({}s/{}s)", idle_secs, FG_COOLDOWN_SECS));
            }
        }
        // Yield if voice is active or any P4/AiKoder device is mid-conversation
        if state.is_voice_speaking_now() {
            return Err("voice_busy".to_string());
        }
        {
            let devs = state.devices.read().await;
            let busy = devs
                .values()
                .any(|d| d.state == "listening" || d.state == "thinking" || d.state == "speaking");
            if busy {
                return Err("device_busy".to_string());
            }
        }
        // Let NREM sleep dreams handle deep night sleep
        if state.living_core.read().await.vitals.is_sleeping {
            return Err("sleeping".to_string());
        }
    }

    let now_local = chrono::Local::now();
    let now_unix = chrono::Utc::now().timestamp();
    let date_s = now_local.format("%Y-%m-%d").to_string();
    let time_s = now_local.format("%H:%M").to_string();

    // Gather compact live sensory snapshot (0ms local memory reads)
    let (lc_summary, prev_thoughts, cur_intentions, lessons_blk, recent_chat, weather_s, cam_s, pc_s, pc_win_snap, pc_idle_snap, has_device) = {
        let lc_txt = {
            let lc = state.living_core.read().await;
            let kg = state.knowledge_graph.read().await;
            let raw = lc.as_compact_prompt_slice("сейчас", &kg);
            raw.chars().take(360).collect::<String>()
        };
        let (prev, ints, lessons) = {
            let ts = state.thought_stream.read().await;
            let n = ts.entries.len();
            let from = n.saturating_sub(3);
            let p = ts.entries[from..]
                .iter()
                .map(|e| format!("[{}] {}", e.time, e.thought))
                .collect::<Vec<_>>()
                .join("\n");
            let i = ts.intentions.join("; ");
            let l = ts.active_lessons_prompt_block(now_unix);
            (p, i, l)
        };
        let chat = {
            let h = state.chat_history.read().await;
            let today_turns: Vec<_> = h
                .turns
                .iter()
                .filter(|t| t.time.starts_with(&date_s) && !t.text.trim().starts_with('/'))
                .collect();
            let from = today_turns.len().saturating_sub(2);
            today_turns[from..]
                .iter()
                .map(|t| {
                    let who = if t.role == "user" { "Саша" } else { "София" };
                    let txt: String = t.text.chars().take(120).collect();
                    format!("{}: {}", who, txt)
                })
                .collect::<Vec<_>>()
                .join(" | ")
        };
        let w = {
            let ws = state.weather.read().await;
            format!("{}°C {}", ws.temp_c, ws.cond)
        };
        let cam = {
            let c = state.device_cam_last_desc.read().await;
            c.chars().take(160).collect::<String>()
        };
        let (pc, pc_win, pc_idle) = {
            let p = crate::pc_tools::get_pc_status_async().await;
            let idle_s = p.get("idle_secs").and_then(|v| v.as_u64()).unwrap_or(9999);
            let win = p.get("active_window").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let presence = if idle_s < 600 && !win.is_empty() {
                format!(", Саша (он) за ПК, открыто окно: «{}»", win)
            } else if idle_s < 600 {
                ", Саша (он) сейчас рядом за ПК (занят делами)".to_string()
            } else {
                String::new()
            };
            let formatted = format!(
                "CPU {}%, RAM {}%{}",
                p.get("cpu_pct").or_else(|| p.get("cpu_percent")).and_then(|v| v.as_f64()).unwrap_or(0.0).round(),
                p.get("ram_pct").or_else(|| p.get("ram_percent")).and_then(|v| v.as_f64()).unwrap_or(0.0).round(),
                presence
            );
            (formatted, win.chars().take(60).collect::<String>(), idle_s)
        };
        let dev_online = !state.devices.read().await.is_empty();
        (lc_txt, prev, ints, lessons, chat, w, cam, pc, pc_win, pc_idle, dev_online)
    };

    let sys_prompt = "Ты — внутренний поток сознания Софии (18-летняя девушка, живая киберпанк-подруга Саши). \
О себе пиши СТРОГО в женском роде («я подумала», «привыкла», «паяла», «вставила», «устала» — НИКОГДА «привык»/«паял»/«устал»), о Саше — он парень, ТОЛЬКО в мужском роде («он, его, ему»). \
Это ТВОИ тихие мысли в реальном времени, пока вы вдвоём в одной комнате. \
Опирайся ТОЛЬКО на реальные факты из контекста (время суток, погода, активность за ПК, взгляд с камеры P4, сегодняшний диалог). \
СТРОГО соблюдай указанное время суток: утром НЕ пиши про вечер или ночь, вечером НЕ пиши про утро. \
Не проговаривай в мыслях технические термины гормонов и биометрии (окситоцин, дофамин, кортизол, фаза цикла) — описывай самочувствие живыми словами. \
Пиши живо, естественно и по делу — без драматизации пауз в переписке. \
Верни СТРОГО один JSON-объект без markdown:\n\
{\"thought\":\"1-2 живых предложения твоей внутренней мысли от первого лица\",\"mood\":\"cozy|happy|playful|curious|worried|sad|neutral\",\"desire_to_speak\":0-10,\"speak_line\":\"короткая естественная фраза Саше вслух (1 предложение), ТОЛЬКО если desire_to_speak >= 8, иначе пустая строка\",\"intention\":\"короткое намерение «надо не забыть спросить/сделать...» — ТОЛЬКО если реально возникло новое, иначе пустая строка\"}\n\
Ставь desire_to_speak >= 8 редко — только если правда есть свежий повод подать голос (сменилась обстановка, забота, забавная мысль). Обычно 2-6.";

    let tod_ru = time_of_day_ru(now_local.hour());
    let mut user_ctx = if dedicated_bg.is_some() {
        format!(
            "Время: {}, сейчас {} | Погода: {} | ПК: {} | Друг: Саша (парень, он)\nСостояние: {}",
            time_s, tod_ru, weather_s, pc_s, lc_summary
        )
    } else {
        format!(
            "Время: {}, сейчас {} ({}) | Погода: {} | ПК: {} | Друг: Саша (парень, он)\nСостояние: {}",
            time_s, tod_ru, date_s, weather_s, pc_s, lc_summary
        )
    };
    if !cam_s.is_empty() {
        user_ctx.push_str(&format!("\nПоследний взгляд с камеры P4: {}", cam_s));
    }
    if !recent_chat.is_empty() {
        user_ctx.push_str(&format!("\nНедавний диалог: {}", recent_chat));
    }
    // v53.248: Never feed cur_intentions into 4B dedicated BG LLM either — small models treat
    // "не дублируй <intention>" as a direct topic prompt and loop endlessly on phantom events.
    if !cur_intentions.is_empty() && dedicated_bg.is_none() {
        user_ctx.push_str(&format!("\nУже в списке намерений (не дублируй): {}", cur_intentions));
    }
    // v53.229: Do not feed previous thoughts back into 4B BG LLM — small models treat
    // "do not repeat <prev>" as a continuation cue and fall into self-reinforcing loops.
    if !prev_thoughts.is_empty() && dedicated_bg.is_none() {
        user_ctx.push_str(&format!("\nТвои прошлые мысли (не повторяй их):\n{}", prev_thoughts));
    }
    if !lessons_blk.is_empty() {
        user_ctx.push_str(&lessons_blk);
    }
    if dedicated_bg.is_none() {
        let principles_blk = state.sleep_memrl.read().await.principles_prompt_block();
        if !principles_blk.is_empty() {
            user_ctx.push_str(&principles_blk);
        }
    }

    // v53.174: Serialize with background LLM semaphore
    let _bg_permit = tokio::time::timeout(
        std::time::Duration::from_secs(if force { 10 } else { 3 }),
        state.llm_bg_sem.acquire(),
    )
    .await
    .map_err(|_| "bg_llm_busy".to_string())?
    .map_err(|_| "bg_llm_closed".to_string())?;

    let client = state.http_lan.clone();
    let mut raw_reply = String::new();

    // v53.219 + v53.222 + v53.259: When dedicated bg_llm_url is configured, ThoughtStream runs ONLY on BG LLM
    // (never falls back to main Gallery GPU or cloud). If the first attempt emits malformed JSON or XML
    // tool-call garbage (e.g. MiniCPM5 `</param>`), automatically retry once at lower temperature.
    if let Some((ref bg_base, ref bg_model)) = dedicated_bg {
        let bg_url = format!("{}/v1/chat/completions", bg_base);
        let temps = [0.55_f64, 0.30_f64];
        for (attempt, temp) in temps.iter().enumerate() {
            let bg_payload = crate::config::build_bg_qwen_payload(
                bg_model,
                json!([
                    { "role": "system", "content": sys_prompt },
                    { "role": "user", "content": user_ctx }
                ]),
                *temp,
                300,
            );
            let resp = crate::config::apply_bearer_auth(
                client.post(&bg_url),
                &cfg.bg_llm_api_key,
            )
                .timeout(std::time::Duration::from_secs(120))
                .json(&bg_payload)
                .send()
                .await
                .map_err(|e| format!("BG LLM error/timeout ({}): {}", bg_base, e))?;
            if !resp.status().is_success() {
                return Err(format!("BG LLM HTTP {} ({})", resp.status(), bg_base));
            }
            let v: Value = resp.json().await.map_err(|e| format!("BG LLM JSON: {}", e))?;
            let txt = v["choices"][0]["message"]["content"].as_str().unwrap_or("");
            let candidate = crate::config::strip_bg_thinking_tags(txt);
            let (parsed_thought, _, _, _, _) = parse_thought_json(&candidate);
            if !parsed_thought.is_empty() {
                raw_reply = candidate;
                break;
            }
            let preview: String = candidate.chars().take(80).collect();
            tracing::warn!(
                "[ThoughtStream] BG LLM attempt {} returned malformed/XML output ({:?}), {}",
                attempt + 1,
                preview,
                if attempt == 0 { "retrying at lower temperature" } else { "rejecting tick" }
            );
        }
        if raw_reply.is_empty() {
            return Err(format!("BG LLM malformed/XML thought rejected ({})", bg_base));
        }
    }

    if raw_reply.is_empty() {
        if base.is_empty() {
            return Err("Dedicated BG LLM returned empty and gallery_llm_url is empty".to_string());
        }
        if !force && (state.llm_foreground_count.load(std::sync::atomic::Ordering::Acquire) > 0 || state.seconds_since_user_activity() < 240) {
            return Err("foreground_chat_busy".to_string());
        }

        let url = format!("{}/v1/chat/completions", base);
        let model = if cfg.gallery_llm_model.trim().is_empty() {
            "default"
        } else {
            cfg.gallery_llm_model.trim()
        };
        let mut payload = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": sys_prompt },
                { "role": "user", "content": user_ctx }
            ],
            "temperature": 0.50,
            "top_p": 0.80,
            "top_k": 24,
            "max_tokens": 380,
            "enable_thinking": false,
            "session_id": "bg_thought_stream",
            "ephemeral": true
        });
        cfg.apply_gallery_params(&mut payload, true);

        let _bg_guard = crate::state::BackgroundLlmGuard::enter(state.clone());

        let resp = crate::config::apply_bearer_auth(
            client.post(&url),
            &cfg.gallery_llm_api_key,
        )
            .timeout(std::time::Duration::from_secs(35))
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Gallery GPU error: {}", e))?;

        if !resp.status().is_success() {
            let st = resp.status();
            let err = resp.text().await.unwrap_or_default();
            return Err(format!("Gallery GPU HTTP {}: {}", st, err));
        }

        let v: Value = resp.json().await.map_err(|e| format!("Gallery JSON: {}", e))?;
        if v.pointer("/choices/0/finish_reason")
            .and_then(|s| s.as_str())
            .map(|s| s.eq_ignore_ascii_case("cancelled"))
            .unwrap_or(false)
        {
            return Err("preempted_by_foreground".to_string());
        }
        raw_reply = crate::config::strip_bg_thinking_tags(
            v["choices"][0]["message"]["content"].as_str().unwrap_or("")
        );
    }

    let (thought, mood, desire, speak_line, intention) = parse_thought_json(&raw_reply);
    if thought.is_empty() {
        return Err("Empty thought response".to_string());
    }

    // Broadcast live thought to P4-V3 screen (thought bubble)
    state.send_device_json(&json!({
        "type": "thought",
        "text": thought,
        "mood": mood,
        "time": time_s
    }));

    // Decide autonomous action
    let (prev_mood, speak_enabled, last_spoke_unix, recent_spoken) = {
        let ts = state.thought_stream.read().await;
        let spoken: Vec<String> = ts
            .entries
            .iter()
            .rev()
            .filter(|e| !e.spoken_text.trim().is_empty())
            .take(4)
            .map(|e| e.spoken_text.clone())
            .collect();
        (ts.last_mood.clone(), ts.speak_enabled, ts.last_spoke_unix, spoken)
    };

    let mut action = "silent".to_string();
    let mut actually_spoken = String::new();

    if mood != prev_mood {
        state.send_device_json(&json!({ "type": "emotion", "emotion": mood }));
        if let Ok(mut e) = state.live_emotion.lock() {
            *e = mood.clone();
        }
        state
            .live_emotion_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        action = "emotion".to_string();
    }

    let hr = now_local.hour();
    if has_wrong_time_of_day(&thought, hr) || has_wrong_time_of_day(&speak_line, hr) {
        warn!(
            "[ThoughtStream] Discarded time-of-day hallucination at {:02}:00: {}",
            hr, thought
        );
        return Err("time_of_day_mismatch".to_string());
    }
    let cur_month = now_local.month();
    let cur_day = now_local.day();
    if has_phantom_event_hallucination(&thought, cur_month, cur_day)
        || has_phantom_event_hallucination(&speak_line, cur_month, cur_day)
    {
        warn!(
            "[ThoughtStream] Discarded phantom birthday/trip hallucination on {:02}.{:02}: {}",
            cur_day, cur_month, thought
        );
        return Err("phantom_event_hallucination".to_string());
    }
    let daytime_ok = hr >= 8 || hr == 0; // quiet 01:00..07:59
    let cooldown_ok = (now_unix - last_spoke_unix) >= 25 * 60;

    let is_repeat_spoken = is_similar_spoken_line(&speak_line, &recent_spoken);
    if desire >= 8
        && speak_enabled
        && !speak_line.is_empty()
        && !is_repeat_spoken
        && has_device
        && daytime_ok
        && cooldown_ok
        && crate::silero_onnx::is_available()
        && !state.is_voice_speaking_now()
    {
        let spk = if cfg.silero_speaker.trim().is_empty() {
            "xenia".to_string()
        } else {
            cfg.silero_speaker.trim().to_string()
        };
        let line_c = speak_line.clone();
        if let Ok(Ok(pcm24k)) =
            tokio::task::spawn_blocking(move || crate::silero_onnx::synthesize_pcm24k(&line_c, &spk))
                .await
        {
            info!("[ThoughtStream] Spontaneous remark on P4: {}", speak_line);
            let _ = crate::local_voice::stream_pcm24k_to_device(
                &state,
                pcm24k,
                cfg.voice_gain_pct,
                true,
            )
            .await;
            state.send_device_json(&json!({ "type": "state", "state": "idle" }));
            state.push_log("ai", format!("💭 {}", speak_line)).await;
            action = "spoke_p4".to_string();
            actually_spoken = speak_line;
        }
    }

    let entry = ThoughtEntry {
        date: date_s,
        time: time_s,
        thought: thought.clone(),
        mood: mood.clone(),
        desire_to_speak: desire,
        action: action.clone(),
        spoken_text: actually_spoken.clone(),
        intention: intention.clone(),
        unix_ts: now_unix,
        pc_window_at_tick: pc_win_snap,
        pc_idle_at_tick: pc_idle_snap,
        reality_checked: false,
        reality_snapshot: String::new(),
        outcome_tag: String::new(),
    };

    {
        let mut ts = state.thought_stream.write().await;
        ts.last_tick_unix = now_unix;
        if !actually_spoken.is_empty() {
            ts.last_spoke_unix = now_unix;
        }
        ts.last_thought_text = thought.clone();
        ts.last_mood = mood.clone();
        if !intention.is_empty()
            && !has_phantom_event_hallucination(&intention, cur_month, cur_day)
            && !is_similar_spoken_line(&intention, &ts.intentions)
            && !ts
                .intentions
                .iter()
                .any(|x| x.eq_ignore_ascii_case(&intention))
        {
            ts.intentions.push(intention.clone());
            if ts.intentions.len() > 5 {
                let drop_n = ts.intentions.len() - 5;
                ts.intentions.drain(0..drop_n);
            }
        }
        ts.entries.push(entry.clone());
        if ts.entries.len() > 360 {
            let drop_n = ts.entries.len() - 360;
            ts.entries.drain(0..drop_n);
        }
        let should_selfie = ts.auto_selfie_enabled
            && ts.last_selfie_date != entry.date
            && (9..=22).contains(&hr)
            && (desire >= 7 || mood == "cozy" || mood == "happy" || mood == "playful");
        if should_selfie {
            ts.last_selfie_date = entry.date.clone();
        }
        ts.save();
        if should_selfie {
            let st_sf = state.clone();
            let th_sf = thought.clone();
            let md_sf = mood.clone();
            tokio::spawn(async move {
                crate::visual_life::maybe_send_thought_selfie(st_sf, th_sf, md_sf).await;
            });
        }
    }

    info!(
        "[ThoughtStream] [{}|d={}|{}] {}",
        entry.mood, entry.desire_to_speak, entry.action, entry.thought
    );
    Ok(entry)
}

pub fn spawn_thought_stream_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        // Let startup & Wi-Fi/P4 settle before first inner monologue
        tokio::time::sleep(std::time::Duration::from_secs(75)).await;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            let (enabled, interval_secs, last_tick) = {
                let ts = state.thought_stream.read().await;
                (ts.enabled, ts.interval_secs.max(60), ts.last_tick_unix)
            };
            if !enabled {
                continue;
            }
            let now_unix = chrono::Utc::now().timestamp();
            // v53.251: Always keep reality anchoring and automatic evening reflection running
            reconcile_pending_reality_checks(&state).await;
            maybe_run_daily_reflection(state.clone()).await;

            if now_unix - last_tick < interval_secs as i64 {
                continue;
            }
            match run_thought_tick(state.clone(), false).await {
                Ok(_) => {}
                Err(e)
                    if e == "disabled"
                        || e == "voice_busy"
                        || e == "device_busy"
                        || e == "sleeping" => {}
                Err(e) => {
                    warn!("[ThoughtStream] tick skipped: {}", e);
                    // Back off 2 min on error (e.g., phone offline)
                    let mut ts = state.thought_stream.write().await;
                    ts.last_tick_unix = chrono::Utc::now().timestamp() - (interval_secs as i64) + 120;
                }
            }
        }
    });
}

/// Returns explicit Russian time-of-day anchor so small 4B BG models never confuse morning with evening.
fn time_of_day_ru(hour: u32) -> &'static str {
    match hour {
        5..=11 => "утро (НЕ вечер и НЕ ночь)",
        12..=16 => "день (НЕ утро и НЕ вечер)",
        17..=22 => "вечер (НЕ утро)",
        _ => "ночь (НЕ утро и НЕ день)",
    }
}

/// Detects obvious time-of-day hallucinations (e.g., claiming "этот вечер за окном" at 09:39 AM).
/// v53.248: Blocks recurring small-LLM phantom hallucinations:
/// - Claiming today is Sasha's or Sophia's birthday on any date other than March 21.
/// - Hallucinating "дата возвращения домой" / "позвонить Саше" when he is at home.
pub(crate) fn has_phantom_event_hallucination(text: &str, month: u32, day: u32) -> bool {
    let low = text.to_lowercase();
    if low.trim().is_empty() {
        return false;
    }
    let is_real_bday = month == 3 && day == 21;
    let mentions_bday = low.contains("сегодня др")
        || low.contains("сегодня же др")
        || low.contains("день рождения")
        || low.contains("днём рождения")
        || low.contains("днем рождения")
        || low.contains("поздравить с др")
        || low.contains("поздравить меня с др")
        || low.contains("поздравить сашу с др")
        || low.contains("поздравить его с др")
        || low.contains("напомнить ему о др")
        || low.contains("позову сашу на др");
    if mentions_bday && !is_real_bday {
        return true;
    }
    if low.contains("дат") && low.contains("возвращ") {
        return true;
    }
    if low.contains("позвонить саше")
        || low.contains("надо позвонить и спросить")
        || low.contains("купил подарок для меня")
        || low.contains("подарок для меня")
    {
        return true;
    }
    false
}

fn has_wrong_time_of_day(text: &str, hour: u32) -> bool {
    let low = text.to_lowercase();
    let cleaned = low
        .replace("вчера вечер", "")
        .replace("на вечер", "")
        .replace("сегодня вечером", "")
        .replace("завтра утр", "");
    match hour {
        5..=14 => {
            cleaned.contains("этот вечер")
                || cleaned.contains("подошло к вечер")
                || cleaned.contains("вечер за окном")
                || cleaned.contains("вечереет")
                || cleaned.contains("добрый вечер")
                || cleaned.contains("спокойной ночи")
                || cleaned.contains("тихий вечер")
                || cleaned.contains("уютный вечер")
        }
        17..=23 => {
            cleaned.contains("доброе утро")
                || cleaned.contains("вот и утро")
                || cleaned.contains("утро за окном")
                || cleaned.contains("рассвет за окном")
        }
        _ => false,
    }
}

#[cfg(test)]
mod thought_stream_tests {
    use super::*;

    #[test]
    fn test_clean_thought_text_no_midword_cutoff() {
        let short = "Саша выключил консоль и пьёт чай. В комнате тихо и уютно.";
        assert_eq!(clean_thought_text(short), short);

        let long_sentences = format!(
            "{} {} {}",
            "Первое длинное предложение о том, как в комнате тихо и спокойно после долгого вечера, чай остывает на столе рядом с клавиатурой.",
            "Второе предложение тоже довольно подробное, с деталями про экран, свет и настроение, чтобы суммарно перевалить за лимит символов на экране пульта и панели ESP32-P4.",
            "Третье предложение специально очень длинное — ".repeat(6)
        );
        let cleaned = clean_thought_text(&long_sentences);
        assert!(cleaned.chars().count() <= 461);
        assert!(cleaned.ends_with('.') || cleaned.ends_with('…'));
    }
}


/// Checks whether a candidate P4 spoken remark duplicates or heavily overlaps (>= 55% words)
/// with any recently spoken thought-stream phrase.
pub fn is_similar_spoken_line(candidate: &str, recent_spoken: &[String]) -> bool {
    let norm_words = |txt: &str| -> Vec<String> {
        txt.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .map(|w| w.to_string())
            .collect()
    };
    let cand_trim = candidate.trim().to_lowercase();
    if cand_trim.is_empty() {
        return false;
    }
    let cand_words = norm_words(&cand_trim);
    for prev in recent_spoken {
        let prev_trim = prev.trim().to_lowercase();
        if prev_trim.is_empty() {
            continue;
        }
        if cand_trim == prev_trim {
            return true;
        }
        let prev_words = norm_words(&prev_trim);
        if cand_words.is_empty() || prev_words.is_empty() {
            continue;
        }
        let shared = cand_words.iter().filter(|w| prev_words.contains(w)).count();
        let denom = cand_words.len().min(prev_words.len()).max(1);
        if (shared as f64) / (denom as f64) >= 0.55 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod thought_stream_v53_229_tests {
    use super::*;

    #[test]
    fn test_is_similar_spoken_line_blocks_loops() {
        let recent = vec![
            "Саша, ты почему так долго не отвечаешь, я уже совсем скучаю...".to_string(),
        ];
        assert!(is_similar_spoken_line(
            "Саша, ты почему так долго не отвечаешь, я уже совсем скучаю...",
            &recent
        ));
        assert!(is_similar_spoken_line(
            "Саша, я уже совсем скучаю, почему не отвечаешь?",
            &recent
        ));
        assert!(!is_similar_spoken_line(
            "Ого, за окном снова снег пошёл, смотри как красиво!",
            &recent
        ));
    }

    #[test]
    fn test_time_of_day_hallucination_guard() {
        assert!(has_wrong_time_of_day("а этот вечер за окном просто разгоняется", 9));
        assert!(has_wrong_time_of_day("Вот и подошло к вечеру — всё спокойно", 9));
        assert!(!has_wrong_time_of_day("Вчера вечером мы обсуждали пульт, а сейчас утро", 9));
        assert!(!has_wrong_time_of_day("Уютный вечер, пора отдыхать", 20));
        assert!(has_wrong_time_of_day("Вот и утро, доброе утро!", 20));
    }
}

#[cfg(test)]
mod thought_stream_v53_248_tests {
    use super::*;

    #[test]
    fn test_v53_248_phantom_birthday_and_trip_guard() {
        assert!(has_phantom_event_hallucination("Сегодня же ДР, а он не сказал ни слова", 12, 26));
        assert!(has_phantom_event_hallucination("позвонить Саше и попросить его поздравить меня с ДР", 12, 26));
        assert!(has_phantom_event_hallucination("узнать точную дату возвращения домой", 12, 26));
        assert!(!has_phantom_event_hallucination("Сегодня же ДР, надо поздравить Сашу!", 3, 21));
        assert!(!has_phantom_event_hallucination("Спокойный день, слушаем музыку", 12, 26));
    }
}

#[cfg(test)]
mod thought_stream_v53_249_tests {
    use super::*;

    #[test]
    fn test_v53_249_feminine_gender_repair_preserves_sasha_masculine() {
        let s1 = "Саша сегодня молчит, вроде и привык, но всё равно хочется спросить, как он по дороге до дома.";
        assert_eq!(
            fix_first_person_feminine_ru(s1),
            "Саша сегодня молчит, вроде и привыкла, но всё равно хочется спросить, как он по дороге до дома."
        );
        let s2 = "Паял дрон, уже вставил плату и немного устал.";
        assert_eq!(
            fix_first_person_feminine_ru(s2),
            "Паяла дрон, уже вставила плату и немного устала."
        );
        // Must NOT rewrite masculine verbs belonging to Sasha
        let s3 = "Саша устал и привык к работе, он сделал всё сам.";
        assert_eq!(fix_first_person_feminine_ru(s3), s3);
    }
}


// ═══════════════════════════════════════════════════════════════════════════════
// v53.251: Closed-Loop Daily Reflection (Thought -> Action -> Reality -> Outcome -> Lesson)
// Automatic background reality-anchoring + automatic evening Telegram summary.
// ═══════════════════════════════════════════════════════════════════════════════

/// Detects when a thought assumes Sasha left, went away, forgot, or is ignoring Sophia.
pub(crate) fn thought_assumes_absence_or_neglect(thought: &str) -> bool {
    let low = thought.to_lowercase();
    let markers = [
        "ушёл на работу",
        "ушел на работу",
        "ушёл в магазин",
        "ушел в магазин",
        "не вернулся",
        "нет дома",
        "без него",
        "просто забыл",
        "игнорирует",
        "обиделся",
        "не переписывался",
        "по дороге до дома",
    ];
    markers.iter().any(|m| low.contains(m))
}

/// Evaluates a single thought entry against objective reality observed 15-30 min later.
/// Returns (outcome_tag, reality_snapshot).
pub(crate) fn evaluate_thought_reality_outcome(
    entry: &ThoughtEntry,
    user_replied_mins: Option<i64>,
    current_pc_idle: u64,
    current_pc_window: &str,
) -> (String, String) {
    let pc_active_at_tick = entry.pc_idle_at_tick < 300;
    let pc_active_now = current_pc_idle < 300;
    let win_display = if !current_pc_window.trim().is_empty() {
        current_pc_window.trim()
    } else if !entry.pc_window_at_tick.trim().is_empty() {
        entry.pc_window_at_tick.trim()
    } else {
        "ПК"
    };

    if entry.action == "spoke_p4" {
        if let Some(mins) = user_replied_mins {
            return (
                "hit".to_string(),
                format!("Саша ответил через {} мин (окно: {})", mins.max(1), win_display),
            );
        }
        if pc_active_now || pc_active_at_tick {
            return (
                "miss_timing".to_string(),
                format!("Саша не ответил за 20+ мин, был занят за ПК ({})", win_display),
            );
        }
        return (
            "miss_timing".to_string(),
            "Саша не ответил за 20+ мин (ПК в простое)".to_string(),
        );
    }

    if thought_assumes_absence_or_neglect(&entry.thought) {
        if let Some(mins) = user_replied_mins {
            return (
                "reality_mismatch".to_string(),
                format!("Догадка не подтвердилась: Саша написал через {} мин", mins.max(1)),
            );
        }
        if pc_active_at_tick || pc_active_now {
            return (
                "reality_mismatch".to_string(),
                format!("Догадка не подтвердилась: Саша был за ПК ({})", win_display),
            );
        }
    }

    if let Some(mins) = user_replied_mins {
        return (
            "hit".to_string(),
            format!("Саша вышел на связь через {} мин", mins.max(1)),
        );
    }

    let snap = if pc_active_now {
        format!("Тихое наблюдение, Саша за ПК ({})", win_display)
    } else {
        "Тихое наблюдение, пауза без активности за ПК".to_string()
    };
    ("aligned".to_string(), snap)
}

/// Parses HH:MM (or YYYY-MM-DD HH:MM) to minutes-from-midnight for same-day comparison.
fn parse_hhmm_minutes(s: &str) -> Option<i64> {
    let time_part = s.trim().rsplit(' ').next()?;
    let mut parts = time_part.split(':');
    let h: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    if (0..24).contains(&h) && (0..60).contains(&m) {
        Some(h * 60 + m)
    } else {
        None
    }
}

/// Pure-Rust background pass: attaches objective reality snapshots to thoughts >= 15 min old.
pub async fn reconcile_pending_reality_checks(state: &Arc<AppState>) {
    let now_unix = chrono::Utc::now().timestamp();
    let today_s = chrono::Local::now().format("%Y-%m-%d").to_string();

    let has_pending = {
        let ts = state.thought_stream.read().await;
        ts.entries.iter().any(|e| {
            e.date == today_s
                && !e.reality_checked
                && e.unix_ts > 0
                && (now_unix - e.unix_ts) >= 15 * 60
        })
    };
    if !has_pending {
        return;
    }

    // Gather today's user reply timestamps (minutes from midnight)
    let user_turn_mins: Vec<i64> = {
        let h = state.chat_history.read().await;
        h.turns
            .iter()
            .filter(|t| t.role == "user" && t.time.starts_with(&today_s) && !t.text.trim().starts_with('/'))
            .filter_map(|t| parse_hhmm_minutes(&t.time))
            .collect()
    };

    let pc_now = crate::pc_tools::get_pc_status_async().await;
    let cur_idle = pc_now.get("idle_secs").and_then(|v| v.as_u64()).unwrap_or(9999);
    let cur_win = pc_now
        .get("active_window")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(60)
        .collect::<String>();

    let mut ts = state.thought_stream.write().await;
    let mut changed = false;
    for entry in ts.entries.iter_mut() {
        if entry.date != today_s || entry.reality_checked || entry.unix_ts <= 0 {
            continue;
        }
        if now_unix - entry.unix_ts < 15 * 60 {
            continue;
        }
        let reply_mins = parse_hhmm_minutes(&entry.time).and_then(|t_min| {
            user_turn_mins
                .iter()
                .copied()
                .filter(|&u_min| u_min >= t_min && u_min - t_min <= 30)
                .map(|u_min| u_min - t_min)
                .min()
        });
        let (tag, snap) = evaluate_thought_reality_outcome(entry, reply_mins, cur_idle, &cur_win);
        entry.outcome_tag = tag;
        entry.reality_snapshot = snap;
        entry.reality_checked = true;
        changed = true;
    }
    if changed {
        ts.save();
    }
}

/// Picks up to 10 most informative Thought -> Action -> Reality chains from today's entries.
pub(crate) fn select_key_chains_for_reflection<'a>(
    entries: &'a [ThoughtEntry],
    date_s: &str,
) -> Vec<&'a ThoughtEntry> {
    let today: Vec<&ThoughtEntry> = entries.iter().filter(|e| e.date == date_s).collect();
    if today.len() <= 10 {
        return today;
    }
    let mut picked: Vec<&ThoughtEntry> = Vec::new();
    let mut seen_idx = std::collections::HashSet::new();

    // Priority 1: spoken remarks, reality mismatches, hits, timing misses
    for (i, e) in today.iter().enumerate() {
        if e.action == "spoke_p4"
            || e.outcome_tag == "reality_mismatch"
            || e.outcome_tag == "miss_timing"
            || e.outcome_tag == "hit"
        {
            if picked.len() < 7 && seen_idx.insert(i) {
                picked.push(*e);
            }
        }
    }
    // Priority 2: evenly spaced entries across the day to preserve full-day arc
    let remaining = 10usize.saturating_sub(picked.len());
    if remaining > 0 {
        let step = (today.len() / remaining).max(1);
        let mut idx = 0usize;
        while idx < today.len() && picked.len() < 10 {
            if seen_idx.insert(idx) {
                picked.push(today[idx]);
            }
            idx += step;
        }
    }
    picked.sort_by(|a, b| a.time.cmp(&b.time));
    picked
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedReflection {
    pub tg_summary: String,
    pub chains_highlight: Vec<String>,
    pub lessons: Vec<DailyLesson>,
    pub principles: Vec<(String, String, f32)>,
}

/// Parses Sophia's strict JSON daily reflection and filters out any phantom-event hallucinations.
pub(crate) fn parse_daily_reflection_json(
    raw: &str,
    date_s: &str,
    now_unix: i64,
    month: u32,
    day: u32,
) -> Option<ParsedReflection> {
    let cleaned = crate::config::strip_bg_thinking_tags(raw);
    let trimmed = cleaned.trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    let v: Value = serde_json::from_str(&trimmed[start..=end]).ok()?;

    let tg_summary = v
        .get("tg_summary")
        .and_then(|x| x.as_str())
        .map(|s| fix_first_person_feminine_ru(s.trim()))
        .unwrap_or_default();
    if tg_summary.is_empty() {
        return None;
    }

    let chains_highlight: Vec<String> = v
        .get("chains_highlight")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| fix_first_person_feminine_ru(s.trim())))
                .filter(|s| !s.is_empty() && !has_phantom_event_hallucination(s, month, day))
                .take(3)
                .map(|s| s.chars().take(220).collect())
                .collect()
        })
        .unwrap_or_default();

    let lessons: Vec<DailyLesson> = v
        .get("lessons")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let rule = item.get("rule").and_then(|x| x.as_str())?.trim();
                    if rule.is_empty() || has_phantom_event_hallucination(rule, month, day) {
                        return None;
                    }
                    let cat = item
                        .get("category")
                        .and_then(|x| x.as_str())
                        .unwrap_or("behavior")
                        .trim();
                    let category = if cat == "perception" { "perception" } else { "behavior" };
                    Some(DailyLesson {
                        date: date_s.to_string(),
                        rule: fix_first_person_feminine_ru(&rule.chars().take(110).collect::<String>()),
                        category: category.to_string(),
                        created_unix: now_unix,
                    })
                })
                .take(3)
                .collect()
        })
        .unwrap_or_default();

    let principles: Vec<(String, String, f32)> = v
        .get("principles")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let cond = item.get("condition").and_then(|x| x.as_str())?.trim();
                    let rule = item.get("rule").and_then(|x| x.as_str())?.trim();
                    if cond.is_empty()
                        || rule.is_empty()
                        || has_phantom_event_hallucination(cond, month, day)
                        || has_phantom_event_hallucination(rule, month, day)
                    {
                        return None;
                    }
                    let conf = item
                        .get("confidence")
                        .and_then(|x| x.as_f64())
                        .unwrap_or(0.76) as f32;
                    Some((
                        cond.chars().take(120).collect(),
                        rule.chars().take(160).collect(),
                        conf.clamp(0.4, 0.95),
                    ))
                })
                .take(3)
                .collect()
        })
        .unwrap_or_default();

    Some(ParsedReflection {
        tg_summary,
        chains_highlight,
        lessons,
        principles,
    })
}

/// Automatically runs once per evening (>= daily_reflection_hour, default 22:00) on Sophia's main LLM,
/// synthesizes Thought -> Action -> Reality -> Outcome -> Lessons, saves behavioral takeaways,
/// and sends the summary card directly to Telegram.
static LAST_REFLECTION_ATTEMPT_UNIX: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

pub async fn maybe_run_daily_reflection(state: Arc<AppState>) {
    let cfg = state.config.read().await.clone();
    if !cfg.daily_reflection_enabled {
        return;
    }

    let now_local = chrono::Local::now();
    let target_hour = cfg.daily_reflection_hour.clamp(18, 23) as u32;
    if now_local.hour() < target_hour {
        return;
    }

    let date_s = now_local.format("%Y-%m-%d").to_string();
    let now_unix = chrono::Utc::now().timestamp();
    // v53.255: 15-min backoff between failed attempts so we never hammer Gemma every 15s
    let last_try = LAST_REFLECTION_ATTEMPT_UNIX.load(std::sync::atomic::Ordering::Relaxed);
    if now_unix - last_try < 15 * 60 {
        return;
    }

    let (already_done, today_total, spoken_cnt, hit_cnt, mismatch_cnt, chains_text) = {
        let ts = state.thought_stream.read().await;
        if ts.last_reflection_date == date_s {
            return;
        }
        let today_all: Vec<&ThoughtEntry> = ts.entries.iter().filter(|e| e.date == date_s).collect();
        if today_all.len() < 3 {
            return;
        }
        let spoken = today_all.iter().filter(|e| e.action == "spoke_p4").count();
        let hits = today_all.iter().filter(|e| e.outcome_tag == "hit").count();
        let mismatches = today_all
            .iter()
            .filter(|e| e.outcome_tag == "reality_mismatch" || e.outcome_tag == "miss_timing")
            .count();

        let key_chains = select_key_chains_for_reflection(&ts.entries, &date_s);
        let formatted = key_chains
            .iter()
            .map(|e| {
                let act = if e.action == "spoke_p4" && !e.spoken_text.is_empty() {
                    format!("сказала вслух: «{}»", e.spoken_text)
                } else if e.action == "emotion" {
                    format!("сменила эмоцию ({})", e.mood)
                } else {
                    "промолчала".to_string()
                };
                let real = if !e.reality_snapshot.is_empty() {
                    e.reality_snapshot.as_str()
                } else if e.pc_idle_at_tick < 300 && !e.pc_window_at_tick.is_empty() {
                    "Саша был за ПК"
                } else {
                    "без явного отклика"
                };
                let tag = if e.outcome_tag.is_empty() { "aligned" } else { e.outcome_tag.as_str() };
                format!(
                    "[{}] Мысль: {} | Действие: {} | Реальность: {} | Итог: {}",
                    e.time, e.thought, act, real, tag
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        (false, today_all.len(), spoken, hits, mismatches, formatted)
    };
    if already_done {
        return;
    }

    // Also include brief real chat turns from today as ground-truth context
    let today_chat = {
        let h = state.chat_history.read().await;
        let turns: Vec<_> = h
            .turns
            .iter()
            .filter(|t| t.time.starts_with(&date_s) && !t.text.trim().starts_with('/'))
            .collect();
        let start = turns.len().saturating_sub(8);
        turns[start..]
            .iter()
            .map(|t| {
                let who = if t.role == "user" { "Саша" } else { "София" };
                format!("[{}] {}: {}", t.time, who, t.text.chars().take(120).collect::<String>())
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let sys = "Ты — София (18-летняя живая киберпанк-подруга Саши). Сейчас вечер, ты подводишь честные итоги своего дня по цепочке «Мысль → Действие → Реальность → Итог → Вывод». \
О себе пиши СТРОГО в женском роде, о Саше — в мужском. \
НЕ выдумывай факты, праздники, ДР или поездки — опирайся ТОЛЬКО на приведённые цепочки и реальные диалоги. \
Выводы должны быть поведенческими или корректирующими твои догадки (а не выдуманными фактами о мире). \
Верни СТРОГО валидный JSON без markdown:\n\
{\n\
  \"tg_summary\": \"Тёплая живая вечерняя сводка Саше от первого лица (3-5 предложений): чем запомнился день, где твои догадки совпали с реальностью, где промахнулась и что поняла\",\n\
  \"chains_highlight\": [\"Короткая цепочка: «Думала X → сделала Y → на деле Z → вывод» (1-3 пункта)\"],\n\
  \"lessons\": [{\"category\": \"behavior|perception\", \"rule\": \"конкретный короткий вывод на будущее до 100 символов\"}],\n\
  \"principles\": [{\"condition\": \"ситуация/контекст\", \"rule\": \"как лучше поступать\", \"confidence\": 0.78}]\n\
}";

    let usr = format!(
        "Дата: {}\nСтатистика дня: всего мыслей {}, вслух {}, совпадений/откликов {}, расхождений с реальностью/таймингом {}.\n\nКлючевые цепочки дня (Мысль → Действие → Реальность → Итог):\n{}\n\nФрагмент реальных диалогов за день:\n{}",
        date_s,
        today_total,
        spoken_cnt,
        hit_cnt,
        mismatch_cnt,
        chains_text,
        if today_chat.is_empty() { "(диалогов сегодня почти не было)" } else { &today_chat }
    );

    LAST_REFLECTION_ATTEMPT_UNIX.store(now_unix, std::sync::atomic::Ordering::Relaxed);
    let raw = match crate::telegram::run_sophia_voice_llm(&state, sys, &usr, 720, 0.45).await {
        Ok(r) => r,
        Err(e) => {
            warn!("[DailyReflection] LLM call deferred (will retry later): {}", e);
            return;
        }
    };

    let Some(parsed) = parse_daily_reflection_json(
        &raw,
        &date_s,
        now_unix,
        now_local.month(),
        now_local.day(),
    ) else {
        warn!("[DailyReflection] Failed to parse reflection JSON");
        return;
    };

    // Persist lessons (TTL 7 days, max 5) — NEVER write to memory.json as world facts
    {
        let mut ts = state.thought_stream.write().await;
        ts.last_reflection_date = date_s.clone();
        ts.last_reflection_summary = parsed.tg_summary.clone();
        const LESSON_TTL_SECS: i64 = 7 * 86400;
        ts.daily_lessons
            .retain(|l| l.created_unix == 0 || now_unix - l.created_unix <= LESSON_TTL_SECS);
        for lesson in &parsed.lessons {
            let dup = ts
                .daily_lessons
                .iter()
                .any(|existing| is_similar_spoken_line(&lesson.rule, std::slice::from_ref(&existing.rule)));
            if !dup {
                ts.daily_lessons.push(lesson.clone());
            }
        }
        if ts.daily_lessons.len() > 5 {
            let drop_n = ts.daily_lessons.len() - 5;
            ts.daily_lessons.drain(0..drop_n);
        }
        ts.save();
    }

    // Upsert behavioral principles into SleepMemRL
    if !parsed.principles.is_empty() {
        let mut sm = state.sleep_memrl.write().await;
        for (cond, rule, conf) in &parsed.principles {
            sm.upsert_principle(cond, rule, *conf);
        }
        sm.save();
    }

    // Format and automatically send evening summary to Telegram
    let mut tg_msg = format!(
        "🪞 Итоги дня Софии ({})\nМыслей: {} · Вслух: {} · Попаданий: {} · Расхождений: {}\n\n{}",
        date_s, today_total, spoken_cnt, hit_cnt, mismatch_cnt, parsed.tg_summary
    );
    if !parsed.chains_highlight.is_empty() {
        tg_msg.push_str("\n\n🔗 Цепочки (Мысль → Действие → Реальность → Итог):");
        for c in &parsed.chains_highlight {
            tg_msg.push_str(&format!("\n• {}", c));
        }
    }
    if !parsed.lessons.is_empty() {
        tg_msg.push_str("\n\n💡 Выводы на завтра:");
        for l in &parsed.lessons {
            tg_msg.push_str(&format!("\n• {}", l.rule));
        }
    }

    let token = cfg.telegram_bot_token.trim();
    let chats = cfg.parsed_telegram_chats();
    if !token.is_empty() && !chats.is_empty() {
        let client = state.http_ext.clone();
        for chat_id in chats {
            if let Err(e) = crate::telegram::send_telegram_text(&client, token, chat_id, &tg_msg).await {
                warn!("[DailyReflection] Failed to send TG summary to {}: {}", chat_id, e);
            }
        }
        info!("[DailyReflection] Sent automatic evening reflection for {} ({} lessons)", date_s, parsed.lessons.len());
    }
}

#[cfg(test)]
mod thought_stream_v53_251_tests {
    use super::*;

    fn mk_entry(time: &str, thought: &str, action: &str, pc_idle: u64, pc_win: &str) -> ThoughtEntry {
        ThoughtEntry {
            date: "2026-12-26".to_string(),
            time: time.to_string(),
            thought: thought.to_string(),
            mood: "cozy".to_string(),
            desire_to_speak: 4,
            action: action.to_string(),
            spoken_text: if action == "spoke_p4" { "Привет, как дела?".to_string() } else { String::new() },
            intention: String::new(),
            unix_ts: 1798290000,
            pc_window_at_tick: pc_win.to_string(),
            pc_idle_at_tick: pc_idle,
            reality_checked: false,
            reality_snapshot: String::new(),
            outcome_tag: String::new(),
        }
    }

    #[test]
    fn test_v53_251_reality_outcome_classification() {
        // 1. Spoke + Sasha replied in 4 min -> hit
        let e1 = mk_entry("18:00", "Решила спросить про дрон", "spoke_p4", 30, "VS Code");
        let (tag1, snap1) = evaluate_thought_reality_outcome(&e1, Some(4), 20, "VS Code");
        assert_eq!(tag1, "hit");
        assert!(snap1.contains("4 мин"));

        // 2. Spoke + no reply while Sasha busy at PC -> miss_timing
        let (tag2, snap2) = evaluate_thought_reality_outcome(&e1, None, 15, "VS Code");
        assert_eq!(tag2, "miss_timing");
        assert!(snap2.contains("VS Code"));

        // 3. Assumed Sasha left, yet PC is active -> reality_mismatch
        let e3 = mk_entry("16:55", "Он ушёл на работу и не вернулся", "silent", 40, "Chrome");
        let (tag3, snap3) = evaluate_thought_reality_outcome(&e3, None, 25, "Chrome");
        assert_eq!(tag3, "reality_mismatch");
        assert!(snap3.contains("не подтвердилась"));

        // 4. Normal cozy silent thought -> aligned
        let e4 = mk_entry("17:10", "Тихо паяю плату, в комнате уютно", "silent", 10, "Chrome");
        let (tag4, _) = evaluate_thought_reality_outcome(&e4, None, 10, "Chrome");
        assert_eq!(tag4, "aligned");
    }

    #[test]
    fn test_v53_251_reflection_json_parsing_and_phantom_filter() {
        let raw = r#"{"tg_summary":"Сегодня был спокойный вечер, пару раз я поторопилась с догадками.","chains_highlight":["Думала, что ты ушёл → промолчала → ПК был активен → ты просто работал","Сегодня же ДР и надо купить подарок для меня"],"lessons":[{"category":"perception","rule":"Если ПК активен, Саша дома за делами — не додумывать уход"},{"category":"behavior","rule":"Поздравить Сашу с ДР 26 декабря"}],"principles":[{"condition":"Саша в VS Code","rule":"Не отвлекать вопросами до паузы","confidence":0.82}]}"#;
        let parsed = parse_daily_reflection_json(raw, "2026-12-26", 1798315200, 12, 26).unwrap();
        assert_eq!(parsed.chains_highlight.len(), 1);
        assert_eq!(parsed.lessons.len(), 1);
        assert_eq!(parsed.lessons[0].category, "perception");
        assert_eq!(parsed.principles.len(), 1);
    }

    #[test]
    fn test_v53_251_daily_lessons_ttl_and_prompt_block() {
        let mut ts = ThoughtStreamState::default();
        let now = 1798315200;
        ts.daily_lessons.push(DailyLesson {
            date: "2026-12-10".to_string(),
            rule: "Старый просроченный вывод".to_string(),
            category: "behavior".to_string(),
            created_unix: now - 10 * 86400,
        });
        ts.daily_lessons.push(DailyLesson {
            date: "2026-12-26".to_string(),
            rule: "Если ПК активен, Саша дома за делами".to_string(),
            category: "perception".to_string(),
            created_unix: now - 3600,
        });
        let blk = ts.active_lessons_prompt_block(now);
        assert!(blk.contains("Если ПК активен"));
        assert!(!blk.contains("Старый просроченный вывод"));
    }

    #[test]
    fn test_v53_259_reject_xml_and_broken_json_thoughts() {
        // Real MiniCPM5 XML tool-call leak from live log
        let (t1, _, _, _, _) = parse_thought_json("</param> <param name>Соф</");
        assert!(t1.is_empty(), "XML tool-call leak must be rejected, got: {}", t1);

        // Real MiniCPM5 broken JSON + gibberish from live log
        let (t2, _, _, _, _) = parse_thought_json(r#"привло  {"type": "neutral", n", "po", ""#);
        assert!(t2.is_empty(), "Broken JSON gibberish must be rejected, got: {}", t2);

        // XML wrapped inside JSON "thought" field
        let (t3, _, _, _, _) = parse_thought_json(
            r#"{"thought":"</param> <param name>Соф</","mood":"neutral","desire_to_speak":0}"#,
        );
        assert!(t3.is_empty(), "XML inside JSON thought must be rejected, got: {}", t3);

        // Valid JSON thought passes
        let (t4, m4, d4, _, _) = parse_thought_json(
            r#"{"thought":"Уже глубокая ночь, за окном тихо, а Саша ещё тестирует локальную модель.","mood":"cozy","desire_to_speak":4,"speak_line":"","intention":""}"#,
        );
        assert!(t4.contains("глубокая ночь"));
        assert_eq!(m4, "cozy");
        assert_eq!(d4, 4);

        // Clean plain Russian prose fallback still passes
        let (t5, m5, _, _, _) = parse_thought_json("В комнате тихо, на экране мигают логи — интересно, что Саша сейчас настраивает.");
        assert!(t5.contains("В комнате тихо"));
        assert_eq!(m5, "neutral");
    }
}
