use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tracing::{info, warn};

use crate::state::AppState;

/// Priority tiers for the single local Gemma E4B (:8770) engine.
/// Interactive chat/voice always preempts background work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmPriority {
    /// Live user chat or voice turn (highest priority; bumps foreground counter).
    Interactive,
    /// Air-raid / SkyWatch critical threat classification (never blocked by idle cooldown).
    CriticalAlert,
    /// Background memory extraction, sleep compute, thought stream, RSS, monitoring.
    Background,
}

pub struct LlmRouterStats {
    pub interactive_calls: AtomicU64,
    pub alert_calls: AtomicU64,
    pub bg_calls: AtomicU64,
    pub bg_skipped_busy: AtomicU64,
    pub errors: AtomicU64,
    pub last_latency_ms: AtomicU64,
    pub last_error: Mutex<String>,
}

impl Default for LlmRouterStats {
    fn default() -> Self {
        Self {
            interactive_calls: AtomicU64::new(0),
            alert_calls: AtomicU64::new(0),
            bg_calls: AtomicU64::new(0),
            bg_skipped_busy: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            last_latency_ms: AtomicU64::new(0),
            last_error: Mutex::new(String::new()),
        }
    }
}

impl LlmRouterStats {
    pub fn snapshot_json(&self) -> Value {
        let last_err = self
            .last_error
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        json!({
            "mode": "local_only",
            "interactive_calls": self.interactive_calls.load(Ordering::Relaxed),
            "alert_calls": self.alert_calls.load(Ordering::Relaxed),
            "bg_calls": self.bg_calls.load(Ordering::Relaxed),
            "bg_skipped_busy": self.bg_skipped_busy.load(Ordering::Relaxed),
            "errors": self.errors.load(Ordering::Relaxed),
            "last_latency_ms": self.last_latency_ms.load(Ordering::Relaxed),
            "last_error": last_err,
        })
    }

    fn record_error(&self, msg: &str) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut g) = self.last_error.lock() {
            *g = msg.chars().take(180).collect();
        }
    }
}

/// Resolves the local Gemma (:8770) OpenAI-compatible `/v1/chat/completions` URL and optional bearer key.
async fn resolve_local_endpoint(state: &Arc<AppState>, priority: LlmPriority) -> (String, String, String) {
    let cfg = state.config.read().await;
    let raw_url = if priority == LlmPriority::Background && !cfg.bg_llm_url.trim().is_empty() {
        cfg.bg_llm_url.trim().to_string()
    } else if !cfg.gallery_llm_url.trim().is_empty() {
        cfg.gallery_llm_url.trim().to_string()
    } else {
        "http://127.0.0.1:8770".to_string()
    };
    let key = if priority == LlmPriority::Background && !cfg.bg_llm_url.trim().is_empty() {
        cfg.bg_llm_api_key.trim().to_string()
    } else {
        cfg.gallery_llm_api_key.trim().to_string()
    };
    let model = if priority == LlmPriority::Background && !cfg.bg_llm_model.trim().is_empty() {
        cfg.bg_llm_model.trim().to_string()
    } else if !cfg.gallery_llm_model.trim().is_empty() {
        cfg.gallery_llm_model.trim().to_string()
    } else {
        "gemma-4".to_string()
    };

    let base = raw_url.trim_end_matches('/');
    let endpoint = if base.ends_with("/v1/chat/completions") {
        base.to_string()
    } else if base.ends_with("/v1") {
        format!("{}/chat/completions", base)
    } else {
        format!("{}/v1/chat/completions", base)
    };
    (endpoint, key, model)
}

/// Unified 100% local Gemma chat completion call with priority gating and foreground preemption.
pub async fn chat_local_messages(
    state: &Arc<AppState>,
    priority: LlmPriority,
    session_id: &str,
    reset_session: bool,
    messages: Value,
    max_tokens: u32,
    temperature: f32,
    timeout_secs: u64,
) -> Result<String, String> {
    let now_u = chrono::Utc::now().timestamp();

    // Background jobs yield if user is actively chatting or sent a message in the last 15s.
    if priority == LlmPriority::Background {
        let fg = state.llm_foreground_count.load(Ordering::Acquire);
        let last_act = state.last_user_activity_unix.load(Ordering::Relaxed);
        if fg > 0 || (last_act > 0 && now_u.saturating_sub(last_act) < 15) {
            state
                .llm_router
                .bg_skipped_busy
                .fetch_add(1, Ordering::Relaxed);
            return Err("local_llm_busy_foreground".to_string());
        }
    }

    // Acquire background semaphore for non-interactive jobs so they strictly serialize.
    let _bg_permit = match priority {
        LlmPriority::Interactive => {
            state.llm_foreground_count.fetch_add(1, Ordering::AcqRel);
            state.last_user_activity_unix.store(now_u, Ordering::Relaxed);
            None
        }
        LlmPriority::CriticalAlert => {
            match tokio::time::timeout(Duration::from_secs(3), state.llm_bg_sem.acquire()).await {
                Ok(Ok(p)) => Some(p),
                _ => None, // Critical alert proceeds even if bg lock is busy
            }
        }
        LlmPriority::Background => {
            match state.llm_bg_sem.try_acquire() {
                Ok(p) => {
                    state.llm_bg_in_flight.store(true, Ordering::Release);
                    Some(p)
                }
                Err(_) => {
                    state
                        .llm_router
                        .bg_skipped_busy
                        .fetch_add(1, Ordering::Relaxed);
                    return Err("local_llm_bg_busy".to_string());
                }
            }
        }
    };

    let t0 = Instant::now();
    let (endpoint, api_key, model) = resolve_local_endpoint(state, priority).await;

    let is_bg = priority != LlmPriority::Interactive;
    let body = json!({
        "model": model,
        "messages": messages,
        "max_tokens": max_tokens,
        "temperature": temperature,
        "stream": false,
        "session_id": session_id,
        "reset_session": reset_session,
        "ephemeral": is_bg && reset_session,
        "enable_thinking": false,
        "thinking_budget": 0,
    });

    let mut req = state
        .http_lan
        .post(&endpoint)
        .timeout(Duration::from_secs(timeout_secs.max(10)))
        .json(&body);
    if !api_key.is_empty() {
        req = req.bearer_auth(&api_key);
    }

    let result = match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                let err = format!("Local Gemma HTTP {}: {}", status, text.chars().take(160).collect::<String>());
                state.llm_router.record_error(&err);
                Err(err)
            } else {
                match serde_json::from_str::<Value>(&text) {
                    Ok(v) => {
                        let content = v["choices"][0]["message"]["content"]
                            .as_str()
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if content.is_empty() {
                            let err = "Local Gemma returned empty content".to_string();
                            state.llm_router.record_error(&err);
                            Err(err)
                        } else {
                            Ok(content)
                        }
                    }
                    Err(e) => {
                        let err = format!("Local Gemma JSON parse error: {}", e);
                        state.llm_router.record_error(&err);
                        Err(err)
                    }
                }
            }
        }
        Err(e) => {
            let err = format!("Local Gemma connect error: {}", e);
            state.llm_router.record_error(&err);
            Err(err)
        }
    };

    // Release foreground/bg tracking cleanly
    match priority {
        LlmPriority::Interactive => {
            state.llm_foreground_count.fetch_sub(1, Ordering::AcqRel);
            state
                .llm_router
                .interactive_calls
                .fetch_add(1, Ordering::Relaxed);
        }
        LlmPriority::CriticalAlert => {
            state
                .llm_router
                .alert_calls
                .fetch_add(1, Ordering::Relaxed);
        }
        LlmPriority::Background => {
            state.llm_bg_in_flight.store(false, Ordering::Release);
            state.llm_router.bg_calls.fetch_add(1, Ordering::Relaxed);
        }
    }

    let elapsed = t0.elapsed().as_millis() as u64;
    state
        .llm_router
        .last_latency_ms
        .store(elapsed, Ordering::Relaxed);
    if result.is_ok() {
        info!(
            priority = ?priority,
            session = session_id,
            ms = elapsed,
            "LlmRouter: local Gemma ok"
        );
    } else if let Err(ref e) = result {
        warn!(priority = ?priority, session = session_id, ms = elapsed, "LlmRouter: {}", e);
    }

    result
}

/// Convenience helper for single-turn text prompt (system + user) via local Gemma.
pub async fn chat_local_text(
    state: &Arc<AppState>,
    priority: LlmPriority,
    session_id: &str,
    reset_session: bool,
    system_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
    temperature: f32,
    timeout_secs: u64,
) -> Result<String, String> {
    let mut msgs = Vec::new();
    if !system_prompt.trim().is_empty() {
        msgs.push(json!({ "role": "system", "content": system_prompt.trim() }));
    }
    msgs.push(json!({ "role": "user", "content": user_prompt.trim() }));
    chat_local_messages(
        state,
        priority,
        session_id,
        reset_session,
        Value::Array(msgs),
        max_tokens,
        temperature,
        timeout_secs,
    )
    .await
}

/// Convenience helper for local multimodal vision prompt (base64 image + text) via local Gemma E4B (:8770).
/// Signals to background workers that an interactive streaming turn (e.g. voice SSE) is active.
pub fn mark_interactive_busy(state: &Arc<AppState>) {
    let now_u = chrono::Utc::now().timestamp();
    state.last_user_activity_unix.store(now_u, Ordering::Relaxed);
}

/// Convenience helper for background LLM calls with optional cooldown bypass (e.g. manual dashboard button).
pub async fn chat_local_text_bg(
    state: &Arc<AppState>,
    session_id: &str,
    system_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
    temperature: f32,
    timeout_secs: u64,
    bypass_cooldown: bool,
) -> Result<String, String> {
    let prio = if bypass_cooldown {
        LlmPriority::CriticalAlert
    } else {
        LlmPriority::Background
    };
    chat_local_text(
        state,
        prio,
        session_id,
        true,
        system_prompt,
        user_prompt,
        max_tokens,
        temperature,
        timeout_secs,
    )
    .await
}

pub async fn chat_local_vision(
    state: &Arc<AppState>,
    priority: LlmPriority,
    session_id: &str,
    prompt: &str,
    image_b64: &str,
    mime: &str,
    max_tokens: u32,
    timeout_secs: u64,
) -> Result<String, String> {
    let data_url = format!("data:{};base64,{}", mime, image_b64);
    let msgs = json!([
        {
            "role": "user",
            "content": [
                { "type": "text", "text": prompt },
                { "type": "image_url", "image_url": { "url": data_url } }
            ]
        }
    ]);
    chat_local_messages(
        state,
        priority,
        session_id,
        true,
        msgs,
        max_tokens,
        0.3,
        timeout_secs,
    )
    .await
}
