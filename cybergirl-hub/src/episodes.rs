use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Episode {
    pub timestamp: i64,
    pub date_label: String,
    pub summary: String,
    pub mood: String,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EpisodicMemory {
    #[serde(default)]
    pub episodes: Vec<Episode>,
    #[serde(default)]
    pub last_auto_capture_unix: i64,
}

impl EpisodicMemory {
    fn file_path() -> PathBuf {
        crate::config::data_dir().join("episodes.json")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(txt) = std::fs::read_to_string(&p) {
            if let Ok(mem) = serde_json::from_str::<Self>(&txt) {
                return mem;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let p = Self::file_path();
        if let Ok(txt) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(p, &txt);
        }
    }

    pub fn clear(&mut self) {
        self.episodes.clear();
        self.last_auto_capture_unix = 0;
        self.save();
    }

    /// Add a distilled episodic moment (deduplicated, capped at 35 latest moments).
    pub fn push_episode(&mut self, summary: String, mood: &str, source: &str) {
        let clean = summary.trim().replace('\n', " ");
        if clean.chars().count() < 12 {
            return;
        }
        let clipped: String = clean.chars().take(180).collect();
        let low = clipped.to_lowercase();
        if self.episodes.iter().rev().take(6).any(|e| {
            let el = e.summary.to_lowercase();
            el == low || (el.len() > 24 && low.contains(&el[..24.min(el.len())]))
        }) {
            return;
        }
        let now = chrono::Local::now();
        self.episodes.push(Episode {
            timestamp: now.timestamp(),
            date_label: now.format("%d.%m %H:%M").to_string(),
            summary: clipped,
            mood: mood.to_string(),
            source: source.to_string(),
        });
        if self.episodes.len() > 35 {
            let drain = self.episodes.len() - 35;
            self.episodes.drain(0..drain);
        }
        self.last_auto_capture_unix = now.timestamp();
        self.save();
    }

    /// Lightweight zero-cost heuristic capture from a meaningful user exchange
    /// (captures personal events, projects, plans, feelings, jokes, or shared photos).
    pub fn maybe_capture_heuristic(
        &mut self,
        user_text: &str,
        had_photo: bool,
        mood: &str,
        source: &str,
    ) {
        let now = chrono::Utc::now().timestamp();
        let cooldown = if had_photo { 180 } else { 900 }; // 3 min for photos, 15 min for text
        if now - self.last_auto_capture_unix < cooldown {
            return;
        }
        let trimmed = user_text.trim();
        if trimmed.starts_with('/') {
            return;
        }
        let char_len = trimmed.chars().count();
        if !had_photo && char_len < 24 {
            return;
        }

        let low = trimmed.to_lowercase();
        let interesting_markers = [
            "сегодня", "вчера", "завтра", "потом", "собираю", "чиню", "паяю", "печата",
            "принтер", "дрон", "код", "работ", "устал", "купил", "заказал", "пришёл", "пришел",
            "поехал", "пошёл", "пошел", "готовлю", "ем ", "пью ", "смотрю", "слушаю", "играю",
            "получилось", "сломал", "прикол", "смешн", "круто", "бесит", "настроен", "план",
            "хочу", "решил", "мечта", "болит", "спать", "ночь", "утро", "подарок",
            "сьогодні", "вчора", "завтра", "робота", "купив", "зробив", "прикол",
        ];

        if had_photo || interesting_markers.iter().any(|m| low.contains(m)) {
            let snippet: String = trimmed.chars().take(125).collect();
            let summary = if had_photo {
                if snippet.is_empty() {
                    "Прислал фото в Telegram, обсудили его вместе".to_string()
                } else {
                    format!("Прислал фото в Telegram («{}»)", snippet)
                }
            } else {
                format!("Поделился: «{}»", snippet)
            };
            self.push_episode(summary, mood, source);
        }
    }

    /// Format the latest 6 episodic moments with human-readable relative age for LLM prompts.
    pub fn as_prompt_block(&self) -> String {
        if self.episodes.is_empty() {
            return String::new();
        }
        let now = chrono::Utc::now().timestamp();
        let mut lines = Vec::new();
        for ep in self.episodes.iter().rev().take(6).rev() {
            let age_hours = ((now - ep.timestamp).max(0)) / 3600;
            let age_str = if age_hours < 2 {
                "только что".to_string()
            } else if age_hours < 20 {
                format!("сегодня ({})", ep.date_label)
            } else if age_hours < 44 {
                format!("вчера ({})", ep.date_label)
            } else {
                format!("{} дн. назад ({})", age_hours / 24, ep.date_label)
            };
            lines.push(format!("- [{}] {}", age_str, ep.summary));
        }
        format!(
            "\nНЕДАВНИЕ ОБЩИЕ МОМЕНТЫ (эпизодическая память — если к месту, можешь сама естественно вспомнить о чём-то из этого, как живая близкая девушка, без навязчивости):\n{}",
            lines.join("\n")
        )
    }

    /// Format a compact list for the Telegram `/moments` command.
    pub fn format_for_telegram(&self) -> String {
        if self.episodes.is_empty() {
            return "Пока дневник моментов пуст — просто общайся со мной, и я сама буду запоминать наши живые истории и шутки ✨".to_string();
        }
        let mut out = String::from("📖 **Мои живые воспоминания о нас:**\n");
        for (i, ep) in self.episodes.iter().rev().take(10).enumerate() {
            out.push_str(&format!("{}. `[{}]` {}\n", i + 1, ep.date_label, ep.summary));
        }
        out.push_str("\n_(Чтобы очистить: `/moments clear`)_");
        out
    }
}
