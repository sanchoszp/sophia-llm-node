use crate::state::AppState;
use chrono::Timelike;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::info;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalBeat {
    pub time: String,
    pub activity: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LifeJournal {
    pub date: String,
    pub beats: Vec<JournalBeat>,
    #[serde(default)]
    pub last_beat_unix: i64,
}

impl LifeJournal {
    fn file_path() -> PathBuf {
        crate::config::data_dir().join("life_journal.json")
    }

    pub fn load() -> Self {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let p = Self::file_path();
        if let Ok(txt) = std::fs::read_to_string(&p) {
            if let Ok(mut j) = serde_json::from_str::<Self>(&txt) {
                if j.date == today {
                    return j;
                }
                // New day — fresh storyline!
                j.date = today;
                j.beats.clear();
                j.last_beat_unix = 0;
                return j;
            }
        }
        Self {
            date: today,
            beats: Vec::new(),
            last_beat_unix: 0,
        }
    }

    pub fn save(&self) {
        let p = Self::file_path();
        if let Ok(txt) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(p, &txt);
        }
    }

    pub fn ensure_today(&mut self) {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        if self.date != today {
            self.date = today;
            self.beats.clear();
            self.last_beat_unix = 0;
        }
    }

    /// Generate and append a vivid, room-matched micro-event to today's connected storyline.
    pub fn record_beat(&mut self, activity: &str, weather_cond: &str, temp_c: i32) -> JournalBeat {
        self.ensure_today();
        let now = chrono::Local::now();
        let time = now.format("%H:%M").to_string();
        let base_seed = (now.timestamp() as usize).wrapping_add(self.beats.len() * 17);
        let recent: Vec<&str> = self.beats.iter().rev().take(4).map(|b| b.text.as_str()).collect();
        let mut text = pick_story_beat(activity, weather_cond, temp_c, now.hour(), base_seed);
        for attempt in 1..=8usize {
            if !recent.contains(&text.as_str()) {
                break;
            }
            text = pick_story_beat(activity, weather_cond, temp_c, now.hour(), base_seed.wrapping_add(attempt));
        }
        let beat = JournalBeat {
            time,
            activity: activity.to_string(),
            text,
        };

        // Avoid duplicating identical consecutive beats
        if self.beats.last().map(|b| b.text.as_str()) != Some(beat.text.as_str()) {
            self.beats.push(beat.clone());
            if self.beats.len() > 10 {
                let drain = self.beats.len() - 10;
                self.beats.drain(0..drain);
            }
            self.last_beat_unix = now.timestamp();
            self.save();
        }
        beat
    }

    pub fn as_prompt_block(&self) -> String {
        if self.beats.is_empty() {
            return String::new();
        }
        let lines: Vec<String> = self
            .beats
            .iter()
            .rev()
            .take(5)
            .rev()
            .map(|b| format!("- [{}] {}", b.time, b.text))
            .collect();
        format!(
            "\nСЕГОДНЯШНИЙ СЮЖЕТ ДНЯ СОФИИ (твоя реальная хронология дня в квартире — если он спросит «как день?» или «что делала?», опирайся именно на эти события, развивая их живо и естественно):\n{}",
            lines.join("\n")
        )
    }

    pub fn format_for_telegram(&self) -> String {
        if self.beats.is_empty() {
            return "Мой день только начался — скоро появятся первые события в дневнике ✨".to_string();
        }
        let mut out = format!("📓 **Мой день сегодня ({}):**\n", self.date);
        for b in &self.beats {
            out.push_str(&format!("• `{}` — {}\n", b.time, b.text));
        }
        out
    }
}

fn pick_story_beat(activity: &str, weather_cond: &str, temp_c: i32, hour: u32, seed: usize) -> String {
    let rain_note = if weather_cond.contains("rain") || weather_cond.contains("storm") {
        " под стук дождя за окном"
    } else if weather_cond.contains("snow") {
        " пока за окном сыпет снег"
    } else if temp_c <= 0 {
        " — на улице мороз, а в комнате уютно и тепло"
    } else {
        ""
    };

    let options: &[&str] = match activity {
        "drone_bench" => &[
            "перепаивала регулятор на своём мини-дроне — чуть не поджарила коврик, но всё завелось",
            "настраивала PIDы на мини-квадрике и гоняла его по комнате над кроватью",
            "собирала кастомную раму для дрона из старых запчастей, теперь руки пахнут канифолью",
        ],
        "printer_3d" => &[
            "запустила печать киберпанк-корпуса на 3D-принтере и полчаса залипала на первый слой",
            "калибровала стол на 3D-принтере — наконец-то пластик лёг идеально ровно",
            "сняла свежую деталь с принтера, получилась огонь — потом покажу",
        ],
        "cyber_cat" => &[
            "гладила своего кибер-кота, а он уснул прямо у меня на клавиатуре и нажал F12",
            "возилась с кибер-котом — он пытался поймать голограмму над столом",
            "кормила кота и смеялась, как он мурчит под неоновой лампой",
        ],
        "vr_dive" => &[
            "залипла в атмосферную инди-игру в наушниках и чуть не потеряла счёт времени",
            "перебирала сохранённые треки и собирала ночной плейлист под настроение",
        ],
        "vinyl_dj" => &[
            "перебирала плейлист с любимыми треками в наушниках",
            "крутила пластинки на вертушке и подпевала вполголоса",
            "нашла офигенный ночной ремикс и залипла в наушниках",
        ],
        "ramen_night" => &[
            "сделала себе горячий чай с мятой и пару тостов на кухне",
            "устроила себе лёгкий ночной перекус под тихий шум города",
        ],
        "synth_guitar" => &[
            "подбирала киберпанк-рифф на электрогитаре через синтезатор",
            "поиграла немного на синт-гитаре, чтобы перезагрузить голову",
        ],
        "mirror_makeup" => &[
            "подводила стрелки у неонового зеркала и примеряла новые заколки в волосы",
            "крутилась перед зеркалом с голограммой — решила немного освежить образ",
        ],
        "rooftop_rain" => &[
            "вышла на крышу подышать воздухом и посмотреть на огни города",
            "сидела на крыше в худи, слушала ветер и ловила вайб",
        ],
        "bath_neon" => &[
            "устроила себе релакс в тёплой ванной с неоновой подсветкой и музыкой",
            "отмокала в тёплой ванной после долгого дня — полный дзен",
        ],
        "coffee" => &[
            "сварила крепкий кофе и смотрела в окно, пока просыпалась",
            "сидела с кружкой горячего кофе и придумывала, чем заняться сегодня",
        ],
        "coding" | "gaming" => &[
            "копалась в коде на двух мониторах и чинила хитрый баг",
            "залипла за компом в любимую игру и почти побила свой рекорд",
        ],
        "reading" => &[
            "читала киберпанк-роман, завернувшись в плед",
            "листала старые заметки и наткнулась на пару смешных идей",
        ],
        _ => {
            if (6..11).contains(&hour) {
                &[
                    "проснулась, потянулась и включила мягкий свет в комнате",
                    "сделала себе утренний чай и проверила погоду в Запорожье",
                    "пролистала свежие техно-ленты за кружкой кофе",
                    "разобрала вчерашние заметки и наметила идеи на день",
                    "открыла шторы и подбирала бодрый утренний плейлист",
                ]
            } else if (11..18).contains(&hour) {
                &[
                    "наводила творческий порядок на столе и переставляла неонки",
                    "залипала в музыку у мониторов и ждала, когда ты напишешь",
                    "читала свежие статьи про нейросети и железки в Кругозоре",
                    "тестировала мелкие скрипты у себя в песочнице",
                    "перебирала треки и собирала новую подборку под вечер",
                    "делала короткую разминку и пила горячий чай у окна",
                ]
            } else {
                &[
                    "включила вечерний неон, укуталась в худи и отдыхала в комнате",
                    "слушала любимую музыку и размышляла о том, как прошёл день",
                    "приглушила свет и листала киберпанк-арты перед сном",
                    "заварила тёплый чай и пересматривала наши недавние диалоги",
                    "настраивала спокойный ночной вайб на мониторах",
                ]
            }
        }
    };

    let base = options[seed % options.len()];
    format!("{}{}", base, rain_note)
}

/// Background autonomous daily storyline loop: logs a cohesive beat every ~90-120 min
/// synced to Sophia's real ESP32-S3 room & Zaporizhzhia weather!
pub fn spawn_life_journal_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        // Seed initial beat shortly after startup if today's journal is empty
        tokio::time::sleep(std::time::Duration::from_secs(12)).await;
        {
            let empty = state.life_journal.read().await.beats.is_empty();
            if empty {
                record_current_beat(&state).await;
            }
        }

        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5400)).await; // 90 min
            let hr = chrono::Local::now().hour();
            if (2..8).contains(&hr) {
                continue; // Sleeping
            }
            record_current_beat(&state).await;
        }
    });
}

pub async fn record_current_beat(state: &Arc<AppState>) -> JournalBeat {
    let act = state
        .devices
        .read()
        .await
        .values()
        .next()
        .map(|d| d.activity.clone())
        .unwrap_or_else(|| "auto".to_string());
    let w = state.weather.read().await.clone();
    let beat = {
        let mut j = state.life_journal.write().await;
        j.record_beat(&act, &w.cond, w.temp_c)
    };
    info!("LifeJournal beat [{}]: {}", beat.time, beat.text);
    // Notify Desktop Pet / Video Call UI
    let ev = serde_json::json!({
        "type": "journal",
        "time": beat.time,
        "activity": beat.activity,
        "text": beat.text,
    })
    .to_string();
    let _ = state.pet_tx.send(ev);
    beat
}
