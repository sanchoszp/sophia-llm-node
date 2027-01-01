use std::sync::Arc;
use serde_json::json;
use tracing::{info, warn};

use crate::audio::{synth_alert_siren, synth_all_clear_chime};
use crate::state::AppState;

/// Spawns background poller for Ukrainian air raid alerts (alerts.in.ua or zero-token ubilling fallback)
pub fn spawn_alert_monitor(state: Arc<AppState>) {
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(12))
            .user_agent("CyberGirl-Hub/1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let mut prev_active: Option<bool> = None;

        loop {
            let cfg = state.config.read().await.clone();
            let interval_secs = cfg.alerts_poll_secs.max(20);

            if cfg.alerts_enabled {
                let res = if !cfg.alerts_in_ua_token.trim().is_empty() {
                    poll_alerts_in_ua(&client, &cfg.alerts_in_ua_token, &cfg.alerts_region_uid).await
                } else {
                    poll_ubilling_fallback(&client, &cfg.alerts_oblast_name).await
                };

                let now_str = chrono::Local::now().format("%H:%M:%S").to_string();
                match res {
                    Ok((active, partial, region, source, changed_at)) => {
                        {
                            let mut st = state.alert_status.write().await;
                            st.active = active;
                            st.partial = partial;
                            st.region = region.clone();
                            st.source = source;
                            if !changed_at.is_empty() {
                                st.changed_at = changed_at;
                            }
                            st.last_check = now_str;
                            st.last_error.clear();
                        }

                        match prev_active {
                            None => {
                                // First boot check: sync indicator silently without blasting siren
                                prev_active = Some(active);
                                state.send_device_json(&json!({
                                    "type": "alert",
                                    "active": active,
                                    "region": region,
                                    "title": if active { "ПОВІТРЯНА ТРИВОГА" } else { "ВІДБІЙ" }
                                }));
                                state.push_log(
                                    "alert",
                                    format!(
                                        "Статус тревоги ({}): {}",
                                        region,
                                        if active { "АКТИВНА" } else { "спокойно" }
                                    ),
                                ).await;
                            }
                            Some(was_active) if was_active != active => {
                                prev_active = Some(active);
                                trigger_alert_notification(state.clone(), active, &region).await;
                            }
                            _ => {}
                        }
                    }
                    Err(e) => {
                        warn!("Air raid alert poll error: {}", e);
                        let mut st = state.alert_status.write().await;
                        st.last_check = now_str;
                        st.last_error = e;
                    }
                }
            }

            tokio::time::sleep(std::time::Duration::from_secs(interval_secs)).await;
        }
    });
}

/// Triggers full alert or all-clear notification on ESP32 devices (visual + siren/chime + voice)
pub async fn trigger_alert_notification(state: Arc<AppState>, active: bool, region: &str) {
    // Pause PC music briefly for the alert chime (resumes automatically after chime); stop only if playing on ESP32
    let is_esp_music = state.config.read().await.music_output.eq_ignore_ascii_case("esp32");
    if is_esp_music {
        state.music.stop().await;
    } else {
        state.music.pause_for_voice().await;
    }

    let title = if active { "ПОВІТРЯНА ТРИВОГА" } else { "ВІДБІЙ ТРИВОГИ" };
    let emotion = if active { "surprised" } else { "happy" };

    info!("Air raid event: {} ({})", title, region);
    state
        .push_log("alert", format!("{} — {}", title, region))
        .await;

    // 0. Push to Telegram (non-blocking)
    {
        let st_tg = state.clone();
        let reg_tg = region.to_string();
        tokio::spawn(async move {
            crate::telegram::broadcast_telegram_alert(st_tg, active, &reg_tg).await;
        });
    }

    // 1. Visual overlay + emotion on all connected AiKoder S3 LCD devices
    state.send_device_json(&json!({
        "type": "alert",
        "active": active,
        "region": region,
        "title": title
    }));
    state.send_device_json(&json!({
        "type": "emotion",
        "emotion": emotion
    }));

    // 2. Audible synthesized siren / all-clear chime directly to ESP32 speaker
    let pcm = if active {
        synth_alert_siren()
    } else {
        synth_all_clear_chime()
    };
    state.stream_chime_pcm(pcm).await;
    if !is_esp_music {
        state.music.resume_after_voice().await;
    }

    // 3. Voice announcement prompt (normalized to clean Russian for TTS)
    let ru_region = crate::tg_channel::normalize_threat_text_ru_tts(region);
    let prompt = if active {
        format!(
            "Только что включили воздушную тревогу ({}). \
Предупреди строго на чистом русском языке (без украинских и английских слов) на «ты», коротко, по-человечески и без официоза (1-2 фразы, как близкий человек — например «Эй, у нас тревога, будь осторожнее»). НЕ вызывай инструменты.",
            ru_region
        )
    } else {
        format!(
            "Только что дали отбой воздушной тревоги ({}). \
Скажи об этом строго на чистом русском языке (без украинских и английских слов) на «ты», тепло и по-свойски, без официоза (1 короткая фраза, например «Всё, отбой тревоги, можно выдохнуть»). НЕ вызывай инструменты.",
            ru_region
        )
    };
    let _ = state.announce_tx.send(prompt);
}

async fn poll_alerts_in_ua(
    client: &reqwest::Client,
    token: &str,
    uid: &str,
) -> Result<(bool, bool, String, String, String), String> {
    let uid_clean = uid.trim();
    let url = format!(
        "https://api.alerts.in.ua/v1/iot/active_air_raid_alerts/{}.json",
        uid_clean
    );
    let resp = client
        .get(&url)
        .bearer_auth(token.trim())
        .send()
        .await
        .map_err(|e| format!("alerts.in.ua request error: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("alerts.in.ua HTTP {}", resp.status()));
    }

    let body = resp
        .text()
        .await
        .map_err(|e| format!("alerts.in.ua body error: {}", e))?;
    let trimmed = body.trim().trim_matches('"');
    let active = trimmed == "A";
    let partial = trimmed == "P";

    let region_label = if uid_clean == "564" {
        "м. Запоріжжя".to_string()
    } else if uid_clean == "12" {
        "Запорізька область".to_string()
    } else {
        format!("UID {}", uid_clean)
    };

    Ok((
        active,
        partial,
        region_label,
        "alerts.in.ua".to_string(),
        String::new(),
    ))
}

async fn poll_ubilling_fallback(
    client: &reqwest::Client,
    oblast_name: &str,
) -> Result<(bool, bool, String, String, String), String> {
    let resp = client
        .get("https://ubilling.net.ua/aerialalerts/")
        .send()
        .await
        .map_err(|e| format!("ubilling request error: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("ubilling HTTP {}", resp.status()));
    }

    let data: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("ubilling JSON error: {}", e))?;

    let states = data
        .get("states")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "ubilling: missing states object".to_string())?;

    let target_lower = oblast_name.trim().to_lowercase();
    let found = states.iter().find(|(k, _)| {
        let kl = k.to_lowercase();
        kl == target_lower || kl.contains(&target_lower)
    });

    if let Some((key, val)) = found {
        let active = val.get("alertnow").and_then(|v| v.as_bool()).unwrap_or(false);
        let changed = val
            .get("changed")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        Ok((
            active,
            false,
            key.clone(),
            "ubilling.net.ua (без токена)".to_string(),
            changed,
        ))
    } else {
        Err(format!("Область '{}' не найдена в ответе API", oblast_name))
    }
}
