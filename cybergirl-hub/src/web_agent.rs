use std::path::PathBuf;
use std::sync::Arc;
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::config::AppConfig;
use crate::state::AppState;

// ============================================================================
//  1. LLM HELPER (Local E4B :8770 FIRST -> Gemini Flash fallback)
// ============================================================================

fn strip_thoughts(raw: &str) -> String {
    let mut s = raw.to_string();
    while let Some(a) = s.find("<thought>") {
        if let Some(b_rel) = s[a..].find("</thought>") {
            s.replace_range(a..a + b_rel + "</thought>".len(), "");
        } else {
            s.truncate(a);
            break;
        }
    }
    s.trim().to_string()
}

async fn call_agent_llm(
    client: &reqwest::Client,
    cfg: &AppConfig,
    system_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
    temperature: f32,
) -> Result<(String, &'static str), String> {
    // 0. v53.229: Try dedicated secondary background LLM node (Qwen 3.8 4B with tuned sampling) first
    if let Some((bg_base, bg_model)) = cfg.dedicated_bg_llm() {
        let url = format!("{}/v1/chat/completions", bg_base);
        let body = crate::config::build_bg_qwen_payload(
            &bg_model,
            json!([
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ]),
            temperature as f64,
            max_tokens,
        );
        if let Ok(resp) = crate::config::apply_bearer_auth(
            client.post(&url),
            &cfg.bg_llm_api_key,
        )
            .json(&body)
            .timeout(std::time::Duration::from_secs(75))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if let Some(raw) = v.pointer("/choices/0/message/content").and_then(|x| x.as_str()) {
                        let clean = crate::config::strip_bg_thinking_tags(raw);
                        if !clean.is_empty() {
                            return Ok((clean, "BG-LLM"));
                        }
                    }
                }
            }
        }
    }

    // 1. Fallback to main Gemma GPU (:8770) if dedicated BG LLM is offline or timed out
    let g_raw = cfg.gallery_llm_url.trim().trim_end_matches('/');
    if !g_raw.is_empty() {
        let url = format!("{}/v1/chat/completions", g_raw);
        let model = if cfg.gallery_llm_model.trim().is_empty() {
            "default"
        } else {
            cfg.gallery_llm_model.trim()
        };
        let mut body = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ],
            "session_id": "bg_worker",
            "ephemeral": true,
            "reset_session": true,
            "enable_thinking": false,
            "thinking_budget": 0,
            "temperature": temperature,
            "max_tokens": max_tokens
        });
        cfg.apply_gallery_params(&mut body, true);
        if let Ok(resp) = crate::config::apply_bearer_auth(
            client.post(&url),
            &cfg.gallery_llm_api_key,
        )
            .json(&body)
            .timeout(std::time::Duration::from_secs(55))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if let Some(raw) = v.pointer("/choices/0/message/content").and_then(|x| x.as_str()) {
                        let clean = strip_thoughts(raw);
                        if !clean.is_empty() {
                            return Ok((clean, "E4B"));
                        }
                    }
                }
            }
        }
    }

    // 2. Fallback to Gemini Flash if configured
    if !cfg.gemini_api_key.trim().is_empty() {
        let model = if cfg.gemini_chat_model.trim().is_empty() {
            "gemini-2.5-flash".to_string()
        } else {
            cfg.gemini_chat_model.trim().to_string()
        };
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
            model,
            cfg.gemini_api_key.trim()
        );
        let full_prompt = format!("{}\n\n{}", system_prompt, user_prompt);
        let body = json!({
            "contents": [{ "role": "user", "parts": [{ "text": full_prompt }] }],
            "generationConfig": {
                "temperature": temperature,
                "maxOutputTokens": max_tokens
            }
        });
        let resp = client
            .post(&url)
            .json(&body)
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("Gemini HTTP error: {}", e))?;
        if resp.status().is_success() {
            let v: Value = resp.json().await.map_err(|e| e.to_string())?;
            if let Some(raw) = v.pointer("/candidates/0/content/parts/0/text").and_then(|x| x.as_str()) {
                let clean = strip_thoughts(raw);
                if !clean.is_empty() {
                    return Ok((clean, "Gemini"));
                }
            }
        }
    }

    Err("Нет связи ни с локальной E4B (:8770), ни с Gemini API".to_string())
}


/// Ultimate fallback: Gemini Flash with live Google Search Grounding (`tools: [{"google_search": {}}]`).
async fn call_gemini_grounded_research(
    client: &reqwest::Client,
    cfg: &AppConfig,
    goal: &str,
) -> Result<(String, Vec<String>), String> {
    let key = cfg.gemini_api_key.trim();
    if key.is_empty() {
        return Err("Gemini API key не задан".to_string());
    }
    let model = if cfg.gemini_chat_model.trim().is_empty() {
        "gemini-2.5-flash".to_string()
    } else {
        cfg.gemini_chat_model.trim().to_string()
    };
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
        model, key
    );
    let prompt = format!(
        "Ты — София, обращайся к Саше на «ты» (мужской род), о себе — в женском роде. Без приветствий вроде «Привет! Я София» — сразу к сути. Сегодня {}.\nЗадача: «{}»\nИспользуй Google Search, чтобы найти реальные бенчмарки, цифры, цены и факты. Ответь по-русски, структурированно, без Markdown-звёздочек ** (чистый текст с эмодзи для Telegram):\n1) 🎯 Главный вывод (1–2 предложения)\n2) 📊 Конкретные цифры, бенчмарки, плюсы/минусы (списком)\n3) ⚠️ Подводные камни (если есть)\nОбъём: 130–260 слов, ёмко и по делу.",
        Local::now().format("%d.%m.%Y"),
        goal
    );
    let body = json!({
        "contents": [{ "role": "user", "parts": [{ "text": prompt }] }],
        "tools": [{ "google_search": {} }],
        "generationConfig": {
            "temperature": 0.3,
            "maxOutputTokens": 900
        }
    });
    let resp = client
        .post(&url)
        .json(&body)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("Gemini Grounding HTTP error: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("Gemini Grounding HTTP {}", resp.status()));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    let mut text_parts = Vec::new();
    if let Some(parts) = v.pointer("/candidates/0/content/parts").and_then(|x| x.as_array()) {
        for p in parts {
            if let Some(t) = p.get("text").and_then(|x| x.as_str()) {
                text_parts.push(t);
            }
        }
    }
    let clean = strip_thoughts(&text_parts.join("\n")).replace("**", "");
    if clean.is_empty() {
        return Err("Пустой ответ от Gemini Grounding".to_string());
    }

    let mut urls: Vec<String> = Vec::new();
    if let Some(chunks) = v
        .pointer("/candidates/0/groundingMetadata/groundingChunks")
        .and_then(|x| x.as_array())
    {
        for ch in chunks {
            if let Some(u) = ch.pointer("/web/uri").and_then(|x| x.as_str()) {
                let u_str = u.trim().to_string();
                if !u_str.is_empty() && !urls.iter().any(|x| x == &u_str) {
                    urls.push(u_str);
                    if urls.len() >= 4 {
                        break;
                    }
                }
            }
        }
    }
    Ok((clean, urls))
}

// ============================================================================
//  2. MULTI-STEP WEB RESEARCH AGENT (/research <задача>)
// ============================================================================

async fn send_progress_msg(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    text: &str,
) -> Option<i64> {
    let url = format!("https://api.telegram.org/bot{}/sendMessage", token);
    let resp = client
        .post(&url)
        .json(&json!({ "chat_id": chat_id, "text": text }))
        .send()
        .await
        .ok()?;
    let v: Value = resp.json().await.ok()?;
    v.pointer("/result/message_id").and_then(|x| x.as_i64())
}

async fn update_progress_msg(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    msg_id: Option<i64>,
    text: &str,
    kb: Option<Value>,
) {
    if let Some(mid) = msg_id {
        let mut payload = json!({
            "chat_id": chat_id,
            "message_id": mid,
            "text": text,
            "disable_web_page_preview": true
        });
        if let Some(markup) = kb {
            payload["reply_markup"] = markup;
        }
        let url = format!("https://api.telegram.org/bot{}/editMessageText", token);
        let _ = client.post(&url).json(&payload).send().await;
    } else if let Some(markup) = kb {
        let _ = crate::tg_features::send_message_markup(client, token, chat_id, text, markup).await;
    } else {
        let _ = crate::telegram::send_telegram_text(client, token, chat_id, text).await;
    }
}

fn is_readable_url(u: &str) -> bool {
    let low = u.to_lowercase();
    if !low.starts_with("http://") && !low.starts_with("https://") {
        return false;
    }
    const SKIP: &[&str] = &[
        "youtube.com/watch", "youtu.be/", ".pdf", ".zip", ".jpg", ".png", ".mp4",
        "instagram.com/", "tiktok.com/", "facebook.com/login",
        "/support/download/drivers", "/download/drivers", "/products/software/adrenalin",
        "drivers.html", "/downloads/", "microsoft.com/en-us/download",
        "xhamster", "pornhub", "xvideos", "xnxx", "anysex", "accounts.ukr.net", "/login",
    ];
    !SKIP.iter().any(|s| low.contains(s))
}

fn score_search_hit(hit: &SearchHit, goal: &str, query: &str) -> i32 {
    let hay = format!("{} {} {}", hit.title, hit.snippet, hit.url).to_lowercase();
    let mut score = 0i32;

    // Extract meaningful tokens (>= 3 chars) from goal & query
    let mut tokens: Vec<String> = Vec::new();
    for src in [goal, query] {
        for raw in src.split(|c: char| !c.is_alphanumeric()) {
            let t = raw.to_lowercase();
            if t.chars().count() >= 3 && !matches!(t.as_str(), "для" | "или" | "как" | "что" | "the" | "and" | "for" | "with" | "сравнить") {
                if !tokens.contains(&t) {
                    tokens.push(t);
                }
            }
        }
    }
    for t in &tokens {
        if hay.contains(t.as_str()) {
            score += 4;
        }
    }
    // Bonus for rich technical/discussion/review sources
    let ulow = hit.url.to_lowercase();
    for good in ["reddit.com", "github.com", "huggingface.co", "notebookcheck", "tomshardware", "phoronix", "medium.com", "habr.com", "olx.ua", "rozetka", "hotline.ua", "gsmarena", "nanoreview"] {
        if ulow.contains(good) {
            score += 5;
        }
    }
    // Penalize generic vendor homepages / generic wikipedia stubs when query has specific tech terms
    if ulow.contains("wikipedia.org/wiki/") && tokens.len() >= 3 {
        score -= 4;
    }
    if ulow.ends_with(".com/") || ulow.ends_with(".com") {
        score -= 6;
    }
    score
}

async fn plan_search_queries(
    client: &reqwest::Client,
    cfg: &AppConfig,
    goal: &str,
) -> Vec<String> {
    let sys = "Ты планировщик веб-поиска. Верни СТРОГО JSON-массив из 3 коротких точных запросов (3–6 слов каждый, без лишнего текста). Для технических тем (процессоры, LLM, бенчмарки, модели вроде Gemma/Llama) пиши запросы на АНГЛИЙСКОМ и учитывай целевую платформу (например mobile/on-device/E2B/E4B для смартфонов). Для цен и покупок в Украине — на русском/украинском.";
    let usr = format!("Задача пользователя: «{}»\nПример ответа: [\"запрос 1\", \"запрос 2\"]", goal);
    if let Ok((raw, _)) = call_agent_llm(client, cfg, sys, &usr, 140, 0.2).await {
        let cleaned = raw
            .trim()
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim();
        if let (Some(a), Some(b)) = (cleaned.find('['), cleaned.rfind(']')) {
            if b > a {
                if let Ok(arr) = serde_json::from_str::<Vec<String>>(&cleaned[a..=b]) {
                    let qs: Vec<String> = arr
                        .into_iter()
                        .map(|q| q.trim().to_string())
                        .filter(|q| q.chars().count() >= 3)
                        .take(3)
                        .collect();
                    if !qs.is_empty() {
                        return qs;
                    }
                }
            }
        }
    }
    vec![goal.to_string()]
}

#[derive(Clone)]
struct SearchHit {
    title: String,
    url: String,
    snippet: String,
}

/// Runs the full 4-step Web Research Agent and updates a single Telegram message with live progress.
pub async fn run_web_research_telegram(
    client: reqwest::Client,
    state: Arc<AppState>,
    token: String,
    chat_id: i64,
    goal: String,
) {
    let cfg = state.config.read().await.clone();
    let goal_clean = goal.trim().to_string();
    if goal_clean.is_empty() {
        let _ = crate::telegram::send_telegram_text(
            &client,
            &token,
            chat_id,
            "Напиши задачу после команды, например:\n`/research лучший LiFePO4 12V 100Ah в Украине до 12000 грн`\nили передай прямую ссылку:\n`/research https://... разбери плюсы и минусы`",
        )
        .await;
        return;
    }

    let msg_id = send_progress_msg(
        &client,
        &token,
        chat_id,
        &format!("🕵️‍♀️ Веб-агент: запускаю ресёрч…\n🎯 {}", goal_clean),
    )
    .await;

    info!("Web research started: {}", goal_clean);
    state
        .push_log("tool", format!("🕵️‍♀️ Веб-ресёрч: {}", goal_clean.chars().take(80).collect::<String>()))
        .await;

    // Check if user directly provided one or more URLs
    let direct_urls: Vec<String> = goal_clean
        .split_whitespace()
        .filter(|w| w.starts_with("http://") || w.starts_with("https://"))
        .map(|w| w.trim_end_matches(|c: char| c == ',' || c == ')' || c == '.').to_string())
        .take(3)
        .collect();

    let mut hits: Vec<SearchHit> = Vec::new();
    let mut urls_to_read: Vec<String> = Vec::new();

    if !direct_urls.is_empty() {
        urls_to_read = direct_urls;
        update_progress_msg(
            &client,
            &token,
            chat_id,
            msg_id,
            &format!("🕵️‍♀️ Шаг 1/2: Открываю {} прямых ссылок через Inbrowse…", urls_to_read.len()),
            None,
        )
        .await;
    } else {
        // Step 1: Plan 2-3 focused search queries
        update_progress_msg(
            &client,
            &token,
            chat_id,
            msg_id,
            &format!("🕵️‍♀️ Шаг 1/4: Планирую поисковые запросы…\n🎯 {}", goal_clean),
            None,
        )
        .await;
        let queries = plan_search_queries(&client, &cfg, &goal_clean).await;

        // Step 2: Run web_search concurrently
        update_progress_msg(
            &client,
            &token,
            chat_id,
            msg_id,
            &format!(
                "🕵️‍♀️ Шаг 2/4: Ищу в сети ({} запроса)…\n• {}",
                queries.len(),
                queries.join("\n• ")
            ),
            None,
        )
        .await;

        let mut search_results = Vec::new();
        for (idx, q) in queries.iter().enumerate() {
            if idx > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            search_results.push(crate::web_tools::web_search(q).await);
        }

        // Group and score hits per query so every sub-query gets fair representation
        let mut per_query_hits: Vec<Vec<(i32, SearchHit)>> = Vec::new();
        for (q_idx, res) in search_results.iter().enumerate() {
            let q_str = queries.get(q_idx).map(|s| s.as_str()).unwrap_or(&goal_clean);
            let mut q_bucket: Vec<(i32, SearchHit)> = Vec::new();
            if let Some(arr) = res.get("results").and_then(|v| v.as_array()) {
                for item in arr {
                    let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                    let url = item.get("url").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                    let snippet = item.get("snippet").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                    if url.is_empty() || !is_readable_url(&url) {
                        continue;
                    }
                    let h = SearchHit { title, url, snippet };
                    let sc = score_search_hit(&h, &goal_clean, q_str);
                    q_bucket.push((sc, h));
                }
            }
            q_bucket.sort_by(|a, b| b.0.cmp(&a.0));
            per_query_hits.push(q_bucket);
        }

        // Round-robin merge across all queries (highest-scored first from each query)
        let mut seen_urls: Vec<String> = Vec::new();
        for rank in 0..6 {
            for bucket in &per_query_hits {
                if let Some((_sc, h)) = bucket.get(rank) {
                    if !seen_urls.iter().any(|u| u == &h.url) {
                        seen_urls.push(h.url.clone());
                        hits.push(h.clone());
                        if hits.len() >= 12 {
                            break;
                        }
                    }
                }
            }
            if hits.len() >= 12 {
                break;
            }
        }

        // Pick top 1 best URL from each query first, up to 3-4 total (preferring distinct domains)
        let mut seen_domains: Vec<String> = Vec::new();
        for rank in 0..3 {
            for bucket in &per_query_hits {
                if let Some((sc, h)) = bucket.get(rank) {
                    if *sc < 0 && !urls_to_read.is_empty() {
                        continue;
                    }
                    let dom = h.url.split('/').nth(2).unwrap_or("").to_lowercase();
                    if urls_to_read.iter().any(|u| u == &h.url) {
                        continue;
                    }
                    if rank == 0 && seen_domains.iter().any(|d| d == &dom) && per_query_hits.len() > 1 {
                        continue;
                    }
                    seen_domains.push(dom);
                    urls_to_read.push(h.url.clone());
                    if urls_to_read.len() >= 3 {
                        break;
                    }
                }
            }
            if urls_to_read.len() >= 3 {
                break;
            }
        }
        // Fallback fill if domain-diversity skipped too much
        if urls_to_read.len() < 3 {
            for h in &hits {
                if !urls_to_read.iter().any(|u| u == &h.url) {
                    urls_to_read.push(h.url.clone());
                    if urls_to_read.len() >= 3 {
                        break;
                    }
                }
            }
        }

        // Step 3: Read top 3 pages concurrently via fetch_webpage_smart (Inbrowse V8 + reqwest fallback)
        update_progress_msg(
            &client,
            &token,
            chat_id,
            msg_id,
            &format!(
                "🕵️‍♀️ Шаг 3/4: Нашла {} результатов, открываю топ-{} страниц для проверки фактов…",
                hits.len(),
                urls_to_read.len()
            ),
            None,
        )
        .await;
    }

    let inbrowse = cfg.inbrowse_path.clone();
    let mut page_futs = Vec::new();
    for u in &urls_to_read {
        let u_c = u.clone();
        let ib_c = inbrowse.clone();
        page_futs.push(async move {
            let v = crate::web_tools::fetch_webpage_smart(&u_c, &ib_c).await;
            (u_c, v)
        });
    }
    let pages = futures_util::future::join_all(page_futs).await;

    let mut sources_block = String::new();
    let mut verified_urls: Vec<String> = Vec::new();

    if !hits.is_empty() {
        sources_block.push_str("=== СНИППЕТЫ ПОИСКА ===\n");
        for (i, h) in hits.iter().take(8).enumerate() {
            sources_block.push_str(&format!(
                "[S{}] {} | {}\n{}\n",
                i + 1,
                h.title,
                h.url,
                h.snippet.chars().take(220).collect::<String>()
            ));
        }
        sources_block.push('\n');
    }

    sources_block.push_str("=== ОТКРЫТЫЕ СТРАНИЦЫ ===\n");
    for (i, (u, v)) in pages.iter().enumerate() {
        let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
        let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("");
        let content = v.get("content").and_then(|x| x.as_str()).unwrap_or("");
        if ok && !content.trim().is_empty() {
            verified_urls.push(u.clone());
            let excerpt: String = content.chars().take(1700).collect();
            sources_block.push_str(&format!(
                "\n--- Источник {} ({}) ---\nURL: {}\n{}\n",
                i + 1,
                title,
                u,
                excerpt
            ));
        }
    }

    if verified_urls.is_empty() && hits.is_empty() {
        if !cfg.gemini_api_key.trim().is_empty() {
            update_progress_msg(
                &client,
                &token,
                chat_id,
                msg_id,
                "🕵️‍♀️ Бесплатные поисковики не ответили — переключаюсь на Google Search (Gemini Grounding)…",
                None,
            )
            .await;
            if let Ok((report, g_urls)) = call_gemini_grounded_research(&client, &cfg, &goal_clean).await {
                let src_footer = if g_urls.is_empty() {
                    String::new()
                } else {
                    let ls: Vec<String> = g_urls
                        .iter()
                        .enumerate()
                        .map(|(i, u)| format!("{}. {}", i + 1, u))
                        .collect();
                    format!("\n\n🔗 Источники:\n{}", ls.join("\n"))
                };
                let full = format!(
                    "🕵️‍♀️ Ресёрч [Google Grounding]: {}\n\n{}{}",
                    goal_clean.chars().take(70).collect::<String>(),
                    report,
                    src_footer
                );
                let trimmed_out: String = full.chars().take(3950).collect();
                {
                    let mut last = state.last_research_text.write().await;
                    *last = format!("Ресёрч ({}): {}", goal_clean, report.chars().take(350).collect::<String>());
                }
                let kb = json!({
                    "inline_keyboard": [[
                        { "text": "💾 Сохранить в архив", "callback_data": "r:save" }
                    ]]
                });
                update_progress_msg(&client, &token, chat_id, msg_id, &trimmed_out, Some(kb)).await;
                state.push_log("ai", format!("🕵️‍♀️ Ресёрч завершён [Google Grounding]: {}", goal_clean)).await;
                return;
            }
        }
        update_progress_msg(
            &client,
            &token,
            chat_id,
            msg_id,
            &format!("😕 Не удалось найти рабочие источники по запросу «{}». Попробуй переформулировать.", goal_clean),
            None,
        )
        .await;
        return;
    }

    // Step 4: Synthesize structured report via local E4B (or Gemini fallback)
    update_progress_msg(
        &client,
        &token,
        chat_id,
        msg_id,
        &format!(
            "🕵️‍♀️ Шаг 4/4: Прочитала {} страниц — сверяю факты и собираю выжимку…",
            verified_urls.len()
        ),
        None,
    )
    .await;

    let synth_sys = "Ты — София, обращайся к Саше на «ты» (мужской род), о себе — в женском роде. Без приветствий вроде «Привет! Я София» — сразу к сути. Отвечай практически и полно на всю задачу: если в статьях описана только часть картины (например, только тяжёлая десктопная модель), обязательно учти и компактные/мобильные варианты, опираясь на реальные характеристики железа. НИКОГДА не вставляй в текст технические метки вроде (S1), (S4), [S2]. Не используй Markdown-звёздочки **.";
    let synth_user = format!(
        "Задача Саши: «{}»\nТекущая дата: {}\n\nНайденные материалы из сети:\n{}\n\nСделай практичный, структурированный отчёт для Telegram (без меток S1/S2 в тексте!):\n1) 🎯 Главный вывод (1–2 предложения по сути задачи)\n2) 📊 Сравнение и реальные сценарии (что потянет каждый вариант, какие размеры моделей/конфиги реально подойдут, конкретные цифры из источников)\n3) ⚠️ Подводные камни и на что обратить внимание\nОбъём: 150–280 слов, ёмко и по делу.",
        goal_clean,
        Local::now().format("%d.%m.%Y"),
        sources_block.chars().take(7200).collect::<String>()
    );

    match call_agent_llm(&client, &cfg, synth_sys, &synth_user, 780, 0.3).await {
        Ok((report, backend)) => {
            let clean_report = report.replace("**", "");
            let mut links_list = verified_urls.clone();
            if links_list.is_empty() {
                links_list = hits.iter().take(3).map(|h| h.url.clone()).collect();
            }
            let src_footer = if links_list.is_empty() {
                String::new()
            } else {
                let ls: Vec<String> = links_list
                    .iter()
                    .enumerate()
                    .map(|(i, u)| format!("{}. {}", i + 1, u))
                    .collect();
                format!("\n\n🔗 Источники:\n{}", ls.join("\n"))
            };

            let full = format!(
                "🕵️‍♀️ Ресёрч [{}]: {}\n\n{}{}",
                backend,
                goal_clean.chars().take(70).collect::<String>(),
                clean_report,
                src_footer
            );
            // Telegram message limit is 4096 chars
            let trimmed_out: String = full.chars().take(3950).collect();

            // Cache latest research summary in Vault? Offer 1-tap inline button!
            {
                let mut last = state.last_research_text.write().await;
                *last = format!("Ресёрч ({}): {}", goal_clean, clean_report.chars().take(350).collect::<String>());
            }

            let kb = json!({
                "inline_keyboard": [[
                    { "text": "💾 Сохранить в архив", "callback_data": "r:save" }
                ]]
            });
            update_progress_msg(&client, &token, chat_id, msg_id, &trimmed_out, Some(kb)).await;
            state.push_log("ai", format!("🕵️‍♀️ Ресёрч завершён [{}]: {}", backend, goal_clean)).await;
        }
        Err(e) => {
            update_progress_msg(
                &client,
                &token,
                chat_id,
                msg_id,
                &format!("⚠️ Страницы загрузила, но LLM не ответила: {}", e),
                None,
            )
            .await;
        }
    }
}

// ============================================================================
//  3. BACKGROUND WEB & PRICE WATCHER (/watchweb & /monitors)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebMonitor {
    pub id: u64,
    pub target: String,      // URL or search query
    pub condition: String,   // e.g. "цена ниже 9000 грн" or "появилось в наличии"
    pub interval_min: u64,   // 10..1440
    pub last_check_ts: i64,
    pub last_fp: u64,
    pub last_verdict: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WebMonitorStore {
    pub next_id: u64,
    pub monitors: Vec<WebMonitor>,
}

impl WebMonitorStore {
    pub fn file_path() -> PathBuf {
        crate::config::data_dir().join("sophia_web_monitors.json")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(mut s) = serde_json::from_str::<Self>(&raw) {
                if s.next_id == 0 {
                    s.next_id = s.monitors.iter().map(|m| m.id).max().unwrap_or(0) + 1;
                }
                return s;
            }
        }
        Self { next_id: 1, monitors: Vec::new() }
    }

    pub fn save(&self) {
        let p = Self::file_path();
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(p, &s);
        }
    }

    pub fn add(&mut self, target: String, condition: String, interval_min: u64) -> WebMonitor {
        if self.next_id == 0 {
            self.next_id = self.monitors.iter().map(|m| m.id).max().unwrap_or(0) + 1;
        }
        let id = self.next_id;
        self.next_id += 1;
        let m = WebMonitor {
            id,
            target,
            condition,
            interval_min: interval_min.clamp(10, 1440),
            last_check_ts: 0,
            last_fp: 0,
            last_verdict: "ожидает первой проверки".to_string(),
            enabled: true,
        };
        self.monitors.push(m.clone());
        self.save();
        m
    }

    pub fn delete(&mut self, id: u64) -> bool {
        let before = self.monitors.len();
        self.monitors.retain(|m| m.id != id);
        if self.monitors.len() != before {
            self.save();
            true
        } else {
            false
        }
    }
}

fn text_fingerprint(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes().iter().take(4000) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Parses `/watchweb <interval> <url_or_query> | <condition>`
pub fn parse_watchweb_command(arg: &str) -> Option<(u64, String, String)> {
    let trimmed = arg.trim();
    let (left, cond_raw) = trimmed.split_once('|')?;
    let condition = cond_raw.trim().to_string();
    if condition.is_empty() {
        return None;
    }
    let mut parts = left.trim().splitn(2, char::is_whitespace);
    let first = parts.next()?.trim().to_lowercase();
    let rest = parts.next().unwrap_or("").trim();

    let (interval_min, target) = if let Some(m) = first.strip_suffix("м").or_else(|| first.strip_suffix("m")).or_else(|| first.strip_suffix("мин")) {
        if let Ok(n) = m.parse::<u64>() {
            (n.clamp(10, 1440), rest.to_string())
        } else {
            (60, left.trim().to_string())
        }
    } else if let Some(h) = first.strip_suffix("ч").or_else(|| first.strip_suffix("h")) {
        if let Ok(n) = h.parse::<u64>() {
            ((n * 60).clamp(10, 1440), rest.to_string())
        } else {
            (60, left.trim().to_string())
        }
    } else {
        (60, left.trim().to_string())
    };

    if target.is_empty() {
        return None;
    }
    Some((interval_min, target, condition))
}

/// Evaluates one WebMonitor immediately. Returns `Ok((matched, verdict, url))`.
pub async fn check_web_monitor_once(
    client: &reqwest::Client,
    state: &Arc<AppState>,
    mon: &WebMonitor,
    force_eval: bool,
) -> Result<(bool, String, String, u64), String> {
    let cfg = state.config.read().await.clone();
    let (content, final_url) = if mon.target.starts_with("http://") || mon.target.starts_with("https://") {
        let v = crate::web_tools::fetch_webpage_smart(&mon.target, &cfg.inbrowse_path).await;
        let txt = v.get("content").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if txt.trim().is_empty() {
            return Err("Страница не загрузилась".to_string());
        }
        (txt.chars().take(3200).collect::<String>(), mon.target.clone())
    } else {
        let res = crate::web_tools::web_search(&mon.target).await;
        let mut buf = String::new();
        let mut first_url = String::new();
        if let Some(arr) = res.get("results").and_then(|v| v.as_array()) {
            for (i, item) in arr.iter().take(5).enumerate() {
                let t = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let u = item.get("url").and_then(|v| v.as_str()).unwrap_or("");
                let sn = item.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
                if first_url.is_empty() && !u.is_empty() {
                    first_url = u.to_string();
                }
                buf.push_str(&format!("{}. {} | {}\n{}\n", i + 1, t, u, sn));
            }
        }
        if buf.trim().is_empty() {
            return Err("Поиск не дал результатов".to_string());
        }
        (buf, first_url)
    };

    let fp = text_fingerprint(&content);
    if !force_eval && fp == mon.last_fp && mon.last_check_ts > 0 {
        return Ok((false, "Без изменений".to_string(), final_url, fp));
    }

    let sys = "Ты веб-монитор. Проверь, выполняется ли условие пользователя на основе текста страницы/поиска. Верни СТРОГО JSON: {\"matched\": true/false, \"summary\": \"1-2 коротких предложения по-русски с цифрами/ценой/фактом\"}";
    let usr = format!(
        "Условие срабатывания: «{}»\n\nТекст:\n{}",
        mon.condition, content
    );
    let (raw, _) = call_agent_llm(client, &cfg, sys, &usr, 180, 0.1).await?;
    let cleaned = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let slice = if let (Some(a), Some(b)) = (cleaned.find('{'), cleaned.rfind('}')) {
        if b >= a { &cleaned[a..=b] } else { cleaned }
    } else {
        cleaned
    };
    let parsed: Value = serde_json::from_str(slice).unwrap_or_else(|_| json!({ "matched": false, "summary": cleaned }));
    let matched = parsed.get("matched").and_then(|v| v.as_bool()).unwrap_or(false);
    let summary = parsed
        .get("summary")
        .and_then(|v| v.as_str())
        .unwrap_or("Проверено")
        .trim()
        .to_string();

    Ok((matched, summary, final_url, fp))
}

pub async fn build_monitors_message(state: &Arc<AppState>) -> (String, Value) {
    let store = state.web_monitors.read().await.clone();
    if store.monitors.is_empty() {
        return (
            "📡 Веб-мониторов пока нет.\n\nДобавить монитор:\n`/watchweb 30м https://... | цена ниже 9000 грн`\n`/watchweb 2ч LiFePO4 100Ah Украина | цена ниже 10000`".to_string(),
            json!({ "inline_keyboard": [] }),
        );
    }
    let mut lines = vec![format!("📡 Активные веб-мониторы ({}):", store.monitors.len())];
    let mut rows: Vec<Vec<Value>> = Vec::new();
    for m in &store.monitors {
        lines.push(format!(
            "\n• #{} (раз в {} мин)\n  🎯 {}\n  ⚡ Условие: {}\n  📝 Статус: {}",
            m.id,
            m.interval_min,
            m.target.chars().take(65).collect::<String>(),
            m.condition,
            m.last_verdict.chars().take(80).collect::<String>()
        ));
        rows.push(vec![
            json!({ "text": format!("🔄 Проверить #{}", m.id), "callback_data": format!("m:run:{}", m.id) }),
            json!({ "text": format!("🗑 Удалить #{}", m.id), "callback_data": format!("m:del:{}", m.id) }),
        ]);
    }
    (lines.join("\n"), json!({ "inline_keyboard": rows }))
}

/// Spawns background web/price monitor loop checking due monitors every 60s.
pub fn spawn_web_monitor_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .user_agent("CyberGirl-Hub/1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let cfg = state.config.read().await.clone();
            let token = cfg.telegram_bot_token.trim().to_string();
            let chats = cfg.parsed_telegram_chats();
            if token.is_empty() || chats.is_empty() {
                continue;
            }

            let now_ts = chrono::Utc::now().timestamp();
            let due_monitors: Vec<WebMonitor> = {
                let s = state.web_monitors.read().await;
                s.monitors
                    .iter()
                    .filter(|m| m.enabled && (now_ts - m.last_check_ts) >= (m.interval_min as i64 * 60))
                    .cloned()
                    .collect()
            };

            for mon in due_monitors {
                match check_web_monitor_once(&client, &state, &mon, false).await {
                    Ok((matched, summary, url, fp)) => {
                        {
                            let mut s = state.web_monitors.write().await;
                            if let Some(m) = s.monitors.iter_mut().find(|x| x.id == mon.id) {
                                m.last_check_ts = now_ts;
                                m.last_fp = fp;
                                m.last_verdict = summary.clone();
                                s.save();
                            }
                        }
                        if matched {
                            let alert_txt = format!(
                                "🔔 Сработал веб-монитор #{}!\n⚡ Условие: {}\n📌 {}\n🔗 {}",
                                mon.id, mon.condition, summary, url
                            );
                            for &cid in &chats {
                                let _ = crate::telegram::send_telegram_text(&client, &token, cid, &alert_txt).await;
                            }
                            state.push_log("alert", format!("🔔 Веб-монитор #{}: {}", mon.id, summary)).await;
                        }
                    }
                    Err(e) => {
                        warn!("WebMonitor #{} error: {}", mon.id, e);
                        let mut s = state.web_monitors.write().await;
                        if let Some(m) = s.monitors.iter_mut().find(|x| x.id == mon.id) {
                            m.last_check_ts = now_ts;
                            m.last_verdict = format!("ошибка: {}", e.chars().take(50).collect::<String>());
                            s.save();
                        }
                    }
                }
            }
        }
    });
}
