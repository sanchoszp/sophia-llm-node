use serde_json::{json, Value};
use tracing::{info, warn};

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
        .replace("&laquo;", "«")
        .replace("&raquo;", "»")
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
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
    let decoded = decode_html_entities(&out);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn remove_tag_blocks(html: &str, tag: &str) -> String {
    let lower = html.to_lowercase();
    let open_pat = format!("<{}", tag);
    let close_pat = format!("</{}>", tag);
    let mut result = String::with_capacity(html.len());
    let mut pos = 0;

    while pos < html.len() {
        if let Some(rel_start) = lower[pos..].find(&open_pat) {
            let start = pos + rel_start;
            result.push_str(&html[pos..start]);
            if let Some(rel_end) = lower[start..].find(&close_pat) {
                pos = start + rel_end + close_pat.len();
            } else {
                break;
            }
        } else {
            result.push_str(&html[pos..]);
            break;
        }
    }
    result
}

fn extract_between<'a>(text: &'a str, start_pat: &str, end_pat: &str) -> Option<&'a str> {
    let s = text.find(start_pat)? + start_pat.len();
    let rest = &text[s..];
    let e = rest.find(end_pat)?;
    Some(&rest[..e])
}

fn strip_cdata(s: &str) -> String {
    let t = s.trim();
    let inner = if t.starts_with("<![CDATA[") && t.ends_with("]]>") {
        &t[9..t.len() - 3]
    } else {
        t
    };
    decode_html_entities(inner).trim().to_string()
}

fn is_news_query(q: &str) -> bool {
    let l = q.to_lowercase();
    [
        "новост", "новин", "сводк", "сегодня", "сьогодні",
        "обстрел", "обстріл", "происшеств", "событи", "події",
        "news", "today", "latest", "headlines",
    ]
    .iter()
    .any(|kw| l.contains(kw))
}

async fn fetch_google_news_rss(client: &reqwest::Client, query: &str, max_items: usize) -> Vec<Value> {
    let url = format!(
        "https://news.google.com/rss/search?q={}&hl=ru&gl=UA&ceid=UA:ru",
        url_encode(query)
    );
    let Ok(resp) = client
        .get(&url)
        .header("Accept-Language", "ru-RU,ru;q=0.9,uk;q=0.8")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(xml) = resp.text().await else {
        return Vec::new();
    };

    let mut items = Vec::new();
    let mut cursor = 0usize;
    while items.len() < max_items {
        let Some(rel_start) = xml[cursor..].find("<item>") else {
            break;
        };
        let item_start = cursor + rel_start + 6;
        let Some(rel_end) = xml[item_start..].find("</item>") else {
            break;
        };
        let block = &xml[item_start..item_start + rel_end];
        cursor = item_start + rel_end + 7;

        let title = extract_between(block, "<title>", "</title>")
            .map(strip_cdata)
            .unwrap_or_default();
        let pub_date = extract_between(block, "<pubDate>", "</pubDate>")
            .map(strip_cdata)
            .unwrap_or_default();
        let link = extract_between(block, "<link>", "</link>")
            .map(strip_cdata)
            .unwrap_or_default();
        let source = if let Some(src_pos) = block.find("<source") {
            let sblk = &block[src_pos..];
            extract_between(sblk, ">", "</source>")
                .map(strip_cdata)
                .unwrap_or_default()
        } else {
            String::new()
        };

        if !title.is_empty() {
            items.push(json!({
                "title": title,
                "published": pub_date,
                "source": source,
                "snippet": if source.is_empty() { pub_date.clone() } else { format!("{} ({})", source, pub_date) },
                "url": link,
            }));
        }
    }
    items
}


fn unwrap_redirect_url(raw: &str) -> String {
    let cleaned = decode_html_entities(raw).trim().to_string();
    if let Some(u) = extract_between(&cleaned, "uddg=", "&") {
        return percent_decode(u);
    }
    if let Some(pos) = cleaned.find("uddg=") {
        return percent_decode(&cleaned[pos + 5..]);
    }
    if cleaned.contains("bing.com/apiclick") || cleaned.contains("bing.com/ck/") {
        if let Some(u) = extract_between(&cleaned, "&url=", "&") {
            let dec = percent_decode(u);
            if dec.starts_with("http") {
                return dec;
            }
        }
        if let Some(pos) = cleaned.find("&url=") {
            let dec = percent_decode(&cleaned[pos + 5..]);
            if dec.starts_with("http") {
                return dec;
            }
        }
    }
    cleaned
}

fn is_spam_or_junk_url(u: &str) -> bool {
    let low = u.to_lowercase();
    const BAD: &[&str] = &[
        "xhamster", "pornhub", "xvideos", "xnxx", "anysex", "redtube", "youporn",
        "onlyfans", "chaturbate", "bongacams", "accounts.ukr.net", "/login", "/signin",
        "support/download/drivers", "products/software/adrenalin",
    ];
    BAD.iter().any(|b| low.contains(b))
}

async fn fetch_brave_html(client: &reqwest::Client, query: &str, max_items: usize) -> Vec<Value> {
    let url = format!(
        "https://search.brave.com/search?q={}&source=web",
        url_encode(query)
    );
    let Ok(resp) = client
        .get(&url)
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "en-US,en;q=0.9,ru;q=0.8,uk;q=0.7")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(body) = resp.text().await else {
        return Vec::new();
    };

    let mut items = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    while items.len() < max_items {
        let Some(rel) = body[cursor..].find("data-type=\"web\"") else {
            break;
        };
        let abs = cursor + rel;
        let mut safe_end = (abs + 4500).min(body.len());
        while safe_end < body.len() && !body.is_char_boundary(safe_end) {
            safe_end += 1;
        }
        let block = &body[abs..safe_end];
        if let Some(href) = extract_between(block, "href=\"https://", "\"") {
            let full_url = format!("https://{}", decode_html_entities(href));
            if !full_url.contains("search.brave.com")
                && !is_spam_or_junk_url(&full_url)
                && !seen.iter().any(|x| x == &full_url)
            {
                let title = extract_between(block, "class=\"title", "</div>")
                    .and_then(|s| s.find('>').map(|i| strip_tags(&s[i + 1..])))
                    .unwrap_or_default();
                let snippet = extract_between(block, "class=\"snippet-description", "</div>")
                    .and_then(|s| s.find('>').map(|i| strip_tags(&s[i + 1..])))
                    .unwrap_or_default();
                if !title.is_empty() {
                    seen.push(full_url.clone());
                    items.push(json!({
                        "title": title,
                        "snippet": snippet,
                        "url": full_url,
                    }));
                }
            }
        }
        cursor = abs + 20;
        while cursor < body.len() && !body.is_char_boundary(cursor) {
            cursor += 1;
        }
    }
    items
}

async fn fetch_ddg_lite(client: &reqwest::Client, query: &str, max_items: usize) -> Vec<Value> {
    let Ok(resp) = client
        .post("https://lite.duckduckgo.com/lite/")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept-Language", "ru-RU,ru;q=0.9,uk;q=0.8,en;q=0.7")
        .header("Origin", "https://lite.duckduckgo.com")
        .header("Referer", "https://lite.duckduckgo.com/")
        .body(format!("q={}&kl=", url_encode(query)))
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(body) = resp.text().await else {
        return Vec::new();
    };

    let mut results = Vec::new();
    let mut cursor = 0usize;
    while results.len() < max_items {
        let next_sq = body[cursor..].find("class='result-link'");
        let next_dq = body[cursor..].find("class=\"result-link\"");
        let rel = match (next_sq, next_dq) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let abs = cursor + rel;
        // Look backwards up to 350 bytes for <a ... href=
        let back_start = abs.saturating_sub(350);
        let mut safe_back = back_start;
        while safe_back > 0 && !body.is_char_boundary(safe_back) {
            safe_back -= 1;
        }
        let mut safe_end = (abs + 2000).min(body.len());
        while safe_end < body.len() && !body.is_char_boundary(safe_end) {
            safe_end += 1;
        }
        let pre = &body[safe_back..abs];
        let post = &body[abs..safe_end];

        let href_raw = pre
            .rsplit("href=\"")
            .next()
            .and_then(|s| s.split('"').next())
            .or_else(|| pre.rsplit("href='").next().and_then(|s| s.split('\'').next()))
            .or_else(|| extract_between(post, "href=\"", "\""))
            .or_else(|| extract_between(post, "href='", "'"))
            .unwrap_or("");
        let title_raw = extract_between(post, ">", "</a>").unwrap_or("");
        let title = strip_tags(title_raw);
        let url = unwrap_redirect_url(href_raw);

        let snippet = if let Some(sn_pos) = post.find("result-snippet") {
            let sn_block = &post[sn_pos..];
            let sn_raw = extract_between(sn_block, ">", "</td>")
                .or_else(|| extract_between(sn_block, ">", "</div>"))
                .unwrap_or("");
            strip_tags(sn_raw)
        } else {
            String::new()
        };

        if !title.is_empty() && url.starts_with("http") {
            results.push(json!({
                "title": title,
                "snippet": snippet,
                "url": url,
            }));
        }

        cursor = abs + 20;
        while cursor < body.len() && !body.is_char_boundary(cursor) {
            cursor += 1;
        }
    }
    results
}

/// Live web search via Google News RSS (for news/fresh queries) + DuckDuckGo HTML + Wikipedia fallback.
pub async fn web_search(query: &str) -> Value {
    let q = query.trim();
    if q.is_empty() {
        return json!({ "ok": false, "error": "Empty query" });
    }

    info!("Web search: {}", q);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut results: Vec<Value> = Vec::new();

    // 0. For news / today queries, use Google News RSS first (fresh dated headlines, no CAPTCHA)
    if is_news_query(q) {
        let mut rss_q = q.to_string();
        if !rss_q.contains("when:") {
            // Strip exact numeric/month dates that rarely appear verbatim in headlines, use when:2d
            let cleaned: Vec<&str> = q
                .split_whitespace()
                .filter(|w| {
                    let lw = w.to_lowercase();
                    !matches!(
                        lw.as_str(),
                        "сегодня" | "сьогодні" | "сводка" | "за" | "today"
                            | "января" | "февраля" | "марта" | "апреля" | "мая" | "июня"
                            | "июля" | "августа" | "сентября" | "октября" | "ноября" | "декабря"
                    ) && !lw.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == '/')
                })
                .collect();
            if !cleaned.is_empty() {
                rss_q = format!("{} when:2d", cleaned.join(" "));
            }
        }
        let rss_items = fetch_google_news_rss(&client, &rss_q, 7).await;
        if !rss_items.is_empty() {
            info!("Google News RSS returned {} fresh items for '{}'", rss_items.len(), rss_q);
            return json!({
                "ok": true,
                "provider": "google_news_rss",
                "query": q,
                "count": rss_items.len(),
                "results": rss_items,
            });
        }
    }

    let mut provider = "none";

    // 1. DuckDuckGo Lite (POST) — fast, clean, proven reliable
    let lite_items = fetch_ddg_lite(&client, q, 5).await;
    if !lite_items.is_empty() {
        info!("DDG Lite returned {} results for '{}'", lite_items.len(), q);
        results = lite_items;
        provider = "ddg_lite";
    }

    // 2. Brave Search HTML fallback
    if results.is_empty() {
        let brave_items = fetch_brave_html(&client, q, 6).await;
        if !brave_items.is_empty() {
            info!("Brave Search returned {} results for '{}'", brave_items.len(), q);
            results = brave_items;
            provider = "brave_html";
        }
    }

    // 3. DuckDuckGo HTML search
    if results.is_empty() {
        let ddg_url = format!("https://html.duckduckgo.com/html/?q={}", url_encode(q));
        if let Ok(resp) = client
            .get(&ddg_url)
            .header("Accept-Language", "ru-RU,ru;q=0.9,uk;q=0.8,en;q=0.7")
            .send()
            .await
        {
            if let Ok(body) = resp.text().await {
                let mut cursor = 0usize;
                while results.len() < 5 {
                    let Some(idx) = body[cursor..].find("class=\"result__a\"") else {
                        break;
                    };
                    let abs = cursor + idx;
                    let mut safe_end = (abs + 2400).min(body.len());
                    while safe_end < body.len() && !body.is_char_boundary(safe_end) {
                        safe_end += 1;
                    }
                    let block = &body[abs..safe_end];

                    let title_raw = extract_between(block, ">", "</a>").unwrap_or("");
                    let title = strip_tags(title_raw);
                    let href_raw = extract_between(block, "href=\"", "\"").unwrap_or("");
                    let url = unwrap_redirect_url(href_raw);

                    let snippet = if let Some(sn_pos) = block.find("class=\"result__snippet\"") {
                        let sn_block = &block[sn_pos..];
                        let sn_raw = extract_between(sn_block, ">", "</a>")
                            .or_else(|| extract_between(sn_block, ">", "</span>"))
                            .or_else(|| extract_between(sn_block, ">", "</div>"))
                            .unwrap_or("");
                        strip_tags(sn_raw)
                    } else {
                        String::new()
                    };

                    if !title.is_empty() && url.starts_with("http") {
                        results.push(json!({
                            "title": title,
                            "snippet": snippet,
                            "url": url,
                        }));
                    }

                    cursor = abs + 20;
                    while cursor < body.len() && !body.is_char_boundary(cursor) {
                        cursor += 1;
                    }
                }
                if !results.is_empty() {
                    provider = "ddg_html";
                }
            }
        }
    }

    // 4. Fallback to Wikipedia Search API (auto-select RU or EN by script)
    if results.is_empty() {
        warn!("Bing/DDG returned 0 results for '{}', trying Wikipedia fallback", q);
        let has_cyrillic = q.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
        let wiki_host = if has_cyrillic { "ru.wikipedia.org" } else { "en.wikipedia.org" };
        let wiki_url = format!(
            "https://{}/w/api.php?action=query&list=search&format=json&srlimit=4&srsearch={}",
            wiki_host,
            url_encode(q)
        );
        if let Ok(resp) = client.get(&wiki_url).send().await {
            if let Ok(v) = resp.json::<Value>().await {
                if let Some(arr) = v.pointer("/query/search").and_then(|x| x.as_array()) {
                    for item in arr {
                        let title = item.get("title").and_then(|x| x.as_str()).unwrap_or("");
                        let snip = strip_tags(item.get("snippet").and_then(|x| x.as_str()).unwrap_or(""));
                        if !title.is_empty() {
                            results.push(json!({
                                "title": title,
                                "snippet": snip,
                                "url": format!("https://{}/wiki/{}", wiki_host, url_encode(title)),
                            }));
                        }
                    }
                }
            }
        }
        if !results.is_empty() {
            provider = "wikipedia";
        }
    }

    json!({
        "ok": true,
        "provider": provider,
        "query": q,
        "count": results.len(),
        "results": results,
    })
}

/// Fetches a webpage and extracts up to 3500 characters of clean readable text.
pub async fn fetch_webpage(url: &str) -> Value {
    let u = url.trim();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return json!({ "ok": false, "error": "URL must start with http:// or https://" });
    }

    info!("Fetching webpage: {}", u);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let resp = match client.get(u).send().await {
        Ok(r) => r,
        Err(e) => return json!({ "ok": false, "error": format!("Ошибка загрузки: {}", e) }),
    };

    let status = resp.status().as_u16();
    let body = match resp.text().await {
        Ok(t) => t,
        Err(e) => return json!({ "ok": false, "error": format!("Ошибка чтения: {}", e) }),
    };

    let cleaned = remove_tag_blocks(&body, "script");
    let cleaned = remove_tag_blocks(&cleaned, "style");
    let cleaned = remove_tag_blocks(&cleaned, "noscript");
    let text = strip_tags(&cleaned);

    let truncated: String = text.chars().take(3500).collect();
    json!({
        "ok": true,
        "status": status,
        "url": u,
        "content": truncated,
    })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}


/// Resolves inbrowse binary path (checks next to cybergirl-hub.exe first if default "inbrowse").
pub fn resolve_inbrowse_bin(configured: &str) -> String {
    let trimmed = configured.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inbrowse") || trimmed.eq_ignore_ascii_case("inbrowse.exe") {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let local = dir.join("inbrowse.exe");
                if local.exists() {
                    return local.to_string_lossy().to_string();
                }
            }
        }
        return "inbrowse".to_string();
    }
    trimmed.to_string()
}

pub async fn check_inbrowse(configured: &str) -> bool {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(String, bool, std::time::Instant)>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((ref prev_cfg, ok, ts)) = *guard {
            if prev_cfg == configured && ts.elapsed() < std::time::Duration::from_secs(300) {
                return ok;
            }
        }
    }
    let bin = resolve_inbrowse_bin(configured);
    let ok = tokio::process::Command::new(&bin)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false);
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((configured.to_string(), ok, std::time::Instant::now()));
    }
    ok
}

/// Fetches a webpage using Inbrowse (real V8 JS + stealth + clean Markdown JSON),
/// falling back to lightweight reqwest HTML fetch if Inbrowse is not installed.
pub async fn fetch_webpage_smart(url: &str, inbrowse_path: &str) -> Value {
    let u = url.trim();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return json!({ "ok": false, "error": "URL must start with http:// or https://" });
    }

    #[cfg(target_os = "android")]
    {
        if let Ok(c) = reqwest::Client::builder().timeout(std::time::Duration::from_secs(22)).build() {
            if let Ok(resp) = c.post("http://127.0.0.1:8770/v1/browser/fetch").json(&json!({ "url": u })).send().await {
                if let Ok(v) = resp.json::<Value>().await {
                    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                        return v;
                    }
                }
            }
        }
        return fetch_webpage(u).await;
    }

    let bin = resolve_inbrowse_bin(inbrowse_path);
    info!("Inbrowse fetch (--stealth --dump json): {}", u);
    let out_res = tokio::process::Command::new(&bin)
        .args([
            "--stealth",
            "fetch",
            "--quiet",
            "--timeout",
            "20",
            "--dump",
            "json",
            u,
        ])
        .output()
        .await;

    if let Ok(out) = out_res {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if let Ok(v) = serde_json::from_str::<Value>(&stdout) {
                let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let final_url = v.get("url").and_then(|x| x.as_str()).unwrap_or(u).to_string();
                let raw_content = v.get("content").and_then(|x| x.as_str()).unwrap_or("");
                let content: String = raw_content.chars().take(4500).collect();
                let links = v.get("links").cloned().unwrap_or_else(|| json!({}));
                return json!({
                    "ok": true,
                    "engine": "inbrowse-v8-stealth",
                    "url": final_url,
                    "title": title,
                    "content": content,
                    "links_count": links.as_object().map(|m| m.len()).unwrap_or(0),
                });
            }
            let text: String = stdout.chars().take(4500).collect();
            if !text.trim().is_empty() {
                return json!({
                    "ok": true,
                    "engine": "inbrowse-v8-stealth",
                    "url": u,
                    "content": text,
                });
            }
        } else {
            let err_s = String::from_utf8_lossy(&out.stderr);
            warn!("Inbrowse fetch failed ({}), falling back to reqwest", err_s.trim());
        }
    }

    fetch_webpage(u).await
}

/// Evaluates JavaScript on a live webpage via Inbrowse V8 engine and returns the JSON result.
pub async fn browser_eval(url: &str, js: &str, inbrowse_path: &str) -> Value {
    let u = url.trim();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return json!({ "ok": false, "error": "URL must start with http:// or https://" });
    }
    #[cfg(target_os = "android")]
    {
        if let Ok(c) = reqwest::Client::builder().timeout(std::time::Duration::from_secs(22)).build() {
            if let Ok(resp) = c.post("http://127.0.0.1:8770/v1/browser/eval").json(&json!({ "url": u, "js": js })).send().await {
                if let Ok(v) = resp.json::<Value>().await {
                    return v;
                }
            }
        }
        return json!({ "ok": false, "error": "Android WebView browser unavailable on :8770" });
    }

    let bin = resolve_inbrowse_bin(inbrowse_path);
    info!("Inbrowse eval on {}: {}", u, js);
    let out = match tokio::process::Command::new(&bin)
        .args([
            "--stealth",
            "fetch",
            "--quiet",
            "--timeout",
            "20",
            "--eval",
            js,
            u,
        ])
        .output()
        .await
    {
        Ok(o) => o,
        Err(e) => return json!({ "ok": false, "error": format!("Inbrowse не найден ({}): {}", bin, e) }),
    };

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return json!({ "ok": false, "error": err });
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let truncated: String = stdout.chars().take(4000).collect();
    json!({ "ok": true, "url": u, "result": truncated })
}

/// Captures a rendered 1280x720 PNG screenshot of any JS webpage using Inbrowse.
pub async fn browser_screenshot_png(url: &str, inbrowse_path: &str) -> Result<Vec<u8>, String> {
    let u = url.trim();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return Err("URL must start with http:// or https://".to_string());
    }
    #[cfg(target_os = "android")]
    {
        let c = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(24))
            .build()
            .map_err(|e| e.to_string())?;
        let resp = c
            .post("http://127.0.0.1:8770/v1/browser/screenshot")
            .json(&json!({ "url": u }))
            .send()
            .await
            .map_err(|e| format!("WebView screenshot HTTP error: {}", e))?;
        if resp.status().is_success() {
            let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
            if bytes.len() > 100 {
                return Ok(bytes.to_vec());
            }
        }
        return Err("WebView screenshot failed on Android :8770".to_string());
    }

    let bin = resolve_inbrowse_bin(inbrowse_path);
    let tmp = std::env::temp_dir().join(format!("inbrowse_shot_{}.png", uuid::Uuid::new_v4()));
    let tmp_str = tmp.to_string_lossy().to_string();

    info!("Inbrowse screenshot: {} -> {}", u, tmp_str);
    let out = tokio::process::Command::new(&bin)
        .args([
            "--stealth",
            "fetch",
            "--quiet",
            "--timeout",
            "25",
            "--screenshot",
            &tmp_str,
            u,
        ])
        .output()
        .await
        .map_err(|e| format!("Inbrowse не найден ({}): {}", bin, e))?;

    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Inbrowse screenshot error: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }

    let bytes = std::fs::read(&tmp).map_err(|e| format!("Не удалось прочитать скриншот: {}", e))?;
    let _ = std::fs::remove_file(&tmp);
    Ok(bytes)
}
