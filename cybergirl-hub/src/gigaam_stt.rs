use rustfft::{num_complex::Complex32, FftPlanner};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tracing::info;

const ORT_API_VERSION: u32 = 20;
const ORT_LOGGING_LEVEL_WARNING: c_int = 2;
const ORT_ENABLE_ALL: c_int = 99;
const ORT_ARENA_ALLOCATOR: c_int = 1;
const ORT_MEM_TYPE_DEFAULT: c_int = 0;
const ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT: c_int = 1;
const ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64: c_int = 7;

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

static FBANKS_BYTES: &[u8] = include_bytes!("gigaam_v2_fbanks.bin");
const GIGAAM_VOCAB: [char; 33] = [
    ' ', 'а', 'б', 'в', 'г', 'д', 'е', 'ж', 'з', 'и', 'й', 'к', 'л', 'м', 'н', 'о', 'п', 'р', 'с',
    'т', 'у', 'ф', 'х', 'ц', 'ч', 'ш', 'щ', 'ъ', 'ы', 'ь', 'э', 'ю', 'я',
];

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

struct OrtSttRaw {
    _lib: libloading::Library,
    api: *const *const c_void,
    env: *mut c_void,
    session: *mut c_void,
    mem_info: *mut c_void,
    model_path: String,
    ort_version: String,
}

unsafe impl Send for OrtSttRaw {}

impl OrtSttRaw {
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
                ort_version,
            };

            let create_env: unsafe extern "system" fn(
                c_int,
                *const c_char,
                *mut *mut c_void,
            ) -> *mut c_void = raw.slot(SLOT_CREATE_ENV);
            let log_id = CString::new("gigaam_v2_stt").unwrap();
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

    /// Runs GigaAM v2 CTC ONNX: features [1, 64, n_frames], feature_lengths [1] -> log_probs [1, T_out, V].
    fn run_ctc(&self, features: &[f32], n_frames: usize) -> Result<(Vec<f32>, usize, usize), String> {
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

            let feat_shape = [1i64, 64i64, n_frames as i64];
            let mut feat_val: *mut c_void = std::ptr::null_mut();
            let st = create_tensor(
                self.mem_info,
                features.as_ptr() as *mut c_void,
                features.len() * std::mem::size_of::<f32>(),
                feat_shape.as_ptr(),
                feat_shape.len(),
                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                &mut feat_val,
            );
            self.check_status(st, "CreateTensor(features)")?;

            let len_buf = [n_frames as i64];
            let len_shape = [1i64];
            let mut len_val: *mut c_void = std::ptr::null_mut();
            let st = create_tensor(
                self.mem_info,
                len_buf.as_ptr() as *mut c_void,
                std::mem::size_of::<i64>(),
                len_shape.as_ptr(),
                len_shape.len(),
                ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                &mut len_val,
            );
            if let Err(e) = self.check_status(st, "CreateTensor(feature_lengths)") {
                rel_val(feat_val);
                return Err(e);
            }

            let in_names = [
                b"features\0".as_ptr() as *const c_char,
                b"feature_lengths\0".as_ptr() as *const c_char,
            ];
            let in_vals = [feat_val as *const c_void, len_val as *const c_void];
            let out_names = [b"log_probs\0".as_ptr() as *const c_char];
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
            rel_val(feat_val);
            rel_val(len_val);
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

            if dims.len() != 3 || dims[1] <= 0 || dims[2] <= 0 {
                rel_val(out_val);
                return Err(format!("Unexpected log_probs shape: {:?}", dims));
            }
            let t_out = dims[1] as usize;
            let vocab_sz = dims[2] as usize;
            let total = t_out * vocab_sz;

            let mut data_ptr: *mut c_void = std::ptr::null_mut();
            let st = get_data(out_val, &mut data_ptr);
            if let Err(e) = self.check_status(st, "GetTensorMutableData") {
                rel_val(out_val);
                return Err(e);
            }
            let out_vec = std::slice::from_raw_parts(data_ptr as *const f32, total).to_vec();
            rel_val(out_val);
            Ok((out_vec, t_out, vocab_sz))
        }
    }
}

impl Drop for OrtSttRaw {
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

struct GigaAmEngine {
    ort: Mutex<OrtSttRaw>,
    fft: Arc<dyn rustfft::Fft<f32>>,
    hann_window: Vec<f32>,
    fbanks: Vec<f32>, // 201 * 64 row-major
    model_path: String,
    ort_version: String,
}

static STT_ENGINE: OnceLock<Result<GigaAmEngine, String>> = OnceLock::new();

fn search_dirs() -> Vec<PathBuf> {
    let data = crate::config::data_dir();
    let mut dirs = vec![data.clone(), data.join("models"), data.join("stt")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.to_path_buf());
            dirs.push(p.join("models"));
            dirs.push(p.join("stt"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.clone());
        dirs.push(cwd.join("models"));
        dirs.push(cwd.join("stt"));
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

fn find_model() -> Option<PathBuf> {
    find_file(&[
        "v2_ctc.int8.onnx",
        "gigaam_v2_ctc.int8.onnx",
        "v2_ctc.onnx",
        "gigaam_v2_ctc.onnx",
    ])
}

fn find_dll() -> Option<PathBuf> {
    #[cfg(windows)]
    let names = ["onnxruntime.dll"];
    #[cfg(not(windows))]
    let names = ["libonnxruntime.so", "libonnxruntime.so.1"];
    find_file(&names)
}

pub fn is_available() -> bool {
    find_model().is_some() && find_dll().is_some()
}

fn init_engine() -> Result<GigaAmEngine, String> {
    let model_path = find_model().ok_or_else(|| {
        "Файл v2_ctc.int8.onnx не найден рядом с cybergirl-hub.exe".to_string()
    })?;
    let dll_path = find_dll().ok_or_else(|| {
        "Библиотека onnxruntime.dll не найдена рядом с cybergirl-hub.exe".to_string()
    })?;

    let ort = OrtSttRaw::load(&dll_path, &model_path)?;
    let model_path_str = ort.model_path.clone();
    let ort_version = ort.ort_version.clone();

    let n_fft = 400usize;
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n_fft);
    let mut hann_window = Vec::with_capacity(n_fft);
    for n in 0..n_fft {
        let w = (0.5 - 0.5 * (2.0 * std::f64::consts::PI * (n as f64) / (n_fft as f64)).cos()) as f32;
        hann_window.push(w);
    }

    let mut fbanks = Vec::with_capacity(201 * 64);
    for chunk in FBANKS_BYTES.chunks_exact(4) {
        fbanks.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }

    info!(
        "[GigaAM STT] READY: {} (ORT {})",
        model_path_str, ort_version
    );

    Ok(GigaAmEngine {
        ort: Mutex::new(ort),
        fft,
        hann_window,
        fbanks,
        model_path: model_path_str,
        ort_version,
    })
}

fn get_engine() -> Result<&'static GigaAmEngine, String> {
    match STT_ENGINE.get_or_init(init_engine) {
        Ok(e) => Ok(e),
        Err(e) => Err(e.clone()),
    }
}

pub fn health_json() -> serde_json::Value {
    match get_engine() {
        Ok(eng) => serde_json::json!({
            "ok": true,
            "mode": "gigaam-v2-onnx",
            "model": eng.model_path,
            "ort_version": eng.ort_version
        }),
        Err(e) => serde_json::json!({
            "ok": false,
            "mode": "gigaam-v2-onnx",
            "error": e
        }),
    }
}

/// Transcribes 16 kHz mono s16le PCM bytes into Russian text using GigaAM v2 CTC INT8 ONNX on CPU.
pub fn transcribe_pcm16k(pcm16k: &[u8]) -> Result<String, String> {
    let eng = get_engine()?;
    let n_samples = pcm16k.len() / 2;
    if n_samples < 1600 {
        return Ok(String::new());
    }
    let t0 = std::time::Instant::now();

    let mut wav = Vec::with_capacity(n_samples);
    for ch in pcm16k.chunks_exact(2) {
        let s = i16::from_le_bytes([ch[0], ch[1]]) as f32 / 32768.0;
        wav.push(s);
    }

    // Reflect-pad by 200 samples on both sides (exact gigaam_v2 preprocessor)
    const N_FFT: usize = 400;
    const HOP: usize = 160;
    const PAD: usize = 200;
    const N_BINS: usize = 201;
    const N_MELS: usize = 64;

    let mut padded = Vec::with_capacity(n_samples + 2 * PAD);
    for i in (1..=PAD).rev() {
        let idx = i.min(n_samples - 1);
        padded.push(wav[idx]);
    }
    padded.extend_from_slice(&wav);
    for i in 1..=PAD {
        let idx = n_samples.saturating_sub(1 + i);
        padded.push(wav[idx]);
    }

    let n_frames = (padded.len() - N_FFT) / HOP + 1;
    if n_frames == 0 {
        return Ok(String::new());
    }

    // features layout: [1, 64, n_frames]
    let mut features = vec![0.0f32; N_MELS * n_frames];
    let mut buf = vec![Complex32::new(0.0, 0.0); N_FFT];
    let mut power = [0.0f32; N_BINS];

    for f in 0..n_frames {
        let start = f * HOP;
        for n in 0..N_FFT {
            buf[n] = Complex32::new(padded[start + n] * eng.hann_window[n], 0.0);
        }
        eng.fft.process(&mut buf);
        for k in 0..N_BINS {
            power[k] = buf[k].re * buf[k].re + buf[k].im * buf[k].im;
        }
        for m in 0..N_MELS {
            let mut sum = 0.0f32;
            for k in 0..N_BINS {
                sum += power[k] * eng.fbanks[k * N_MELS + m];
            }
            features[m * n_frames + f] = sum.clamp(1e-9, 1e9).ln();
        }
    }

    let (log_probs, t_out, vocab_sz) = {
        let guard = eng
            .ort
            .lock()
            .map_err(|_| "GigaAM STT mutex poisoned".to_string())?;
        guard.run_ctc(&features, n_frames)?
    };

    // Greedy CTC decoding (blank = 33)
    let mut text = String::new();
    let mut prev: usize = usize::MAX;
    for t in 0..t_out {
        let row = &log_probs[t * vocab_sz..(t + 1) * vocab_sz];
        let mut best_id = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        for (i, &v) in row.iter().enumerate() {
            if v > best_val {
                best_val = v;
                best_id = i;
            }
        }
        if best_id != prev && best_id < GIGAAM_VOCAB.len() {
            text.push(GIGAAM_VOCAB[best_id]);
        }
        prev = best_id;
    }

    let cleaned = text.trim().to_string();
    let ms = t0.elapsed().as_millis();
    info!(
        "[GigaAM STT] {:.2}s audio -> '{}' ({} ms)",
        (n_samples as f32) / 16000.0,
        cleaned,
        ms
    );
    Ok(cleaned)
}
