use std::sync::atomic::Ordering;
use std::sync::Arc;
use chrono::Timelike;
use tracing::info;

use crate::pc_tools;
use crate::state::AppState;

/// Background proactive companion loop:
/// 1) Morning greeting with live weather + air raid status at configured HH:MM
/// 2) PC high CPU/RAM alert (with 20-minute cooldown)
/// 3) Living Companion soft proactivity (late-night care, rain mood, warm check-in after long silence)
pub fn spawn_proactive_monitor(state: Arc<AppState>) {
    tokio::spawn(async move {
        let state_path = crate::config::data_dir().join("proactive_state.json");
        let saved: serde_json::Value = std::fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        let mut last_morning_date = saved.get("last_morning_date").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let mut last_late_night_date = saved.get("last_late_night_date").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let mut last_checkin_date = saved.get("last_checkin_date").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let save_dates = |p: &std::path::Path, m: &str, l: &str, c: &str| {
            let v = serde_json::json!({
                "last_morning_date": m,
                "last_late_night_date": l,
                "last_checkin_date": c,
            });
            let _ = std::fs::write(p, v.to_string());
        };
        let mut last_rain_notified = false;
        let mut last_pc_alert = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1800))
            .unwrap_or_else(std::time::Instant::now);
        let mut last_living_remark = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(7200))
            .unwrap_or_else(std::time::Instant::now);

        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;

            if state.devices.read().await.is_empty() {
                continue;
            }

            let cfg = state.config.read().await.clone();
            let now = chrono::Local::now();
            let today = now.format("%Y-%m-%d").to_string();
            let hr = now.hour();
            let min = now.minute();

            // 1. Morning Briefing
            if cfg.proactive_morning_enabled && last_morning_date != today {
                let parts: Vec<u32> = cfg
                    .proactive_morning_time
                    .split(':')
                    .filter_map(|p| p.trim().parse::<u32>().ok())
                    .collect();
                if parts.len() == 2 && hr == parts[0] && min == parts[1] {
                    last_morning_date = today.clone();
                    save_dates(&state_path, &last_morning_date, &last_late_night_date, &last_checkin_date);
                    trigger_morning_briefing(state.clone()).await;
                    continue;
                }
            }

            // 2. PC Health Alert (CPU >= 93% or RAM >= 93%, max once per 20 min)
            if cfg.proactive_pc_alerts
                && cfg.enable_pc_control
                && last_pc_alert.elapsed() >= std::time::Duration::from_secs(1200)
            {
                let status = pc_tools::get_pc_status_async().await;
                let cpu = status.get("cpu_percent").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let ram = status.get("ram_percent").and_then(|v| v.as_f64()).unwrap_or(0.0);
                if cpu >= 93.0 || ram >= 93.0 {
                    last_pc_alert = std::time::Instant::now();
                    let prompt = format!(
                        "[Заметка о ПК: нагрузка сейчас высокая — CPU {:.0}%, RAM {:.0}%.                          Скажи об этом на «ты», живо и без официоза (1-2 фразы, как подруга рядом). НЕ вызывай никакие инструменты, сразу говори вслух.]",
                        cpu, ram
                    );
                    info!("Proactive PC alert triggered (CPU={:.0}%, RAM={:.0}%)", cpu, ram);
                    state
                        .push_log("system", format!("Проактивное оповещение ПК: CPU {:.0}%, RAM {:.0}%", cpu, ram))
                        .await;
                    state.memory_db.record_proactive_sent();
    let _ = state.proactive_tx.send(prompt);
                    continue;
                }
            }

            // 3. Living Companion Soft Proactivity (90-min cooldown, never during air raid alert or deep sleep 02:00..08:00)
            let alert_active = state.alert_status.read().await.active;
            if cfg.living_personality_enabled
                && !alert_active
                && !(hr >= 2 && hr < 8)
                && last_living_remark.elapsed() >= std::time::Duration::from_secs(90 * 60)
            {
                let w = state.weather.read().await.clone();
                let is_rainy = w.cond == "rain" || w.cond == "storm";

                // 3a. Late-night care (00:30..01:50, once per night, persisted across restarts & skipped during active chat)
                let chat_recently_active = {
                    let g = state.last_user_chat.read().await;
                    g.map(|t| t.elapsed() < std::time::Duration::from_secs(10 * 60))
                        .unwrap_or(false)
                };
                if ((hr == 0 && min >= 30) || (hr == 1 && min <= 50))
                    && last_late_night_date != today
                    && !chat_recently_active
                {
                    last_late_night_date = today.clone();
                    save_dates(&state_path, &last_morning_date, &last_late_night_date, &last_checkin_date);
                    last_living_remark = std::time::Instant::now();
                    let prompt = "[Живой характер: сейчас уже глубокая ночь, а пользователь всё ещё за компьютером.                         Мягко, с теплотой и лёгкой улыбкой (1-2 короткие фразы на «ты») намекни, что пора отдыхать или хотя бы сделать паузу. НЕ вызывай инструменты, сразу говори вслух.]".to_string();
                    state.push_log("system", "Живой характер: ночная забота").await;
                    state.memory_db.record_proactive_sent();
    let _ = state.proactive_tx.send(prompt);
                    continue;
                }

                // 3b. Cozy rain / storm reaction (once when rain starts during 09:00..23:00)
                if is_rainy && !last_rain_notified && hr >= 9 && hr <= 23 {
                    last_rain_notified = true;
                    last_living_remark = std::time::Instant::now();
                    let prompt = format!(
                        "[Живой характер: в городе {} сейчас пошёл {} ({}°C).                          Скажи 1-2 тёплые, уютные фразы на «ты» про погоду за окном и ненавязчиво предложи включить классную музыку под дождь. НЕ вызывай инструменты, сразу говори вслух.]",
                        w.city,
                        if w.cond == "storm" { "дождь с грозой" } else { "дождь" },
                        w.temp_c
                    );
                    state.push_log("system", "Живой характер: реакция на дождь").await;
                    state.memory_db.record_proactive_sent();
    let _ = state.proactive_tx.send(prompt);
                    continue;
                } else if !is_rainy {
                    last_rain_notified = false;
                }

                // 3c. Warm check-in after 3.5+ hours of silence (once per day during 11:00..22:30)
                if hr >= 11 && hr <= 22 && last_checkin_date != today {
                    let silent_long = {
                        let g = state.last_user_chat.read().await;
                        g.map(|t| t.elapsed() >= std::time::Duration::from_secs(210 * 60))
                            .unwrap_or(false)
                    };
                    if silent_long {
                        last_checkin_date = today.clone();
                        save_dates(&state_path, &last_morning_date, &last_late_night_date, &last_checkin_date);
                        last_living_remark = std::time::Instant::now();
                        trigger_living_checkin(state.clone()).await;
                    }
                }
            }
        }
    });
}

/// Triggers a warm, context-aware living companion remark (used automatically or via Web UI test button).
pub async fn trigger_living_checkin(state: Arc<AppState>) {
    let (mood, _) = state.living_mood_summary().await;
    let w = state.weather.read().await.clone();
    let act = state
        .devices
        .read()
        .await
        .values()
        .next()
        .map(|d| crate::state::activity_label_ru(&d.activity))
        .unwrap_or("отдыхаешь в своей киберпанк-квартире");
    let chats = state.chats_today.load(Ordering::Relaxed);
    let prompt = format!(
        "[Живой характер — короткая живая реплика от себя: твоё настроение сейчас «{}», ты только что {},          в {} сейчас {}°C ({}), сегодня вы общались {} раз.          Обратись к пользователю на «ты», естественно, тепло и чуть игриво (1-2 короткие фразы, как живой компаньон на столе). НЕ вызывай инструменты, сразу говори вслух.]",
        mood, act, w.city, w.temp_c, w.cond, chats
    );
    info!("Triggering living companion check-in (mood={})", mood);
    state.push_log("system", format!("Живой характер: реплика ({})", mood)).await;
    state.memory_db.record_proactive_sent();
    let _ = state.proactive_tx.send(prompt);
}

/// Fetches live weather + air raid status and triggers a spoken morning greeting.
pub async fn trigger_morning_briefing(state: Arc<AppState>) {
    info!("Triggering proactive morning briefing");
    state.push_log("system", "Проактивное утреннее приветствие...").await;

    let alert = state.alert_status.read().await.clone();
    let w = state.weather.read().await.clone();
    let weather_snip = format!("{} {}°C, {}", w.city, w.temp_c, w.cond);

    let prompt = format!(
        "[Утреннее приветствие: поздоровайся на «ты», тепло и по-свойски, без официоза (2-3 живых коротких фразы),          коротко назови погоду ({}) и статус тревоги ({}: {}). НЕ вызывай никакие инструменты, сразу проговори приветствие вслух.]",
        weather_snip,
        alert.region,
        if alert.active { "сейчас активна тревога" } else { "сейчас тихо, тревоги нет" }
    );
    state.memory_db.record_proactive_sent();
    let _ = state.proactive_tx.send(prompt);
}
