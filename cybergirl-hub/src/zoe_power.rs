use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::{info, warn};

const APPS_SCRIPT_CALLBACK_URL: &str = "https://script.google.com/macros/s/AKfycbwFgBo9W8JL_7FqghJ1hDiE-Fyxzs4GZJAq2xhTseOiv5ZnkusMKj0_g9R0DJKko19r/callback?nocache_id=1";
const ZOE_TG_CHANNEL_URL: &str = "https://t.me/s/Zaporizhzhyaoblenergo_news";
const ZOE_ALARM_TG_URL: &str = "https://t.me/s/zoe_alarm";
const ZOE_SITE_OUTAGE_URL: &str = "https://www.zoe.com.ua/outage/";
const QUEUE_CACHE_TTL_SECS: u64 = 24 * 3600;
const SCHEDULE_CACHE_TTL_SECS: u64 = 15 * 60;
const PLANNED_OUTAGES_CALLBACK_URL: &str = "https://script.google.com/macros/s/AKfycbwSaMDWmzsAfIT3cD8NI3p1edHEnq8STBdG3G5tl7L95R4Vhx8UjkCwRz3H_1ZqeS9R/callback?nocache_id=1";
const PLANNED_CACHE_TTL_SECS: u64 = 10 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZoeAddressRow {
    pub street: String,
    pub house: String,
    pub gpv: String,
    #[serde(default)]
    pub zova: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskQueueCache {
    updated_unix: u64,
    rows: Vec<ZoeAddressRow>,
}

pub struct MemoryQueueCache {
    loaded_at: Instant,
    rows: Vec<ZoeAddressRow>,
    /// Pre-normalized street stems for fast lookup
    indexed: Vec<(Vec<String>, Vec<String>, usize)>, // (main_stems, alias_stems, row_idx)
}

#[derive(Debug, Clone, Default)]
pub struct ZoeSchedule {
    pub fetched_at: Option<Instant>,
    pub today_date: String,    // YYYY-MM-DD
    pub tomorrow_date: String, // YYYY-MM-DD
    pub today: HashMap<String, Vec<(u16, u16)>>,
    pub tomorrow: HashMap<String, Vec<(u16, u16)>>,
    pub source: String,
}

static QUEUE_CACHE: OnceLock<RwLock<Option<Arc<MemoryQueueCache>>>> = OnceLock::new();
static SCHEDULE_CACHE: OnceLock<RwLock<Option<Arc<ZoeSchedule>>>> = OnceLock::new();

fn queue_cache_lock() -> &'static RwLock<Option<Arc<MemoryQueueCache>>> {
    QUEUE_CACHE.get_or_init(|| RwLock::new(None))
}

fn schedule_cache_lock() -> &'static RwLock<Option<Arc<ZoeSchedule>>> {
    SCHEDULE_CACHE.get_or_init(|| RwLock::new(None))
}

fn queue_cache_path() -> PathBuf {
    crate::config::data_dir().join("zoe_queues_cache.json")
}

fn build_http_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36")
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Normalizes Cyrillic Russian/Ukrainian text into a comparable stem form:
/// і/ї/ы -> и, є/э/ё -> е, strips soft/hard signs & apostrophes.
pub(crate) fn norm_cyr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.to_lowercase().chars() {
        match ch {
            'і' | 'ї' | 'ы' => out.push('и'),
            'є' | 'э' | 'ё' => out.push('е'),
            'ґ' => out.push('г'),
            'ь' | 'ъ' | '\'' | '’' | '`' => {}
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}

fn is_stop_word(w: &str) -> bool {
    matches!(
        w,
        "вул"
            | "ул"
            | "улица"
            | "вулиця"
            | "просп"
            | "пр"
            | "прт"
            | "проспект"
            | "бул"
            | "бульвар"
            | "пров"
            | "пер"
            | "переулок"
            | "провулок"
            | "шосе"
            | "шоссе"
            | "наб"
            | "набережна"
            | "набережная"
            | "пл"
            | "площа"
            | "площадь"
            | "м"
            | "г"
            | "с"
            | "смт"
            | "запорожье"
            | "запорожже"
            | "запорижжя"
            | "дом"
            | "буд"
            | "д"
            | "кв"
            | "под"
            | "п"
            | "пов"
            | "переход"
            | "на"
            | "оптику"
            | "оптика"
            | "ремонт"
            | "ремонти"
            | "подключение"
            | "подключения"
            | "без"
            | "интернета"
            | "интернету"
            | "нет"
            | "нема"
            | "onu"
            | "inactive"
    )
}

fn stem_word(w: &str) -> String {
    let chars: Vec<char> = w.chars().collect();
    if chars.len() <= 4 {
        return w.to_string();
    }
    let s = w;
    for suf in [
        "ського", "ского", "ський", "ский", "ська", "ская", "ськой", "ской", "ське", "ское",
        "ого", "его", "ова", "ева", "ная", "ной", "ний", "ний", "ним", "них", "ая", "яя",
        "ой", "ий", "их", "на", "не", "ну", "ни", "а", "я", "и", "у", "е", "о",
    ] {
        if let Some(base) = s.strip_suffix(suf) {
            if base.chars().count() >= 4 {
                return base.to_string();
            }
        }
    }
    s.to_string()
}

pub fn extract_street_stems(raw_street: &str) -> (Vec<String>, Vec<String>) {
    // Split main name vs parenthesized old name: "вул. Антарктична (Космічна)"
    let (main_part, alias_part) = if let Some(idx) = raw_street.find('(') {
        (&raw_street[..idx], &raw_street[idx..])
    } else {
        (raw_street, "")
    };

    let parse_part = |part: &str| -> Vec<String> {
        let mut stems = Vec::new();
        for tok in norm_cyr(part).split_whitespace() {
            if tok.chars().count() < 3 || tok.chars().all(|c| c.is_ascii_digit()) || is_stop_word(tok) {
                continue;
            }
            let st = stem_word(tok);
            if st.chars().count() >= 3 && !stems.contains(&st) {
                stems.push(st);
            }
        }
        stems
    };

    (parse_part(main_part), parse_part(alias_part))
}

fn build_memory_cache(rows: Vec<ZoeAddressRow>) -> Arc<MemoryQueueCache> {
    let mut indexed = Vec::with_capacity(rows.len());
    for (idx, r) in rows.iter().enumerate() {
        let (main_s, alias_s) = extract_street_stems(&r.street);
        if !main_s.is_empty() || !alias_s.is_empty() {
            indexed.push((main_s, alias_s, idx));
        }
    }
    Arc::new(MemoryQueueCache {
        loaded_at: Instant::now(),
        rows,
        indexed,
    })
}

async fn fetch_queue_rows_remote() -> Result<Vec<ZoeAddressRow>, String> {
    let client = build_http_client(25);
    let body = "request=%5B%22getData%22%2C%22%5B%5D%22%2Cnull%2C%5B0%5D%2Cnull%2Cnull%2C1%2C0%5D";
    let resp = client
        .post(APPS_SCRIPT_CALLBACK_URL)
        .header("Content-Type", "application/x-www-form-urlencoded;charset=UTF-8")
        .header("X-Same-Domain", "1")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("Apps Script HTTP error: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Apps Script HTTP {}", resp.status()));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| format!("Apps Script read error: {}", e))?;

    let clean = if let Some(rest) = text.strip_prefix(")]}'") {
        rest.trim()
    } else {
        text.trim()
    };

    let outer: serde_json::Value =
        serde_json::from_str(clean).map_err(|e| format!("Apps Script outer JSON error: {}", e))?;
    let inner_str = outer
        .pointer("/0/1/1")
        .and_then(|v| v.as_str())
        .ok_or("Apps Script RPC payload missing inner array")?;

    let raw_rows: Vec<Vec<serde_json::Value>> =
        serde_json::from_str(inner_str).map_err(|e| format!("Apps Script inner JSON error: {}", e))?;

    let mut rows = Vec::with_capacity(raw_rows.len());
    for r in raw_rows {
        let get_s = |i: usize| -> String {
            r.get(i)
                .map(|v| {
                    if let Some(s) = v.as_str() {
                        s.trim().to_string()
                    } else if let Some(n) = v.as_i64() {
                        n.to_string()
                    } else if let Some(n) = v.as_u64() {
                        n.to_string()
                    } else {
                        String::new()
                    }
                })
                .unwrap_or_default()
        };
        let street = get_s(0);
        let house = get_s(1);
        let gpv = get_s(2);
        let zova = get_s(3);
        if !street.is_empty() && !house.is_empty() {
            rows.push(ZoeAddressRow {
                street,
                house,
                gpv,
                zova,
            });
        }
    }
    info!("[ZOE] Loaded {} address-to-queue rows from Google Apps Script", rows.len());
    Ok(rows)
}

pub async fn get_queue_db() -> Result<Arc<MemoryQueueCache>, String> {
    {
        let guard = queue_cache_lock().read().await;
        if let Some(ref cache) = *guard {
            if cache.loaded_at.elapsed().as_secs() < QUEUE_CACHE_TTL_SECS {
                return Ok(cache.clone());
            }
        }
    }

    // Try loading fresh disk cache first
    let path = queue_cache_path();
    if let Ok(raw) = tokio::fs::read_to_string(&path).await {
        if let Ok(disk) = serde_json::from_str::<DiskQueueCache>(&raw) {
            let age = now_unix().saturating_sub(disk.updated_unix);
            if age < QUEUE_CACHE_TTL_SECS && !disk.rows.is_empty() {
                info!("[ZOE] Loaded {} address rows from local cache", disk.rows.len());
                let mem = build_memory_cache(disk.rows);
                *queue_cache_lock().write().await = Some(mem.clone());
                return Ok(mem);
            }
        }
    }

    let rows = fetch_queue_rows_remote().await?;
    let disk = DiskQueueCache {
        updated_unix: now_unix(),
        rows: rows.clone(),
    };
    if let Ok(json_s) = serde_json::to_string(&disk) {
        let _ = crate::state::atomic_write_json(&path, &json_s);
    }
    let mem = build_memory_cache(rows);
    *queue_cache_lock().write().await = Some(mem.clone());
    Ok(mem)
}

fn parse_house_num_and_letter(tok: &str) -> Option<(u32, Option<char>)> {
    let mut digits = String::new();
    let mut letter: Option<char> = None;
    for ch in tok.trim().to_lowercase().chars() {
        if ch.is_ascii_digit() && letter.is_none() {
            digits.push(ch);
        } else if ch.is_alphabetic() && !digits.is_empty() && letter.is_none() {
            letter = Some(match ch {
                'a' => 'а',
                'b' => 'б',
                'c' => 'с',
                'e' => 'е',
                'k' => 'к',
                'm' => 'м',
                'o' => 'о',
                'p' => 'р',
                't' => 'т',
                'x' => 'х',
                other => other,
            });
            break;
        } else {
            break;
        }
    }
    if digits.is_empty() || digits.len() > 4 {
        return None;
    }
    let n = digits.parse::<u32>().ok()?;
    if n == 0 {
        return None;
    }
    Some((n, letter))
}

fn house_cell_matches(cell: &str, target_num: u32, target_letter: Option<char>) -> u8 {
    // Returns score: 3 = exact (num + letter), 2 = num match, 1 = range match, 0 = no match
    let mut best = 0u8;
    for part in cell.split(|c| c == '|' || c == ',' || c == ';') {
        // Strip trailing notes like "п. №1-3", "(9 пов)", "/2"
        let mut p = part.trim().to_lowercase();
        if let Some(idx) = p.find('(') {
            p = p[..idx].trim().to_string();
        }
        if let Some(idx) = p.find(" п.") {
            p = p[..idx].trim().to_string();
        }
        if p.is_empty() {
            continue;
        }
        // Range like "12-28" or "1–5"
        let range_sep = if p.contains('–') {
            Some('–')
        } else if p.contains('—') {
            Some('—')
        } else if p.contains('-') {
            Some('-')
        } else {
            None
        };
        if let Some(sep) = range_sep {
            let mut sp = p.splitn(2, sep);
            if let (Some(a_s), Some(b_s)) = (sp.next(), sp.next()) {
                if let (Some((a, _)), Some((b, _))) = (
                    parse_house_num_and_letter(a_s),
                    parse_house_num_and_letter(b_s),
                ) {
                    if target_num >= a && target_num <= b {
                        // Prefer same parity if both endpoints have same parity
                        let same_parity = (a % 2 == b % 2) && (target_num % 2 == a % 2);
                        let sc = if same_parity || (a % 2 != b % 2) { 2 } else { 1 };
                        best = best.max(sc);
                        continue;
                    }
                }
            }
        }

        // Single house token (possibly with slash like "15/2")
        let head = p.split('/').next().unwrap_or(&p).trim();
        if let Some((n, let_opt)) = parse_house_num_and_letter(head) {
            if n == target_num {
                if target_letter == let_opt {
                    return 3;
                } else if target_letter.is_none() && let_opt.is_none() {
                    return 3;
                } else if target_letter.is_none() {
                    best = best.max(1);
                }
            }
        }
    }
    best
}

/// Extracts candidate (street_stem, house_num, house_letter) pairs from free-form UserSide text,
/// e.g. "Парамонова 11 кв 97 переход на оптику", "Космическая Дом: 118 / 74",
/// "0979182330 Второмайский - Батарейная 33/0".
fn extract_address_candidates(text: &str) -> Vec<(String, u32, Option<char>)> {
    let tokens: Vec<String> = norm_cyr(text)
        .split_whitespace()
        .map(|s| s.to_string())
        .collect();
    let mut out = Vec::new();
    for (i, tok) in tokens.iter().enumerate() {
        if tok.chars().count() < 4 || tok.chars().all(|c| c.is_ascii_digit()) || is_stop_word(tok) {
            continue;
        }
        let stem = stem_word(tok);
        if stem.chars().count() < 4 {
            continue;
        }
        // Look ahead up to 3 tokens for house number (skipping "дом"/"буд"/"д")
        for j in (i + 1)..tokens.len().min(i + 4) {
            let next = &tokens[j];
            if matches!(next.as_str(), "дом" | "буд" | "д" | "будинок") {
                continue;
            }
            if matches!(next.as_str(), "кв" | "под" | "п" | "пов") {
                break;
            }
            // Skip phone numbers (7+ digits)
            if next.chars().all(|c| c.is_ascii_digit()) && next.len() >= 7 {
                continue;
            }
            if let Some((num, let_opt)) = parse_house_num_and_letter(next) {
                out.push((stem.clone(), num, let_opt));
                break;
            }
            // Allow 1 extra word (e.g. two-word street name like "Муравский шлях 26")
            if j > i + 2 {
                break;
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct QueueLookupResult {
    pub street: String,
    pub house: String,
    pub queues: Vec<String>, // e.g. ["3.1"] or ["Не вимикається"]
}

pub fn lookup_queue_in_db(db: &MemoryQueueCache, text: &str) -> Option<QueueLookupResult> {
    let cands = extract_address_candidates(text);
    if cands.is_empty() {
        return None;
    }

    let mut best_score: u32 = 0;
    let mut best_street = String::new();
    let mut best_house = String::new();
    let mut matched_queues: Vec<String> = Vec::new();

    for (cand_stem, h_num, h_let) in &cands {
        for (main_stems, alias_stems, row_idx) in &db.indexed {
            let street_score: u32 = if main_stems.iter().any(|s| s == cand_stem) {
                20
            } else if main_stems
                .iter()
                .any(|s| s.starts_with(cand_stem.as_str()) || cand_stem.starts_with(s.as_str()))
            {
                14
            } else if alias_stems.iter().any(|s| s == cand_stem) {
                10
            } else if alias_stems
                .iter()
                .any(|s| s.starts_with(cand_stem.as_str()) || cand_stem.starts_with(s.as_str()))
            {
                6
            } else {
                0
            };

            if street_score == 0 {
                continue;
            }
            let row = &db.rows[*row_idx];
            let house_score = house_cell_matches(&row.house, *h_num, *h_let) as u32;
            if house_score == 0 {
                continue;
            }
            let total = street_score * 10 + house_score * 5;
            let q_label = if row.gpv.trim().is_empty() {
                "Не вимикається".to_string()
            } else {
                row.gpv.trim().to_string()
            };

            if total > best_score {
                best_score = total;
                best_street = row.street.clone();
                best_house = row.house.clone();
                matched_queues.clear();
                matched_queues.push(q_label);
            } else if total == best_score && row.street == best_street {
                if !matched_queues.contains(&q_label) {
                    matched_queues.push(q_label);
                }
            }
        }
    }

    if best_score == 0 || matched_queues.is_empty() {
        return None;
    }
    // Prefer real queue over "Не вимикається" if both appear on different entrances, or keep both
    Some(QueueLookupResult {
        street: best_street,
        house: best_house,
        queues: matched_queues,
    })
}

fn uk_month_num(word: &str) -> Option<u32> {
    let low = word.to_lowercase();
    if low.starts_with("січ") || low.starts_with("янв") {
        Some(1)
    } else if low.starts_with("лют") || low.starts_with("фев") {
        Some(2)
    } else if low.starts_with("берез") || low.starts_with("март") {
        Some(3)
    } else if low.starts_with("квіт") || low.starts_with("апр") {
        Some(4)
    } else if low.starts_with("трав") || low.starts_with("мая") || low == "май" {
        Some(5)
    } else if low.starts_with("черв") || low.starts_with("июн") {
        Some(6)
    } else if low.starts_with("лип") || low.starts_with("июл") {
        Some(7)
    } else if low.starts_with("серп") || low.starts_with("авг") {
        Some(8)
    } else if low.starts_with("верес") || low.starts_with("сент") {
        Some(9)
    } else if low.starts_with("жовт") || low.starts_with("окт") {
        Some(10)
    } else if low.starts_with("листоп") || low.starts_with("нояб") {
        Some(11)
    } else if low.starts_with("груд") || low.starts_with("дек") {
        Some(12)
    } else {
        None
    }
}

fn detect_post_date(text: &str, default_year: i32) -> Option<String> {
    // Look in the first ~300 chars for "<day> <month_name>" (e.g. "14 грудня", "15 грудня")
    let head: String = text.chars().take(350).collect();
    let words: Vec<&str> = head
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    for pair in words.windows(2) {
        if let Ok(day) = pair[0].parse::<u32>() {
            if (1..=31).contains(&day) {
                if let Some(mon) = uk_month_num(pair[1]) {
                    return Some(format!("{:04}-{:02}-{:02}", default_year, mon, day));
                }
            }
        }
    }
    None
}

fn parse_hhmm(s: &str) -> Option<u16> {
    let mut parts = s.trim().split(':');
    let h: u16 = parts.next()?.trim().parse().ok()?;
    let m: u16 = parts.next()?.trim().parse().ok()?;
    if h > 24 || m > 59 || (h == 24 && m > 0) {
        return None;
    }
    Some(h * 60 + m)
}

fn parse_intervals_from_line(rest: &str) -> Vec<(u16, u16)> {
    let mut out = Vec::new();
    for seg in rest.split(|c| c == ',' || c == ';') {
        let s = seg.trim();
        let sep = if s.contains('–') {
            '–'
        } else if s.contains('—') {
            '—'
        } else if s.contains('-') {
            '-'
        } else {
            continue;
        };
        let mut sp = s.splitn(2, sep);
        if let (Some(a_s), Some(b_s)) = (sp.next(), sp.next()) {
            // Take first HH:MM token from each side
            let a_tok = a_s.split_whitespace().last().unwrap_or("");
            let b_tok = b_s.split_whitespace().next().unwrap_or("");
            if let (Some(a), Some(b)) = (parse_hhmm(a_tok), parse_hhmm(b_tok)) {
                if b > a {
                    out.push((a, b));
                }
            }
        }
    }
    out
}

fn parse_gpv_block(text: &str) -> HashMap<String, Vec<(u16, u16)>> {
    let mut map: HashMap<String, Vec<(u16, u16)>> = HashMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        // Match lines starting with e.g. "1.1:" or "3.2 :"
        let Some(colon_idx) = line.find(':') else {
            continue;
        };
        if colon_idx > 6 {
            continue;
        }
        let q = line[..colon_idx].trim();
        let mut q_parts = q.split('.');
        let valid_q = match (q_parts.next(), q_parts.next(), q_parts.next()) {
            (Some(a), Some(b), None) => {
                a.len() == 1
                    && b.len() == 1
                    && matches!(a.as_bytes()[0], b'1'..=b'6')
                    && matches!(b.as_bytes()[0], b'1'..=b'2')
            }
            _ => false,
        };
        if !valid_q {
            continue;
        }
        let rest = &line[colon_idx + 1..];
        let intervals = parse_intervals_from_line(rest);
        // Even if intervals empty (e.g. "не вимикається"), store empty vec
        map.insert(q.to_string(), intervals);
    }
    map
}

fn html_to_plain_lines(html: &str) -> String {
    let with_nl = html
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
        .replace("</p>", "\n")
        .replace("</div>", "\n")
        .replace("</h1>", "\n")
        .replace("</h2>", "\n")
        .replace("</h3>", "\n")
        .replace("</h4>", "\n")
        .replace("</h5>", "\n")
        .replace("</h6>", "\n")
        .replace("</li>", "\n")
        .replace("</tr>", "\n");
    let mut out = String::with_capacity(with_nl.len());
    let mut in_tag = false;
    for ch in with_nl.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&ndash;", "–")
        .replace("&mdash;", "—")
        .replace("&#8211;", "–")
        .replace("&#8212;", "—")
        .replace("&#33;", "!")
        .replace("&#047;", "/")
}

/// Parses a single queue line like "1.1: 00:00 – 04:30, 08:30 – 13:30" into (queue, intervals).
fn parse_gpv_queue_line(raw_line: &str) -> Option<(String, Vec<(u16, u16)>)> {
    let line = raw_line.trim();
    let colon_idx = line.find(':')?;
    if colon_idx > 6 {
        return None;
    }
    let q = line[..colon_idx].trim();
    let mut q_parts = q.split('.');
    let valid_q = match (q_parts.next(), q_parts.next(), q_parts.next()) {
        (Some(a), Some(b), None) => {
            a.len() == 1
                && b.len() == 1
                && matches!(a.as_bytes()[0], b'1'..=b'6')
                && matches!(b.as_bytes()[0], b'1'..=b'2')
        }
        _ => false,
    };
    if !valid_q {
        return None;
    }
    let rest = &line[colon_idx + 1..];
    Some((q.to_string(), parse_intervals_from_line(rest)))
}

/// Splits zoe.com.ua/outage/ plain text into top-to-bottom dated GPV blocks so older days
/// further down the page NEVER overwrite today's schedule.
fn parse_zoe_site_blocks(
    plain: &str,
    default_year: i32,
) -> Vec<(Option<String>, HashMap<String, Vec<(u16, u16)>>)> {
    let mut blocks: Vec<(Option<String>, HashMap<String, Vec<(u16, u16)>>)> = Vec::new();
    let mut cur_date: Option<String> = None;
    let mut cur_map: HashMap<String, Vec<(u16, u16)>> = HashMap::new();

    for raw_line in plain.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((q, ivs)) = parse_gpv_queue_line(line) {
            if cur_map.contains_key(&q) {
                if cur_map.len() >= 4 {
                    blocks.push((cur_date.clone(), std::mem::take(&mut cur_map)));
                } else {
                    cur_map.clear();
                }
            }
            cur_map.insert(q, ivs);
            continue;
        }
        if let Some(d) = detect_post_date(line, default_year) {
            if cur_map.len() >= 4 {
                blocks.push((cur_date.take(), std::mem::take(&mut cur_map)));
            } else {
                cur_map.clear();
            }
            cur_date = Some(d);
        }
    }
    if cur_map.len() >= 4 {
        blocks.push((cur_date, cur_map));
    }
    blocks
}

fn extract_tg_messages(html: &str) -> Vec<String> {
    let mut msgs = Vec::new();
    let marker = "tgme_widget_message_text";
    let mut pos = 0;
    while let Some(idx) = html[pos..].find(marker) {
        let abs = pos + idx;
        if let Some(gt) = html[abs..].find('>') {
            let start = abs + gt + 1;
            if let Some(end_rel) = html[start..].find("</div>") {
                let raw = &html[start..start + end_rel];
                msgs.push(html_to_plain_lines(raw));
                pos = start + end_rel + 6;
                continue;
            }
        }
        pos = abs + marker.len();
    }
    msgs
}

async fn fetch_schedule_remote() -> Result<ZoeSchedule, String> {
    let now = Local::now();
    let year = now.year();
    let today_date = now.format("%Y-%m-%d").to_string();
    let tomorrow_date = (now + chrono::Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();

    let client = build_http_client(15);

    let mut sched = ZoeSchedule {
        fetched_at: Some(Instant::now()),
        today_date: today_date.clone(),
        tomorrow_date: tomorrow_date.clone(),
        today: HashMap::new(),
        tomorrow: HashMap::new(),
        source: String::new(),
    };
    let mut site_top_fallback: Option<HashMap<String, Vec<(u16, u16)>>> = None;
    let mut tg_latest_fallback: Option<HashMap<String, Vec<(u16, u16)>>> = None;

    // 1. Primary: Official ZOE website outage page (top-to-bottom dated sections; newest first)
    if let Ok(resp) = client.get(ZOE_SITE_OUTAGE_URL).send().await {
        if resp.status().is_success() {
            if let Ok(html) = resp.text().await {
                let plain = html_to_plain_lines(&html);
                let blocks = parse_zoe_site_blocks(&plain, year);
                for (b_date, b_map) in blocks {
                    if site_top_fallback.is_none() {
                        site_top_fallback = Some(b_map.clone());
                    }
                    if let Some(ref d) = b_date {
                        if *d == today_date && sched.today.is_empty() {
                            sched.today = b_map;
                            sched.source = "zoe.com.ua".to_string();
                        } else if *d == tomorrow_date && sched.tomorrow.is_empty() {
                            sched.tomorrow = b_map;
                        }
                    }
                }
            }
        }
    }

    // 2. Secondary / supplement: Official ZOE Telegram channel @Zaporizhzhyaoblenergo_news
    // Only overrides if today or tomorrow was missing on zoe.com.ua (exact date match only!)
    if sched.today.is_empty() || sched.tomorrow.is_empty() {
        if let Ok(resp) = client.get(ZOE_TG_CHANNEL_URL).send().await {
            if resp.status().is_success() {
                if let Ok(html) = resp.text().await {
                    let msgs = extract_tg_messages(&html);
                    // Iterate newest -> oldest so updated schedules override earlier posts
                    for m in msgs.iter().rev() {
                        let parsed = parse_gpv_block(m);
                        if parsed.len() < 4 {
                            continue;
                        }
                        if tg_latest_fallback.is_none() {
                            tg_latest_fallback = Some(parsed.clone());
                        }
                        if let Some(d) = detect_post_date(m, year) {
                            if d == today_date && sched.today.is_empty() {
                                sched.today = parsed;
                                if sched.source.is_empty() {
                                    sched.source = "Zaporizhzhyaoblenergo_news".to_string();
                                }
                            } else if d == tomorrow_date && sched.tomorrow.is_empty() {
                                sched.tomorrow = parsed;
                            }
                        }
                        if !sched.today.is_empty() && !sched.tomorrow.is_empty() {
                            break;
                        }
                    }
                }
            }
        }
    }

    // 3. Last-resort fallback only if neither zoe.com.ua nor TG had an exact date match for today
    if sched.today.is_empty() {
        if let Some(fb) = site_top_fallback {
            warn!("[ZOE] Exact date {} not found; using top block from zoe.com.ua", today_date);
            sched.today = fb;
            sched.source = "zoe.com.ua (fallback)".to_string();
        } else if let Some(fb) = tg_latest_fallback {
            warn!("[ZOE] Exact date {} not found; using latest TG block", today_date);
            sched.today = fb;
            sched.source = "Zaporizhzhyaoblenergo_news (fallback)".to_string();
        }
    }

    if sched.today.is_empty() && sched.tomorrow.is_empty() {
        return Err("Не удалось распарсить график ГПВ с zoe.com.ua и Telegram".to_string());
    }

    info!(
        "[ZOE] Loaded live GPV schedule from {} (today={} queues, tomorrow={} queues)",
        sched.source,
        sched.today.len(),
        sched.tomorrow.len()
    );
    Ok(sched)
}

pub async fn get_live_schedule() -> Result<Arc<ZoeSchedule>, String> {
    {
        let guard = schedule_cache_lock().read().await;
        if let Some(ref sc) = *guard {
            if let Some(t) = sc.fetched_at {
                if t.elapsed().as_secs() < SCHEDULE_CACHE_TTL_SECS {
                    return Ok(sc.clone());
                }
            }
        }
    }
    let fresh = Arc::new(fetch_schedule_remote().await?);
    *schedule_cache_lock().write().await = Some(fresh.clone());
    Ok(fresh)
}

fn fmt_min(m: u16) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

fn fmt_intervals(ivs: &[(u16, u16)]) -> String {
    if ivs.is_empty() {
        return "без отключений".to_string();
    }
    ivs.iter()
        .map(|(a, b)| format!("{}-{}", fmt_min(*a), fmt_min(*b)))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn format_queue_status(queue: &str, sched: Option<&ZoeSchedule>, task_date_do: Option<&str>) -> String {
    let q = queue.trim();
    if q.eq_ignore_ascii_case("Не вимикається") || q.is_empty() {
        return "⚡ Свет: не отключается".to_string();
    }

    let Some(sc) = sched else {
        return format!("⚡ Оч. {}", q);
    };

    let now = Local::now();
    let now_min = (now.hour() * 60 + now.minute()) as u16;

    let mut parts = Vec::new();
    if let Some(ivs) = sc.today.get(q) {
        if let Some((_, end)) = ivs.iter().find(|(a, b)| now_min >= *a && now_min < *b) {
            parts.push(format!(
                "🔴 Оч. {}: НЕТ света до {} ({})",
                q,
                fmt_min(*end),
                fmt_intervals(ivs)
            ));
        } else if let Some((next_start, _)) = ivs.iter().find(|(a, _)| *a > now_min) {
            parts.push(format!(
                "🟢 Оч. {}: ЕСТЬ свет до {} ({})",
                q,
                fmt_min(*next_start),
                fmt_intervals(ivs)
            ));
        } else {
            parts.push(format!("🟢 Оч. {}: ЕСТЬ свет ({})", q, fmt_intervals(ivs)));
        }
    } else {
        parts.push(format!("⚡ Оч. {}", q));
    }

    // If task is scheduled for tomorrow and tomorrow's schedule is already published, show it too!
    if let Some(d_do) = task_date_do {
        if d_do.starts_with(&sc.tomorrow_date) {
            if let Some(tom_ivs) = sc.tomorrow.get(q) {
                parts.push(format!("завтра: {}", fmt_intervals(tom_ivs)));
            }
        }
    }

    parts.join(" | ")
}

/// Looks up queue & live power schedule for a list of UserSide tasks in one shot.
pub async fn resolve_power_for_texts(items: &[(String, String)]) -> Vec<String> {
    if items.is_empty() {
        return Vec::new();
    }
    let db = match get_queue_db().await {
        Ok(d) => d,
        Err(e) => {
            warn!("[ZOE] Queue DB unavailable: {}", e);
            return vec![String::new(); items.len()];
        }
    };
    let sched = match get_live_schedule().await {
        Ok(s) => Some(s),
        Err(e) => {
            warn!("[ZOE] Live schedule unavailable: {}", e);
            None
        }
    };

    let planned = match get_planned_outages().await {
        Ok(p) => Some(p),
        Err(e) => {
            warn!("[ZOE] Planned/emergency outages unavailable: {}", e);
            None
        }
    };

    items
        .iter()
        .map(|(text, date_do)| {
            let mut lines = Vec::new();
            if let Some(hit) = lookup_queue_in_db(&db, text) {
                let primary_q = hit
                    .queues
                    .iter()
                    .find(|q| *q != "Не вимикається")
                    .or_else(|| hit.queues.first())
                    .map(|s| s.as_str())
                    .unwrap_or("");
                lines.push(format_queue_status(primary_q, sched.as_deref(), Some(date_do.as_str())));
            }
            if let Some(ref p_db) = planned {
                let hits = find_planned_outages_for_text(p_db, text);
                for h in hits.into_iter().take(2) {
                    lines.push(format_planned_badge(&h));
                }
            }
            lines.join("\n")
        })
        .collect()
}

/// Standalone lookup for `/svet [адрес или очередь]` command in Telegram.
pub async fn build_svet_report(query: Option<&str>) -> String {
    let sched = match get_live_schedule().await {
        Ok(s) => Some(s),
        Err(e) => {
            warn!("[ZOE] Schedule error: {}", e);
            None
        }
    };

    if let Some(q_raw) = query.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        // Direct queue number like "3.1" or "6.2"
        let clean_q = q_raw.replace(',', ".");
        let is_queue_code = clean_q.len() == 3
            && clean_q.as_bytes()[1] == b'.'
            && matches!(clean_q.as_bytes()[0], b'1'..=b'6')
            && matches!(clean_q.as_bytes()[2], b'1'..=b'2');
        if is_queue_code {
            let mut lines = vec![format_queue_status(&clean_q, sched.as_deref(), None)];
            if let Some(ref sc) = sched {
                if let Some(tom) = sc.tomorrow.get(&clean_q) {
                    lines.push(format!("📅 Завтра ({}): {}", sc.tomorrow_date, fmt_intervals(tom)));
                }
            }
            return lines.join("\n");
        }

        // Address lookup via Google Apps Script DB
        match get_queue_db().await {
            Ok(db) => {
                if let Some(hit) = lookup_queue_in_db(&db, q_raw) {
                    let mut lines = vec![format!("📍 {}, буд. {}", hit.street, hit.house)];
                    let mut seen = HashSet::new();
                    for q in &hit.queues {
                        if seen.insert(q.clone()) {
                            lines.push(format_queue_status(q, sched.as_deref(), None));
                            if let Some(ref sc) = sched {
                                if let Some(tom) = sc.tomorrow.get(q) {
                                    lines.push(format!("📅 Завтра ({}): {}", sc.tomorrow_date, fmt_intervals(tom)));
                                }
                            }
                        }
                    }
                    if let Ok(p_db) = get_planned_outages().await {
                        let hits = find_planned_outages_for_text(&p_db, q_raw);
                        for h in hits.into_iter().take(3) {
                            lines.push(format_planned_badge(&h));
                        }
                    }
                    return lines.join("\n");
                } else {
                    return format!("❌ Адрес «{}» не найден в базе очередей ЗОЭ. Попробуй формат: `/svet Космическая 114` или `/svet 3.1`.", q_raw);
                }
            }
            Err(e) => return format!("❌ Ошибка загрузки базы очередей: {}", e),
        }
    }

    // No query -> full schedule overview
    let Some(sc) = sched else {
        return "❌ Не удалось получить актуальный график отключений Запорожья.".to_string();
    };
    let mut lines = vec![format!("⚡ График ГПВ Запорожье ({}):", sc.today_date)];
    for q in [
        "1.1", "1.2", "2.1", "2.2", "3.1", "3.2", "4.1", "4.2", "5.1", "5.2", "6.1", "6.2",
    ] {
        lines.push(format_queue_status(q, Some(&sc), None));
    }
    if !sc.tomorrow.is_empty() {
        lines.push(format!("\n📅 График ГПВ на завтра ({}):", sc.tomorrow_date));
        for q in [
            "1.1", "1.2", "2.1", "2.2", "3.1", "3.2", "4.1", "4.2", "5.1", "5.2", "6.1", "6.2",
        ] {
            if let Some(ivs) = sc.tomorrow.get(q) {
                lines.push(format!("• Оч. {}: {}", q, fmt_intervals(ivs)));
            }
        }
    }
    lines.join("\n")
}


#[derive(Debug, Clone)]
pub struct PlannedOutageEntry {
    pub street: String,
    pub buildings: String,
    pub work_type: String,
    pub date_start: String,
    pub time_start: String,
    pub date_end: String,
    pub time_end: String,
    pub is_emergency: bool,
    pub start_dt: Option<NaiveDateTime>,
    pub end_dt: Option<NaiveDateTime>,
    pub main_stems: Vec<String>,
    pub alias_stems: Vec<String>,
}

pub struct PlannedOutageCache {
    pub loaded_at: Instant,
    pub items: Vec<PlannedOutageEntry>,
}

static PLANNED_CACHE: OnceLock<RwLock<Option<Arc<PlannedOutageCache>>>> = OnceLock::new();

fn planned_cache_lock() -> &'static RwLock<Option<Arc<PlannedOutageCache>>> {
    PLANNED_CACHE.get_or_init(|| RwLock::new(None))
}

pub fn normalize_zoe_date(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    // Handle ISO date like "2026-12-15" or "2026-12-15T00:00:00.000Z" (ignore Excel epoch 1899-12-30)
    if s.len() >= 10 && s.as_bytes().get(4) == Some(&b'-') && s.as_bytes().get(7) == Some(&b'-') {
        if let (Ok(y), Ok(m), Ok(d)) = (
            s[0..4].parse::<i32>(),
            s[5..7].parse::<u32>(),
            s[8..10].parse::<u32>(),
        ) {
            if (2020..=2100).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d) {
                return format!("{:02}.{:02}.{:04}", d, m, y);
            }
        }
    }
    // Scan whitespace tokens so prefixes like "від 17.12.26" or suffixes like "17.12.26 08:00" work
    for tok in s.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '.' | 'р' | 'г'));
        let dp: Vec<&str> = clean.split(|c| c == '.' || c == '/' || c == '-').collect();
        if dp.len() == 3 {
            if let (Ok(d), Ok(m), Ok(mut y)) = (
                dp[0].trim().parse::<u32>(),
                dp[1].trim().parse::<u32>(),
                dp[2].trim().parse::<i32>(),
            ) {
                if (1..=31).contains(&d) && (1..=12).contains(&m) {
                    if y < 100 {
                        y += 2000;
                    }
                    if (2020..=2100).contains(&y) {
                        return format!("{:02}.{:02}.{:04}", d, m, y);
                    }
                }
            }
        }
    }
    String::new()
}

pub fn normalize_zoe_time(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    // Handle ISO datetime strings from Google Sheets / Excel (e.g., "1899-12-30T08:00:00.000Z" or "2026-12-17T08:00:00")
    if let Some(t_idx) = s.find('T') {
        let after_t = &s[t_idx + 1..];
        let tp: Vec<&str> = after_t.split(':').collect();
        if tp.len() >= 2 {
            let h_s: String = tp[0].chars().take_while(|c| c.is_ascii_digit()).collect();
            let m_s: String = tp[1].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let (Ok(h), Ok(m)) = (h_s.parse::<u32>(), m_s.parse::<u32>()) {
                if h <= 24 && m <= 59 {
                    return format!("{:02}:{:02}", h, m);
                }
            }
        }
    }
    // Scan tokens to skip words like "до", "орієнтовно", "о", dates like "17.12.2026", and suffixes like "год."
    for tok in s.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '.' | '!' | '?'));
        // Skip full date tokens (DD.MM.YY or DD.MM.YYYY)
        if clean.matches('.').count() == 2 || clean.matches('/').count() == 2 {
            continue;
        }
        let norm = clean
            .replace('\u{2013}', ":")
            .replace('\u{2014}', ":")
            .replace('\u{2212}', ":")
            .replace('-', ":")
            .replace('.', ":")
            .replace(',', ":");
        let tp: Vec<&str> = norm.split(':').collect();
        if tp.len() >= 2 {
            let h_s: String = tp[0].trim().chars().take_while(|c| c.is_ascii_digit()).collect();
            let m_s: String = tp[1].trim().chars().take_while(|c| c.is_ascii_digit()).collect();
            if !h_s.is_empty() && !m_s.is_empty() && h_s.len() <= 2 && m_s.len() <= 2 {
                if let (Ok(h), Ok(m)) = (h_s.parse::<u32>(), m_s.parse::<u32>()) {
                    if h <= 24 && m <= 59 {
                        return format!("{:02}:{:02}", h, m);
                    }
                }
            }
        }
    }
    String::new()
}

pub fn extract_date_and_time_from_cell(raw: &str) -> (String, String) {
    let d = normalize_zoe_date(raw);
    let t = normalize_zoe_time(raw);
    (d, t)
}

pub fn infer_end_date(date_start: &str, time_start: &str, time_end: &str) -> String {
    if date_start.is_empty() || time_end.is_empty() {
        return String::new();
    }
    let norm_d = normalize_zoe_date(date_start);
    let dp: Vec<&str> = norm_d.split('.').collect();
    if dp.len() != 3 {
        return norm_d;
    }
    let (Ok(d), Ok(m), Ok(y)) = (
        dp[0].parse::<u32>(),
        dp[1].parse::<u32>(),
        dp[2].parse::<i32>(),
    ) else {
        return norm_d;
    };
    let Some(nd) = NaiveDate::from_ymd_opt(y, m, d) else {
        return norm_d;
    };
    let parse_mins = |ts: &str| -> Option<u32> {
        let nt = normalize_zoe_time(ts);
        let tp: Vec<&str> = nt.split(':').collect();
        if tp.len() < 2 {
            return None;
        }
        let h: u32 = tp[0].parse().ok()?;
        let mi: u32 = tp[1].parse().ok()?;
        Some(h * 60 + mi)
    };
    if let (Some(sm), Some(em)) = (parse_mins(time_start), parse_mins(time_end)) {
        if em < sm {
            let next_d = nd + chrono::Duration::days(1);
            return next_d.format("%d.%m.%Y").to_string();
        }
    }
    norm_d
}

pub fn parse_ddmmyyyy_hhmm(date_s: &str, time_s: &str) -> Option<NaiveDateTime> {
    let norm_d = normalize_zoe_date(date_s);
    let dp: Vec<&str> = norm_d.split('.').collect();
    if dp.len() != 3 {
        return None;
    }
    let d: u32 = dp[0].parse().ok()?;
    let m: u32 = dp[1].parse().ok()?;
    let mut y: i32 = dp[2].parse().ok()?;
    if y < 100 {
        y += 2000;
    }
    let nd = NaiveDate::from_ymd_opt(y, m, d)?;
    let norm_t = normalize_zoe_time(time_s);
    let tp: Vec<&str> = norm_t.split(':').collect();
    let raw_hh: u32 = tp.first().and_then(|s| s.parse().ok()).unwrap_or(0);
    let raw_mm: u32 = tp.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let (hh, mm) = if raw_hh >= 24 {
        (23, 59)
    } else {
        (raw_hh.min(23), raw_mm.min(59))
    };
    let nt = NaiveTime::from_hms_opt(hh, mm, 0)?;
    Some(NaiveDateTime::new(nd, nt))
}


/// Scrapes public https://t.me/s/zoe_alarm for the latest active ZMEM (Zaporizhzhia)
/// emergency start time / restoration extension time when Google Apps Script leaves
/// emergency date/time columns blank due to merged Excel cells or DD.MM.YY / 0-12 format.
async fn fetch_zoe_alarm_zmem_hint(client: &reqwest::Client) -> Option<(String, String, String, String)> {
    let resp = client.get(ZOE_ALARM_TG_URL).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let html = resp.text().await.ok()?;

    let mut blocks: Vec<String> = Vec::new();
    let mut pos = 0;
    while let Some(rel) = html[pos..].find("tgme_widget_message_bubble") {
        let st = pos + rel;
        let end = html[st + 26..]
            .find("tgme_widget_message_bubble")
            .map(|e| st + 26 + e)
            .unwrap_or(html.len());
        let chunk = &html[st..end];
        let mut plain = String::with_capacity(chunk.len() / 2);
        let mut in_tag = false;
        for c in chunk.chars() {
            match c {
                '<' => in_tag = true,
                '>' => {
                    in_tag = false;
                    plain.push(' ');
                }
                _ if !in_tag => plain.push(c),
                _ => {}
            }
        }
        let cleaned = plain.split_whitespace().collect::<Vec<_>>().join(" ");
        if !cleaned.is_empty() {
            blocks.push(cleaned);
        }
        pos = end;
    }

    let mut restored_files: HashSet<String> = HashSet::new();
    let mut ext_by_file: HashMap<String, (String, String)> = HashMap::new();

    let extract_xlsx = |txt: &str| -> Option<String> {
        for tok in txt.split_whitespace() {
            let t = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '.' && c != '-');
            if t.ends_with(".xlsx") && t.contains("ЗМЕМ") {
                return Some(t.to_string());
            }
        }
        None
    };

    let extract_date_from_xlsx = |fname: &str| -> String {
        let stem = fname.trim_end_matches(".xlsx").trim_end_matches('_');
        let parts: Vec<&str> = stem.split('_').collect();
        if parts.len() >= 3 {
            let d = parts[parts.len() - 3];
            let m = parts[parts.len() - 2];
            let y = parts[parts.len() - 1];
            if d.len() <= 2 && m.len() <= 2 && (y.len() == 2 || y.len() == 4)
                && d.chars().all(|c| c.is_ascii_digit())
                && m.chars().all(|c| c.is_ascii_digit())
                && y.chars().all(|c| c.is_ascii_digit())
            {
                return normalize_zoe_date(&format!("{}.{}.{}", d, m, y));
            }
        }
        String::new()
    };

    let extract_time_after = |txt: &str, marker: &str| -> Option<String> {
        let low = txt.to_lowercase();
        let idx = low.find(marker)?;
        let rest = &txt[idx + marker.len()..];
        for tok in rest.split_whitespace().take(6) {
            let norm = normalize_zoe_time(tok);
            if norm.contains(':') && norm.len() == 5 {
                return Some(norm);
            }
        }
        None
    };

    let extract_date_after = |txt: &str, marker: &str| -> Option<String> {
        let low = txt.to_lowercase();
        let idx = low.find(marker)?;
        let rest = &txt[idx + marker.len()..];
        for tok in rest.split_whitespace().take(6) {
            let clean = tok.trim_matches(|c: char| c == ',' || c == ';' || c == ')');
            let dots = clean.matches('.').count();
            if dots == 2 && clean.len() >= 8 && clean.len() <= 10 {
                let norm = normalize_zoe_date(clean);
                if norm.len() == 10 {
                    return Some(norm);
                }
            }
        }
        None
    };

    for b in &blocks {
        let low = b.to_lowercase();
        if let Some(fname) = extract_xlsx(b) {
            if low.contains("електропостачання відновлено") {
                restored_files.insert(fname);
            } else {
                for mk in ["продовжено до", "орієнтовно до", "відновлення до", "відновлення о"] {
                    if low.contains(mk) {
                        if let Some(t_end) = extract_time_after(b, mk) {
                            let d_end = extract_date_after(b, mk)
                                .unwrap_or_else(|| extract_date_from_xlsx(&fname));
                            ext_by_file.insert(fname.clone(), (d_end, t_end));
                            break;
                        }
                    }
                }
            }
        }
    }

    for b in blocks.iter().rev() {
        let low = b.to_lowercase();
        if !low.contains("запоріжж") || low.contains("електропостачання відновлено") {
            continue;
        }
        let Some(fname) = extract_xlsx(b) else { continue; };
        if restored_files.contains(&fname) {
            continue;
        }
        if low.contains("планов") || low.contains("термінових ремонтних") {
            continue;
        }
        if low.contains("пошкодження електрообладнання") || low.contains("аварійн") {
            let d_start = extract_date_from_xlsx(&fname);
            let t_start = extract_time_after(b, " о ").unwrap_or_default();
            let (d_end, t_end) = ext_by_file.get(&fname).cloned().unwrap_or_default();
            if let Some(sdt) = parse_ddmmyyyy_hhmm(&d_start, &t_start) {
                if sdt > chrono::Local::now().naive_local() + chrono::Duration::minutes(30) {
                    continue;
                }
            }
            if !d_start.is_empty() || !t_start.is_empty() || !t_end.is_empty() {
                info!(
                    "[ZOE @zoe_alarm] Active ZMEM hint ({}): start='{} {}' end='{} {}'",
                    fname, d_start, t_start, d_end, t_end
                );
                return Some((d_start, t_start, d_end, t_end));
            }
        }
    }
    None
}

async fn fetch_planned_outages_remote() -> Result<Vec<PlannedOutageEntry>, String> {
    let client = build_http_client(25);
    // request=["getOutageData","[\"Свод_план\"]",null,[0],null,null,1,0]
    let inner_args = serde_json::to_string(&vec!["Свод_план"]).unwrap_or_else(|_| "[]".to_string());
    let req_json = serde_json::json!(["getOutageData", inner_args, null, [0], null, null, 1, 0]).to_string();
    let resp = client
        .post(PLANNED_OUTAGES_CALLBACK_URL)
        .header("X-Same-Domain", "1")
        .form(&[("request", req_json)])
        .send()
        .await
        .map_err(|e| format!("Planned Outages HTTP error: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Planned Outages HTTP {}", resp.status()));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| format!("Planned Outages read error: {}", e))?;

    let clean = if let Some(rest) = text.strip_prefix(")]}'") {
        rest.trim()
    } else {
        text.trim()
    };

    let outer: serde_json::Value =
        serde_json::from_str(clean).map_err(|e| format!("Planned Outages outer JSON error: {}", e))?;
    let inner_str = outer
        .pointer("/0/1/1")
        .and_then(|v| v.as_str())
        .ok_or("Planned Outages RPC payload missing inner array")?;

    let raw_items: Vec<serde_json::Value> =
        serde_json::from_str(inner_str).map_err(|e| format!("Planned Outages inner JSON error: {}", e))?;

    let mut items = Vec::with_capacity(raw_items.len());
    // Forward-fill vertically merged Excel/Sheets cells (common in ZOE emergency spreadsheets)
    let mut last_work_type = String::new();
    let mut last_date_start = String::new();
    let mut last_time_start = String::new();
    let mut last_date_end = String::new();
    let mut last_time_end = String::new();

    let mut logged_emerg = false;
    for obj in raw_items {
        let get_s = |k: &str| -> String {
            let val = obj.get(k).or_else(|| {
                let kl = k.trim().to_lowercase();
                obj.as_object().and_then(|m| {
                    m.iter()
                        .find(|(mk, _)| mk.trim().to_lowercase() == kl)
                        .map(|(_, v)| v)
                })
            });
            match val {
                Some(serde_json::Value::String(s)) => s.trim().to_string(),
                Some(serde_json::Value::Number(n)) => n.to_string(),
                _ => String::new(),
            }
        };
        let street = get_s("Вулиця");
        let buildings = get_s("Будинки");
        if street.is_empty() {
            continue;
        }
        let mut work_type = get_s("Вид робіт");
        if work_type.is_empty() {
            work_type = get_s("Причина");
        }
        let get_first = |keys: &[&str]| -> String {
            for k in keys {
                let v = get_s(k);
                if !v.is_empty() {
                    return v;
                }
            }
            String::new()
        };
        let raw_ds = get_first(&["Дата початку", "Початок дата", "Початок", "Дата"]);
        let raw_ts = get_first(&["Час початку", "Початок час", "Час"]);
        let raw_de = get_first(&[
            "Дата закінчення",
            "Дата відновлення",
            "Дата завершення",
            "Орієнтовна дата відновлення",
            "Орієнтовне відновлення дата",
            "Орієнтовне відновлення",
            "Відновлення",
            "Закінчення",
        ]);
        let raw_te = get_first(&[
            "Час закінчення",
            "Час відновлення",
            "Час завершення",
            "Орієнтовний час відновлення",
            "Орієнтовне відновлення час",
            "Орієнтовне відновлення",
            "Відновлення",
            "Закінчення",
        ]);
        let (mut date_start, ds_t) = extract_date_and_time_from_cell(&raw_ds);
        let mut time_start = normalize_zoe_time(&raw_ts);
        if time_start.is_empty() && !ds_t.is_empty() {
            time_start = ds_t;
        }
        let (mut date_end, de_t) = extract_date_and_time_from_cell(&raw_de);
        let mut time_end = normalize_zoe_time(&raw_te);
        if time_end.is_empty() && !de_t.is_empty() {
            time_end = de_t;
        }
        if time_end.is_empty() || date_end.is_empty() {
            if let Some(map) = obj.as_object() {
                for (mk, mv) in map {
                    let kl = mk.to_lowercase();
                    if kl.contains("віднов") || kl.contains("закінч") || kl.contains("заверш") || kl.contains("оконч") {
                        let vs = match mv {
                            serde_json::Value::String(s) => s.trim().to_string(),
                            serde_json::Value::Number(n) => n.to_string(),
                            _ => continue,
                        };
                        if vs.is_empty() {
                            continue;
                        }
                        let (fd, ft) = extract_date_and_time_from_cell(&vs);
                        if date_end.is_empty() && !fd.is_empty() {
                            date_end = fd;
                        }
                        if time_end.is_empty() && !ft.is_empty() {
                            time_end = ft;
                        }
                    }
                }
            }
        }
        if date_end.is_empty() && !time_end.is_empty() && !date_start.is_empty() {
            date_end = infer_end_date(&date_start, &time_start, &time_end);
        }

        let has_own_wt = !work_type.is_empty();
        let has_own_dt = !date_start.is_empty() || !time_start.is_empty() || !date_end.is_empty() || !time_end.is_empty();
        let same_wt_as_prev = !has_own_wt
            || (!last_work_type.is_empty()
                && work_type.to_lowercase() == last_work_type.to_lowercase());

        if has_own_wt {
            if !same_wt_as_prev && !has_own_dt {
                // New work_type block with blank dates -> do NOT inherit stale dates from a previous block!
                last_date_start.clear();
                last_time_start.clear();
                last_date_end.clear();
                last_time_end.clear();
            }
            last_work_type = work_type.clone();
        } else {
            work_type = last_work_type.clone();
        }

        if has_own_dt {
            last_date_start = date_start.clone();
            last_time_start = time_start.clone();
            last_date_end = date_end.clone();
            last_time_end = time_end.clone();
        } else if same_wt_as_prev {
            // Forward-fill vertically merged cells when date/time were blank within the same work_type block
            date_start = last_date_start.clone();
            time_start = last_time_start.clone();
            date_end = last_date_end.clone();
            time_end = last_time_end.clone();
        }

        let start_dt = parse_ddmmyyyy_hhmm(&date_start, &time_start);
        let end_dt = parse_ddmmyyyy_hhmm(&date_end, &time_end);
        let starts_in_future = start_dt
            .map(|s| s > Local::now().naive_local() + chrono::Duration::minutes(15))
            .unwrap_or(false);
        let is_emergency = !starts_in_future && work_type.to_lowercase().contains("авар");
        if is_emergency && !logged_emerg {
            logged_emerg = true;
            info!("[ZOE] Sample emergency raw JSON: {}", obj);
        }
        let (main_stems, alias_stems) = extract_street_stems(&street);

        items.push(PlannedOutageEntry {
            street,
            buildings,
            work_type,
            date_start,
            time_start,
            date_end,
            time_end,
            is_emergency,
            start_dt,
            end_dt,
            main_stems,
            alias_stems,
        });
    }
    // Merge exact .xlsx emergency rows from @zoe_alarm via Telegram MTProto (when authorized)
    match crate::tg_mtproto::fetch_zoe_alarm_xlsx_full_using_saved_cfg(false).await {
        Err(e) => warn!("[ZOE] MTProto @zoe_alarm .xlsx fetch failed: {}", e),
        Ok(sync_res) => {
            let xlsx_rows = sync_res.active_entries;
            let expired_rows = sync_res.recently_expired_entries;
            let restored_streets = sync_res.restored_streets;

            if !xlsx_rows.is_empty() || !expired_rows.is_empty() || !restored_streets.is_empty() {
                let mut active_by_street: HashMap<String, Vec<&PlannedOutageEntry>> = HashMap::new();
                let mut active_by_stem: HashMap<String, Vec<&PlannedOutageEntry>> = HashMap::new();
                for xr in &xlsx_rows {
                    if xr.time_end.is_empty() && xr.date_end.is_empty() {
                        continue;
                    }
                    active_by_street.entry(norm_cyr(&xr.street)).or_default().push(xr);
                    for st in &xr.main_stems {
                        if st.len() >= 4 {
                            active_by_stem.entry(st.clone()).or_default().push(xr);
                        }
                    }
                }
                let mut expired_by_street: HashMap<String, Vec<&PlannedOutageEntry>> = HashMap::new();
                let mut expired_by_stem: HashMap<String, Vec<&PlannedOutageEntry>> = HashMap::new();
                for xr in &expired_rows {
                    if xr.time_end.is_empty() && xr.date_end.is_empty() {
                        continue;
                    }
                    expired_by_street.entry(norm_cyr(&xr.street)).or_default().push(xr);
                    for st in &xr.main_stems {
                        if st.len() >= 4 {
                            expired_by_stem.entry(st.clone()).or_default().push(xr);
                        }
                    }
                }

                fn pick_best<'a>(cands: &[&'a PlannedOutageEntry], target_start: Option<NaiveDateTime>, max_hours_diff: Option<i64>) -> Option<&'a PlannedOutageEntry> {
                    let mut best: Option<(&PlannedOutageEntry, i64)> = None;
                    for &c in cands {
                        if c.time_end.is_empty() {
                            continue;
                        }
                        let diff_mins = match (target_start, c.start_dt) {
                            (Some(ts), Some(cs)) => (ts - cs).num_minutes().abs(),
                            _ => 120,
                        };
                        if let Some(max_h) = max_hours_diff {
                            if diff_mins > max_h * 60 {
                                continue;
                            }
                        }
                        if best.map(|(_, bd)| diff_mins < bd).unwrap_or(true) {
                            best = Some((c, diff_mins));
                        }
                    }
                    best.map(|(c, _)| c)
                }

                let mut enriched_active = 0usize;
                let mut enriched_expired = 0usize;
                let mut dropped_restored = 0usize;
                let mut existing_keys: HashSet<String> = HashSet::new();
                let mut retained_items: Vec<PlannedOutageEntry> = Vec::with_capacity(items.len());

                for mut e in items {
                    let k = norm_cyr(&e.street);
                    if e.is_emergency && (e.time_end.is_empty() || e.date_end.is_empty()) {
                        let mut matched_active = active_by_street
                            .get(&k)
                            .and_then(|v| pick_best(v, e.start_dt, Some(12)))
                            .or_else(|| {
                                e.main_stems.iter().find_map(|st| {
                                    active_by_stem
                                        .get(st)
                                        .and_then(|v| pick_best(v, e.start_dt, Some(6)))
                                })
                            });
                        if matched_active.is_none() {
                            matched_active = active_by_street
                                .get(&k)
                                .and_then(|v| pick_best(v, e.start_dt, None));
                        }

                        if let Some(xr) = matched_active {
                            if e.date_start.is_empty() && !xr.date_start.is_empty() {
                                e.date_start = xr.date_start.clone();
                            }
                            if e.time_start.is_empty() && !xr.time_start.is_empty() {
                                e.time_start = xr.time_start.clone();
                            }
                            if !xr.date_end.is_empty() {
                                e.date_end = xr.date_end.clone();
                            } else if !xr.time_end.is_empty() && !e.date_start.is_empty() {
                                e.date_end = infer_end_date(&e.date_start, &e.time_start, &xr.time_end);
                            }
                            if !xr.time_end.is_empty() {
                                e.time_end = xr.time_end.clone();
                            }
                            e.start_dt = parse_ddmmyyyy_hhmm(&e.date_start, &e.time_start);
                            e.end_dt = parse_ddmmyyyy_hhmm(&e.date_end, &e.time_end);
                            enriched_active += 1;
                        } else {
                            let is_restored = restored_streets.contains(&(k.clone(), e.date_start.clone()))
                                || restored_streets.contains(&(k.clone(), String::new()));
                            if is_restored {
                                dropped_restored += 1;
                                continue;
                            }
                            let matched_exp = expired_by_street
                                .get(&k)
                                .and_then(|v| pick_best(v, e.start_dt, Some(4)))
                                .or_else(|| {
                                    e.main_stems.iter().find_map(|st| {
                                        expired_by_stem
                                            .get(st)
                                            .and_then(|v| pick_best(v, e.start_dt, Some(4)))
                                    })
                                });
                            if let Some(xr) = matched_exp {
                                if !xr.date_end.is_empty() {
                                    e.date_end = xr.date_end.clone();
                                }
                                if !xr.time_end.is_empty() {
                                    e.time_end = xr.time_end.clone();
                                }
                                e.end_dt = parse_ddmmyyyy_hhmm(&e.date_end, &e.time_end);
                                enriched_expired += 1;
                            }
                        }
                    }
                    existing_keys.insert(format!(
                        "{}|{}|{}|{}",
                        k,
                        norm_cyr(&e.buildings),
                        e.date_start,
                        e.time_start
                    ));
                    retained_items.push(e);
                }
                items = retained_items;

                let mut added = 0usize;
                for xr in xlsx_rows {
                    let key = format!(
                        "{}|{}|{}|{}",
                        norm_cyr(&xr.street),
                        norm_cyr(&xr.buildings),
                        xr.date_start,
                        xr.time_start
                    );
                    if !existing_keys.contains(&key) {
                        existing_keys.insert(key);
                        items.push(xr);
                        added += 1;
                    }
                }
                info!(
                    "[ZOE] Merged @zoe_alarm MTProto .xlsx data (enriched_active={}, enriched_expired={}, dropped_restored={}, added={})",
                    enriched_active, enriched_expired, dropped_restored, added
                );
            }
        }
    }

    let needs_alarm_hint = items.iter().any(|e| {
        e.is_emergency && (e.time_end.is_empty() || (e.date_start.is_empty() && e.time_start.is_empty()))
    });
    if needs_alarm_hint {
        if let Some((ds, ts, de, te)) = fetch_zoe_alarm_zmem_hint(&client).await {
            for e in &mut items {
                if !e.is_emergency {
                    continue;
                }
                if e.date_start.is_empty() && e.time_start.is_empty() {
                    if !ds.is_empty() { e.date_start = ds.clone(); }
                    if !ts.is_empty() { e.time_start = ts.clone(); }
                    e.start_dt = parse_ddmmyyyy_hhmm(&e.date_start, &e.time_start);
                }
                let same_day = e.date_start.is_empty() || ds.is_empty() || e.date_start == ds;
                if same_day && e.time_end.is_empty() && !te.is_empty() {
                    if !de.is_empty() { e.date_end = de.clone(); }
                    e.time_end = te.clone();
                    e.end_dt = parse_ddmmyyyy_hhmm(&e.date_end, &e.time_end);
                }
            }
        }
    }

    // Deduplicate identical rows (ZOE emergency Excel sheets often repeat the same street+houses)
    let mut deduped: Vec<PlannedOutageEntry> = Vec::with_capacity(items.len());
    let mut seen_idx: HashMap<String, usize> = HashMap::new();
    for item in items {
        let dk = format!(
            "{}|{}|{}|{}|{}",
            item.is_emergency,
            norm_cyr(&item.street),
            norm_cyr(&item.buildings),
            item.date_start,
            item.time_start
        );
        if let Some(&idx) = seen_idx.get(&dk) {
            if deduped[idx].time_end.is_empty() && !item.time_end.is_empty() {
                deduped[idx] = item;
            }
        } else {
            seen_idx.insert(dk, deduped.len());
            deduped.push(item);
        }
    }
    let items = deduped;

    info!("[ZOE] Loaded {} planned/emergency outage entries", items.len());
    Ok(items)
}

pub async fn invalidate_planned_cache() {
    *planned_cache_lock().write().await = None;
}

pub async fn get_planned_outages() -> Result<Arc<PlannedOutageCache>, String> {
    {
        let guard = planned_cache_lock().read().await;
        if let Some(ref c) = *guard {
            if c.loaded_at.elapsed().as_secs() < PLANNED_CACHE_TTL_SECS {
                return Ok(c.clone());
            }
        }
    }
    let items = fetch_planned_outages_remote().await?;
    let cache = Arc::new(PlannedOutageCache {
        loaded_at: Instant::now(),
        items,
    });
    *planned_cache_lock().write().await = Some(cache.clone());
    Ok(cache)
}

pub fn find_planned_outages_for_text(
    cache: &PlannedOutageCache,
    text: &str,
) -> Vec<PlannedOutageEntry> {
    let cands = extract_address_candidates(text);
    if cands.is_empty() {
        return Vec::new();
    }
    let now_naive = Local::now().naive_local();
    let mut hits: Vec<PlannedOutageEntry> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    for entry in &cache.items {
        // Skip already-expired outages
        if let Some(end_dt) = entry.end_dt {
            if end_dt < now_naive {
                continue;
            }
        }
        let mut matched = false;
        for (cand_stem, h_num, h_let) in &cands {
            let street_ok = entry.main_stems.iter().any(|s| {
                s == cand_stem || s.starts_with(cand_stem.as_str()) || cand_stem.starts_with(s.as_str())
            }) || entry.alias_stems.iter().any(|s| {
                s == cand_stem || s.starts_with(cand_stem.as_str()) || cand_stem.starts_with(s.as_str())
            });
            if !street_ok {
                continue;
            }
            if house_cell_matches(&entry.buildings, *h_num, *h_let) > 0 {
                matched = true;
                break;
            }
        }
        if matched {
            let key = format!(
                "{}|{}|{}|{}",
                entry.is_emergency, entry.date_start, entry.time_start, entry.time_end
            );
            if seen_keys.insert(key) {
                hits.push(entry.clone());
            }
        }
    }
    // Emergency first, then earliest start date
    hits.sort_by(|a, b| {
        b.is_emergency
            .cmp(&a.is_emergency)
            .then_with(|| a.start_dt.cmp(&b.start_dt))
    });
    hits
}

fn short_date_ddmm(ddmmyyyy: &str) -> String {
    let p: Vec<&str> = ddmmyyyy.split('.').collect();
    if p.len() >= 2 {
        format!("{}.{}", p[0], p[1])
    } else {
        ddmmyyyy.to_string()
    }
}

pub fn format_planned_badge(e: &PlannedOutageEntry) -> String {
    let sd = short_date_ddmm(&e.date_start);
    let ed = short_date_ddmm(&e.date_end);
    let t_start = format!("{} {}", sd, e.time_start.trim()).trim().to_string();
    let t_end = format!("{} {}", ed, e.time_end.trim()).trim().to_string();
    let period = if !t_start.is_empty() && !t_end.is_empty() {
        if !sd.is_empty() && sd == ed {
            format!("{} {}–{}", sd, e.time_start.trim(), e.time_end.trim())
        } else {
            format!("{} – {}", t_start, t_end)
        }
    } else if !t_start.is_empty() {
        format!("с {} (до восстановления)", t_start)
    } else if !t_end.is_empty() {
        format!("до {}", t_end)
    } else {
        "время уточняется".to_string()
    };
    if e.is_emergency {
        format!("🚨 АВАРИЙНОЕ откл.: {}", period)
    } else {
        format!("🛠 ПЛАНОВОЕ откл.: {}", period)
    }
}

pub async fn build_outages_report(street_filter: Option<&str>) -> String {
    let cache = match get_planned_outages().await {
        Ok(c) => c,
        Err(e) => return format!("❌ Ошибка загрузки плановых/аварийных отключений: {}", e),
    };
    let now = Local::now();
    let now_naive = now.naive_local();
    let today_s = now.format("%d.%m.%Y").to_string();
    let tomorrow_s = (now + chrono::Duration::days(1))
        .format("%d.%m.%Y")
        .to_string();

    let filter_stem = street_filter
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| stem_word(&norm_cyr(s)));

    let mut emerg = Vec::new();
    let mut planned = Vec::new();

    for e in &cache.items {
        if let Some(end_dt) = e.end_dt {
            if end_dt < now_naive {
                continue;
            }
        }
        if let Some(ref fs) = filter_stem {
            let norm_st = norm_cyr(&e.street);
            let matched = norm_st.contains(fs.as_str())
                || e.main_stems.iter().any(|st| st.contains(fs.as_str()) || fs.contains(st.as_str()))
                || e.alias_stems.iter().any(|st| st.contains(fs.as_str()) || fs.contains(st.as_str()));
            if !matched {
                continue;
            }
        } else {
            // Without filter, show all active emergency + today/tomorrow planned
            if !e.is_emergency && e.date_start != today_s && e.date_start != tomorrow_s {
                continue;
            }
        }
        if e.is_emergency {
            emerg.push(e);
        } else {
            planned.push(e);
        }
    }

    let mut lines = Vec::new();
    if let Some(sf) = street_filter.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        lines.push(format!("⚡ Отключения ЗОЭ по фильтру «{}»:", sf));
    } else {
        lines.push("⚡ Аварийные и плановые отключения ЗОЭ (сегодня/завтра):".to_string());
    }

    if !emerg.is_empty() {
        lines.push(format!("\n🚨 АВАРИЙНЫЕ ({}):", emerg.len()));
        for e in &emerg {
            let bld = e.buildings.replace('|', ", ");
            let ds = short_date_ddmm(&e.date_start);
            let de = short_date_ddmm(&e.date_end);
            let when = if ds.is_empty() && e.time_start.is_empty() && de.is_empty() && e.time_end.is_empty() {
                "время уточняется".to_string()
            } else if de.is_empty() && e.time_end.is_empty() {
                format!("с {} {} (до восстановления)", ds, e.time_start).trim().to_string()
            } else if !ds.is_empty() && ds == de {
                format!("{} {}–{}", ds, e.time_start, e.time_end)
            } else {
                format!("{} {}–{} {}", ds, e.time_start, de, e.time_end).trim().to_string()
            };
            lines.push(format!("• {} ({}) — {}", e.street, bld, when));
        }
    } else {
        lines.push("\n🟢 Активных аварийных отключений нет.".to_string());
    }

    if !planned.is_empty() {
        lines.push(format!("\n🛠 ПЛАНОВЫЕ ({}):", planned.len()));
        for e in &planned {
            let bld = e.buildings.replace('|', ", ");
            lines.push(format!(
                "• {} ({}) — {} {}-{}",
                e.street,
                bld,
                short_date_ddmm(&e.date_start),
                e.time_start,
                e.time_end
            ));
        }
    } else {
        lines.push("\n🛠 Плановых отключений на сегодня/завтра не найдено.".to_string());
    }

    lines.join("\n")
}

/// Background monitor that checks ZOE planned & emergency outages every 10 minutes
/// and notifies Telegram about NEW emergency outages (and any outage affecting open UserSide tasks).
pub fn spawn_zoe_outage_monitor(state: Arc<crate::state::AppState>) {
    tokio::spawn(async move {
        let mut seen_emerg: HashSet<String> = HashSet::new();
        let mut active_emerg_map: HashMap<String, PlannedOutageEntry> = HashMap::new();
        let mut seeded = false;
        let tg_client = build_http_client(15);

        // Initial small delay so startup finishes cleanly
        tokio::time::sleep(Duration::from_secs(20)).await;
        let mut planned_401_until: Option<Instant> = None;

        loop {
            let cfg = state.config.read().await.clone();
            let tg_token = cfg.telegram_bot_token.trim().to_string();
            let chats = cfg.parsed_telegram_chats();

            let skip_planned = planned_401_until.map(|t| Instant::now() < t).unwrap_or(false);
            if !tg_token.is_empty() && !chats.is_empty() && !skip_planned {
                match fetch_planned_outages_remote().await {
                    Ok(items) => {
                        let cache = Arc::new(PlannedOutageCache {
                            loaded_at: Instant::now(),
                            items: items.clone(),
                        });
                        *planned_cache_lock().write().await = Some(cache);

                        let now_naive = Local::now().naive_local();
                        let mut new_emerg = Vec::new();
                        let mut current_active_keys: HashSet<String> = HashSet::new();
                        for e in &items {
                            if !e.is_emergency {
                                continue;
                            }
                            if let Some(end_dt) = e.end_dt {
                                if end_dt < now_naive {
                                    continue;
                                }
                            }
                            let key = format!(
                                "{}|{}|{}|{}",
                                e.street, e.buildings, e.date_start, e.time_start
                            );
                            current_active_keys.insert(key.clone());
                            active_emerg_map.entry(key.clone()).or_insert_with(|| e.clone());
                            if !seeded {
                                seen_emerg.insert(key);
                            } else if seen_emerg.insert(key) {
                                new_emerg.push(e.clone());
                            }
                        }
                        let mut restored_emerg: Vec<PlannedOutageEntry> = Vec::new();
                        if seeded && !items.is_empty() {
                            let gone_keys: Vec<String> = active_emerg_map
                                .keys()
                                .filter(|k| !current_active_keys.contains(*k))
                                .cloned()
                                .collect();
                            for gk in gone_keys {
                                if let Some(old_e) = active_emerg_map.remove(&gk) {
                                    seen_emerg.remove(&gk);
                                    restored_emerg.push(old_e);
                                }
                            }
                        }
                        if !seeded {
                            seeded = true;
                            info!("[ZOE Monitor] Seeded {} active emergency outages", seen_emerg.len());
                        } else {
                            if !restored_emerg.is_empty() {
                                let header = format!("✅ Снято / восстановлено аварийное отключение ЗОЭ ({}):", restored_emerg.len());
                                let mut r_chunks: Vec<String> = Vec::new();
                                let mut r_cur = header;
                                for e in &restored_emerg {
                                    let bld = e
                                        .buildings
                                        .split('|')
                                        .map(str::trim)
                                        .filter(|x| !x.is_empty())
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    let entry = if bld.is_empty() {
                                        format!("• {}", e.street)
                                    } else {
                                        format!("• {} ({})", e.street, bld)
                                    };
                                    if r_cur.chars().count() + entry.chars().count() + 2 > 3800 {
                                        r_chunks.push(r_cur);
                                        r_cur = format!("✅ Продолжение восстановления ЗОЭ:\n{}", entry);
                                    } else {
                                        r_cur.push('\n');
                                        r_cur.push_str(&entry);
                                    }
                                }
                                if !r_cur.trim().is_empty() {
                                    r_chunks.push(r_cur);
                                }
                                let url = format!("https://api.telegram.org/bot{}/sendMessage", tg_token);
                                for cid in &chats {
                                    for chunk in &r_chunks {
                                        let _ = tg_client
                                            .post(&url)
                                            .json(&serde_json::json!({
                                                "chat_id": cid,
                                                "text": chunk
                                            }))
                                            .send()
                                            .await;
                                    }
                                }
                            }
                        }
                        if seeded && !new_emerg.is_empty() {
                            // Send ALL new emergency outages with full house lists, auto-chunked under Telegram's 4096-char limit
                            let header = format!("🚨 Новое аварийное отключение ЗОЭ ({}):", new_emerg.len());
                            let mut chunks: Vec<String> = Vec::new();
                            let mut cur = header;
                            for e in &new_emerg {
                                let bld = e
                                    .buildings
                                    .split('|')
                                    .map(str::trim)
                                    .filter(|x| !x.is_empty())
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                let sd = short_date_ddmm(&e.date_start);
                                let ed = short_date_ddmm(&e.date_end);
                                let t_start = format!("{} {}", sd, e.time_start.trim()).trim().to_string();
                                let t_end = format!("{} {}", ed, e.time_end.trim()).trim().to_string();
                                let time_line = if !t_start.is_empty() && !t_end.is_empty() {
                                    if !sd.is_empty() && sd == ed {
                                        format!("\n  ⏱ {} {}–{}", sd, e.time_start.trim(), e.time_end.trim())
                                    } else {
                                        format!("\n  ⏱ {} – {}", t_start, t_end)
                                    }
                                } else if !t_start.is_empty() {
                                    format!("\n  ⏱ с {} (до восстановления)", t_start)
                                } else if !t_end.is_empty() {
                                    format!("\n  ⏱ до {}", t_end)
                                } else {
                                    String::new()
                                };
                                let entry = if bld.is_empty() {
                                    format!("• {}{}", e.street, time_line)
                                } else {
                                    format!("• {} ({}){}", e.street, bld, time_line)
                                };
                                if cur.chars().count() + entry.chars().count() + 2 > 3800 {
                                    chunks.push(cur);
                                    cur = format!("🚨 Продолжение ЗОЭ:\n{}", entry);
                                } else {
                                    cur.push('\n');
                                    cur.push_str(&entry);
                                }
                            }
                            if !cur.trim().is_empty() {
                                chunks.push(cur);
                            }
                            let url = format!("https://api.telegram.org/bot{}/sendMessage", tg_token);
                            for cid in &chats {
                                for chunk in &chunks {
                                    let _ = tg_client
                                        .post(&url)
                                        .json(&serde_json::json!({
                                            "chat_id": cid,
                                            "text": chunk
                                        }))
                                        .send()
                                        .await;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        if e.contains("401") {
                            info!("[ZOE Monitor] Planned Outages endpoint returned 401 — pausing planned-outages poll for 6h (GPV schedules unaffected)");
                            planned_401_until = Some(Instant::now() + Duration::from_secs(6 * 3600));
                        } else {
                            warn!("[ZOE Monitor] fetch error: {}", e);
                        }
                    }
                }
            }

            if cfg.userside_enabled && cfg.userside_sync_power_to_tasks && !cfg.userside_api_key.trim().is_empty() {
                if let Err(e) = crate::userside::sync_power_to_open_tasks(&cfg).await {
                    warn!("[ZOE Monitor] sync_power_to_open_tasks error: {}", e);
                }
            }
            if cfg.userside_notepad_sync
                && !cfg.userside_web_login.trim().is_empty()
                && !cfg.userside_web_password.trim().is_empty()
            {
                if let Err(e) = crate::userside::sync_userside_notepad(&cfg).await {
                    warn!("[ZOE Monitor] sync_userside_notepad error: {}", e);
                }
            }

            tokio::time::sleep(Duration::from_secs(PLANNED_CACHE_TTL_SECS)).await;
        }
    });
}

#[cfg(test)]
mod gpv_site_tests {
    use super::*;

    #[test]
    fn test_zoe_site_blocks_keeps_17_dec_over_16_dec() {
        let html = r#"
        <h3>17 ГРУДНЯ ПО ЗАПОРІЗЬКІЙ ОБЛАСТІ ДІЯТИМУТЬ ГПВ</h3>
        <p>Відповідно до команди НЕК Укренерго, 17 Грудня по Запорізькій області будуть застосовані ГПВ:<br>
        1.1: 00:00 – 04:30, 08:30 – 13:30, 17:30 – 22:30<br>
        1.2: 02:30 – 07:30, 11:30 – 16:30, 20:30 – 24:00<br>
        2.1: 04:00 – 09:00, 13:00 – 18:00, 22:00 – 24:00<br>
        2.2: 00:00 – 04:30, 08:30 – 13:30, 17:30 – 22:30</p>
        <h3>ПРОГНОЗ ГПВ НА 17 ГРУДНЯ</h3>
        <p>За прогнозом НЕК Укренерго 17 грудня з 00:00 до 24:00...</p>
        <h3>ОНОВЛЕНО ГПВ НА 16 ГРУДНЯ ПО ЗАПОРІЗЬКІЙ ОБЛАСТІ (оновлено 06:18)</h3>
        <p>1.1: 05:30 - 10:30, 14:30 - 19:30, 23:30 - 24:00<br>
        1.2: 00:00 - 04:30, 08:30 - 13:30, 17:30 - 22:30<br>
        2.1: 00:00 - 00:30, 10:00 - 15:00, 19:00 - 24:00<br>
        2.2: 05:30 - 10:30, 14:30 - 19:30, 23:30 - 24:00</p>
        "#;
        let plain = html_to_plain_lines(html);
        let blocks = parse_zoe_site_blocks(&plain, 2026);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].0.as_deref(), Some("2026-12-17"));
        assert_eq!(blocks[0].1.get("1.1").unwrap(), &vec![(0, 270), (510, 810), (1050, 1350)]);
        assert_eq!(blocks[1].0.as_deref(), Some("2026-12-16"));
        assert_eq!(blocks[1].1.get("1.1").unwrap(), &vec![(330, 630), (870, 1170), (1410, 1440)]);
    }
}
