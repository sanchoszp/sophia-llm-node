use serde::Deserialize;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tracing::{info, warn};

const ORT_API_VERSION: u32 = 20;
const ORT_LOGGING_LEVEL_WARNING: c_int = 2;
const ORT_ENABLE_ALL: c_int = 99;
const ORT_ARENA_ALLOCATOR: c_int = 1;
const ORT_MEM_TYPE_DEFAULT: c_int = 0;
const ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT: c_int = 1;
const ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64: c_int = 7;

// Exact verified OrtApi function pointer slots (from onnxruntime_c_api.h v1.20.x)
const SLOT_GET_ERROR_MESSAGE: usize = 2;
const SLOT_CREATE_ENV: usize = 3;
const SLOT_CREATE_SESSION: usize = 7;
const SLOT_RUN: usize = 9;
const SLOT_CREATE_SESSION_OPTIONS: usize = 10;
const SLOT_SET_GRAPH_OPT_LEVEL: usize = 23;
const SLOT_SET_INTRA_OP_THREADS: usize = 24;
const SLOT_SET_INTER_OP_THREADS: usize = 25;
const SLOT_CREATE_TENSOR_WITH_DATA: usize = 49;
const SLOT_GET_TENSOR_MUTABLE_DATA: usize = 51;
const SLOT_GET_DIMENSIONS_COUNT: usize = 61;
const SLOT_GET_DIMENSIONS: usize = 62;
const SLOT_GET_TENSOR_TYPE_AND_SHAPE: usize = 65;
const SLOT_CREATE_CPU_MEMORY_INFO: usize = 69;
const SLOT_RELEASE_ENV: usize = 92;
const SLOT_RELEASE_STATUS: usize = 93;
const SLOT_RELEASE_MEMORY_INFO: usize = 94;
const SLOT_RELEASE_SESSION: usize = 95;
const SLOT_RELEASE_VALUE: usize = 96;
const SLOT_RELEASE_TENSOR_TYPE_AND_SHAPE_INFO: usize = 99;
const SLOT_RELEASE_SESSION_OPTIONS: usize = 100;

#[repr(C)]
struct OrtApiBase {
    get_api: unsafe extern "system" fn(version: u32) -> *const *const c_void,
    get_version_string: unsafe extern "system" fn() -> *const c_char,
}

type OrtGetApiBaseFn = unsafe extern "system" fn() -> *const OrtApiBase;

#[cfg(windows)]
type OrtChar = u16;
#[cfg(not(windows))]
type OrtChar = c_char;

#[derive(Debug, Clone, Deserialize)]
struct TtsAeConfig {
    #[serde(default = "default_sample_rate")]
    sample_rate: usize,
    #[serde(default = "default_base_chunk_size")]
    base_chunk_size: usize,
}

#[derive(Debug, Clone, Deserialize)]
struct TtsTtlConfig {
    #[serde(default = "default_chunk_compress_factor")]
    chunk_compress_factor: usize,
    #[serde(default = "default_latent_dim")]
    latent_dim: usize,
}

#[derive(Debug, Clone, Deserialize)]
struct TtsConfig {
    ae: TtsAeConfig,
    ttl: TtsTtlConfig,
}

fn default_sample_rate() -> usize { 44100 }
fn default_base_chunk_size() -> usize { 512 }
fn default_chunk_compress_factor() -> usize { 6 }
fn default_latent_dim() -> usize { 24 }

#[derive(Debug, Clone)]
struct VoiceStyle {
    name: String,
    ttl_dims: Vec<i64>,
    ttl_data: Vec<f32>,
    dp_dims: Vec<i64>,
    dp_data: Vec<f32>,
}

enum TensorArg<'a> {
    Int64 {
        name: &'static [u8], // null-terminated
        data: &'a [i64],
        shape: &'a [i64],
    },
    Float {
        name: &'static [u8], // null-terminated
        data: &'a [f32],
        shape: &'a [i64],
    },
}

struct SupertonicOrt {
    _lib: libloading::Library,
    api: *const *const c_void,
    env: *mut c_void,
    mem_info: *mut c_void,
    dp_sess: *mut c_void,
    text_enc_sess: *mut c_void,
    vec_est_sess: *mut c_void,
    vocoder_sess: *mut c_void,
    dll_path: String,
    ort_version: String,
}

unsafe impl Send for SupertonicOrt {}

impl SupertonicOrt {
    unsafe fn slot<T: Copy>(&self, idx: usize) -> T {
        let ptr = *self.api.add(idx);
        std::mem::transmute_copy(&ptr)
    }

    unsafe fn check_status(&self, status: *mut c_void, ctx: &str) -> Result<(), String> {
        if status.is_null() {
            return Ok(());
        }
        let get_msg: unsafe extern "system" fn(*const c_void) -> *const c_char =
            self.slot(SLOT_GET_ERROR_MESSAGE);
        let rel_status: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_STATUS);
        let msg_ptr = get_msg(status);
        let msg = if msg_ptr.is_null() {
            "unknown ORT error".to_string()
        } else {
            CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
        };
        rel_status(status);
        Err(format!("{}: {}", ctx, msg))
    }

    unsafe fn create_session(&self, opts: *const c_void, path: &Path, label: &str) -> Result<*mut c_void, String> {
        let create_sess: unsafe extern "system" fn(
            *const c_void,
            *const OrtChar,
            *const c_void,
            *mut *mut c_void,
        ) -> *mut c_void = self.slot(SLOT_CREATE_SESSION);
        let mut sess: *mut c_void = std::ptr::null_mut();

        #[cfg(windows)]
        let st = {
            use std::os::windows::ffi::OsStrExt;
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            create_sess(self.env, wide.as_ptr(), opts, &mut sess)
        };
        #[cfg(not(windows))]
        let st = {
            let cpath = CString::new(path.to_string_lossy().as_bytes())
                .map_err(|_| format!("Invalid path for {}", label))?;
            create_sess(self.env, cpath.as_ptr(), opts, &mut sess)
        };

        self.check_status(st, &format!("CreateSession({})", label))?;
        Ok(sess)
    }

    fn load(dll_path: &Path, onnx_dir: &Path) -> Result<Self, String> {
        unsafe {
            let lib = libloading::Library::new(dll_path)
                .map_err(|e| format!("Failed to load {}: {}", dll_path.display(), e))?;
            let get_base: libloading::Symbol<OrtGetApiBaseFn> = lib
                .get(b"OrtGetApiBase\0")
                .map_err(|e| format!("OrtGetApiBase missing: {}", e))?;
            let base = get_base();
            if base.is_null() {
                return Err("OrtGetApiBase returned null".to_string());
            }
            let ver_ptr = ((*base).get_version_string)();
            let ort_version = if ver_ptr.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(ver_ptr).to_string_lossy().into_owned()
            };
            let mut api = ((*base).get_api)(ORT_API_VERSION);
            if api.is_null() {
                for v in (14..ORT_API_VERSION).rev() {
                    api = ((*base).get_api)(v);
                    if !api.is_null() {
                        break;
                    }
                }
            }
            if api.is_null() {
                return Err(format!("OrtApi unavailable for ORT version {}", ort_version));
            }

            let mut raw = Self {
                _lib: lib,
                api,
                env: std::ptr::null_mut(),
                mem_info: std::ptr::null_mut(),
                dp_sess: std::ptr::null_mut(),
                text_enc_sess: std::ptr::null_mut(),
                vec_est_sess: std::ptr::null_mut(),
                vocoder_sess: std::ptr::null_mut(),
                dll_path: dll_path.to_string_lossy().into_owned(),
                ort_version,
            };

            let create_env: unsafe extern "system" fn(
                c_int,
                *const c_char,
                *mut *mut c_void,
            ) -> *mut c_void = raw.slot(SLOT_CREATE_ENV);
            let log_id = CString::new("supertonic3").unwrap();
            let st = create_env(ORT_LOGGING_LEVEL_WARNING, log_id.as_ptr(), &mut raw.env);
            raw.check_status(st, "CreateEnv")?;

            let create_opts: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void =
                raw.slot(SLOT_CREATE_SESSION_OPTIONS);
            let mut opts: *mut c_void = std::ptr::null_mut();
            let st = create_opts(&mut opts);
            raw.check_status(st, "CreateSessionOptions")?;

            let set_opt: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void =
                raw.slot(SLOT_SET_GRAPH_OPT_LEVEL);
            let _ = raw.check_status(set_opt(opts, ORT_ENABLE_ALL), "SetGraphOpt");

            let set_intra: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void =
                raw.slot(SLOT_SET_INTRA_OP_THREADS);
            let _ = raw.check_status(set_intra(opts, 4), "SetIntraOpNumThreads");

            let set_inter: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void =
                raw.slot(SLOT_SET_INTER_OP_THREADS);
            let _ = raw.check_status(set_inter(opts, 1), "SetInterOpNumThreads");

            let rel_opts: unsafe extern "system" fn(*mut c_void) =
                raw.slot(SLOT_RELEASE_SESSION_OPTIONS);

            let dp_res = raw.create_session(opts, &onnx_dir.join("duration_predictor.onnx"), "duration_predictor");
            if let Err(e) = dp_res {
                rel_opts(opts);
                return Err(e);
            }
            raw.dp_sess = dp_res.unwrap();

            let te_res = raw.create_session(opts, &onnx_dir.join("text_encoder.onnx"), "text_encoder");
            if let Err(e) = te_res {
                rel_opts(opts);
                return Err(e);
            }
            raw.text_enc_sess = te_res.unwrap();

            let ve_res = raw.create_session(opts, &onnx_dir.join("vector_estimator.onnx"), "vector_estimator");
            if let Err(e) = ve_res {
                rel_opts(opts);
                return Err(e);
            }
            raw.vec_est_sess = ve_res.unwrap();

            let voc_res = raw.create_session(opts, &onnx_dir.join("vocoder.onnx"), "vocoder");
            rel_opts(opts);
            raw.vocoder_sess = voc_res?;

            let create_mem: unsafe extern "system" fn(
                c_int,
                c_int,
                *mut *mut c_void,
            ) -> *mut c_void = raw.slot(SLOT_CREATE_CPU_MEMORY_INFO);
            let st = create_mem(ORT_ARENA_ALLOCATOR, ORT_MEM_TYPE_DEFAULT, &mut raw.mem_info);
            raw.check_status(st, "CreateCpuMemoryInfo")?;

            Ok(raw)
        }
    }

    fn run_f32_output(
        &self,
        session: *mut c_void,
        inputs: &[TensorArg<'_>],
        output_name: &[u8], // null-terminated
    ) -> Result<(Vec<f32>, Vec<i64>), String> {
        unsafe {
            let create_tensor: unsafe extern "system" fn(
                *const c_void,
                *mut c_void,
                usize,
                *const i64,
                usize,
                c_int,
                *mut *mut c_void,
            ) -> *mut c_void = self.slot(SLOT_CREATE_TENSOR_WITH_DATA);
            let rel_val: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_VALUE);

            let mut in_names: Vec<*const c_char> = Vec::with_capacity(inputs.len());
            let mut in_vals: Vec<*mut c_void> = Vec::with_capacity(inputs.len());

            for arg in inputs {
                let mut val: *mut c_void = std::ptr::null_mut();
                let (name_ptr, st) = match arg {
                    TensorArg::Int64 { name, data, shape } => {
                        let st = create_tensor(
                            self.mem_info,
                            data.as_ptr() as *mut c_void,
                            std::mem::size_of_val(*data),
                            shape.as_ptr(),
                            shape.len(),
                            ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                            &mut val,
                        );
                        (name.as_ptr() as *const c_char, st)
                    }
                    TensorArg::Float { name, data, shape } => {
                        let st = create_tensor(
                            self.mem_info,
                            data.as_ptr() as *mut c_void,
                            std::mem::size_of_val(*data),
                            shape.as_ptr(),
                            shape.len(),
                            ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                            &mut val,
                        );
                        (name.as_ptr() as *const c_char, st)
                    }
                };
                if let Err(e) = self.check_status(st, "CreateTensor") {
                    for v in in_vals {
                        rel_val(v);
                    }
                    return Err(e);
                }
                in_names.push(name_ptr);
                in_vals.push(val);
            }

            let in_vals_const: Vec<*const c_void> = in_vals.iter().map(|&p| p as *const c_void).collect();
            let out_names = [output_name.as_ptr() as *const c_char];
            let mut out_vals: [*mut c_void; 1] = [std::ptr::null_mut()];

            let run_fn: unsafe extern "system" fn(
                *mut c_void,
                *const c_void,
                *const *const c_char,
                *const *const c_void,
                usize,
                *const *const c_char,
                usize,
                *mut *mut c_void,
            ) -> *mut c_void = self.slot(SLOT_RUN);

            let st = run_fn(
                session,
                std::ptr::null(),
                in_names.as_ptr(),
                in_vals_const.as_ptr(),
                in_vals_const.len(),
                out_names.as_ptr(),
                out_names.len(),
                out_vals.as_mut_ptr(),
            );
            for v in in_vals {
                rel_val(v);
            }
            self.check_status(st, "OrtRun")?;

            let out_val = out_vals[0];
            let get_shape: unsafe extern "system" fn(
                *const c_void,
                *mut *mut c_void,
            ) -> *mut c_void = self.slot(SLOT_GET_TENSOR_TYPE_AND_SHAPE);
            let get_ndims: unsafe extern "system" fn(
                *const c_void,
                *mut usize,
            ) -> *mut c_void = self.slot(SLOT_GET_DIMENSIONS_COUNT);
            let get_dims: unsafe extern "system" fn(
                *const c_void,
                *mut i64,
                usize,
            ) -> *mut c_void = self.slot(SLOT_GET_DIMENSIONS);
            let rel_info: unsafe extern "system" fn(*mut c_void) =
                self.slot(SLOT_RELEASE_TENSOR_TYPE_AND_SHAPE_INFO);
            let get_data: unsafe extern "system" fn(
                *mut c_void,
                *mut *mut c_void,
            ) -> *mut c_void = self.slot(SLOT_GET_TENSOR_MUTABLE_DATA);

            let mut info: *mut c_void = std::ptr::null_mut();
            let st = get_shape(out_val, &mut info);
            if let Err(e) = self.check_status(st, "GetTensorTypeAndShape") {
                rel_val(out_val);
                return Err(e);
            }
            let mut ndims: usize = 0;
            let _ = self.check_status(get_ndims(info, &mut ndims), "GetDimensionsCount");
            let mut dims = vec![0i64; ndims];
            let _ = self.check_status(get_dims(info, dims.as_mut_ptr(), ndims), "GetDimensions");
            rel_info(info);

            let total_elems: usize = dims
                .iter()
                .try_fold(1usize, |acc, &d| {
                    if d < 0 {
                        None
                    } else {
                        acc.checked_mul(d as usize)
                    }
                })
                .ok_or_else(|| format!("Invalid output dims: {:?}", dims))?;

            let mut data_ptr: *mut c_void = std::ptr::null_mut();
            let st = get_data(out_val, &mut data_ptr);
            if let Err(e) = self.check_status(st, "GetTensorMutableData") {
                rel_val(out_val);
                return Err(e);
            }
            let slice = if total_elems == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(data_ptr as *const f32, total_elems)
            };
            let out_vec = slice.to_vec();
            rel_val(out_val);
            Ok((out_vec, dims))
        }
    }
}

impl Drop for SupertonicOrt {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_info.is_null() {
                let rel: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_MEMORY_INFO);
                rel(self.mem_info);
            }
            let rel_sess: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_SESSION);
            for sess in [self.vocoder_sess, self.vec_est_sess, self.text_enc_sess, self.dp_sess] {
                if !sess.is_null() {
                    rel_sess(sess);
                }
            }
            if !self.env.is_null() {
                let rel: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_ENV);
                rel(self.env);
            }
        }
    }
}

struct SupertonicEngine {
    ort: Mutex<SupertonicOrt>,
    cfg: TtsConfig,
    chunk_size: usize,
    latent_dim_total: usize,
    unicode_indexer: Vec<i64>,
    model_dir: PathBuf,
    voice_cache: Mutex<HashMap<String, VoiceStyle>>,
    dll_path: String,
    ort_version: String,
}

static ENGINE: OnceLock<Result<SupertonicEngine, String>> = OnceLock::new();

#[derive(Debug, Clone)]
struct RuntimeDefaults {
    voice: String,
    steps: u32,
    speed: f32,
}

static RUNTIME_DEFAULTS: OnceLock<Mutex<RuntimeDefaults>> = OnceLock::new();

fn runtime_defaults() -> &'static Mutex<RuntimeDefaults> {
    RUNTIME_DEFAULTS.get_or_init(|| {
        Mutex::new(RuntimeDefaults {
            voice: "F1".to_string(),
            steps: 10,
            speed: 1.0,
        })
    })
}

pub fn set_runtime_defaults(voice: &str, steps: u32, speed: f32) {
    if let Ok(mut g) = runtime_defaults().lock() {
        let v = voice.trim();
        g.voice = if v.is_empty() { "F1".to_string() } else { v.to_string() };
        g.steps = steps.clamp(2, 16);
        g.speed = speed.clamp(0.5, 2.0);
    }
}

fn current_defaults() -> RuntimeDefaults {
    runtime_defaults()
        .lock()
        .map(|g| g.clone())
        .unwrap_or(RuntimeDefaults {
            voice: "F1".to_string(),
            steps: 10,
            speed: 1.0,
        })
}

fn candidate_model_dirs() -> Vec<PathBuf> {
    let data = crate::config::data_dir();
    let mut dirs = vec![
        data.join("models").join("supertonic3"),
        data.join("supertonic3"),
        data.join("models").join("supertonic-3"),
    ];
    #[cfg(target_os = "android")]
    {
        dirs.push(PathBuf::from("/sdcard/SophiaHub/models/supertonic3"));
        dirs.push(PathBuf::from("/sdcard/SophiaHub/supertonic3"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.join("models").join("supertonic3"));
            dirs.push(p.join("supertonic3"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("models").join("supertonic3"));
        dirs.push(cwd.join("supertonic3"));
    }
    dirs
}

fn resolve_onnx_subdir(root: &Path) -> Option<PathBuf> {
    let sub = root.join("onnx");
    let check_dir = if sub.is_dir() { sub } else { root.to_path_buf() };
    let required = [
        "duration_predictor.onnx",
        "text_encoder.onnx",
        "vector_estimator.onnx",
        "vocoder.onnx",
        "tts.json",
        "unicode_indexer.json",
    ];
    if required.iter().all(|f| check_dir.join(f).is_file()) {
        Some(check_dir)
    } else {
        None
    }
}

fn find_model_dir() -> Option<(PathBuf, PathBuf)> {
    for root in candidate_model_dirs() {
        if let Some(onnx_dir) = resolve_onnx_subdir(&root) {
            return Some((root, onnx_dir));
        }
    }
    None
}

fn find_ort_library() -> Option<PathBuf> {
    #[cfg(windows)]
    let names = ["onnxruntime.dll"];
    #[cfg(not(windows))]
    let names = ["libonnxruntime.so", "libonnxruntime.so.1"];

    let data = crate::config::data_dir();
    let mut dirs = vec![data.clone(), data.join("models"), data.join("silero")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.to_path_buf());
            dirs.push(p.join("models"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.clone());
        dirs.push(cwd.join("models"));
    }
    for d in dirs {
        for name in names {
            let cand = d.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// Returns true when the caller passed an empty string or a legacy Silero speaker name
/// (e.g. "xenia" from alerts/local_voice/telegram), so Supertonic uses the configured `supertonic_voice`.
fn is_legacy_silero_speaker(voice: &str) -> bool {
    matches!(
        voice.trim().to_lowercase().as_str(),
        "" | "xenia" | "baya" | "kseniya" | "aidar" | "eugene" | "default" | "auto"
    )
}

/// Maps friendly names (Sarah, Lily, etc.) or legacy Silero speaker names to Supertonic 3 style IDs.
pub fn normalize_voice_id(voice: &str) -> String {
    let trimmed = voice.trim();
    if trimmed.is_empty() {
        return "F1".to_string();
    }
    let clean = trimmed.trim_end_matches(".json");
    match clean.to_lowercase().as_str() {
        // Sarah is F1 — Sophia's default voice; legacy Silero female names map to Sarah too
        "sarah" | "f1" | "xenia" | "baya" | "kseniya" | "default" | "auto" => "F1".to_string(),
        "lily" | "f2" => "F2".to_string(),
        "jessica" | "f3" => "F3".to_string(),
        "olivia" | "f4" => "F4".to_string(),
        "emily" | "f5" => "F5".to_string(),
        "alex" | "m1" | "aidar" => "M1".to_string(),
        "james" | "m2" | "eugene" => "M2".to_string(),
        "robert" | "m3" => "M3".to_string(),
        "sam" | "m4" => "M4".to_string(),
        "daniel" | "m5" => "M5".to_string(),
        _ => clean.to_string(),
    }
}

pub fn voice_friendly_label(voice_id: &str) -> &'static str {
    match voice_id {
        "sophia" => "sophia (Sophia Custom)",
        "F1" => "F1 (Sarah)",
        "F2" => "F2 (Lily)",
        "F3" => "F3 (Jessica)",
        "F4" => "F4 (Olivia)",
        "F5" => "F5 (Emily)",
        "M1" => "M1 (Alex)",
        "M2" => "M2 (James)",
        "M3" => "M3 (Robert)",
        "M4" => "M4 (Sam)",
        "M5" => "M5 (Daniel)",
        _ => "custom",
    }
}

fn flatten_f32(val: &serde_json::Value, out: &mut Vec<f32>) -> Result<(), String> {
    match val {
        serde_json::Value::Array(arr) => {
            for item in arr {
                flatten_f32(item, out)?;
            }
            Ok(())
        }
        serde_json::Value::Number(n) => {
            let f = n.as_f64().ok_or_else(|| "Invalid float in voice style JSON".to_string())?;
            out.push(f as f32);
            Ok(())
        }
        _ => Err("Unexpected token in voice style data array".to_string()),
    }
}

fn parse_style_tensor(obj: &serde_json::Value, key: &str) -> Result<(Vec<i64>, Vec<f32>), String> {
    let section = obj
        .get(key)
        .ok_or_else(|| format!("Missing '{}' in voice style JSON", key))?;
    let dims_arr = section
        .get("dims")
        .and_then(|v| v.as_array())
        .ok_or_else(|| format!("Missing '{}.dims' in voice style JSON", key))?;
    let mut dims = Vec::with_capacity(dims_arr.len());
    for d in dims_arr {
        dims.push(
            d.as_i64()
                .ok_or_else(|| format!("Non-integer dim in '{}.dims'", key))?,
        );
    }
    let data_val = section
        .get("data")
        .ok_or_else(|| format!("Missing '{}.data' in voice style JSON", key))?;
    let expected: usize = dims.iter().map(|&d| d.max(0) as usize).product();
    let mut data = Vec::with_capacity(expected);
    flatten_f32(data_val, &mut data)?;
    if data.len() != expected {
        return Err(format!(
            "Voice style '{}' data length {} != dims product {} ({:?})",
            key,
            data.len(),
            expected,
            dims
        ));
    }
    Ok((dims, data))
}

fn load_voice_style_file(model_dir: &Path, voice_id: &str) -> Result<VoiceStyle, String> {
    let file_name = format!("{}.json", voice_id);
    let candidates = [
        model_dir.join("voice_styles").join(&file_name),
        model_dir.join(&file_name),
        model_dir.join("voice_styles").join("sophia.json"),
        model_dir.join("sophia.json"),
        model_dir.join("voice_styles").join("F1.json"),
        model_dir.join("F1.json"),
    ];
    let path = candidates
        .iter()
        .find(|p| p.is_file())
        .ok_or_else(|| {
            format!(
                "Voice style '{}' (и F1.json) не найден в {}/voice_styles/",
                file_name,
                model_dir.display()
            )
        })?;
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
    let json: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid JSON in {}: {}", path.display(), e))?;
    let (ttl_dims, ttl_data) = parse_style_tensor(&json, "style_ttl")?;
    let (dp_dims, dp_data) = parse_style_tensor(&json, "style_dp")?;
    let actual_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(voice_id)
        .to_string();
    Ok(VoiceStyle {
        name: actual_name,
        ttl_dims,
        ttl_data,
        dp_dims,
        dp_data,
    })
}

fn init_engine() -> Result<SupertonicEngine, String> {
    let (model_dir, onnx_dir) = find_model_dir().ok_or_else(|| {
        "Модель Supertonic 3 не найдена в models/supertonic3/ (нужны onnx/*.onnx, tts.json, unicode_indexer.json и voice_styles/F1.json)".to_string()
    })?;
    let dll_path = find_ort_library().ok_or_else(|| {
        "Библиотека libonnxruntime.so / onnxruntime.dll не найдена".to_string()
    })?;

    let cfg_raw = std::fs::read_to_string(onnx_dir.join("tts.json"))
        .map_err(|e| format!("Failed to read tts.json: {}", e))?;
    let cfg: TtsConfig =
        serde_json::from_str(&cfg_raw).map_err(|e| format!("Invalid tts.json: {}", e))?;
    let chunk_size = cfg.ae.base_chunk_size * cfg.ttl.chunk_compress_factor;
    let latent_dim_total = cfg.ttl.latent_dim * cfg.ttl.chunk_compress_factor;

    let idx_raw = std::fs::read_to_string(onnx_dir.join("unicode_indexer.json"))
        .map_err(|e| format!("Failed to read unicode_indexer.json: {}", e))?;
    let idx_opt: Vec<Option<i64>> = serde_json::from_str(&idx_raw)
        .map_err(|e| format!("Invalid unicode_indexer.json: {}", e))?;
    let unicode_indexer: Vec<i64> = idx_opt.into_iter().map(|v| v.unwrap_or(-1)).collect();

    let ort = SupertonicOrt::load(&dll_path, &onnx_dir)?;
    let dll_path_str = ort.dll_path.clone();
    let ort_version = ort.ort_version.clone();

    let mut voice_cache = HashMap::new();
    let default_voice = normalize_voice_id(&current_defaults().voice);
    let initial_style = load_voice_style_file(&model_dir, &default_voice)?;
    info!(
        "[Supertonic 3 ONNX] READY: {} (voice={}, ORT {}, sr={} Hz, chunk={}, latent={})",
        model_dir.display(),
        voice_friendly_label(&initial_style.name),
        ort_version,
        cfg.ae.sample_rate,
        chunk_size,
        latent_dim_total
    );
    voice_cache.insert(initial_style.name.clone(), initial_style);

    Ok(SupertonicEngine {
        ort: Mutex::new(ort),
        cfg,
        chunk_size,
        latent_dim_total,
        unicode_indexer,
        model_dir,
        voice_cache: Mutex::new(voice_cache),
        dll_path: dll_path_str,
        ort_version,
    })
}

fn get_engine() -> Result<&'static SupertonicEngine, String> {
    match ENGINE.get_or_init(init_engine) {
        Ok(e) => Ok(e),
        Err(e) => Err(e.clone()),
    }
}

pub fn is_available() -> bool {
    if find_ort_library().is_none() {
        return false;
    }
    let Some((root, _onnx_dir)) = find_model_dir() else {
        return false;
    };
    // Require at least one voice style JSON (F1.json or any *.json in voice_styles)
    if root.join("voice_styles").join("F1.json").is_file() || root.join("F1.json").is_file() {
        return true;
    }
    if let Ok(rd) = std::fs::read_dir(root.join("voice_styles")) {
        for entry in rd.flatten() {
            if entry.path().extension().and_then(|s| s.to_str()) == Some("json") {
                return true;
            }
        }
    }
    false
}

pub fn list_installed_voices(model_dir: &Path) -> Vec<String> {
    let mut voices = Vec::new();
    for dir in [model_dir.join("voice_styles"), model_dir.to_path_buf()] {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().and_then(|s| s.to_str()) == Some("json") {
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        if stem != "tts" && stem != "unicode_indexer" && !voices.iter().any(|v| v == stem) {
                            voices.push(stem.to_string());
                        }
                    }
                }
            }
        }
    }
    voices.sort();
    voices
}

pub fn health_json() -> serde_json::Value {
    let defs = current_defaults();
    let voice_id = normalize_voice_id(&defs.voice);
    match get_engine() {
        Ok(eng) => serde_json::json!({
            "ok": true,
            "engine": "supertonic-3",
            "mode": "native-onnx-cpu",
            "model_dir": eng.model_dir.to_string_lossy(),
            "dll": eng.dll_path,
            "ort_version": eng.ort_version,
            "sample_rate": eng.cfg.ae.sample_rate,
            "voice": voice_id,
            "voice_label": voice_friendly_label(&voice_id),
            "steps": defs.steps,
            "speed": defs.speed,
            "installed_voices": list_installed_voices(&eng.model_dir),
            "languages": ["ru", "uk", "en"],
        }),
        Err(e) => serde_json::json!({
            "ok": false,
            "engine": "supertonic-3",
            "mode": "native-onnx-cpu",
            "expected_dir": crate::config::data_dir().join("models").join("supertonic3").to_string_lossy(),
            "error": e
        }),
    }
}

/// Auto-detects `<uk>`, `<ru>`, or `<en>` for Supertonic 3 language tag wrapping.
pub fn detect_language(text: &str) -> &'static str {
    let mut has_cyrillic = false;
    for ch in text.chars() {
        if matches!(ch, 'і' | 'ї' | 'є' | 'ґ' | 'І' | 'Ї' | 'Є' | 'Ґ') {
            return "uk";
        }
        if ('\u{0400}'..='\u{04FF}').contains(&ch) {
            has_cyrillic = true;
        }
    }
    if has_cyrillic {
        "ru"
    } else {
        "en"
    }
}

/// Clean markdown, emojis, and normalize typography while preserving Supertonic 3 expression tags
/// like `<laugh>`, `<breath>`, `<sigh>`, `<chuckle>`, `<gasp>`.
fn num_to_ru_words(n: u64) -> String {
    const ONES: [&str; 20] = [
        "ноль", "один", "два", "три", "четыре", "пять", "шесть", "семь", "восемь", "девять",
        "десять", "одиннадцать", "двенадцать", "тринадцать", "четырнадцать", "пятнадцать",
        "шестнадцать", "семнадцать", "восемнадцать", "девятнадцать",
    ];
    const TENS: [&str; 10] = [
        "", "", "двадцать", "тридцать", "сорок", "пятьдесят", "шестьдесят", "семьдесят",
        "восемьдесят", "девяносто",
    ];
    const HUNDREDS: [&str; 10] = [
        "", "сто", "двести", "триста", "четыреста", "пятьсот", "шестьсот", "семьсот",
        "восемьсот", "девятьсот",
    ];
    if n < 20 {
        return ONES[n as usize].to_string();
    }
    if n < 100 {
        let t = (n / 10) as usize;
        let o = (n % 10) as usize;
        return if o == 0 {
            TENS[t].to_string()
        } else {
            format!("{} {}", TENS[t], ONES[o])
        };
    }
    if n < 1000 {
        let h = (n / 100) as usize;
        let r = n % 100;
        return if r == 0 {
            HUNDREDS[h].to_string()
        } else {
            format!("{} {}", HUNDREDS[h], num_to_ru_words(r))
        };
    }
    if n < 10000 {
        let th = n / 1000;
        let r = n % 1000;
        let th_word = match th {
            1 => "одна тысяча".to_string(),
            2 => "две тысячи".to_string(),
            3 => "три тысячи".to_string(),
            4 => "четыре тысячи".to_string(),
            _ => format!("{} тысяч", ONES[th as usize]),
        };
        return if r == 0 {
            th_word
        } else {
            format!("{} {}", th_word, num_to_ru_words(r))
        };
    }
    n.to_string()
}

/// Expand standalone digit runs into Russian words so Supertonic 3 never stutters on numbers
/// (e.g. "25" -> "двадцать пять"), while preserving `<tag>` expression markers.
/// Transliterate common tech terms & alphanumeric combos (3D, Wi-Fi, Fastboot, CPU, etc.)
/// into natural Russian pronunciation BEFORE number expansion, while preserving `<tags>`.
/// Phonetic fallback transliterator so ZERO raw Latin/English letters ever reach
/// Supertonic 3 Russian TTS (handles both short uppercase acronyms and normal English words).
fn transliterate_latin_to_ru(word: &str) -> String {
    let letters: Vec<char> = word.chars().collect();
    let ascii_letters: Vec<char> = letters.iter().copied().filter(|c| c.is_ascii_alphabetic()).collect();
    // Short 2-4 letter ALL-CAPS acronym without vowels (e.g. "MLRS", "SDR", "PCB") -> spell letters
    let is_acronym = ascii_letters.len() >= 2
        && ascii_letters.len() <= 4
        && !ascii_letters.iter().any(|c| matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u' | 'y'));
    if is_acronym {
        let mut parts: Vec<&str> = Vec::with_capacity(letters.len());
        for ch in &letters {
            let s = match ch.to_ascii_lowercase() {
                'b' => "би",
                'c' => "си",
                'd' => "ди",
                'f' => "эф",
                'g' => "джи",
                'h' => "эйч",
                'j' => "джей",
                'k' => "кей",
                'l' => "эл",
                'm' => "эм",
                'n' => "эн",
                'p' => "пи",
                'q' => "кью",
                'r' => "эр",
                's' => "эс",
                't' => "ти",
                'v' => "ви",
                'w' => "дабл ю",
                'x' => "икс",
                'y' => "вай",
                'z' => "зет",
                _ => continue,
            };
            parts.push(s);
        }
        if !parts.is_empty() {
            return parts.join(" ");
        }
    }

    let low: Vec<char> = word.to_lowercase().chars().collect();
    let mut out = String::with_capacity(word.len() * 2);
    let mut i = 0;
    while i < low.len() {
        let c = low[i];
        let next = low.get(i + 1).copied();
        match (c, next) {
            ('s', Some('h')) => { out.push_str("ш"); i += 2; }
            ('c', Some('h')) => { out.push_str("ч"); i += 2; }
            ('z', Some('h')) => { out.push_str("ж"); i += 2; }
            ('t', Some('h')) => { out.push_str("з"); i += 2; }
            ('p', Some('h')) => { out.push_str("ф"); i += 2; }
            ('c', Some('k')) => { out.push_str("к"); i += 2; }
            ('q', Some('u')) => { out.push_str("кв"); i += 2; }
            ('e', Some('e')) | ('e', Some('a')) => { out.push_str("и"); i += 2; }
            ('o', Some('o')) => { out.push_str("у"); i += 2; }
            ('y', Some('a')) => { out.push_str("я"); i += 2; }
            ('y', Some('u')) => { out.push_str("ю"); i += 2; }
            ('y', Some('o')) => { out.push_str("ё"); i += 2; }
            _ => {
                match c {
                    'a' => out.push('а'),
                    'b' => out.push('б'),
                    'c' => {
                        if matches!(next, Some('e' | 'i' | 'y')) {
                            out.push('с');
                        } else {
                            out.push('к');
                        }
                    }
                    'd' => out.push('д'),
                    'e' => out.push('е'),
                    'f' => out.push('ф'),
                    'g' => out.push('г'),
                    'h' => out.push('х'),
                    'i' => out.push('и'),
                    'j' => out.push_str("дж"),
                    'k' => out.push('к'),
                    'l' => out.push('л'),
                    'm' => out.push('м'),
                    'n' => out.push('н'),
                    'o' => out.push('о'),
                    'p' => out.push('п'),
                    'q' => out.push('к'),
                    'r' => out.push('р'),
                    's' => out.push('с'),
                    't' => out.push('т'),
                    'u' => out.push('у'),
                    'v' | 'w' => out.push('в'),
                    'x' => out.push_str("кс"),
                    'y' => out.push('и'),
                    'z' => out.push('з'),
                    other => out.push(other),
                }
                i += 1;
            }
        }
    }
    out
}

fn normalize_ru_tech_terms(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut tok = String::new();
    let mut in_tag = false;

    let flush_tok = |t: &mut String, dst: &mut String| {
        if t.is_empty() {
            return;
        }
        let lower = t.to_lowercase();
        let repl: Option<&str> = match lower.as_str() {
            "3d" | "3д" => Some("три дэ"),
            "2d" | "2д" => Some("два дэ"),
            "4k" | "4к" => Some("четыре ка"),
            "8k" | "8к" => Some("восемь ка"),
            "5g" => Some("пять джи"),
            "4g" => Some("четыре джи"),
            "wifi" | "wi-fi" => Some("вай фай"),
            "bluetooth" => Some("блютуз"),
            "fastboot" => Some("фастбут"),
            "oneplus" => Some("ван плас"),
            "telegram" => Some("телеграм"),
            "youtube" => Some("ютуб"),
            "android" => Some("андроид"),
            "windows" => Some("виндовс"),
            "linux" => Some("линукс"),
            "github" => Some("гитхаб"),
            "cpu" => Some("си пи ю"),
            "gpu" => Some("джи пи ю"),
            "npu" => Some("эн пи ю"),
            "usb" => Some("ю эс би"),
            "led" => Some("лэд"),
            "oled" => Some("олед"),
            "llm" => Some("эл эл эм"),
            "tts" => Some("ти ти эс"),
            "ai" => Some("эй ай"),
            "pc" => Some("пэ ка"),
            "ssd" => Some("эс эс ди"),
            "hdd" => Some("эйч ди ди"),
            "ram" => Some("рам"),
            "vpn" => Some("ви пи эн"),
            "fps" => Some("эф пи эс"),
            "fpv" => Some("эф пи ви"),
            "shahed" => Some("шахед"),
            "uav" => Some("беспилотник"),
            "gps" => Some("джи пи эс"),
            "gemma" => Some("гемма"),
            "qwen" => Some("квен"),
            "sophia" => Some("софия"),
            "supertonic" => Some("супертоник"),
            "gemini" => Some("джемини"),
            "samsung" => Some("самсунг"),
            "galaxy" => Some("гэлэкси"),
            "iphone" => Some("айфон"),
            "google" => Some("гугл"),
            "chrome" => Some("хром"),
            "ok" => Some("окей"),
            "okay" => Some("окей"),
            "api" => Some("апи"),
            "apk" => Some("а пэ ка"),
            "adb" => Some("а дэ бэ"),
            "ssh" => Some("эс эс эйч"),
            "http" => Some("эйч ти ти пи"),
            "https" => Some("эйч ти ти пи эс"),
            _ => None,
        };
        if let Some(r) = repl {
            dst.push_str(r);
        } else if t.chars().any(|c| c.is_ascii_alphabetic()) {
            dst.push_str(&transliterate_latin_to_ru(t));
        } else {
            dst.push_str(t);
        }
        t.clear();
    };

    for ch in text.chars() {
        if ch == '<' {
            flush_tok(&mut tok, &mut out);
            in_tag = true;
            out.push(ch);
            continue;
        }
        if in_tag {
            out.push(ch);
            if ch == '>' {
                in_tag = false;
            }
            continue;
        }
        if ch.is_alphanumeric() {
            tok.push(ch);
        } else {
            // Handle "Wi-Fi" as a single token if we just saw "wi" + "-"
            if ch == '-' && tok.eq_ignore_ascii_case("wi") {
                tok.push(ch);
            } else {
                flush_tok(&mut tok, &mut out);
                out.push(ch);
            }
        }
    }
    flush_tok(&mut tok, &mut out);
    // Replace "три дэ-принтер" hyphen with space so Russian word reads cleanly
    out.replace("три дэ-", "три дэ ")
        .replace("два дэ-", "два дэ ")
        .replace("вай фай-", "вай фай ")
}

fn expand_ru_numbers(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 32);
    let mut i = 0;
    let mut in_tag = false;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '<' {
            in_tag = true;
            out.push(ch);
            i += 1;
            continue;
        }
        if in_tag {
            out.push(ch);
            if ch == '>' {
                in_tag = false;
            }
            i += 1;
            continue;
        }
        if ch.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let num_str: String = chars[start..i].iter().collect();
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            if let Ok(val) = num_str.parse::<u64>() {
                if val < 10000 {
                    out.push_str(&num_to_ru_words(val));
                    if i < chars.len() && chars[i].is_alphabetic() {
                        out.push(' ');
                    }
                    continue;
                }
            }
            for (di, dch) in num_str.chars().enumerate() {
                if let Some(d) = dch.to_digit(10) {
                    if di > 0 {
                        out.push(' ');
                    }
                    out.push_str(&num_to_ru_words(d as u64));
                }
            }
            if i < chars.len() && chars[i].is_alphabetic() {
                out.push(' ');
            }
        } else {
            out.push(ch);
            i += 1;
        }
    }
    out
}

/// Convert ALL-CAPS words (>= 4 letters, e.g. YouTube titles like "АГАТА КРИСТИ ЛУЧШИЕ ПЕСНИ")
/// into normal lowercase so Supertonic 3 doesn't glitch on shouted/acronym tokens.
fn normalize_all_caps(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let mut in_tag = false;

    let flush_word = |w: &mut String, dst: &mut String| {
        if w.is_empty() {
            return;
        }
        let letter_count = w.chars().filter(|c| c.is_alphabetic()).count();
        let all_upper = letter_count >= 4
            && w.chars()
                .filter(|c| c.is_alphabetic())
                .all(|c| c.is_uppercase());
        if all_upper {
            dst.push_str(&w.to_lowercase());
        } else {
            dst.push_str(w);
        }
        w.clear();
    };

    for ch in text.chars() {
        if ch == '<' {
            flush_word(&mut word, &mut out);
            in_tag = true;
            out.push(ch);
            continue;
        }
        if in_tag {
            out.push(ch);
            if ch == '>' {
                in_tag = false;
            }
            continue;
        }
        if ch.is_alphabetic() {
            word.push(ch);
        } else {
            flush_word(&mut word, &mut out);
            out.push(ch);
        }
    }
    flush_word(&mut word, &mut out);
    out
}

pub fn preprocess_text(raw: &str) -> String {
    // Strip @mentions/channel tags (e.g. "@ХитЗаХитом" from YouTube titles)
    let mut no_handles = String::with_capacity(raw.len());
    let mut chars_iter = raw.chars().peekable();
    while let Some(ch) = chars_iter.next() {
        if ch == '@' {
            while let Some(&next) = chars_iter.peek() {
                if next.is_alphanumeric() || next == '_' {
                    chars_iter.next();
                } else {
                    break;
                }
            }
            no_handles.push(' ');
        } else {
            no_handles.push(ch);
        }
    }

    let mut s = no_handles
        .replace("**", "")
        .replace('*', "")
        .replace("__", "")
        .replace('`', "")
        .replace('\u{00A0}', " ")
        .replace('—', ", ")
        .replace('–', ", ")
        .replace('‑', "-")
        .replace(" - ", ", ")
        .replace('|', ", ")
        .replace('/', ", ")
        .replace('\\', ", ")
        .replace('•', ", ")
        .replace('★', " ")
        .replace('☆', " ")
        .replace('~', " ")
        .replace('_', " ")
        .replace('[', ", ")
        .replace(']', ", ")
        .replace('(', ", ")
        .replace(')', ", ")
        .replace('«', "\"")
        .replace('»', "\"")
        .replace('“', "\"")
        .replace('”', "\"")
        .replace('‘', "'")
        .replace('’', "'")
        .replace('…', ", ")
        .replace("...", ", ")
        .replace("°C", " градусов ")
        .replace("°c", " градусов ")
        .replace("°С", " градусов ")
        .replace("°с", " градусов ")
        .replace("°F", " градусов ")
        .replace("°f", " градусов ")
        .replace('°', " градусов ")
        .replace('%', " процентов ");

    // Filter out emojis & pictographs while preserving letters, digits, punctuation, and <tags>.
    // Convert newlines into sentence breaks when previous text has no terminal punctuation.
    let mut cleaned = String::with_capacity(s.len());
    for ch in s.chars() {
        let cp = ch as u32;
        let is_emoji = (0x1F300..=0x1FAFF).contains(&cp)
            || (0x2600..=0x27BF).contains(&cp)
            || (0xFE00..=0xFE0F).contains(&cp)
            || cp == 0x200D;
        if is_emoji {
            continue;
        }
        if ch == '\n' {
            let last_non_ws = cleaned.chars().rev().find(|c| !c.is_whitespace());
            if let Some(prev) = last_non_ws {
                if !matches!(prev, '.' | '!' | '?' | ';' | ':' | ',') {
                    cleaned.push('.');
                }
            }
            cleaned.push(' ');
        } else if ch == '\r' || ch == '\t' {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }

    let cleaned = normalize_all_caps(&cleaned);

    // Collapse multiple spaces
    let mut collapsed = String::with_capacity(cleaned.len());
    let mut prev_space = false;
    for ch in cleaned.chars() {
        if ch == ' ' {
            if !prev_space && !collapsed.is_empty() {
                collapsed.push(' ');
            }
            prev_space = true;
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    s = collapsed
        .replace(" ,", ",")
        .replace(" .", ".")
        .replace(" !", "!")
        .replace(" ?", "?")
        .replace(" ;", ";")
        .replace(" :", ":")
        .replace(", ,", ",")
        .replace(",,", ",")
        .replace(",.", ".")
        .replace(".,", ".")
        .replace("!,", "!")
        .replace("?,", "?")
        .replace(":,", ":")
        .replace("..", ".")
        .trim()
        .trim_start_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '-' | '!' | '?' | ' '))
        .trim()
        .to_string();
    if s.is_empty() {
        return s;
    }

    // Ensure terminal punctuation for natural prosody
    if let Some(last) = s.chars().last() {
        if !matches!(last, '.' | '!' | '?' | ';' | ':' | ',' | '"' | ')' | '>') {
            s.push('.');
        }
    }
    s
}


static USER_RU_DICT: OnceLock<HashMap<String, String>> = OnceLock::new();

fn load_user_ru_dict() -> &'static HashMap<String, String> {
    USER_RU_DICT.get_or_init(|| {
        let mut map = HashMap::new();
        for dir in candidate_model_dirs() {
            let p = dir.join("ru_dict.txt");
            if let Ok(raw) = std::fs::read_to_string(&p) {
                for line in raw.lines() {
                    let t = line.trim();
                    if t.is_empty() || t.starts_with('#') {
                        continue;
                    }
                    if let Some((k, v)) = t.split_once('=') {
                        let key = k.trim().to_lowercase();
                        let val = v.trim().to_string();
                        if !key.is_empty() && !val.is_empty() {
                            map.insert(key, val);
                        }
                    }
                }
                if !map.is_empty() {
                    info!(path = %p.display(), entries = map.len(), "Supertonic 3: loaded custom ru_dict.txt");
                    break;
                }
            }
        }
        map
    })
}

fn builtin_ru_replacement(lower: &str) -> Option<&'static str> {
    match lower {
        // Verified Supertonic 3 stress/pronunciation exceptions
        "громко" => Some("громко"),
        "трогать" => Some("тро\u{0301}гать"),
        "трогает" => Some("тро\u{0301}гает"),
        "трогал" => Some("тро\u{0301}гал"),
        "трогала" => Some("тро\u{0301}гала"),
        "трогали" => Some("тро\u{0301}гали"),
        "войска" => Some("вайска\u{0301}"),
        "ярмо" => Some("ярмо\u{0301}"),
        "волчица" => Some("валчи\u{0301}ца"),
        // Core Russian phonetic reading rules Supertonic 3 misses
        "его" => Some("ево\u{0301}"),
        "него" => Some("нево\u{0301}"),
        "кого" => Some("ково\u{0301}"),
        "того" => Some("тово\u{0301}"),
        "чего" => Some("чево\u{0301}"),
        "ничего" => Some("ничево\u{0301}"),
        "сегодня" => Some("сево\u{0301}дня"),
        "что" => Some("што"),
        "чтобы" => Some("што\u{0301}бы"),
        "что-то" => Some("што\u{0301}-то"),
        "что-нибудь" => Some("што\u{0301}-нибудь"),
        "конечно" => Some("коне\u{0301}шно"),
        "скучно" => Some("ску\u{0301}шно"),
        "нарочно" => Some("наро\u{0301}шно"),
        "солнце" => Some("со\u{0301}нце"),
        "солнца" => Some("со\u{0301}нца"),
        "солнцу" => Some("со\u{0301}нцу"),
        "солнцем" => Some("со\u{0301}нцем"),
        "сердце" => Some("се\u{0301}рце"),
        "здравствуй" => Some("здра\u{0301}ствуй"),
        "здравствуйте" => Some("здра\u{0301}ствуйте"),
        "чувство" => Some("чу\u{0301}ство"),
        "чувства" => Some("чу\u{0301}ства"),
        "чувствую" => Some("чу\u{0301}ствую"),
        "пожалуйста" => Some("пожа\u{0301}луста"),
        "сейчас" => Some("сейча\u{0301}с"),
        "офлайн" => Some("о\u{0301}флайн"),
        "оффлайн" => Some("о\u{0301}флайн"),
        "онлайн" => Some("онла\u{0301}йн"),
        "телефоне" => Some("телефо\u{0301}не"),
        "задержек" => Some("заде\u{0301}ржек"),
        _ => None,
    }
}

fn is_ogo_exception(lower: &str) -> bool {
    matches!(
        lower,
        "много"
            | "немного"
            | "строго"
            | "нестрого"
            | "дорого"
            | "недорого"
            | "убого"
            | "полого"
            | "бога"
            | "рога"
            | "нога"
            | "лога"
            | "слога"
            | "итога"
            | "порога"
            | "дорога"
            | "тревога"
            | "подмога"
            | "пирога"
            | "сапога"
            | "творога"
            | "берлога"
    )
}

fn preserve_case(orig: &str, replacement: &str) -> String {
    let first_upper = orig.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
    if !first_upper {
        return replacement.to_string();
    }
    let mut chars = replacement.chars();
    match chars.next() {
        Some(c) => {
            let mut out = c.to_uppercase().to_string();
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

fn spoken_ru_word(word: &str, prev_lower: Option<&str>) -> String {
    let lower = word.to_lowercase();

    // 1. Context homographs (e.g. "без облака" -> genitive singular "о́блака")
    if lower == "облака" {
        if matches!(
            prev_lower,
            Some("без" | "из" | "от" | "до" | "для" | "вместо" | "кроме")
        ) {
            return preserve_case(word, "о\u{0301}блака");
        }
    }

    // 2. External user dictionary (models/supertonic3/ru_dict.txt)
    if let Some(custom) = load_user_ru_dict().get(&lower) {
        return preserve_case(word, custom);
    }

    // 3. Built-in Supertonic 3 Russian dictionary
    if let Some(rep) = builtin_ru_replacement(&lower) {
        return preserve_case(word, rep);
    }

    // 4. General Russian phonetic reading rules
    let char_count = lower.chars().count();
    if char_count >= 5 && !is_ogo_exception(&lower) {
        if let Some(stem) = lower.strip_suffix("ого") {
            return preserve_case(word, &format!("{}ово", stem));
        }
        if let Some(stem) = lower.strip_suffix("его") {
            return preserve_case(word, &format!("{}ево", stem));
        }
    }
    if char_count >= 5 {
        if let Some(stem) = lower.strip_suffix("ться") {
            return preserve_case(word, &format!("{}ца", stem));
        }
        if let Some(stem) = lower.strip_suffix("тся") {
            return preserve_case(word, &format!("{}ца", stem));
        }
    }

    word.to_string()
}

/// Apply Russian phonetic rules, exception dictionary, and context homograph fixes
/// strictly for Supertonic 3 TTS input while keeping `<laugh>` / `<breath>` tags intact.
pub fn apply_ru_phonetics(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut chars = text.chars().peekable();
    let mut prev_lower: Option<String> = None;

    while let Some(&ch) = chars.peek() {
        // Keep Supertonic 3 expression tags <laugh>, <breath>, <sigh> untouched
        if ch == '<' {
            out.push(chars.next().unwrap());
            while let Some(tc) = chars.next() {
                out.push(tc);
                if tc == '>' {
                    break;
                }
            }
            continue;
        }
        let is_cyr = matches!(ch, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё');
        if is_cyr {
            let mut word = String::new();
            while let Some(&wc) = chars.peek() {
                if matches!(wc, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё' | '-' | '\u{0301}') {
                    word.push(chars.next().unwrap());
                } else {
                    break;
                }
            }
            let trailing_hyphen = word.ends_with('-');
            if trailing_hyphen {
                word.pop();
            }
            let spoken = spoken_ru_word(&word, prev_lower.as_deref());
            out.push_str(&spoken);
            if trailing_hyphen {
                out.push('-');
            }
            prev_lower = Some(word.to_lowercase());
        } else {
            out.push(chars.next().unwrap());
            if matches!(ch, '.' | '!' | '?' | ';' | '\n') {
                prev_lower = None;
            }
        }
    }
    out
}

/// Split long text into <= max_chars chunks at sentence -> clause (, ; :) -> word boundaries.
/// Prevents Supertonic 3 flow-matching alignment drift / stuttering on long Russian sentences.
pub fn split_chunks(text: &str, max_chars: usize) -> Vec<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();

    let push_clean = |chunks: &mut Vec<String>, s: &str| {
        let mut t = s
            .trim()
            .trim_start_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '-' | ' '))
            .trim()
            .to_string();
        if t.chars().any(|c| c.is_alphanumeric()) {
            if let Some(last) = t.chars().last() {
                if !matches!(last, '.' | '!' | '?' | ';' | ':' | ',' | '"' | ')' | '>') {
                    t.push('.');
                }
            }
            chunks.push(t);
        }
    };

    for part in text.split_inclusive(|c| c == '.' || c == '!' || c == '?') {
        let trimmed = part.trim();
        if !trimmed.chars().any(|c| c.is_alphanumeric()) {
            continue;
        }
        if !current.is_empty() && current.chars().count() + trimmed.chars().count() + 1 > max_chars {
            push_clean(&mut chunks, &current);
            current.clear();
        }
        if trimmed.chars().count() > max_chars {
            if !current.is_empty() {
                push_clean(&mut chunks, &current);
                current.clear();
            }
            // First try splitting long sentence at clause punctuation (, ; :)
            let mut clause_buf = String::new();
            for clause in trimmed.split_inclusive(|c| c == ',' || c == ';' || c == ':') {
                let cl = clause.trim();
                if cl.is_empty() {
                    continue;
                }
                if !clause_buf.is_empty() && clause_buf.chars().count() + cl.chars().count() + 1 > max_chars {
                    push_clean(&mut chunks, &clause_buf);
                    clause_buf.clear();
                }
                if cl.chars().count() > max_chars {
                    if !clause_buf.is_empty() {
                        push_clean(&mut chunks, &clause_buf);
                        clause_buf.clear();
                    }
                    let safe_max = max_chars.saturating_sub(1).max(1);
                    let mut sub = String::new();
                    for word in cl.split_whitespace() {
                        if !sub.is_empty() && sub.chars().count() + word.chars().count() + 1 > safe_max {
                            push_clean(&mut chunks, &sub);
                            sub.clear();
                        }
                        if !sub.is_empty() {
                            sub.push(' ');
                        }
                        sub.push_str(word);
                    }
                    push_clean(&mut chunks, &sub);
                } else {
                    if !clause_buf.is_empty() {
                        clause_buf.push(' ');
                    }
                    clause_buf.push_str(cl);
                }
            }
            if !clause_buf.trim().is_empty() {
                push_clean(&mut chunks, &clause_buf);
            }
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(trimmed);
        }
    }
    if !current.trim().is_empty() {
        push_clean(&mut chunks, &current);
    }
    chunks
}

/// NFKD decomposition for Cyrillic & common compatibility characters, with automatic fallback
/// to composed codepoint if `unicode_indexer` does not contain the combining mark.
fn encode_text_nfkd(wrapped: &str, indexer: &[i64]) -> Vec<i64> {
    let lookup = |ch: char| -> Option<i64> {
        let cp = ch as usize;
        indexer.get(cp).copied().filter(|&id| id >= 0)
    };

    let mut ids = Vec::with_capacity(wrapped.len() + 16);
    for ch in wrapped.chars() {
        let decomp: Option<(char, char)> = match ch {
            'й' => Some(('и', '\u{0306}')),
            'Й' => Some(('И', '\u{0306}')),
            'ё' => Some(('е', '\u{0308}')),
            'Ё' => Some(('Е', '\u{0308}')),
            'ї' => Some(('і', '\u{0308}')),
            'Ї' => Some(('І', '\u{0308}')),
            'ў' => Some(('у', '\u{0306}')),
            'Ў' => Some(('У', '\u{0306}')),
            _ => None,
        };
        if let Some((base, comb)) = decomp {
            if let (Some(b_id), Some(c_id)) = (lookup(base), lookup(comb)) {
                ids.push(b_id);
                ids.push(c_id);
                continue;
            }
        }
        if let Some(id) = lookup(ch) {
            ids.push(id);
        }
    }
    ids
}

struct XorShift64(u64);

impl XorShift64 {
    fn from_time() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self(nanos ^ 0xA076_1D64_78BD_642F)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        if x == 0 {
            x = 0x9E37_79B9_7F4A_7C15;
        }
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_f32_open01(&mut self) -> f32 {
        // Uniform in (1e-7, 1.0)
        let u = ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32);
        u.clamp(1e-7, 1.0 - 1e-7)
    }

    fn next_gaussian(&mut self) -> f32 {
        let u1 = self.next_f32_open01();
        let u2 = self.next_f32_open01();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f32::consts::PI * u2).cos()
    }
}

/// Resample mono f32 audio from `src_sr` (e.g. 44100 Hz) to 24000 Hz 16-bit signed LE PCM.
pub fn resample_to_pcm24k(samples: &[f32], src_sr: usize) -> Vec<u8> {
    if samples.is_empty() || src_sr == 0 {
        return Vec::new();
    }
    let dst_sr = 24000usize;
    let out_len = ((samples.len() as f64) * (dst_sr as f64) / (src_sr as f64)).round() as usize;
    if out_len == 0 {
        return Vec::new();
    }

    // Gentle 3-tap anti-aliasing low-pass before downsampling (44.1k -> 24k)
    let filtered: Vec<f32> = if src_sr > dst_sr && samples.len() >= 3 {
        let mut f = Vec::with_capacity(samples.len());
        f.push(samples[0]);
        for i in 1..(samples.len() - 1) {
            f.push(0.2 * samples[i - 1] + 0.6 * samples[i] + 0.2 * samples[i + 1]);
        }
        f.push(*samples.last().unwrap());
        f
    } else {
        samples.to_vec()
    };

    let ratio = (src_sr as f64) / (dst_sr as f64);
    let mut pcm = Vec::with_capacity(out_len * 2);
    let max_idx = filtered.len() - 1;
    for i in 0..out_len {
        let pos = (i as f64) * ratio;
        let idx = (pos.floor() as usize).min(max_idx);
        let frac = (pos - (idx as f64)) as f32;
        let s0 = filtered[idx];
        let s1 = filtered[(idx + 1).min(max_idx)];
        let s = (s0 + (s1 - s0) * frac).clamp(-1.0, 1.0);
        let q = (s * 32767.0).round() as i16;
        pcm.extend_from_slice(&q.to_le_bytes());
    }
    pcm
}

impl SupertonicEngine {
    fn get_voice_style(&self, voice_id: &str) -> Result<VoiceStyle, String> {
        let norm = normalize_voice_id(voice_id);
        {
            let cache = self
                .voice_cache
                .lock()
                .map_err(|_| "Supertonic voice cache mutex poisoned".to_string())?;
            if let Some(style) = cache.get(&norm) {
                return Ok(style.clone());
            }
        }
        let mut loaded = load_voice_style_file(&self.model_dir, &norm)?;
        // Use studio `F1.json` duration predictor (`style_dp`) for custom cloned voices
        // (e.g. `sophia.json`), while keeping `style_ttl` 100% from the custom voice so timbre
        // stays identical while completely eliminating conversational hesitation/stutters.
        let is_stock = matches!(
            loaded.name.as_str(),
            "F1" | "F2" | "F3" | "F4" | "F5" | "M1" | "M2" | "M3" | "M4" | "M5"
        );
        if !is_stock {
            if let Ok(base_f1) = load_voice_style_file(&self.model_dir, "F1") {
                if base_f1.dp_dims == loaded.dp_dims && base_f1.dp_data.len() == loaded.dp_data.len() {
                    loaded.dp_data = base_f1.dp_data;
                    info!(
                        voice = %loaded.name,
                        "Supertonic 3: using studio F1 style_dp for custom voice (timbre style_ttl 100% custom)"
                    );
                }
            }
        }
        if let Ok(mut cache) = self.voice_cache.lock() {
            cache.insert(norm, loaded.clone());
        }
        Ok(loaded)
    }

    fn synthesize_chunk_f32(
        &self,
        chunk: &str,
        lang: &str,
        style: &VoiceStyle,
        total_step: u32,
        speed: f32,
    ) -> Result<Vec<f32>, String> {
        let wrapped = format!("<{}>{}</{}>", lang, chunk, lang);
        let text_ids = encode_text_nfkd(&wrapped, &self.unicode_indexer);
        if text_ids.is_empty() {
            return Ok(Vec::new());
        }
        let seq_len = text_ids.len() as i64;
        let text_ids_shape = [1i64, seq_len];
        let text_mask = vec![1.0f32; text_ids.len()];
        let text_mask_shape = [1i64, 1i64, seq_len];

        let ort = self
            .ort
            .lock()
            .map_err(|_| "Supertonic ONNX mutex poisoned".to_string())?;

        // 1. Duration predictor
        let (dur_vec, _) = ort.run_f32_output(
            ort.dp_sess,
            &[
                TensorArg::Int64 {
                    name: b"text_ids\0",
                    data: &text_ids,
                    shape: &text_ids_shape,
                },
                TensorArg::Float {
                    name: b"style_dp\0",
                    data: &style.dp_data,
                    shape: &style.dp_dims,
                },
                TensorArg::Float {
                    name: b"text_mask\0",
                    data: &text_mask,
                    shape: &text_mask_shape,
                },
            ],
            b"duration\0",
        )?;
        let raw_dur = dur_vec.first().copied().unwrap_or(0.5).max(0.1);
        let dur_sec = (raw_dur / speed.clamp(0.5, 2.0)).clamp(0.1, 60.0);

        // 2. Text encoder
        let (text_emb, text_emb_shape) = ort.run_f32_output(
            ort.text_enc_sess,
            &[
                TensorArg::Int64 {
                    name: b"text_ids\0",
                    data: &text_ids,
                    shape: &text_ids_shape,
                },
                TensorArg::Float {
                    name: b"style_ttl\0",
                    data: &style.ttl_data,
                    shape: &style.ttl_dims,
                },
                TensorArg::Float {
                    name: b"text_mask\0",
                    data: &text_mask,
                    shape: &text_mask_shape,
                },
            ],
            b"text_emb\0",
        )?;

        // 3. Flow-matching vector estimator loop
        let wav_len = ((dur_sec as f64) * (self.cfg.ae.sample_rate as f64)).round() as usize;
        let latent_len = ((wav_len + self.chunk_size - 1) / self.chunk_size).max(1);
        let latent_shape = [1i64, self.latent_dim_total as i64, latent_len as i64];
        let latent_mask = vec![1.0f32; latent_len];
        let latent_mask_shape = [1i64, 1i64, latent_len as i64];

        let mut rng = XorShift64::from_time();
        let mut xt = vec![0.0f32; self.latent_dim_total * latent_len];
        for v in &mut xt {
            *v = rng.next_gaussian();
        }

        let total_step_val = [total_step as f32];
        let scalar_shape = [1i64];
        for step in 0..total_step {
            let curr_step_val = [step as f32];
            let (denoised, _) = ort.run_f32_output(
                ort.vec_est_sess,
                &[
                    TensorArg::Float {
                        name: b"noisy_latent\0",
                        data: &xt,
                        shape: &latent_shape,
                    },
                    TensorArg::Float {
                        name: b"text_emb\0",
                        data: &text_emb,
                        shape: &text_emb_shape,
                    },
                    TensorArg::Float {
                        name: b"style_ttl\0",
                        data: &style.ttl_data,
                        shape: &style.ttl_dims,
                    },
                    TensorArg::Float {
                        name: b"latent_mask\0",
                        data: &latent_mask,
                        shape: &latent_mask_shape,
                    },
                    TensorArg::Float {
                        name: b"text_mask\0",
                        data: &text_mask,
                        shape: &text_mask_shape,
                    },
                    TensorArg::Float {
                        name: b"current_step\0",
                        data: &curr_step_val,
                        shape: &scalar_shape,
                    },
                    TensorArg::Float {
                        name: b"total_step\0",
                        data: &total_step_val,
                        shape: &scalar_shape,
                    },
                ],
                b"denoised_latent\0",
            )?;
            xt = denoised;
        }

        // 4. Vocoder (ONNX standard output is `wav_tts`; fallback to `wav` if custom export)
        let (mut wav, _) = ort
            .run_f32_output(
                ort.vocoder_sess,
                &[TensorArg::Float {
                    name: b"latent\0",
                    data: &xt,
                    shape: &latent_shape,
                }],
                b"wav_tts\0",
            )
            .or_else(|_| {
                ort.run_f32_output(
                    ort.vocoder_sess,
                    &[TensorArg::Float {
                        name: b"latent\0",
                        data: &xt,
                        shape: &latent_shape,
                    }],
                    b"wav\0",
                )
            })?;

        let trim = wav_len.min(wav.len());
        wav.truncate(trim);
        Ok(wav)
    }
}

/// Synthesize Russian / Ukrainian / English text with Supertonic 3 ONNX into 24 kHz 16-bit mono PCM.
pub fn synthesize_pcm24k(text: &str, speaker: &str) -> Result<Vec<u8>, String> {
    synthesize_pcm24k_lang(text, speaker, None)
}

/// Same as `synthesize_pcm24k`, with an optional explicit Supertonic 3 language tag override (e.g. `Some("uk")`).
pub fn synthesize_pcm24k_lang(text: &str, speaker: &str, lang_override: Option<&str>) -> Result<Vec<u8>, String> {
    let eng = get_engine()?;
    let defs = current_defaults();
    let voice_req = if is_legacy_silero_speaker(speaker) {
        defs.voice.as_str()
    } else {
        speaker
    };
    let style = eng.get_voice_style(voice_req)?;

    let is_stock_voice = matches!(
        style.name.as_str(),
        "F1" | "F2" | "F3" | "F4" | "F5" | "M1" | "M2" | "M3" | "M4" | "M5"
    );
    // Custom cloned voice embeddings need >= 10 ODE steps for clean flow-matching articulation
    let effective_steps = if is_stock_voice {
        defs.steps
    } else {
        defs.steps.max(10)
    };

    let cleaned = preprocess_text(text);
    if cleaned.is_empty() {
        return Err("Пустой текст для синтеза Supertonic 3".to_string());
    }
    let lang = lang_override.unwrap_or_else(|| detect_language(&cleaned));
    let tts_ready = if lang == "ru" {
        let with_tech = normalize_ru_tech_terms(&cleaned);
        let with_nums = expand_ru_numbers(&with_tech)
            .replace('і', "и")
            .replace('І', "И")
            .replace('ї', "и")
            .replace('Ї', "И")
            .replace('є', "е")
            .replace('Є', "Е")
            .replace('ґ', "г")
            .replace('Ґ', "Г");
        apply_ru_phonetics(&with_nums)
    } else {
        cleaned.clone()
    };
    // Keep chunks <= 85 chars so Russian/Ukrainian prosody & attention stay rock-solid
    let chunks = split_chunks(&tts_ready, 85);
    if chunks.is_empty() {
        return Err("Пустой текст для синтеза Supertonic 3".to_string());
    }

    let t0 = std::time::Instant::now();
    let sr = eng.cfg.ae.sample_rate;
    let pause_samples = (sr as f32 * 0.16) as usize;
    let fade_samples = (sr / 200).max(16); // ~5 ms anti-click edge ramp
    let mut all_f32: Vec<f32> = Vec::new();

    for (idx, chunk) in chunks.iter().enumerate() {
        match eng.synthesize_chunk_f32(chunk, lang, &style, effective_steps, defs.speed) {
            Ok(mut wav) => {
                if !wav.is_empty() {
                    let f = fade_samples.min(wav.len() / 4);
                    for i in 0..f {
                        let g = (i as f32) / (f as f32);
                        wav[i] *= g;
                        let tail = wav.len() - 1 - i;
                        wav[tail] *= g;
                    }
                    if idx > 0 && !all_f32.is_empty() {
                        all_f32.resize(all_f32.len() + pause_samples, 0.0);
                    }
                    all_f32.append(&mut wav);
                }
            }
            Err(e) => {
                warn!("[Supertonic 3 ONNX] chunk {} failed: {}", idx, e);
                if all_f32.is_empty() {
                    return Err(e);
                }
            }
        }
    }

    if all_f32.len() < 400 {
        return Err("Supertonic 3 ONNX вернул пустой аудиопоток".to_string());
    }

    let pcm24k = resample_to_pcm24k(&all_f32, sr);
    let dur_sec = (pcm24k.len() as f32) / (2.0 * 24000.0);
    info!(
        "[Supertonic 3 ONNX] synthesized {:.2}s audio ({} bytes PCM24k, voice={}, lang={}, steps={}) in {} ms",
        dur_sec,
        pcm24k.len(),
        voice_friendly_label(&style.name),
        lang,
        effective_steps,
        t0.elapsed().as_millis()
    );
    Ok(pcm24k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_aliases_map_sarah_and_legacy_silero() {
        assert_eq!(normalize_voice_id("Sarah"), "F1");
        assert_eq!(normalize_voice_id("f1"), "F1");
        assert_eq!(normalize_voice_id("F1.json"), "F1");
        assert_eq!(normalize_voice_id("xenia"), "F1");
        assert_eq!(normalize_voice_id(""), "F1");
        assert_eq!(normalize_voice_id("Lily"), "F2");
        assert_eq!(normalize_voice_id("sophia_clone"), "sophia_clone");
    }

    #[test]
    fn language_detection_distinguishes_ru_uk_en() {
        assert_eq!(detect_language("Привет, Саша! Как дела?"), "ru");
        assert_eq!(detect_language("Привіт, Сашко! Як справи сьогодні?"), "uk");
        assert_eq!(detect_language("Hello Sasha, ready to roll."), "en");
    }

    #[test]
    fn preprocess_preserves_expression_tags_and_strips_emoji() {
        let out = preprocess_text("**Привет!** 😊 <laugh> Это тест — работает!");
        assert_eq!(out, "Привет! <laugh> Это тест, работает!");
        let out2 = preprocess_text("Без точки в конце");
        assert!(out2.ends_with('.'));
    }

    #[test]
    fn nfkd_encoding_decomposes_cyrillic_and_falls_back() {
        // Indexer that has 'и' (0x0438)=10, combining breve (0x0306)=11, 'й' (0x0439)=99
        let mut idx = vec![-1i64; 0x0500];
        idx['и' as usize] = 10;
        idx[0x0306] = 11;
        idx['й' as usize] = 99;
        assert_eq!(encode_text_nfkd("й", &idx), vec![10, 11]);

        // Indexer without combining breve falls back to composed 'й'
        idx[0x0306] = -1;
        assert_eq!(encode_text_nfkd("й", &idx), vec![99]);
    }

    #[test]
    fn resample_44100_to_24000_produces_expected_length() {
        let one_sec_44k = vec![0.25f32; 44100];
        let pcm24k = resample_to_pcm24k(&one_sec_44k, 44100);
        // 24000 samples * 2 bytes = 48000 bytes
        assert_eq!(pcm24k.len(), 48000);
    }

    #[test]
    fn split_chunks_respects_limit() {
        let text = "Первое предложение. Второе предложение. Третье очень длинное предложение для проверки разбивки.";
        let chunks = split_chunks(text, 45);
        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.chars().count() <= 45 || !c.contains(' ')));
    }

    #[test]
    fn ru_phonetics_fixes_homographs_rules_and_keeps_tags() {
        let out = apply_ru_phonetics("Что сегодня? <laugh> Без облака, ничего страшного, много и дорого, научиться!");
        assert_eq!(out, "Што сево\u{0301}дня? <laugh> Без о\u{0301}блака, ничево\u{0301} страшново, много и дорого, научица!");
    }
}
