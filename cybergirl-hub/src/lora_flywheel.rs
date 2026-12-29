use crate::state::AppState;
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{info, warn};

/// Self-improving LoRA Flywheel:
/// - Collects explicit user corrections (`/fix <better reply>`) as DPO + SFT pairs.
/// - Collects high-utility successful turns (`q_value >= 0.8` or clean tool calls) as SFT pairs.
/// - Strips secrets/tokens before writing to disk (`CYBERGIRL_DATA_DIR/lora/`).
/// - Exports clean Unsloth/TRL-ready JSONL (`sophia_sft.jsonl`, `sophia_dpo.jsonl`).
/// - Provides Regression Guard (`run_regression_eval`) to verify new LoRA checkpoints.

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatTurn {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SftExample {
    pub id: String,
    pub created_at: String,
    pub source: String,
    pub messages: Vec<ChatTurn>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DpoExample {
    pub id: String,
    pub created_at: String,
    pub source: String,
    pub prompt: Vec<ChatTurn>,
    pub chosen: String,
    pub rejected: String,
}

fn lora_dir() -> PathBuf {
    let dir = crate::config::data_dir().join("lora");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn sft_path() -> PathBuf {
    lora_dir().join("lora_sft.jsonl")
}

pub fn dpo_path() -> PathBuf {
    lora_dir().join("lora_dpo.jsonl")
}

/// Redacts common API keys, Telegram bot tokens, Bearer headers, and secret tokens
/// so private credentials never leak into fine-tuning datasets.
pub fn sanitize_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for word in input.split_inclusive(|c: char| c.is_whitespace()) {
        let trimmed = word.trim();
        let trailing = &word[trimmed.len()..];
        let lower = trimmed.to_lowercase();

        let is_secret = trimmed.starts_with("AIza") && trimmed.len() >= 25
            || trimmed.starts_with("hf_") && trimmed.len() >= 20
            || trimmed.starts_with("sk-") && trimmed.len() >= 20
            || trimmed.starts_with("nvapi-") && trimmed.len() >= 20
            || trimmed.starts_with("ghp_") && trimmed.len() >= 20
            || (trimmed.contains(':') && {
                let mut parts = trimmed.splitn(2, ':');
                let left = parts.next().unwrap_or("");
                let right = parts.next().unwrap_or("");
                left.len() >= 8
                    && left.chars().all(|c| c.is_ascii_digit())
                    && right.len() >= 25
            })
            || (lower.starts_with("bearer") && trimmed.len() > 24);

        if is_secret {
            out.push_str("[REDACTED]");
            out.push_str(trailing);
        } else {
            out.push_str(word);
        }
    }
    out
}

fn short_hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{:016x}", h)
}

fn existing_ids(path: &PathBuf) -> HashSet<String> {
    let mut set = HashSet::new();
    let Ok(raw) = fs::read_to_string(path) else {
        return set;
    };
    for line in raw.lines() {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            if let Some(id) = v.get("id").and_then(|x| x.as_str()) {
                set.insert(id.to_string());
            }
        }
    }
    set
}

fn append_jsonl<T: Serialize>(path: &PathBuf, item: &T) -> Result<(), String> {
    let line = serde_json::to_string(item).map_err(|e| format!("JSON serialize error: {}", e))?;
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("Open {} failed: {}", path.display(), e))?;
    writeln!(f, "{}", line).map_err(|e| format!("Write {} failed: {}", path.display(), e))?;
    Ok(())
}

/// Records an explicit `/fix` correction into both `lora_dpo.jsonl` (chosen vs rejected)
/// and `lora_sft.jsonl` (clean messages example for Unsloth/TRL SFTTrainer).
pub fn record_fix(
    system_prompt: &str,
    context_turns: &[ChatTurn],
    rejected_reply: &str,
    chosen_reply: &str,
    source: &str,
) -> Result<Value, String> {
    let chosen_clean = sanitize_secrets(chosen_reply.trim());
    if chosen_clean.is_empty() {
        return Err("Укажи правильный вариант ответа после /fix".to_string());
    }
    let rejected_clean = sanitize_secrets(rejected_reply.trim());

    let mut prompt_turns: Vec<ChatTurn> = Vec::with_capacity(context_turns.len() + 1);
    if !system_prompt.trim().is_empty() {
        prompt_turns.push(ChatTurn {
            role: "system".to_string(),
            content: sanitize_secrets(system_prompt.trim()),
        });
    }
    for t in context_turns {
        let c = sanitize_secrets(t.content.trim());
        if !c.is_empty() {
            prompt_turns.push(ChatTurn {
                role: t.role.clone(),
                content: c,
            });
        }
    }
    if prompt_turns.len() <= 1 {
        prompt_turns.push(ChatTurn {
            role: "user".to_string(),
            content: "(контекст предыдущего сообщения)".to_string(),
        });
    }

    let sig = format!(
        "{}|{}|{}",
        prompt_turns.last().map(|t| t.content.as_str()).unwrap_or(""),
        rejected_clean,
        chosen_clean
    );
    let id = short_hash(&sig);
    let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    let dpo_p = dpo_path();
    let dpo_ids = existing_ids(&dpo_p);
    let mut added_dpo = false;
    if !dpo_ids.contains(&id) {
        let dpo = DpoExample {
            id: id.clone(),
            created_at: now.clone(),
            source: source.to_string(),
            prompt: prompt_turns.clone(),
            chosen: chosen_clean.clone(),
            rejected: rejected_clean,
        };
        append_jsonl(&dpo_p, &dpo)?;
        added_dpo = true;
    }

    let sft_p = sft_path();
    let sft_ids = existing_ids(&sft_p);
    let mut added_sft = false;
    if !sft_ids.contains(&id) {
        let mut msgs = prompt_turns;
        msgs.push(ChatTurn {
            role: "assistant".to_string(),
            content: chosen_clean,
        });
        let sft = SftExample {
            id: id.clone(),
            created_at: now,
            source: format!("fix:{}", source),
            messages: msgs,
        };
        append_jsonl(&sft_p, &sft)?;
        added_sft = true;
    }

    info!(
        "[LoRA Flywheel] recorded /fix id={} (dpo={}, sft={}, source={})",
        id, added_dpo, added_sft, source
    );
    Ok(json!({
        "ok": true,
        "id": id,
        "added_dpo": added_dpo,
        "added_sft": added_sft,
        "stats": stats_json()
    }))
}

/// Records a verified high-utility turn (e.g. from `sleep_memrl` with `q_value >= 0.8`) into `lora_sft.jsonl`.
pub fn record_sft_success(
    system_prompt: &str,
    user_text: &str,
    assistant_reply: &str,
    source: &str,
) -> Result<bool, String> {
    let u = sanitize_secrets(user_text.trim());
    let a = sanitize_secrets(assistant_reply.trim());
    if u.len() < 4 || a.len() < 8 {
        return Ok(false);
    }
    let id = short_hash(&format!("sft|{}|{}", u, a));
    let sft_p = sft_path();
    if existing_ids(&sft_p).contains(&id) {
        return Ok(false);
    }
    let mut msgs = Vec::with_capacity(3);
    if !system_prompt.trim().is_empty() {
        msgs.push(ChatTurn {
            role: "system".to_string(),
            content: sanitize_secrets(system_prompt.trim()),
        });
    }
    msgs.push(ChatTurn {
        role: "user".to_string(),
        content: u,
    });
    msgs.push(ChatTurn {
        role: "assistant".to_string(),
        content: a,
    });
    let item = SftExample {
        id,
        created_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        source: source.to_string(),
        messages: msgs,
    };
    append_jsonl(&sft_p, &item)?;
    Ok(true)
}

fn count_lines(path: &PathBuf) -> usize {
    fs::read_to_string(path)
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

pub fn stats_json() -> Value {
    let sft_p = sft_path();
    let dpo_p = dpo_path();
    let sft_count = count_lines(&sft_p);
    let dpo_count = count_lines(&dpo_p);
    json!({
        "ok": true,
        "sft_count": sft_count,
        "dpo_count": dpo_count,
        "regression_cases": dpo_count,
        "sft_file": sft_p.to_string_lossy(),
        "dpo_file": dpo_p.to_string_lossy(),
        "export_sft_url": "/api/lora/export?format=sft",
        "export_dpo_url": "/api/lora/export?format=dpo",
    })
}

/// Exports clean Unsloth/TRL-ready JSONL (stripped of internal metadata keys if `clean=true`).
pub fn export_jsonl(format: &str) -> Result<String, String> {
    let is_dpo = format.eq_ignore_ascii_case("dpo");
    let path = if is_dpo { dpo_path() } else { sft_path() };
    let Ok(raw) = fs::read_to_string(&path) else {
        return Ok(String::new());
    };
    let mut out = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_dpo {
            if let Ok(item) = serde_json::from_str::<DpoExample>(trimmed) {
                let row = json!({
                    "prompt": item.prompt,
                    "chosen": item.chosen,
                    "rejected": item.rejected,
                });
                if let Ok(s) = serde_json::to_string(&row) {
                    out.push_str(&s);
                    out.push('\n');
                }
            }
        } else if let Ok(item) = serde_json::from_str::<SftExample>(trimmed) {
            let row = json!({
                "messages": item.messages,
            });
            if let Ok(s) = serde_json::to_string(&row) {
                out.push_str(&s);
                out.push('\n');
            }
        }
    }
    Ok(out)
}

fn token_overlap_score(expected: &str, actual: &str) -> f32 {
    let norm = |s: &str| -> HashSet<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .map(|w| w.to_string())
            .collect()
    };
    let exp = norm(expected);
    if exp.is_empty() {
        return 1.0;
    }
    let act = norm(actual);
    let hits = exp.iter().filter(|w| act.contains(*w)).count();
    (hits as f32) / (exp.len() as f32)
}

/// Regression Guard: replays up to `limit` saved `/fix` cases against the active local LLM
/// and compares lexical alignment with `chosen` vs `rejected`.
pub async fn run_regression_eval(state: Arc<AppState>, limit: usize) -> Value {
    let path = dpo_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return json!({
            "ok": true,
            "evaluated": 0,
            "passed": 0,
            "message": "Пока нет сохранённых /fix кейсов для проверки."
        });
    };
    let cases: Vec<DpoExample> = raw
        .lines()
        .filter_map(|l| serde_json::from_str::<DpoExample>(l).ok())
        .rev()
        .take(limit.clamp(1, 20))
        .collect();
    if cases.is_empty() {
        return json!({
            "ok": true,
            "evaluated": 0,
            "passed": 0,
            "message": "Пока нет сохранённых /fix кейсов для проверки."
        });
    }

    let cfg = state.config.read().await.clone();
    let base = if cfg.gallery_llm_url.trim().is_empty() {
        "http://127.0.0.1:8770".to_string()
    } else {
        cfg.gallery_llm_url.trim().trim_end_matches('/').to_string()
    };
    let endpoint = if base.ends_with("/v1/chat/completions") {
        base
    } else if base.ends_with("/v1") {
        format!("{}/chat/completions", base)
    } else {
        format!("{}/v1/chat/completions", base)
    };
    let model = if cfg.gallery_llm_model.trim().is_empty() {
        "local-model".to_string()
    } else {
        cfg.gallery_llm_model.trim().to_string()
    };

    let mut results = Vec::new();
    let mut passed = 0usize;

    for c in &cases {
        let msgs: Vec<Value> = c
            .prompt
            .iter()
            .map(|t| json!({ "role": t.role, "content": t.content }))
            .collect();
        let mut req = state
            .http_lan
            .post(&endpoint)
            .timeout(std::time::Duration::from_secs(45))
            .json(&json!({
                "model": model,
                "messages": msgs,
                "temperature": 0.2,
                "max_tokens": 256,
                "stream": false
            }));
        if !cfg.gallery_llm_api_key.trim().is_empty() {
            req = req.bearer_auth(cfg.gallery_llm_api_key.trim());
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                let body: Value = resp.json().await.unwrap_or(Value::Null);
                let reply = body["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let chosen_sim = token_overlap_score(&c.chosen, &reply);
                let rejected_sim = if c.rejected.is_empty() {
                    0.0
                } else {
                    token_overlap_score(&c.rejected, &reply)
                };
                let ok_case = chosen_sim >= 0.25 && chosen_sim >= rejected_sim;
                if ok_case {
                    passed += 1;
                }
                results.push(json!({
                    "id": c.id,
                    "pass": ok_case,
                    "chosen_score": (chosen_sim * 100.0).round() / 100.0,
                    "rejected_score": (rejected_sim * 100.0).round() / 100.0,
                    "reply_preview": reply.chars().take(160).collect::<String>(),
                }));
            }
            Ok(resp) => {
                warn!("[LoRA Eval] HTTP {} for case {}", resp.status(), c.id);
                results.push(json!({
                    "id": c.id,
                    "pass": false,
                    "error": format!("HTTP {}", resp.status())
                }));
            }
            Err(e) => {
                warn!("[LoRA Eval] error for case {}: {}", c.id, e);
                results.push(json!({
                    "id": c.id,
                    "pass": false,
                    "error": e.to_string()
                }));
            }
        }
    }

    json!({
        "ok": true,
        "model": model,
        "evaluated": cases.len(),
        "passed": passed,
        "pass_rate_pct": ((passed as f32) * 100.0 / (cases.len() as f32)).round(),
        "results": results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_secrets_redacts_api_keys_and_tg_tokens() {
        let raw = "Мой ключ AIzaSyD1234567890abcdefghijklmno и бот 123456789:AAH1234567890abcdefghijklmnopqr и hf_abcdefghijklmnopqrstuvwxyz123456";
        let clean = sanitize_secrets(raw);
        assert!(!clean.contains("AIzaSyD"));
        assert!(!clean.contains("123456789:AAH"));
        assert!(!clean.contains("hf_abc"));
        assert!(clean.contains("[REDACTED]"));
        assert!(clean.contains("Мой ключ"));
    }

    #[test]
    fn token_overlap_prefers_matching_answer() {
        let chosen = "Включи люстру в комнате через Tuya";
        let good = "Хорошо, включаю люстру в комнате через Tuya!";
        let bad = "Погода в Запорожье сегодня солнечная";
        assert!(token_overlap_score(chosen, good) > token_overlap_score(chosen, bad));
    }
}
