use rustfft::{num_complex::Complex32, FftPlanner};
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tracing::{info, warn};

const ORT_API_VERSION: u32 = 20;
const ORT_LOGGING_LEVEL_WARNING: c_int = 2;
const ORT_ENABLE_ALL: c_int = 99;
const ORT_ARENA_ALLOCATOR: c_int = 1;
const ORT_MEM_TYPE_DEFAULT: c_int = 0;
#[allow(dead_code)]
const ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT: c_int = 1;
const ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64: c_int = 7;

const SILERO_SYMBOLS: &str = "_~|!+,-.:;?абвгдежзийклмнопрстуфхцчшщъыьэюяё–… ";
const VOWELS: &str = "аеёиоуыэюя";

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

// Exact verified OrtApi function pointer slots (from onnxruntime_c_api.h v1.20.1)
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

struct OrtRaw {
    _lib: libloading::Library,
    api: *const *const c_void,
    env: *mut c_void,
    session: *mut c_void,
    mem_info: *mut c_void,
    model_path: String,
    dll_path: String,
    ort_version: String,
}

unsafe impl Send for OrtRaw {}

impl OrtRaw {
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

    fn load(dll_path: &Path, model_path: &Path) -> Result<Self, String> {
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
            // Try requested API version, fall back down to 14 if older DLL is installed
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
                session: std::ptr::null_mut(),
                mem_info: std::ptr::null_mut(),
                model_path: model_path.to_string_lossy().into_owned(),
                dll_path: dll_path.to_string_lossy().into_owned(),
                ort_version,
            };

            let create_env: unsafe extern "system" fn(
                c_int,
                *const c_char,
                *mut *mut c_void,
            ) -> *mut c_void = raw.slot(SLOT_CREATE_ENV);
            let log_id = CString::new("silero_v5").unwrap();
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

            let create_sess: unsafe extern "system" fn(
                *const c_void,
                *const OrtChar,
                *const c_void,
                *mut *mut c_void,
            ) -> *mut c_void = raw.slot(SLOT_CREATE_SESSION);

            #[cfg(windows)]
            let st = {
                use std::os::windows::ffi::OsStrExt;
                let wide: Vec<u16> = model_path
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                create_sess(raw.env, wide.as_ptr(), opts, &mut raw.session)
            };
            #[cfg(not(windows))]
            let st = {
                let cpath = CString::new(model_path.to_string_lossy().as_bytes())
                    .map_err(|_| "Invalid model path".to_string())?;
                create_sess(raw.env, cpath.as_ptr(), opts, &mut raw.session)
            };

            let rel_opts: unsafe extern "system" fn(*mut c_void) =
                raw.slot(SLOT_RELEASE_SESSION_OPTIONS);
            rel_opts(opts);
            raw.check_status(st, "CreateSession")?;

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

    /// Runs Silero v5 ONNX: returns (stft_raw_flat, n_frames) where shape is [1, 2402, n_frames].
    fn run_stft(
        &self,
        sequence: &[i64],
        speaker_id: i64,
        type_ids: &[i64],
    ) -> Result<(Vec<f32>, usize), String> {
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

            let seq_shape = [1i64, sequence.len() as i64];
            let mut seq_val: *mut c_void = std::ptr::null_mut();
            let st = create_tensor(
                self.mem_info,
                sequence.as_ptr() as *mut c_void,
                sequence.len() * std::mem::size_of::<i64>(),
                seq_shape.as_ptr(),
                seq_shape.len(),
                ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                &mut seq_val,
            );
            self.check_status(st, "CreateTensor(sequence)")?;

            let spk_buf = [speaker_id];
            let spk_shape = [1i64];
            let mut spk_val: *mut c_void = std::ptr::null_mut();
            let st = create_tensor(
                self.mem_info,
                spk_buf.as_ptr() as *mut c_void,
                std::mem::size_of::<i64>(),
                spk_shape.as_ptr(),
                spk_shape.len(),
                ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                &mut spk_val,
            );
            if let Err(e) = self.check_status(st, "CreateTensor(speaker_ids)") {
                rel_val(seq_val);
                return Err(e);
            }

            let mut type_val: *mut c_void = std::ptr::null_mut();
            let st = create_tensor(
                self.mem_info,
                type_ids.as_ptr() as *mut c_void,
                type_ids.len() * std::mem::size_of::<i64>(),
                seq_shape.as_ptr(),
                seq_shape.len(),
                ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                &mut type_val,
            );
            if let Err(e) = self.check_status(st, "CreateTensor(type_ids)") {
                rel_val(seq_val);
                rel_val(spk_val);
                return Err(e);
            }

            let in_names = [
                b"sequence\0".as_ptr() as *const c_char,
                b"speaker_ids\0".as_ptr() as *const c_char,
                b"type_ids\0".as_ptr() as *const c_char,
            ];
            let in_vals = [
                seq_val as *const c_void,
                spk_val as *const c_void,
                type_val as *const c_void,
            ];
            let out_names = [b"stft_raw\0".as_ptr() as *const c_char];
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
                self.session,
                std::ptr::null(),
                in_names.as_ptr(),
                in_vals.as_ptr(),
                in_vals.len(),
                out_names.as_ptr(),
                out_names.len(),
                out_vals.as_mut_ptr(),
            );
            rel_val(seq_val);
            rel_val(spk_val);
            rel_val(type_val);
            self.check_status(st, "Run")?;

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

            if dims.len() != 3 || dims[1] != 2402 || dims[2] <= 0 {
                rel_val(out_val);
                return Err(format!("Unexpected stft_raw shape: {:?}", dims));
            }
            let n_frames = dims[2] as usize;
            let total_elems = 2402 * n_frames;

            let mut data_ptr: *mut c_void = std::ptr::null_mut();
            let st = get_data(out_val, &mut data_ptr);
            if let Err(e) = self.check_status(st, "GetTensorMutableData") {
                rel_val(out_val);
                return Err(e);
            }
            let slice = std::slice::from_raw_parts(data_ptr as *const f32, total_elems);
            let out_vec = slice.to_vec();
            rel_val(out_val);
            Ok((out_vec, n_frames))
        }
    }
}

impl Drop for OrtRaw {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_info.is_null() {
                let rel: unsafe extern "system" fn(*mut c_void) =
                    self.slot(SLOT_RELEASE_MEMORY_INFO);
                rel(self.mem_info);
            }
            if !self.session.is_null() {
                let rel: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_SESSION);
                rel(self.session);
            }
            if !self.env.is_null() {
                let rel: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_ENV);
                rel(self.env);
            }
        }
    }
}

struct SileroEngine {
    ort: Mutex<OrtRaw>,
    stress_dict: HashMap<String, (i32, i32)>,
    symbol_to_id: HashMap<char, i64>,
    ifft: Arc<dyn rustfft::Fft<f32>>,
    hann_window: Vec<f32>,
    hann_sq: Vec<f32>,
    model_path: String,
    dll_path: String,
    ort_version: String,
}

static ENGINE: OnceLock<Result<SileroEngine, String>> = OnceLock::new();

fn search_dirs() -> Vec<PathBuf> {
    let data = crate::config::data_dir();
    let mut dirs = vec![data.clone(), data.join("models"), data.join("silero")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.to_path_buf());
            dirs.push(p.join("models"));
            dirs.push(p.join("silero"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.clone());
        dirs.push(cwd.join("models"));
        dirs.push(cwd.join("silero"));
    }
    dirs
}

fn find_file(names: &[&str]) -> Option<PathBuf> {
    for dir in search_dirs() {
        for name in names {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn load_stress_dict() -> HashMap<String, (i32, i32)> {
    let mut map = HashMap::new();
    let Some(path) = find_file(&["silero_stress_dict.tsv"]) else {
        return map;
    };
    let Ok(content) = std::fs::read_to_string(&path) else {
        return map;
    };
    for line in content.lines() {
        let mut parts = line.split('\t');
        if let (Some(w), Some(s), Some(y)) = (parts.next(), parts.next(), parts.next()) {
            if let (Ok(si), Ok(yi)) = (s.parse::<i32>(), y.parse::<i32>()) {
                map.insert(w.to_string(), (si, yi));
            }
        }
    }
    info!(
        "[Silero ONNX] loaded {} stress entries from {}",
        map.len(),
        path.display()
    );
    map
}

fn init_engine() -> Result<SileroEngine, String> {
    let model_path = find_file(&["silero_v5_ru_tts.onnx"]).ok_or_else(|| {
        "Файл silero_v5_ru_tts.onnx не найден рядом с cybergirl-hub.exe".to_string()
    })?;
    #[cfg(windows)]
    let dll_names = ["onnxruntime.dll"];
    #[cfg(not(windows))]
    let dll_names = ["libonnxruntime.so", "libonnxruntime.so.1"];
    let dll_path = find_file(&dll_names).ok_or_else(|| {
        format!(
            "Библиотека {} не найдена рядом с cybergirl-hub.exe",
            dll_names[0]
        )
    })?;

    let ort = OrtRaw::load(&dll_path, &model_path)?;
    let model_path_str = ort.model_path.clone();
    let dll_path_str = ort.dll_path.clone();
    let ort_version = ort.ort_version.clone();

    let mut symbol_to_id = HashMap::new();
    for (idx, ch) in SILERO_SYMBOLS.chars().enumerate() {
        symbol_to_id.insert(ch, idx as i64);
    }

    let n_fft = 2400usize;
    let mut planner = FftPlanner::<f32>::new();
    let ifft = planner.plan_fft_inverse(n_fft);
    let mut hann_window = Vec::with_capacity(n_fft);
    let mut hann_sq = Vec::with_capacity(n_fft);
    for n in 0..n_fft {
        let w = (0.5 - 0.5 * (2.0 * std::f64::consts::PI * (n as f64) / (n_fft as f64)).cos()) as f32;
        hann_window.push(w);
        hann_sq.push(w * w);
    }

    let stress_dict = load_stress_dict();
    info!(
        "[Silero ONNX] READY: {} (ORT {}, stress_dict={})",
        model_path_str,
        ort_version,
        stress_dict.len()
    );

    Ok(SileroEngine {
        ort: Mutex::new(ort),
        stress_dict,
        symbol_to_id,
        ifft,
        hann_window,
        hann_sq,
        model_path: model_path_str,
        dll_path: dll_path_str,
        ort_version,
    })
}

fn get_engine() -> Result<&'static SileroEngine, String> {
    match ENGINE.get_or_init(init_engine) {
        Ok(e) => Ok(e),
        Err(e) => Err(e.clone()),
    }
}

fn silero_files_available() -> bool {
    find_file(&["silero_v5_ru_tts.onnx"]).is_some()
        && find_file(&[
            #[cfg(windows)]
            "onnxruntime.dll",
            #[cfg(not(windows))]
            "libonnxruntime.so",
        ])
        .is_some()
}

pub fn active_engine_name() -> &'static str {
    if crate::supertonic_onnx::is_available() {
        "supertonic-3"
    } else if silero_files_available() {
        "silero-v5"
    } else {
        "none"
    }
}

pub fn is_available() -> bool {
    crate::supertonic_onnx::is_available() || silero_files_available()
}

pub fn health_json() -> serde_json::Value {
    if crate::supertonic_onnx::is_available() {
        let mut v = crate::supertonic_onnx::health_json();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("silero_fallback".to_string(), serde_json::json!(silero_files_available()));
        }
        return v;
    }
    match get_engine() {
        Ok(eng) => serde_json::json!({
            "ok": true,
            "engine": "silero-v5",
            "mode": "native-onnx",
            "model": eng.model_path,
            "dll": eng.dll_path,
            "ort_version": eng.ort_version,
            "stress_dict": eng.stress_dict.len(),
            "speakers": ["xenia", "baya", "kseniya", "aidar", "eugene"]
        }),
        Err(e) => serde_json::json!({
            "ok": false,
            "engine": "none",
            "mode": "native-onnx",
            "error": e
        }),
    }
}

fn speaker_to_id(speaker: &str) -> i64 {
    match speaker.trim().to_lowercase().as_str() {
        "aidar" => 0,
        "baya" => 1,
        "kseniya" => 2,
        "eugene" => 3,
        "xenia" | _ => 4,
    }
}

fn num_to_ru(n: u64) -> String {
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
            format!("{} {}", HUNDREDS[h], num_to_ru(r))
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
            format!("{} {}", th_word, num_to_ru(r))
        };
    }
    n.to_string()
}

fn expand_numbers_and_clean(raw: &str) -> String {
    // Strip markdown formatting and normalize punctuation
    let mut s = raw
        .replace("**", "")
        .replace("__", "")
        .replace('`', "")
        .replace('—', "–")
        .replace('‑', "-")
        .replace('«', "")
        .replace('»', "")
        .replace('"', "")
        .replace('°', " градусов ")
        .replace('%', " процентов ");

    // Replace digit runs with Russian words
    let mut out = String::with_capacity(s.len() + 32);
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let num_str: String = chars[start..i].iter().collect();
            if let Ok(val) = num_str.parse::<u64>() {
                if val < 10000 {
                    if !out.ends_with(' ') && !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(&num_to_ru(val));
                    out.push(' ');
                    continue;
                }
            }
            // Fallback: read digits one by one
            for ch in num_str.chars() {
                if let Some(d) = ch.to_digit(10) {
                    out.push_str(&num_to_ru(d as u64));
                    out.push(' ');
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    s = out.to_lowercase();
    s
}

fn apply_stress_dict(text: &str, dict: &HashMap<String, (i32, i32)>) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if (ch >= 'а' && ch <= 'я') || ch == 'ё' || ch == '+' {
            let start = i;
            while i < chars.len()
                && ((chars[i] >= 'а' && chars[i] <= 'я') || chars[i] == 'ё' || chars[i] == '+')
            {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if word.contains('+') {
                out.push_str(&word);
                continue;
            }
            // If word has 'ё', stress goes directly before 'ё'
            if let Some(yo_pos) = word.chars().position(|c| c == 'ё') {
                for (ci, wc) in word.chars().enumerate() {
                    if ci == yo_pos {
                        out.push('+');
                    }
                    out.push(wc);
                }
                continue;
            }
            // Lookup in Silero's 16,969-word stress dictionary
            if let Some(&(stress_idx, yo_idx)) = dict.get(&word) {
                for (ci, wc) in word.chars().enumerate() {
                    if ci as i32 == stress_idx {
                        out.push('+');
                    }
                    if ci as i32 == yo_idx && wc == 'е' {
                        out.push('ё');
                    } else {
                        out.push(wc);
                    }
                }
                continue;
            }
            // Single-vowel Russian word: mark stress before the single vowel
            let vowel_positions: Vec<usize> = word
                .chars()
                .enumerate()
                .filter_map(|(ci, wc)| if VOWELS.contains(wc) { Some(ci) } else { None })
                .collect();
            if vowel_positions.len() == 1 {
                let vp = vowel_positions[0];
                for (ci, wc) in word.chars().enumerate() {
                    if ci == vp {
                        out.push('+');
                    }
                    out.push(wc);
                }
            } else {
                out.push_str(&word);
            }
        } else {
            out.push(ch);
            i += 1;
        }
    }
    out
}

fn split_chunks(text: &str, max_chars: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    for part in text.split_inclusive(|c| c == '.' || c == '!' || c == '?' || c == '\n' || c == '…') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !current.is_empty() && current.chars().count() + trimmed.chars().count() + 1 > max_chars {
            chunks.push(current.trim().to_string());
            current.clear();
        }
        if trimmed.chars().count() > max_chars {
            if !current.is_empty() {
                chunks.push(current.trim().to_string());
                current.clear();
            }
            // Split long sentence on commas or spaces
            let mut sub = String::new();
            for word in trimmed.split_whitespace() {
                if !sub.is_empty() && sub.chars().count() + word.chars().count() + 1 > max_chars {
                    chunks.push(sub.trim().to_string());
                    sub.clear();
                }
                if !sub.is_empty() {
                    sub.push(' ');
                }
                sub.push_str(word);
            }
            if !sub.trim().is_empty() {
                chunks.push(sub.trim().to_string());
            }
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(trimmed);
        }
    }
    if !current.trim().is_empty() {
        chunks.push(current.trim().to_string());
    }
    chunks
}

impl SileroEngine {
    fn istft_48k(&self, stft_raw: &[f32], n_frames: usize) -> Vec<f32> {
        const N_FFT: usize = 2400;
        const N_BINS: usize = 1201;
        const HOP: usize = 600;
        const PAD: usize = 900;

        let out_len = (n_frames - 1) * HOP + N_FFT;
        let mut audio = vec![0.0f32; out_len];
        let mut env = vec![0.0f32; out_len];
        let mut buf = vec![Complex32::new(0.0, 0.0); N_FFT];
        let inv_n = 1.0f32 / (N_FFT as f32);

        for f in 0..n_frames {
            // Fill positive frequencies 0..=1200
            for k in 0..N_BINS {
                let mag = stft_raw[k * n_frames + f].exp().clamp(0.0, 100.0);
                let phase = stft_raw[(N_BINS + k) * n_frames + f];
                let (sin_p, cos_p) = phase.sin_cos();
                buf[k] = Complex32::new(mag * cos_p, mag * sin_p);
            }
            // Hermitian conjugate symmetry for real IRFFT
            for k in 1..(N_BINS - 1) {
                buf[N_FFT - k] = buf[k].conj();
            }
            self.ifft.process(&mut buf);

            let start = f * HOP;
            for n in 0..N_FFT {
                let sample = buf[n].re * inv_n * self.hann_window[n];
                audio[start + n] += sample;
                env[start + n] += self.hann_sq[n];
            }
        }

        if out_len <= 2 * PAD {
            return Vec::new();
        }
        let mut trimmed = Vec::with_capacity(out_len - 2 * PAD);
        for i in PAD..(out_len - PAD) {
            let s = (audio[i] / env[i].max(1e-11)).clamp(-1.0, 1.0);
            trimmed.push(s);
        }
        trimmed
    }

    fn synthesize_chunk_48k(&self, chunk: &str, speaker_id: i64) -> Result<Vec<f32>, String> {
        let stressed = apply_stress_dict(chunk, &self.stress_dict);
        // Filter to valid Silero symbols (excluding pad/sos/eos)
        let mut seq: Vec<i64> = Vec::with_capacity(stressed.len() + 4);
        seq.push(2); // '|' sos_token
        let mut has_alpha = false;
        for ch in stressed.chars() {
            if ch == '_' || ch == '~' || ch == '|' {
                continue;
            }
            if let Some(&id) = self.symbol_to_id.get(&ch) {
                if (ch >= 'а' && ch <= 'я') || ch == 'ё' {
                    has_alpha = true;
                }
                seq.push(id);
            }
        }
        if !has_alpha {
            return Ok(Vec::new());
        }
        // Ensure ending punctuation for clean Silero prosody
        let last = *seq.last().unwrap_or(&2);
        if last != 7 && last != 3 && last != 10 {
            seq.push(7); // '.'
        }
        seq.push(1); // '~' eos_token
        let type_ids = vec![0i64; seq.len()];

        let (stft_raw, n_frames) = {
            let guard = self
                .ort
                .lock()
                .map_err(|_| "Silero ONNX mutex poisoned".to_string())?;
            guard.run_stft(&seq, speaker_id, &type_ids)?
        };
        Ok(self.istft_48k(&stft_raw, n_frames))
    }
}

/// Synthesize Russian text into 24 kHz mono 16-bit signed LE PCM bytes (for Telegram OGG/Opus & EDTalk).
pub fn synthesize_pcm24k(text: &str, speaker: &str) -> Result<Vec<u8>, String> {
    synthesize_pcm24k_lang(text, speaker, None)
}

pub fn synthesize_pcm24k_lang(text: &str, speaker: &str, lang_override: Option<&str>) -> Result<Vec<u8>, String> {
    if crate::supertonic_onnx::is_available() {
        match crate::supertonic_onnx::synthesize_pcm24k_lang(text, speaker, lang_override) {
            Ok(pcm) => return Ok(pcm),
            Err(e) => {
                warn!("[Supertonic 3 ONNX] synthesis failed ({}), falling back to Silero v5", e);
                if !silero_files_available() {
                    return Err(e);
                }
            }
        }
    }
    let eng = get_engine()?;
    let cleaned = expand_numbers_and_clean(text);
    let chunks = split_chunks(&cleaned, 200);
    if chunks.is_empty() {
        return Err("Пустой текст для синтеза".to_string());
    }
    let spk_id = speaker_to_id(speaker);
    let t0 = std::time::Instant::now();

    let mut all_48k: Vec<f32> = Vec::new();
    let pause_samples = 48000 / 6; // ~166 ms between sentences
    for (idx, chunk) in chunks.iter().enumerate() {
        match eng.synthesize_chunk_48k(chunk, spk_id) {
            Ok(mut audio) => {
                if !audio.is_empty() {
                    if idx > 0 && !all_48k.is_empty() {
                        all_48k.resize(all_48k.len() + pause_samples, 0.0);
                    }
                    all_48k.append(&mut audio);
                }
            }
            Err(e) => {
                warn!("[Silero ONNX] chunk {} failed: {}", idx, e);
                if all_48k.is_empty() {
                    return Err(e);
                }
            }
        }
    }
    if all_48k.len() < 400 {
        return Err("Silero ONNX вернул пустой аудиопоток".to_string());
    }

    // Decimate 48 kHz -> 24 kHz with 3-tap low-pass filter [0.25, 0.5, 0.25]
    let out_samples = all_48k.len() / 2;
    let mut pcm24k = Vec::with_capacity(out_samples * 2);
    for i in 0..out_samples {
        let idx = i * 2;
        let prev = if idx > 0 { all_48k[idx - 1] } else { all_48k[0] };
        let curr = all_48k[idx];
        let next = if idx + 1 < all_48k.len() {
            all_48k[idx + 1]
        } else {
            curr
        };
        let s = (0.25 * prev + 0.5 * curr + 0.25 * next).clamp(-1.0, 1.0);
        let q = (s * 32767.0).round() as i16;
        pcm24k.extend_from_slice(&q.to_le_bytes());
    }

    let ms = t0.elapsed().as_millis();
    info!(
        "[Silero ONNX] synthesized {:.2}s audio ({} bytes PCM24k, speaker={}) in {} ms",
        (out_samples as f32) / 24000.0,
        pcm24k.len(),
        speaker,
        ms
    );
    Ok(pcm24k)
}
