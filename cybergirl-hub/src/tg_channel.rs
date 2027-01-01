use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use serde_json::{json, Value};
use tracing::{info, warn};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMessage};

use crate::state::AppState;

const MAX_CACHE_PER_CHANNEL: usize = 250;
const MAX_REPLY_CHAIN_DEPTH: usize = 8;

/// Active threat state persisted across posts in RAM (25 min TTL, cleared on all-clear)
/// so short non-reply updates never lose the weapon type and duplicate critical alerts don't spam voice.
#[derive(Default)]
struct ActiveThreatState {
    threat_type: Option<(&'static str, &'static str)>,
    zone: String,
    updated_at: i64,
    last_critical_key: String,
    last_critical_at: i64,
}

static ACTIVE_THREAT: OnceLock<std::sync::Mutex<ActiveThreatState>> = OnceLock::new();

fn active_threat_lock() -> &'static std::sync::Mutex<ActiveThreatState> {
    ACTIVE_THREAT.get_or_init(|| std::sync::Mutex::new(ActiveThreatState::default()))
}

fn get_active_threat_type() -> Option<(&'static str, &'static str)> {
    let now = chrono::Utc::now().timestamp();
    let g = active_threat_lock().lock().ok()?;
    if g.updated_at > 0 && now.saturating_sub(g.updated_at) <= 25 * 60 {
        g.threat_type
    } else {
        None
    }
}

fn update_active_threat_state(sev: &str, threat_type: Option<(&'static str, &'static str)>, zone: &str) {
    let now = chrono::Utc::now().timestamp();
    if let Ok(mut g) = active_threat_lock().lock() {
        if sev == "clear" {
            g.threat_type = None;
            g.zone.clear();
            g.updated_at = 0;
            g.last_critical_key.clear();
            g.last_critical_at = 0;
        } else {
            if let Some(t) = threat_type {
                g.threat_type = Some(t);
            }
            if !zone.is_empty() {
                g.zone = zone.to_string();
            }
            g.updated_at = now;
        }
    }
}

fn should_suppress_duplicate_critical_voice(zone: &str, threat_kind: &str) -> bool {
    let now = chrono::Utc::now().timestamp();
    let key = format!("{}|{}", zone.trim().to_lowercase(), threat_kind.trim().to_lowercase());
    if let Ok(mut g) = active_threat_lock().lock() {
        if g.last_critical_key == key && g.last_critical_at > 0 && now.saturating_sub(g.last_critical_at) < 75 {
            return true;
        }
        g.last_critical_key = key;
        g.last_critical_at = now;
    }
    false
}

/// Hot-reloaded external toponym dictionary (`/sdcard/SophiaHub/toponyms_ru.json`)
/// so the user can add local villages/districts without rebuilding the APK.
struct ExternalToponymsCache {
    mtime: Option<std::time::SystemTime>,
    pairs: Vec<(String, String)>,
}

static EXTERNAL_TOPONYMS: OnceLock<std::sync::Mutex<ExternalToponymsCache>> = OnceLock::new();

fn load_external_toponyms() -> Vec<(String, String)> {
    let cache = EXTERNAL_TOPONYMS.get_or_init(|| {
        std::sync::Mutex::new(ExternalToponymsCache {
            mtime: None,
            pairs: Vec::new(),
        })
    });
    let path = crate::config::data_dir().join("toponyms_ru.json");
    if !path.exists() {
        let default_json = serde_json::json!({
            "_comment": "Пользовательский словарь замен (украинский/сленг -> чистый русский для озвучки). Применяется автоматически без перезапуска.",
            "Першотравневого": "посёлка Первомайский",
            "Першотравневому": "посёлку Первомайский",
            "Першотравневе": "посёлок Первомайский",
            "Второмайського": "посёлка Второмайский",
            "Второмайському": "посёлку Второмайский",
            "Второмайський": "посёлок Второмайский",
            "Мирного": "посёлка Мирный",
            "Мирному": "посёлку Мирный",
            "Мирне": "посёлок Мирный"
        });
        if let Ok(s) = serde_json::to_string_pretty(&default_json) {
            let _ = std::fs::write(&path, s);
        }
    }
    let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
    if let Ok(mut g) = cache.lock() {
        if g.mtime == mtime && !g.pairs.is_empty() {
            return g.pairs.clone();
        }
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(map) = serde_json::from_str::<serde_json::Map<String, Value>>(&raw) {
                let mut pairs: Vec<(String, String)> = map
                    .into_iter()
                    .filter(|(k, _)| !k.starts_with('_') && !k.trim().is_empty())
                    .filter_map(|(k, v)| v.as_str().map(|vs| (k, vs.to_string())))
                    .collect();
                pairs.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
                g.mtime = mtime;
                g.pairs = pairs.clone();
                return pairs;
            }
        }
        return g.pairs.clone();
    }
    Vec::new()
}

#[derive(Debug, Clone)]
pub struct ChannelPost {
    pub id: u64,
    pub channel: String,
    pub body: String,
    pub reply_to_id: Option<u64>,
    pub reply_quote: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedThread {
    pub chain_text: String,
    pub combined_text: String,
    pub current_body: String,
    pub ancestor_text: String,
    pub threat_type: Option<(&'static str, &'static str)>,
    pub count: u32,
    pub depth: usize,
}

#[derive(Debug, Clone)]
pub struct ClassifiedThreat {
    pub severity: String, // "critical" | "warning" | "clear"
    pub zone: String,
    pub summary: String,
    pub threat_kind: String,
    pub threat_label: String,
    pub threat_count: u32,
}

fn decode_entities(s: &str) -> String {
    let pre = s
        .replace("<br/>", "\n")
        .replace("<br>", "\n")
        .replace("<br />", "\n")
        .replace("&nbsp;", " ")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
        .replace("&laquo;", "«")
        .replace("&raquo;", "»")
        .replace("&hellip;", "…")
        .replace("&apos;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    // Decode generic numeric HTML entities: &#33; (!), &#39; ('), &#x21;, etc.
    let bytes = pre.as_bytes();
    let mut out = String::with_capacity(pre.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' && i + 3 < bytes.len() && bytes[i + 1] == b'#' {
            if let Some(rel_semi) = bytes[i + 2..].iter().position(|&b| b == b';') {
                if rel_semi > 0 && rel_semi <= 8 {
                    let body = &pre[i + 2..i + 2 + rel_semi];
                    let cp_opt = if let Some(hex) = body.strip_prefix('x').or_else(|| body.strip_prefix('X')) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        body.parse::<u32>().ok()
                    };
                    if let Some(ch) = cp_opt.and_then(char::from_u32) {
                        out.push(ch);
                        i += 2 + rel_semi + 1;
                        continue;
                    }
                }
            }
        }
        let ch = pre[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn strip_html(raw: &str) -> String {
    let pre = decode_entities(raw);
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

#[allow(dead_code)]
fn strip_thought_tags(raw: &str) -> String {
    let mut s = raw.to_string();
    while let Some(start) = s.find("<thought>") {
        if let Some(end_rel) = s[start..].find("</thought>") {
            let end = start + end_rel + "</thought>".len();
            s.replace_range(start..end, "");
        } else {
            s.truncate(start);
            break;
        }
    }
    s.trim().to_string()
}

/// Extracts `<div ... <class_marker>...>INNER</div>` text cleanly.
fn extract_div_text_after(slice: &str, class_marker: &str) -> Option<String> {
    let idx = slice.find(class_marker)?;
    let after_cls = &slice[idx..];
    let gt = after_cls.find('>')?;
    let body_part = &after_cls[gt + 1..];
    let div_end = body_part.find("</div>")?;
    let clean = strip_html(&body_part[..div_end]);
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

/// Extracts reply_to_id, reply_quote, and byte span of `<a class="tgme_widget_message_reply"...>...</a>`.
fn extract_reply_info(block: &str, self_post_id: u64) -> (Option<u64>, Option<String>, Option<(usize, usize)>) {
    let Some(cls_pos) = block.find("tgme_widget_message_reply") else {
        return (None, None, None);
    };
    let tag_start = block[..cls_pos].rfind('<').unwrap_or(cls_pos);
    let tag_rest = &block[tag_start..];
    let Some(tag_gt) = tag_rest.find('>') else {
        return (None, None, None);
    };
    let open_tag = &tag_rest[..tag_gt];

    let reply_to_id = open_tag.find("href=\"").and_then(|h| {
        let after = &open_tag[h + 6..];
        let end = after.find('"')?;
        let href = &after[..end];
        let no_query = href.split(['?', '#']).next().unwrap_or(href).trim_end_matches('/');
        let last_seg = no_query.rsplit('/').next()?;
        let parsed = last_seg.parse::<u64>().ok()?;
        if parsed > 0 && parsed != self_post_id {
            Some(parsed)
        } else {
            None
        }
    });

    let close_end = tag_rest
        .find("</a>")
        .map(|rel| tag_start + rel + 4)
        .unwrap_or_else(|| (tag_start + tag_gt + 1).min(block.len()));

    let reply_slice = &block[tag_start..close_end];
    let reply_quote = extract_div_text_after(reply_slice, "js-message_reply_text")
        .or_else(|| extract_div_text_after(reply_slice, "tgme_widget_message_text"));

    (reply_to_id, reply_quote, Some((tag_start, close_end)))
}

/// Parses posts from https://t.me/s/<channel> HTML, preserving reply_to_id and separating reply quote from body.
pub fn parse_channel_html(html: &str, ch: &str) -> Vec<ChannelPost> {
    let mut posts = Vec::new();
    let mut cursor = 0usize;

    while let Some(pos) = html[cursor..].find("data-post=\"") {
        let val_start = cursor + pos + "data-post=\"".len();
        let rest = &html[val_start..];
        let Some(quote_end) = rest.find('"') else {
            break;
        };
        let post_ref = &rest[..quote_end];
        let (post_ch, post_id) = match post_ref.split_once('/') {
            Some((c, id_s)) => (c, id_s.parse::<u64>().unwrap_or(0)),
            None => ("", 0),
        };

        let next_post_rel = rest[quote_end..]
            .find("data-post=\"")
            .unwrap_or_else(|| rest[quote_end..].len().min(12000));
        let mut block_end = (quote_end + next_post_rel).min(rest.len());
        while block_end > quote_end && !rest.is_char_boundary(block_end) {
            block_end -= 1;
        }
        let block = &rest[quote_end..block_end];

        if post_id > 0 && post_ch.eq_ignore_ascii_case(ch) {
            let (reply_to_id, reply_quote, reply_span) = extract_reply_info(block, post_id);

            // Extract the message's own body outside the reply anchor.
            let mut body = String::new();
            let search_region = if let Some((_, r_end)) = reply_span {
                &block[r_end..]
            } else {
                block
            };

            if let Some(txt) = extract_div_text_after(search_region, "js-message_text")
                .or_else(|| extract_div_text_after(search_region, "tgme_widget_message_text"))
            {
                body = txt;
            } else if let Some((r_start, _)) = reply_span {
                // Fallback if body somehow appeared before reply block
                if let Some(txt) = extract_div_text_after(&block[..r_start], "js-message_text")
                    .or_else(|| extract_div_text_after(&block[..r_start], "tgme_widget_message_text"))
                {
                    body = txt;
                }
            }

            if !body.is_empty() {
                posts.push(ChannelPost {
                    id: post_id,
                    channel: ch.to_string(),
                    body,
                    reply_to_id,
                    reply_quote,
                });
            }
        }

        cursor = val_start + quote_end + 1;
        while cursor < html.len() && !html.is_char_boundary(cursor) {
            cursor += 1;
        }
    }

    posts.sort_by_key(|p| p.id);
    posts.dedup_by_key(|p| p.id);
    posts
}

/// Fetches recent public posts from https://t.me/s/<channel> without requiring MTProto login.
pub async fn fetch_channel_posts(client: &reqwest::Client, channel: &str) -> Result<Vec<ChannelPost>, String> {
    let ch = channel
        .trim()
        .trim_start_matches("https://t.me/s/")
        .trim_start_matches("https://t.me/")
        .trim_start_matches('@')
        .trim_end_matches('/');
    if ch.is_empty() {
        return Err("Empty channel name".to_string());
    }

    let url = format!("https://t.me/s/{}", ch);
    let resp = client
        .get(&url)
        .header("Accept-Language", "uk-UA,uk;q=0.9,ru;q=0.8")
        .send()
        .await
        .map_err(|e| format!("t.me/s/{} network error: {}", ch, e))?;

    if !resp.status().is_success() {
        return Err(format!("t.me/s/{} HTTP {}", ch, resp.status()));
    }

    let html = resp.text().await.map_err(|e| e.to_string())?;
    Ok(parse_channel_html(&html, ch))
}

/// Checks if a short token appears as a standalone word or with allowed Cyrillic/Latin inflection,
/// preventing false positives like "кабель"/"кабінет" matching "каб".
fn has_word_token(low: &str, token: &str, allowed_suffixes: &[&str]) -> bool {
    let mut start = 0usize;
    while let Some(rel) = low[start..].find(token) {
        let abs = start + rel;
        let prev_ok = if abs == 0 {
            true
        } else {
            low[..abs]
                .chars()
                .next_back()
                .map(|c| !c.is_alphabetic())
                .unwrap_or(true)
        };
        if prev_ok {
            let after = &low[abs + token.len()..];
            let next_non_alpha = after.chars().next().map(|c| !c.is_alphabetic()).unwrap_or(true);
            if next_non_alpha {
                return true;
            }
            for suf in allowed_suffixes {
                if let Some(rest) = after.strip_prefix(suf) {
                    if rest.chars().next().map(|c| !c.is_alphabetic()).unwrap_or(true) {
                        return true;
                    }
                }
            }
        }
        start = abs + token.len();
    }
    false
}

/// Extracts explicit target count from a single message (returns None if not specified).
fn detect_explicit_count(text: &str) -> Option<u32> {
    let low = text.to_lowercase();
    if low.contains("група") || low.contains("группа") || low.contains("кілька") || low.contains("несколько") || low.contains("рой") || low.contains("декілька") {
        return Some(3);
    }
    if low.contains(" 5 ") || low.starts_with("5 ") || low.contains("п'ять") || low.contains("пять") || low.contains("багато") || low.contains("много") {
        return Some(5);
    }
    if low.contains(" 4 ") || low.starts_with("4 ") || low.contains("чотири") || low.contains("четыре") {
        return Some(4);
    }
    if low.contains(" 3 ") || low.starts_with("3 ") || low.contains("три ") || low.contains("ще 3") || low.contains("еще 3") || low.contains("ещё 3") {
        return Some(3);
    }
    if low.contains(" 2 ") || low.starts_with("2 ") || low.contains("два ") || low.contains("дві ") || low.contains("пара ") || low.contains("ще 2") || low.contains("еще 2") || low.contains("ещё 2") {
        return Some(2);
    }
    let jet_lines = low.lines().filter(|l| l.contains("реактив")).count() as u32;
    if jet_lines > 1 {
        return Some(jet_lines.min(5));
    }
    None
}

/// Strips URLs, @mentions, #hashtags, and promo/donation footers from channel posts
/// so neither threat detectors nor the local 4096-token LLM waste tokens on garbage.
pub fn sanitize_channel_text(raw: &str) -> String {
    const NOISE_LINE_MARKERS: &[&str] = &[
        "підписатися",
        "подписаться",
        "підписуйтесь",
        "подписывайтесь",
        "надіслати новину",
        "прислать новость",
        "бот зворотного",
        "бот обратной",
        "банка моно",
        "поділитися",
        "поделиться",
        "наш резерв",
        "резервний канал",
        "резервный канал",
        "карта тривог",
        "карта тревог",
        "#реклама",
    ];
    let mut kept_lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let low = trimmed.to_lowercase();
        if NOISE_LINE_MARKERS.iter().any(|m| low.contains(m)) {
            continue;
        }
        let cleaned_tokens: Vec<&str> = trimmed
            .split_whitespace()
            .filter(|tok| {
                let t = tok.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | ',' | '.' | ';' | ':'));
                let tl = t.to_lowercase();
                if tl.starts_with("http://")
                    || tl.starts_with("https://")
                    || tl.starts_with("t.me/")
                    || tl.starts_with("www.")
                {
                    return false;
                }
                if t.starts_with('@') || t.starts_with('#') {
                    return false;
                }
                true
            })
            .collect();
        if !cleaned_tokens.is_empty() {
            kept_lines.push(cleaned_tokens.join(" "));
        }
    }
    kept_lines.join("; ")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Deterministic explicit weapon/target type detector.
/// Expanded for @eyes_everywhere_ua («Очі Всюду») slang & emoji conventions.
/// Returns `None` if no weapon type is explicitly mentioned (NEVER blindly defaults to "kab"!).
pub fn detect_explicit_threat_type(text: &str) -> Option<(&'static str, &'static str)> {
    let low = text.to_lowercase();

    if low.contains("шахед-238")
        || low.contains("shahed-238")
        || low.contains("герань-3")
        || (low.contains("реактив")
            && !low.contains("рсзв")
            && !low.contains("рсзо")
            && !low.contains("ракет")
            && !low.contains("артилер")
            && !low.contains("смерч")
            && !low.contains("ураган")
            && !low.contains("торнадо")
            && !has_word_token(&low, "град", &["и", "ы", "ів", "ов", "ом", "ами"]))
    {
        return Some(("shahed_jet", "Реактивный Шахед"));
    }
    if low.contains("рсзв")
        || low.contains("рсзо")
        || low.contains("смерч")
        || low.contains("ураган")
        || low.contains("торнадо")
        || has_word_token(&low, "град", &["и", "ы", "ів", "ов", "ом", "ами"])
    {
        return Some(("mlrs", "РСЗВ"));
    }
    if low.contains("молнія") || low.contains("молния") || low.contains("блискавк") {
        return Some(("molniya", "БПЛА Молния"));
    }
    if has_word_token(&low, "фпв", &["шка", "шки", "шек"])
        || has_word_token(&low, "fpv", &[])
        || low.contains("эф-пи-ви")
        || low.contains("эфпиви")
        || low.contains("мавік")
        || low.contains("мавик")
        || low.contains("mavic")
        || has_word_token(&low, "скид", &["и", "ы", "ів", "ов", "у"])
    {
        return Some(("fpv", "FPV-дрон"));
    }
    if has_word_token(&low, "каб", &["и", "ы", "а", "у", "ом", "ів", "ов", "ам", "ами", "ах"])
        || has_word_token(&low, "фаб", &["и", "ы", "а", "у", "ів", "ов"])
        || has_word_token(&low, "уаб", &["и", "ы", "ів", "ов"])
        || low.contains("умпб")
        || low.contains("авіабомб")
        || low.contains("авиабомб")
        || text.contains('💣')
    {
        return Some(("kab", "КАБ"));
    }
    if low.contains("баліст")
        || low.contains("баллист")
        || low.contains("іскандер")
        || low.contains("искандер")
        || low.contains("кинджал")
        || low.contains("кинжал")
        || low.contains("міг-31")
        || low.contains("миг-31")
        || low.contains("с-300")
        || low.contains("с-400")
        || low.contains("kn-23")
        || low.contains("швидкісн")
        || low.contains("скоростн")
    {
        return Some(("ballistic", "Баллистика"));
    }
    if low.contains("крилат")
        || low.contains("крылат")
        || low.contains("калібр")
        || low.contains("калибр")
        || low.contains("х-101")
        || low.contains("х-59")
        || low.contains("х-69")
        || low.contains("х-22")
        || low.contains("х-31")
        || low.contains("онікс")
        || low.contains("оникс")
        || low.contains("циркон")
        || low.contains("ту-95")
        || low.contains("ту-22")
        || low.contains("ту-160")
        || low.contains("ракетоносі")
        || low.contains("ракетоноси")
    {
        return Some(("cruise", "Крылатая ракета"));
    }
    if low.contains("ракет") || text.contains('🚀') {
        return Some(("missile", "Ракетная угроза"));
    }
    if low.contains("тактична авіац")
        || low.contains("тактичної авіац")
        || low.contains("тактическая авиац")
        || low.contains("тактической авиац")
        || low.contains("су-34")
        || low.contains("су-35")
        || low.contains("су-30")
        || low.contains("су-25")
        || low.contains("су-57")
        || low.contains("активність авіац")
        || low.contains("активность авиац")
        || has_word_token(&low, "сучк", &["а", "и", "у", "ою", "ой"])
        || has_word_token(&low, "сушк", &["а", "и", "у", "ой"])
        || has_word_token(&low, "борт", &["и", "ы", "ів", "ов", "у"])
    {
        return Some(("aviation", "Тактическая авиация"));
    }
    if low.contains("шахед")
        || low.contains("shahed")
        || low.contains("шахід")
        || low.contains("геран")
        || low.contains("мопед")
        || low.contains("балалайк")
        || low.contains("італмас")
        || low.contains("италмас")
        || low.contains("камікадзе")
        || low.contains("камикадзе")
        || low.contains("ударний бпла")
        || low.contains("ударні бпла")
        || low.contains("ударный бпла")
        || low.contains("ударные бпла")
        || low.contains("ударний дрон")
        || low.contains("ударні дрони")
        || low.contains("ударный дрон")
        || low.contains("ударные дроны")
        || text.contains('🛵')
    {
        return Some(("shahed", "Шахед"));
    }
    if low.contains("розвід")
        || low.contains("развед")
        || low.contains("суперкам")
        || low.contains("supercam")
        || low.contains("зала")
        || low.contains("zala")
        || low.contains("орлан")
        || low.contains("мерлін")
        || low.contains("мерлин")
        || low.contains("вороже крило")
        || low.contains("ворожого крила")
        || low.contains("вражеское крыло")
    {
        return Some(("recon", "БПЛА-разведчик"));
    }
    if low.contains("бпла")
        || low.contains("беспилотник")
        || low.contains("безпілотник")
        || low.contains("дрон")
        || low.contains("ланцет")
        || low.contains("гербер")
        || low.contains("імітатор")
        || low.contains("имитатор")
        || has_word_token(&low, "крило", &[])
        || has_word_token(&low, "крыло", &[])
        || text.contains('🛸')
    {
        return Some(("shahed", "БПЛА"));
    }
    None
}

/// Detects ALL distinct explicit threat types mentioned in a multi-line / multi-threat post
/// (e.g. "Фпв ЗАЗ\nМолнія Розумівка" -> [("fpv", "FPV-дрон"), ("molniya", "БПЛА Молния")]).
pub fn detect_all_threat_types(text: &str) -> Vec<(&'static str, &'static str)> {
    let mut found: Vec<(&'static str, &'static str)> = Vec::new();
    for line in text.split(|c| c == '\n' || c == ';') {
        if let Some(t) = detect_explicit_threat_type(line) {
            if !found.iter().any(|(k, _)| *k == t.0) {
                found.push(t);
            }
        }
    }
    if found.is_empty() {
        if let Some(t) = detect_explicit_threat_type(text) {
            found.push(t);
        }
    }
    found
}

fn is_all_clear_boundary(text: &str) -> bool {
    let low = text.to_lowercase();
    low.contains("відбій")
        || low.contains("отбой")
        || low.contains("локаційно чисто")
        || low.contains("локационно чисто")
        || low.contains("небо чисте")
        || low.contains("в області чисто")
        || low.contains("по місту чисто")
}

fn looks_like_implicit_followup(sanitized: &str) -> bool {
    if sanitized.is_empty() || sanitized.chars().count() > 180 {
        return false;
    }
    let low = sanitized.to_lowercase();
    const CUES: &[&str] = &[
        "підліта", "подлета", "на підльот", "на подлет", "курс", "вектор",
        "ще ", "еще ", "ещё ", "плюс ", "+1", "+2", "+3", "тим же", "тем же",
        "той же", "вже над", "уже над", "над ", "в бік", "в сторону", "на місто",
        "на город", "в укрит", "в укрыт", "укриття", "укрытие", "мінус", "минус",
        "збит", "сбит", "працює ппо", "работает пво", "південн", "піски", "космос",
        "комунар", "хортиц", "шевченк", "вознесен", "балабин", "кушугум", "вільнян",
        "комишувах", "запоріж", "запорож", "летить", "летит", "летять", "летят",
        "повторн", "триває", "продовжує", "продолжа",
        "мирн", "першотравн", "первомай", "второмай", "другомай",
        "увага", "уважн", "обережн", "поруч", "біля", "руха", "прямує", "вибух", "приліт",
    ];
    CUES.iter().any(|c| low.contains(c))
}

/// Resolves the full multi-hop reply chain (`post -> parent -> grandparent -> root`) using the per-channel post cache.
/// When `reply_to_id` is absent on a short follow-up without an explicit weapon type, looks back up to 4 preceding
/// cached posts (within 5 IDs, stopping at all-clear boundaries) to inherit the active threat context.
pub fn resolve_post_thread(post: &ChannelPost, cache: &HashMap<u64, ChannelPost>) -> ResolvedThread {
    let mut chain: Vec<&ChannelPost> = Vec::with_capacity(MAX_REPLY_CHAIN_DEPTH);
    let mut visited: HashSet<u64> = HashSet::new();
    chain.push(post);
    visited.insert(post.id);

    while chain.len() < MAX_REPLY_CHAIN_DEPTH {
        let cur = *chain.last().unwrap();
        let Some(pid) = cur.reply_to_id else {
            break;
        };
        if visited.contains(&pid) {
            break;
        }
        if let Some(parent) = cache.get(&pid) {
            visited.insert(pid);
            chain.push(parent);
        } else {
            break;
        }
    }

    // Implicit adjacent-post inheritance when the channel admin posts a short follow-up without clicking Reply
    let cur_sanitized = sanitize_channel_text(&post.body);
    if chain.len() == 1
        && post.reply_to_id.is_none()
        && detect_explicit_threat_type(&cur_sanitized).is_none()
        && !is_all_clear_boundary(&cur_sanitized)
        && looks_like_implicit_followup(&cur_sanitized)
    {
        let mut prev_ids: Vec<u64> = cache
            .keys()
            .copied()
            .filter(|&id| id < post.id && post.id.saturating_sub(id) <= 10)
            .collect();
        prev_ids.sort_unstable_by(|a, b| b.cmp(a));
        for pid in prev_ids.into_iter().take(6) {
            if let Some(prev) = cache.get(&pid) {
                let prev_clean = sanitize_channel_text(&prev.body);
                if is_all_clear_boundary(&prev_clean) {
                    break;
                }
                if detect_explicit_threat_type(&prev_clean).is_some() {
                    visited.insert(pid);
                    chain.push(prev);
                    break;
                }
            }
        }
    }

    // 1. Determine explicit weapon type walking newest -> oldest -> oldest.reply_quote
    let mut threat_type: Option<(&'static str, &'static str)> = None;
    for p in &chain {
        let clean = sanitize_channel_text(&p.body);
        if let Some(t) = detect_explicit_threat_type(&clean) {
            threat_type = Some(t);
            break;
        }
    }
    if threat_type.is_none() {
        if let Some(oldest) = chain.last() {
            if let Some(ref q) = oldest.reply_quote {
                threat_type = detect_explicit_threat_type(&sanitize_channel_text(q));
            }
        }
    }
    if threat_type.is_none() && !is_all_clear_boundary(&cur_sanitized) && looks_like_implicit_followup(&cur_sanitized) {
        threat_type = get_active_threat_type();
    }

    // 2. Determine count walking newest -> oldest -> oldest.reply_quote
    let mut count = 1u32;
    for p in &chain {
        if let Some(c) = detect_explicit_count(&p.body) {
            count = c;
            break;
        }
    }
    if count == 1 {
        if let Some(oldest) = chain.last() {
            if let Some(ref q) = oldest.reply_quote {
                if let Some(c) = detect_explicit_count(q) {
                    count = c;
                }
            }
        }
    }

    // 3. Build chronological chain text and ancestor text (sanitized, noise-free)
    let mut chrono_parts: Vec<String> = Vec::new();
    let mut ancestor_parts: Vec<String> = Vec::new();

    if let Some(oldest) = chain.last() {
        let parent_uncached = oldest
            .reply_to_id
            .map(|pid| !cache.contains_key(&pid))
            .unwrap_or(true);
        if parent_uncached {
            if let Some(ref q) = oldest.reply_quote {
                let q_clean = sanitize_channel_text(q);
                if !q_clean.is_empty() {
                    chrono_parts.push(format!("[Начало ветки (цитата): «{}»]", q_clean));
                    ancestor_parts.push(q_clean);
                }
            }
        }
    }

    let total = chain.len();
    for (rev_idx, p) in chain.iter().rev().enumerate() {
        let is_current = rev_idx + 1 == total;
        let body_clean = sanitize_channel_text(&p.body);
        let body_use = if body_clean.is_empty() { p.body.clone() } else { body_clean };
        if total == 1 && chrono_parts.is_empty() {
            chrono_parts.push(body_use);
        } else if is_current {
            chrono_parts.push(format!("[АКТУАЛЬНОЕ ОБНОВЛЕНИЕ #{}: «{}»]", p.id, body_use));
        } else {
            chrono_parts.push(format!("[Шаг {} #{}: «{}»]", rev_idx + 1, p.id, body_use));
            ancestor_parts.push(body_use);
        }
    }

    let chain_text = chrono_parts.join(" -> ");
    let ancestor_text = ancestor_parts.join(" | ");
    let current_clean = if cur_sanitized.is_empty() {
        post.body.clone()
    } else {
        cur_sanitized
    };
    let combined_text = if ancestor_text.is_empty() {
        current_clean.clone()
    } else {
        format!("{} | {}", ancestor_text, current_clean)
    };

    ResolvedThread {
        chain_text,
        combined_text,
        current_body: current_clean,
        ancestor_text,
        threat_type,
        count,
        depth: total,
    }
}

/// Fast local keyword pre-filter to skip ads, memes, and unrelated posts before calling the LLM.
/// Checks both the current post body and the resolved reply chain so short follow-ups ("Ще 2", "Вже тут") are kept.
fn looks_like_threat_candidate(current_body: &str, combined_thread: &str) -> bool {
    let cur_low = current_body.to_lowercase();
    let skip_words = ["#реклама", "підписатися", "подписаться", "донат", "збір на", "сбор на", "банка моно", "реклама"];
    if skip_words.iter().any(|w| cur_low.contains(w))
        && !cur_low.contains("пуск")
        && !cur_low.contains("каб")
        && !cur_low.contains("летит")
        && !cur_low.contains("летить")
    {
        return false;
    }

    let low = combined_thread.to_lowercase();
    const KEYWORDS: &[&str] = &[
        "каб", "шахед", "shahed", "бпла", "реактив", "дрон", "ракет", "баліст", "баллист",
        "пуск", "летит", "летить", "курс", "вектор", "напрям", "підліт", "подлет", "подлёт",
        "вибух", "взрыв", "загроз", "угроз", "фпв", "fpv", "молнія", "молния", "ланцет",
        "крилат", "крылат", "кинжал", "кинджал", "іскандер", "искандер", "калібр", "калибр",
        "міг-31", "миг-31", "ту-95", "ту-22", "су-34", "су-35", "авіац", "авиац",
        "рсзв", "рсзо", "обстріл", "обстрел", "укритт", "укрыт", "ппо", "пво",
        "ціль", "цель", "швидкісн", "скоростн", "розвід", "развед", "суперкам", "зала", "орлан",
        "запоріж", "запорож", "дніпро", "днепр", "відбій", "отбой", "дорозвідк", "чисто",
        "комишувах", "вільнянськ", "гуляйпол", "оріхів", "степногір", "пологи", "петропіл",
        "дніпровк", "привільн", "зарічн", "новомиколаїв", "придніпров", "свистунов", "матвіївк",
        "кічкас", "хортиц", "космос", "шевчик", "бабурк", "бородін", "південн", "піски",
        "кушугум", "балабин", "малокатерин", "одарівк", "лисогірк", "біленьк", "роздол",
        "кружля", "підліта", "доліта", "гучно", "збит", "мінус", "в бік", "в сторону", "повз", "нова ціль"
    ];
    KEYWORDS.iter().any(|kw| low.contains(kw))
}

fn match_zone_in_text(low: &str) -> Option<(&'static str, &'static str)> {
    // User's immediate home zone (Pivdenny / Pisky / Kosmos / Balabyne / Kushuhum / Komunarskyi)
    const HOME_ZONE_KW: &[&str] = &[
        "південн", "пивденн", "южн", "піски", "пески", "космос", "космічн", "космическ", "заз",
        "комунарськ", "коммунарск", "балабин", "кушугум", "малокатерин", "олександрівськ", "вознесенівськ",
    ];
    if HOME_ZONE_KW.iter().any(|k| low.contains(k)) {
        return Some(("critical", "Запорожье • Південний / Космос"));
    }

    // City districts, direct vectors to Zaporizhzhia city, ballistic / urgent shelter
    const CRITICAL_CITY_KW: &[&str] = &[
        "хортиц", "бабурк", "кічкас", "кичкас", "шевчик", "шевченківськ", "бородін", "бородин",
        "осіпок", "осипенк", "дніпровськ", "заводськ", "правий берег", "правый берег",
        "лівий берег", "левый берег", "центр запоріж", "на запоріжжя", "в бік запоріжжя",
        "курс запоріжжя", "до запоріжжя", "над запоріжжям", "по запоріжжю",
        "в запоріжжі", "у запоріжжі", "на запорожье", "в сторону запорожья",
        "по запорожью", "над запорожьем", "над городом", "над містом", "в місто", "на місто",
        "матвіївк", "богатирівк", "лисогірк", "біленьк", "розумівк", "леваневськ", "леваневск",
        "баліст", "баллист", "іскандер", "искандер", "кинджал", "кинжал",
        "укритт", "укрыт", "приліт", "прилет", "прилёт", "вибух у запоріжж", "взрыв в запорож",
    ];
    if CRITICAL_CITY_KW.iter().any(|k| low.contains(k)) {
        return Some(("critical", "Запорожье (город)"));
    }

    const RECON_KW: &[&str] = &["розвід", "развед", "суперкам", "supercam", "зала", "zala", "орлан"];
    if RECON_KW.iter().any(|k| low.contains(k)) {
        return Some(("warning", "Область • разведчик"));
    }

    const OBLAST_KW: &[&str] = &[
        "област", "обл", "транзит", "повз", "мимо", "комишувах", "камышевах",
        "вільнянськ", "вольнянск", "гуляйпол", "оріхів", "орехов", "степногір",
        "пологи", "петропіл", "новомиколаїв", "дніпропетров", "дніпро", "днепр",
        "синельник", "нікополь", "никополь", "зарічн", "привільн",
        "мирн", "першотравн", "первомай", "второмай", "другомай",
    ];
    if OBLAST_KW.iter().any(|k| low.contains(k)) {
        return Some(("warning", "Запорожская обл. / транзит"));
    }

    if (low.contains("запоріж") || low.contains("запорож"))
        && (has_word_token(low, "каб", &["и", "ы", "а", "у", "ів", "ов"])
            || low.contains("реактив")
            || low.contains("ракет")
            || low.contains("шахед")
            || low.contains("вибух")
            || low.contains("взрыв"))
    {
        return Some(("critical", "Запорожье (город)"));
    }

    None
}

/// Deterministic local zone & severity classifier aware of reply-chain inheritance.
/// - All-clear ("відбій", "чисто", "мінус") is evaluated strictly on the newest update so old threat posts never block an all-clear.
/// - If the newest update is a short continuation ("Ще 2 тим же курсом", "Вже підлітає") without a district name,
///   its zone is inherited from the ancestor chain so critical city/home-zone threats are never downgraded to yellow!
pub fn classify_zone_and_severity_thread(
    current_body: &str,
    ancestor_text: &str,
    summary: &str,
) -> (&'static str, &'static str) {
    let focus_now = format!("{} {}", current_body, summary).to_lowercase();

    const NEW_ACTIVE_TARGET: &[&str] = &[
        "нова ціль", "новая цель", "ще летить", "еще летит", "ещё летит", "повторн",
        "новий пуск", "новый пуск", "підліт", "подлет", "подлёт", "в укриття", "в укрытие",
        "ще один", "ще 1", "ще 2", "ще 3", "ещё один", "еще один",
    ];
    const CLEAR_KW: &[&str] = &[
        "відбій", "отбой", "локаційно чисто", "локационно чисто", "небо чисте",
        "чисте небо", "чисто по", "дорозвідк", "доразведк", "загроз немає",
        "угроз нет", "мінус усі", "усі збито", "все сбиты", "вийшов за межі",
        "ушел из области", "ушёл из области", "по місту чисто", "в місті чисто",
        "мінус по цій", "минус по этой", "збито", "сбито", "сбит",
    ];
    let has_new_target = NEW_ACTIVE_TARGET.iter().any(|k| focus_now.contains(k));
    if CLEAR_KW.iter().any(|k| focus_now.contains(k)) && !has_new_target {
        return ("clear", "Отбой / чисто");
    }

    if let Some(hit) = match_zone_in_text(&focus_now) {
        return hit;
    }

    // Inherit zone from parent/root messages if the newest update omits the district
    if !ancestor_text.trim().is_empty() {
        let anc_low = ancestor_text.to_lowercase();
        if let Some(hit) = match_zone_in_text(&anc_low) {
            return hit;
        }
    }

    ("warning", "Запорожская обл. / транзит")
}

/// Calls local AI Edge Gallery (:8770) as zero-cost fallback classifier when Gemini key is absent/unavailable.
/// Respects foreground chat priority + llm_bg_sem and isolates context via session_id="bg_worker" + reset_session=true.
#[allow(dead_code)]
async fn classify_via_gallery_local(
    _client: &reqwest::Client,
    state: &Arc<AppState>,
    cfg: &crate::config::AppConfig,
    prompt: &str,
) -> Option<String> {
    // v53.219 + v53.221: When dedicated bg_llm_url is configured, SkyWatch runs ONLY on BG LLM
    // and NEVER touches Sophia's main Gallery GPU (on busy/timeout -> instant 0ms rule-based classifier).
    if let Some((bg_base, bg_model)) = cfg.dedicated_bg_llm() {
        let Ok(Ok(_bg_permit)) = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            state.llm_bg_sem.acquire(),
        )
        .await
        else {
            info!("[SkyWatch -> BG LLM] Queue busy — using instant rule-based classifier");
            return None;
        };
        let bg_url = format!("{}/v1/chat/completions", bg_base);
        let bg_body = crate::config::build_bg_qwen_payload(
            &bg_model,
            json!([{ "role": "user", "content": prompt }]),
            0.1,
            110,
        );
        info!("[SkyWatch -> BG LLM] POST {}", bg_url);
        match crate::config::apply_bearer_auth(
            state.http_lan.post(&bg_url),
            &cfg.bg_llm_api_key,
        )
            .json(&bg_body)
            .timeout(std::time::Duration::from_secs(45))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(val) = resp.json::<Value>().await {
                    if let Some(raw) = val.pointer("/choices/0/message/content").and_then(|v| v.as_str()) {
                        let clean = crate::config::strip_bg_thinking_tags(raw);
                        if !clean.is_empty() {
                            return Some(clean);
                        }
                    }
                    warn!("[SkyWatch -> BG LLM] Empty content — using instant rule-based classifier");
                } else {
                    warn!("[SkyWatch -> BG LLM] Invalid JSON — using instant rule-based classifier");
                }
            }
            Ok(resp) => {
                warn!("[SkyWatch -> BG LLM] HTTP {} — using instant rule-based classifier", resp.status());
            }
            Err(e) => {
                warn!("[SkyWatch -> BG LLM] Error/timeout ({}) — using instant rule-based classifier", e);
            }
        }
        return None;
    }

    let raw_url = cfg.gallery_llm_url.trim().trim_end_matches('/');
    if raw_url.is_empty() {
        return None;
    }

    // v53.187: Never touch local Gallery GPU (:8770) during active Telegram chat or 120s cooldown.
    // Returning None falls back immediately (0 ms) to deterministic rule-based zone/severity classifier
    // without evicting Sasha's hot KV cache (bg_worker) or queueing behind foreground rounds.
    let fg_busy = state.llm_foreground_count.load(std::sync::atomic::Ordering::Acquire) > 0;
    let since_chat = state.seconds_since_user_activity();
    if fg_busy || since_chat < 120 {
        info!(
            "[SkyWatch] Skipping local Gallery GPU (fg_busy={}, chat_cooldown={}s/120s) — using instant rule-based classifier",
            fg_busy, since_chat
        );
        return None;
    }
    let _bg_permit = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        state.llm_bg_sem.acquire(),
    )
    .await
    .ok()?
    .ok()?;

    let url = format!("{}/v1/chat/completions", raw_url);
    let model = if cfg.gallery_llm_model.trim().is_empty() {
        "default"
    } else {
        cfg.gallery_llm_model.trim()
    };
    let mut body = json!({
        "model": model,
        "session_id": "bg_worker",
        "ephemeral": true,
        "reset_session": true,
        "enable_thinking": false,
        "messages": [
            { "role": "user", "content": prompt }
        ],
        "temperature": 0.1,
        "max_tokens": 180
    });
    cfg.apply_gallery_params(&mut body, true);
    // v53.187: Wrap SkyWatch Gallery call in BackgroundLlmGuard so foreground TG chat can preempt it (<900ms).
    // If preempted by foreground chat, immediately yield to instant rule-based classifier (return None)
    // instead of retrying into an active chat session and wiping KV cache.
    let lan_client = state.http_lan.clone();
    for attempt in 0..1 {
        if state.llm_foreground_count.load(std::sync::atomic::Ordering::Acquire) > 0
            || state.seconds_since_user_activity() < 120
        {
            return None;
        }
        info!("[SkyWatch -> Gallery GPU] POST {} (attempt={})", url, attempt + 1);
        let _bg_guard = crate::state::BackgroundLlmGuard::enter(state.clone());
        let resp = match crate::config::apply_bearer_auth(
            lan_client.post(&url),
            &cfg.gallery_llm_api_key,
        )
            .json(&body)
            .timeout(std::time::Duration::from_secs(18))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => {
                drop(_bg_guard);
                if attempt == 0 && state.llm_foreground_count.load(std::sync::atomic::Ordering::Acquire) > 0 {
                    continue;
                }
                return None;
            }
        };
        if !resp.status().is_success() {
            drop(_bg_guard);
            if attempt == 0 && state.llm_foreground_count.load(std::sync::atomic::Ordering::Acquire) > 0 {
                continue;
            }
            return None;
        }
        let val: Value = match resp.json().await {
            Ok(v) => v,
            Err(_) => return None,
        };
        let finish_reason = val
            .pointer("/choices/0/finish_reason")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if finish_reason == "cancelled" && attempt == 0 {
            drop(_bg_guard);
            continue;
        }
        return val
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .map(strip_thought_tags);
    }
    None
}

/// Normalizes the Gemini Live model path for channel analysis (defaults to `models/gemini-4-live`,
/// which has Unlimited RPM / Unlimited RPD on AI Studio Live API vs 20 RPD on Flash Lite REST).
pub fn normalize_gemini_live_channel_model(configured: &str) -> String {
    let m = configured.trim();
    let base = if m.is_empty() { "gemini-4-live" } else { m };
    if base.starts_with("models/") {
        base.to_string()
    } else {
        format!("models/{}", base)
    }
}

/// Builds the Gemini 4 Live WebSocket setup payload.
/// v53.252: gemini-4-live is a native-audio Live model and rejects responseModalities: ["TEXT"] immediately.
/// Using responseModalities: ["AUDIO"] + functionDeclaration `report_threat` + `outputAudioTranscription`
/// makes gemini-4-live return structured JSON directly in `toolCall.functionCalls[0].args` on Unlimited quota.
pub(crate) fn build_gemini_live_threat_setup(model_path: &str) -> Value {
    json!({
        "setup": {
            "model": model_path,
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "temperature": 0.1
            },
            "outputAudioTranscription": {},
            "systemInstruction": {
                "parts": [{
                    "text": "Ты — строгий классификатор угроз ПВО для Запорожья. НИКОГДА не отвечай голосом — ВСЕГДА сразу вызывай функцию report_threat с точными аргументами (notify, severity, zone, summary) на русском языке. Не меняй указанный тип цели."
                }]
            },
            "tools": [{
                "functionDeclarations": [{
                    "name": "report_threat",
                    "description": "Report classified air-defense threat for Zaporizhzhia region as structured JSON.",
                    "parameters": {
                        "type": "OBJECT",
                        "properties": {
                            "notify": { "type": "BOOLEAN", "description": "true if relevant to Zaporizhzhia city/oblast, else false" },
                            "severity": { "type": "STRING", "description": "critical (city/districts), warning (oblast/transit), or clear (all-clear/minus)" },
                            "zone": { "type": "STRING", "description": "Short district/city/area name in Russian" },
                            "summary": { "type": "STRING", "description": "1 concise Russian sentence with exact weapon type and direction" }
                        },
                        "required": ["notify", "severity", "zone", "summary"]
                    }
                }]
            }]
        }
    })
}

/// Extracts structured JSON from a Gemini Live WS frame (prefers `toolCall.functionCalls[0].args`,
/// falls back to `modelTurn.parts[].text` or `outputTranscription.text`).
pub(crate) fn extract_gemini_live_threat_frame(v: &Value) -> (Option<String>, Option<String>, bool) {
    if let Some(calls) = v.pointer("/toolCall/functionCalls").and_then(|c| c.as_array()) {
        for call in calls {
            if let Some(args) = call.get("args") {
                if let Ok(s) = serde_json::to_string(args) {
                    return (Some(s), None, true);
                }
            }
        }
    }
    let mut text_chunk = String::new();
    let mut turn_done = false;
    if let Some(sc) = v.get("serverContent") {
        if let Some(parts) = sc.pointer("/modelTurn/parts").and_then(|p| p.as_array()) {
            for part in parts {
                if part.get("thought").and_then(|b| b.as_bool()).unwrap_or(false) {
                    continue;
                }
                if let Some(t) = part.get("text").and_then(|s| s.as_str()) {
                    text_chunk.push_str(t);
                }
            }
        }
        if let Some(tr) = sc.pointer("/outputTranscription/text").and_then(|s| s.as_str()) {
            text_chunk.push_str(tr);
        }
        if sc.get("turnComplete").and_then(|b| b.as_bool()).unwrap_or(false) {
            turn_done = true;
        }
    }
    let chunk_opt = if text_chunk.is_empty() { None } else { Some(text_chunk) };
    (None, chunk_opt, turn_done)
}

/// One-shot threat classification via Gemini 4 Live WebSocket (`BidiGenerateContent`, `AUDIO` + `toolCall`).
/// Uses the Unlimited RPM/RPD Live API quota instead of the 20 RPD Flash Lite REST limit.
#[allow(dead_code)]
async fn classify_via_gemini_live_text(api_key: &str, model_cfg: &str, prompt: &str) -> Option<String> {
    let key = api_key.trim();
    if key.is_empty() {
        return None;
    }
    let model_path = normalize_gemini_live_channel_model(model_cfg);
    let ws_url = format!(
        "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={}",
        key
    );

    let fut = async move {
        let (ws_stream, _) = match connect_async(&ws_url).await {
            Ok(pair) => pair,
            Err(e) => {
                warn!("[SkyWatch -> Gemini Live] WS connect error: {}", e);
                return None;
            }
        };
        let (mut ws_sink, mut ws_source) = ws_stream.split();

        let setup_msg = build_gemini_live_threat_setup(&model_path);
        if let Err(e) = ws_sink.send(WsMessage::Text(setup_msg.to_string().into())).await {
            warn!("[SkyWatch -> Gemini Live] WS setup send error: {}", e);
            return None;
        }

        // Wait for setupComplete
        let mut setup_ok = false;
        while let Some(item) = ws_source.next().await {
            let msg = match item {
                Ok(m) => m,
                Err(e) => {
                    warn!("[SkyWatch -> Gemini Live] WS setup read error: {}", e);
                    return None;
                }
            };
            let txt = match msg {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Binary(b) => String::from_utf8_lossy(&b).to_string(),
                WsMessage::Close(frame) => {
                    warn!("[SkyWatch -> Gemini Live] WS closed during setup: {:?}", frame);
                    return None;
                }
                _ => continue,
            };
            if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                if v.get("setupComplete").is_some() {
                    setup_ok = true;
                    break;
                }
            }
        }
        if !setup_ok {
            return None;
        }

        let turn_msg = json!({
            "clientContent": {
                "turns": [{
                    "role": "user",
                    "parts": [{ "text": format!("{}

Вызови функцию report_threat немедленно.", prompt) }]
                }],
                "turnComplete": true
            }
        });
        ws_sink.send(WsMessage::Text(turn_msg.to_string().into())).await.ok()?;

        let mut acc = String::new();
        while let Some(item) = ws_source.next().await {
            let msg = match item {
                Ok(m) => m,
                Err(e) => {
                    warn!("[SkyWatch -> Gemini Live] WS read error: {}", e);
                    break;
                }
            };
            let txt = match msg {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Binary(b) => String::from_utf8_lossy(&b).to_string(),
                WsMessage::Close(frame) => {
                    warn!("[SkyWatch -> Gemini Live] WS closed during turn: {:?}", frame);
                    break;
                }
                _ => continue,
            };
            if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                let (tool_json, text_chunk, done) = extract_gemini_live_threat_frame(&v);
                if let Some(tj) = tool_json {
                    let _ = ws_sink.close().await;
                    return Some(tj);
                }
                if let Some(tc) = text_chunk {
                    acc.push_str(&tc);
                }
                if done {
                    break;
                }
            }
        }
        let _ = ws_sink.close().await;
        let out = acc.trim().to_string();
        if out.is_empty() { None } else { Some(out) }
    };

    match tokio::time::timeout(std::time::Duration::from_secs(16), fut).await {
        Ok(res) => res,
        Err(_) => {
            warn!("[SkyWatch -> Gemini 4 Live] WebSocket timeout (16s)");
            None
        }
    }
}

/// Builds a compact, zero-noise prompt optimized for local 4096-token models.
/// Caps ancestor context to <= 2 concise sanitized snippets + current post (~300–450 tokens total).
pub fn build_local_4k_threat_prompt(region: &str, thread: &ResolvedThread) -> String {
    let all_types = detect_all_threat_types(&thread.current_body);
    let weapon_line = if all_types.len() > 1 {
        let labels: Vec<&str> = all_types.iter().map(|(_, l)| *l).collect();
        format!("Цели (ВСЕ обязательно перечисли): {}", labels.join(", "))
    } else {
        match thread.threat_type {
            Some((_, label)) => format!("Цель (точно): {}", label),
            None => "Цель: не указана (пиши «воздушная цель», НЕ выдумывай тип)".to_string(),
        }
    };
    // v2.16.0: Keep authentic Ukrainian toponyms/text (Supertonic 3 speaks native <uk> in Sophia's voice),
    // only cleaning channel slang and HTML entities before Gemma.
    let cur = truncate_chars(
        &normalize_threat_text_uk_tts(&sanitize_channel_text(&thread.current_body)),
        260,
    );
    let mut ctx_parts: Vec<String> = thread
        .ancestor_text
        .split(" | ")
        .map(|s| normalize_threat_text_uk_tts(&sanitize_channel_text(s)))
        .filter(|s| !s.is_empty())
        .collect();
    if ctx_parts.len() > 2 {
        let first = ctx_parts.remove(0);
        let last = ctx_parts.pop().unwrap();
        ctx_parts = vec![first, last];
    }
    let ctx_compact: String = ctx_parts
        .into_iter()
        .map(|s| truncate_chars(&s, 160))
        .collect::<Vec<_>>()
        .join(" -> ");

    // Compact static prefix in Ukrainian — preserves exact local village & district names without translation distortion.
    let static_prefix = format!(
        "Фільтр ППО ({}).\nТІЛЬКИ JSON: {{\"notify\":true/false,\"severity\":\"critical\"|\"warning\"|\"clear\",\"zone\":\"ТІЛЬКИ місто або район українською\",\"summary\":\"1 коротка фраза українською для голосу\"}}.\ncritical=м.Запоріжжя/райони/КАБ/балістика на місто; warning=область/транзит/розвідник; clear=відбій/чисто/мінус; notify=false=реклама/інші області. У zone пиши ТІЛЬКИ географію (НЕ пиши КАБ/БПЛА/ракета у zone). Зберігай точні українські назви сіл і районів (Розумівка, Леваневського тощо) без слів «Оченята»/«Сучка».",
        truncate_chars(region, 70)
    );
    if ctx_compact.is_empty() {
        format!("{}\n{}\nПост: {}", static_prefix, weapon_line, cur)
    } else {
        format!("{}\n{}\nКонтекст: {}\nПост: {}", static_prefix, weapon_line, ctx_compact, cur)
    }
}

/// Hard weapon-type lock after LLM classification:
/// - If thread has a deterministic weapon type, the LLM can NEVER substitute a conflicting weapon type.
/// - If thread has NO weapon type, the LLM can NEVER hallucinate a specific weapon (like "КАБ" or "Крылатая ракета").
pub fn enforce_summary_weapon_lock(
    summary: &str,
    final_sev: &str,
    thread: &ResolvedThread,
) -> (String, &'static str, &'static str) {
    let trimmed = summary.trim();
    match thread.threat_type {
        Some((expected_kind, expected_label)) => {
            if final_sev == "clear" {
                return (trimmed.to_string(), expected_kind, expected_label);
            }
            let body_types = detect_all_threat_types(&thread.current_body);
            if body_types.len() > 1 {
                let sum_types = detect_all_threat_types(trimmed);
                let missing_any = body_types
                    .iter()
                    .any(|(bk, _)| !sum_types.iter().any(|(sk, _)| sk == bk));
                if missing_any {
                    let full_norm = truncate_chars(
                        &normalize_threat_text_ru_tts(&sanitize_channel_text(&thread.current_body)),
                        200,
                    );
                    return (full_norm, expected_kind, expected_label);
                }
                return (trimmed.to_string(), expected_kind, expected_label);
            }
            match detect_explicit_threat_type(trimmed) {
                None => (
                    format!("{}: {}", expected_label, trimmed),
                    expected_kind,
                    expected_label,
                ),
                Some((detected_kind, _)) if detected_kind == expected_kind => {
                    (trimmed.to_string(), expected_kind, expected_label)
                }
                Some(_) => {
                    // LLM substituted a conflicting weapon type — override cleanly using the verified post text
                    let fallback_body = truncate_chars(&normalize_threat_text_ru_tts(&sanitize_channel_text(&thread.current_body)), 160);
                    let safe_summary = if detect_explicit_threat_type(&fallback_body).is_some() {
                        format!("{}: {}", expected_label, fallback_body)
                    } else {
                        format!("{} — {}", expected_label, fallback_body)
                    };
                    (safe_summary, expected_kind, expected_label)
                }
            }
        }
        None => {
            if final_sev == "clear" {
                return (trimmed.to_string(), "air_target", "Воздушная цель");
            }
            if detect_explicit_threat_type(trimmed).is_some() {
                // LLM invented a specific weapon type that was never in the channel thread
                let fallback_body = truncate_chars(&normalize_threat_text_ru_tts(&sanitize_channel_text(&thread.current_body)), 160);
                (
                    format!("Воздушная цель: {}", fallback_body),
                    "air_target",
                    "Воздушная цель",
                )
            } else {
                (trimmed.to_string(), "air_target", "Воздушная цель")
            }
        }
    }
}

/// Uses Gemini Flash Lite and/or local 4K-optimized LLM (controlled by `tg_channel_llm_mode`: "auto"|"local"|"cloud")
/// + deterministic thread-aware zone/weapon lock to classify a post into critical (red), warning (yellow), or clear (green).
async fn classify_threat_post(
    _client: &reqwest::Client,
    state: &Arc<AppState>,
    post: &ChannelPost,
    thread: &ResolvedThread,
) -> Option<ClassifiedThreat> {
    let cfg = state.config.read().await.clone();
    let region = if cfg.tg_channel_region_filter.trim().is_empty() {
        "Запоріжжя (Південний/Піски) та Запорізька область".to_string()
    } else {
        cfg.tg_channel_region_filter.trim().to_string()
    };

    let llm_mode = match cfg.tg_channel_llm_mode.trim().to_lowercase().as_str() {
        "local" => "local",
        "cloud" => "cloud",
        _ => "auto",
    };

    let weapon_hint = match thread.threat_type {
        Some((_, label)) => format!(
            "ТОЧНЫЙ ТИП ЦЕЛИ ПО ЦЕПОЧКЕ ОТВЕТОВ: «{}».\n\
             СТРОГОЕ ПРАВИЛО: в поле summary ОБЯЗАТЕЛЬНО укажи именно «{}» (не путай КАБ, Шахед/БПЛА, Реактивный Шахед, РСЗВ и ракету; если в последнем обновлении написано только «підлітає»/«ще 2»/«курс той же»/«мінус» — это относится именно к «{}»!).",
            label, label, label
        ),
        None => "Если тип цели явно не указан в цепочке — пиши просто «воздушная цель», НЕ выдумывай «КАБ» или «ракету».".to_string(),
    };

    let cloud_prompt = format!(
        "Ты умный фильтр «Дежурный по небу» из мониторингового Telegram-канала @{}.\n\
         Локация пользователя: {}.\n\
         Цепочка сообщений канала (от начала ветки к последнему обновлению):\n\"{}\"\n\n\
         {}\n\n\
         Верни СТРОГО JSON вида {{\"notify\": true/false, \"severity\": \"critical\"|\"warning\"|\"clear\", \"zone\": \"...\", \"summary\": \"...\"}}:\n\
         - notify = true если ПОСЛЕДНЕЕ обновление сообщает об АКТУАЛЬНОЙ угрозе прямо сейчас ИЛИ об отбое/«локаційно чисто»/«дорозвідка»/«мінус» для Запорожья/области.\n\
         - notify = false если это реклама, сбор донатов, мем, статистика за прошлую ночь, политическая новость, обсуждение или угроза далеко в другом конце страны (Львов/Одесса/Киев), не касающаяся Запорожья.\n\
         - severity:\n\
           * \"critical\" — прямая угроза городу Запорожье или его районам (Південний/Піски, Космос, Комунарський, Хортицкий, Правый берег, Центр, Шевченковский, Кушугум, Балабино и т.д.), либо баллистика / КАБ / РСЗВ на город / призыв в укрытие.\n\
           * \"warning\" — угроза по Запорожской области, транзит мимо города, БПЛА-разведчик, соседние районы (Вольнянск, Камышеваха, Орехов, Гуляйполе, Днепр и т.д.).\n\
           * \"clear\" — отбой тревоги, «чисто», «локаційно чисто», «дорозвідка», цель сбита («мінус») или ушла.\n\
         - ВАЖНО ПО ТЕРМИНАМ: слово «реактивний» / «реактивні» означает РЕАКТИВНЫЙ ШАХЕД (БПЛА), а НЕ ракету, если прямо не написано «ракета»/«балістика»/«Іскандер»/«Калібр»/«РСЗВ».\n\
         - zone: короткая зона (например «Запорожье • Південний», «Запорожье (город)», «Область / транзит», «Отбой / чисто»).\n\
         - summary: 1–2 очень короткие, чёткие фразы по-русски (ОБЯЗАТЕЛЬНО: тип цели из цепочки + что происходит именно в АКТУАЛЬНОМ ОБНОВЛЕНИИ, где и куда).",
        post.channel, region, thread.chain_text, weapon_hint
    );

    // v2.9.0 All-Local: always classify via local Gemma E4B (:8770) at CriticalAlert priority
    let _ = (&llm_mode, &cloud_prompt);
    let compact_prompt = build_local_4k_threat_prompt(&region, thread);
    let raw_opt: Option<String> = crate::llm_router::chat_local_text(
        state,
        crate::llm_router::LlmPriority::CriticalAlert,
        "skywatch_alert",
        true,
        "Ты — классификатор угроз ПВО. Отвечай строго валидным JSON без пояснений.",
        &compact_prompt,
        180,
        0.1,
        25,
    )
    .await
    .ok();

    if let Some(raw) = raw_opt {
        let cleaned = raw
            .trim()
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim();
        let json_slice = if let (Some(a), Some(b)) = (cleaned.find('{'), cleaned.rfind('}')) {
            if b >= a { &cleaned[a..=b] } else { cleaned }
        } else {
            cleaned
        };
        if let Ok(parsed) = serde_json::from_str::<Value>(json_slice) {
            let notify = parsed.get("notify").and_then(|v| v.as_bool()).unwrap_or(false);
            if !notify {
                return None;
            }
            let summary_raw = parsed
                .get("summary")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if summary_raw.is_empty() {
                return None;
            }
            let llm_sev = parsed
                .get("severity")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let llm_zone = parsed
                .get("zone")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();

            let (rule_sev, rule_zone) = classify_zone_and_severity_thread(
                &thread.current_body,
                &thread.ancestor_text,
                &summary_raw,
            );
            // Deterministic safety override: never downgrade direct city/home-zone threat to warning
            let final_sev = if rule_sev == "critical" {
                "critical".to_string()
            } else if rule_sev == "clear" && llm_sev != "critical" {
                "clear".to_string()
            } else if matches!(llm_sev.as_str(), "critical" | "warning" | "clear") {
                llm_sev.clone()
            } else {
                rule_sev.to_string()
            };
            let llm_zone_low = llm_zone.to_lowercase();
            let zone_has_weapon = [
                "каб", "фаб", "уаб", "бпла", "шахед", "дрон", "ракет", "фпв", "fpv",
                "рсзв", "рсзо", "молния", "су-34", "сучк", "авиабомб", "баллист",
            ]
            .iter()
            .any(|w| llm_zone_low.contains(w));
            let final_zone = if !llm_zone.is_empty() && !zone_has_weapon && final_sev == llm_sev {
                llm_zone
            } else {
                rule_zone.to_string()
            };

            let (summary, threat_kind, threat_label) =
                enforce_summary_weapon_lock(&summary_raw, &final_sev, thread);

            let summary = normalize_threat_text_uk_tts(&decode_entities(&summary))
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            return Some(ClassifiedThreat {
                severity: final_sev,
                zone: final_zone,
                summary,
                threat_kind: threat_kind.to_string(),
                threat_label: threat_label.to_string(),
                threat_count: thread.count,
            });
        }
    }

    // 3. Offline local rule-based fallback if selected LLM backend is unreachable
    let (rule_sev, rule_zone) = classify_zone_and_severity_thread(
        &thread.current_body,
        &thread.ancestor_text,
        "",
    );
    let short: String = thread.current_body.chars().take(150).collect();
    if short.trim().is_empty() {
        return None;
    }
    let (threat_kind, threat_label) = thread
        .threat_type
        .unwrap_or(("air_target", "Воздушная цель"));
    let summary = if rule_sev != "clear"
        && thread.threat_type.is_some()
        && detect_explicit_threat_type(&short).is_none()
    {
        format!("{}: {}", threat_label, short)
    } else {
        short
    };
    Some(ClassifiedThreat {
        severity: rule_sev.to_string(),
        zone: rule_zone.to_string(),
        summary,
        threat_kind: threat_kind.to_string(),
        threat_label: threat_label.to_string(),
        threat_count: thread.count,
    })
}

/// Dispatches tiered Sky-Watch alerts by severity:
/// - "critical" (Red): urgent voice alert + red AiKoder emotion + full PVO animation & red bubble on sophia-pet
/// - "warning" (Yellow): calm yellow bubble/badge on sophia-pet + log, NO panic voice spam
/// - "clear" (Green): calm all-clear green bubble + auto-reset of active alert state
/// Deterministically translates common Ukrainian Zaporizhzhia / air-raid channel terms &
/// abbreviations into clean spoken Russian so both local Silero v5 RU TTS and cloud Gemini Live
/// pronounce threat alerts naturally without stumbling on Ukrainian characters or acronyms.
const ZAPORIZHZHIA_TOPONYMS_JSON: &str = include_str!("data/zaporizhzhia_toponyms_uk_ru.json");

fn replace_word_case_insensitive(text: &str, needle_low: &str, replacement: &str) -> String {
    if needle_low.is_empty() || text.is_empty() {
        return text.to_string();
    }
    let text_chars: Vec<char> = text.chars().collect();
    let low_chars: Vec<char> = text_chars.iter().flat_map(|c| c.to_lowercase()).collect();
    // Fast path when 1:1 char-to-lowercase mapping holds (standard Cyrillic/Latin)
    if low_chars.len() != text_chars.len() {
        return text.to_string();
    }
    let needle_chars: Vec<char> = needle_low.chars().collect();
    let nlen = needle_chars.len();
    if nlen == 0 || nlen > text_chars.len() {
        return text.to_string();
    }

    let is_word_char = |c: char| c.is_alphanumeric() || c == '\'' || c == '-';
    let mut out = String::with_capacity(text.len() + 16);
    let mut i = 0usize;
    let mut matched_any = false;
    while i < text_chars.len() {
        if i + nlen <= text_chars.len() && low_chars[i..i + nlen] == needle_chars[..] {
            let left_ok = i == 0 || !is_word_char(text_chars[i - 1]);
            let right_ok = i + nlen == text_chars.len() || !is_word_char(text_chars[i + nlen]);
            if left_ok && right_ok {
                matched_any = true;
                // Preserve lowercase if the original token started with lowercase and replacement isn't multi-word proper phrase
                let orig_upper = text_chars[i].is_uppercase();
                if !orig_upper && !replacement.starts_with("посёлок ") && !replacement.starts_with("посёлка ") && !replacement.starts_with("посёлку ") && !replacement.starts_with("посёлке ") {
                    let mut rc = replacement.chars();
                    if let Some(first) = rc.next() {
                        for lc in first.to_lowercase() {
                            out.push(lc);
                        }
                        out.push_str(rc.as_str());
                    }
                } else {
                    out.push_str(replacement);
                }
                i += nlen;
                continue;
            }
        }
        out.push(text_chars[i]);
        i += 1;
    }
    if matched_any { out } else { text.to_string() }
}

fn expand_uk_ru_inflections(uk: &str, ru: &str, out: &mut Vec<(String, String)>) {
    let uk_norm = uk.replace('’', "'").replace('ʼ', "'").trim().to_string();
    let ru_norm = ru.trim().to_string();
    if uk_norm.is_empty() || ru_norm.is_empty() {
        return;
    }
    let uk_low = uk_norm.to_lowercase();
    out.push((uk_low.clone(), ru_norm.clone()));

    // Multi-word special inflections (e.g. "Нижня Хортиця" -> "Нижняя Хортица")
    if let Some((u1, u2)) = uk_low.split_once(' ') {
        if let Some((r1, r2)) = ru_norm.split_once(' ') {
            if u1 == "нижня" && r1.eq_ignore_ascii_case("Нижняя") && u2.ends_with('я') && r2.ends_with('а') {
                let u2s = &u2[..u2.len() - 'я'.len_utf8()];
                let r2s = &r2[..r2.len() - 'а'.len_utf8()];
                out.push((format!("нижньої {}і", u2s), format!("Нижней {}ы", r2s)));
                out.push((format!("нижній {}і", u2s), format!("Нижней {}е", r2s)));
                out.push((format!("нижню {}ю", u2s), format!("Нижнюю {}у", r2s)));
            } else if u1 == "верхня" && r1.eq_ignore_ascii_case("Верхняя") && u2.ends_with('я') && r2.ends_with('а') {
                let u2s = &u2[..u2.len() - 'я'.len_utf8()];
                let r2s = &r2[..r2.len() - 'а'.len_utf8()];
                out.push((format!("верхньої {}і", u2s), format!("Верхней {}ы", r2s)));
                out.push((format!("верхній {}і", u2s), format!("Верхней {}е", r2s)));
                out.push((format!("верхню {}ю", u2s), format!("Верхнюю {}у", r2s)));
            }
        }
        return;
    }

    // Single-word automatic Ukrainian -> Russian case expansion
    if let (Some(us), Some(rs)) = (uk_low.strip_suffix("ка"), ru_norm.strip_suffix("ка")) {
        out.push((format!("{}ки", us), format!("{}ки", rs)));
        out.push((format!("{}ці", us), format!("{}ке", rs)));
        out.push((format!("{}ку", us), format!("{}ку", rs)));
        out.push((format!("{}кою", us), format!("{}кой", rs)));
    } else if let (Some(us), Some(rs)) = (uk_low.strip_suffix("ха"), ru_norm.strip_suffix("ха")) {
        out.push((format!("{}хи", us), format!("{}хи", rs)));
        out.push((format!("{}сі", us), format!("{}хе", rs)));
        out.push((format!("{}ху", us), format!("{}ху", rs)));
        out.push((format!("{}хою", us), format!("{}хой", rs)));
    } else if let (Some(us), Some(rs)) = (uk_low.strip_suffix("га"), ru_norm.strip_suffix("га")) {
        out.push((format!("{}ги", us), format!("{}ги", rs)));
        out.push((format!("{}зі", us), format!("{}ге", rs)));
        out.push((format!("{}гу", us), format!("{}гу", rs)));
    } else if let (Some(us), Some(rs)) = (uk_low.strip_suffix("ське"), ru_norm.strip_suffix("ское")) {
        out.push((format!("{}ського", us), format!("{}ского", rs)));
        out.push((format!("{}ському", us), format!("{}скому", rs)));
        out.push((format!("{}ськім", us), format!("{}ском", rs)));
    } else if let (Some(us), Some(rs)) = (uk_low.strip_suffix("цьке"), ru_norm.strip_suffix("цкое")) {
        out.push((format!("{}цького", us), format!("{}цкого", rs)));
        out.push((format!("{}цькому", us), format!("{}цкому", rs)));
    } else if let Some(us) = uk_low.strip_suffix("не") {
        if let Some(rs) = ru_norm.strip_suffix("ное") {
            out.push((format!("{}ного", us), format!("{}ного", rs)));
            out.push((format!("{}ному", us), format!("{}ному", rs)));
            out.push((format!("{}нім", us), format!("{}ном", rs)));
        } else if ru_norm.ends_with("но") {
            // Indeclinable Russian -о villages (Балабино): Ukrainian oblique -> Russian Балабино
            out.push((format!("{}ного", us), ru_norm.clone()));
            out.push((format!("{}ному", us), ru_norm.clone()));
            out.push((format!("{}нім", us), ru_norm.clone()));
        }
    } else if let (Some(us), Some(rs)) = (uk_low.strip_suffix("ий"), ru_norm.strip_suffix("ый")) {
        out.push((format!("{}ого", us), format!("{}ого", rs)));
        out.push((format!("{}ому", us), format!("{}ому", rs)));
        out.push((format!("{}им", us), format!("{}ым", rs)));
    } else if let (Some(us), Some(rs)) = (uk_low.strip_suffix("ий"), ru_norm.strip_suffix("ий")) {
        out.push((format!("{}ого", us), format!("{}ого", rs)));
        out.push((format!("{}ому", us), format!("{}ому", rs)));
        out.push((format!("{}им", us), format!("{}им", rs)));
    } else if let (Some(us), Some(rs)) = (uk_low.strip_suffix("ів"), ru_norm.strip_suffix("ов")) {
        // e.g. Острів -> Остров, Оріхів -> Орехов
        out.push((format!("{}ова", us), format!("{}ова", rs)));
        out.push((format!("{}ові", us), format!("{}ове", rs)));
        out.push((format!("{}ову", us), format!("{}ову", rs)));
        out.push((format!("{}овом", us), format!("{}овом", rs)));
    } else if let (Some(us), Some(rs)) = (uk_low.strip_suffix("ки"), ru_norm.strip_suffix("ки")) {
        // e.g. Піски -> Пески
        out.push((format!("{}ків", us), format!("{}ков", rs)));
        out.push((format!("{}ках", us), format!("{}ках", rs)));
        out.push((format!("{}кам", us), format!("{}кам", rs)));
    }
}

fn builtin_zaporizhzhia_toponyms() -> &'static Vec<(String, String)> {
    static TABLE: OnceLock<Vec<(String, String)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut expanded: Vec<(String, String)> = Vec::new();
        if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(ZAPORIZHZHIA_TOPONYMS_JSON) {
            for (uk, ru) in map {
                expand_uk_ru_inflections(&uk, &ru, &mut expanded);
            }
        }
        // Sort longest-first so multi-word and longer inflections match before shorter stems
        expanded.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
        expanded.dedup_by(|a, b| a.0 == b.0);
        expanded
    })
}

/// Cleans Ukrainian Sky-Watch channel text for native Ukrainian (<uk>) Supertonic 3 TTS:
/// decodes HTML entities, removes channel slang («Оченята», «Сучка» -> «Су-34»),
/// normalizes «Старе Південне» -> «селище Південне», and preserves authentic Ukrainian toponyms.
pub fn normalize_threat_text_uk_tts(input: &str) -> String {
    let mut s = decode_entities(input).replace('’', "'").replace('ʼ', "'");
    const UK_PAIRS: &[(&str, &str)] = &[
        ("Оченята,", ""),
        ("оченята,", ""),
        ("Оченята!", ""),
        ("оченята!", ""),
        ("Оченята", ""),
        ("оченята", ""),
        ("ще одна СУчка", "ще один Су-34"),
        ("ще одна сучка", "ще один Су-34"),
        ("Ще одна Сучка", "Ще один Су-34"),
        ("Ще одна сучка", "Ще один Су-34"),
        ("СУчка", "Су-34"),
        ("Сучка", "Су-34"),
        ("сучка", "Су-34"),
        ("сучки", "Су-34"),
        ("Старе Південне", "селище Південне"),
        ("Старого Південного", "селища Південне"),
        ("Старому Південному", "селищу Південне"),
        ("Старому Південнім", "селищі Південне"),
        ("Старое Южное", "селище Південне"),
        ("FPV", "еф-пі-ві"),
        ("fpv", "еф-пі-ві"),
    ];
    for (src, dst) in UK_PAIRS {
        if s.contains(src) {
            s = s.replace(src, dst);
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn normalize_threat_text_ru_tts(input: &str) -> String {
    let mut s = input.replace('’', "'").replace('ʼ', "'");
    // 1. User hot-reloaded overrides (/sdcard/SophiaHub/toponyms_ru.json) — highest priority
    for (src, dst) in load_external_toponyms() {
        let src_low = src.replace('’', "'").replace('ʼ', "'").to_lowercase();
        s = replace_word_case_insensitive(&s, &src_low, &dst);
    }
    // 2. Built-in Zaporizhzhia Oblast + border settlements dictionary (675+ settlements + oblique cases)
    for (src_low, dst) in builtin_zaporizhzhia_toponyms() {
        s = replace_word_case_insensitive(&s, src_low, dst);
    }
    const PAIRS: &[(&str, &str)] = &[
        ("Запорізької області", "Запорожской области"),
        ("Запорізькій області", "Запорожской области"),
        ("Запорізьку область", "Запорожскую область"),
        ("Запорізька область", "Запорожская область"),
        ("Запоріжжя", "Запорожье"),
        ("Запоріжжю", "Запорожью"),
        ("Запоріжжі", "Запорожье"),
        ("Старе Південне", "посёлок Южный"),
        ("Старого Південного", "посёлка Южный"),
        ("Старому Південному", "посёлку Южный"),
        ("Старому Південнім", "посёлке Южный"),
        ("Старое Южное", "посёлок Южный"),
        ("Південний", "Южный"),
        ("південний", "южный"),
        ("Південного", "Южного"),
        ("Південному", "Южному"),
        ("Піски", "Пески"),
        ("Пісків", "Песков"),
        ("Балабине", "Балабино"),
        ("Розумівка", "Розумовка"),
        ("Розумівки", "Розумовки"),
        ("Розумівці", "Розумовке"),
        ("Розумівку", "Розумовку"),
        ("Розумивка", "Розумовка"),
        ("Розумивки", "Розумовки"),
        ("Рощумівка", "Розумовка"),
        ("Рощумівки", "Розумовки"),
        ("Рощумивка", "Розумовка"),
        ("Рощумивки", "Розумовки"),
        ("Рощумивке", "Розумовке"),
        ("Леваневського", "Леваневского"),
        ("Леваневському", "Леваневскому"),
        ("Леваневський", "Леваневский"),
        ("Леваневське", "Леваневское"),
        ("Леванского", "Леваневского"),
        ("Леванскому", "Леваневскому"),
        ("Леванский", "Леваневский"),
        ("Леванское", "Леваневское"),
        ("Дослідну", "Опытную"),
        ("Дослідна", "Опытная"),
        ("Космічний", "Космический"),
        ("Хортицький", "Хортицкий"),
        ("Шевченківський", "Шевченковский"),
        ("Вознесенівський", "Вознесеновский"),
        ("Олександрівський", "Александровский"),
        ("Заводський", "Заводской"),
        ("Дніпровський", "Днепровский"),
        ("Вільнянськ", "Вольнянск"),
        ("Комишуваха", "Комышеваха"),
        ("Степногірськ", "Степногорск"),
        ("Малокатеринівка", "Малокатериновка"),
        ("Першотравневого", "посёлка Первомайский"),
        ("Першотравневому", "посёлку Первомайский"),
        ("Першотравневім", "посёлке Первомайский"),
        ("Першотравневе", "посёлок Первомайский"),
        ("Первомайського", "посёлка Первомайский"),
        ("Первомайському", "посёлку Первомайский"),
        ("Первомайський", "посёлок Первомайский"),
        ("Первомайське", "посёлок Первомайский"),
        ("Второмайського", "посёлка Второмайский"),
        ("Второмайському", "посёлку Второмайский"),
        ("Второмайський", "посёлок Второмайский"),
        ("Второмайське", "посёлок Второмайский"),
        ("Мирного", "посёлка Мирный"),
        ("Мирному", "посёлку Мирный"),
        ("Мирнім", "посёлке Мирный"),
        ("Мирне", "посёлок Мирный"),
        ("Оченята,", ""),
        ("оченята,", ""),
        ("Оченята!", ""),
        ("оченята!", ""),
        ("Оченята", ""),
        ("оченята", ""),
        ("ще одна СУчка", "ещё один Су-34"),
        ("ще одна сучка", "ещё один Су-34"),
        ("Ще одна Сучка", "Ещё один Су-34"),
        ("Ще одна сучка", "Ещё один Су-34"),
        ("СУчка", "Су-34"),
        ("Сучка", "Су-34"),
        ("сучка", "Су-34"),
        ("сучки", "Су-34"),
        ("з Ростовщини", "из Ростовской области"),
        ("з Донеччини", "из Донецкой области"),
        ("з Херсонщини", "из Херсонской области"),
        ("з Харківщини", "из Харьковской области"),
        ("пре на", "движется на"),
        ("рушить на пускові під", "идёт на пусковые рубежи под"),
        ("рушить на пускові", "идёт на пусковые рубежи"),
        ("максимальна увага по КАБ", "максимальная угроза авиабомб"),
        ("та район", "и район"),
        ("ще один", "ещё один"),
        ("ще одна", "ещё одна"),
        ("у напрямку", "в направлении"),
        ("в напрямку", "в направлении"),
        ("напрямок", "направление"),
        ("Далі на", "Далее на"),
        ("далі на", "далее на"),
        ("локаційно чисто", "локационно чисто"),
        ("відбій", "отбой"),
        ("Відбій", "Отбой"),
        ("тривога", "тревога"),
        ("Тривога", "Тревога"),
        ("загроза", "угроза"),
        ("Загроза", "Угроза"),
        ("вибухи", "взрывы"),
        ("вибух", "взрыв"),
        ("Шахеди", "Шахеды"),
        ("Шахедів", "Шахедов"),
        ("шахеди", "шахеды"),
        ("шахедів", "шахедов"),
        (" та ", " и "),
        ("північ", "север"),
        ("південь", "юг"),
        ("схід", "восток"),
        ("захід", "запад"),
        ("БПЛА", "беспилотник"),
        ("КАБи", "авиабомбы"),
        ("КАБ", "авиабомба"),
        ("ППО", "ПВО"),
        ("РСЗВ", "РСЗО"),
        ("р-н", "район"),
        ("н.п.", "населённый пункт"),
        // Expanded Zaporizhzhia districts & landmarks
        ("Комунарський", "Коммунарский"),
        ("Комунарському", "Коммунарском"),
        ("Бородинський", "Бородинский"),
        ("Осипенківський", "Осипенковский"),
        ("Павло-Кічкас", "Павло-Кичкас"),
        ("Зелений Яр", "Зелёный Яр"),
        ("Правий берег", "Правый берег"),
        ("Правого берега", "Правого берега"),
        ("Лівий берег", "Левый берег"),
        ("Лівого берега", "Левого берега"),
        ("Набережна", "Набережная"),
        ("Хортиця", "Хортица"),
        ("Хортиці", "Хортице"),
        ("Дніпрогес", "Днепрогэс"),
        ("ДніпроГЕС", "Днепрогэс"),
        ("Оріхів", "Орехов"),
        ("Оріхова", "Орехова"),
        ("Оріхову", "Орехову"),
        ("Оріхові", "Орехове"),
        ("Військове містечко", "Военный городок"),
        // Common Ukrainian air-defense channel vocabulary
        ("укриття", "укрытие"),
        ("в укриття", "в укрытие"),
        ("Укриття", "Укрытие"),
        ("небезпека", "опасность"),
        ("Небезпека", "Опасность"),
        ("ракетна", "ракетная"),
        ("Ракетна", "Ракетная"),
        ("ракетної", "ракетной"),
        ("балістика", "баллистика"),
        ("Балістика", "Баллистика"),
        ("балістична", "баллистическая"),
        ("розвідник", "разведчик"),
        ("ударний", "ударный"),
        ("ударні", "ударные"),
        ("рухається", "движется"),
        ("рухаються", "движутся"),
        ("летить", "летит"),
        ("летять", "летят"),
        ("обережно", "осторожно"),
        ("Обережно", "Осторожно"),
        ("дорозвідка", "доразведка"),
        ("Дорозвідка", "Доразведка"),
        ("збито", "сбито"),
        ("Збито", "Сбито"),
        ("мінус", "минус"),
        ("Мінус", "Минус"),
        ("молнія", "молния"),
        ("Молнія", "Молния"),
        ("триває", "продолжается"),
        ("повторний", "повторный"),
        ("виліт", "вылет"),
        ("Виліт", "Вылет"),
        ("авіація", "авиация"),
        ("борти", "борты"),
        ("бортів", "бортов"),
        ("ціль", "цель"),
        ("цілі", "цели"),
        ("поруч", "рядом"),
        ("біля", "возле"),
        ("над містом", "над городом"),
        ("місто", "город"),
        ("місті", "городе"),
        ("міста", "города"),
        ("селище", "посёлок"),
        ("увага", "внимание"),
        ("Увага", "Внимание"),
        ("терміново", "срочно"),
        ("Терміново", "Срочно"),
        ("можливо", "возможно"),
        ("ймовірно", "вероятно"),
        ("працює", "работает"),
        ("зафіксовано", "зафиксировано"),
        ("помічено", "замечено"),
        ("знищено", "уничтожено"),
        ("перебувайте", "находитесь"),
        ("безпечному місці", "безопасном месте"),
        ("Україна", "Украина"),
        ("України", "Украины"),
        ("Україні", "Украине"),
        // Military / channel English terms -> clean Russian
        ("FPV", "эф пи ви"),
        ("fpv", "эф пи ви"),
        ("Shahed", "шахед"),
        ("shahed", "шахед"),
        ("SHAHED", "шахед"),
        ("UAV", "беспилотник"),
        ("uav", "беспилотник"),
        ("MLRS", "РСЗО"),
        ("KAB", "авиабомба"),
        ("FAB", "авиабомба"),
        ("GPS", "джи пи эс"),
    ];
    for (ua, ru) in PAIRS {
        if s.contains(ua) {
            s = s.replace(ua, ru);
        }
    }
    // Clean any remaining stray Ukrainian-only letters so RU TTS engines never stutter
    s.replace('і', "и")
        .replace('І', "И")
        .replace('ї', "и")
        .replace('Ї', "И")
        .replace('є', "е")
        .replace('Є', "Е")
        .replace('ґ', "г")
        .replace('Ґ', "Г")
}

async fn announce_channel_threat(state: &Arc<AppState>, channel: &str, threat: &ClassifiedThreat) {
    let sev = threat.severity.as_str();
    let detected_for_tracker = detect_explicit_threat_type(&threat.threat_label)
        .or_else(|| detect_explicit_threat_type(&threat.summary));
    update_active_threat_state(sev, detected_for_tracker, &threat.zone);
    match sev {
        "clear" => {
            info!("Sky-Watch CLEAR (@{} | {}): {}", channel, threat.zone, threat.summary);
            state
                .push_log("system", format!("🟢 [ОТБОЙ • {}] (@{}) {}", threat.zone, channel, threat.summary))
                .await;
            let was_active = {
                let mut al = state.alert_status.write().await;
                let prev = al.active || al.partial;
                if prev {
                    al.active = false;
                    al.partial = false;
                    al.changed_at = chrono::Local::now().format("%H:%M:%S").to_string();
                }
                prev
            };
            state.send_device_json(&json!({ "type": "emotion", "emotion": "happy" }));
            state
                .emit_threat_visual_ex("clear", "Отбой / чисто", &threat.summary, 1, "clear", &threat.zone)
                .await;
            if was_active {
                state.memory_db.set_emotional_afterglow(
                    "только что дали отбой тревоги — выдохнула с облегчением, надеюсь у Саши всё спокойно",
                    30 * 60,
                );
                let uk_summary = normalize_threat_text_uk_tts(&threat.summary);
                let prompt = format!(
                    "[ОТБОЙ ТРЕВОГИ]: {}",
                    uk_summary
                );
                let _ = state.proactive_tx.send(prompt);
            }
        }
        "warning" => {
            info!(
                "Sky-Watch WARNING (@{} | {} | {}): {}",
                channel, threat.zone, threat.threat_label, threat.summary
            );
            state
                .push_log(
                    "alert",
                    format!(
                        "🟡 [ОБЛАСТЬ • {} • {}] (@{}) {}",
                        threat.zone, threat.threat_label, channel, threat.summary
                    ),
                )
                .await;
            state.send_device_json(&json!({ "type": "emotion", "emotion": "thinking" }));
            state
                .emit_threat_visual_ex(
                    &threat.threat_kind,
                    &threat.threat_label,
                    &threat.summary,
                    threat.threat_count,
                    "warning",
                    &threat.zone,
                )
                .await;
            // Intentionally NO proactive_tx voice spam for yellow oblast/transit warnings!
        }
        _ => {
            info!(
                "Sky-Watch CRITICAL (@{} | {} | {}): {}",
                channel, threat.zone, threat.threat_label, threat.summary
            );
            state
                .push_log(
                    "alert",
                    format!(
                        "🔴 [КРИТИЧНО • {} • {}] (@{}) {}",
                        threat.zone, threat.threat_label, channel, threat.summary
                    ),
                )
                .await;
            // v53.212: Air-raid alerts stay in alert logs & HUD visuals; do not overwrite Sophia's personal diary.json.
            state.send_device_json(&json!({ "type": "emotion", "emotion": "surprised" }));
            state.memory_db.set_emotional_afterglow(
                "недавно была воздушная тревога — чуть переживаю за Сашу, держу тёплый внимательный тон",
                45 * 60,
            );
            state
                .emit_threat_visual_ex(
                    &threat.threat_kind,
                    &threat.threat_label,
                    &threat.summary,
                    threat.threat_count,
                    "critical",
                    &threat.zone,
                )
                .await;

            if should_suppress_duplicate_critical_voice(&threat.zone, &threat.threat_kind) {
                info!("Sky-Watch: suppressed duplicate critical voice within 75s ({} / {})", threat.zone, threat.threat_kind);
                return;
            }
            let uk_zone = normalize_threat_text_uk_tts(&threat.zone);
            let uk_summary = normalize_threat_text_uk_tts(&threat.summary);
            let uk_label = normalize_threat_text_uk_tts(&threat.threat_label);
            let prompt = format!(
                "[СРОЧНО • ВОЗДУШНАЯ УГРОЗА • {} • {}]: {}",
                uk_zone, uk_label, uk_summary
            );
            let _ = state.proactive_tx.send(prompt);
        }
    }
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "critical" => 3,
        "warning" => 2,
        "clear" => 1,
        _ => 0,
    }
}

fn update_channel_cache(cache: &mut HashMap<u64, ChannelPost>, posts: &[ChannelPost]) {
    for p in posts {
        cache.insert(p.id, p.clone());
    }
    if cache.len() > MAX_CACHE_PER_CHANNEL {
        let mut ids: Vec<u64> = cache.keys().copied().collect();
        ids.sort_unstable();
        let excess = ids.len() - MAX_CACHE_PER_CHANNEL;
        for old_id in ids.into_iter().take(excess) {
            cache.remove(&old_id);
        }
    }
}

/// Spawns background monitor for public Telegram threat channels (default: @eyes_everywhere_ua).
pub fn spawn_channel_monitor(state: Arc<AppState>) {
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let mut last_seen: HashMap<String, u64> = HashMap::new();
        let mut post_cache: HashMap<String, HashMap<u64, ChannelPost>> = HashMap::new();

        loop {
            let cfg = state.config.read().await.clone();
            if !cfg.tg_channel_monitor_enabled || cfg.tg_channel_username.trim().is_empty() {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                continue;
            }

            let channels: Vec<String> = cfg
                .tg_channel_username
                .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
                .map(|s| {
                    s.trim()
                        .trim_start_matches("https://t.me/s/")
                        .trim_start_matches("https://t.me/")
                        .trim_start_matches('@')
                        .trim_end_matches('/')
                        .to_string()
                })
                .filter(|s| !s.is_empty())
                .collect();

            for ch in channels {
                match fetch_channel_posts(&client, &ch).await {
                    Ok(posts) => {
                        let Some(max_id) = posts.last().map(|p| p.id) else {
                            continue;
                        };
                        let ch_cache = post_cache.entry(ch.clone()).or_default();
                        update_channel_cache(ch_cache, &posts);

                        if !last_seen.contains_key(&ch) {
                            last_seen.insert(ch.clone(), max_id);
                            info!("Telegram channel monitor baseline: @{} (last_id={}, cached={})", ch, max_id, ch_cache.len());
                            state
                                .push_log("system", format!("Дежурный по небу @{} активен (цепочки ответов + 3 уровня тревоги, постов в кэше: {})", ch, ch_cache.len()))
                                .await;
                            continue;
                        }

                        let prev_id = *last_seen.get(&ch).unwrap_or(&0);
                        if max_id > prev_id {
                            last_seen.insert(ch.clone(), max_id);
                            let mut items: Vec<ClassifiedThreat> = Vec::new();
                            for post in posts.into_iter().filter(|p| p.id > prev_id) {
                                let thread = resolve_post_thread(&post, ch_cache);
                                if !looks_like_threat_candidate(&thread.current_body, &thread.combined_text) {
                                    continue;
                                }
                                if let Some(classified) = classify_threat_post(&client, &state, &post, &thread).await {
                                    items.push(classified);
                                }
                            }
                            if !items.is_empty() {
                                let mut seen_norm: Vec<String> = Vec::new();
                                let mut unique_parts: Vec<String> = Vec::new();
                                let mut top_sev = "clear".to_string();
                                let mut top_zone = "Отбой / чисто".to_string();
                                let mut top_kind = "air_target".to_string();
                                let mut top_label = "Воздушная цель".to_string();
                                let mut top_count = 1u32;
                                for it in items {
                                    if severity_rank(&it.severity) >= severity_rank(&top_sev) {
                                        top_sev = it.severity.clone();
                                        top_zone = it.zone.clone();
                                        if it.threat_kind != "air_target" || top_kind == "air_target" {
                                            top_kind = it.threat_kind.clone();
                                            top_label = it.threat_label.clone();
                                            top_count = it.threat_count.max(top_count);
                                        }
                                    }
                                    for sent in it.summary.split(|c| c == '.' || c == '!' || c == '\n') {
                                        let t = sent.trim();
                                        if t.len() < 4 {
                                            continue;
                                        }
                                        let norm: String = t.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
                                        if !norm.is_empty() && !seen_norm.iter().any(|x| x == &norm || x.contains(&norm) || norm.contains(x.as_str())) {
                                            seen_norm.push(norm);
                                            unique_parts.push(t.to_string());
                                        }
                                    }
                                }
                                if !unique_parts.is_empty() {
                                    let combined = ClassifiedThreat {
                                        severity: top_sev,
                                        zone: top_zone,
                                        summary: unique_parts.join(". "),
                                        threat_kind: top_kind,
                                        threat_label: top_label,
                                        threat_count: top_count,
                                    };
                                    announce_channel_threat(&state, &ch, &combined).await;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        warn!("Channel monitor error (@{}): {}", ch, e);
                    }
                }
            }

            tokio::time::sleep(std::time::Duration::from_secs(12)).await;
        }
    });
}

/// Manual test button handler: fetches the latest post from the first configured channel and runs the 3-level filter.
pub async fn test_latest_channel_post(state: Arc<AppState>) -> Value {
    let cfg = state.config.read().await.clone();
    let ch = cfg
        .tg_channel_username
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .next()
        .unwrap_or("eyes_everywhere_ua")
        .trim()
        .trim_start_matches('@')
        .to_string();

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    match fetch_channel_posts(&client, &ch).await {
        Ok(posts) => {
            let Some(last) = posts.last().cloned() else {
                return json!({ "ok": false, "error": "Посты не найдены (возможно канал приватный)" });
            };
            let mut cache: HashMap<u64, ChannelPost> = HashMap::new();
            update_channel_cache(&mut cache, &posts);
            let thread = resolve_post_thread(&last, &cache);

            let cand = looks_like_threat_candidate(&thread.current_body, &thread.combined_text);
            let classified = if cand {
                classify_threat_post(&client, &state, &last, &thread).await
            } else {
                None
            };
            if let Some(ref th) = classified {
                announce_channel_threat(&state, &ch, th).await;
            }
            json!({
                "ok": true,
                "channel": ch,
                "post_id": last.id,
                "reply_to_id": last.reply_to_id,
                "chain_depth": thread.depth,
                "resolved_threat_type": thread.threat_type.map(|(_, l)| l),
                "post_preview": thread.chain_text.chars().take(240).collect::<String>(),
                "is_threat": classified.is_some(),
                "severity": classified.as_ref().map(|c| c.severity.clone()),
                "zone": classified.as_ref().map(|c| c.zone.clone()),
                "threat_label": classified.as_ref().map(|c| c.threat_label.clone()),
                "summary": classified.as_ref().map(|c| c.summary.clone()),
            })
        }
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_multihop_kab_reply_chain_preserves_weapon_and_zone() {
        let html = r#"
        <div class="tgme_widget_message" data-post="eyes_everywhere_ua/1001">
          <div class="tgme_widget_message_text js-message_text">Пуски КАБ в напрямку Запоріжжя, вектор Південний</div>
        </div>
        <div class="tgme_widget_message" data-post="eyes_everywhere_ua/1002">
          <a class="tgme_widget_message_reply" href="https://t.me/eyes_everywhere_ua/1001">
            <div class="tgme_widget_message_text js-message_reply_text">Пуски КАБ в напрямку Запоріжжя...</div>
          </a>
          <div class="tgme_widget_message_text js-message_text">Вже підлітає, в укриття!</div>
        </div>
        <div class="tgme_widget_message" data-post="eyes_everywhere_ua/1003">
          <a class="tgme_widget_message_reply" href="https://t.me/eyes_everywhere_ua/1002">
            <div class="tgme_widget_message_text js-message_reply_text">Вже підлітає, в укриття!</div>
          </a>
          <div class="tgme_widget_message_text js-message_text">Ще 2 тим же курсом</div>
        </div>
        "#;

        let posts = parse_channel_html(html, "eyes_everywhere_ua");
        assert_eq!(posts.len(), 3);
        assert_eq!(posts[0].reply_to_id, None);
        assert_eq!(posts[1].reply_to_id, Some(1001));
        assert_eq!(posts[2].reply_to_id, Some(1002));
        assert_eq!(posts[2].body, "Ще 2 тим же курсом");

        let mut cache = HashMap::new();
        update_channel_cache(&mut cache, &posts);
        let thread = resolve_post_thread(&posts[2], &cache);

        assert_eq!(thread.depth, 3);
        assert_eq!(thread.threat_type, Some(("kab", "КАБ")));
        assert_eq!(thread.count, 2);
        assert!(looks_like_threat_candidate(&thread.current_body, &thread.combined_text));
        assert_eq!(
            classify_zone_and_severity_thread(&thread.current_body, &thread.ancestor_text, ""),
            ("critical", "Запорожье • Південний / Космос")
        );
    }

    #[test]
    fn test_multihop_shahed_to_clear() {
        let html = r#"
        <div class="tgme_widget_message" data-post="eyes_everywhere_ua/2001">
          <div class="tgme_widget_message_text js-message_text">Шахед курсом на Запоріжжя з півдня</div>
        </div>
        <div class="tgme_widget_message" data-post="eyes_everywhere_ua/2002">
          <a class="tgme_widget_message_reply" href="https://t.me/eyes_everywhere_ua/2001">
            <div class="tgme_widget_message_text js-message_reply_text">Шахед курсом на Запоріжжя</div>
          </a>
          <div class="tgme_widget_message_text js-message_text">Над Космосом, працює ППО</div>
        </div>
        <div class="tgme_widget_message" data-post="eyes_everywhere_ua/2003">
          <a class="tgme_widget_message_reply" href="https://t.me/eyes_everywhere_ua/2002">
            <div class="tgme_widget_message_text js-message_reply_text">Над Космосом</div>
          </a>
          <div class="tgme_widget_message_text js-message_text">Мінус по цій цілі, локаційно чисто</div>
        </div>
        "#;

        let posts = parse_channel_html(html, "eyes_everywhere_ua");
        let mut cache = HashMap::new();
        update_channel_cache(&mut cache, &posts);
        let thread = resolve_post_thread(&posts[2], &cache);

        assert_eq!(thread.depth, 3);
        assert_eq!(thread.threat_type, Some(("shahed", "Шахед")));
        assert_eq!(
            classify_zone_and_severity_thread(&thread.current_body, &thread.ancestor_text, ""),
            ("clear", "Отбой / чисто")
        );
    }

    #[test]
    fn test_uncached_parent_uses_reply_quote_and_word_boundaries() {
        let html = r#"
        <div class="tgme_widget_message" data-post="eyes_everywhere_ua/901">
          <a class="tgme_widget_message_reply" href="https://t.me/eyes_everywhere_ua/900">
            <div class="tgme_widget_message_text js-message_reply_text">Реактивний шахед на місто</div>
          </a>
          <div class="tgme_widget_message_text js-message_text">Вже на підльоті!</div>
        </div>
        "#;
        let posts = parse_channel_html(html, "eyes_everywhere_ua");
        let mut cache = HashMap::new();
        update_channel_cache(&mut cache, &posts);
        let thread = resolve_post_thread(&posts[0], &cache);

        assert_eq!(thread.threat_type, Some(("shahed_jet", "Реактивный Шахед")));
        assert_eq!(detect_explicit_threat_type("Пошкоджено кабель у кабінеті"), None);
        assert_eq!(detect_explicit_threat_type("Пуски КАБів на місто"), Some(("kab", "КАБ")));
    }

    #[test]
    fn test_weapon_correction_in_newest_reply_wins() {
        let mut cache = HashMap::new();
        let p1 = ChannelPost {
            id: 3001,
            channel: "eyes_everywhere_ua".into(),
            body: "БПЛА курсом на Запоріжжя".into(),
            reply_to_id: None,
            reply_quote: None,
        };
        let p2 = ChannelPost {
            id: 3002,
            channel: "eyes_everywhere_ua".into(),
            body: "Уточнення: це КАБ, в укриття!".into(),
            reply_to_id: Some(3001),
            reply_quote: Some("БПЛА курсом на Запоріжжя".into()),
        };
        cache.insert(3001, p1);
        cache.insert(3002, p2.clone());
        let thread = resolve_post_thread(&p2, &cache);
        assert_eq!(thread.threat_type, Some(("kab", "КАБ")));
    }

    #[test]
    fn test_v53_247_expanded_slang_emojis_and_mlrs() {
        assert_eq!(detect_explicit_threat_type("Пуски РСЗВ по передмістю"), Some(("mlrs", "РСЗВ")));
        assert_eq!(detect_explicit_threat_type("Працює Град, в укриття"), Some(("mlrs", "РСЗВ")));
        assert_eq!(detect_explicit_threat_type("На вулиці +5 градусів, нагорода"), None);
        assert_eq!(detect_explicit_threat_type("Активність Су-34 на сході"), Some(("aviation", "Тактическая авиация")));
        assert_eq!(detect_explicit_threat_type("Зліт МіГ-31К"), Some(("ballistic", "Баллистика")));
        assert_eq!(detect_explicit_threat_type("Ракетна небезпека по області"), Some(("missile", "Ракетная угроза")));
        assert_eq!(detect_explicit_threat_type("🚀 курс на Запоріжжя"), Some(("missile", "Ракетная угроза")));
        assert_eq!(detect_explicit_threat_type("🛵 над Космосом"), Some(("shahed", "Шахед")));
        assert_eq!(detect_explicit_threat_type("💣 в бік Південного"), Some(("kab", "КАБ")));
        assert_eq!(detect_explicit_threat_type("Вороже крило над містом"), Some(("recon", "БПЛА-разведчик")));
        assert_eq!(detect_explicit_threat_type("Обережно, мавік зі скидом"), Some(("fpv", "FPV-дрон")));
    }

    #[test]
    fn test_v53_247_implicit_adjacent_inheritance_and_clear_boundary() {
        let mut cache = HashMap::new();
        let p1 = ChannelPost {
            id: 5001,
            channel: "eyes_everywhere_ua".into(),
            body: "🛵 Шахед курсом на Запоріжжя".into(),
            reply_to_id: None,
            reply_quote: None,
        };
        let p2 = ChannelPost {
            id: 5002,
            channel: "eyes_everywhere_ua".into(),
            body: "Вже над Космосом, працює ППО!".into(),
            reply_to_id: None,
            reply_quote: None,
        };
        cache.insert(5001, p1);
        cache.insert(5002, p2.clone());
        let th = resolve_post_thread(&p2, &cache);
        assert_eq!(th.threat_type, Some(("shahed", "Шахед")));
        assert_eq!(th.depth, 2);

        // After an all-clear post, a subsequent short post must NOT inherit the old threat
        let p3 = ChannelPost {
            id: 5003,
            channel: "eyes_everywhere_ua".into(),
            body: "Локаційно чисто, відбій".into(),
            reply_to_id: None,
            reply_quote: None,
        };
        let p4 = ChannelPost {
            id: 5004,
            channel: "eyes_everywhere_ua".into(),
            body: "Ще летить над Космосом".into(),
            reply_to_id: None,
            reply_quote: None,
        };
        cache.insert(5003, p3);
        cache.insert(5004, p4.clone());
        let th2 = resolve_post_thread(&p4, &cache);
        assert_eq!(th2.threat_type, None);
    }

    #[test]
    fn test_v53_247_sanitize_4k_prompt_and_weapon_lock() {
        let raw = "🛵 2 шахеди на Запоріжжя @eyes_everywhere_ua #тривога https://t.me/eyes_everywhere_ua/999\nПідписатися на канал | Надіслати новину";
        let clean = sanitize_channel_text(raw);
        assert!(!clean.contains("https://"));
        assert!(!clean.contains("@eyes_everywhere_ua"));
        assert!(!clean.contains("Підписатися"));
        assert!(clean.contains("2 шахеди на Запоріжжя"));

        let post = ChannelPost {
            id: 6001,
            channel: "eyes_everywhere_ua".into(),
            body: raw.into(),
            reply_to_id: None,
            reply_quote: None,
        };
        let mut cache = HashMap::new();
        cache.insert(6001, post.clone());
        let th = resolve_post_thread(&post, &cache);

        let prompt = build_local_4k_threat_prompt("Запоріжжя", &th);
        assert!(prompt.chars().count() < 1200);
        assert!(prompt.contains("Цель (точно): Шахед"));

        // Weapon lock blocks LLM from turning Шахед into КАБ
        let (locked, kind, label) = enforce_summary_weapon_lock("Пуск КАБ на Запорожье", "critical", &th);
        assert_eq!(kind, "shahed");
        assert_eq!(label, "Шахед");
        assert!(locked.starts_with("Шахед"));

        // Weapon lock blocks LLM from inventing КАБ when thread has no weapon type
        let unknown_post = ChannelPost {
            id: 6002,
            channel: "eyes_everywhere_ua".into(),
            body: "Гучно в місті, в укриття".into(),
            reply_to_id: None,
            reply_quote: None,
        };
        let th_none = resolve_post_thread(&unknown_post, &HashMap::new());
        let (locked2, kind2, label2) = enforce_summary_weapon_lock("Прилёт КАБ по городу", "critical", &th_none);
        assert_eq!(kind2, "air_target");
        assert_eq!(label2, "Воздушная цель");
        assert!(locked2.starts_with("Воздушная цель:"));

        // Gemini 4 Live model path normalization
        assert_eq!(normalize_gemini_live_channel_model(""), "models/gemini-4-live");
        assert_eq!(normalize_gemini_live_channel_model("gemini-4-live"), "models/gemini-4-live");
        assert_eq!(normalize_gemini_live_channel_model("models/gemini-4-live"), "models/gemini-4-live");
    }

    #[test]
    fn test_v53_252_gemini_live_setup_uses_audio_and_tool_call() {
        let setup = build_gemini_live_threat_setup("models/gemini-4-live");
        assert_eq!(setup.pointer("/setup/generationConfig/responseModalities/0").and_then(|v| v.as_str()), Some("AUDIO"));
        assert_eq!(setup.pointer("/setup/tools/0/functionDeclarations/0/name").and_then(|v| v.as_str()), Some("report_threat"));

        let tool_frame = json!({
            "toolCall": {
                "functionCalls": [{
                    "id": "fc_1",
                    "name": "report_threat",
                    "args": {
                        "notify": true,
                        "severity": "critical",
                        "zone": "Космос",
                        "summary": "Шахед над Космосом, работает ПВО"
                    }
                }]
            }
        });
        let (tj, _, done) = extract_gemini_live_threat_frame(&tool_frame);
        assert!(done);
        let parsed: Value = serde_json::from_str(&tj.unwrap()).unwrap();
        assert_eq!(parsed["severity"], "critical");
        assert_eq!(parsed["zone"], "Космос");
    }

    #[test]
    fn v2910_multi_threat_post_never_drops_fpv_zaz() {
        let post = ChannelPost {
            id: 200,
            body: "Фпв ЗАЗ\nМолнія Розумівка".into(),
            reply_to_id: None,
            reply_quote: None,
            channel: "eyes_everywhere_ua".into(),
        };
        let cache = HashMap::new();
        let thread = resolve_post_thread(&post, &cache);

        let all = detect_all_threat_types(&thread.current_body);
        assert!(all.iter().any(|(k, _)| *k == "fpv"), "must detect fpv: {:?}", all);
        assert!(all.iter().any(|(k, _)| *k == "molniya"), "must detect molniya: {:?}", all);

        let prompt = build_local_4k_threat_prompt("Запорожье", &thread);
        assert!(prompt.contains("FPV-дрон") && prompt.contains("БПЛА Молния"), "prompt: {}", prompt);

        // Simulate Gemma dropping "Фпв ЗАЗ" and returning only "Обнаружен БПЛА Молния в районе Розумовки"
        let (locked, _, _) = enforce_summary_weapon_lock(
            "Обнаружен БПЛА Молния в районе Розумовки",
            "critical",
            &thread,
        );
        assert!(locked.contains("ЗАЗ"), "must restore dropped FPV ZAZ: {}", locked);
        assert!(locked.contains("Розумовка"), "must keep Rozumovka: {}", locked);
    }

    #[test]
    fn v298_zaporizhzhia_oblast_toponym_dictionary_and_inflections() {
        let sample = "БПЛА у напрямку Піски, Комишуваха, Острів, Наталівка, Малий, Розумівка, Новоолександрівка, Балабине, Мар’ївка, Степне, Нижня Хортиця, Канівське";
        let out = normalize_threat_text_ru_tts(sample);
        for expected in [
            "Пески", "Комышеваха", "Остров", "Натальевка", "Малый", "Розумовка",
            "Новоалександровка", "Балабино", "Марьевка", "Степное", "Нижняя Хортица", "Каневское",
        ] {
            assert!(out.contains(expected), "expected '{}' in '{}'", expected, out);
        }

        // Oblique cases & lowercase
        let oblique = "летить біля Комишувасі, повз Наталівки, на піски, біля Нижньої Хортиці та Канівського і Балабиного";
        let out2 = normalize_threat_text_ru_tts(oblique);
        assert!(out2.contains("Комышевахе"), "got: {}", out2);
        assert!(out2.contains("Натальевки"), "got: {}", out2);
        assert!(out2.contains("пески"), "got: {}", out2);
        assert!(out2.contains("Нижней Хортицы"), "got: {}", out2);
        assert!(out2.contains("Каневского"), "got: {}", out2);
        assert!(out2.contains("Балабино"), "got: {}", out2);
        // Zero leaked Ukrainian-only letters
        assert!(!out2.contains('і') && !out2.contains('ї') && !out2.contains('є') && !out2.contains('ґ'));
    }

    #[test]
    fn v294_local_villages_and_implicit_weapon_inheritance() {
        let ru = normalize_threat_text_ru_tts("Мирне, Першотравневе та Второмайський — уважно! Біля Мирного БПЛА");
        assert!(ru.contains("посёлок Мирный"), "got: {}", ru);
        assert!(ru.contains("посёлок Первомайский"), "got: {}", ru);
        assert!(ru.contains("посёлок Второмайский"), "got: {}", ru);
        assert!(ru.contains("посёлка Мирный"), "got: {}", ru);

        assert_eq!(detect_explicit_threat_type("Беспилотник летит на юг").map(|x| x.0), Some("shahed"));
        assert_eq!(detect_explicit_threat_type("Эф-пи-ви дрон над трассой").map(|x| x.0), Some("fpv"));

        let mut cache = HashMap::new();
        cache.insert(100, ChannelPost {
            id: 100,
            channel: "eyes_everywhere_ua".to_string(),
            body: "Пуск КАБ в бік Запоріжжя".to_string(),
            reply_to_id: None,
            reply_quote: None,
        });
        let follow = ChannelPost {
            id: 106,
            channel: "eyes_everywhere_ua".to_string(),
            body: "Мирне / Першотравневе — уважно!".to_string(),
            reply_to_id: None,
            reply_quote: None,
        };
        let th = resolve_post_thread(&follow, &cache);
        assert_eq!(th.threat_type.map(|x| x.0), Some("kab"));
        let prompt = build_local_4k_threat_prompt("Запоріжжя", &th);
        assert!(prompt.contains("посёлок Мирный"));
        assert!(prompt.contains("посёлок Первомайский"));
    }
}
