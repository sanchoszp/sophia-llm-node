//! Native Rust FFI bindings for Google `LiteRT-LM` v0.21.0 C API (`liblitert-lm.so`).
//!
//! Dynamically loads `liblitert-lm.so` via `libloading` (same pattern as `supertonic_onnx.rs`
//! and `gigaam_stt.rs`) so `cybergirl-hub` calls the Qualcomm Hexagon NPU / LiteRT-LM engine
//! directly in-process without going through HTTP `:8770 -> Kotlin LanApiServer -> JNI`.
//!
//! If `liblitert-lm.so` is absent or disabled (`SOPHIA_LITERT_NATIVE=0`), `is_available()`
//! returns `false` and `llm_router.rs` transparently falls back to HTTP `:8770`.

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tracing::{info, warn};

// ── Opaque C API handles (LiteRT-LM v0.21.0) ─────────────────────────────

#[repr(C)]
pub struct LiteRtLmEngineSettings {
    _private: [u8; 0],
}
#[repr(C)]
pub struct LiteRtLmEngine {
    _private: [u8; 0],
}
#[repr(C)]
pub struct LiteRtLmSessionConfig {
    _private: [u8; 0],
}
#[repr(C)]
pub struct LiteRtLmSamplerParams {
    _private: [u8; 0],
}
#[repr(C)]
pub struct LiteRtLmConversationConfig {
    _private: [u8; 0],
}
#[repr(C)]
pub struct LiteRtLmConversation {
    _private: [u8; 0],
}
#[repr(C)]
pub struct LiteRtLmConversationOptionalArgs {
    _private: [u8; 0],
}
#[repr(C)]
pub struct LiteRtLmThinkingConfig {
    _private: [u8; 0],
}
#[repr(C)]
pub struct LiteRtLmJsonResponse {
    _private: [u8; 0],
}
#[repr(C)]
pub struct LiteRtLmBenchmarkInfo {
    _private: [u8; 0],
}
#[repr(C)]
pub struct LiteRtLmStreamChunk {
    _private: [u8; 0],
}

type LiteRtLmStreamCallback =
    unsafe extern "C" fn(callback_data: *mut c_void, chunk: *const LiteRtLmStreamChunk);

const STATUS_OK: c_int = 0;
const SAMPLER_TYPE_TOP_P: c_int = 2;
const SAMPLER_TYPE_GREEDY: c_int = 3;
const CONSTRAINT_TYPE_REGEX: c_int = 1;
const CONSTRAINT_TYPE_JSON_SCHEMA: c_int = 2;
const LOG_SEVERITY_WARNING: c_int = 3;

const DEFAULT_CONTEXT_TOKENS: i32 = 4096;
const MIN_CONTEXT_TOKENS: i32 = 1024;
const MAX_CONTEXT_TOKENS: i32 = 16384;
const MAX_CACHED_TURNS: usize = 32;

// ── Dynamically loaded C API function table ──────────────────────────────

struct LiteRtApi {
    _lib: libloading::Library,
    get_last_error_message: unsafe extern "C" fn() -> *const c_char,
    set_min_log_level: unsafe extern "C" fn(c_int) -> c_int,

    engine_settings_create: unsafe extern "C" fn(
        *const c_char,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut *mut LiteRtLmEngineSettings,
    ) -> c_int,
    engine_settings_delete: unsafe extern "C" fn(*mut LiteRtLmEngineSettings),
    engine_settings_set_max_num_tokens:
        unsafe extern "C" fn(*mut LiteRtLmEngineSettings, c_int) -> c_int,
    engine_settings_set_max_num_images:
        unsafe extern "C" fn(*mut LiteRtLmEngineSettings, c_int) -> c_int,
    engine_settings_set_cache_dir:
        unsafe extern "C" fn(*mut LiteRtLmEngineSettings, *const c_char) -> c_int,
    engine_settings_set_litert_dispatch_lib_dir:
        unsafe extern "C" fn(*mut LiteRtLmEngineSettings, *const c_char) -> c_int,
    engine_settings_enable_benchmark: unsafe extern "C" fn(*mut LiteRtLmEngineSettings) -> c_int,

    engine_create:
        unsafe extern "C" fn(*const LiteRtLmEngineSettings, *mut *mut LiteRtLmEngine) -> c_int,
    engine_delete: unsafe extern "C" fn(*mut LiteRtLmEngine),

    sampler_params_create: unsafe extern "C" fn(c_int, *mut *mut LiteRtLmSamplerParams) -> c_int,
    sampler_params_delete: unsafe extern "C" fn(*mut LiteRtLmSamplerParams),
    sampler_params_set_top_k: unsafe extern "C" fn(*mut LiteRtLmSamplerParams, i32) -> c_int,
    sampler_params_set_top_p: unsafe extern "C" fn(*mut LiteRtLmSamplerParams, f32) -> c_int,
    sampler_params_set_temperature: unsafe extern "C" fn(*mut LiteRtLmSamplerParams, f32) -> c_int,

    session_config_create: unsafe extern "C" fn(*mut *mut LiteRtLmSessionConfig) -> c_int,
    session_config_delete: unsafe extern "C" fn(*mut LiteRtLmSessionConfig),
    session_config_set_sampler_params:
        unsafe extern "C" fn(*mut LiteRtLmSessionConfig, *const LiteRtLmSamplerParams) -> c_int,
    session_config_set_max_output_tokens:
        unsafe extern "C" fn(*mut LiteRtLmSessionConfig, c_int) -> c_int,

    thinking_config_create: unsafe extern "C" fn(*mut *mut LiteRtLmThinkingConfig) -> c_int,
    thinking_config_delete: unsafe extern "C" fn(*mut LiteRtLmThinkingConfig),
    thinking_config_set_enable_thinking:
        unsafe extern "C" fn(*mut LiteRtLmThinkingConfig, bool) -> c_int,
    thinking_config_set_thinking_token_budget:
        unsafe extern "C" fn(*mut LiteRtLmThinkingConfig, c_int) -> c_int,

    conversation_config_create:
        unsafe extern "C" fn(*mut *mut LiteRtLmConversationConfig) -> c_int,
    conversation_config_delete: unsafe extern "C" fn(*mut LiteRtLmConversationConfig),
    conversation_config_set_session_config: unsafe extern "C" fn(
        *mut LiteRtLmConversationConfig,
        *const LiteRtLmSessionConfig,
    ) -> c_int,
    conversation_config_set_system_message:
        unsafe extern "C" fn(*mut LiteRtLmConversationConfig, *const c_char) -> c_int,
    conversation_config_set_messages:
        unsafe extern "C" fn(*mut LiteRtLmConversationConfig, *const c_char) -> c_int,
    conversation_config_set_enable_constrained_decoding:
        unsafe extern "C" fn(*mut LiteRtLmConversationConfig, bool) -> c_int,
    conversation_config_set_thinking_config: unsafe extern "C" fn(
        *mut LiteRtLmConversationConfig,
        *const LiteRtLmThinkingConfig,
    ) -> c_int,

    optional_args_create:
        unsafe extern "C" fn(*mut *mut LiteRtLmConversationOptionalArgs) -> c_int,
    optional_args_delete: unsafe extern "C" fn(*mut LiteRtLmConversationOptionalArgs),
    optional_args_set_max_output_tokens:
        unsafe extern "C" fn(*mut LiteRtLmConversationOptionalArgs, c_int) -> c_int,
    optional_args_set_thinking_config: unsafe extern "C" fn(
        *mut LiteRtLmConversationOptionalArgs,
        *const LiteRtLmThinkingConfig,
    ) -> c_int,
    optional_args_set_constraint: unsafe extern "C" fn(
        *mut LiteRtLmConversationOptionalArgs,
        c_int,
        *const c_char,
    ) -> c_int,

    conversation_create: unsafe extern "C" fn(
        *mut LiteRtLmEngine,
        *mut LiteRtLmConversationConfig,
        *mut *mut LiteRtLmConversation,
    ) -> c_int,
    conversation_delete: unsafe extern "C" fn(*mut LiteRtLmConversation),
    conversation_send_message: unsafe extern "C" fn(
        *mut LiteRtLmConversation,
        *const c_char,
        *const c_char,
        *const LiteRtLmConversationOptionalArgs,
        *mut *mut LiteRtLmJsonResponse,
    ) -> c_int,
    conversation_send_message_stream: unsafe extern "C" fn(
        *mut LiteRtLmConversation,
        *const c_char,
        *const c_char,
        *const LiteRtLmConversationOptionalArgs,
        LiteRtLmStreamCallback,
        *mut c_void,
    ) -> c_int,
    conversation_cancel_process: unsafe extern "C" fn(*mut LiteRtLmConversation) -> c_int,
    conversation_wait_until_done: unsafe extern "C" fn(*mut LiteRtLmConversation) -> c_int,
    conversation_get_benchmark_info:
        unsafe extern "C" fn(*mut LiteRtLmConversation, *mut *mut LiteRtLmBenchmarkInfo) -> c_int,
    conversation_get_token_count:
        unsafe extern "C" fn(*mut LiteRtLmConversation, *mut usize) -> c_int,

    json_response_delete: unsafe extern "C" fn(*mut LiteRtLmJsonResponse),
    json_response_get_string:
        unsafe extern "C" fn(*const LiteRtLmJsonResponse, *mut *const c_char) -> c_int,

    stream_chunk_get_text:
        unsafe extern "C" fn(*const LiteRtLmStreamChunk, *mut *const c_char) -> c_int,
    stream_chunk_is_final: unsafe extern "C" fn(*const LiteRtLmStreamChunk, *mut bool) -> c_int,
    stream_chunk_get_error:
        unsafe extern "C" fn(*const LiteRtLmStreamChunk, *mut *const c_char) -> c_int,

    benchmark_info_delete: unsafe extern "C" fn(*mut LiteRtLmBenchmarkInfo),
    benchmark_info_get_time_to_first_token:
        unsafe extern "C" fn(*const LiteRtLmBenchmarkInfo, *mut f64) -> c_int,
    benchmark_info_get_num_prefill_turns:
        unsafe extern "C" fn(*const LiteRtLmBenchmarkInfo, *mut usize) -> c_int,
    benchmark_info_get_num_decode_turns:
        unsafe extern "C" fn(*const LiteRtLmBenchmarkInfo, *mut usize) -> c_int,
    benchmark_info_get_prefill_token_count_at:
        unsafe extern "C" fn(*const LiteRtLmBenchmarkInfo, usize, *mut usize) -> c_int,
    benchmark_info_get_decode_token_count_at:
        unsafe extern "C" fn(*const LiteRtLmBenchmarkInfo, usize, *mut usize) -> c_int,
    benchmark_info_get_prefill_tokens_per_sec_at:
        unsafe extern "C" fn(*const LiteRtLmBenchmarkInfo, usize, *mut f64) -> c_int,
    benchmark_info_get_decode_tokens_per_sec_at:
        unsafe extern "C" fn(*const LiteRtLmBenchmarkInfo, usize, *mut f64) -> c_int,
}

unsafe impl Send for LiteRtApi {}
unsafe impl Sync for LiteRtApi {}

macro_rules! load_sym {
    ($lib:expr, $name:literal) => {{
        let sym: libloading::Symbol<_> = $lib
            .get(concat!($name, "\0").as_bytes())
            .map_err(|e| format!("missing symbol {}: {}", $name, e))?;
        *sym
    }};
}

impl LiteRtApi {
    fn load(path: &Path) -> Result<Self, String> {
        unsafe {
            let lib = libloading::Library::new(path)
                .map_err(|e| format!("dlopen({}) failed: {}", path.display(), e))?;

            let api = Self {
                get_last_error_message: load_sym!(lib, "litert_lm_get_last_error_message"),
                set_min_log_level: load_sym!(lib, "litert_lm_set_min_log_level"),

                engine_settings_create: load_sym!(lib, "litert_lm_engine_settings_create"),
                engine_settings_delete: load_sym!(lib, "litert_lm_engine_settings_delete"),
                engine_settings_set_max_num_tokens: load_sym!(
                    lib,
                    "litert_lm_engine_settings_set_max_num_tokens"
                ),
                engine_settings_set_max_num_images: load_sym!(
                    lib,
                    "litert_lm_engine_settings_set_max_num_images"
                ),
                engine_settings_set_cache_dir: load_sym!(
                    lib,
                    "litert_lm_engine_settings_set_cache_dir"
                ),
                engine_settings_set_litert_dispatch_lib_dir: load_sym!(
                    lib,
                    "litert_lm_engine_settings_set_litert_dispatch_lib_dir"
                ),
                engine_settings_enable_benchmark: load_sym!(
                    lib,
                    "litert_lm_engine_settings_enable_benchmark"
                ),

                engine_create: load_sym!(lib, "litert_lm_engine_create"),
                engine_delete: load_sym!(lib, "litert_lm_engine_delete"),

                sampler_params_create: load_sym!(lib, "litert_lm_sampler_params_create"),
                sampler_params_delete: load_sym!(lib, "litert_lm_sampler_params_delete"),
                sampler_params_set_top_k: load_sym!(lib, "litert_lm_sampler_params_set_top_k"),
                sampler_params_set_top_p: load_sym!(lib, "litert_lm_sampler_params_set_top_p"),
                sampler_params_set_temperature: load_sym!(
                    lib,
                    "litert_lm_sampler_params_set_temperature"
                ),

                session_config_create: load_sym!(lib, "litert_lm_session_config_create"),
                session_config_delete: load_sym!(lib, "litert_lm_session_config_delete"),
                session_config_set_sampler_params: load_sym!(
                    lib,
                    "litert_lm_session_config_set_sampler_params"
                ),
                session_config_set_max_output_tokens: load_sym!(
                    lib,
                    "litert_lm_session_config_set_max_output_tokens"
                ),

                thinking_config_create: load_sym!(lib, "litert_lm_thinking_config_create"),
                thinking_config_delete: load_sym!(lib, "litert_lm_thinking_config_delete"),
                thinking_config_set_enable_thinking: load_sym!(
                    lib,
                    "litert_lm_thinking_config_set_enable_thinking"
                ),
                thinking_config_set_thinking_token_budget: load_sym!(
                    lib,
                    "litert_lm_thinking_config_set_thinking_token_budget"
                ),

                conversation_config_create: load_sym!(lib, "litert_lm_conversation_config_create"),
                conversation_config_delete: load_sym!(lib, "litert_lm_conversation_config_delete"),
                conversation_config_set_session_config: load_sym!(
                    lib,
                    "litert_lm_conversation_config_set_session_config"
                ),
                conversation_config_set_system_message: load_sym!(
                    lib,
                    "litert_lm_conversation_config_set_system_message"
                ),
                conversation_config_set_messages: load_sym!(
                    lib,
                    "litert_lm_conversation_config_set_messages"
                ),
                conversation_config_set_enable_constrained_decoding: load_sym!(
                    lib,
                    "litert_lm_conversation_config_set_enable_constrained_decoding"
                ),
                conversation_config_set_thinking_config: load_sym!(
                    lib,
                    "litert_lm_conversation_config_set_thinking_config"
                ),

                optional_args_create: load_sym!(
                    lib,
                    "litert_lm_conversation_optional_args_create"
                ),
                optional_args_delete: load_sym!(
                    lib,
                    "litert_lm_conversation_optional_args_delete"
                ),
                optional_args_set_max_output_tokens: load_sym!(
                    lib,
                    "litert_lm_conversation_optional_args_set_max_output_tokens"
                ),
                optional_args_set_thinking_config: load_sym!(
                    lib,
                    "litert_lm_conversation_optional_args_set_thinking_config"
                ),
                optional_args_set_constraint: load_sym!(
                    lib,
                    "litert_lm_conversation_optional_args_set_constraint"
                ),

                conversation_create: load_sym!(lib, "litert_lm_conversation_create"),
                conversation_delete: load_sym!(lib, "litert_lm_conversation_delete"),
                conversation_send_message: load_sym!(lib, "litert_lm_conversation_send_message"),
                conversation_send_message_stream: load_sym!(
                    lib,
                    "litert_lm_conversation_send_message_stream"
                ),
                conversation_cancel_process: load_sym!(
                    lib,
                    "litert_lm_conversation_cancel_process"
                ),
                conversation_wait_until_done: load_sym!(
                    lib,
                    "litert_lm_conversation_wait_until_done"
                ),
                conversation_get_benchmark_info: load_sym!(
                    lib,
                    "litert_lm_conversation_get_benchmark_info"
                ),
                conversation_get_token_count: load_sym!(
                    lib,
                    "litert_lm_conversation_get_token_count"
                ),

                json_response_delete: load_sym!(lib, "litert_lm_json_response_delete"),
                json_response_get_string: load_sym!(lib, "litert_lm_json_response_get_string"),

                stream_chunk_get_text: load_sym!(lib, "litert_lm_stream_chunk_get_text"),
                stream_chunk_is_final: load_sym!(lib, "litert_lm_stream_chunk_is_final"),
                stream_chunk_get_error: load_sym!(lib, "litert_lm_stream_chunk_get_error"),

                benchmark_info_delete: load_sym!(lib, "litert_lm_benchmark_info_delete"),
                benchmark_info_get_time_to_first_token: load_sym!(
                    lib,
                    "litert_lm_benchmark_info_get_time_to_first_token"
                ),
                benchmark_info_get_num_prefill_turns: load_sym!(
                    lib,
                    "litert_lm_benchmark_info_get_num_prefill_turns"
                ),
                benchmark_info_get_num_decode_turns: load_sym!(
                    lib,
                    "litert_lm_benchmark_info_get_num_decode_turns"
                ),
                benchmark_info_get_prefill_token_count_at: load_sym!(
                    lib,
                    "litert_lm_benchmark_info_get_prefill_token_count_at"
                ),
                benchmark_info_get_decode_token_count_at: load_sym!(
                    lib,
                    "litert_lm_benchmark_info_get_decode_token_count_at"
                ),
                benchmark_info_get_prefill_tokens_per_sec_at: load_sym!(
                    lib,
                    "litert_lm_benchmark_info_get_prefill_tokens_per_sec_at"
                ),
                benchmark_info_get_decode_tokens_per_sec_at: load_sym!(
                    lib,
                    "litert_lm_benchmark_info_get_decode_tokens_per_sec_at"
                ),
                _lib: lib,
            };

            let _ = (api.set_min_log_level)(LOG_SEVERITY_WARNING);
            Ok(api)
        }
    }

    unsafe fn check(&self, code: c_int, op: &str) -> Result<(), String> {
        if code == STATUS_OK {
            return Ok(());
        }
        let msg_ptr = (self.get_last_error_message)();
        let detail = if !msg_ptr.is_null() {
            CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
        } else {
            String::new()
        };
        if detail.is_empty() {
            Err(format!("{} failed (status={})", op, code))
        } else {
            Err(format!("{} failed (status={}): {}", op, code, detail))
        }
    }
}

// ── Global Runtime State & Telemetry ─────────────────────────────────────

#[derive(Clone)]
struct RunMetric {
    ts_ms: i64,
    prefill_tokens: usize,
    prefill_tps: f64,
    decode_tokens: usize,
    decode_tps: f64,
    ttft_ms: u64,
    elapsed_ms: u64,
    kv_hit: bool,
}

struct EngineState {
    engine: *mut LiteRtLmEngine,
    model_path: Option<PathBuf>,
    model_name: Option<String>,
    backend_name: String,
    vision_enabled: bool,
    audio_enabled: bool,
    max_tokens: i32,
    last_init_error: Option<String>,

    cached_conv: *mut LiteRtLmConversation,
    cached_session_id: Option<String>,
    cached_session_sig: Option<String>,
    cached_turn_count: usize,
    cached_tokens_used: usize,
}

unsafe impl Send for EngineState {}

impl Default for EngineState {
    fn default() -> Self {
        Self {
            engine: ptr::null_mut(),
            model_path: None,
            model_name: None,
            backend_name: "npu".to_string(),
            vision_enabled: false,
            audio_enabled: false,
            max_tokens: 0,
            last_init_error: None,
            cached_conv: ptr::null_mut(),
            cached_session_id: None,
            cached_session_sig: None,
            cached_turn_count: 0,
            cached_tokens_used: 0,
        }
    }
}

struct Telemetry {
    kv_hits: AtomicU64,
    kv_misses: AtomicU64,
    total_requests: AtomicU64,
    last_ttft_ms: AtomicU64,
    last_elapsed_ms: AtomicU64,
    recent_runs: Mutex<VecDeque<RunMetric>>,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self {
            kv_hits: AtomicU64::new(0),
            kv_misses: AtomicU64::new(0),
            total_requests: AtomicU64::new(0),
            last_ttft_ms: AtomicU64::new(0),
            last_elapsed_ms: AtomicU64::new(0),
            recent_runs: Mutex::new(VecDeque::with_capacity(14)),
        }
    }
}

static API_CELL: OnceLock<Result<Arc<LiteRtApi>, String>> = OnceLock::new();
static ENGINE_LOCK: OnceLock<Mutex<EngineState>> = OnceLock::new();
static TELEMETRY: OnceLock<Telemetry> = OnceLock::new();
static IN_FLIGHT_CONV: AtomicPtr<LiteRtLmConversation> = AtomicPtr::new(ptr::null_mut());
static IN_FLIGHT_CANCELLED: AtomicBool = AtomicBool::new(false);
static WARMUP_STARTED: AtomicBool = AtomicBool::new(false);

fn engine_mutex() -> &'static Mutex<EngineState> {
    ENGINE_LOCK.get_or_init(|| Mutex::new(EngineState::default()))
}

fn telemetry() -> &'static Telemetry {
    TELEMETRY.get_or_init(Telemetry::default)
}

fn find_litert_lib_path() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("SOPHIA_LITERT_NATIVE") {
        let low = v.trim().to_lowercase();
        if low == "0" || low == "false" || low == "off" || low == "no" {
            return None;
        }
    }
    if let Ok(explicit) = std::env::var("SOPHIA_LITERT_LIB_PATH") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(dir) = std::env::var("SOPHIA_NATIVE_LIB_DIR") {
        let p = PathBuf::from(dir.trim()).join("liblitert-lm.so");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let p = parent.join("liblitert-lm.so");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let data_candidate = crate::config::data_dir().join("liblitert-lm.so");
    if data_candidate.is_file() {
        return Some(data_candidate);
    }
    None
}

fn resolve_native_lib_dir() -> Option<String> {
    if let Ok(dir) = std::env::var("SOPHIA_NATIVE_LIB_DIR") {
        let t = dir.trim();
        if !t.is_empty() && Path::new(t).is_dir() {
            return Some(t.to_string());
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            return Some(parent.to_string_lossy().into_owned());
        }
    }
    None
}

fn resolve_cache_dir() -> String {
    for var in ["SOPHIA_CACHE_DIR", "TMPDIR"] {
        if let Ok(v) = std::env::var(var) {
            let t = v.trim();
            if !t.is_empty() {
                let _ = std::fs::create_dir_all(t);
                return t.to_string();
            }
        }
    }
    let fallback = crate::config::data_dir().join("litert_cache");
    let _ = std::fs::create_dir_all(&fallback);
    fallback.to_string_lossy().into_owned()
}

fn get_api() -> Result<Arc<LiteRtApi>, String> {
    API_CELL
        .get_or_init(|| {
            let path = find_litert_lib_path()
                .ok_or_else(|| "liblitert-lm.so not found in nativeLibraryDir".to_string())?;
            info!("[LiteRT-FFI] Loading native C API from {}", path.display());
            LiteRtApi::load(&path).map(Arc::new)
        })
        .clone()
}

/// Returns `true` when `liblitert-lm.so` is present and dynamically loaded cleanly.
pub fn is_available() -> bool {
    if find_litert_lib_path().is_none() {
        return false;
    }
    get_api().is_ok()
}

// ── Model Discovery (matches LanApiServer.kt roots) ──────────────────────

pub fn discover_models() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = vec![
        PathBuf::from("/sdcard/Download"),
        PathBuf::from("/sdcard/SophiaHub/models"),
        PathBuf::from("/sdcard/Models"),
        PathBuf::from("/sdcard/models"),
        PathBuf::from("/sdcard/AI"),
        PathBuf::from("/sdcard/Documents"),
        crate::config::data_dir().join("models"),
    ];
    if let Ok(extra) = std::env::var("SOPHIA_MODEL_PATH") {
        let p = PathBuf::from(extra.trim());
        if p.is_file() {
            return vec![p];
        } else if p.is_dir() {
            roots.insert(0, p);
        }
    }

    let mut found = Vec::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&root) {
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_file() {
                    if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                        let low = ext.to_lowercase();
                        if low == "litertlm" || low == "task" {
                            found.push(p);
                        }
                    }
                }
            }
        }
    }
    found.sort_by(|a, b| {
        let na = a.file_name().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
        let nb = b.file_name().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
        na.cmp(&nb)
    });
    found.dedup();
    found
}

fn is_npu_model(p: &Path) -> bool {
    let name = p
        .file_name()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_lowercase();
    name.contains("sm8750") || name.contains("qualcomm") || name.contains("npu") || name.contains("qnn")
}

fn pick_model_file(requested: Option<&str>, current_path: Option<&Path>) -> Option<PathBuf> {
    let models = discover_models();
    if models.is_empty() {
        return None;
    }
    if let Some(req) = requested {
        let q = req.trim().to_lowercase();
        if !q.is_empty() && q != "gemma-4" && q != "default" && q != "local" {
            if let Some(m) = models.iter().find(|p| {
                let n = p.file_name().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
                n.contains(&q) || n.replace('_', "-").contains(&q.replace('_', "-"))
            }) {
                return Some(m.clone());
            }
        }
    }
    if let Some(cur) = current_path {
        if let Some(m) = models.iter().find(|p| p.as_path() == cur) {
            return Some(m.clone());
        }
    }
    // Prefer SM8750 / Qualcomm NPU model, then largest .litertlm (Gemma 4 E4B)
    let mut ranked = models;
    ranked.sort_by(|a, b| {
        let na = is_npu_model(a);
        let nb = is_npu_model(b);
        nb.cmp(&na).then_with(|| {
            let sa = std::fs::metadata(a).map(|m| m.len()).unwrap_or(0);
            let sb = std::fs::metadata(b).map(|m| m.len()).unwrap_or(0);
            sb.cmp(&sa)
        })
    });
    ranked.into_iter().next()
}

// ── Engine Lifecycle (NPU -> GPU -> CPU ladder) ──────────────────────────

unsafe fn clear_cached_conv_locked(api: &LiteRtApi, st: &mut EngineState) {
    if !st.cached_conv.is_null() {
        (api.conversation_delete)(st.cached_conv);
        st.cached_conv = ptr::null_mut();
    }
    st.cached_session_id = None;
    st.cached_session_sig = None;
    st.cached_turn_count = 0;
    st.cached_tokens_used = 0;
}

unsafe fn ensure_engine_locked(
    api: &LiteRtApi,
    st: &mut EngineState,
    model_path: &Path,
    max_num_tokens: i32,
    force_cpu: bool,
) -> Result<*mut LiteRtLmEngine, String> {
    if !st.engine.is_null() && st.model_path.as_deref() == Some(model_path) {
        return Ok(st.engine);
    }

    // Tear down any previous engine before loading a new one
    clear_cached_conv_locked(api, st);
    if !st.engine.is_null() {
        (api.engine_delete)(st.engine);
        st.engine = ptr::null_mut();
    }

    let prefer_npu = !force_cpu && is_npu_model(model_path);
    let desired_ctx = if prefer_npu {
        max_num_tokens.clamp(MIN_CONTEXT_TOKENS, 4096)
    } else {
        max_num_tokens.clamp(MIN_CONTEXT_TOKENS, MAX_CONTEXT_TOKENS)
    };

    let native_lib_dir = resolve_native_lib_dir();
    let cache_dir = resolve_cache_dir();

    struct Attempt {
        label: &'static str,
        backend: &'static str,
        vision: Option<&'static str>,
        audio: Option<&'static str>,
        max_images: i32,
    }

    let attempts: Vec<Attempt> = if force_cpu {
        vec![Attempt {
            label: "CPU",
            backend: "cpu",
            vision: None,
            audio: None,
            max_images: 0,
        }]
    } else if prefer_npu {
        vec![
            Attempt {
                label: "NPU+GPU-vision+CPU-audio",
                backend: "npu",
                vision: Some("gpu"),
                audio: Some("cpu"),
                max_images: 4,
            },
            Attempt {
                label: "NPU+GPU-vision",
                backend: "npu",
                vision: Some("gpu"),
                audio: None,
                max_images: 4,
            },
            Attempt {
                label: "NPU-text-only",
                backend: "npu",
                vision: None,
                audio: None,
                max_images: 0,
            },
        ]
    } else {
        vec![
            Attempt {
                label: "GPU+vision+audio",
                backend: "gpu",
                vision: Some("gpu"),
                audio: Some("cpu"),
                max_images: 1,
            },
            Attempt {
                label: "GPU-text-only",
                backend: "gpu",
                vision: None,
                audio: None,
                max_images: 0,
            },
            Attempt {
                label: "CPU-fallback",
                backend: "cpu",
                vision: None,
                audio: None,
                max_images: 0,
            },
        ]
    };

    let c_model = CString::new(model_path.to_string_lossy().as_ref())
        .map_err(|_| "Invalid NUL in model path".to_string())?;
    let c_cache = CString::new(cache_dir.as_str()).ok();
    let c_dispatch = native_lib_dir
        .as_deref()
        .and_then(|d| CString::new(d).ok());

    let mut all_errs: Vec<String> = Vec::new();
    for att in &attempts {
        let t0 = Instant::now();
        info!(
            "[LiteRT-FFI] Loading {} [{}] (ctx={}, dispatch={:?})...",
            model_path.file_name().and_then(|x| x.to_str()).unwrap_or("model"),
            att.label,
            desired_ctx,
            native_lib_dir
        );

        let c_backend = CString::new(att.backend).unwrap();
        let c_vision = att.vision.map(|v| CString::new(v).unwrap());
        let c_audio = att.audio.map(|a| CString::new(a).unwrap());

        let mut settings: *mut LiteRtLmEngineSettings = ptr::null_mut();
        let rc = (api.engine_settings_create)(
            c_model.as_ptr(),
            c_backend.as_ptr(),
            c_vision.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
            c_audio.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
            &mut settings,
        );
        if let Err(e) = api.check(rc, "engine_settings_create") {
            all_errs.push(format!("[{}] {}", att.label, e));
            continue;
        }

        let _ = (api.engine_settings_set_max_num_tokens)(settings, desired_ctx);
        if att.max_images > 0 {
            let _ = (api.engine_settings_set_max_num_images)(settings, att.max_images);
        }
        if let Some(ref cc) = c_cache {
            let _ = (api.engine_settings_set_cache_dir)(settings, cc.as_ptr());
        }
        if att.backend == "npu" {
            if let Some(ref cd) = c_dispatch {
                let _ = (api.engine_settings_set_litert_dispatch_lib_dir)(settings, cd.as_ptr());
            }
        }
        let _ = (api.engine_settings_enable_benchmark)(settings);

        let mut engine: *mut LiteRtLmEngine = ptr::null_mut();
        let rc_create = (api.engine_create)(settings, &mut engine);
        (api.engine_settings_delete)(settings);

        match api.check(rc_create, "engine_create") {
            Ok(()) if !engine.is_null() => {
                let dt_ms = t0.elapsed().as_millis();
                info!(
                    "[LiteRT-FFI] Engine READY [{}] in {} ms (ctx={})",
                    att.label, dt_ms, desired_ctx
                );
                st.engine = engine;
                st.model_path = Some(model_path.to_path_buf());
                st.model_name = model_path
                    .file_name()
                    .and_then(|x| x.to_str())
                    .map(|s| s.to_string());
                st.backend_name = att.backend.to_string();
                st.vision_enabled = att.vision.is_some();
                st.audio_enabled = att.audio.is_some();
                st.max_tokens = desired_ctx;
                st.last_init_error = None;
                return Ok(engine);
            }
            Ok(()) => {
                all_errs.push(format!("[{}] engine_create returned NULL", att.label));
            }
            Err(e) => {
                warn!("[LiteRT-FFI] Attempt [{}] failed: {}", att.label, e);
                all_errs.push(format!("[{}] {}", att.label, e));
            }
        }
    }

    let summary = all_errs.join(" | ");
    st.last_init_error = Some(summary.clone());
    Err(format!("All LiteRT-LM FFI backends failed: {}", summary))
}

/// Releases the native NPU/GPU engine and frees ~3.85 GB RAM immediately.
pub fn unload_engine() -> bool {
    let Ok(api) = get_api() else {
        return false;
    };
    let Ok(mut st) = engine_mutex().lock() else {
        return false;
    };
    unsafe {
        clear_cached_conv_locked(&api, &mut st);
        if !st.engine.is_null() {
            (api.engine_delete)(st.engine);
            st.engine = ptr::null_mut();
            info!("[LiteRT-FFI] Native engine unloaded (RAM/NPU freed)");
            return true;
        }
    }
    false
}

/// Resets the persistent KV-cached chat conversation without unloading weights.
pub fn reset_session() {
    if let (Ok(api), Ok(mut st)) = (get_api(), engine_mutex().lock()) {
        unsafe {
            clear_cached_conv_locked(&api, &mut st);
        }
    }
}

/// Cancels any currently running generation turn immediately.
pub fn cancel_in_flight() -> bool {
    let conv = IN_FLIGHT_CONV.load(Ordering::Acquire);
    if conv.is_null() {
        return false;
    }
    IN_FLIGHT_CANCELLED.store(true, Ordering::Release);
    if let Ok(api) = get_api() {
        unsafe {
            let _ = (api.conversation_cancel_process)(conv);
        }
        return true;
    }
    false
}

/// Preloads the NPU model in a background OS thread on hub startup.
pub fn warmup_async() {
    if WARMUP_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::Builder::new()
        .name("litert-ffi-warmup".to_string())
        .spawn(|| {
            let Ok(api) = get_api() else {
                return;
            };
            let Some(model) = pick_model_file(None, None) else {
                warn!("[LiteRT-FFI] Warmup skipped: no .litertlm model found");
                return;
            };
            let Ok(mut st) = engine_mutex().lock() else {
                return;
            };
            unsafe {
                if let Err(e) = ensure_engine_locked(&api, &mut st, &model, DEFAULT_CONTEXT_TOKENS, false) {
                    warn!("[LiteRT-FFI] Warmup failed: {}", e);
                }
            }
        })
        .ok();
}

// ── OpenAI Message Conversion -> LiteRT-LM Conversation JSON ─────────────

fn strip_data_url_b64(raw: &str) -> String {
    let t = raw.trim();
    if t.len() > 5 && t[..5].eq_ignore_ascii_case("data:") {
        if let Some(comma) = t.find(',') {
            return t[comma + 1..].trim().to_string();
        }
    }
    t.to_string()
}

/// Converts a single OpenAI message (`{"role": "...", "content": ...}`) to LiteRT-LM
/// conversation message JSON (`{"role": "...", "content": [{"type": "text"|"image"|"audio", ...}]}`).
fn convert_openai_message(msg: &Value) -> (String, Value, bool, usize) {
    let role = msg
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("user")
        .to_lowercase();
    let norm_role = match role.as_str() {
        "system" => "system",
        "assistant" | "model" => "assistant",
        "tool" => "tool",
        _ => "user",
    }
    .to_string();

    let mut parts: Vec<Value> = Vec::new();
    let mut has_media = false;
    let mut char_len = 0usize;

    match msg.get("content") {
        Some(Value::String(s)) => {
            char_len += s.len();
            if !s.is_empty() {
                parts.push(json!({ "type": "text", "text": s }));
            }
        }
        Some(Value::Array(arr)) => {
            for item in arr {
                let ptype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match ptype {
                    "text" | "input_text" => {
                        if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                            char_len += t.len();
                            if !t.is_empty() {
                                parts.push(json!({ "type": "text", "text": t }));
                            }
                        }
                    }
                    "image_url" | "image" => {
                        let raw_url = item
                            .get("image_url")
                            .and_then(|iu| iu.get("url").and_then(|u| u.as_str()).or_else(|| iu.as_str()))
                            .or_else(|| item.get("blob").and_then(|b| b.as_str()))
                            .unwrap_or("");
                        let b64 = strip_data_url_b64(raw_url);
                        if !b64.is_empty() {
                            has_media = true;
                            parts.push(json!({ "type": "image", "blob": b64 }));
                        }
                    }
                    "input_audio" | "audio" => {
                        let raw_data = item
                            .get("input_audio")
                            .and_then(|ia| ia.get("data").and_then(|d| d.as_str()))
                            .or_else(|| item.get("data").and_then(|d| d.as_str()))
                            .or_else(|| item.get("blob").and_then(|b| b.as_str()))
                            .unwrap_or("");
                        let b64 = strip_data_url_b64(raw_data);
                        if !b64.is_empty() {
                            has_media = true;
                            parts.push(json!({ "type": "audio", "blob": b64 }));
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }

    let litert_msg = json!({
        "role": norm_role,
        "content": parts
    });
    (norm_role, litert_msg, has_media, char_len)
}

fn parse_constraint(req: &Value) -> Option<(c_int, String)> {
    let rf = req.get("response_format")?.as_object()?;
    let rtype = rf.get("type")?.as_str()?.trim().to_lowercase();
    match rtype.as_str() {
        "json_schema" => {
            let js = rf.get("json_schema")?;
            let schema_val = js.get("schema").unwrap_or(js);
            let s = if let Some(raw) = schema_val.as_str() {
                raw.to_string()
            } else {
                schema_val.to_string()
            };
            if s.is_empty() {
                None
            } else {
                Some((CONSTRAINT_TYPE_JSON_SCHEMA, s))
            }
        }
        "regex" => {
            let pat = rf.get("pattern")?.as_str()?.trim();
            if pat.is_empty() {
                None
            } else {
                Some((CONSTRAINT_TYPE_REGEX, pat.to_string()))
            }
        }
        _ => None,
    }
}

fn extract_reply_and_thought(raw_json: &str) -> (String, String, Option<String>) {
    let Ok(v) = serde_json::from_str::<Value>(raw_json) else {
        return (raw_json.trim().to_string(), String::new(), None);
    };
    let mut text = String::new();
    match v.get("content") {
        Some(Value::String(s)) => text.push_str(s),
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(t) = item.get("text").and_then(|x| x.as_str()) {
                    text.push_str(t);
                }
            }
        }
        _ => {}
    }
    let thought = v
        .pointer("/channels/thought")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let finish_reason = v
        .get("finish_reason")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    (text, thought, finish_reason)
}

unsafe fn read_benchmark(api: &LiteRtApi, conv: *mut LiteRtLmConversation) -> (u64, usize, f64, usize, f64) {
    let mut bi: *mut LiteRtLmBenchmarkInfo = ptr::null_mut();
    if (api.conversation_get_benchmark_info)(conv, &mut bi) != STATUS_OK || bi.is_null() {
        return (0, 0, 0.0, 0, 0.0);
    }

    let mut ttft_sec: f64 = 0.0;
    let _ = (api.benchmark_info_get_time_to_first_token)(bi, &mut ttft_sec);

    let mut n_pre: usize = 0;
    let mut n_dec: usize = 0;
    let _ = (api.benchmark_info_get_num_prefill_turns)(bi, &mut n_pre);
    let _ = (api.benchmark_info_get_num_decode_turns)(bi, &mut n_dec);

    let mut pre_toks: usize = 0;
    let mut pre_tps: f64 = 0.0;
    if n_pre > 0 {
        let idx = n_pre - 1;
        let _ = (api.benchmark_info_get_prefill_token_count_at)(bi, idx, &mut pre_toks);
        let _ = (api.benchmark_info_get_prefill_tokens_per_sec_at)(bi, idx, &mut pre_tps);
    }

    let mut dec_toks: usize = 0;
    let mut dec_tps: f64 = 0.0;
    if n_dec > 0 {
        let idx = n_dec - 1;
        let _ = (api.benchmark_info_get_decode_token_count_at)(bi, idx, &mut dec_toks);
        let _ = (api.benchmark_info_get_decode_tokens_per_sec_at)(bi, idx, &mut dec_tps);
    }

    (api.benchmark_info_delete)(bi);
    let ttft_ms = if ttft_sec.is_finite() && ttft_sec > 0.0 {
        (ttft_sec * 1000.0).round() as u64
    } else {
        0
    };
    (ttft_ms, pre_toks, pre_tps, dec_toks, dec_tps)
}

fn record_run_metric(
    ttft_ms: u64,
    elapsed_ms: u64,
    prefill_tokens: usize,
    prefill_tps: f64,
    decode_tokens: usize,
    decode_tps: f64,
    kv_hit: bool,
) {
    let tel = telemetry();
    tel.total_requests.fetch_add(1, Ordering::Relaxed);
    if kv_hit {
        tel.kv_hits.fetch_add(1, Ordering::Relaxed);
    } else {
        tel.kv_misses.fetch_add(1, Ordering::Relaxed);
    }
    tel.last_ttft_ms.store(ttft_ms, Ordering::Relaxed);
    tel.last_elapsed_ms.store(elapsed_ms, Ordering::Relaxed);
    if let Ok(mut q) = tel.recent_runs.lock() {
        if q.len() >= 12 {
            q.pop_front();
        }
        q.push_back(RunMetric {
            ts_ms: chrono::Utc::now().timestamp_millis(),
            prefill_tokens,
            prefill_tps,
            decode_tokens,
            decode_tps,
            ttft_ms,
            elapsed_ms,
            kv_hit,
        });
    }
}

fn hash_str(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

unsafe fn create_conversation(
    api: &LiteRtApi,
    engine: *mut LiteRtLmEngine,
    system_text: &str,
    history_msgs: &[Value],
    temperature: f32,
    top_p: f32,
    top_k: i32,
    max_output_tokens: Option<i32>,
    enable_thinking: bool,
    thinking_budget: i32,
    enable_constrained: bool,
) -> Result<*mut LiteRtLmConversation, String> {
    let mut sampler: *mut LiteRtLmSamplerParams = ptr::null_mut();
    let stype = if temperature <= 0.001 {
        SAMPLER_TYPE_GREEDY
    } else {
        SAMPLER_TYPE_TOP_P
    };
    api.check((api.sampler_params_create)(stype, &mut sampler), "sampler_params_create")?;
    if stype == SAMPLER_TYPE_TOP_P {
        let _ = (api.sampler_params_set_temperature)(sampler, temperature);
        let _ = (api.sampler_params_set_top_p)(sampler, top_p);
        let _ = (api.sampler_params_set_top_k)(sampler, top_k);
    }

    let mut sess_cfg: *mut LiteRtLmSessionConfig = ptr::null_mut();
    let rc_sc = (api.session_config_create)(&mut sess_cfg);
    if let Err(e) = api.check(rc_sc, "session_config_create") {
        (api.sampler_params_delete)(sampler);
        return Err(e);
    }
    let _ = (api.session_config_set_sampler_params)(sess_cfg, sampler);
    if let Some(mot) = max_output_tokens {
        let _ = (api.session_config_set_max_output_tokens)(sess_cfg, mot);
    }

    let mut think_cfg: *mut LiteRtLmThinkingConfig = ptr::null_mut();
    if (api.thinking_config_create)(&mut think_cfg) == STATUS_OK && !think_cfg.is_null() {
        let _ = (api.thinking_config_set_enable_thinking)(think_cfg, enable_thinking);
        if enable_thinking && thinking_budget > 0 {
            let _ = (api.thinking_config_set_thinking_token_budget)(think_cfg, thinking_budget);
        }
    }

    let mut conv_cfg: *mut LiteRtLmConversationConfig = ptr::null_mut();
    let rc_cc = (api.conversation_config_create)(&mut conv_cfg);
    if let Err(e) = api.check(rc_cc, "conversation_config_create") {
        if !think_cfg.is_null() {
            (api.thinking_config_delete)(think_cfg);
        }
        (api.session_config_delete)(sess_cfg);
        (api.sampler_params_delete)(sampler);
        return Err(e);
    }

    let _ = (api.conversation_config_set_session_config)(conv_cfg, sess_cfg);
    if !think_cfg.is_null() {
        let _ = (api.conversation_config_set_thinking_config)(conv_cfg, think_cfg);
    }
    if enable_constrained {
        let _ = (api.conversation_config_set_enable_constrained_decoding)(conv_cfg, true);
    }

    // Note: LiteRT-LM conversation.cc wraps system_message_json inside {"role":"system","content": ...}
    if !system_text.is_empty() {
        let sys_content_json = json!([{ "type": "text", "text": system_text }]).to_string();
        if let Ok(cs) = CString::new(sys_content_json) {
            let _ = (api.conversation_config_set_system_message)(conv_cfg, cs.as_ptr());
        }
    }
    if !history_msgs.is_empty() {
        let hist_json = Value::Array(history_msgs.to_vec()).to_string();
        if let Ok(ch) = CString::new(hist_json) {
            let _ = (api.conversation_config_set_messages)(conv_cfg, ch.as_ptr());
        }
    }

    let mut conv: *mut LiteRtLmConversation = ptr::null_mut();
    let rc_conv = (api.conversation_create)(engine, conv_cfg, &mut conv);

    (api.conversation_config_delete)(conv_cfg);
    if !think_cfg.is_null() {
        (api.thinking_config_delete)(think_cfg);
    }
    (api.session_config_delete)(sess_cfg);
    (api.sampler_params_delete)(sampler);

    api.check(rc_conv, "conversation_create")?;
    if conv.is_null() {
        return Err("conversation_create returned NULL".to_string());
    }
    Ok(conv)
}

unsafe fn build_optional_args(
    api: &LiteRtApi,
    max_output_tokens: Option<i32>,
    enable_thinking: bool,
    thinking_budget: i32,
    constraint: Option<&(c_int, String)>,
) -> *mut LiteRtLmConversationOptionalArgs {
    let mut args: *mut LiteRtLmConversationOptionalArgs = ptr::null_mut();
    if (api.optional_args_create)(&mut args) != STATUS_OK || args.is_null() {
        return ptr::null_mut();
    }
    if let Some(mot) = max_output_tokens {
        let _ = (api.optional_args_set_max_output_tokens)(args, mot);
    }
    let mut think_cfg: *mut LiteRtLmThinkingConfig = ptr::null_mut();
    if (api.thinking_config_create)(&mut think_cfg) == STATUS_OK && !think_cfg.is_null() {
        let _ = (api.thinking_config_set_enable_thinking)(think_cfg, enable_thinking);
        if enable_thinking && thinking_budget > 0 {
            let _ = (api.thinking_config_set_thinking_token_budget)(think_cfg, thinking_budget);
        }
        let _ = (api.optional_args_set_thinking_config)(args, think_cfg);
        (api.thinking_config_delete)(think_cfg);
    }
    if let Some((ctype, cstr)) = constraint {
        if let Ok(c_pat) = CString::new(cstr.as_str()) {
            let _ = (api.optional_args_set_constraint)(args, *ctype, c_pat.as_ptr());
        }
    }
    args
}

struct PreparedRequest {
    requested_model: Option<String>,
    system_text: String,
    history_msgs: Vec<Value>,
    last_msg: Value,
    last_has_media: bool,
    temperature: f32,
    top_p: f32,
    top_k: i32,
    max_output_tokens: Option<i32>,
    context_tokens: i32,
    force_cpu: bool,
    enable_thinking: bool,
    thinking_budget: i32,
    session_id: String,
    reset_session: bool,
    is_ephemeral: bool,
    system_cache_key: String,
    constraint: Option<(c_int, String)>,
    initial_context_est: usize,
}

fn prepare_request(req: &Value) -> Result<PreparedRequest, String> {
    let msgs = req
        .get("messages")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "messages array is required".to_string())?;
    if msgs.is_empty() {
        return Err("messages array is empty".to_string());
    }

    let mut system_parts: Vec<String> = Vec::new();
    let mut turns: Vec<(Value, bool, usize)> = Vec::new();

    for m in msgs {
        let (role, litert_msg, has_media, clen) = convert_openai_message(m);
        if role == "system" {
            if let Some(arr) = litert_msg.get("content").and_then(|c| c.as_array()) {
                for p in arr {
                    if let Some(t) = p.get("text").and_then(|x| x.as_str()) {
                        if !t.trim().is_empty() {
                            system_parts.push(t.trim().to_string());
                        }
                    }
                }
            }
        } else {
            turns.push((litert_msg, has_media, clen));
        }
    }

    if turns.is_empty() {
        return Err("No user/assistant turn in messages".to_string());
    }

    let (last_msg, last_has_media, _) = turns.pop().unwrap();
    let system_text = system_parts.join("\n\n");
    let history_chars: usize = turns.iter().map(|(_, _, l)| *l).sum();
    let initial_context_est = ((system_text.len() + history_chars) * 2) / 3 + 128;
    let history_msgs: Vec<Value> = turns.into_iter().map(|(m, _, _)| m).collect();

    let requested_model = req
        .get("model")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let temperature = req
        .get("temperature")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.50)
        .clamp(0.0, 2.0) as f32;
    let top_p = req
        .get("top_p")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.80)
        .clamp(0.05, 1.0) as f32;
    let top_k = req
        .get("top_k")
        .and_then(|v| v.as_i64())
        .unwrap_or(24)
        .clamp(1, 256) as i32;
    let max_output_tokens = req
        .get("max_tokens")
        .and_then(|v| v.as_i64())
        .map(|n| n.clamp(16, 4096) as i32);
    let context_tokens = req
        .get("max_context_tokens")
        .and_then(|v| v.as_i64())
        .unwrap_or(DEFAULT_CONTEXT_TOKENS as i64)
        .clamp(MIN_CONTEXT_TOKENS as i64, MAX_CONTEXT_TOKENS as i64) as i32;
    let force_cpu = req
        .get("backend")
        .and_then(|v| v.as_str())
        .map(|b| b.eq_ignore_ascii_case("cpu"))
        .unwrap_or(false);
    let enable_thinking = req
        .get("enable_thinking")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let thinking_budget = if enable_thinking {
        req.get("thinking_budget")
            .and_then(|v| v.as_i64())
            .unwrap_or(256)
            .clamp(0, 4096) as i32
    } else {
        0
    };
    let session_id = req
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let reset_session = req
        .get("reset_session")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let low_sid = session_id.to_lowercase();
    let is_ephemeral = req
        .get("ephemeral")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || low_sid.starts_with("bg")
        || low_sid.starts_with("alert")
        || low_sid.starts_with("skywatch")
        || low_sid.starts_with("userside")
        || low_sid.starts_with("memory")
        || low_sid.starts_with("thought")
        || low_sid.starts_with("sleep")
        || low_sid.starts_with("vision");
    let system_cache_key = req
        .get("system_cache_key")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{:x}", hash_str(&system_text)));
    let constraint = parse_constraint(req);

    Ok(PreparedRequest {
        requested_model,
        system_text,
        history_msgs,
        last_msg,
        last_has_media,
        temperature,
        top_p,
        top_k,
        max_output_tokens,
        context_tokens,
        force_cpu,
        enable_thinking,
        thinking_budget,
        session_id,
        reset_session,
        is_ephemeral,
        system_cache_key,
        constraint,
        initial_context_est,
    })
}

// ── Synchronous (Non-Streaming) Chat Completion ──────────────────────────

fn execute_chat_sync(req: Value) -> Result<Value, String> {
    let api = get_api()?;
    let prep = prepare_request(&req)?;
    let t0 = Instant::now();

    let mut st = engine_mutex()
        .lock()
        .map_err(|_| "LiteRT-FFI engine mutex poisoned".to_string())?;

    let model_path = pick_model_file(prep.requested_model.as_deref(), st.model_path.as_deref())
        .ok_or_else(|| "No .litertlm model found on device".to_string())?;

    let engine = unsafe {
        ensure_engine_locked(&api, &mut st, &model_path, prep.context_tokens, prep.force_cpu)?
    };
    let model_name = st
        .model_name
        .clone()
        .unwrap_or_else(|| "gemma-4".to_string());
    let backend_name = st.backend_name.clone();
    let active_max_tokens = st.max_tokens.max(1) as usize;

    let want_reuse = !prep.is_ephemeral && !prep.last_has_media;
    let session_sig = format!(
        "{}|{}|{}|{}|{}|{}",
        model_path.display(),
        backend_name,
        prep.system_cache_key,
        prep.enable_thinking,
        prep.thinking_budget,
        prep.constraint.is_some()
    );
    let min_headroom = if active_max_tokens <= 4096 { 960 } else { 1280 };
    let has_headroom = st.cached_tokens_used + min_headroom < active_max_tokens;
    let can_reuse = want_reuse
        && !prep.reset_session
        && !st.cached_conv.is_null()
        && st.cached_session_id.as_deref() == Some(prep.session_id.as_str())
        && st.cached_session_sig.as_deref() == Some(session_sig.as_str())
        && st.cached_turn_count < MAX_CACHED_TURNS
        && has_headroom;

    let mut kv_hit = false;
    let conv: *mut LiteRtLmConversation = unsafe {
        if can_reuse {
            kv_hit = true;
            st.cached_conv
        } else {
            if want_reuse {
                clear_cached_conv_locked(&api, &mut st);
            }
            let c = create_conversation(
                &api,
                engine,
                &prep.system_text,
                &prep.history_msgs,
                prep.temperature,
                prep.top_p,
                prep.top_k,
                prep.max_output_tokens,
                prep.enable_thinking,
                prep.thinking_budget,
                prep.constraint.is_some(),
            )?;
            if want_reuse {
                st.cached_conv = c;
                st.cached_session_id = Some(prep.session_id.clone());
                st.cached_session_sig = Some(session_sig);
                st.cached_turn_count = 0;
                st.cached_tokens_used = prep.initial_context_est;
            }
            c
        }
    };

    let msg_json_str = prep.last_msg.to_string();
    let c_msg = CString::new(msg_json_str).map_err(|_| "NUL in message JSON".to_string())?;
    let extra_ctx_str = json!({ "enable_thinking": prep.enable_thinking }).to_string();
    let c_extra = CString::new(extra_ctx_str).unwrap();

    IN_FLIGHT_CANCELLED.store(false, Ordering::Release);
    IN_FLIGHT_CONV.store(conv, Ordering::Release);

    let send_res: Result<(String, String, Option<String>, u64, usize, f64, usize, f64), String> =
        unsafe {
            let opt_args = build_optional_args(
                &api,
                prep.max_output_tokens,
                prep.enable_thinking,
                prep.thinking_budget,
                prep.constraint.as_ref(),
            );
            let mut out_resp: *mut LiteRtLmJsonResponse = ptr::null_mut();
            let rc = (api.conversation_send_message)(
                conv,
                c_msg.as_ptr(),
                c_extra.as_ptr(),
                opt_args,
                &mut out_resp,
            );
            if !opt_args.is_null() {
                (api.optional_args_delete)(opt_args);
            }
            IN_FLIGHT_CONV.store(ptr::null_mut(), Ordering::Release);

            if let Err(e) = api.check(rc, "conversation_send_message") {
                if !out_resp.is_null() {
                    (api.json_response_delete)(out_resp);
                }
                Err(e)
            } else if out_resp.is_null() {
                Err("conversation_send_message returned NULL response".to_string())
            } else {
                let mut json_ptr: *const c_char = ptr::null();
                let rc_str = (api.json_response_get_string)(out_resp, &mut json_ptr);
                let raw = if rc_str == STATUS_OK && !json_ptr.is_null() {
                    CStr::from_ptr(json_ptr).to_string_lossy().into_owned()
                } else {
                    String::new()
                };
                (api.json_response_delete)(out_resp);

                let (reply, thought, finish_reason) = extract_reply_and_thought(&raw);
                let (ttft_ms, pre_toks, pre_tps, dec_toks, dec_tps) = read_benchmark(&api, conv);

                let mut live_toks: usize = 0;
                if want_reuse {
                    st.cached_turn_count += 1;
                    if (api.conversation_get_token_count)(conv, &mut live_toks) == STATUS_OK
                        && live_toks > 0
                    {
                        st.cached_tokens_used = live_toks;
                    } else {
                        st.cached_tokens_used += pre_toks + dec_toks;
                    }
                }
                Ok((
                    reply,
                    thought,
                    finish_reason,
                    ttft_ms,
                    pre_toks,
                    pre_tps,
                    dec_toks,
                    dec_tps,
                ))
            }
        };

    // Destroy ephemeral conversations immediately; invalidate cached conv on error
    unsafe {
        if !want_reuse {
            (api.conversation_delete)(conv);
        } else if send_res.is_err() {
            clear_cached_conv_locked(&api, &mut st);
        }
    }

    let (reply, thought, finish_reason, ttft_ms, pre_toks, pre_tps, dec_toks, dec_tps) = send_res?;
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let eff_ttft = if kv_hit && pre_toks > 0 && pre_tps > 0.0 {
        let prefill_ms = (pre_toks as f64 / pre_tps) * 1000.0;
        let first_dec_ms = if dec_tps > 0.0 { 1000.0 / dec_tps } else { 0.0 };
        ((prefill_ms + first_dec_ms).round() as u64).min(elapsed_ms).max(1)
    } else if ttft_ms > 0 {
        ttft_ms
    } else {
        elapsed_ms
    };

    record_run_metric(
        eff_ttft,
        elapsed_ms,
        pre_toks,
        pre_tps,
        dec_toks,
        dec_tps,
        kv_hit,
    );

    info!(
        "[LiteRT-FFI] ok backend={} kv_hit={} prefill={}({:.1}t/s) decode={}({:.1}t/s) ttft={}ms total={}ms",
        backend_name, kv_hit, pre_toks, pre_tps, dec_toks, dec_tps, eff_ttft, elapsed_ms
    );

    let mut msg_obj = json!({
        "role": "assistant",
        "content": reply.trim(),
    });
    if !thought.is_empty() {
        msg_obj["reasoning_content"] = json!(thought);
    }

    Ok(json!({
        "id": format!("chatcmpl-ffi-{}", &uuid::Uuid::new_v4().to_string()[..12]),
        "object": "chat.completion",
        "created": chrono::Utc::now().timestamp(),
        "model": model_name,
        "choices": [{
            "index": 0,
            "message": msg_obj,
            "finish_reason": finish_reason.unwrap_or_else(|| "stop".to_string())
        }],
        "usage": {
            "prompt_tokens": pre_toks,
            "completion_tokens": dec_toks,
            "total_tokens": pre_toks + dec_toks
        },
        "litert_ffi": {
            "backend": backend_name,
            "kv_hit": kv_hit,
            "ttft_ms": eff_ttft,
            "elapsed_ms": elapsed_ms,
            "prefill_tps": pre_tps,
            "decode_tps": dec_tps
        }
    }))
}

/// Async entry point for non-streaming OpenAI-compatible chat completion directly via Rust FFI.
pub async fn chat_completions_json(req: Value, timeout_secs: u64) -> Result<Value, String> {
    let dur = Duration::from_secs(timeout_secs.max(10));
    match tokio::time::timeout(dur, tokio::task::spawn_blocking(move || execute_chat_sync(req))).await
    {
        Ok(Ok(res)) => res,
        Ok(Err(join_err)) => Err(format!("LiteRT-FFI worker panic: {}", join_err)),
        Err(_) => {
            cancel_in_flight();
            Err(format!("LiteRT-FFI timeout after {}s", dur.as_secs()))
        }
    }
}

// ── Streaming (SSE) Chat Completion via C Callback Trampoline ────────────

struct StreamCallbackCtx {
    api: Arc<LiteRtApi>,
    tx: tokio::sync::mpsc::UnboundedSender<String>,
    completion_id: String,
    created: i64,
    model_name: String,
    t0: Instant,
    ttft_ms: AtomicU64,
    had_error: AtomicBool,
}

unsafe extern "C" fn stream_trampoline(
    callback_data: *mut c_void,
    chunk: *const LiteRtLmStreamChunk,
) {
    if callback_data.is_null() || chunk.is_null() {
        return;
    }
    let ctx = &*(callback_data as *const StreamCallbackCtx);

    let mut is_final = false;
    let _ = (ctx.api.stream_chunk_is_final)(chunk, &mut is_final);

    if is_final {
        let mut err_ptr: *const c_char = ptr::null();
        let _ = (ctx.api.stream_chunk_get_error)(chunk, &mut err_ptr);
        if !err_ptr.is_null() {
            let err_str = CStr::from_ptr(err_ptr).to_string_lossy().into_owned();
            if !err_str.is_empty() {
                ctx.had_error.store(true, Ordering::Release);
                let _ = ctx.tx.send(json!({ "error": err_str }).to_string());
            }
        }
        return;
    }

    let mut text_ptr: *const c_char = ptr::null();
    if (ctx.api.stream_chunk_get_text)(chunk, &mut text_ptr) != STATUS_OK || text_ptr.is_null() {
        return;
    }
    let raw = CStr::from_ptr(text_ptr).to_string_lossy();
    let (delta_text, delta_thought, _) = extract_reply_and_thought(&raw);
    if delta_text.is_empty() && delta_thought.is_empty() {
        return;
    }

    let _ = ctx.ttft_ms.compare_exchange(
        0,
        ctx.t0.elapsed().as_millis().max(1) as u64,
        Ordering::AcqRel,
        Ordering::Relaxed,
    );

    let mut delta = json!({});
    if !delta_text.is_empty() {
        delta["content"] = json!(delta_text);
    }
    if !delta_thought.is_empty() {
        delta["reasoning_content"] = json!(delta_thought);
    }

    let frame = json!({
        "id": ctx.completion_id,
        "object": "chat.completion.chunk",
        "created": ctx.created,
        "model": ctx.model_name,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": Value::Null
        }]
    });
    let _ = ctx.tx.send(frame.to_string());
}

/// Starts a streaming OpenAI-compatible SSE completion directly via `litert_lm_conversation_send_message_stream`.
/// Returns an unbounded receiver yielding JSON strings (and finally `"[DONE]"`).
pub fn chat_completions_stream(
    req: Value,
) -> Result<tokio::sync::mpsc::UnboundedReceiver<String>, String> {
    let api = get_api()?;
    let prep = prepare_request(&req)?;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    std::thread::Builder::new()
        .name("litert-ffi-stream".to_string())
        .spawn(move || {
            let t0 = Instant::now();
            let completion_id = format!("chatcmpl-ffi-{}", &uuid::Uuid::new_v4().to_string()[..12]);
            let created = chrono::Utc::now().timestamp();

            let Ok(mut st) = engine_mutex().lock() else {
                let _ = tx.send(json!({ "error": "LiteRT-FFI mutex poisoned" }).to_string());
                let _ = tx.send("[DONE]".to_string());
                return;
            };

            let Some(model_path) =
                pick_model_file(prep.requested_model.as_deref(), st.model_path.as_deref())
            else {
                let _ = tx.send(json!({ "error": "No .litertlm model found" }).to_string());
                let _ = tx.send("[DONE]".to_string());
                return;
            };

            let engine = match unsafe {
                ensure_engine_locked(&api, &mut st, &model_path, prep.context_tokens, prep.force_cpu)
            } {
                Ok(e) => e,
                Err(e) => {
                    let _ = tx.send(json!({ "error": e }).to_string());
                    let _ = tx.send("[DONE]".to_string());
                    return;
                }
            };

            let model_name = st
                .model_name
                .clone()
                .unwrap_or_else(|| "gemma-4".to_string());
            let backend_name = st.backend_name.clone();
            let active_max_tokens = st.max_tokens.max(1) as usize;

            let want_reuse = !prep.is_ephemeral && !prep.last_has_media;
            let session_sig = format!(
                "{}|{}|{}|{}|{}|{}",
                model_path.display(),
                backend_name,
                prep.system_cache_key,
                prep.enable_thinking,
                prep.thinking_budget,
                prep.constraint.is_some()
            );
            let min_headroom = if active_max_tokens <= 4096 { 960 } else { 1280 };
            let has_headroom = st.cached_tokens_used + min_headroom < active_max_tokens;
            let can_reuse = want_reuse
                && !prep.reset_session
                && !st.cached_conv.is_null()
                && st.cached_session_id.as_deref() == Some(prep.session_id.as_str())
                && st.cached_session_sig.as_deref() == Some(session_sig.as_str())
                && st.cached_turn_count < MAX_CACHED_TURNS
                && has_headroom;

            let mut kv_hit = false;
            let conv = match unsafe {
                if can_reuse {
                    kv_hit = true;
                    Ok(st.cached_conv)
                } else {
                    if want_reuse {
                        clear_cached_conv_locked(&api, &mut st);
                    }
                    match create_conversation(
                        &api,
                        engine,
                        &prep.system_text,
                        &prep.history_msgs,
                        prep.temperature,
                        prep.top_p,
                        prep.top_k,
                        prep.max_output_tokens,
                        prep.enable_thinking,
                        prep.thinking_budget,
                        prep.constraint.is_some(),
                    ) {
                        Ok(c) => {
                            if want_reuse {
                                st.cached_conv = c;
                                st.cached_session_id = Some(prep.session_id.clone());
                                st.cached_session_sig = Some(session_sig);
                                st.cached_turn_count = 0;
                                st.cached_tokens_used = prep.initial_context_est;
                            }
                            Ok(c)
                        }
                        Err(e) => Err(e),
                    }
                }
            } {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(json!({ "error": e }).to_string());
                    let _ = tx.send("[DONE]".to_string());
                    return;
                }
            };

            let Ok(c_msg) = CString::new(prep.last_msg.to_string()) else {
                let _ = tx.send(json!({ "error": "NUL in message JSON" }).to_string());
                let _ = tx.send("[DONE]".to_string());
                return;
            };
            let c_extra = CString::new(json!({ "enable_thinking": prep.enable_thinking }).to_string())
                .unwrap();

            let cb_ctx = Box::new(StreamCallbackCtx {
                api: api.clone(),
                tx: tx.clone(),
                completion_id: completion_id.clone(),
                created,
                model_name: model_name.clone(),
                t0,
                ttft_ms: AtomicU64::new(0),
                had_error: AtomicBool::new(false),
            });
            let cb_ptr = &*cb_ctx as *const StreamCallbackCtx as *mut c_void;

            IN_FLIGHT_CANCELLED.store(false, Ordering::Release);
            IN_FLIGHT_CONV.store(conv, Ordering::Release);

            let stream_ok = unsafe {
                let opt_args = build_optional_args(
                    &api,
                    prep.max_output_tokens,
                    prep.enable_thinking,
                    prep.thinking_budget,
                    prep.constraint.as_ref(),
                );
                let rc = (api.conversation_send_message_stream)(
                    conv,
                    c_msg.as_ptr(),
                    c_extra.as_ptr(),
                    opt_args,
                    stream_trampoline,
                    cb_ptr,
                );
                if !opt_args.is_null() {
                    (api.optional_args_delete)(opt_args);
                }
                if let Err(e) = api.check(rc, "conversation_send_message_stream") {
                    IN_FLIGHT_CONV.store(ptr::null_mut(), Ordering::Release);
                    let _ = tx.send(json!({ "error": e }).to_string());
                    false
                } else {
                    let _ = (api.conversation_wait_until_done)(conv);
                    IN_FLIGHT_CONV.store(ptr::null_mut(), Ordering::Release);
                    !cb_ctx.had_error.load(Ordering::Acquire)
                }
            };

            let (bi_ttft, pre_toks, pre_tps, dec_toks, dec_tps) =
                unsafe { read_benchmark(&api, conv) };
            let elapsed_ms = t0.elapsed().as_millis() as u64;
            let ttft_ms = {
                let cb_t = cb_ctx.ttft_ms.load(Ordering::Relaxed);
                if kv_hit && cb_t > 0 {
                    cb_t
                } else if bi_ttft > 0 {
                    bi_ttft
                } else if cb_t > 0 {
                    cb_t
                } else {
                    elapsed_ms
                }
            };

            unsafe {
                if want_reuse {
                    if stream_ok {
                        st.cached_turn_count += 1;
                        let mut live_toks: usize = 0;
                        if (api.conversation_get_token_count)(conv, &mut live_toks) == STATUS_OK
                            && live_toks > 0
                        {
                            st.cached_tokens_used = live_toks;
                        } else {
                            st.cached_tokens_used += pre_toks + dec_toks;
                        }
                    } else {
                        clear_cached_conv_locked(&api, &mut st);
                    }
                } else {
                    (api.conversation_delete)(conv);
                }
            }

            if stream_ok {
                record_run_metric(
                    ttft_ms,
                    elapsed_ms,
                    pre_toks,
                    pre_tps,
                    dec_toks,
                    dec_tps,
                    kv_hit,
                );
                let done_chunk = json!({
                    "id": completion_id,
                    "object": "chat.completion.chunk",
                    "created": created,
                    "model": model_name,
                    "choices": [{
                        "index": 0,
                        "delta": {},
                        "finish_reason": "stop"
                    }],
                    "usage": {
                        "prompt_tokens": pre_toks,
                        "completion_tokens": dec_toks,
                        "total_tokens": pre_toks + dec_toks
                    }
                });
                let _ = tx.send(done_chunk.to_string());
            }
            let _ = tx.send("[DONE]".to_string());
        })
        .map_err(|e| format!("Failed to spawn LiteRT-FFI stream thread: {}", e))?;

    Ok(rx)
}

// ── Health & Live NPU Telemetry Snapshot ─────────────────────────────────

pub fn health_json() -> Value {
    let available = is_available();
    let models: Vec<String> = discover_models()
        .into_iter()
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(|s| s.to_string()))
        .collect();

    let (loaded, busy, model_name, backend, max_tokens, vision, audio, cached_turns, cached_tokens, last_err) =
        match engine_mutex().try_lock() {
            Ok(st) => (
                !st.engine.is_null(),
                false,
                st.model_name.clone().unwrap_or_default(),
                st.backend_name.clone(),
                st.max_tokens,
                st.vision_enabled,
                st.audio_enabled,
                st.cached_turn_count,
                st.cached_tokens_used,
                st.last_init_error.clone().unwrap_or_default(),
            ),
            Err(_) => (
                false,
                true,
                String::new(),
                "npu".to_string(),
                0,
                false,
                false,
                0,
                0,
                String::new(),
            ),
        };

    let tel = telemetry();
    let runs: Vec<RunMetric> = tel
        .recent_runs
        .lock()
        .map(|q| q.iter().cloned().collect())
        .unwrap_or_default();
    let valid_pre: Vec<f64> = runs.iter().map(|r| r.prefill_tps).filter(|&x| x > 0.0).collect();
    let valid_dec: Vec<f64> = runs.iter().map(|r| r.decode_tps).filter(|&x| x > 0.0).collect();
    let avg_pre = if valid_pre.is_empty() {
        0.0
    } else {
        valid_pre.iter().sum::<f64>() / valid_pre.len() as f64
    };
    let avg_dec = if valid_dec.is_empty() {
        0.0
    } else {
        valid_dec.iter().sum::<f64>() / valid_dec.len() as f64
    };
    let last_run = runs.last();
    let runs_json: Vec<Value> = runs
        .iter()
        .rev()
        .map(|r| {
            json!({
                "ts": r.ts_ms,
                "ts_ms": r.ts_ms,
                "prefill_tokens": r.prefill_tokens,
                "prefill_tps": (r.prefill_tps * 100.0).round() / 100.0,
                "decode_tokens": r.decode_tokens,
                "decode_tps": (r.decode_tps * 100.0).round() / 100.0,
                "ttft_ms": r.ttft_ms,
                "elapsed_ms": r.elapsed_ms,
                "kv_hit": r.kv_hit,
            })
        })
        .collect();

    json!({
        "ok": available,
        "ffi_mode": "rust_c_api",
        "api_version": "v2.17.3-rust-ffi",
        "engine_loaded": loaded,
        "engine_busy": busy,
        "loaded_model": model_name,
        "backend": backend,
        "max_context_tokens": max_tokens,
        "vision_enabled": vision,
        "audio_enabled": audio,
        "available_models": models,
        "cached_turns": cached_turns,
        "cached_tokens_used": cached_tokens,
        "kv_cache_hits": tel.kv_hits.load(Ordering::Relaxed),
        "kv_cache_misses": tel.kv_misses.load(Ordering::Relaxed),
        "total_chat_requests": tel.total_requests.load(Ordering::Relaxed),
        "last_ttft_ms": tel.last_ttft_ms.load(Ordering::Relaxed),
        "last_elapsed_ms": tel.last_elapsed_ms.load(Ordering::Relaxed),
        "last_prefill_tokens": last_run.map(|r| r.prefill_tokens).unwrap_or(0),
        "last_decode_tokens": last_run.map(|r| r.decode_tokens).unwrap_or(0),
        "last_prefill_tps": last_run.map(|r| r.prefill_tps).unwrap_or(0.0),
        "last_decode_tps": last_run.map(|r| r.decode_tps).unwrap_or(0.0),
        "avg_prefill_tps": avg_pre,
        "avg_decode_tps": avg_dec,
        "recent_runs": runs_json,
        "last_init_error": last_err,
    })
}
