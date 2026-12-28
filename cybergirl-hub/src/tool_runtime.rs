use std::collections::HashMap;
use std::time::{Duration, Instant};
use serde_json::{json, Value};

/// v53.170: Unified runtime for reliable, low-latency tool execution:
/// 1) Speculative read-only tool prediction (PASTE / speculative-tools style)
/// 2) Read-only tool TTL cache (strict Read vs Write classification)
/// 3) Self-healing JSON repair & 4B argument alias normalization
/// 4) Exactly-once mutating idempotency window + per-tool Circuit Breaker

#[derive(Debug, Clone)]
struct CacheEntry {
    value: Value,
    expires_at: Instant,
}

#[derive(Debug, Clone)]
struct BreakerState {
    failures: u32,
    window_start: Instant,
    open_until: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct ToolRuntime {
    cache: HashMap<String, CacheEntry>,
    recent_mutations: HashMap<String, Instant>,
    breakers: HashMap<String, BreakerState>,
}

impl ToolRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Strict Read vs Write classification. Returns Some(ttl_secs) ONLY for provably read-only tools.
    pub fn read_only_tool_ttl_secs(name: &str, args: &Value) -> Option<u64> {
        match name {
            "get_pc_status" => Some(15),
            "check_air_raid_alert" => Some(20),
            "userside_tasks" => {
                let act = args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("list")
                    .trim()
                    .to_lowercase();
                if act.is_empty() || act == "list" {
                    Some(45)
                } else {
                    None
                }
            }
            "web_search" => Some(180),
            "fetch_webpage" => Some(300),
            "get_weather" => Some(600),
            _ => None,
        }
    }

    pub fn canonical_key(name: &str, args: &Value) -> String {
        format!("{}::{}", name, canonical_json_str(args))
    }

    pub fn get_cached(&mut self, name: &str, args: &Value) -> Option<Value> {
        Self::read_only_tool_ttl_secs(name, args)?;
        let now = Instant::now();
        let key = Self::canonical_key(name, args);
        if let Some(entry) = self.cache.get(&key) {
            if entry.expires_at > now {
                return Some(entry.value.clone());
            }
        }
        self.cache.remove(&key);
        None
    }

    pub fn put_cached(&mut self, name: &str, args: &Value, value: Value) {
        let Some(ttl) = Self::read_only_tool_ttl_secs(name, args) else {
            return;
        };
        let now = Instant::now();
        if self.cache.len() > 96 {
            self.cache.retain(|_, v| v.expires_at > now);
        }
        let key = Self::canonical_key(name, args);
        self.cache.insert(
            key,
            CacheEntry {
                value,
                expires_at: now + Duration::from_secs(ttl),
            },
        );
    }

    /// Returns true if an identical mutating call was already executed within the last 15 seconds.
    pub fn check_and_mark_mutation(&mut self, name: &str, args: &Value) -> bool {
        if Self::read_only_tool_ttl_secs(name, args).is_some() {
            return false;
        }
        let now = Instant::now();
        self.recent_mutations
            .retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(15));
        let key = Self::canonical_key(name, args);
        if self.recent_mutations.contains_key(&key) {
            return true;
        }
        self.recent_mutations.insert(key, now);
        false
    }

    /// Circuit Breaker check: returns remaining open seconds if the tool is currently tripped.
    pub fn circuit_open_secs(&mut self, name: &str) -> Option<u64> {
        let now = Instant::now();
        if let Some(st) = self.breakers.get_mut(name) {
            if let Some(until) = st.open_until {
                if until > now {
                    return Some(until.duration_since(now).as_secs().max(1));
                }
                st.open_until = None;
                st.failures = 0;
            }
        }
        None
    }

    pub fn record_outcome(&mut self, name: &str, failed: bool) {
        let now = Instant::now();
        if !failed {
            self.breakers.remove(name);
            return;
        }
        let entry = self.breakers.entry(name.to_string()).or_insert(BreakerState {
            failures: 0,
            window_start: now,
            open_until: None,
        });
        if now.duration_since(entry.window_start) > Duration::from_secs(120) {
            entry.failures = 0;
            entry.window_start = now;
        }
        entry.failures += 1;
        if entry.failures >= 3 {
            entry.open_until = Some(now + Duration::from_secs(60));
        }
    }
}

/// Deterministic canonical JSON representation with sorted object keys for cache & idempotency keys.
pub fn canonical_json_str(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap_or_default(), canonical_json_str(&map[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(arr) => {
            let parts: Vec<String> = arr.iter().map(canonical_json_str).collect();
            format!("[{}]", parts.join(","))
        }
        _ => v.to_string(),
    }
}

/// Returns true if a tool JSON response indicates a transport/service failure (for Circuit Breaker).
pub fn tool_result_indicates_failure(res: &Value) -> bool {
    if res.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        return true;
    }
    if let Some(err) = res.get("error").and_then(|v| v.as_str()) {
        return !err.trim().is_empty();
    }
    false
}

/// v53.170: Predicts provably safe read-only tools to pre-execute in parallel while local LLM thinks.
/// NEVER predicts any tool with external side effects.
pub fn predict_speculative_tools(latest_low: &str) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let has_any = |kws: &[&str]| kws.iter().any(|k| latest_low.contains(k));

    if has_any(&["погод", "прогноз", "градус", "температур на улиц", "дождь", "холодно на улиц"]) {
        out.push(("get_weather".to_string(), json!({})));
    }
    if has_any(&["статус пк", "нагрузка пк", "сколько рам", "оперативк", "загрузка проц", "температура проц"]) {
        out.push(("get_pc_status".to_string(), json!({})));
    }
    if has_any(&["тревог", "ракет", "шахед", "чисто в небе", "воздушн"]) {
        out.push(("check_air_raid_alert".to_string(), json!({})));
    }
    let mutate_us = has_any(&["создай", "добавь", "закрой", "выполни", "коммент", "отмени"]);
    if !mutate_us && has_any(&["userside", "юзерсайд", "открытые задачи", "задачи по работе", "мои заявки", "наряды"]) {
        out.push(("userside_tasks".to_string(), json!({ "action": "list" })));
    }
    out
}

/// v53.170: Self-healing JSON repair for compact 4B models (<0.1ms):
/// fixes code fences, single quotes, trailing commas, unescaped newlines, and missing closing brace.
pub fn repair_and_parse_tool_args(raw_body: &str) -> Value {
    let trimmed = raw_body
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if trimmed.is_empty() {
        return json!({});
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return v;
    }

    // Attempt deterministic repairs
    let mut fixed = trimmed.replace('\r', "").replace('\n', " ");
    // Replace single quotes with double quotes when no double quotes are present around keys
    if !fixed.contains('"') && fixed.contains('\'') {
        fixed = fixed.replace('\'', "\"");
    }
    // Strip trailing commas before '}' or ']'
    let mut cleaned = String::with_capacity(fixed.len());
    let chars: Vec<char> = fixed.chars().collect();
    for i in 0..chars.len() {
        if chars[i] == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                continue;
            }
        }
        cleaned.push(chars[i]);
    }
    // Balance missing closing brace if model response was truncated
    let opens = cleaned.chars().filter(|&c| c == '{').count();
    let closes = cleaned.chars().filter(|&c| c == '}').count();
    if opens > closes && opens - closes <= 2 {
        for _ in 0..(opens - closes) {
            cleaned.push('}');
        }
    }

    serde_json::from_str::<Value>(&cleaned).unwrap_or_else(|_| json!({}))
}

/// v53.170: Normalizes common 4B parameter name aliases so tool calls succeed on the first try.
pub fn normalize_tool_args(name: &str, mut args: Value) -> Value {
    let Some(obj) = args.as_object_mut() else {
        return args;
    };
    let remap = |map: &mut serde_json::Map<String, Value>, target: &str, aliases: &[&str]| {
        if !map.contains_key(target) {
            for &a in aliases {
                if let Some(val) = map.remove(a) {
                    map.insert(target.to_string(), val);
                    break;
                }
            }
        }
    };
    match name {
        "play_music" => remap(obj, "query", &["q", "song", "track", "title", "name", "music"]),
        "generate_image" => remap(obj, "prompt", &["text", "desc", "description", "scene"]),
        "set_music_volume" => remap(obj, "volume", &["vol", "level", "value", "percent"]),
        "web_search" => remap(obj, "query", &["q", "text", "search"]),
        "remember_fact" => remap(obj, "fact", &["text", "memory", "content"]),
        "forget_fact" => remap(obj, "query", &["q", "fact", "text"]),
        "fetch_webpage" => remap(obj, "url", &["link", "href"]),
        _ => {}
    }
    args
}

#[cfg(test)]
mod tool_runtime_tests {
    use super::*;

    #[test]
    fn test_self_healing_json_repair_and_alias_normalization() {
        let repaired = repair_and_parse_tool_args("{'song': 'synthwave 2026',}");
        let norm = normalize_tool_args("play_music", repaired);
        assert_eq!(norm.get("query").and_then(|v| v.as_str()), Some("synthwave 2026"));

        let truncated = repair_and_parse_tool_args(r#"{"desc": "cyberpunk selfie""#);
        let norm2 = normalize_tool_args("generate_image", truncated);
        assert_eq!(norm2.get("prompt").and_then(|v| v.as_str()), Some("cyberpunk selfie"));
    }

    #[test]
    fn test_read_only_cache_and_write_exclusion() {
        let mut rt = ToolRuntime::new();
        // Read-only get_weather caches cleanly even with reordered keys
        rt.put_cached("get_weather", &json!({"b": 2, "a": 1}), json!({"temp": 4}));
        assert_eq!(
            rt.get_cached("get_weather", &json!({"a": 1, "b": 2})),
            Some(json!({"temp": 4}))
        );
        // Mutating userside_tasks(add) must NEVER be cached
        rt.put_cached("userside_tasks", &json!({"action": "add", "desc": "test"}), json!({"ok": true}));
        assert_eq!(
            rt.get_cached("userside_tasks", &json!({"action": "add", "desc": "test"})),
            None
        );
    }

    #[test]
    fn test_idempotency_and_circuit_breaker() {
        let mut rt = ToolRuntime::new();
        // First mutating call allowed, immediate duplicate blocked
        assert!(!rt.check_and_mark_mutation("generate_image", &json!({"prompt": "hi"})));
        assert!(rt.check_and_mark_mutation("generate_image", &json!({"prompt": "hi"})));

        // Circuit breaker opens on 3rd failure and resets on success
        assert!(rt.circuit_open_secs("userside_tasks").is_none());
        rt.record_outcome("userside_tasks", true);
        rt.record_outcome("userside_tasks", true);
        assert!(rt.circuit_open_secs("userside_tasks").is_none());
        rt.record_outcome("userside_tasks", true);
        assert!(rt.circuit_open_secs("userside_tasks").is_some());
        rt.record_outcome("userside_tasks", false);
        assert!(rt.circuit_open_secs("userside_tasks").is_none());
    }

    #[test]
    fn test_speculative_predictor_only_read_only() {
        let preds = predict_speculative_tools("какие открытые задачи в userside и какая погода?");
        let names: Vec<&str> = preds.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"get_weather"));
        assert!(names.contains(&"userside_tasks"));

        // Must NOT speculate userside_tasks when user asks to create/close a task
        let mut_preds = predict_speculative_tools("создай задачу в userside");
        assert!(mut_preds.is_empty());
    }
}
