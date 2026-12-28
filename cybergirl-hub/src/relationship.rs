use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipState {
    #[serde(default = "default_affection")]
    pub affection: i32,
    #[serde(default = "default_mood")]
    pub mood: String,
    /// "casual" | "flirt" | "cyber" | "cozy"
    #[serde(default = "default_vibe")]
    pub vibe: String,
    #[serde(default)]
    pub total_messages: u32,
    #[serde(default)]
    pub last_tg_chat_unix: i64,
    #[serde(default)]
    pub last_photo_memory: String,
}

fn default_affection() -> i32 { 58 }
fn default_mood() -> String { "игривая и тёплая".to_string() }
fn default_vibe() -> String { "casual".to_string() }

impl Default for RelationshipState {
    fn default() -> Self {
        Self {
            affection: default_affection(),
            mood: default_mood(),
            vibe: default_vibe(),
            total_messages: 0,
            last_tg_chat_unix: 0,
            last_photo_memory: String::new(),
        }
    }
}

impl RelationshipState {
    fn file_path() -> PathBuf {
        crate::config::data_dir().join("relationship.json")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(txt) = std::fs::read_to_string(&p) {
            if let Ok(st) = serde_json::from_str::<Self>(&txt) {
                return st;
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

    /// Update relationship dynamics from an incoming user message.
    pub fn on_user_message(&mut self, text: &str, had_photo: bool) {
        let now = chrono::Utc::now().timestamp();
        let hours_away = if self.last_tg_chat_unix > 0 {
            ((now - self.last_tg_chat_unix) / 3600).max(0)
        } else {
            0
        };
        self.last_tg_chat_unix = now;
        self.total_messages = self.total_messages.saturating_add(1);

        let low = text.to_lowercase();
        let warm_words = [
            "красив", "милая", "мило", "люблю", "скучал", "умнич", "классн",
            "обожа", "солныш", "зай", "котик", "молодец", "крутая", "супер",
            "спасибо", "дякую", "обнима", "целую",
        ];
        let cold_words = [
            "дура", "тупая", "заткнись", "отстань", "бесишь", "идиот", "страшилищ",
        ];

        if cold_words.iter().any(|w| low.contains(w)) {
            self.affection = (self.affection - 4).clamp(15, 100);
            self.mood = "слегка надулась и подкалывает в ответ".to_string();
        } else if warm_words.iter().any(|w| low.contains(w)) {
            self.affection = (self.affection + 3).clamp(15, 100);
            self.mood = if self.affection >= 75 {
                "влюблённо-нежная и кокетливая".to_string()
            } else {
                "сияет от радости и флиртует".to_string()
            };
        } else if hours_away >= 24 {
            self.affection = (self.affection - 1).clamp(20, 100);
            self.mood = "соскучилась и чуть ревнует, что пропадал".to_string();
        } else {
            self.affection = (self.affection + 1).clamp(15, 100);
            if self.mood.contains("надулась") {
                self.mood = "уже отходит и снова улыбается".to_string();
            } else if self.affection >= 80 {
                self.mood = "очень тёплая, близкая и игривая".to_string();
            } else {
                self.mood = "живая, игривая и весёлая".to_string();
            }
        }

        if had_photo {
            let trimmed = text.trim();
            // v53.212: Ignore technical slash commands (e.g. /p4clip dance_5) so they never pollute last_photo_memory
            if !trimmed.starts_with('/') {
                let note = if trimmed.is_empty() {
                    "прислал личное фото из своего дня".to_string()
                } else {
                    format!("прислал фото с подписью: {}", trimmed.chars().take(80).collect::<String>())
                };
                self.last_photo_memory = note;
            }
        }
        self.save();
    }

    pub fn set_vibe(&mut self, v: &str) -> &'static str {
        match v {
            "flirt" | "флирт" | "ночь" | "night" => {
                self.vibe = "flirt".to_string();
                self.mood = "нежная, кокетливая, с ночным вайбом".to_string();
                self.save();
                "flirt"
            }
            "cyber" | "кибер" | "киберпанк" | "cyberpunk" => {
                self.vibe = "cyber".to_string();
                self.mood = "дерзкая, энергичная, киберпанк-вайб".to_string();
                self.save();
                "cyber"
            }
            "cozy" | "уют" | "уютный" => {
                self.vibe = "cozy".to_string();
                self.mood = "домашняя, тёплая и расслабленная".to_string();
                self.save();
                "cozy"
            }
            _ => {
                self.vibe = "casual".to_string();
                self.mood = "лёгкая, весёлая и игривая".to_string();
                self.save();
                "casual"
            }
        }
    }

    pub fn vibe_label_ru(&self) -> &'static str {
        match self.vibe.as_str() {
            "flirt" => "уютный флирт и нежность",
            "cyber" => "дерзкий киберпанк-вайб",
            "cozy" => "домашний уют",
            _ => "лёгкая весёлая болтовня",
        }
    }

    pub fn as_prompt_block(&self) -> String {
        let closeness = match self.affection {
            0..=35 => "чуть настороженная, иногда смешно дуется и подкалывает",
            36..=65 => "тёплая, игривая, по-свойски близкая",
            66..=84 => "очень близкая, нежная, легко флиртует и скучает без него",
            _ => "максимально близкая, обожает с ним болтать, смело флиртует и ласково шутит",
        };
        let vibe_guide = match self.vibe.as_str() {
            "flirt" => "Сейчас включён вайб «уютный флирт»: говори мягче, теплее, с лёгкой романтикой, комплиментами и кокетливыми намёками.",
            "cyber" => "Сейчас включён вайб «дерзкий киберпанк»: будь смелой, остроумной, чуть дерзкой хакершей из неонового мегаполиса.",
            "cozy" => "Сейчас включён вайб «домашний уют»: говори спокойно, душевно, тепло, будто вы вдвоём пьёте чай под пледом.",
            _ => "Сейчас включён вайб «весёлая болтовня»: будь живой, озорной, остроумной и естественной.",
        };
        let photo_part = if self.last_photo_memory.is_empty() {
            String::new()
        } else {
            format!("\nНедавно в Telegram он {}.", self.last_photo_memory)
        };
        format!(
            "\n\n[Динамика отношений и вайб]\nБлизость: {}/100 ({}).\nТекущее настроение: {}.\n{}{}",
            self.affection, closeness, self.mood, vibe_guide, photo_part
        )
    }
}
