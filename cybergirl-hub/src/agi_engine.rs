use std::collections::HashSet;
use std::sync::Arc;
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::living_core::ProceduralPlaybook;
use crate::state::AppState;

const HORIZON_FILE: &str = "sophia_horizon.json";
const TIMELINE_FILE: &str = "sophia_timeline.json";

const DEFAULT_RSS_FEEDS: &[(&str, &str)] = &[
    ("Habr", "https://habr.com/ru/rss/best/daily/?fl=ru"),
    ("HackerNews", "https://hnrss.org/frontpage?count=15"),
    ("Lobsters", "https://lobste.rs/rss"),
];

const INTEREST_KEYWORDS: &[&str] = &[
    "esp32", "rust", "gemma", "llm", "ai", "ии", "нейросет", "локальн", "sdr",
    "радио", "fpv", "дрон", "armbian", "linux", "debian", "3d", "openscad",
    "микроконтрол", "желез", "электро", "робот", "умный дом", "home assistant",
    "tuya", "python", "агент", "agent", "agi", "память", "vision", "аудио",
    "голос", "whisper", "tts", "камера", "сеть", "сервер", "docker", "open source",
];

// ============================================================================
// PILLAR 1: HORIZON ("КРУГОЗОР") + LOCAL BM25-LIKE RAG
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HorizonCard {
    pub id: u32,
    pub date: String,
    pub source: String,
    pub title: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub url: String,
    #[serde(default)]
    pub mentioned: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HorizonStore {
    pub cards: Vec<HorizonCard>,
    pub next_id: u32,
    pub seen_urls: Vec<String>,
    pub custom_feeds: Vec<String>,
    pub last_scan_unix: i64,
}

impl HorizonStore {
    pub fn load() -> Self {
        let path = crate::config::data_dir().join(HORIZON_FILE);
        if let Ok(txt) = std::fs::read_to_string(&path) {
            if let Ok(mut st) = serde_json::from_str::<Self>(&txt) {
                if st.next_id == 0 {
                    st.next_id = st.cards.iter().map(|c| c.id).max().unwrap_or(0) + 1;
                }
                return st;
            }
        }
        Self {
            next_id: 1,
            ..Default::default()
        }
    }

    pub fn save(&self) {
        if let Ok(json_s) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(crate::config::data_dir().join(HORIZON_FILE), &json_s);
        }
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<&HorizonCard> {
        let q_tokens = tokenize(query);
        if q_tokens.is_empty() {
            return self.cards.iter().rev().take(limit).collect();
        }
        let mut scored: Vec<(usize, &HorizonCard)> = self
            .cards
            .iter()
            .filter_map(|c| {
                let hay = format!("{} {} {}", c.title, c.summary, c.tags.join(" ")).to_lowercase();
                let mut score = 0usize;
                for tok in &q_tokens {
                    if hay.contains(tok.as_str()) {
                        score += if c.title.to_lowercase().contains(tok.as_str()) { 3 } else { 1 };
                    }
                }
                if score > 0 { Some((score, c)) } else { None }
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.id.cmp(&a.1.id)));
        scored.into_iter().take(limit).map(|(_, c)| c).collect()
    }

    pub fn prompt_snippet(&self, user_query: &str) -> String {
        let hits = self.search(user_query, 2);
        if hits.is_empty() {
            return String::new();
        }
        let parts: Vec<String> = hits
            .into_iter()
            .map(|c| {
                let sum: String = c.summary.chars().take(120).collect();
                format!("[{}] {}: {}", c.source, c.title.chars().take(60).collect::<String>(), sum)
            })
            .collect();
        format!("\nКругозор Софии (свежие заметки из базы): {}", parts.join(" | "))
    }

    pub fn format_tg(&self, limit: usize) -> String {
        if self.cards.is_empty() {
            return "🌐 База кругозора пока пуста. Запусти /horizon scan — я пройдусь по свежим техно-лентам и сохраню самое интересное.".to_string();
        }
        let mut out = format!("🌐 Кругозор Софии (всего {} карточек):\n\n", self.cards.len());
        for c in self.cards.iter().rev().take(limit) {
            out.push_str(&format!(
                "#{} [{} · {}] {}\n  • {}\n",
                c.id, c.source, c.date, c.title, c.summary
            ));
        }
        out.push_str("\nКоманды: /horizon scan · /horizon search <запрос> · /horizon add <rss_url>");
        out
    }
}

// ============================================================================
// PILLAR 2: UNIFIED DAILY TIMELINE ("ЕДИНАЯ ЛЕНТА ДНЯ")
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub time: String,
    pub category: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DailyTimeline {
    pub date: String,
    pub events: Vec<TimelineEvent>,
    pub yesterday_summary: String,
}

impl DailyTimeline {
    pub fn load() -> Self {
        let today = Local::now().format("%Y-%m-%d").to_string();
        let path = crate::config::data_dir().join(TIMELINE_FILE);
        if let Ok(txt) = std::fs::read_to_string(&path) {
            if let Ok(mut tl) = serde_json::from_str::<Self>(&txt) {
                tl.rollover_if_needed(&today);
                return tl;
            }
        }
        Self {
            date: today,
            ..Default::default()
        }
    }

    pub fn save(&self) {
        if let Ok(json_s) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(crate::config::data_dir().join(TIMELINE_FILE), &json_s);
        }
    }

    pub fn rollover_if_needed(&mut self, today: &str) {
        if !self.date.is_empty() && self.date != today {
            if !self.events.is_empty() {
                let tail: Vec<String> = self
                    .events
                    .iter()
                    .rev()
                    .take(5)
                    .rev()
                    .map(|e| format!("{} {}", e.time, e.text))
                    .collect();
                self.yesterday_summary = format!("Вчера ({}): {}", self.date, tail.join(" → "));
            }
            self.date = today.to_string();
            self.events.clear();
        } else if self.date.is_empty() {
            self.date = today.to_string();
        }
    }

    pub fn push(&mut self, category: &str, text: &str) {
        let today = Local::now().format("%Y-%m-%d").to_string();
        self.rollover_if_needed(&today);
        let clean: String = text.trim().chars().take(90).collect();
        if clean.is_empty() {
            return;
        }
        // Avoid consecutive duplicates
        if let Some(last) = self.events.last() {
            if last.category == category && last.text == clean {
                return;
            }
        }
        self.events.push(TimelineEvent {
            time: Local::now().format("%H:%M").to_string(),
            category: category.to_string(),
            text: clean,
        });
        while self.events.len() > 28 {
            self.events.remove(0);
        }
        self.save();
    }

    pub fn prompt_snippet(&self) -> String {
        if self.events.is_empty() && self.yesterday_summary.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        if !self.events.is_empty() {
            let recent: Vec<String> = self
                .events
                .iter()
                .rev()
                .take(7)
                .rev()
                .map(|e| format!("{} [{}] {}", e.time, e.category, e.text))
                .collect();
            out.push_str(&format!("\nЛента дня ({}): {}.", self.date, recent.join(" → ")));
        } else if !self.yesterday_summary.is_empty() {
            out.push_str(&format!("\n{}.", self.yesterday_summary));
        }
        out
    }

    pub fn format_tg(&self) -> String {
        if self.events.is_empty() {
            return format!("🕒 Лента дня ({}) пока пуста — события появятся по мере музыки, умного дома, Watch Together и песочницы.", self.date);
        }
        let mut out = format!("🕒 Единая лента дня ({}):\n\n", self.date);
        for e in &self.events {
            out.push_str(&format!("• {} [{}] {}\n", e.time, e.category, e.text));
        }
        if !self.yesterday_summary.is_empty() {
            out.push_str(&format!("\n{}", self.yesterday_summary));
        }
        out
    }
}

pub async fn record_timeline_event(state: &Arc<AppState>, category: &str, text: &str) {
    let mut tl = state.daily_timeline.write().await;
    tl.push(category, text);
}

// ============================================================================
// PILLAR 3: AUTO-PLAYBOOK LEARNING (PROCEDURAL MEMORY)
// ============================================================================

pub async fn record_learned_playbook(
    state: &Arc<AppState>,
    title: &str,
    steps: &str,
    action_hint: &str,
) -> bool {
    let clean_title: String = title.trim().chars().take(80).collect();
    let clean_steps: String = steps.trim().chars().take(240).collect();
    if clean_title.is_empty() || clean_steps.is_empty() {
        return false;
    }
    let kws = tokenize(&format!("{} {}", clean_title, clean_steps));
    let mut lc = state.living_core.write().await;
    if let Some(existing) = lc
        .playbooks
        .iter_mut()
        .find(|p| p.title.eq_ignore_ascii_case(&clean_title))
    {
        existing.steps = clean_steps;
        if !action_hint.trim().is_empty() {
            existing.action_hint = action_hint.trim().chars().take(80).collect();
        }
        existing.uses = existing.uses.saturating_add(1);
        existing.refinements = existing.refinements.saturating_add(1);
        existing.last_refined_unix = chrono::Utc::now().timestamp();
        lc.save();
        return true;
    }
    let next_id = lc.playbooks.iter().map(|p| p.id).max().unwrap_or(0) + 1;
    lc.playbooks.push(ProceduralPlaybook {
        id: next_id,
        title: clean_title,
        keywords: kws.into_iter().take(8).collect(),
        steps: clean_steps,
        uses: 1,
        action_hint: action_hint.trim().chars().take(80).collect(),
        refinements: 0,
        last_refined_unix: chrono::Utc::now().timestamp(),
    });
    while lc.playbooks.len() > 28 {
        lc.playbooks.remove(0);
    }
    lc.save();
    true
}

// ============================================================================
// PILLAR 1 RUNNER: RSS FETCH + LOCAL GEMMA DISTILLATION
// ============================================================================

#[derive(Debug, Clone)]
struct RssItem {
    source: String,
    title: String,
    link: String,
    summary: String,
    score: usize,
}

fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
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
    out.replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_tag(block: &str, tag: &str) -> String {
    let open = format!("<{}", tag);
    let close = format!("</{}>", tag);
    let Some(start_idx) = block.find(&open) else {
        return String::new();
    };
    let rest = &block[start_idx..];
    let Some(gt) = rest.find('>') else {
        return String::new();
    };
    let after = &rest[gt + 1..];
    let Some(end_idx) = after.find(&close) else {
        return String::new();
    };
    let raw = after[..end_idx].trim();
    let no_cdata = raw
        .strip_prefix("<![CDATA[")
        .and_then(|x| x.strip_suffix("]]>"))
        .unwrap_or(raw);
    strip_html_tags(no_cdata)
}

fn parse_rss_items(source: &str, xml: &str) -> Vec<RssItem> {
    let mut out = Vec::new();
    for chunk in xml.split("<item").skip(1).take(20) {
        let title = extract_tag(chunk, "title");
        let link = extract_tag(chunk, "link");
        let desc = extract_tag(chunk, "description");
        if title.is_empty() || link.is_empty() {
            continue;
        }
        let hay = format!("{} {}", title, desc).to_lowercase();
        let score: usize = INTEREST_KEYWORDS
            .iter()
            .filter(|kw| hay.contains(**kw))
            .count();
        out.push(RssItem {
            source: source.to_string(),
            title: title.chars().take(120).collect(),
            link,
            summary: desc.chars().take(260).collect(),
            score,
        });
    }
    out
}

pub async fn run_horizon_scan(state: Arc<AppState>, interactive: bool) -> String {
    let (seen_set, custom_feeds) = {
        let h = state.horizon.read().await;
        let seen: HashSet<String> = h.seen_urls.iter().cloned().collect();
        (seen, h.custom_feeds.clone())
    };

    let mut feeds: Vec<(String, String)> = DEFAULT_RSS_FEEDS
        .iter()
        .map(|(n, u)| (n.to_string(), u.to_string()))
        .collect();
    for (idx, u) in custom_feeds.into_iter().enumerate() {
        feeds.push((format!("RSS#{}", idx + 1), u));
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .user_agent("CyberGirl-Sophia-Horizon/1.0")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut candidates: Vec<RssItem> = Vec::new();
    for (name, url) in feeds {
        match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(xml) = resp.text().await {
                    for it in parse_rss_items(&name, &xml) {
                        if !seen_set.contains(&it.link) {
                            candidates.push(it);
                        }
                    }
                }
            }
            Ok(r) => warn!("[Horizon] RSS {} HTTP {}", name, r.status()),
            Err(e) => warn!("[Horizon] RSS {} err: {}", name, e),
        }
    }

    if candidates.is_empty() {
        return "🌐 Проверила ленты — свежих непрочитанных статей пока нет.".to_string();
    }

    candidates.sort_by(|a, b| b.score.cmp(&a.score));
    let top: Vec<RssItem> = candidates.into_iter().take(2).collect();
    let today = Local::now().format("%Y-%m-%d").to_string();
    let mut added: Vec<HorizonCard> = Vec::new();

    for it in top {
        let sys = "Сожми новость/статью в 1-2 конкретных предложения на русском (до 200 символов): суть и почему это интересно инженеру. НЕ здоровайся, НЕ представляйся и НЕ обращайся к Саше по имени — только выжимка факта.";
        let usr = format!(
            "Источник: {}\nЗаголовок: {}\nОписание: {}",
            it.source, it.title, it.summary
        );
        let raw_summary = match crate::telegram::run_background_llm_ex(
            &state,
            sys,
            &usr,
            140,
            0.4,
            interactive,
        )
        .await
        {
            Ok(txt) if !txt.trim().is_empty() => txt,
            _ => {
                if it.summary.is_empty() {
                    it.title.clone()
                } else {
                    it.summary.clone()
                }
            }
        };
        let summary = clean_horizon_summary(&raw_summary, 220);

        const JUNK_TAGS: &[&str] = &[
            "https", "http", "просто", "привет", "саша", "софия", "очень", "можно", "нужно", "этого", "которые",
        ];
        let tags = tokenize(&format!("{} {}", it.title, summary))
            .into_iter()
            .filter(|t| t.chars().count() >= 4 && !JUNK_TAGS.contains(&t.as_str()))
            .take(5)
            .collect();

        let card = {
            let mut h = state.horizon.write().await;
            let id = h.next_id.max(1);
            h.next_id = id + 1;
            let card = HorizonCard {
                id,
                date: today.clone(),
                source: it.source.clone(),
                title: it.title.clone(),
                summary,
                tags,
                url: it.link.clone(),
                mentioned: false,
            };
            h.seen_urls.push(it.link);
            while h.seen_urls.len() > 250 {
                h.seen_urls.remove(0);
            }
            h.cards.push(card.clone());
            while h.cards.len() > 60 {
                h.cards.remove(0);
            }
            h.last_scan_unix = chrono::Utc::now().timestamp();
            h.save();
            card
        };
        added.push(card);
    }

    if let Some(first) = added.first() {
        record_timeline_event(
            &state,
            "кругозор",
            &format!("изучила: {}", first.title.chars().take(60).collect::<String>()),
        )
        .await;
    }

    let mut reply = format!("🌐 Кругозор обновлён (+{}):\n\n", added.len());
    for c in &added {
        reply.push_str(&format!(
            "#{} [{}] {}\n  • {}\n  🔗 {}\n\n",
            c.id, c.source, c.title, c.summary, c.url
        ));
    }
    reply.trim().to_string()
}

// ============================================================================
// PILLAR 4: SYSTEM 2 DEEP THINK — 100% LOCAL GEMMA 4 E4B (NO EXTERNAL MODELS)
// ============================================================================

pub async fn run_system2_deep_think(state: Arc<AppState>, question: &str) -> String {
    let q = question.trim();
    if q.is_empty() {
        return "🧠 Укажи вопрос после команды: `/think <сложная задача или вопрос>`".to_string();
    }

    info!("[System2] Starting 3-pass local Gemma deliberation for: {}", q);

    // Gather local grounding: horizon RAG + timeline
    let local_ctx = {
        let h_snip = state.horizon.read().await.prompt_snippet(q);
        let tl_snip = state.daily_timeline.read().await.prompt_snippet();
        format!("{}{}", tl_snip, h_snip)
    };

    // Pass 1: Structured hypothesis & draft (local Gemma only)
    let p1_sys = "Ты аналитический контур Софии (шаг 1/3 — черновик). Разбери задачу системно: перечисли ключевые факты, возможные варианты решения, риски и честно пометь, в каких фактах есть сомнения. Коротко и по делу на русском.";
    let p1_usr = format!("Задача Саши: {}\nКонтекст:{}", q, local_ctx);
    let draft = match crate::telegram::run_background_llm_ex(&state, p1_sys, &p1_usr, 480, 0.5, true).await {
        Ok(t) if !t.trim().is_empty() => t.trim().to_string(),
        Err(e) => return format!("🧠 System 2 (локальная Gemma) не ответила: {}", e),
        _ => return "🧠 Локальная Gemma вернула пустой черновик.".to_string(),
    };

    // Optional live web check if draft signals uncertainty
    let mut web_fact = String::new();
    let d_low = draft.to_lowercase();
    if d_low.contains("не уверен") || d_low.contains("сомнен") || d_low.contains("проверить") || d_low.contains("уточнить") {
        let search_res = crate::web_tools::web_search(q).await;
        if let Some(arr) = search_res.get("results").and_then(|v| v.as_array()) {
            let bits: Vec<String> = arr
                .iter()
                .take(2)
                .filter_map(|r| {
                    let t = r.get("title").and_then(|v| v.as_str()).unwrap_or("");
                    let s = r.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
                    if t.is_empty() { None } else { Some(format!("{}: {}", t, s.chars().take(140).collect::<String>())) }
                })
                .collect();
            if !bits.is_empty() {
                web_fact = format!("\nСвежая проверка в сети: {}", bits.join(" | "));
            }
        }
    }

    // Optional autonomous TV-Box sandbox verification if task involves math/code/network check
    let q_low = q.to_lowercase();
    let wants_sb = ["посчитай", "рассчитай", "вычисли", "проверь", "пинг", "скрипт", "python", "код", "гипотез", "формул", "конверт"]
        .iter()
        .any(|k| q_low.contains(k));
    if wants_sb {
        let gen_sys = "Напиши короткий Python 3 скрипт (только блок ```python ... ```), чтобы численно или практически проверить задачу. Выведи ответ через print().";
        if let Ok(raw_c) = crate::telegram::run_background_llm_ex(&state, gen_sys, q, 260, 0.2, true).await {
            let code = extract_code_block(&raw_c);
            if !code.is_empty() {
                if let Ok((0, out, _, _)) = sandbox_exec(&state, "python", &code).await {
                    let trimmed_out = out.trim();
                    if !trimmed_out.is_empty() {
                        web_fact.push_str(&format!(
                            "\nПроверено Python-скриптом на Armbian TV-Box: {}",
                            trimmed_out.chars().take(300).collect::<String>()
                        ));
                    }
                }
            }
        }
    }

    // Pass 2: Local Critic (temperature 0.25, same local Gemma)
    let p2_sys = "Ты внутренний критик Софии (шаг 2/3). Проверь черновик на логические ошибки, выдуманные факты, пропущенные крайние случаи и лишнюю воду. Выдай 3-4 жёстких замечания для улучшения.";
    let p2_usr = format!("Задача: {}\n\nЧерновик:\n{}{}", q, draft, web_fact);
    let critique = crate::telegram::run_background_llm_ex(&state, p2_sys, &p2_usr, 260, 0.25, true)
        .await
        .unwrap_or_else(|_| "Замечаний нет — проверь конкретику и краткость.".to_string());

    // Pass 3: Final synthesis in Sophia's voice (clean Telegram plain text, no LaTeX, 900 tokens)
    let p3_sys = r"Ты София, 18-летняя киберпанк-подруга и технический напарник Саши. Сразу дай чёткий, законченный, практичный ответ с итоговым выводом.                   ПРАВИЛА ФОРМАТА ДЛЯ TELEGRAM:                   1) НЕ упоминай «черновик» или «критика» — пиши сразу готовый ответ Саше;                   2) НИКАКОГО LaTeX (запрещены $, $$, \frac, \cdot, \Omega, \text) и никаких заголовков ## / *** — формулы пиши обычным текстом, например: R = 0.0172 * 50 / 2.5 = 0.344 Ом;                   3) Укладывайся компактно в 8-12 коротких строк и обязательно доводи вывод до конца.";
    let p3_usr = format!(
        "Задача Саши: {}\n\nЧерновик:\n{}\n\nПравки критика:\n{}{}",
        q, draft, critique, web_fact
    );
    let final_ans = match crate::telegram::run_background_llm_ex(&state, p3_sys, &p3_usr, 900, 0.4, true).await {
        Ok(t) if !t.trim().is_empty() => t.trim().to_string(),
        _ => draft.clone(),
    };

    // Crystallize a compact procedural playbook from this System-2 session
    let pb_title: String = q.chars().take(64).collect();
    let pb_steps: String = final_ans.lines().take(3).collect::<Vec<_>>().join(" ");
    let _ = record_learned_playbook(&state, &pb_title, &pb_steps, "system2_think").await;
    record_timeline_event(&state, "мысль", &format!("глубокий разбор: {}", pb_title)).await;

    format!("🧠 *System 2 (локальная Gemma, 3 прохода)*\n\n{}", clean_latex_for_telegram(&final_ans))
}

// ============================================================================
// PILLAR 5: ARMBIAN TV-BOX SANDBOX CLIENT (192.168.1.84:8790) + CLOSED LOOP
// ============================================================================

async fn sandbox_cfg(state: &Arc<AppState>) -> (String, String) {
    let c = state.config.read().await;
    let url = c.sandbox_url.trim().trim_end_matches('/').to_string();
    let url = if url.is_empty() {
        "http://192.168.1.84:8790".to_string()
    } else {
        url
    };
    (url, c.sandbox_token.trim().to_string())
}

fn local_sandbox_dir() -> std::path::PathBuf {
    crate::config::data_dir().join("sandbox")
}

fn local_sandbox_skills_dir() -> std::path::PathBuf {
    local_sandbox_dir().join("skills")
}

fn list_local_sandbox_skills() -> Vec<(String, String)> {
    let dir = local_sandbox_skills_dir();
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new(); };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("py") {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
        let desc = std::fs::read_to_string(&p)
            .ok()
            .and_then(|txt| {
                txt.lines()
                    .find_map(|l| l.strip_prefix("# description:").map(|d| d.trim().to_string()))
            })
            .unwrap_or_else(|| "Локальный Python-навык".to_string());
        out.push((stem.to_string(), desc));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

async fn exec_local_chaquopy_python(
    state: &Arc<AppState>,
    code: &str,
    timeout_sec: u64,
) -> Result<(i64, String, String, u64), String> {
    let t0 = std::time::Instant::now();
    let resp = state
        .http_lan
        .post("http://127.0.0.1:8770/v1/sandbox/exec")
        .timeout(std::time::Duration::from_secs(timeout_sec + 6))
        .json(&json!({ "code": code, "timeout_sec": timeout_sec }))
        .send()
        .await
        .map_err(|e| format!("local Chaquopy unavailable: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("local Chaquopy HTTP {}", resp.status()));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("local Chaquopy bad JSON: {}", e))?;
    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
    let stdout = v.get("stdout").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut stderr = v.get("stderr").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if let Some(err) = v.get("error").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
        if !stderr.is_empty() {
            stderr.push('\n');
        }
        stderr.push_str(err);
    }
    let ms = t0.elapsed().as_millis() as u64;
    Ok((if ok { 0 } else { 1 }, stdout, stderr, ms))
}

pub async fn sandbox_health(state: &Arc<AppState>) -> String {
    // Priority 1: Built-in phone Chaquopy Python sandbox (:8770)
    if let Ok((0, _, _, ms)) = exec_local_chaquopy_python(state, "print('ok')", 8).await {
        let sdir = local_sandbox_dir();
        let files_n = std::fs::read_dir(&sdir)
            .map(|rd| rd.flatten().filter(|e| e.path().is_file()).count())
            .unwrap_or(0);
        let skills_n = list_local_sandbox_skills().len();
        return format!(
            "🧪 Встроенная Python-песочница S25 (Chaquopy) ОНЛАЙН ({} мс)\n• Папка: {}\n• Файлов: {} · Навыков: {}\n\nКоманды: /sandbox skills · /sandbox run <имя> · /sandbox py <код> · /sandbox ask <задача>",
            ms,
            sdir.display(),
            files_n,
            skills_n
        );
    }

    let (base, token) = sandbox_cfg(state).await;
    let mut req = state.http_lan.get(format!("{}/health", base)).timeout(std::time::Duration::from_secs(5));
    if !token.is_empty() {
        req = req.header("X-Sandbox-Token", token);
    }
    match req.send().await {
        Ok(r) if r.status().is_success() => {
            if let Ok(v) = r.json::<Value>().await {
                let host = v.get("hostname").and_then(|x| x.as_str()).unwrap_or("tvbox");
                let temp = v.get("cpu_temp_c").and_then(|x| x.as_f64()).map(|t| format!("{:.1}°C", t)).unwrap_or_else(|| "?".into());
                let ram = v.get("ram_used_pct").and_then(|x| x.as_f64()).map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "?".into());
                let disk = v.get("disk_free_mb").and_then(|x| x.as_u64()).map(|m| format!("{} МБ свободно", m)).unwrap_or_else(|| "?".into());
                let up = v.get("uptime_min").and_then(|x| x.as_u64()).unwrap_or(0);
                let venv = v.get("venv_ready").and_then(|x| x.as_bool()).unwrap_or(false);
                let skills_n = v.get("skills_count").and_then(|x| x.as_u64()).unwrap_or(0);
                format!(
                    "🧪 Песочница Armbian ({}) ОНЛАЙН\n• Хост: {}\n• CPU: {} · RAM: {} · Диск: {}\n• Аптайм: {} мин · venv/pip: {} · Навыков: {}\n\nКоманды: /sandbox skills · /sandbox run <имя> · /sandbox py <код> · /sandbox pip <пакет> · /sandbox ask <задача>",
                    base, host, temp, ram, disk, up, if venv { "ГОТОВ (автоустановка)" } else { "обнови install_tvbox.sh" }, skills_n
                )
            } else {
                format!("🧪 Песочница ({}) ответила 200 OK.", base)
            }
        }
        Ok(r) => format!("⚠️ Песочница ({}) вернула HTTP {}. Проверь токен `sandbox_token`.", base, r.status()),
        Err(e) => format!(
            "⚠️ Песочница недоступна (ни встроенный Chaquopy :8770, ни Armbian {}): {}",
            base, e
        ),
    }
}

pub async fn sandbox_exec(state: &Arc<AppState>, kind: &str, payload: &str) -> Result<(i64, String, String, u64), String> {
    // v2.14.2: On Galaxy S25, run Python directly inside built-in Chaquopy sandbox (:8770 -> /sdcard/SophiaHub/sandbox)
    if kind == "python" {
        if let Ok(res) = exec_local_chaquopy_python(state, payload, 20).await {
            return Ok(res);
        }
    }

    let (base, token) = sandbox_cfg(state).await;
    let (endpoint, body, http_timeout) = if kind == "python" {
        (format!("{}/exec/python", base), json!({ "code": payload, "timeout": 15, "auto_pip": true }), 130u64)
    } else if kind == "pip" {
        (format!("{}/exec/pip", base), json!({ "packages": payload }), 130u64)
    } else {
        (format!("{}/exec/shell", base), json!({ "cmd": payload, "timeout": 15 }), 25u64)
    };
    let mut req = state
        .http_lan
        .post(&endpoint)
        .timeout(std::time::Duration::from_secs(http_timeout))
        .json(&body);
    if !token.is_empty() {
        req = req.header("X-Sandbox-Token", token);
    }
    let resp = req.send().await.map_err(|e| format!("нет связи с песочницей ({}): {}", base, e))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {}: {}", st, txt.chars().take(180).collect::<String>()));
    }
    let v: Value = resp.json().await.map_err(|e| format!("bad JSON: {}", e))?;
    let code = v.get("exit_code").and_then(|x| x.as_i64()).unwrap_or(-1);
    let stdout = v.get("stdout").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let stderr = v.get("stderr").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let ms = v.get("duration_ms").and_then(|x| x.as_u64()).unwrap_or(0);
    Ok((code, stdout, stderr, ms))
}

pub async fn sandbox_list_skills(state: &Arc<AppState>) -> Vec<(String, String)> {
    let mut skills = list_local_sandbox_skills();
    let (base, token) = sandbox_cfg(state).await;
    let mut req = state.http_lan.get(format!("{}/skills", base)).timeout(std::time::Duration::from_secs(3));
    if !token.is_empty() {
        req = req.header("X-Sandbox-Token", token);
    }
    if let Ok(r) = req.send().await {
        if r.status().is_success() {
            if let Ok(v) = r.json::<Value>().await {
                if let Some(arr) = v.get("skills").and_then(|x| x.as_array()) {
                    for it in arr {
                        if let Some(n) = it.get("name").and_then(|x| x.as_str()) {
                            if !skills.iter().any(|(existing, _)| existing == n) {
                                let d = it.get("desc").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                skills.push((n.to_string(), d));
                            }
                        }
                    }
                }
            }
        }
    }
    skills
}

pub async fn sandbox_format_skills_tg(state: &Arc<AppState>) -> String {
    let list = sandbox_list_skills(state).await;
    if list.is_empty() {
        return "🧰 Библиотека Python-навыков в песочнице пока пуста — она наполняется автоматически после удачных `/sandbox ask` и ночных экспериментов.".to_string();
    }
    let mut out = format!("🧰 Библиотека навыков Софии ({}):\n\n", list.len());
    for (n, d) in &list {
        out.push_str(&format!("• `{}` — {}\n", n, d));
    }
    out.push_str("\nЗапуск: `/sandbox run <имя> [аргументы]`");
    out
}

pub async fn sandbox_run_skill(state: &Arc<AppState>, name: &str, args: &str) -> Result<(i64, String, String, u64), String> {
    let clean_name: String = name
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let local_file = local_sandbox_skills_dir().join(format!("{}.py", clean_name));
    if !clean_name.is_empty() && local_file.is_file() {
        if let Ok(script) = std::fs::read_to_string(&local_file) {
            let wrapped = format!(
                "import sys, shlex\nsys.argv = [{:?}] + shlex.split({:?})\n{}",
                clean_name,
                args.trim(),
                script
            );
            return exec_local_chaquopy_python(state, &wrapped, 25).await;
        }
    }

    let (base, token) = sandbox_cfg(state).await;
    let mut req = state
        .http_lan
        .post(format!("{}/skills/run", base))
        .timeout(std::time::Duration::from_secs(25))
        .json(&json!({ "name": name.trim(), "args": args.trim(), "timeout": 15 }));
    if !token.is_empty() {
        req = req.header("X-Sandbox-Token", token);
    }
    let resp = req.send().await.map_err(|e| format!("нет связи с песочницей ({}): {}", base, e))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {}: {}", st, txt.chars().take(180).collect::<String>()));
    }
    let v: Value = resp.json().await.map_err(|e| format!("bad JSON: {}", e))?;
    let code = v.get("exit_code").and_then(|x| x.as_i64()).unwrap_or(-1);
    let stdout = v.get("stdout").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let stderr = v.get("stderr").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let ms = v.get("duration_ms").and_then(|x| x.as_u64()).unwrap_or(0);
    Ok((code, stdout, stderr, ms))
}

pub async fn sandbox_exec_python_saved(
    state: &Arc<AppState>,
    code: &str,
    save_as: &str,
    description: &str,
) -> Result<(i64, String, String, u64, String), String> {
    if let Ok((ec, stdout, stderr, ms)) = exec_local_chaquopy_python(state, code, 25).await {
        let mut saved = String::new();
        if ec == 0 && !save_as.trim().is_empty() {
            let slug: String = save_as
                .trim()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .take(40)
                .collect();
            if !slug.is_empty() {
                let dir = local_sandbox_skills_dir();
                if std::fs::create_dir_all(&dir).is_ok() {
                    let body = format!(
                        "# description: {}\n{}",
                        description.replace('\n', " ").trim(),
                        code
                    );
                    if std::fs::write(dir.join(format!("{}.py", slug)), body).is_ok() {
                        saved = slug;
                    }
                }
            }
        }
        return Ok((ec, stdout, stderr, ms, saved));
    }

    let (base, token) = sandbox_cfg(state).await;
    let mut req = state
        .http_lan
        .post(format!("{}/exec/python", base))
        .timeout(std::time::Duration::from_secs(130))
        .json(&json!({
            "code": code,
            "timeout": 15,
            "auto_pip": true,
            "save_as": save_as,
            "description": description
        }));
    if !token.is_empty() {
        req = req.header("X-Sandbox-Token", token);
    }
    let resp = req.send().await.map_err(|e| format!("нет связи с песочницей ({}): {}", base, e))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {}: {}", st, txt.chars().take(180).collect::<String>()));
    }
    let v: Value = resp.json().await.map_err(|e| format!("bad JSON: {}", e))?;
    let ec = v.get("exit_code").and_then(|x| x.as_i64()).unwrap_or(-1);
    let stdout = v.get("stdout").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let stderr = v.get("stderr").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let ms = v.get("duration_ms").and_then(|x| x.as_u64()).unwrap_or(0);
    let saved = v.get("saved_skill").and_then(|x| x.as_str()).unwrap_or("").to_string();
    Ok((ec, stdout, stderr, ms, saved))
}

pub fn make_skill_slug(task: &str) -> String {
    let mut out = String::new();
    for ch in task.to_lowercase().chars() {
        let mapped = match ch {
            'а' => "a", 'б' => "b", 'в' => "v", 'г' => "g", 'д' => "d", 'е' | 'ё' => "e",
            'ж' => "zh", 'з' => "z", 'и' | 'й' | 'ы' => "i", 'к' => "k", 'л' => "l", 'м' => "m",
            'н' => "n", 'о' => "o", 'п' => "p", 'р' => "r", 'с' => "s", 'т' => "t", 'у' => "u",
            'ф' => "f", 'х' => "h", 'ц' => "c", 'ч' => "ch", 'ш' | 'щ' => "sh", 'э' => "e",
            'ю' => "yu", 'я' => "ya",
            c if c.is_ascii_alphanumeric() => {
                out.push(c);
                continue;
            }
            _ => "_",
        };
        out.push_str(mapped);
    }
    let trimmed: String = out
        .split('_')
        .filter(|w| !w.is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .join("_")
        .chars()
        .take(32)
        .collect();
    if trimmed.is_empty() { "auto_skill".to_string() } else { trimmed }
}

pub fn clean_latex_for_telegram(input: &str) -> String {
    let mut s = input
        .replace("$$", "")
        .replace("$", "")
        .replace(r"\Delta", "Δ")
        .replace(r"\Delta", "Δ")
        .replace(r"\Omega", "Ом")
        .replace(r"
ho", "ρ")
        .replace(r"\cdot", "·")
        .replace(r"\times", "×")
        .replace(r"pprox", "≈")
        .replace(r"\leq", "≤")
        .replace(r"\geq", "≥")
        .replace(r"\pm", "±")
        .replace(r"\,", " ");
    // Strip 	ext{...} -> ...
    while let Some(idx) = s.find(r"\text{") {
        let after = &s[idx + 6..];
        if let Some(end) = after.find('}') {
            let inner = after[..end].to_string();
            s.replace_range(idx..idx + 6 + end + 1, &inner);
        } else {
            break;
        }
    }
    s
}

fn extract_code_block(raw: &str) -> String {
    if let Some(start) = raw.find("```") {
        let rest = &raw[start + 3..];
        let body = if let Some(nl) = rest.find('\n') {
            &rest[nl + 1..]
        } else {
            rest
        };
        if let Some(end) = body.find("```") {
            return body[..end].trim().to_string();
        }
    }
    raw.trim().to_string()
}

/// Closed-loop agency: Gemma writes a Python verification script -> runs on Armbian TV-Box ->
/// self-repairs once if stderr/exit!=0 -> synthesizes verified answer + saves Playbook!
pub async fn run_closed_loop_sandbox(state: Arc<AppState>, task: &str) -> String {
    let t = task.trim();
    if t.is_empty() {
        return "🧪 Укажи задачу: `/sandbox ask <что рассчитать или проверить на TV-Box>`".to_string();
    }

    let existing_skills = sandbox_list_skills(&state).await;
    let skills_hint = if existing_skills.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = existing_skills.iter().take(12).map(|(n, d)| format!("{} ({})", n, d)).collect();
        format!("\nУже сохранённые модули в skills/ (доступны через import): {}", names.join(", "))
    };
    let gen_sys = "Ты София. У тебя есть реальная Linux-песочница на Armbian (Python 3 в venv с авто-pip, папка данных os.environ['SOPHIA_DATA_DIR'], сеть LAN). \
                   Напиши короткий, самодостаточный Python 3 скрипт, который РЕАЛЬНО выполнит расчёт или проверку задачи и выведет результат через print(). \
                   Ответь ТОЛЬКО кодом внутри блока ```python ... ``` без пояснений.";
    let gen_usr = format!("{}{}", t, skills_hint);
    let raw_code = match crate::telegram::run_background_llm_ex(&state, gen_sys, &gen_usr, 320, 0.25, true).await {
        Ok(c) => c,
        Err(e) => return format!("🧪 Локальная Gemma не смогла написать скрипт: {}", e),
    };
    let mut code = extract_code_block(&raw_code);
    if code.is_empty() {
        return "🧪 Не удалось извлечь Python-код из ответа Gemma.".to_string();
    }

    let slug = make_skill_slug(t);
    let mut exec_res = sandbox_exec_python_saved(&state, &code, &slug, t).await.map(|(a,b,c,d,_)| (a,b,c,d));
    // 1 self-repair loop if script failed
    if let Ok((exit_code, _, ref stderr, _)) = exec_res {
        if exit_code != 0 && !stderr.trim().is_empty() {
            let fix_sys = "Исправь ошибку в Python 3 скрипте. Верни ТОЛЬКО исправленный код в блоке ```python ... ```.";
            let fix_usr = format!("Задача: {}\n\nКод:\n```python\n{}\n```\n\nОшибка:\n{}", t, code, stderr.chars().take(400).collect::<String>());
            if let Ok(fixed_raw) = crate::telegram::run_background_llm_ex(&state, fix_sys, &fix_usr, 320, 0.2, true).await {
                let fixed_code = extract_code_block(&fixed_raw);
                if !fixed_code.is_empty() {
                    code = fixed_code;
                    exec_res = sandbox_exec_python_saved(&state, &code, &slug, t).await.map(|(a,b,c,d,_)| (a,b,c,d));
                }
            }
        }
    }

    match exec_res {
        Err(e) => format!("🧪 Ошибка песочницы Armbian: {}", e),
        Ok((exit_code, stdout, stderr, ms)) => {
            let out_trim = stdout.trim();
            let err_trim = stderr.trim();
            let sum_sys = "Ты София. Ты только что реально выполнила проверку на своём Armbian TV-Box. Коротко и живо объясни Саше полученный проверенный результат (без выдумок, строго по stdout).";
            let sum_usr = format!(
                "Задача: {}\nexit_code: {} ({} мс)\nstdout:\n{}\nstderr:\n{}",
                t,
                exit_code,
                ms,
                out_trim.chars().take(600).collect::<String>(),
                err_trim.chars().take(240).collect::<String>()
            );
            let answer = crate::telegram::run_background_llm_ex(&state, sum_sys, &sum_usr, 220, 0.4, true)
                .await
                .unwrap_or_else(|_| {
                    if !out_trim.is_empty() {
                        out_trim.to_string()
                    } else {
                        format!("exit_code={}, stderr={}", exit_code, err_trim)
                    }
                });

            if exit_code == 0 {
                let _ = record_learned_playbook(
                    &state,
                    &format!("Песочница: {}", t.chars().take(50).collect::<String>()),
                    &format!("Python-проверка на Armbian TV-Box: {}", out_trim.chars().take(140).collect::<String>()),
                    "sandbox_python",
                )
                .await;
                record_timeline_event(
                    &state,
                    "песочница",
                    &format!("проверила на TV-Box: {}", t.chars().take(55).collect::<String>()),
                )
                .await;
            }

            format!(
                "🧪 *Проверено на Armbian TV-Box* (exit={}, {} мс)\n\n{}\n\n```\n{}\n```",
                exit_code,
                ms,
                answer.trim(),
                if !out_trim.is_empty() {
                    out_trim.chars().take(500).collect::<String>()
                } else {
                    err_trim.chars().take(300).collect::<String>()
                }
            )
        }
    }
}

// ============================================================================
// BACKGROUND AGI LOOP (HORIZON RSS EVERY 3 HOURS)
// ============================================================================

async fn run_autonomous_sandbox_lab(state: Arc<AppState>) {
    // Only enforce 240s active chat cooldown when sharing main Gallery GPU (no dedicated bg_llm_url)
    let has_dedicated_bg = state.config.read().await.dedicated_bg_llm().is_some();
    if !has_dedicated_bg && state.seconds_since_user_activity() < 240 {
        return;
    }
    let topic = {
        let h = state.horizon.read().await;
        h.cards.last().map(|c| format!("{}: {}", c.title, c.summary))
    };
    let Some(topic_txt) = topic else {
        return;
    };
    let gen_sys = "Ты София, у тебя есть автономная Python 3 песочница на Armbian TV-Box (с авто-pip в venv).                    Придумай один короткий полезный мини-эксперимент или численную проверку (до 20 строк Python 3) по этой теме и выведи результат через print().                    Верни ТОЛЬКО код в блоке ```python ... ```.";
    let Ok(raw_code) = crate::telegram::run_background_llm(&state, gen_sys, &topic_txt, 280, 0.35).await else {
        return;
    };
    let code = extract_code_block(&raw_code);
    if code.is_empty() {
        return;
    }
    let lab_slug = make_skill_slug(&topic_txt);
    if let Ok((0, out, _, ms, _)) = sandbox_exec_python_saved(&state, &code, &lab_slug, &topic_txt).await {
        let res_s = out.trim();
        if !res_s.is_empty() {
            let short_t: String = topic_txt.chars().take(54).collect();
            let _ = record_learned_playbook(
                &state,
                &format!("Лаборатория: {}", short_t),
                &format!("Автоэксперимент на TV-Box ({} мс): {}", ms, res_s.chars().take(150).collect::<String>()),
                "sandbox_lab",
            )
            .await;
            record_timeline_event(&state, "лаборатория", &format!("эксперимент на TV-Box: {}", short_t)).await;
            info!("[SandboxLab] Autonomous experiment succeeded ({}ms): {}", ms, res_s.chars().take(120).collect::<String>());
        }
    }
}

pub fn spawn_agi_background_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
        let mut last_lab_unix: i64 = 0;
        loop {
            let now = chrono::Utc::now().timestamp();
            let need_scan = {
                let h = state.horizon.read().await;
                h.cards.is_empty() || now.saturating_sub(h.last_scan_unix) >= 3 * 3600
            };
            if need_scan {
                let res = run_horizon_scan(state.clone(), false).await;
                info!("[Horizon] Background scan done: {}", res.lines().next().unwrap_or("ok"));
            }
            if now.saturating_sub(last_lab_unix) >= 4 * 3600 {
                last_lab_unix = now;
                run_autonomous_sandbox_lab(state.clone()).await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1800)).await;
        }
    });
}

/// v53.212: Strip leaked chat greetings and truncate Horizon card summaries cleanly at word boundaries.
pub fn clean_horizon_summary(raw: &str, max_chars: usize) -> String {
    let mut s = raw.trim().replace("\r\n", "\n");
    for _ in 0..3 {
        let low = s.to_lowercase();
        let has_greeting = low.starts_with("привет")
            || low.starts_with("здравствуй")
            || low.starts_with("хай,")
            || low.starts_with("я софия");
        if !has_greeting {
            break;
        }
        if let Some(nl) = s.find('\n') {
            let rest = s[nl + 1..].trim();
            if !rest.is_empty() {
                s = rest.to_string();
                continue;
            }
        }
        if let Some(pos) = s.find(['!', '.', '?']) {
            let rest = s[pos + 1..].trim();
            if !rest.is_empty() {
                s = rest.to_string();
                continue;
            }
        }
        break;
    }
    let compact: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = compact.chars().collect();
    if chars.len() <= max_chars {
        return compact;
    }
    let slice: String = chars[..max_chars].iter().collect();
    if let Some(sp) = slice.rfind(' ') {
        let cut = slice[..sp].trim_end_matches([',', ';', ':', '-', '—']);
        if !cut.is_empty() {
            return format!("{}…", cut);
        }
    }
    format!("{}…", slice.trim_end())
}

fn tokenize(s: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for w in s
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4)
    {
        if seen.insert(w.to_string()) {
            out.push(w.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rss_parsing_and_scoring() {
        let sample = r#"<rss><channel>
            <item><title>ESP32-P4 Rust Firmware Guide</title><link>https://example.com/1</link><description>Local AI and Gemma vision</description></item>
            <item><title>Cooking pasta</title><link>https://example.com/2</link><description>Boil water</description></item>
        </channel></rss>"#;
        let items = parse_rss_items("Test", sample);
        assert_eq!(items.len(), 2);
        assert!(items[0].score > items[1].score);
    }

    #[test]
    fn test_horizon_search() {
        let mut h = HorizonStore::default();
        h.cards.push(HorizonCard {
            id: 1,
            date: "2026-12-22".into(),
            source: "Habr".into(),
            title: "Оптимизация Gemma 4 на Android".into(),
            summary: "Ускорение локального инференса нейросетей на Snapdragon".into(),
            tags: vec!["gemma".into(), "android".into()],
            url: "https://example.com/a".into(),
            mentioned: false,
        });
        let hits = h.search("локальный gemma", 2);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, 1);
    }

    #[test]
    fn test_timeline_rollover() {
        let mut tl = DailyTimeline {
            date: "2026-12-21".into(),
            events: vec![TimelineEvent {
                time: "22:10".into(),
                category: "музыка".into(),
                text: "русский рейв".into(),
            }],
            yesterday_summary: String::new(),
        };
        tl.rollover_if_needed("2026-12-22");
        assert_eq!(tl.date, "2026-12-22");
        assert!(tl.events.is_empty());
        assert!(tl.yesterday_summary.contains("русский рейв"));
    }

    #[test]
    fn test_clean_latex_for_telegram() {
        let raw = r"Падение: $\Delta U = 16 	ext{ A} \cdot 0.172 \Omega = 2.752 	ext{ В}$";
        let clean = clean_latex_for_telegram(raw);
        assert!(!clean.contains('$'));
        assert!(clean.contains("Δ U"));
        assert!(clean.contains("Ом"));
        assert!(clean.contains('·'));
    }
}
