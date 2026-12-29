use crate::state::AppState;
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tokio::process::Command;
use tracing::{info, warn};

/// Self-Expanding Sandbox Tool Registry (`CYBERGIRL_DATA_DIR/custom_tools/*.json`):
/// 1) Test a Python/Bash script in Armbian/PC sandbox (`sandbox_url`), with safe local fallback.
/// 2) Keep the latest tested script in a pending draft slot until the user explicitly confirms `/tool save <name>`.
/// 3) Execute saved tools with ToolRuntime Circuit Breaker + read-only TTL cache.

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomToolSpec {
    pub name: String,
    pub description: String,
    /// "python" | "bash"
    #[serde(default = "default_runtime")]
    pub runtime: String,
    pub code: String,
    #[serde(default = "default_params_schema")]
    pub parameters: Value,
    #[serde(default = "default_true")]
    pub read_only: bool,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub runs: u32,
    #[serde(default)]
    pub failures: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingToolDraft {
    pub runtime: String,
    pub code: String,
    pub description: String,
    pub read_only: bool,
    pub last_exit_code: i64,
    pub last_stdout: String,
    pub last_stderr: String,
    pub tested_at: String,
}

fn default_runtime() -> String {
    "python".to_string()
}
fn default_true() -> bool {
    true
}
fn default_timeout() -> u64 {
    15
}
fn default_params_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "input": { "type": "string", "description": "Входные данные или аргумент" }
        }
    })
}

static PENDING_DRAFT: OnceLock<Mutex<Option<PendingToolDraft>>> = OnceLock::new();

fn pending_slot() -> &'static Mutex<Option<PendingToolDraft>> {
    PENDING_DRAFT.get_or_init(|| Mutex::new(None))
}

fn tools_dir() -> PathBuf {
    let dir = crate::config::data_dir().join("custom_tools");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn sanitize_tool_name(raw: &str) -> Result<String, String> {
    let clean: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let clean = clean.trim_matches('_').to_string();
    if clean.len() < 2 || clean.len() > 48 {
        return Err("Имя инструмента должно быть от 2 до 48 латинских символов/цифр/_".to_string());
    }
    if clean.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(true) {
        return Err("Имя инструмента должно начинаться с латинской буквы".to_string());
    }
    Ok(clean)
}

pub fn list_tools() -> Vec<CustomToolSpec> {
    let dir = tools_dir();
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some("json") {
                if let Ok(raw) = fs::read_to_string(&p) {
                    if let Ok(spec) = serde_json::from_str::<CustomToolSpec>(&raw) {
                        out.push(spec);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn get_tool(name: &str) -> Option<CustomToolSpec> {
    let norm = sanitize_tool_name(name).ok()?;
    let p = tools_dir().join(format!("{}.json", norm));
    let raw = fs::read_to_string(p).ok()?;
    serde_json::from_str::<CustomToolSpec>(&raw).ok()
}

pub fn save_tool(mut spec: CustomToolSpec) -> Result<CustomToolSpec, String> {
    spec.name = sanitize_tool_name(&spec.name)?;
    if spec.code.trim().is_empty() {
        return Err("Код инструмента не может быть пустым".to_string());
    }
    if spec.runtime != "python" && spec.runtime != "bash" {
        return Err("Поддерживаются только runtime: python или bash".to_string());
    }
    spec.timeout_secs = spec.timeout_secs.clamp(2, 30);
    if spec.created_at.trim().is_empty() {
        spec.created_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    }
    if spec.description.trim().is_empty() {
        spec.description = format!("Пользовательский {}-инструмент {}", spec.runtime, spec.name);
    }
    let p = tools_dir().join(format!("{}.json", spec.name));
    let body = serde_json::to_string_pretty(&spec)
        .map_err(|e| format!("Serialize error: {}", e))?;
    fs::write(&p, body).map_err(|e| format!("Write {} failed: {}", p.display(), e))?;
    info!("[DynamicTools] saved tool '{}' ({})", spec.name, spec.runtime);
    Ok(spec)
}

pub fn delete_tool(name: &str) -> Result<bool, String> {
    let norm = sanitize_tool_name(name)?;
    let p = tools_dir().join(format!("{}.json", norm));
    if !p.exists() {
        return Ok(false);
    }
    fs::remove_file(&p).map_err(|e| format!("Delete failed: {}", e))?;
    info!("[DynamicTools] deleted tool '{}'", norm);
    Ok(true)
}

pub fn get_pending_draft() -> Option<PendingToolDraft> {
    pending_slot().lock().ok().and_then(|g| g.clone())
}

pub fn save_pending_draft(name: &str, description_override: Option<&str>) -> Result<CustomToolSpec, String> {
    let draft = get_pending_draft().ok_or_else(|| {
        "Нет проверенного черновика инструмента. Сначала протестируй скрипт (/tool test или через Софию).".to_string()
    })?;
    if draft.last_exit_code != 0 {
        return Err(format!(
            "Последний прогон черновика завершился с кодом {} — сначала исправь и проверь скрипт.",
            draft.last_exit_code
        ));
    }
    let desc = description_override
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(draft.description.as_str())
        .to_string();
    let spec = CustomToolSpec {
        name: name.to_string(),
        description: desc,
        runtime: draft.runtime,
        code: draft.code,
        parameters: default_params_schema(),
        read_only: draft.read_only,
        timeout_secs: 15,
        created_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        runs: 0,
        failures: 0,
    };
    let saved = save_tool(spec)?;
    if let Ok(mut g) = pending_slot().lock() {
        *g = None;
    }
    Ok(saved)
}

fn wrap_code_with_args(runtime: &str, code: &str, args: &Value) -> String {
    let args_json = serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string());
    if runtime == "python" {
        let escaped = serde_json::to_string(&args_json).unwrap_or_else(|_| "\"{}\"".to_string());
        format!(
            "import json, os\nTOOL_ARGS = json.loads({})\n{}\n",
            escaped, code
        )
    } else {
        let safe_env = args_json.replace('\'', "'\\''");
        format!("export TOOL_ARGS='{}'\n{}\n", safe_env, code)
    }
}

fn truncate_output(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...\n[обрезано, всего {} байт]", &s[..end], s.len())
}

async fn exec_local_fallback(
    runtime: &str,
    wrapped_code: &str,
    timeout_secs: u64,
) -> Result<(i64, String, String, u64), String> {
    let t0 = Instant::now();
    let mut cmd = if runtime == "python" {
        let mut c = Command::new("python3");
        c.arg("-I").arg("-c").arg(wrapped_code);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(wrapped_code);
        c
    };
    cmd.kill_on_drop(true);
    let fut = cmd.output();
    let out = tokio::time::timeout(std::time::Duration::from_secs(timeout_secs.clamp(2, 20)), fut)
        .await
        .map_err(|_| format!("Таймаут локального выполнения ({} сек)", timeout_secs))?
        .map_err(|e| format!("Локальный запуск {} не удался: {}", runtime, e))?;

    let code = out.status.code().unwrap_or(-1) as i64;
    let stdout = truncate_output(&String::from_utf8_lossy(&out.stdout), 16 * 1024);
    let stderr = truncate_output(&String::from_utf8_lossy(&out.stderr), 8 * 1024);
    Ok((code, stdout, stderr, t0.elapsed().as_millis() as u64))
}

async fn execute_in_sandbox_or_local(
    state: &Arc<AppState>,
    runtime: &str,
    code: &str,
    args: &Value,
    timeout_secs: u64,
) -> Result<(i64, String, String, u64, &'static str), String> {
    let wrapped = wrap_code_with_args(runtime, code, args);
    // 1. Try Armbian/PC sandbox_url first (supports auto_pip & isolated container)
    match crate::agi_engine::sandbox_exec(state, runtime, &wrapped).await {
        Ok((rc, out, err, ms)) => Ok((
            rc,
            truncate_output(&out, 16 * 1024),
            truncate_output(&err, 8 * 1024),
            ms,
            "sandbox_remote",
        )),
        Err(remote_err) => {
            warn!(
                "[DynamicTools] remote sandbox unavailable ({}), falling back to local {}",
                remote_err, runtime
            );
            let (rc, out, err, ms) = exec_local_fallback(runtime, &wrapped, timeout_secs).await?;
            Ok((rc, out, err, ms, "local_fallback"))
        }
    }
}

/// Tests a candidate script in the sandbox and stores it in `PENDING_DRAFT` for `/tool save <name>`.
pub async fn test_draft(
    state: Arc<AppState>,
    runtime: &str,
    code: &str,
    description: &str,
    read_only: bool,
    args: Value,
) -> Value {
    let rt = if runtime.eq_ignore_ascii_case("bash") || runtime.eq_ignore_ascii_case("sh") {
        "bash"
    } else {
        "python"
    };
    match execute_in_sandbox_or_local(&state, rt, code, &args, 15).await {
        Ok((rc, stdout, stderr, ms, backend)) => {
            let draft = PendingToolDraft {
                runtime: rt.to_string(),
                code: code.to_string(),
                description: if description.trim().is_empty() {
                    format!("Проверенный {}-скрипт", rt)
                } else {
                    description.trim().to_string()
                },
                read_only,
                last_exit_code: rc,
                last_stdout: stdout.clone(),
                last_stderr: stderr.clone(),
                tested_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            };
            if let Ok(mut g) = pending_slot().lock() {
                *g = Some(draft);
            }
            json!({
                "ok": rc == 0,
                "exit_code": rc,
                "stdout": stdout,
                "stderr": stderr,
                "elapsed_ms": ms,
                "backend": backend,
                "can_save": rc == 0,
                "save_hint": if rc == 0 { "Для сохранения отправь: /tool save <имя>" } else { "Исправь ошибку и прогони тест ещё раз" }
            })
        }
        Err(e) => json!({
            "ok": false,
            "error": e,
            "can_save": false
        }),
    }
}

/// Executes a saved custom tool through ToolRuntime Circuit Breaker & read-only caching.
pub async fn run_tool(state: Arc<AppState>, name: &str, args: Value) -> Value {
    let Some(mut spec) = get_tool(name) else {
        return json!({
            "ok": false,
            "error": format!("Инструмент '{}' не найден. Список: /tools", name)
        });
    };

    let tool_key = format!("custom:{}", spec.name);
    {
        let mut rt = state.tool_runtime.write().await;
        if let Some(secs) = rt.circuit_open_secs(&tool_key) {
            return json!({
                "ok": false,
                "error": format!("Инструмент '{}' временно на паузе Circuit Breaker (ещё {} сек)", spec.name, secs)
            });
        }
    }

    match execute_in_sandbox_or_local(&state, &spec.runtime, &spec.code, &args, spec.timeout_secs).await {
        Ok((rc, stdout, stderr, ms, backend)) => {
            spec.runs = spec.runs.saturating_add(1);
            if rc != 0 {
                spec.failures = spec.failures.saturating_add(1);
                let mut rt = state.tool_runtime.write().await;
                rt.record_outcome(&tool_key, true);
            } else {
                let mut rt = state.tool_runtime.write().await;
                rt.record_outcome(&tool_key, false);
            }
            let _ = save_tool(spec.clone());
            json!({
                "ok": rc == 0,
                "tool": spec.name,
                "exit_code": rc,
                "stdout": stdout,
                "stderr": stderr,
                "elapsed_ms": ms,
                "backend": backend
            })
        }
        Err(e) => {
            spec.failures = spec.failures.saturating_add(1);
            let _ = save_tool(spec);
            let mut rt = state.tool_runtime.write().await;
            rt.record_outcome(&tool_key, true);
            json!({
                "ok": false,
                "error": e
            })
        }
    }
}

/// Compact prompt section listing user-saved custom tools so the LLM knows they exist.
pub fn tool_prompt_block() -> String {
    let tools = list_tools();
    if tools.is_empty() {
        return String::new();
    }
    let mut s = String::from("ПОЛЬЗОВАТЕЛЬСКИЕ ИНСТРУМЕНТЫ (вызов через /tool run <имя> <json>):\n");
    for t in tools.iter().take(12) {
        s.push_str(&format!("- {} ({}): {}\n", t.name, t.runtime, t.description));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_tool_name_accepts_valid_and_rejects_bad() {
        assert_eq!(sanitize_tool_name("Check_Ping").unwrap(), "check_ping");
        assert_eq!(sanitize_tool_name("olt-status 1").unwrap(), "olt_status_1");
        assert!(sanitize_tool_name("1bad").is_err());
        assert!(sanitize_tool_name("a").is_err());
    }

    #[test]
    fn wrap_code_injects_tool_args_safely() {
        let py = wrap_code_with_args("python", "print(TOOL_ARGS)", &json!({"host": "1.1.1.1"}));
        assert!(py.contains("TOOL_ARGS = json.loads"));
        assert!(py.contains("1.1.1.1"));

        let sh = wrap_code_with_args("bash", "echo $TOOL_ARGS", &json!({"ip": "10.0.0.1"}));
        assert!(sh.contains("export TOOL_ARGS="));
        assert!(sh.contains("10.0.0.1"));
    }
}
