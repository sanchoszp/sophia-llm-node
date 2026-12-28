use chrono::Timelike;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DiaryStore {
    pub entries: Vec<DiaryEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiaryEntry {
    pub time: String,
    pub text: String,
}

impl DiaryStore {
    pub fn diary_path() -> PathBuf {
        crate::config::data_dir().join("diary.json")
    }

    pub fn load() -> Self {
        let path = Self::diary_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(store) = serde_json::from_str::<DiaryStore>(&text) {
                return store;
            }
        }
        DiaryStore::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::diary_path();
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::state::atomic_write_json(path, &text).map_err(|e| e.to_string())
    }

    pub fn add(&mut self, text: impl Into<String>) {
        let t = text.into().trim().to_string();
        if t.is_empty() {
            return;
        }
        let stamp = chrono::Local::now().format("%d.%m %H:%M").to_string();
        self.entries.push(DiaryEntry { time: stamp, text: t });
        if self.entries.len() > 16 {
            let excess = self.entries.len() - 16;
            self.entries.drain(0..excess);
        }
        let _ = self.save();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        let _ = self.save();
    }

    pub fn as_prompt_block(&self) -> String {
        if self.entries.is_empty() {
            return String::new();
        }
        let mut s = String::from("\n\nДневник недавних событий и разговоров (что происходило сегодня/вчера):\n");
        for e in self.entries.iter().rev().take(8).rev() {
            s.push_str(&format!("- [{}] {}\n", e.time, e.text));
        }
        s
    }
}

/// Returns a subtle tone/mood hint based on local time of day.
pub fn time_of_day_mood_hint() -> &'static str {
    let h = chrono::Local::now().hour();
    match h {
        6..=11 => "Настрой по времени суток: утро — бодрый, свежий и вдохновляющий тон.",
        12..=17 => "Настрой по времени суток: день — энергичный, живой и собранный тон.",
        18..=22 => "Настрой по времени суток: вечер — тёплый, расслабленный и дружеский тон.",
        _ => "Настрой по времени суток: ночь — спокойный, мягкий и уютный тон, не шуми.",
    }
}
