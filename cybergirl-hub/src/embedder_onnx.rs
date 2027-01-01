use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};
use tracing::{info, warn};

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

const ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64: i32 = 7;
const MAX_SEQ_LEN: usize = 128;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenizerKind {
    WordPiece,
    SentencePiece,
}

/// Lightweight pure-Rust loader for Hugging Face `tokenizer.json` (WordPiece or Unigram/SentencePiece).
pub struct SimpleTokenizer {
    vocab: HashMap<String, i64>,
    kind: TokenizerKind,
    cls_id: i64,
    sep_id: i64,
    unk_id: i64,
    lowercase: bool,
}

impl SimpleTokenizer {
    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(raw).map_err(|e| format!("tokenizer.json parse: {}", e))?;
        let mut vocab: HashMap<String, i64> = HashMap::new();
        let mut kind = TokenizerKind::WordPiece;

        if let Some(model) = v.get("model") {
            let mtype = model.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if mtype.eq_ignore_ascii_case("Unigram") || mtype.eq_ignore_ascii_case("BPE") {
                kind = TokenizerKind::SentencePiece;
            }
            if let Some(obj) = model.get("vocab").and_then(|x| x.as_object()) {
                for (tok, id_v) in obj {
                    if let Some(id) = id_v.as_i64() {
                        vocab.insert(tok.clone(), id);
                    }
                }
            } else if let Some(arr) = model.get("vocab").and_then(|x| x.as_array()) {
                kind = TokenizerKind::SentencePiece;
                for (idx, item) in arr.iter().enumerate() {
                    if let Some(tok) = item.as_array().and_then(|a| a.first()).and_then(|t| t.as_str()) {
                        vocab.insert(tok.to_string(), idx as i64);
                    }
                }
            }
        }
        if let Some(added) = v.get("added_tokens").and_then(|x| x.as_array()) {
            for item in added {
                if let (Some(content), Some(id)) = (
                    item.get("content").and_then(|c| c.as_str()),
                    item.get("id").and_then(|i| i.as_i64()),
                ) {
                    vocab.insert(content.to_string(), id);
                }
            }
        }
        if vocab.is_empty() {
            return Err("tokenizer.json has empty vocab".to_string());
        }
        if vocab.keys().any(|k| k.starts_with('\u{2581}')) {
            kind = TokenizerKind::SentencePiece;
        }
        let lowercase = v
            .get("normalizer")
            .and_then(|n| n.get("lowercase"))
            .and_then(|b| b.as_bool())
            .unwrap_or(false);

        let cls_id = vocab
            .get("<s>")
            .or_else(|| vocab.get("[CLS]"))
            .copied()
            .unwrap_or(0);
        let sep_id = vocab
            .get("</s>")
            .or_else(|| vocab.get("[SEP]"))
            .copied()
            .unwrap_or(2);
        let unk_id = vocab
            .get("<unk>")
            .or_else(|| vocab.get("[UNK]"))
            .copied()
            .unwrap_or(3);

        Ok(Self {
            vocab,
            kind,
            cls_id,
            sep_id,
            unk_id,
            lowercase,
        })
    }

    pub fn encode(&self, text: &str, max_len: usize) -> (Vec<i64>, Vec<i64>) {
        let mut ids = Vec::with_capacity(max_len.min(64));
        ids.push(self.cls_id);
        let cleaned = if self.lowercase {
            text.to_lowercase()
        } else {
            text.to_string()
        };

        for word in cleaned.split_whitespace() {
            if ids.len() + 1 >= max_len {
                break;
            }
            match self.kind {
                TokenizerKind::SentencePiece => {
                    let sp_word = format!("\u{2581}{}", word);
                    self.greedy_subword(&sp_word, "", &mut ids, max_len);
                }
                TokenizerKind::WordPiece => {
                    self.greedy_subword(word, "##", &mut ids, max_len);
                }
            }
        }
        ids.push(self.sep_id);
        let mask = vec![1i64; ids.len()];
        (ids, mask)
    }

    fn greedy_subword(&self, word: &str, cont_prefix: &str, out: &mut Vec<i64>, max_len: usize) {
        let chars: Vec<char> = word.chars().collect();
        let mut start = 0usize;
        let mut first = true;
        while start < chars.len() && out.len() + 1 < max_len {
            let mut matched = None;
            let mut end = chars.len();
            while end > start {
                let slice: String = chars[start..end].iter().collect();
                let cand = if first || cont_prefix.is_empty() {
                    slice
                } else {
                    format!("{}{}", cont_prefix, slice)
                };
                if let Some(&id) = self.vocab.get(&cand) {
                    matched = Some((id, end));
                    break;
                }
                end -= 1;
            }
            if let Some((id, next_start)) = matched {
                out.push(id);
                start = next_start;
                first = false;
            } else {
                out.push(self.unk_id);
                start += 1;
                first = false;
            }
        }
    }
}

struct OrtEmbedder {
    _lib: libloading::Library,
    api: *const *const c_void,
    env: *mut c_void,
    session: *mut c_void,
    mem_info: *mut c_void,
    tokenizer: SimpleTokenizer,
    model_name: String,
    use_e5_prefix: bool,
    uses_token_type_ids: bool,
    dim: usize,
}

unsafe impl Send for OrtEmbedder {}

impl Drop for OrtEmbedder {
    fn drop(&mut self) {
        unsafe {
            let rel_sess: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_SESSION);
            let rel_mem: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_MEMORY_INFO);
            let rel_env: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_ENV);
            if !self.session.is_null() {
                rel_sess(self.session);
            }
            if !self.mem_info.is_null() {
                rel_mem(self.mem_info);
            }
            if !self.env.is_null() {
                rel_env(self.env);
            }
        }
    }
}

impl OrtEmbedder {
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

    fn load(dll_path: &Path, model_path: &Path, tok_path: &Path) -> Result<Self, String> {
        let tok_raw = std::fs::read_to_string(tok_path)
            .map_err(|e| format!("read tokenizer.json: {}", e))?;
        let tokenizer = SimpleTokenizer::from_json_str(&tok_raw)?;

        unsafe {
            let lib = libloading::Library::new(dll_path)
                .map_err(|e| format!("load {}: {}", dll_path.display(), e))?;
            let get_base: libloading::Symbol<OrtGetApiBaseFn> = lib
                .get(b"OrtGetApiBase\0")
                .map_err(|e| format!("OrtGetApiBase missing: {}", e))?;
            let base = get_base();
            if base.is_null() {
                return Err("OrtGetApiBase returned null".to_string());
            }
            let mut api = ((*base).get_api)(20);
            if api.is_null() {
                for v in [19u32, 18, 17, 16, 15] {
                    api = ((*base).get_api)(v);
                    if !api.is_null() {
                        break;
                    }
                }
            }
            if api.is_null() {
                return Err("OrtApi unavailable".to_string());
            }

            let mut dummy = Self {
                _lib: lib,
                api,
                env: std::ptr::null_mut(),
                session: std::ptr::null_mut(),
                mem_info: std::ptr::null_mut(),
                tokenizer,
                model_name: model_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("embedder.onnx")
                    .to_string(),
                use_e5_prefix: model_path
                    .to_string_lossy()
                    .to_lowercase()
                    .contains("e5"),
                uses_token_type_ids: false,
                dim: 0,
            };

            let create_env: unsafe extern "system" fn(c_int, *const c_char, *mut *mut c_void) -> *mut c_void =
                dummy.slot(SLOT_CREATE_ENV);
            let env_name = CString::new("sophia_embedder").unwrap();
            let st = create_env(3, env_name.as_ptr(), &mut dummy.env);
            dummy.check_status(st, "CreateEnv")?;

            let create_opts: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void =
                dummy.slot(SLOT_CREATE_SESSION_OPTIONS);
            let set_opt: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void =
                dummy.slot(SLOT_SET_GRAPH_OPT_LEVEL);
            let set_intra: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void =
                dummy.slot(SLOT_SET_INTRA_OP_THREADS);
            let set_inter: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void =
                dummy.slot(SLOT_SET_INTER_OP_THREADS);
            let rel_opts: unsafe extern "system" fn(*mut c_void) =
                dummy.slot(SLOT_RELEASE_SESSION_OPTIONS);

            let mut opts: *mut c_void = std::ptr::null_mut();
            dummy.check_status(create_opts(&mut opts), "CreateSessionOptions")?;
            let _ = set_opt(opts, 99);
            let _ = set_intra(opts, 2);
            let _ = set_inter(opts, 1);

            let create_sess: unsafe extern "system" fn(
                *const c_void,
                *const OrtChar,
                *const c_void,
                *mut *mut c_void,
            ) -> *mut c_void = dummy.slot(SLOT_CREATE_SESSION);

            #[cfg(windows)]
            let path_buf: Vec<u16> = model_path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            #[cfg(not(windows))]
            let path_cstr = CString::new(model_path.to_string_lossy().as_bytes())
                .map_err(|e| format!("invalid model path: {}", e))?;

            #[cfg(windows)]
            let st_s = create_sess(dummy.env, path_buf.as_ptr(), opts, &mut dummy.session);
            #[cfg(not(windows))]
            let st_s = create_sess(dummy.env, path_cstr.as_ptr(), opts, &mut dummy.session);
            rel_opts(opts);
            dummy.check_status(st_s, "CreateSession")?;

            let create_mem: unsafe extern "system" fn(c_int, c_int, *mut *mut c_void) -> *mut c_void =
                dummy.slot(SLOT_CREATE_CPU_MEMORY_INFO);
            let st_mem = create_mem(1, 0, &mut dummy.mem_info);
            dummy.check_status(st_mem, "CreateCpuMemoryInfo")?;

            // Warm probe: detect whether model expects token_type_ids and measure output dim
            match dummy.run_embed("test", false) {
                Ok(v) => {
                    dummy.dim = v.len();
                }
                Err(_) => {
                    dummy.uses_token_type_ids = true;
                    let v = dummy.run_embed("test", false)?;
                    dummy.dim = v.len();
                }
            }
            info!(
                "[Embedder ONNX] Loaded {} (dim={}, e5_prefix={}, token_type_ids={})",
                dummy.model_name, dummy.dim, dummy.use_e5_prefix, dummy.uses_token_type_ids
            );
            Ok(dummy)
        }
    }

    fn run_embed(&self, text: &str, is_query: bool) -> Result<Vec<f32>, String> {
        let prefixed = if self.use_e5_prefix {
            if is_query {
                format!("query: {}", text)
            } else {
                format!("passage: {}", text)
            }
        } else {
            text.to_string()
        };
        let (ids, mask) = self.tokenizer.encode(&prefixed, MAX_SEQ_LEN);
        let seq_len = ids.len();
        let shape: [i64; 2] = [1, seq_len as i64];
        let byte_len = seq_len * std::mem::size_of::<i64>();
        let token_types = vec![0i64; seq_len];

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
            let get_shape: unsafe extern "system" fn(*const c_void, *mut *mut c_void) -> *mut c_void =
                self.slot(SLOT_GET_TENSOR_TYPE_AND_SHAPE);
            let get_dim_cnt: unsafe extern "system" fn(*const c_void, *mut usize) -> *mut c_void =
                self.slot(SLOT_GET_DIMENSIONS_COUNT);
            let get_dims: unsafe extern "system" fn(*const c_void, *mut i64, usize) -> *mut c_void =
                self.slot(SLOT_GET_DIMENSIONS);
            let get_data: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> *mut c_void =
                self.slot(SLOT_GET_TENSOR_MUTABLE_DATA);
            let rel_val: unsafe extern "system" fn(*mut c_void) = self.slot(SLOT_RELEASE_VALUE);
            let rel_info: unsafe extern "system" fn(*mut c_void) =
                self.slot(SLOT_RELEASE_TENSOR_TYPE_AND_SHAPE_INFO);

            let mut t_ids: *mut c_void = std::ptr::null_mut();
            let mut t_mask: *mut c_void = std::ptr::null_mut();
            let mut t_types: *mut c_void = std::ptr::null_mut();

            self.check_status(
                create_tensor(
                    self.mem_info,
                    ids.as_ptr() as *mut c_void,
                    byte_len,
                    shape.as_ptr(),
                    shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut t_ids,
                ),
                "CreateTensor(input_ids)",
            )?;
            self.check_status(
                create_tensor(
                    self.mem_info,
                    mask.as_ptr() as *mut c_void,
                    byte_len,
                    shape.as_ptr(),
                    shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut t_mask,
                ),
                "CreateTensor(attention_mask)",
            )?;

            let in_ids = CString::new("input_ids").unwrap();
            let in_mask = CString::new("attention_mask").unwrap();
            let in_types = CString::new("token_type_ids").unwrap();
            let out_name = CString::new("last_hidden_state").unwrap();

            let mut in_names = vec![in_ids.as_ptr(), in_mask.as_ptr()];
            let mut in_vals: Vec<*const c_void> = vec![t_ids, t_mask];
            if self.uses_token_type_ids {
                self.check_status(
                    create_tensor(
                        self.mem_info,
                        token_types.as_ptr() as *mut c_void,
                        byte_len,
                        shape.as_ptr(),
                        shape.len(),
                        ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                        &mut t_types,
                    ),
                    "CreateTensor(token_type_ids)",
                )?;
                in_names.push(in_types.as_ptr());
                in_vals.push(t_types);
            }

            let out_names = [out_name.as_ptr()];
            let mut out_val: *mut c_void = std::ptr::null_mut();

            let run_res = self.check_status(
                run_fn(
                    self.session,
                    std::ptr::null(),
                    in_names.as_ptr(),
                    in_vals.as_ptr(),
                    in_names.len(),
                    out_names.as_ptr(),
                    1,
                    &mut out_val,
                ),
                "Run(embedder)",
            );

            rel_val(t_ids);
            rel_val(t_mask);
            if !t_types.is_null() {
                rel_val(t_types);
            }
            run_res?;

            let mut info_ptr: *mut c_void = std::ptr::null_mut();
            self.check_status(get_shape(out_val, &mut info_ptr), "GetTensorTypeAndShape")?;
            let mut ndims = 0usize;
            let _ = get_dim_cnt(info_ptr, &mut ndims);
            let mut dims = vec![0i64; ndims];
            let _ = get_dims(info_ptr, dims.as_mut_ptr(), ndims);
            rel_info(info_ptr);

            let mut data_ptr: *mut c_void = std::ptr::null_mut();
            self.check_status(get_data(out_val, &mut data_ptr), "GetTensorMutableData")?;

            let result = if ndims == 3 && dims[0] == 1 && dims[1] > 0 && dims[2] > 0 {
                let s = dims[1] as usize;
                let h = dims[2] as usize;
                let slice = std::slice::from_raw_parts(data_ptr as *const f32, s * h);
                mean_pool_l2(slice, &mask, h)
            } else if ndims == 2 && dims[0] == 1 && dims[1] > 0 {
                let h = dims[1] as usize;
                let slice = std::slice::from_raw_parts(data_ptr as *const f32, h);
                l2_normalize(slice)
            } else {
                rel_val(out_val);
                return Err(format!("Unexpected embedder output shape: {:?}", dims));
            };

            rel_val(out_val);
            Ok(result)
        }
    }
}

pub fn mean_pool_l2(hidden: &[f32], mask: &[i64], dim: usize) -> Vec<f32> {
    if dim == 0 || hidden.len() < dim {
        return Vec::new();
    }
    let seq = (hidden.len() / dim).min(mask.len());
    let mut pooled = vec![0.0_f32; dim];
    let mut weight_sum = 0.0_f32;
    for t in 0..seq {
        if mask[t] > 0 {
            let row = &hidden[t * dim..(t + 1) * dim];
            for d in 0..dim {
                pooled[d] += row[d];
            }
            weight_sum += 1.0;
        }
    }
    if weight_sum > 0.0 {
        for v in &mut pooled {
            *v /= weight_sum;
        }
    }
    l2_normalize(&pooled)
}

pub fn l2_normalize(v: &[f32]) -> Vec<f32> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm < 1e-8 {
        return v.to_vec();
    }
    v.iter().map(|x| x / norm).collect()
}

fn find_onnxruntime_lib() -> Option<PathBuf> {
    let names = ["libonnxruntime.so", "libonnxruntime.so.1", "onnxruntime.dll"];
    let mut dirs = Vec::new();
    if let Ok(env_dir) = std::env::var("ORT_LIB_DIR") {
        dirs.push(PathBuf::from(env_dir));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.to_path_buf());
        }
    }
    dirs.push(crate::config::data_dir());
    dirs.push(crate::config::data_dir().join("models"));
    for d in &dirs {
        for n in &names {
            let cand = d.join(n);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for n in &names {
        let cand = PathBuf::from(n);
        if unsafe { libloading::Library::new(&cand) }.is_ok() {
            return Some(cand);
        }
    }
    None
}

pub fn embedder_dir() -> PathBuf {
    crate::config::data_dir().join("models").join("embedder")
}

fn find_embedder_files() -> Option<(PathBuf, PathBuf)> {
    let dir = embedder_dir();
    let tok = dir.join("tokenizer.json");
    if !tok.is_file() {
        return None;
    }
    for name in [
        "model_quantized.onnx",
        "model_int8.onnx",
        "model_q4.onnx",
        "model.onnx",
    ] {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some((cand, tok));
        }
    }
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("onnx") {
                return Some((p, tok));
            }
        }
    }
    None
}

static EMBEDDER_STATE: OnceLock<Mutex<Option<OrtEmbedder>>> = OnceLock::new();
static EMBEDDER_TRIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn ensure_loaded() -> &'static Mutex<Option<OrtEmbedder>> {
    let cell = EMBEDDER_STATE.get_or_init(|| Mutex::new(None));
    if !EMBEDDER_TRIED.swap(true, std::sync::atomic::Ordering::AcqRel) {
        if let (Some(dll), Some((model, tok))) = (find_onnxruntime_lib(), find_embedder_files()) {
            match OrtEmbedder::load(&dll, &model, &tok) {
                Ok(emb) => {
                    if let Ok(mut g) = cell.lock() {
                        *g = Some(emb);
                    }
                }
                Err(e) => {
                    warn!("[Embedder ONNX] Init failed (falling back to built-in 128d): {}", e);
                }
            }
        }
    }
    cell
}

/// Computes a neural ONNX embedding if an ONNX model is installed in `models/embedder/`.
/// Returns `None` if no ONNX embedder is installed (callers fall back to 128d semantic vector).
pub fn embed_text(text: &str, is_query: bool) -> Option<Vec<f32>> {
    let cell = ensure_loaded();
    let guard = cell.lock().ok()?;
    let emb = guard.as_ref()?;
    emb.run_embed(text, is_query).ok()
}

pub fn active_dim() -> usize {
    let cell = ensure_loaded();
    if let Ok(guard) = cell.lock() {
        if let Some(emb) = guard.as_ref() {
            return emb.dim;
        }
    }
    128
}

pub fn status_json() -> Value {
    let cell = ensure_loaded();
    let dir = embedder_dir();
    if let Ok(guard) = cell.lock() {
        if let Some(emb) = guard.as_ref() {
            return json!({
                "backend": "onnx_neural",
                "model": emb.model_name,
                "dim": emb.dim,
                "e5_prefix": emb.use_e5_prefix,
                "dir": dir.to_string_lossy(),
            });
        }
    }
    json!({
        "backend": "builtin_128d_semantic",
        "model": "pure-rust-128d-cluster-stem",
        "dim": 128,
        "dir": dir.to_string_lossy(),
        "hint": "Положи model_quantized.onnx + tokenizer.json (например multilingual-e5-small) в models/embedder/ для 384d нейроэмбеддингов",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wordpiece_and_sentencepiece_tokenizers_encode_cleanly() {
        let wp_json = r###"{
            "normalizer": {"lowercase": true},
            "model": {
                "type": "WordPiece",
                "vocab": {"[CLS]": 101, "[SEP]": 102, "[UNK]": 100, "привет": 500, "мир": 501, "##а": 502}
            }
        }"###;
        let wp = SimpleTokenizer::from_json_str(wp_json).unwrap();
        let (ids, mask) = wp.encode("Привет мира", 16);
        assert_eq!(ids, vec![101, 500, 501, 502, 102]);
        assert_eq!(mask, vec![1, 1, 1, 1, 1]);

        let sp_json = r#"{
            "model": {
                "type": "Unigram",
                "vocab": [["<s>", 0.0], ["</s>", 0.0], ["<unk>", 0.0], ["▁София", -1.0], ["▁память", -1.0]]
            }
        }"#;
        let sp = SimpleTokenizer::from_json_str(sp_json).unwrap();
        let (ids2, _) = sp.encode("София память", 16);
        assert_eq!(ids2, vec![0, 3, 4, 1]);
    }

    #[test]
    fn mean_pool_l2_respects_attention_mask() {
        let hidden = vec![1.0, 0.0, 3.0, 0.0, 100.0, 100.0];
        let mask = vec![1, 1, 0];
        let out = mean_pool_l2(&hidden, &mask, 2);
        assert!((out[0] - 1.0).abs() < 1e-5);
        assert!(out[1].abs() < 1e-5);
    }
}
