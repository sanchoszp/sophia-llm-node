use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use base64::Engine;
use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::info;

use crate::state::AppState;

// ============================================================================
//  1. VAULT STORE — #2 «Переслал → София запомнила» + Напоминания
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultEntry {
    pub id: u64,
    pub created_at: String,
    pub source: String,
    pub summary: String,
    pub raw_text: String,
    pub tags: Vec<String>,
    pub remind_at_ts: Option<i64>,
    pub remind_at_str: Option<String>,
    #[serde(default)]
    pub reminded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VaultStore {
    pub next_id: u64,
    pub entries: Vec<VaultEntry>,
}

impl VaultStore {
    pub fn file_path() -> PathBuf {
        crate::config::data_dir().join("sophia_vault.json")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(mut s) = serde_json::from_str::<Self>(&raw) {
                if s.next_id == 0 {
                    s.next_id = s.entries.iter().map(|e| e.id).max().unwrap_or(0) + 1;
                }
                return s;
            }
        }
        Self { next_id: 1, entries: Vec::new() }
    }

    pub fn save(&self) {
        let p = Self::file_path();
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(p, &s);
        }
    }

    pub fn add_entry(
        &mut self,
        source: String,
        summary: String,
        raw_text: String,
        tags: Vec<String>,
        remind_at_ts: Option<i64>,
        remind_at_str: Option<String>,
    ) -> VaultEntry {
        if self.next_id == 0 {
            self.next_id = self.entries.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        }
        let id = self.next_id;
        self.next_id += 1;
        let entry = VaultEntry {
            id,
            created_at: Local::now().format("%d.%m %H:%M").to_string(),
            source,
            summary,
            raw_text,
            tags,
            remind_at_ts,
            remind_at_str,
            reminded: false,
        };
        self.entries.push(entry.clone());
        if self.entries.len() > 250 {
            let excess = self.entries.len() - 250;
            self.entries.drain(0..excess);
        }
        self.save();
        entry
    }

    pub fn delete_entry(&mut self, id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        if self.entries.len() != before {
            self.save();
            true
        } else {
            false
        }
    }

    pub fn clear_all(&mut self) -> usize {
        let count = self.entries.len();
        if count > 0 {
            self.entries.clear();
            self.save();
        }
        count
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<VaultEntry> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return self.entries.iter().rev().take(limit).cloned().collect();
        }
        let words: Vec<&str> = q
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 2)
            .collect();
        let mut scored: Vec<(usize, &VaultEntry)> = Vec::new();
        for e in &self.entries {
            let hay = format!(
                "{} {} {} {}",
                e.source,
                e.summary,
                e.raw_text,
                e.tags.join(" ")
            )
            .to_lowercase();
            let mut score = 0usize;
            if hay.contains(&q) {
                score += 10;
            }
            for w in &words {
                if hay.contains(w) {
                    score += 3;
                }
            }
            if score > 0 {
                scored.push((score, e));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.id.cmp(&a.1.id)));
        scored.into_iter().take(limit).map(|(_, e)| e.clone()).collect()
    }

    pub fn upcoming_reminders(&self, limit: usize) -> Vec<VaultEntry> {
        let mut list: Vec<VaultEntry> = self
            .entries
            .iter()
            .filter(|e| e.remind_at_ts.is_some() && !e.reminded)
            .cloned()
            .collect();
        list.sort_by_key(|e| e.remind_at_ts.unwrap_or(i64::MAX));
        list.truncate(limit);
        list
    }

    pub fn take_due_reminders(&mut self, now_ts: i64) -> Vec<VaultEntry> {
        let mut due = Vec::new();
        for e in &mut self.entries {
            if let Some(ts) = e.remind_at_ts {
                if !e.reminded && ts <= now_ts {
                    e.reminded = true;
                    due.push(e.clone());
                }
            }
        }
        if !due.is_empty() {
            self.save();
        }
        due
    }

    pub fn relevant_prompt_block(&self, query: &str, limit: usize) -> String {
        if self.entries.is_empty() {
            return String::new();
        }
        let mut items = self.search(query, limit);
        if items.is_empty() {
            // Still surface upcoming reminders + last 3 saved notes
            items = self.upcoming_reminders(3);
            for e in self.entries.iter().rev().take(3) {
                if !items.iter().any(|x| x.id == e.id) {
                    items.push(e.clone());
                }
            }
        }
        if items.is_empty() {
            return String::new();
        }
        let lines: Vec<String> = items
            .iter()
            .take(limit)
            .map(|e| {
                let rem = e
                    .remind_at_str
                    .as_ref()
                    .filter(|_| !e.reminded)
                    .map(|r| format!(" [⏰ {}]", r))
                    .unwrap_or_default();
                let tags = if e.tags.is_empty() {
                    String::new()
                } else {
                    format!(" #{}", e.tags.join(" #"))
                };
                format!("• #{} ({} | {}): {}{}{}", e.id, e.created_at, e.source, e.summary, rem, tags)
            })
            .collect();
        format!(
            "\n\n[Умный архив и напоминания пользователя (Vault)]\n{}",
            lines.join("\n")
        )
    }

    pub fn format_list_ru(&self) -> String {
        if self.entries.is_empty() {
            return "🗂 Архив пока пуст.\n\nПерешли мне любое сообщение, фото чека/схемы или напиши:\n• `/save <заметка>`\n• `/remind 30м проверить печать`\n• `/remind 18:30 забрать посылку`\n• `/find <слово>`".to_string();
        }
        let mut out = Vec::new();
        let rems = self.upcoming_reminders(6);
        if !rems.is_empty() {
            out.push("⏰ Активные напоминания:".to_string());
            for r in &rems {
                out.push(format!(
                    "• #{} [{}] — {}",
                    r.id,
                    r.remind_at_str.as_deref().unwrap_or("скоро"),
                    r.summary
                ));
            }
            out.push(String::new());
        }
        out.push(format!("🗂 Последние записи (всего {}):", self.entries.len()));
        for e in self.entries.iter().rev().take(10) {
            let tag_s = if e.tags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", e.tags.join(", "))
            };
            let short: String = e.summary.chars().take(95).collect();
            out.push(format!("• #{} ({}) {}{}", e.id, e.created_at, short, tag_s));
        }
        out.push("\nПоиск: `/find <слово>` • Удалить: `/delnote <номер>` или `/delnote all`".to_string());
        out.join("\n")
    }

    pub fn build_list_payload(&self) -> (String, Value) {
        let txt = self.format_list_ru();
        if self.entries.is_empty() {
            return (txt, json!({ "inline_keyboard": [] }));
        }
        let mut rows: Vec<Vec<Value>> = Vec::new();
        let mut cur_row: Vec<Value> = Vec::new();
        for e in self.entries.iter().rev().take(10) {
            cur_row.push(json!({
                "text": format!("🗑 #{}", e.id),
                "callback_data": format!("v:del:{}", e.id)
            }));
            if cur_row.len() == 3 {
                rows.push(std::mem::take(&mut cur_row));
            }
        }
        if !cur_row.is_empty() {
            rows.push(cur_row);
        }
        rows.push(vec![json!({
            "text": "🧹 Очистить весь архив",
            "callback_data": "v:clear_ask"
        })]);
        (txt, json!({ "inline_keyboard": rows }))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkyHistoryItem {
    pub ts: i64,
    pub severity: String,
    pub zone: String,
    pub summary: String,
}

pub fn push_sky_history(hist: &mut VecDeque<SkyHistoryItem>, severity: &str, zone: &str, summary: &str) {
    let now = chrono::Utc::now().timestamp();
    hist.push_back(SkyHistoryItem {
        ts: now,
        severity: severity.to_string(),
        zone: zone.to_string(),
        summary: summary.to_string(),
    });
    while hist.len() > 80 {
        hist.pop_front();
    }
}

/// Auto-extract simple Russian/English tags from saved content.
fn extract_auto_tags(text: &str) -> Vec<String> {
    let low = text.to_lowercase();
    let mut tags = Vec::new();
    let rules: &[(&[&str], &str)] = &[
        (&["http://", "https://", "t.me/", "github.com"], "ссылка"),
        (&["новая почта", "нова пошта", "укрпошта", "трек", "посылк", "посилк", "ттн", "2045"], "посылка"),
        (&["чек", "оплат", "грн", "uah", "usd", "счет", "рахунок", "карт", "моно"], "финансы"),
        (&["esp32", "stm32", "fpv", "дрон", "пины", "схем", "kicad", "stl", "3d", "принтер", "openscad"], "железо"),
        (&["парол", "логин", "токен", "ключ", "ip ", "192.168.", "ssh", "порт"], "доступ"),
        (&["купить", "заказать", "забрать", "позвонить", "встреч", "сделать", "напомни"], "задача"),
        (&["код", "rust", "python", "ошибк", "cargo", "git", "linux", "freebsd"], "код"),
    ];
    for (kws, tag) in rules {
        if kws.iter().any(|k| low.contains(k)) && !tags.iter().any(|t| t == tag) {
            tags.push((*tag).to_string());
        }
    }
    tags
}

/// Parses Russian/Ukrainian reminder time specifications from `/remind <spec> <text>` or free text.
/// Returns `Some((unix_ts, human_time_str, remaining_text))`.
pub fn parse_reminder_time(input: &str) -> Option<(i64, String, String)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let now = Local::now();
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }

    let t0 = tokens[0].to_lowercase();

    // Case 1: "30м", "45m", "2ч", "1h"
    if let Some((num_s, mult_secs)) = parse_compact_duration(&t0) {
        if let Ok(n) = num_s.parse::<i64>() {
            if n > 0 && n <= 10_000 {
                let target = now + Duration::seconds(n * mult_secs);
                let rest = tokens[1..].join(" ");
                return Some((
                    target.timestamp(),
                    target.format("%d.%m %H:%M").to_string(),
                    rest,
                ));
            }
        }
    }

    // Case 2: "через 30 мин ..." / "через 2 часа ..."
    if t0 == "через" && tokens.len() >= 3 {
        if let Ok(n) = tokens[1].parse::<i64>() {
            let unit = tokens[2].to_lowercase();
            let mult = if unit.starts_with("мин") || unit.starts_with("хв") || unit == "м" || unit == "m" {
                Some(60i64)
            } else if unit.starts_with("час") || unit.starts_with("год") || unit == "ч" || unit == "h" {
                Some(3600i64)
            } else if unit.starts_with("дн") || unit.starts_with("ден") || unit == "д" || unit == "d" {
                Some(86400i64)
            } else {
                None
            };
            if let Some(m) = mult {
                if n > 0 && n <= 10_000 {
                    let target = now + Duration::seconds(n * m);
                    let rest = tokens[3..].join(" ");
                    return Some((
                        target.timestamp(),
                        target.format("%d.%m %H:%M").to_string(),
                        rest,
                    ));
                }
            }
        }
    }

    // Case 3: "завтра [в] HH:MM ..."
    if t0 == "завтра" && tokens.len() >= 2 {
        let (time_tok, rest_idx) = if tokens[1].eq_ignore_ascii_case("в") && tokens.len() >= 3 {
            (tokens[2], 3usize)
        } else {
            (tokens[1], 2usize)
        };
        if let Some((hh, mm)) = parse_hhmm(time_tok) {
            let d = (now + Duration::days(1)).date_naive();
            if let Some(target) = make_local_dt(d, hh, mm) {
                return Some((
                    target.timestamp(),
                    target.format("%d.%m %H:%M").to_string(),
                    tokens[rest_idx..].join(" "),
                ));
            }
        } else {
            // "завтра <text>" -> default 09:00 tomorrow
            let d = (now + Duration::days(1)).date_naive();
            if let Some(target) = make_local_dt(d, 9, 0) {
                return Some((
                    target.timestamp(),
                    target.format("%d.%m %H:%M").to_string(),
                    tokens[1..].join(" "),
                ));
            }
        }
    }

    // Case 4: "DD.MM [в] HH:MM ..."
    if let Some((day, month)) = parse_ddmm(&t0) {
        if tokens.len() >= 2 {
            let (time_tok, rest_idx) = if tokens[1].eq_ignore_ascii_case("в") && tokens.len() >= 3 {
                (tokens[2], 3usize)
            } else {
                (tokens[1], 2usize)
            };
            let (hh, mm, used_idx) = if let Some((h, m)) = parse_hhmm(time_tok) {
                (h, m, rest_idx)
            } else {
                (9, 0, 1)
            };
            let mut year = now.year();
            if let Some(mut d) = NaiveDate::from_ymd_opt(year, month, day) {
                if d < now.date_naive() {
                    year += 1;
                    d = NaiveDate::from_ymd_opt(year, month, day).unwrap_or(d);
                }
                if let Some(target) = make_local_dt(d, hh, mm) {
                    return Some((
                        target.timestamp(),
                        target.format("%d.%m %H:%M").to_string(),
                        tokens[used_idx..].join(" "),
                    ));
                }
            }
        }
    }

    // Case 5: "[в] HH:MM ..."
    let (time_tok, rest_idx) = if t0 == "в" && tokens.len() >= 2 {
        (tokens[1], 2usize)
    } else {
        (tokens[0], 1usize)
    };
    if let Some((hh, mm)) = parse_hhmm(time_tok) {
        let mut d = now.date_naive();
        if let Some(mut target) = make_local_dt(d, hh, mm) {
            if target <= now {
                d = (now + Duration::days(1)).date_naive();
                target = make_local_dt(d, hh, mm)?;
            }
            return Some((
                target.timestamp(),
                target.format("%d.%m %H:%M").to_string(),
                tokens[rest_idx..].join(" "),
            ));
        }
    }

    None
}

fn parse_compact_duration(s: &str) -> Option<(&str, i64)> {
    for (suf, mult) in [
        ("мин", 60),
        ("хв", 60),
        ("м", 60),
        ("m", 60),
        ("час", 3600),
        ("год", 3600),
        ("ч", 3600),
        ("h", 3600),
        ("д", 86400),
        ("d", 86400),
    ] {
        if let Some(prefix) = s.strip_suffix(suf) {
            if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit()) {
                return Some((prefix, mult));
            }
        }
    }
    None
}

fn parse_hhmm(s: &str) -> Option<(u32, u32)> {
    let clean = s.trim_matches(|c: char| !c.is_ascii_digit() && c != ':');
    let (h_s, m_s) = clean.split_once(':')?;
    let h = h_s.parse::<u32>().ok()?;
    let m = m_s.parse::<u32>().ok()?;
    if h < 24 && m < 60 {
        Some((h, m))
    } else {
        None
    }
}

fn parse_ddmm(s: &str) -> Option<(u32, u32)> {
    let clean = s.trim_matches(|c: char| !c.is_ascii_digit() && c != '.');
    let (d_s, m_s) = clean.split_once('.')?;
    let d = d_s.parse::<u32>().ok()?;
    let m = m_s.parse::<u32>().ok()?;
    if (1..=31).contains(&d) && (1..=12).contains(&m) {
        Some((d, m))
    } else {
        None
    }
}

fn make_local_dt(d: NaiveDate, hh: u32, mm: u32) -> Option<chrono::DateTime<Local>> {
    let t = NaiveTime::from_hms_opt(hh, mm, 0)?;
    let ndt = NaiveDateTime::new(d, t);
    Local.from_local_datetime(&ndt).earliest()
}

/// Optional local E4B Vision description for forwarded/saved photos (zero cloud cost).
async fn describe_photo_via_local_e4b(
    client: &reqwest::Client,
    cfg: &crate::config::AppConfig,
    jpg_bytes: &[u8],
    caption: &str,
) -> Option<String> {
    let raw_url = cfg.gallery_llm_url.trim().trim_end_matches('/');
    if raw_url.is_empty() {
        return None;
    }
    let url = format!("{}/v1/chat/completions", raw_url);
    let model = if cfg.gallery_llm_model.trim().is_empty() {
        "default"
    } else {
        cfg.gallery_llm_model.trim()
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(jpg_bytes);
    let prompt = format!(
        "Пользователь сохранил это фото в личный архив. Подпись: «{}».\nКратко (1-2 предложения по-русски) извлеки главную суть: что на фото, важные числа, трек-номер, сумма, адрес, схема или дата, чтобы потом легко найти по поиску.",
        if caption.is_empty() { "без подписи" } else { caption }
    );
    let mut body = json!({
        "model": model,
        "messages": [{
            "role": "user",
            "content": [
                { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{}", b64) } },
                { "type": "text", "text": prompt }
            ]
        }],
        "session_id": "bg_worker",
        "ephemeral": true,
        "reset_session": true,
        "enable_thinking": false,
        "thinking_budget": 0,
        "temperature": 0.2,
        "max_tokens": 120
    });
    cfg.apply_gallery_params(&mut body, true);
    let resp = crate::config::apply_bearer_auth(
        client.post(&url),
        &cfg.gallery_llm_api_key,
    )
        .json(&body)
        .timeout(std::time::Duration::from_secs(24))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: Value = resp.json().await.ok()?;
    let mut txt = v.pointer("/choices/0/message/content")?.as_str()?.trim().to_string();
    while let Some(a) = txt.find("<thought>") {
        if let Some(b_rel) = txt[a..].find("</thought>") {
            txt.replace_range(a..a + b_rel + "</thought>".len(), "");
        } else {
            txt.truncate(a);
            break;
        }
    }
    let clean = txt.trim().to_string();
    if clean.is_empty() { None } else { Some(clean) }
}

/// Checks if a Telegram message is forwarded.
pub fn is_forwarded_message(msg: &Value) -> bool {
    msg.get("forward_origin").is_some()
        || msg.get("forward_from").is_some()
        || msg.get("forward_from_chat").is_some()
        || msg.get("forward_sender_name").is_some()
}

fn extract_forward_source(msg: &Value) -> String {
    if let Some(orig) = msg.get("forward_origin") {
        if let Some(title) = orig.pointer("/chat/title").and_then(|v| v.as_str()) {
            return format!("Переслано из «{}»", title);
        }
        if let Some(fnm) = orig.pointer("/sender_user/first_name").and_then(|v| v.as_str()) {
            return format!("Переслано от {}", fnm);
        }
        if let Some(snm) = orig.get("sender_user_name").and_then(|v| v.as_str()) {
            return format!("Переслано от {}", snm);
        }
    }
    if let Some(title) = msg.pointer("/forward_from_chat/title").and_then(|v| v.as_str()) {
        return format!("Переслано из «{}»", title);
    }
    if let Some(fnm) = msg.pointer("/forward_from/first_name").and_then(|v| v.as_str()) {
        return format!("Переслано от {}", fnm);
    }
    if let Some(snm) = msg.get("forward_sender_name").and_then(|v| v.as_str()) {
        return format!("Переслано от {}", snm);
    }
    "Переслано".to_string()
}

/// Handles a forwarded message (text, link, or photo) -> extracts essence via E4B Vision if photo,
/// auto-detects reminders, saves to Vault, and replies with a delete button.
pub async fn handle_forwarded_to_vault(
    client: &reqwest::Client,
    state: &Arc<AppState>,
    token: &str,
    chat_id: i64,
    msg: &Value,
    photo_bytes: Option<Vec<u8>>,
) {
    let source = extract_forward_source(msg);
    let text = msg
        .get("text")
        .or_else(|| msg.get("caption"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let cfg = state.config.read().await.clone();
    let mut summary = if let Some(ref bytes) = photo_bytes {
        match describe_photo_via_local_e4b(client, &cfg, bytes, &text).await {
            Some(desc) => {
                if text.is_empty() {
                    desc
                } else {
                    format!("{} ({})", desc, text.chars().take(120).collect::<String>())
                }
            }
            None => {
                if text.is_empty() {
                    "Сохранённое фото из пересланного сообщения".to_string()
                } else {
                    text.chars().take(200).collect()
                }
            }
        }
    } else {
        text.chars().take(220).collect()
    };

    if summary.trim().is_empty() {
        summary = "Пересланное сообщение (медиа без текста)".to_string();
    }

    // Try auto-extracting a reminder time from the text (e.g. "завтра в 10:00 ...")
    let mut remind_ts = None;
    let mut remind_str = None;
    for line in text.lines() {
        if let Some((ts, rstr, _)) = parse_reminder_time(line) {
            remind_ts = Some(ts);
            remind_str = Some(rstr);
            break;
        }
    }

    let tags = extract_auto_tags(&format!("{} {}", summary, text));
    let entry = state.vault.write().await.add_entry(
        source.clone(),
        summary.clone(),
        text.clone(),
        tags.clone(),
        remind_ts,
        remind_str.clone(),
    );

    let mut reply = format!("🗂 Запомнила в архив (#{})!\n📌 {}", entry.id, entry.summary);
    if !tags.is_empty() {
        reply.push_str(&format!("\n🏷 Теги: #{}", tags.join(" #")));
    }
    if let Some(r) = remind_str {
        reply.push_str(&format!("\n⏰ Авто-напоминание: {}", r));
    }
    let kb = json!({
        "inline_keyboard": [[
            { "text": "🗂 Весь архив", "callback_data": "p:vault" },
            { "text": "🗑 Удалить", "callback_data": format!("v:del:{}", entry.id) }
        ]]
    });
    let _ = send_message_markup(client, token, chat_id, &reply, kb).await;
    state
        .push_log("system", format!("🗂 Vault #{}: {}", entry.id, entry.summary.chars().take(80).collect::<String>()))
        .await;
}

// ============================================================================
//  2. TELEGRAM INLINE MARKUP HELPERS
// ============================================================================

pub async fn send_message_markup(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    text: &str,
    reply_markup: Value,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendMessage", token);
    let resp = client
        .post(&url)
        .json(&json!({
            "chat_id": chat_id,
            "text": text,
            "reply_markup": reply_markup
        }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("sendMessage HTTP {}", resp.status()));
    }
    Ok(())
}

pub async fn edit_message_markup(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    message_id: i64,
    text: &str,
    reply_markup: Value,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/editMessageText", token);
    let _ = client
        .post(&url)
        .json(&json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": text,
            "reply_markup": reply_markup
        }))
        .send()
        .await;
    Ok(())
}

pub async fn answer_callback(
    client: &reqwest::Client,
    token: &str,
    callback_id: &str,
    text: &str,
) {
    let url = format!("https://api.telegram.org/bot{}/answerCallbackQuery", token);
    let _ = client
        .post(&url)
        .json(&json!({
            "callback_query_id": callback_id,
            "text": text,
            "show_alert": false
        }))
        .send()
        .await;
}

// ============================================================================
//  3. INTERACTIVE CONTROL PANEL — #1 «Пульт от ПК и дома» (/panel)
// ============================================================================

fn lock_windows_workstation() {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("rundll32.exe")
            .args(["user32.dll,LockWorkStation"])
            .spawn();
    }
}

pub async fn build_panel_payload(state: &Arc<AppState>) -> (String, Value) {
    let cfg = state.config.read().await.clone();
    let pc = crate::pc_tools::get_pc_status_async().await;
    let cpu = pc.get("cpu_percent").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let ram_used = pc.get("ram_used_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let ram_tot = pc.get("ram_total_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let win_title = crate::watch_together::get_active_window_title().await;
    let win_disp = if win_title.is_empty() {
        "рабочий стол".to_string()
    } else {
        win_title.chars().take(42).collect()
    };

    let music_st = state.music.status(&cfg.yt_dlp_path, &cfg.ffmpeg_path).await;
    let out_label = match cfg.music_output.to_lowercase().as_str() {
        "phone" => "Телефон",
        "esp32" => "ESP32",
        _ => "ПК",
    };
    let music_line = if music_st.playing {
        format!("▶️ {} ({}% · {})", music_st.title.chars().take(34).collect::<String>(), cfg.music_volume, out_label)
    } else {
        format!("⏹ тишина ({}% · {})", cfg.music_volume, out_label)
    };

    let wt_on = state.watch_together_enabled.load(Ordering::Relaxed);
    let latest_th = state.latest_threat.read().await.clone();
    let sky_line = if latest_th.id == 0 {
        "🟢 чисто / ожидание".to_string()
    } else {
        let icon = match latest_th.severity.as_str() {
            "clear" => "🟢",
            "warning" => "🟡",
            _ => "🔴",
        };
        format!(
            "{} {} ({})",
            icon,
            latest_th.zone,
            latest_th.summary.chars().take(40).collect::<String>()
        )
    };

    let mut tuya_devs = if !cfg.tuya_access_id.trim().is_empty() && !cfg.tuya_access_secret.trim().is_empty() {
        crate::tuya::list_devices_cached(&cfg, false).await.unwrap_or_default()
    } else {
        Vec::new()
    };
    // Online devices first, with room light ("лента") pinned at the very top
    tuya_devs.sort_by(|a, b| {
        let a_lenta = a.name.to_lowercase().contains("лент");
        let b_lenta = b.name.to_lowercase().contains("лент");
        b_lenta
            .cmp(&a_lenta)
            .then_with(|| b.online.cmp(&a.online))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let mut lines = vec![
        format!("🎛 Пульт Софии ({})", Local::now().format("%H:%M:%S")),
        format!("💻 ПК: CPU {:.0}% | RAM {:.1}/{:.0} ГБ", cpu, ram_used, ram_tot),
        format!("🪟 Окно: {}", win_disp),
        format!("🎵 Музыка: {}", music_line),
        format!("👀 Watch-Together (E4B): {}", if wt_on { "ВКЛ" } else { "ВЫКЛ" }),
        format!("🛡️ Небо: {}", sky_line),
    ];

    if !tuya_devs.is_empty() {
        lines.push(String::new());
        lines.push("🔌 Умный дом (Tuya):".to_string());
        for d in tuya_devs.iter().take(6) {
            let st = if !d.online {
                "🔴 офлайн"
            } else if d.is_on == Some(true) {
                "🟢 ВКЛ"
            } else {
                "⚪ ВЫКЛ"
            };
            lines.push(format!("• {} — {}", d.name, st));
        }
    }

    let mut rows: Vec<Vec<Value>> = vec![
        vec![
            json!({ "text": "🎤 Разбудить Софию", "callback_data": "p:wake" }),
            json!({ "text": "🔄 Обновить", "callback_data": "p:refresh" }),
        ],
        vec![
            json!({ "text": "🔉 -15%", "callback_data": "p:vdown" }),
            json!({ "text": format!("🔊 +15% ({}%)", cfg.music_volume), "callback_data": "p:vup" }),
            json!({
                "text": match cfg.music_output.to_lowercase().as_str() {
                    "phone" => "📱 Телефон",
                    "esp32" => "📟 ESP32",
                    _ => "💻 ПК",
                },
                "callback_data": "p:out"
            }),
        ],
        vec![
            json!({ "text": "⏭ След. трек", "callback_data": "p:next" }),
            json!({ "text": "⏹ Стоп музыка", "callback_data": "p:stop" }),
            json!({ "text": "🖥 Скрин + E4B", "callback_data": "p:screen" }),
        ],
        vec![
            json!({
                "text": if wt_on { "👀 Watch E4B: ВКЛ" } else { "👀 Watch E4B: ВЫКЛ" },
                "callback_data": "p:watch"
            }),
            json!({ "text": "📰 Дайджест", "callback_data": "p:digest" }),
        ],
        vec![
            json!({ "text": "🔒 Блокировка ПК", "callback_data": "p:lock" }),
            json!({ "text": "🗂 Архив / Напомин.", "callback_data": "p:vault" }),
        ],
        vec![
            json!({ "text": "📋 Заявки UserSide", "callback_data": "us:list" }),
        ],
    ];

    // Add dynamic Tuya toggle buttons (2 per row, up to 6 devices)
    let mut tuya_row: Vec<Value> = Vec::new();
    for d in tuya_devs.iter().take(6) {
        let icon = if !d.online { "🔴" } else if d.is_on == Some(true) { "🟢" } else { "⚪" };
        let short_name: String = d.name.chars().take(16).collect();
        tuya_row.push(json!({
            "text": format!("{} {}", icon, short_name),
            "callback_data": format!("t:{}", d.id)
        }));
        if tuya_row.len() == 2 {
            rows.push(std::mem::take(&mut tuya_row));
        }
    }
    if !tuya_row.is_empty() {
        rows.push(tuya_row);
    }

    (lines.join("\n"), json!({ "inline_keyboard": rows }))
}

/// Handles inline button callback queries from `/panel`, `/digest`, and Vault.
pub async fn handle_callback_query(
    client: &reqwest::Client,
    state: &Arc<AppState>,
    token: &str,
    cb: &Value,
) {
    let cb_id = cb.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let data = cb.get("data").and_then(|v| v.as_str()).unwrap_or("");
    let Some(msg) = cb.get("message") else { return };
    let Some(chat_id) = msg.pointer("/chat/id").and_then(|v| v.as_i64()) else { return };
    let msg_id = msg.get("message_id").and_then(|v| v.as_i64()).unwrap_or(0);

    // Security: verify owner chat_id
    let allowed = state.config.read().await.parsed_telegram_chats();
    if !allowed.is_empty() && !allowed.contains(&chat_id) {
        return;
    }

    if data == "p:refresh" {
        answer_callback(client, token, cb_id, "Обновляю пульт...").await;
        let (txt, kb) = build_panel_payload(state).await;
        let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
        return;
    }

    if data == "p:next" {
        let res = state.music.next_track().await;
        let toast = match res {
            Ok(t) => format!("⏭ {}", t.chars().take(40).collect::<String>()),
            Err(e) => format!("⏭ {}", e.chars().take(40).collect::<String>()),
        };
        answer_callback(client, token, cb_id, &toast).await;
        let (txt, kb) = build_panel_payload(state).await;
        let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
        return;
    }

    if data == "p:wake" {
        if state.devices.read().await.is_empty() {
            answer_callback(client, token, cb_id, "⚠️ AiKoder сейчас не подключён").await;
        } else {
            let _ = state.proactive_tx.send("__REMOTE_WAKE__".to_string());
            answer_callback(client, token, cb_id, "🎤 Разбудила Софию! Говори в AiKoder").await;
        }
        return;
    }

    if data == "p:vdown" || data == "p:vup" {
        let delta: i64 = if data == "p:vup" { 15 } else { -15 };
        let (vol, out_t, phone_u) = {
            let mut cfg = state.config.write().await;
            let next = (cfg.music_volume as i64 + delta).clamp(0, 100) as u8;
            cfg.music_volume = next;
            let _ = cfg.save();
            (next, cfg.music_output.clone(), cfg.gallery_llm_url.clone())
        };
        let target = state.music.set_volume(vol, &out_t, &phone_u).await;
        let target_ru = match target.as_str() {
            "phone" => "Телефон",
            "esp32" => "ESP32",
            _ => "ПК",
        };
        answer_callback(client, token, cb_id, &format!("🔊 Громкость: {}% ({})", vol, target_ru)).await;
        let (txt, kb) = build_panel_payload(state).await;
        let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
        return;
    }

    if data == "p:stop" {
        state.music.stop().await;
        answer_callback(client, token, cb_id, "⏹ Музыка остановлена").await;
        let (txt, kb) = build_panel_payload(state).await;
        let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
        return;
    }

    if data == "p:out" {
        let next_label = {
            let mut cfg = state.config.write().await;
            let next = match cfg.music_output.to_lowercase().as_str() {
                "pc" => "phone",
                "phone" => "esp32",
                _ => "pc",
            };
            cfg.music_output = next.to_string();
            let _ = cfg.save();
            let phone_u = cfg.gallery_llm_url.clone();
            drop(cfg);
            state.music.set_phone_url(phone_u).await;
            match next {
                "phone" => "📱 Вывод звука: Телефон (:8770)",
                "esp32" => "📟 Вывод звука: AiKoder ESP32",
                _ => "🔊 Вывод звука: Колонки ПК",
            }
        };
        answer_callback(client, token, cb_id, next_label).await;
        let (txt, kb) = build_panel_payload(state).await;
        let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
        return;
    }

    if data == "p:watch" {
        let cur = state.watch_together_enabled.load(Ordering::Relaxed);
        let next = !cur;
        state.watch_together_enabled.store(next, Ordering::Relaxed);
        { let mut c = state.config.write().await; c.watch_together_enabled = next; let _ = c.save(); }
        answer_callback(
            client,
            token,
            cb_id,
            if next { "👀 Watch-Together ВКЛ" } else { "🙈 Watch-Together ВЫКЛ" },
        )
        .await;
        let (txt, kb) = build_panel_payload(state).await;
        let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
        return;
    }

    if data == "p:lock" {
        lock_windows_workstation();
        answer_callback(client, token, cb_id, "🔒 ПК заблокирован!").await;
        state.push_log("system", "🔒 ПК заблокирован с пульта Telegram").await;
        return;
    }

    if data == "p:screen" {
        answer_callback(client, token, cb_id, "🖥 Делаю скриншот + E4B Vision...").await;
        let st_c = state.clone();
        let cl_c = client.clone();
        let tk_c = token.to_string();
        tokio::spawn(async move {
            match crate::pc_tools::capture_pc_screen_jpeg().await {
                Ok(jpg) => {
                    let _ = crate::telegram::send_telegram_photo(&cl_c, &tk_c, chat_id, jpg, "🖥 Скриншот ПК").await;
                    if let Ok(Some(comment)) = crate::watch_together::run_watch_together_once(st_c, true).await {
                        let _ = crate::telegram::send_telegram_text(&cl_c, &tk_c, chat_id, &format!("👀 {}", comment)).await;
                    }
                }
                Err(e) => {
                    let _ = crate::telegram::send_telegram_text(&cl_c, &tk_c, chat_id, &format!("Ошибка скриншота: {}", e)).await;
                }
            }
        });
        return;
    }

    if data == "p:digest" {
        answer_callback(client, token, cb_id, "📰 Собираю дайджест...").await;
        let st_c = state.clone();
        let cl_c = client.clone();
        let tk_c = token.to_string();
        tokio::spawn(async move {
            let txt = build_quiet_digest(&cl_c, &st_c, false).await;
            let _ = crate::telegram::send_telegram_text(&cl_c, &tk_c, chat_id, &txt).await;
        });
        return;
    }

    if data == "p:vault" {
        answer_callback(client, token, cb_id, "🗂 Открываю архив").await;
        let (txt, kb) = state.vault.read().await.build_list_payload();
        let _ = send_message_markup(client, token, chat_id, &txt, kb).await;
        return;
    }

    if data == "r:save" {
        let txt = state.last_research_text.read().await.clone();
        if txt.trim().is_empty() {
            answer_callback(client, token, cb_id, "Нет свежего ресёрча для сохранения").await;
        } else {
            let entry = state.vault.write().await.add_entry(
                "Веб-ресёрч".to_string(),
                txt.chars().take(240).collect(),
                txt,
                vec!["ресёрч".to_string()],
                None,
                None,
            );
            answer_callback(client, token, cb_id, &format!("💾 Сохранено в архив (#{})", entry.id)).await;
        }
        return;
    }

    if let Some(id_str) = data.strip_prefix("m:del:") {
        if let Ok(id) = id_str.parse::<u64>() {
            let ok = state.web_monitors.write().await.delete(id);
            answer_callback(client, token, cb_id, if ok { "🗑 Монитор удалён" } else { "Не найден" }).await;
            let (txt, kb) = crate::web_agent::build_monitors_message(state).await;
            let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
        }
        return;
    }

    if let Some(id_str) = data.strip_prefix("m:run:") {
        if let Ok(id) = id_str.parse::<u64>() {
            let mon_opt = state.web_monitors.read().await.monitors.iter().find(|m| m.id == id).cloned();
            if let Some(mon) = mon_opt {
                answer_callback(client, token, cb_id, &format!("🔄 Проверяю монитор #{}...", id)).await;
                let st_c = state.clone();
                let cl_c = client.clone();
                let tk_c = token.to_string();
                tokio::spawn(async move {
                    match crate::web_agent::check_web_monitor_once(&cl_c, &st_c, &mon, true).await {
                        Ok((matched, summary, url, fp)) => {
                            let now_ts = chrono::Utc::now().timestamp();
                            {
                                let mut s = st_c.web_monitors.write().await;
                                if let Some(m) = s.monitors.iter_mut().find(|x| x.id == mon.id) {
                                    m.last_check_ts = now_ts;
                                    m.last_fp = fp;
                                    m.last_verdict = summary.clone();
                                    s.save();
                                }
                            }
                            let icon = if matched { "🔔 СРАБОТАЛО" } else { "✅ Проверено (условие не сработало)" };
                            let msg = format!("{} (монитор #{})
📌 {}
🔗 {}", icon, mon.id, summary, url);
                            let _ = crate::telegram::send_telegram_text(&cl_c, &tk_c, chat_id, &msg).await;
                        }
                        Err(e) => {
                            let _ = crate::telegram::send_telegram_text(&cl_c, &tk_c, chat_id, &format!("⚠️ Ошибка монитора #{}: {}", mon.id, e)).await;
                        }
                    }
                });
            } else {
                answer_callback(client, token, cb_id, "Монитор не найден").await;
            }
        }
        return;
    }

    if data == "us:list" || data.starts_with("us:list:") {
        let tf = data.strip_prefix("us:list:").map(|s| s.trim()).filter(|s| !s.is_empty());
        let toast = match tf {
            Some(f) => format!("📋 Загружаю заявки ({})...", f),
            None => "📋 Загружаю заявки UserSide...".to_string(),
        };
        answer_callback(client, token, cb_id, &toast).await;
        let cfg = state.config.read().await.clone();
        match crate::userside::fetch_open_tasks(&cfg, 25, tf).await {
            Ok((tasks, _cat)) => {
                let (txt, kb) = crate::userside::build_task_list_payload(&cfg, &tasks, tf);
                if data.starts_with("us:list:") {
                    let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
                } else {
                    let _ = send_message_markup(client, token, chat_id, &txt, kb).await;
                }
            }
            Err(e) => {
                let _ = crate::telegram::send_telegram_text(client, token, chat_id, &format!("❌ UserSide: {}", e)).await;
            }
        }
        return;
    }

    if let Some(id_str) = data.strip_prefix("us:show:") {
        if let Ok(tid) = id_str.parse::<u64>() {
            answer_callback(client, token, cb_id, &format!("📋 Заявка #{}", tid)).await;
            let cfg = state.config.read().await.clone();
            match crate::userside::fetch_single_task(&cfg, tid).await {
                Ok((task, _)) => {
                    let (txt, kb) = crate::userside::build_task_card_payload(&cfg, &task, false);
                    let _ = send_message_markup(client, token, chat_id, &txt, kb).await;
                }
                Err(e) => {
                    let _ = crate::telegram::send_telegram_text(client, token, chat_id, &format!("❌ UserSide: {}", e)).await;
                }
            }
        }
        return;
    }

    if let Some(rest) = data.strip_prefix("us:") {
        if let Some((act, id_str)) = rest.split_once(':') {
            if matches!(act, "done" | "work" | "hold") {
                if let Ok(tid) = id_str.parse::<u64>() {
                    let cfg = state.config.read().await.clone();
                    match crate::userside::change_task_state(&cfg, tid, act, None).await {
                        Ok(res_msg) => {
                            answer_callback(client, token, cb_id, &format!("✅ {}", res_msg)).await;
                            state.push_log("system", format!("UserSide TG: {}", res_msg)).await;
                            if let Ok((task, _)) = crate::userside::fetch_single_task(&cfg, tid).await {
                                let (txt, kb) = crate::userside::build_task_card_payload(&cfg, &task, false);
                                let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
                            }
                        }
                        Err(e) => {
                            answer_callback(client, token, cb_id, &format!("❌ {}", e.chars().take(55).collect::<String>())).await;
                        }
                    }
                    return;
                }
            }
        }
    }

    if data == "v:clear_ask" {
        answer_callback(client, token, cb_id, "Подтверди очистку архива").await;
        let kb = json!({
            "inline_keyboard": [[
                { "text": "✅ Да, удалить всё", "callback_data": "v:clear_yes" },
                { "text": "❌ Отмена", "callback_data": "v:clear_no" }
            ]]
        });
        let _ = edit_message_markup(
            client,
            token,
            chat_id,
            msg_id,
            "⚠️ Точно удалить все заметки и напоминания из архива?",
            kb,
        )
        .await;
        return;
    }

    if data == "v:clear_yes" {
        let count = state.vault.write().await.clear_all();
        answer_callback(client, token, cb_id, &format!("🧹 Удалено записей: {}", count)).await;
        let (txt, kb) = state.vault.read().await.build_list_payload();
        let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
        return;
    }

    if data == "v:clear_no" {
        answer_callback(client, token, cb_id, "Отменено").await;
        let (txt, kb) = state.vault.read().await.build_list_payload();
        let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
        return;
    }

    if let Some(id_str) = data.strip_prefix("v:del:") {
        if let Ok(id) = id_str.parse::<u64>() {
            let removed = state.vault.write().await.delete_entry(id);
            answer_callback(
                client,
                token,
                cb_id,
                if removed { "🗑 Удалено из архива" } else { "Уже удалено" },
            )
            .await;
            let (txt, kb) = state.vault.read().await.build_list_payload();
            let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
        }
        return;
    }

    if let Some(dev_key) = data.strip_prefix("t:") {
        let cfg = state.config.read().await.clone();
        if let Ok(devs) = crate::tuya::list_devices_cached(&cfg, false).await {
            let found = devs
                .iter()
                .find(|d| d.id == dev_key)
                .or_else(|| dev_key.parse::<usize>().ok().and_then(|idx| devs.get(idx)));
            if let Some(dev) = found {
                    let target = !dev.is_on.unwrap_or(false);
                    match crate::tuya::send_switch_command(&cfg, &dev.id, &dev.switch_code, target).await {
                        Ok(_) => {
                            let label = format!(
                                "🔌 {} → {}",
                                dev.name,
                                if target { "ВКЛ" } else { "ВЫКЛ" }
                            );
                            answer_callback(client, token, cb_id, &label).await;
                            state.push_log("system", format!("TG Пульт: {}", label)).await;
                        }
                        Err(e) => {
                            answer_callback(client, token, cb_id, &format!("Ошибка Tuya: {}", e.chars().take(40).collect::<String>())).await;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(450)).await;
                    let (txt, kb) = build_panel_payload(state).await;
                    let _ = edit_message_markup(client, token, chat_id, msg_id, &txt, kb).await;
                return;
            }
        }
        answer_callback(client, token, cb_id, "Устройство Tuya не найдено").await;
    }
}

// ============================================================================
//  4. QUIET DIGEST — #7 «Тихий дайджест» (/digest + 08:30 & 22:00 auto)
// ============================================================================

fn is_junk_headline(title: &str) -> bool {
    let low = title.to_lowercase();
    const JUNK: &[&str] = &[
        "в программе тк", "телепрограмм", "гороскоп", "именины", "какой сегодня праздник",
        "церковный праздник", "народные приметы", "магнитные бури", "рецепт ", "рецепты",
        "астролог", "таро ", "шоу-бизнес", "похудеть", "диета", "знаки зодиака",
        "лунный календарь", "курсы валют в обменниках", "афиша ", "погода в запорожье на",
    ];
    JUNK.iter().any(|k| low.contains(k))
}

fn clean_rss_text(raw: &str) -> String {
    let pre = raw
        .trim()
        .trim_start_matches("<![CDATA[")
        .trim_end_matches("]]>")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ");
    let mut out = String::with_capacity(pre.len());
    let mut in_tag = false;
    for ch in pre.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// v53.226: Trim text cleanly on a word/sentence boundary without slicing mid-word.
pub fn trim_word_boundary(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let slice: String = trimmed.chars().take(max_chars).collect();
    if let Some(pos) = slice.rfind(|c: char| c.is_whitespace()) {
        let head = slice[..pos].trim_end_matches(|c: char| " ,;:-—–".contains(c));
        if !head.is_empty() {
            return format!("{}…", head);
        }
    }
    format!("{}…", slice.trim())
}

/// v53.226: Detect Google News RSS descriptions that just repeat the `<title>` + related headlines.
fn is_redundant_rss_desc(title: &str, desc: &str) -> bool {
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_alphanumeric() || c.is_whitespace())
            .flat_map(|c| c.to_lowercase())
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let tn = norm(title);
    let dn = norm(desc);
    if dn.is_empty() || tn.is_empty() || dn == tn {
        return true;
    }
    // Strip trailing " - Source" from title before checking prefix overlap
    let title_core = title.rsplit_once(" - ").map(|(a, _)| norm(a)).unwrap_or_else(|| tn.clone());
    let probe: String = title_core.chars().take(28).collect();
    !probe.is_empty() && dn.starts_with(&probe)
}

fn format_rss_item_clean(category: &str, title: &str, raw_desc: Option<&str>) -> String {
    let clean_title = trim_word_boundary(title, 180);
    let desc_suffix = raw_desc
        .map(clean_rss_text)
        .filter(|d| d.chars().count() > 24 && !is_redundant_rss_desc(&clean_title, d))
        .map(|d| format!(" — {}", trim_word_boundary(&d, 150)))
        .unwrap_or_default();
    format!("[{}] {}{}", category, clean_title, desc_suffix)
}

async fn fetch_rss_feed_items(client: &reqwest::Client, url: &str, category: &str, max_items: usize) -> Vec<String> {
    let Ok(resp) = client
        .get(url)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    else {
        return Vec::new();
    };
    let Ok(xml) = resp.text().await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut cur = 0usize;
    while let Some(pos) = xml[cur..].find("<item>") {
        let item_start = cur + pos + 6;
        let rest = &xml[item_start..];
        let Some(end) = rest.find("</item>") else { break };
        let block = &rest[..end];
        if let (Some(ta), Some(tb)) = (block.find("<title>"), block.find("</title>")) {
            if tb > ta + 7 {
                let title = clean_rss_text(&block[ta + 7..tb]);
                if !title.is_empty() && !is_junk_headline(&title) {
                    let raw_desc = if let (Some(da), Some(db)) = (block.find("<description>"), block.find("</description>")) {
                        if db > da + 13 {
                            Some(&block[da + 13..db])
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    out.push(format_rss_item_clean(category, &title, raw_desc));
                    if out.len() >= max_items {
                        break;
                    }
                }
            }
        }
        cur = item_start + end + 7;
    }
    out
}

async fn curate_digest_news(
    state: &Arc<AppState>,
    client: &reqwest::Client,
    cfg: &crate::config::AppConfig,
    candidates: &[String],
) -> Option<String> {
    if candidates.is_empty() {
        return None;
    }
    let list_block = candidates.join("\n");
    let prompt = format!(
        "Ты — редактор утренней/вечерней сводки для Александра из Запорожья.\n\
         Из сырого списка заголовков ниже отбери 5–6 ДЕЙСТВИТЕЛЬНО ВАЖНЫХ новостей за последние сутки и напиши живую, содержательную сводку по-русски.\n\n\
         Правила:\n\
         1. Разбей по темам с эмодзи: 🇺🇦 Украина / фронт / энергетика (2-3 пункта), 📍 Запорожье (1-2 действительно важных пункта: обстрелы, свет, вода, инфраструктура), 🌍 Мир и технологии (1-2 пункта).\n\
         2. Для КАЖДОГО пункта напиши не сухой заголовок, а 1–2 конкретных, содержательных предложения (суть, цифры, последствия).\n\
         3. БЕЗ мусора: выкидывай телепрограммы, гороскопы, жёлтый кликбейт, дубли одного и того же события, пустые фразы и лишние вводные вроде «Вот ваша сводка».\n\
         4. СТРОГАЯ ТОЧНОСТЬ ФАКТОВ: никогда не меняй местами субъект и объект (КТО → КОМУ даёт/недополучает/наносит удар; если в заголовке «Украина недополучит от ЕС» — пиши строго «Украина недополучит от ЕС», а не наоборот). Не додумывай цифры и факты, которых нет в исходной строке. Пиши грамотно, без обрывов слов.\n\
         5. Новости про Украину и Киев клади ТОЛЬКО в «🇺🇦 Украина / фронт / энергетика», а не в «🌍 Мир и технологии».\n\
         6. Только чистый текст для Telegram (без Markdown-звёздочек ** и без ссылок).\n\n\
         Сырые новости:\n{}",
        list_block
    );

    // 0. v53.226: Twice-daily Telegram digest goes directly to main Gemma GPU (:8770) first
    // (much faster & cleaner Russian than CPU Qwen 4B, which timed out on 20 RSS items).
    // 0. v53.229: Try dedicated secondary background LLM node (Qwen 3.8 4B with tuned sampling) first
    if let Some((bg_base, bg_model)) = cfg.dedicated_bg_llm() {
        let _bg_permit = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            state.llm_bg_sem.acquire(),
        )
        .await
        .ok()
        .and_then(|r| r.ok());
        let bg_url = format!("{}/v1/chat/completions", bg_base);
        let bg_body = crate::config::build_bg_qwen_payload(
            &bg_model,
            json!([
                { "role": "system", "content": "Ты — сильный новостной редактор. Пиши содержательно, чётко, без воды, без кликбейта и без <thought>/<think> в ответе." },
                { "role": "user", "content": prompt }
            ]),
            0.15,
            700,
        );
        if let Ok(resp) = crate::config::apply_bearer_auth(
            state.http_lan.post(&bg_url),
            &cfg.bg_llm_api_key,
        )
            .json(&bg_body)
            .timeout(std::time::Duration::from_secs(90))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if let Some(raw) = v.pointer("/choices/0/message/content").and_then(|x| x.as_str()) {
                        let clean = crate::config::strip_bg_thinking_tags(raw).replace("**", "");
                        if clean.chars().count() >= 120 {
                            return Some(clean);
                        }
                    }
                }
            }
        }
    }

    // 1. Fallback to main Gemma GPU (:8770) if dedicated BG LLM is offline or timed out
    let g_raw = cfg.gallery_llm_url.trim().trim_end_matches('/');
    if !g_raw.is_empty() {
        let _bg_permit = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            state.llm_bg_sem.acquire(),
        )
        .await
        .ok()
        .and_then(|r| r.ok());
        let _bg_guard = crate::state::BackgroundLlmGuard::enter(state.clone());
        let url = format!("{}/v1/chat/completions", g_raw);
        let model = if cfg.gallery_llm_model.trim().is_empty() {
            "default"
        } else {
            cfg.gallery_llm_model.trim()
        };
        let mut body = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": "Ты — сильный новостной редактор. Пиши содержательно, чётко, без воды, без кликбейта и без <thought> в ответе." },
                { "role": "user", "content": prompt }
            ],
            "session_id": "bg_worker",
            "ephemeral": true,
            "reset_session": true,
            "enable_thinking": false,
            "thinking_budget": 0,
            "temperature": 0.15,
            "max_tokens": 700
        });
        cfg.apply_gallery_params(&mut body, true);
        if let Ok(resp) = crate::config::apply_bearer_auth(
            state.http_lan.post(&url),
            &cfg.gallery_llm_api_key,
        )
            .json(&body)
            .timeout(std::time::Duration::from_secs(75))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if let Some(raw) = v.pointer("/choices/0/message/content").and_then(|x| x.as_str()) {
                        let mut txt = raw.to_string();
                        while let Some(a) = txt.find("<thought>") {
                            if let Some(b_rel) = txt[a..].find("</thought>") {
                                txt.replace_range(a..a + b_rel + "</thought>".len(), "");
                            } else {
                                txt.truncate(a);
                                break;
                            }
                        }
                        let clean = txt.trim().replace("**", "");
                        if clean.chars().count() >= 120 {
                            return Some(clean);
                        }
                    }
                }
            }
        }
    }

    // 2. Fallback to Gemini Flash if API key is configured
    if !cfg.gemini_api_key.trim().is_empty() {
        let model = if cfg.auto_memory_model.trim().is_empty() {
            "gemini-2.5-flash".to_string()
        } else {
            cfg.auto_memory_model.trim().to_string()
        };
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
            model,
            cfg.gemini_api_key.trim()
        );
        let body = json!({
            "contents": [{ "role": "user", "parts": [{ "text": prompt }] }],
            "generationConfig": { "temperature": 0.15, "maxOutputTokens": 750 }
        });
        if let Ok(resp) = client
            .post(&url)
            .json(&body)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
        {
            if let Ok(v) = resp.json::<Value>().await {
                if let Some(raw) = v.pointer("/candidates/0/content/parts/0/text").and_then(|x| x.as_str()) {
                    let clean = raw.trim().replace("**", "");
                    if clean.chars().count() >= 120 {
                        return Some(clean);
                    }
                }
            }
        }
    }

    None
}

pub async fn build_quiet_digest(
    client: &reqwest::Client,
    state: &Arc<AppState>,
    is_morning: bool,
) -> String {
    let now = Local::now();
    let cfg = state.config.read().await.clone();
    let header = if is_morning {
        format!("☀️ Утренний дайджест ({})", now.format("%d.%m • %H:%M"))
    } else if now.hour() >= 19 || now.hour() < 5 {
        format!("🌙 Вечерний дайджест ({})", now.format("%d.%m • %H:%M"))
    } else {
        format!("📰 Дайджест ({})", now.format("%d.%m • %H:%M"))
    };

    // 1. Weather in Zaporizhzhia
    let w = state.weather.read().await.clone();
    let sign = if w.temp_c > 0 { "+" } else { "" };
    let cond_ru = match w.cond.as_str() {
        "rain" => "дождь",
        "storm" => "гроза",
        "snow" => "снег",
        "fog" => "туман",
        "clouds" => "облачно",
        _ => "ясно",
    };
    let weather_block = format!("🌤 {}: {}{}°C, {}, ветер {} км/ч", w.city, sign, w.temp_c, cond_ru, w.wind_kmh);

    // 2. Sky-Watch 12h summary
    let cutoff = chrono::Utc::now().timestamp() - 12 * 3600;
    let (crit_cnt, warn_cnt, clear_cnt, last_sky) = {
        let h = state.sky_history.read().await;
        let mut c = 0usize;
        let mut wr = 0usize;
        let mut cl = 0usize;
        for it in h.iter().filter(|x| x.ts >= cutoff) {
            match it.severity.as_str() {
                "critical" => c += 1,
                "warning" => wr += 1,
                "clear" => cl += 1,
                _ => {}
            }
        }
        let last = h.back().cloned();
        (c, wr, cl, last)
    };
    let sky_block = if crit_cnt == 0 && warn_cnt == 0 {
        "🛡️ Небо (12ч): спокойно, угроз не фиксировалось 🟢".to_string()
    } else {
        let tail = last_sky
            .map(|l| format!("\n   Последнее: {}", trim_word_boundary(&l.summary, 100)))
            .unwrap_or_default();
        format!(
            "🛡️ Небо (12ч): 🔴 город: {} | 🟡 область: {} | 🟢 отбоев: {}{}",
            crit_cnt, warn_cnt, clear_cnt, tail
        )
    };

    // 3. Multi-source curated news (Top UA + Zaporizhzhia + World/Tech -> filtered & summarized by E4B/Gemini)
    let (ua_news, zp_news, tech_news) = tokio::join!(
        fetch_rss_feed_items(client, "https://news.google.com/rss?hl=ru&gl=UA&ceid=UA:ru", "Украина", 9),
        fetch_rss_feed_items(client, "https://news.google.com/rss/search?q=%D0%97%D0%B0%D0%BF%D0%BE%D1%80%D0%BE%D0%B6%D1%8C%D0%B5+when:1d&hl=ru&gl=UA&ceid=UA:ru", "Запорожье", 6),
        fetch_rss_feed_items(client, "https://news.google.com/rss/headlines/section/topic/TECHNOLOGY?hl=ru&gl=UA&ceid=UA:ru", "Технологии", 5),
    );
    let mut candidates = Vec::new();
    candidates.extend(ua_news);
    candidates.extend(zp_news);
    candidates.extend(tech_news);

    let news_block = if let Some(curated) = curate_digest_news(state, client, &cfg, &candidates).await {
        format!("📰 Главное за сутки:\n{}", curated)
    } else if candidates.is_empty() {
        "📰 Новости: не удалось загрузить ленту RSS".to_string()
    } else {
        let fallback: Vec<String> = candidates
            .iter()
            .take(6)
            .enumerate()
            .map(|(i, h)| format!("{}. {}", i + 1, h))
            .collect();
        format!("📰 Главное за сутки:\n{}", fallback.join("\n"))
    };

    // 4. Reminders
    let rems = state.vault.read().await.upcoming_reminders(5);
    let rem_block = if rems.is_empty() {
        "⏰ Напоминаний на ближайшее время нет.".to_string()
    } else {
        let items: Vec<String> = rems
            .iter()
            .map(|r| format!("• [{}] {}", r.remind_at_str.as_deref().unwrap_or(""), r.summary))
            .collect();
        format!("⏰ Напоминания:\n{}", items.join("\n"))
    };

    format!(
        "{}\n\n{}\n{}\n\n{}\n\n{}",
        header, weather_block, sky_block, news_block, rem_block
    )
}

/// Spawns background loop for:
/// 1) Firing due Vault reminders in Telegram + Desktop Pet bubble
/// 2) Sending automatic Quiet Digest at 08:30 and 22:00 local time
pub fn spawn_tg_features_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .user_agent("CyberGirl-Hub/1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let mut last_digest_slot = String::new();

        loop {
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            let cfg = state.config.read().await.clone();
            let token = cfg.telegram_bot_token.trim().to_string();
            let chats = cfg.parsed_telegram_chats();
            if token.is_empty() || chats.is_empty() {
                continue;
            }

            // 1. Check due Vault reminders
            let now_ts = chrono::Utc::now().timestamp();
            let due = state.vault.write().await.take_due_reminders(now_ts);
            for item in due {
                let text = format!("⏰ Напоминание от Софии (#{}):\n{}", item.id, item.summary);
                for &cid in &chats {
                    let _ = crate::telegram::send_telegram_text(&client, &token, cid, &text).await;
                }
                state.push_log("ai", format!("⏰ Напоминание: {}", item.summary)).await;
                info!("Fired Vault reminder #{}: {}", item.id, item.summary);
            }

            // 2. Check automatic Quiet Digest schedule (08:30 & 22:00 local time)
            if state.digest_enabled.load(Ordering::Relaxed) {
                let now_loc = Local::now();
                let (hh, mm) = (now_loc.hour(), now_loc.minute());
                let slot = if hh == 8 && mm == 30 {
                    Some((format!("{}_AM", now_loc.format("%Y-%m-%d")), true))
                } else if hh == 22 && mm == 0 {
                    Some((format!("{}_PM", now_loc.format("%Y-%m-%d")), false))
                } else {
                    None
                };
                if let Some((slot_key, is_morning)) = slot {
                    if last_digest_slot != slot_key {
                        last_digest_slot = slot_key;
                        let digest = build_quiet_digest(&client, &state, is_morning).await;
                        for &cid in &chats {
                            let _ = crate::telegram::send_telegram_text(&client, &token, cid, &digest).await;
                        }
                        state.push_log("system", "📰 Отправлен плановый тихий дайджест в Telegram").await;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod v53_226_tests {
    use super::*;

    #[test]
    fn google_news_duplicate_description_is_dropped() {
        let title = "Axios: Зеленский заявил, что Украина предложила США продлить перемирие - Українська правда";
        let desc = r#"<ol><li><a href="https://example.com">Axios: Зеленский заявил, что Украина предложила США продлить перемирие</a> Українська правда</li><li>Другой заголовок</li></ol>"#;
        let formatted = format_rss_item_clean("Украина", title, Some(desc));
        assert_eq!(formatted, format!("[Украина] {}", title));
    }

    #[test]
    fn word_boundary_trim_never_slices_mid_word() {
        let s = "Украина готова к рождественскому перемирию и будет зеркально отвечать на действия";
        let out = trim_word_boundary(s, 55);
        assert!(!out.contains("зеркаль"), "got: {}", out);
        assert!(out.ends_with('…'));
    }
}
