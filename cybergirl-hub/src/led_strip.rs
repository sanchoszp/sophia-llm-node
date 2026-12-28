use crate::state::AppState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LedStripState {
    pub power: bool,
    pub mode: String, // "auto" | "music" | "solid" | "off"
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub brightness: u8, // 5..=100
    pub effect: String, // "solid" | "voice_pulse" | "alert_pulse" | "music_fft" | "sleep"
    pub reason: String,
    pub seq: u64,
}

impl Default for LedStripState {
    fn default() -> Self {
        Self {
            power: true,
            mode: "auto".to_string(),
            r: 0,
            g: 220,
            b: 255,
            brightness: 80,
            effect: "solid".to_string(),
            reason: "Sophia auto (neutral)".to_string(),
            seq: 1,
        }
    }
}

impl LedStripState {
    /// Ready-to-send 9-byte ELK-BLEDOM (Lotus Lantern) hex packet for current RGB/power state.
    pub fn elk_hex(&self) -> String {
        if !self.power || self.mode == "off" {
            return "7e0004000000ff00ef".to_string();
        }
        let scale = (self.brightness.clamp(5, 100) as u16) as u32;
        let r = ((self.r as u32 * scale) / 100) as u8;
        let g = ((self.g as u32 * scale) / 100) as u8;
        let b = ((self.b as u32 * scale) / 100) as u8;
        format!("7e000503{:02x}{:02x}{:02x}00ef", r, g, b)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "type": "led",
            "power": self.power,
            "mode": self.mode,
            "r": self.r,
            "g": self.g,
            "b": self.b,
            "brightness": self.brightness,
            "effect": self.effect,
            "reason": self.reason,
            "elk_hex": self.elk_hex(),
            "seq": self.seq
        })
    }
}

pub fn parse_color_name_or_hex(raw: &str) -> Option<(u8, u8, u8, &'static str)> {
    let s = raw.trim().to_lowercase();
    let hex_s = s.strip_prefix('#').unwrap_or(&s);
    if hex_s.len() == 6 && hex_s.chars().all(|c| c.is_ascii_hexdigit()) {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex_s[0..2], 16),
            u8::from_str_radix(&hex_s[2..4], 16),
            u8::from_str_radix(&hex_s[4..6], 16),
        ) {
            return Some((r, g, b, "custom hex"));
        }
    }
    match s.as_str() {
        "red" | "красный" | "красную" | "алый" => Some((255, 20, 20, "красный")),
        "pink" | "magenta" | "розовый" | "розовую" | "неон" | "киберпанк" => {
            Some((255, 30, 145, "неоново-розовый"))
        }
        "purple" | "violet" | "фиолетовый" | "фиолетовую" | "сиреневый" => {
            Some((165, 35, 255, "фиолетовый"))
        }
        "cyan" | "aqua" | "голубой" | "голубую" | "бирюзовый" => Some((0, 225, 255, "циан")),
        "blue" | "синий" | "синюю" => Some((30, 90, 255, "синий")),
        "green" | "зелёный" | "зеленый" | "зелёную" | "зеленую" => Some((20, 255, 90, "зелёный")),
        "gold" | "yellow" | "жёлтый" | "желтый" | "золотой" => Some((255, 195, 25, "золотой")),
        "orange" | "оранжевый" | "закат" => Some((255, 95, 15, "оранжевый")),
        "warm" | "cozy" | "тёплый" | "теплый" | "уют" | "уютный" => {
            Some((255, 130, 45, "тёплый уютный"))
        }
        "white" | "белый" | "белую" => Some((255, 245, 235, "белый")),
        _ => None,
    }
}

pub fn emotion_to_rgb(emotion: &str) -> (u8, u8, u8) {
    match emotion.trim().to_lowercase().as_str() {
        "happy" | "joy" | "excited" => (255, 190, 30),
        "playful" | "flirty" | "loving" | "wink" => (255, 30, 145),
        "cozy" | "calm" | "tender" => (255, 115, 35),
        "curious" | "thinking" | "surprised" => (0, 225, 255),
        "worried" | "alert" => (255, 85, 0),
        "sad" | "tired" | "sleepy" => (45, 85, 225),
        "angry" => (255, 25, 25),
        _ => (75, 165, 255),
    }
}

pub async fn apply_led_command(
    state: &Arc<AppState>,
    action_or_arg: &str,
) -> String {
    let arg = action_or_arg.trim();
    let low = arg.to_lowercase();

    if arg.is_empty() || low == "status" {
        let st = state.led_strip.read().await.clone();
        return format!(
            "💡 LED-лента ELK-BLEDOM:\nПитание: {} | Режим: {} | Цвет: #{:02X}{:02X}{:02X} | Яркость: {}%\nИсточник: {}\n\nМост для телефона (Ace 2 Pro): http://<IP-ПК>:8787/led-bridge\nКоманды: /led on|off · /led auto · /led music · /led pink|cyan|purple|warm|#FF00AA · /led bright 70",
            if st.power { "ВКЛ" } else { "ВЫКЛ" },
            st.mode,
            st.r,
            st.g,
            st.b,
            st.brightness,
            st.reason
        );
    }

    let mut tuya_power_cmd: Option<bool> = None;
    let mut tuya_color_cmd: Option<(u8, u8, u8)> = None;
    let mut tuya_bright_cmd: Option<u8> = None;
    let mut reply;
    {
        let mut st = state.led_strip.write().await;
        if low == "off" || low == "выкл" || low == "выключи" {
            st.power = false;
            st.mode = "off".to_string();
            st.effect = "solid".to_string();
            st.reason = "Выключена вручную".to_string();
            tuya_power_cmd = Some(false);
            reply = "💡 Выключила LED-ленту.".to_string();
        } else if low == "on" || low == "вкл" || low == "включи" {
            st.power = true;
            if st.mode == "off" {
                st.mode = "auto".to_string();
            }
            st.reason = "Включена".to_string();
            tuya_power_cmd = Some(true);
            reply = "💡 Включила LED-ленту!".to_string();
        } else if low == "auto" || low == "авто" || low == "эмоции" {
            st.power = true;
            st.mode = "auto".to_string();
            st.effect = "solid".to_string();
            st.reason = "Авто (эмоции Софии)".to_string();
            reply = "✨ Лента переведена в режим «Авто» — подстраивается под эмоции Софии, голос и сон (тревога ленту не трогает).".to_string();
        } else if low == "music" || low == "музыка" || low == "светомузыка" || low == "party" || low == "диско" {
            st.power = true;
            st.mode = "music".to_string();
            st.effect = "music_fft".to_string();
            st.reason = "Светомузыка (Ace 2 Pro FFT)".to_string();
            reply = "🎵 Включила светомузыку! Лента реагирует на ритм и бас с Ace 2 Pro.".to_string();
        } else if low.starts_with("bright ") || low.starts_with("яркость ") {
            let pct = low
                .split_whitespace()
                .nth(1)
                .and_then(|x| x.trim_end_matches('%').parse::<u8>().ok())
                .unwrap_or(80)
                .clamp(5, 100);
            st.power = true;
            st.brightness = pct;
            st.reason = format!("Яркость {}%", pct);
            tuya_bright_cmd = Some(pct);
            reply = format!("🔆 Яркость LED-ленты: {}%.", pct);
        } else if matches!(low.as_str(), "rainbow" | "радуга" | "cyber" | "кибер" | "fire" | "огонь" | "камин" | "ocean" | "океан" | "breathe" | "дыхание" | "strobe" | "строб") {
            let (fx, label) = match low.as_str() {
                "rainbow" | "радуга" => ("fx_rainbow", "Радуга"),
                "cyber" | "кибер" => ("fx_cyber", "Киберпанк"),
                "fire" | "огонь" | "камин" => ("fx_fire", "Камин"),
                "ocean" | "океан" => ("fx_ocean", "Океан"),
                "breathe" | "дыхание" => ("fx_breathe", "Дыхание"),
                _ => ("fx_strobe", "Строб"),
            };
            st.power = true;
            st.mode = "effect".to_string();
            st.effect = fx.to_string();
            st.reason = format!("Эффект: {}", label);
            reply = format!("✨ Включила эффект ленты: {}.", label);
        } else if let Some((r, g, b, label)) = parse_color_name_or_hex(&low) {
            st.power = true;
            st.mode = "solid".to_string();
            st.r = r;
            st.g = g;
            st.b = b;
            st.effect = "solid".to_string();
            st.reason = format!("Цвет: {}", label);
            tuya_color_cmd = Some((r, g, b));
            reply = format!("🎨 Поставила цвет ленты: {} (#{:02X}{:02X}{:02X}).", label, r, g, b);
        } else {
            return "Не поняла цвет. Примеры: /led auto · /led music · /led pink · /led purple · /led cyan · /led warm · /led #FF00AA · /led bright 60 · /led off".to_string();
        }
        st.seq += 1;
        let payload = st.to_json().to_string();
        let _ = state.led_tx.send(payload);
    }

    // v53.214: Route power, color & brightness commands to Smart Life / Tuya LED strip when configured
    if tuya_power_cmd.is_some() || tuya_color_cmd.is_some() || tuya_bright_cmd.is_some() {
        let cfg = state.config.read().await.clone();
        if !cfg.tuya_access_id.trim().is_empty() && !cfg.tuya_access_secret.trim().is_empty() {
            if let Some(turn_on) = tuya_power_cmd {
                match crate::tuya::find_and_control_by_name(&cfg, "лента", turn_on).await {
                    Ok(msg) => {
                        reply = format!("💡 {} (Smart Life: {})", if turn_on { "Включила LED-ленту!" } else { "Выключила LED-ленту." }, msg);
                    }
                    Err(e) => {
                        reply = format!("⚠️ Команда в Smart Life (Tuya) не прошла: {}", e);
                    }
                }
            } else if let Some((r, g, b)) = tuya_color_cmd {
                match crate::tuya::find_and_set_led_color(&cfg, "лента", r, g, b).await {
                    Ok(msg) => reply = format!("🎨 {} (Smart Life: {})", reply.trim_start_matches("🎨 "), msg),
                    Err(e) => reply = format!("⚠️ Цвет в Smart Life (Tuya) не применился: {}", e),
                }
            } else if let Some(pct) = tuya_bright_cmd {
                match crate::tuya::find_and_set_led_brightness(&cfg, "лента", pct).await {
                    Ok(msg) => reply = format!("🔆 Smart Life: {}", msg),
                    Err(e) => reply = format!("⚠️ Яркость в Smart Life (Tuya) не применилась: {}", e),
                }
            }
        }
    }

    reply
}

/// Background sync loop: in "auto" mode, maps Sophia's live emotion, voice, alert & sleep to RGB and broadcasts over `/ws/led`.
pub fn spawn_led_sync_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut last_broadcast = String::new();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(450)).await;
            // v53.214: Skip idle lock polling when no BLE/WS bridge client is connected to /ws/led
            if state.led_tx.receiver_count() == 0 {
                continue;
            }

            let mode = state.led_strip.read().await.mode.clone();
            if mode != "auto" {
                continue;
            }

            let speaking = state.is_voice_speaking_now();
            let sleeping = state.living_core.read().await.vitals.is_sleeping;
            let emotion = state
                .live_emotion
                .lock()
                .map(|e| e.clone())
                .unwrap_or_else(|_| "neutral".to_string());

            let (r, g, b, effect, reason, target_br) = if speaking {
                (255, 35, 165, "voice_pulse", "София говорит".to_string(), None)
            } else if sleeping {
                (255, 75, 15, "sleep", "Ночной режим (София спит)".to_string(), Some(18))
            } else {
                let (er, eg, eb) = emotion_to_rgb(&emotion);
                (er, eg, eb, "solid", format!("Эмоция: {}", emotion), None)
            };

            let changed = {
                let mut st = state.led_strip.write().await;
                if st.mode != "auto" || !st.power {
                    false
                } else {
                    let br = target_br.unwrap_or(st.brightness);
                    if st.r != r || st.g != g || st.b != b || st.effect != effect || st.reason != reason || st.brightness != br {
                        st.r = r;
                        st.g = g;
                        st.b = b;
                        st.brightness = br;
                        st.effect = effect.to_string();
                        st.reason = reason;
                        st.seq += 1;
                        true
                    } else {
                        false
                    }
                }
            };

            if changed {
                let payload = state.led_strip.read().await.to_json().to_string();
                if payload != last_broadcast {
                    last_broadcast = payload.clone();
                    let _ = state.led_tx.send(payload);
                }
            }
        }
    });
}

pub fn new_led_channel() -> broadcast::Sender<String> {
    let (tx, _) = broadcast::channel(32);
    tx
}
