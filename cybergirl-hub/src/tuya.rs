use chrono::{Datelike, Local, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::config::AppConfig;
use crate::state::AppState;

// ─── Pure-Rust RFC 6234 SHA-256 & RFC 2104 HMAC-SHA256 (zero external crates) ───

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_raw(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K256[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn to_hex(bytes: &[u8], upper: bool) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        if upper {
            s.push_str(&format!("{:02X}", b));
        } else {
            s.push_str(&format!("{:02x}", b));
        }
    }
    s
}

fn sha256_hex_lower(data: &[u8]) -> String {
    to_hex(&sha256_raw(data), false)
}

pub(crate) fn hmac_sha256_raw(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let kh = sha256_raw(key);
        k_block[..32].copy_from_slice(&kh);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut o_pad = [0x5cu8; 64];
    let mut i_pad = [0x36u8; 64];
    for i in 0..64 {
        o_pad[i] ^= k_block[i];
        i_pad[i] ^= k_block[i];
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    inner.extend_from_slice(&i_pad);
    inner.extend_from_slice(data);
    let inner_hash = sha256_raw(&inner);

    let mut outer = Vec::with_capacity(64 + 32);
    outer.extend_from_slice(&o_pad);
    outer.extend_from_slice(&inner_hash);
    sha256_raw(&outer)
}

fn hmac_sha256_hex_upper(key: &[u8], data: &[u8]) -> String {
    to_hex(&hmac_sha256_raw(key, data), true)
}

// ─── Data Structures ───

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TuyaDevice {
    pub id: String,
    pub name: String,
    pub category: String,
    pub online: bool,
    pub switch_code: String,
    pub is_on: Option<bool>,
    #[serde(default)]
    pub switch_codes: Vec<String>,
    #[serde(default)]
    pub local_key: String,
    #[serde(default)]
    pub ip: String,
    #[serde(default)]
    pub protocol_version: String,
    #[serde(default)]
    pub lan_ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TuyaScheduleRule {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    #[serde(default)]
    pub dp_code: String,
    pub time_hhmm: String, // "HH:MM"
    pub target_on: bool,
    #[serde(default)]
    pub days: Vec<u8>, // 1=Mon .. 7=Sun; empty = every day
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub strict_hold: bool,
    #[serde(default)]
    pub last_applied_date: String, // "YYYY-MM-DD"
    #[serde(default)]
    pub last_status: String,
}

fn default_true() -> bool {
    true
}

fn default_min_pct() -> u8 { 40 }
fn default_max_pct() -> u8 { 80 }
fn default_max_temp_c() -> f32 { 43.0 }

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeTelemetry {
    #[serde(default)]
    pub device_model: String,
    #[serde(default)]
    pub battery_pct: i32,
    #[serde(default)]
    pub battery_charging: bool,
    #[serde(default)]
    pub battery_temp_c: f32,
    #[serde(default)]
    pub battery_voltage_mv: i32,
    #[serde(default)]
    pub battery_current_ma: i32,
    #[serde(default)]
    pub cpu_temp_c: f32,
    #[serde(default)]
    pub thermal_status: String,
    #[serde(default)]
    pub ram_avail_mb: i64,
    #[serde(default)]
    pub ram_total_mb: i64,
    #[serde(default)]
    pub ram_used_pct: f32,
    #[serde(default)]
    pub storage_free_gb: f32,
    #[serde(default)]
    pub wifi_rssi_dbm: i32,
    #[serde(default)]
    pub llm_alive: bool,
    #[serde(default)]
    pub llm_latency_ms: i64,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TuyaCycleRule {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    #[serde(default)]
    pub dp_code: String,
    pub on_mins: u32,
    pub off_mins: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub phase_on: bool,
    #[serde(default)]
    pub phase_started_unix: i64,
    #[serde(default)]
    pub last_applied_phase: Option<bool>,
    #[serde(default)]
    pub last_status: String,
    /// Optional AI Node Monitor URL (e.g. http://192.168.1.83:8790/metrics).
    /// When set, switches by real battery % hysteresis (min_pct..max_pct) + overheat protection.
    #[serde(default)]
    pub monitor_url: String,
    #[serde(default = "default_min_pct")]
    pub min_pct: u8,
    #[serde(default = "default_max_pct")]
    pub max_pct: u8,
    #[serde(default = "default_max_temp_c")]
    pub max_temp_c: f32,
    #[serde(default)]
    pub last_telemetry: Option<NodeTelemetry>,
}

/// Pure hysteresis decision for Battery Guard mode:
/// Returns Some((target_on, reason)) when phase should change, or None to hold current phase.
pub fn decide_battery_guard(
    current_on: bool,
    pct: i32,
    temp_c: f32,
    min_pct: u8,
    max_pct: u8,
    max_temp_c: f32,
) -> Option<(bool, String)> {
    if temp_c >= max_temp_c && max_temp_c > 0.0 {
        if current_on {
            return Some((false, format!("🔥 Перегрев АКБ {:.1}°C >= {:.0}°C → ВЫКЛ", temp_c, max_temp_c)));
        }
        return None;
    }
    if pct >= 0 && pct <= (min_pct as i32) && !current_on {
        return Some((true, format!("🔋 Заряд {}% <= {}% → ВКЛ", pct, min_pct)));
    }
    if pct >= (max_pct as i32) && current_on {
        return Some((false, format!("🔋 Заряд {}% >= {}% → ВЫКЛ", pct, max_pct)));
    }
    None
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TuyaScheduleStore {
    #[serde(default)]
    pub rules: Vec<TuyaScheduleRule>,
    #[serde(default)]
    pub cycles: Vec<TuyaCycleRule>,
}

impl TuyaScheduleStore {
    pub fn store_path() -> PathBuf {
        crate::config::data_dir().join("tuya_schedules.json")
    }

    pub fn load() -> Self {
        let p = Self::store_path();
        if let Ok(txt) = std::fs::read_to_string(&p) {
            if let Ok(s) = serde_json::from_str::<Self>(&txt) {
                return s;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let p = Self::store_path();
        let txt = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::state::atomic_write_json(&p, &txt).map_err(|e| format!("Failed writing {}: {}", p.display(), e))
    }
}

#[derive(Default)]
struct TokenCache {
    access_id: String,
    region: String,
    token: String,
    expires_at_ms: i64,
}

static TOKEN_CACHE: std::sync::OnceLock<Mutex<TokenCache>> = std::sync::OnceLock::new();

fn token_cache() -> &'static Mutex<TokenCache> {
    TOKEN_CACHE.get_or_init(|| Mutex::new(TokenCache::default()))
}

pub fn region_base_url(region: &str) -> &'static str {
    match region.trim().to_lowercase().as_str() {
        "us" | "usa" | "america" => "https://openapi.tuyaus.com",
        "cn" | "china" => "https://openapi.tuyacn.com",
        "in" | "india" => "https://openapi.tuyain.com",
        _ => "https://openapi.tuyaeu.com", // Central Europe (default for Ukraine)
    }
}

fn build_http_client() -> reqwest::Client {
    static TUYA_HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    TUYA_HTTP
        .get_or_init(|| {
            reqwest::Client::builder()
                .pool_max_idle_per_host(4)
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
        .clone()
}

#[derive(Default)]
struct TuyaDeviceCache {
    access_id: String,
    fetched_unix: i64,
    devices: Vec<TuyaDevice>,
}

fn device_cache() -> &'static Mutex<TuyaDeviceCache> {
    static CACHE: std::sync::OnceLock<Mutex<TuyaDeviceCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(TuyaDeviceCache::default()))
}

async fn probe_local_entries(entries: Vec<crate::tuya_local::TuyaLocalEntry>) -> Vec<TuyaDevice> {
    let futs = entries.into_iter().map(|entry| async move {
        if entry.has_lan_creds() {
            let dp_id = entry.effective_dp_id("");
            match crate::tuya_local::lan_query_dps(&entry).await {
                Ok(dps) => {
                    let is_on = crate::tuya_local::pick_bool_from_dps(&dps, &dp_id);
                    crate::tuya_local::update_local_last_state(&entry.id, is_on).await;
                    entry.to_tuya_device(true, is_on)
                }
                Err(_) => entry.to_tuya_device(false, entry.last_is_on),
            }
        } else {
            entry.to_tuya_device(entry.last_online, entry.last_is_on)
        }
    });
    let mut out: Vec<TuyaDevice> = futures_util::future::join_all(futs).await;
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Explicit Cloud sync: fetches devices + `local_key`s from Tuya Cloud and saves them to `tuya_local_devices.json`.
pub async fn sync_cloud_devices(cfg: &AppConfig) -> Result<Vec<TuyaDevice>, String> {
    let cloud = list_devices_cloud(cfg).await?;
    clear_tuya_quota_cooldown();
    crate::tuya_local::merge_cloud_devices(&cloud).await;
    let entries = crate::tuya_local::get_all_local_entries().await;
    Ok(probe_local_entries(entries).await)
}

/// Local-first device list: reads `tuya_local_devices.json` and probes LAN TCP 6668 (ZERO Cloud calls).
/// Only touches Tuya Cloud if the local store is completely empty and Cloud keys are configured.
pub async fn list_devices_local_first(cfg: &AppConfig) -> Result<Vec<TuyaDevice>, String> {
    let entries = crate::tuya_local::get_all_local_entries().await;
    if entries.is_empty()
        && !cfg.tuya_access_id.trim().is_empty()
        && !cfg.tuya_access_secret.trim().is_empty()
        && tuya_quota_cooldown_remaining(chrono::Utc::now().timestamp()) == 0
    {
        return sync_cloud_devices(cfg).await;
    }
    // v53.243: Actively wake up silent v3.5 devices (e.g. Tuya Smart USB Switch) via UDP/7000 REQ_DEVINFO
    crate::tuya_local::trigger_udp_7000_solicitation().await;
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    let refreshed = crate::tuya_local::get_all_local_entries().await;
    Ok(probe_local_entries(refreshed).await)
}

pub async fn list_devices_cached(cfg: &AppConfig, force_refresh: bool) -> Result<Vec<TuyaDevice>, String> {
    if force_refresh {
        return sync_cloud_devices(cfg).await;
    }
    let local = crate::tuya_local::get_all_local_entries().await;
    if !local.is_empty() {
        return list_devices_local_first(cfg).await;
    }
    const TTL_SECS: i64 = 300;
    let now = chrono::Utc::now().timestamp();
    let cid = cfg.tuya_access_id.trim();
    {
        let c = device_cache().lock().await;
        if !c.devices.is_empty() && c.access_id == cid && (now - c.fetched_unix) < TTL_SECS {
            return Ok(c.devices.clone());
        }
    }
    let fresh = sync_cloud_devices(cfg).await?;
    {
        let mut c = device_cache().lock().await;
        c.access_id = cid.to_string();
        c.fetched_unix = now;
        c.devices = fresh.clone();
    }
    Ok(fresh)
}

/// Convert RGB (0..255) into Tuya `colour_data_v2` HSV JSON (`h`: 0..360, `s`: 0..1000, `v`: 10..1000).
pub fn rgb_to_tuya_hsv(r: u8, g: u8, b: u8) -> (u16, u16, u16) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let d = max - min;
    let h = if d <= 1e-6 {
        0.0
    } else if (max - rf).abs() <= 1e-6 {
        60.0 * (((gf - bf) / d) % 6.0)
    } else if (max - gf).abs() <= 1e-6 {
        60.0 * (((bf - rf) / d) + 2.0)
    } else {
        60.0 * (((rf - gf) / d) + 4.0)
    };
    let h_u16 = ((h + 360.0) % 360.0).round() as u16;
    let s_u16 = if max <= 1e-6 { 0 } else { ((d / max) * 1000.0).round() as u16 };
    let v_u16 = (max * 1000.0).round().clamp(10.0, 1000.0) as u16;
    (h_u16.min(360), s_u16.min(1000), v_u16)
}

pub async fn find_and_set_led_color(
    cfg: &AppConfig,
    query: &str,
    r: u8,
    g: u8,
    b: u8,
) -> Result<String, String> {
    let devices = list_devices_cached(cfg, false).await?;
    let q = query.trim().to_lowercase();
    let dev = devices
        .iter()
        .find(|d| d.online && d.name.to_lowercase().contains("лент"))
        .or_else(|| devices.iter().find(|d| d.name.to_lowercase().contains(&q)))
        .ok_or_else(|| format!("Устройство «{}» не найдено в Smart Life", query))?;
    let (h, s, v) = rgb_to_tuya_hsv(r, g, b);
    let hsv_json = json!({ "h": h, "s": s, "v": v }).to_string();
    let body = json!({
        "commands": [
            { "code": dev.switch_code, "value": true },
            { "code": "work_mode", "value": "colour" },
            { "code": "colour_data_v2", "value": hsv_json }
        ]
    });
    tuya_request(cfg, "POST", &format!("/v1.0/devices/{}/commands", dev.id), Some(&body)).await?;
    Ok(format!("«{}» -> цвет #{:02X}{:02X}{:02X}", dev.name, r, g, b))
}

pub async fn find_and_set_led_brightness(
    cfg: &AppConfig,
    query: &str,
    pct: u8,
) -> Result<String, String> {
    let devices = list_devices_cached(cfg, false).await?;
    let q = query.trim().to_lowercase();
    let dev = devices
        .iter()
        .find(|d| d.online && d.name.to_lowercase().contains("лент"))
        .or_else(|| devices.iter().find(|d| d.name.to_lowercase().contains(&q)))
        .ok_or_else(|| format!("Устройство «{}» не найдено в Smart Life", query))?;
    let val = ((pct.clamp(5, 100) as u32) * 10).clamp(10, 1000);
    let body = json!({
        "commands": [
            { "code": dev.switch_code, "value": true },
            { "code": "bright_value_v2", "value": val }
        ]
    });
    tuya_request(cfg, "POST", &format!("/v1.0/devices/{}/commands", dev.id), Some(&body)).await?;
    Ok(format!("«{}» -> яркость {}%", dev.name, pct))
}

async fn get_access_token(cfg: &AppConfig, force_refresh: bool) -> Result<String, String> {
    let cid = cfg.tuya_access_id.trim();
    let secret = cfg.tuya_access_secret.trim();
    if cid.is_empty() || secret.is_empty() {
        return Err("Не заданы Tuya Access ID / Access Secret в веб-панели".to_string());
    }
    let region = if cfg.tuya_region.trim().is_empty() {
        "eu"
    } else {
        cfg.tuya_region.trim()
    };
    let now_ms = chrono::Utc::now().timestamp_millis();

    {
        let cache = token_cache().lock().await;
        if !force_refresh
            && cache.access_id == cid
            && cache.region == region
            && !cache.token.is_empty()
            && cache.expires_at_ms > now_ms + 60_000
        {
            return Ok(cache.token.clone());
        }
    }

    let base = region_base_url(region);
    let path = "/v1.0/token?grant_type=1";
    let t = now_ms.to_string();
    let content_hash = sha256_hex_lower(b"");
    let string_to_sign = format!("GET\n{}\n\n{}", content_hash, path);
    let sign_str = format!("{}{}{}", cid, t, string_to_sign);
    let sign = hmac_sha256_hex_upper(secret.as_bytes(), sign_str.as_bytes());

    let client = build_http_client();
    let resp = client
        .get(format!("{}{}", base, path))
        .header("client_id", cid)
        .header("sign", sign)
        .header("t", t)
        .header("sign_method", "HMAC-SHA256")
        .send()
        .await
        .map_err(|e| format!("Tuya token network error: {}", e))?;

    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Tuya token JSON error: {}", e))?;

    if !val.get("success").and_then(|v| v.as_bool()).unwrap_or(false) {
        let code = val.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        let msg = val.get("msg").and_then(|v| v.as_str()).unwrap_or("unknown");
        return Err(format!("Tuya token error ({}): {}", code, msg));
    }

    let token = val
        .get("result")
        .and_then(|r| r.get("access_token"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let expire_sec = val
        .get("result")
        .and_then(|r| r.get("expire_time"))
        .and_then(|v| v.as_i64())
        .unwrap_or(7200);
    if token.is_empty() {
        return Err("Tuya вернула пустой access_token".to_string());
    }

    let mut cache = token_cache().lock().await;
    cache.access_id = cid.to_string();
    cache.region = region.to_string();
    cache.token = token.clone();
    cache.expires_at_ms = now_ms + expire_sec * 1000;
    Ok(token)
}

async fn tuya_request(
    cfg: &AppConfig,
    method: &str,
    path_and_query: &str,
    body_opt: Option<&Value>,
) -> Result<Value, String> {
    let cid = cfg.tuya_access_id.trim();
    let secret = cfg.tuya_access_secret.trim();
    let base = region_base_url(&cfg.tuya_region);

    for retry in 0..2 {
        let token = get_access_token(cfg, retry == 1).await?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let t = now_ms.to_string();
        let body_str = match body_opt {
            Some(v) => serde_json::to_string(v).unwrap_or_default(),
            None => String::new(),
        };
        let content_hash = sha256_hex_lower(body_str.as_bytes());
        let string_to_sign = format!("{}\n{}\n\n{}", method, content_hash, path_and_query);
        let sign_str = format!("{}{}{}{}", cid, token, t, string_to_sign);
        let sign = hmac_sha256_hex_upper(secret.as_bytes(), sign_str.as_bytes());

        let client = build_http_client();
        let url = format!("{}{}", base, path_and_query);
        let mut req = match method {
            "POST" => client.post(&url).header("Content-Type", "application/json").body(body_str),
            _ => client.get(&url),
        };
        req = req
            .header("client_id", cid)
            .header("access_token", &token)
            .header("sign", sign)
            .header("t", t)
            .header("sign_method", "HMAC-SHA256");

        let resp = req
            .send()
            .await
            .map_err(|e| format!("Tuya HTTP error: {}", e))?;
        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("Tuya JSON error: {}", e))?;

        if val.get("success").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Ok(val.get("result").cloned().unwrap_or(Value::Null));
        }

        let code = val.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        if code == 1010 && retry == 0 {
            continue; // token expired -> refresh once
        }
        let msg = val.get("msg").and_then(|v| v.as_str()).unwrap_or("unknown");
        return Err(format!("Tuya API error ({}): {}", code, msg));
    }
    Err("Tuya API retry exhausted".to_string())
}

fn parse_device_json(d: &Value) -> Option<TuyaDevice> {
    let id = d
        .get("id")
        .or_else(|| d.get("device_id"))
        .and_then(|v| v.as_str())?
        .to_string();
    let name = d
        .get("name")
        .or_else(|| d.get("custom_name"))
        .and_then(|v| v.as_str())
        .unwrap_or(&id)
        .to_string();
    let category = d
        .get("category")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let online = d
        .get("online")
        .or_else(|| d.get("is_online"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut switch_codes = Vec::new();
    let mut best_code = String::new();
    let mut best_val: Option<bool> = None;

    if let Some(arr) = d.get("status").and_then(|v| v.as_array()) {
        for item in arr {
            let code = item.get("code").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(b) = item.get("value").and_then(|v| v.as_bool()) {
                if code.starts_with("switch") || code == "led_switch" || code == "power" {
                    switch_codes.push(code.to_string());
                    if best_code.is_empty()
                        || code == "switch_1"
                        || (code == "switch" && best_code != "switch_1")
                        || (code == "switch_led" && best_code != "switch_1" && best_code != "switch")
                    {
                        best_code = code.to_string();
                        best_val = Some(b);
                    }
                }
            }
        }
    }
    if best_code.is_empty() {
        best_code = "switch_1".to_string();
    }

    let local_key = d
        .get("local_key")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let raw_ip = d.get("ip").and_then(|v| v.as_str()).unwrap_or("");
    let ip = if crate::tuya_local::is_private_lan_ip(raw_ip) {
        raw_ip.to_string()
    } else {
        String::new()
    };
    Some(TuyaDevice {
        id,
        name,
        category,
        online,
        switch_code: best_code,
        is_on: best_val,
        switch_codes,
        local_key,
        ip,
        protocol_version: "3.3".to_string(),
        lan_ready: false,
    })
}

pub async fn list_devices_cloud(cfg: &AppConfig) -> Result<Vec<TuyaDevice>, String> {
    let uid = cfg.tuya_uid.trim();
    let mut raw_list: Vec<Value> = Vec::new();

    if !uid.is_empty() {
        let res = tuya_request(cfg, "GET", &format!("/v1.0/users/{}/devices", uid), None).await?;
        if let Some(arr) = res.as_array() {
            raw_list.extend(arr.iter().cloned());
        }
    } else {
        // Auto-discover via associated-users/devices (works without manual UID on Tuya IoT Core!)
        match tuya_request(
            cfg,
            "GET",
            "/v1.0/iot-01/associated-users/devices?last_row_key=&size=50",
            None,
        )
        .await
        {
            Ok(res) => {
                if let Some(arr) = res.get("devices").and_then(|v| v.as_array()) {
                    raw_list.extend(arr.iter().cloned());
                } else if let Some(arr) = res.as_array() {
                    raw_list.extend(arr.iter().cloned());
                }
            }
            Err(e1) => {
                // Fallback to v2.0 cloud thing device list
                match tuya_request(cfg, "GET", "/v2.0/cloud/thing/device?page_size=50", None).await {
                    Ok(res2) => {
                        if let Some(arr) = res2.as_array() {
                            raw_list.extend(arr.iter().cloned());
                        }
                    }
                    Err(e2) => {
                        return Err(format!(
                            "Не удалось получить список устройств (укажи User UID из iot.tuya.com -> Devices -> Link Tuya App Account). Ошибки: {} | {}",
                            e1, e2
                        ));
                    }
                }
            }
        }
    }

    let mut devices: Vec<TuyaDevice> = raw_list.iter().filter_map(parse_device_json).collect();
    // If v2.0 returned devices without `status` array, enrich with /v1.0/devices/{id}
    for dev in &mut devices {
        if dev.is_on.is_none() || dev.local_key.is_empty() {
            if let Ok(full) = get_device_info_cloud(cfg, &dev.id).await {
                dev.online = full.online;
                dev.switch_code = full.switch_code;
                dev.is_on = full.is_on;
                dev.switch_codes = full.switch_codes;
                if !full.local_key.is_empty() {
                    dev.local_key = full.local_key;
                }
            }
        }
    }
    devices.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(devices)
}

pub async fn list_devices(cfg: &AppConfig) -> Result<Vec<TuyaDevice>, String> {
    list_devices_local_first(cfg).await
}

pub async fn get_device_info_cloud(cfg: &AppConfig, device_id: &str) -> Result<TuyaDevice, String> {
    let res = tuya_request(cfg, "GET", &format!("/v1.0/devices/{}", device_id), None).await?;
    parse_device_json(&res).ok_or_else(|| format!("Некорректный ответ Tuya для устройства {}", device_id))
}

/// LAN-first device status query: uses local TCP 6668 when IP + local_key are known (ZERO Cloud calls).
pub async fn get_device_info(cfg: &AppConfig, device_id: &str) -> Result<TuyaDevice, String> {
    if let Some(entry) = crate::tuya_local::get_local_entry(device_id).await {
        if entry.has_lan_creds() {
            let dp_id = entry.effective_dp_id("");
            return match crate::tuya_local::lan_query_dps(&entry).await {
                Ok(dps) => {
                    let is_on = crate::tuya_local::pick_bool_from_dps(&dps, &dp_id);
                    crate::tuya_local::update_local_last_state(device_id, is_on).await;
                    Ok(entry.to_tuya_device(true, is_on))
                }
                Err(e) => {
                    // Device offline on LAN (e.g. power outage) — return offline without touching Cloud!
                    warn!("[Tuya LAN] {} ({} v{}) недоступен: {}", entry.name, entry.ip, entry.effective_version(), e);
                    Ok(entry.to_tuya_device(false, entry.last_is_on))
                }
            };
        }
    }
    get_device_info_cloud(cfg, device_id).await
}

/// LAN-first switch command: sends directly over local TCP 6668 when IP + local_key are known (ZERO Cloud calls).
pub async fn send_switch_command(
    cfg: &AppConfig,
    device_id: &str,
    dp_code: &str,
    turn_on: bool,
) -> Result<(), String> {
    if let Some(entry) = crate::tuya_local::get_local_entry(device_id).await {
        if entry.has_lan_creds() {
            let dp_id = entry.effective_dp_id(dp_code);
            crate::tuya_local::lan_set_dp(&entry, &dp_id, Value::Bool(turn_on)).await?;
            crate::tuya_local::update_local_last_state(device_id, Some(turn_on)).await;
            info!("[Tuya LAN] {} ({}:6668 dp={}) -> {}", entry.name, entry.ip, dp_id, if turn_on { "ON" } else { "OFF" });
            return Ok(());
        }
    }
    let code = if dp_code.trim().is_empty() {
        "switch_1"
    } else {
        dp_code.trim()
    };
    let body = json!({
        "commands": [
            { "code": code, "value": turn_on }
        ]
    });
    let _ = tuya_request(
        cfg,
        "POST",
        &format!("/v1.0/devices/{}/commands", device_id),
        Some(&body),
    )
    .await?;
    Ok(())
}

pub async fn find_and_control_by_name(
    cfg: &AppConfig,
    query: &str,
    turn_on: bool,
) -> Result<String, String> {
    let devices = list_devices_cached(cfg, false).await?;
    if devices.is_empty() {
        return Err("В Tuya нет доступных устройств".to_string());
    }
    let q = query.trim().to_lowercase();
    let is_room_light_alias = [
        "свет", "люстр", "лент", "подсвет", "ламп", "освещен", "light", "lamp", "strip", "led",
    ]
    .iter()
    .any(|kw| q.contains(kw));

    // Helper: search online devices first, then fall back to all devices
    let find_best = |online_only: bool| -> Option<&TuyaDevice> {
        let pool: Vec<&TuyaDevice> = devices
            .iter()
            .filter(|d| !online_only || d.online)
            .collect();
        // 1. Exact name match
        if let Some(d) = pool.iter().copied().find(|d| d.name.to_lowercase() == q) {
            return Some(d);
        }
        // 2. Room light alias ("свет", "люстра", "ленту", "подсветку") -> prefer online "лента"
        if is_room_light_alias {
            if let Some(d) = pool.iter().copied().find(|d| d.name.to_lowercase().contains("лент")) {
                return Some(d);
            }
        }
        // 3. Substring match
        if let Some(d) = pool.iter().copied().find(|d| d.name.to_lowercase().contains(&q)) {
            return Some(d);
        }
        // 4. Stem/word match (handles Russian cases like "ленту" -> "лент", "люстру" -> "люстр")
        let words: Vec<String> = q
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .map(|w| {
                let chars: Vec<char> = w.chars().collect();
                if chars.len() >= 5 {
                    chars[..chars.len() - 1].iter().collect()
                } else {
                    w.to_string()
                }
            })
            .collect();
        pool.iter().copied().find(|d| {
            let low = d.name.to_lowercase();
            words.iter().any(|w| low.contains(w.as_str()))
        })
    };

    let matched = find_best(true).or_else(|| find_best(false));

    let Some(dev) = matched else {
        let names: Vec<String> = devices.iter().map(|d| d.name.clone()).collect();
        return Err(format!(
            "Устройство «{}» не найдено. Доступные: {}",
            query,
            names.join(", ")
        ));
    };

    if !dev.online {
        return Err(format!("Устройство «{}» сейчас офлайн (возможно, нет света)", dev.name));
    }

    send_switch_command(cfg, &dev.id, &dev.switch_code, turn_on).await?;
    Ok(format!(
        "Устройство «{}» → {}",
        dev.name,
        if turn_on { "ВКЛ" } else { "ВЫКЛ" }
    ))
}

fn parse_hhmm_minutes(hhmm: &str) -> Option<u32> {
    let parts: Vec<&str> = hhmm.trim().split(':').collect();
    if parts.len() != 2 {
        return None;
    }
    let h: u32 = parts[0].parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}

use std::sync::atomic::{AtomicI64, Ordering};

static TUYA_QUOTA_COOLDOWN_UNTIL: AtomicI64 = AtomicI64::new(0);

/// Returns true if Tuya Cloud returned a quota/trial-expired error (e.g. 28841004 / 28841002).
pub fn is_tuya_quota_error(err: &str) -> bool {
    let low = err.to_lowercase();
    low.contains("28841004")
        || low.contains("28841002")
        || low.contains("quota is exhausted")
        || low.contains("trial quota")
        || low.contains("cloud development plan has expired")
}

/// Clear quota cooldown (called automatically after any successful manual/API Tuya call).
pub fn clear_tuya_quota_cooldown() {
    TUYA_QUOTA_COOLDOWN_UNTIL.store(0, Ordering::Relaxed);
}

fn tuya_quota_cooldown_remaining(now_unix: i64) -> i64 {
    let until = TUYA_QUOTA_COOLDOWN_UNTIL.load(Ordering::Relaxed);
    (until - now_unix).max(0)
}

fn trigger_tuya_quota_cooldown(now_unix: i64, reason: &str) {
    const COOLDOWN_SECS: i64 = 6 * 3600;
    let prev = TUYA_QUOTA_COOLDOWN_UNTIL.swap(now_unix + COOLDOWN_SECS, Ordering::Relaxed);
    if prev <= now_unix {
        warn!(
            "[Tuya] Квота IoT Core исчерпана ({}) — фоновый опрос Tuya Cloud поставлен на паузу на 6 ч (продлите trial на iot.tuya.com).",
            reason
        );
    }
}

fn rule_matches_weekday(rule: &TuyaScheduleRule, weekday_num: u8) -> bool {
    rule.days.is_empty() || rule.days.contains(&weekday_num)
}

/// Background outage-aware scheduler: checks devices every 45s and catches up missed ON/OFF schedules
/// as soon as power/Wi-Fi returns, without fighting manual user toggles!
pub fn spawn_tuya_scheduler(state: Arc<AppState>) {
    // v53.239: Start background UDP 6666/6667 LAN discovery immediately
    crate::tuya_local::spawn_lan_discovery();
    tokio::spawn(async move {
        // Small boot delay so network & config settle
        tokio::time::sleep(std::time::Duration::from_secs(8)).await;
        // v53.239: 60s tick. Devices with LAN IP + local_key run 100% locally over TCP 6668 (zero Cloud calls).
        // Devices without LAN creds fall back to Tuya Cloud with throttling (5m retry / 15m strict_hold / 6h quota cooldown).
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
        let mut last_cloud_poll: HashMap<String, i64> = HashMap::new();

        loop {
            interval.tick().await;
            let cfg = state.config.read().await.clone();
            let has_local = !crate::tuya_local::get_all_local_entries().await.is_empty();
            if !has_local && (cfg.tuya_access_id.trim().is_empty() || cfg.tuya_access_secret.trim().is_empty()) {
                continue;
            }
            let tick_unix = chrono::Utc::now().timestamp();

            let (rules_snap, cycles_snap) = {
                let st = state.tuya_schedules.read().await;
                (st.rules.clone(), st.cycles.clone())
            };
            if !rules_snap.iter().any(|r| r.enabled) && !cycles_snap.iter().any(|c| c.enabled) {
                continue;
            }

            let now = Local::now();
            let today_str = now.format("%Y-%m-%d").to_string();
            let now_min = now.hour() * 60 + now.minute();
            let today_wd = now.weekday().number_from_monday() as u8;

            // Group enabled rules by device_id
            let mut by_dev: HashMap<String, Vec<TuyaScheduleRule>> = HashMap::new();
            for r in &rules_snap {
                if r.enabled {
                    by_dev.entry(r.device_id.clone()).or_default().push(r.clone());
                }
            }

            let mut store_dirty = false;
            let mut updated_rules = rules_snap.clone();

            for (dev_id, dev_rules) in by_dev {
                // Find the latest rule for today whose scheduled time has ALREADY passed
                let mut passed_today: Vec<(&TuyaScheduleRule, u32)> = dev_rules
                    .iter()
                    .filter(|r| rule_matches_weekday(r, today_wd))
                    .filter_map(|r| {
                        let rm = parse_hhmm_minutes(&r.time_hhmm)?;
                        if rm <= now_min {
                            Some((r, rm))
                        } else {
                            None
                        }
                    })
                    .collect();

                if passed_today.is_empty() {
                    continue;
                }
                passed_today.sort_by_key(|(_, m)| *m);
                let (latest_rule, latest_min) = *passed_today.last().unwrap();

                // If already applied today and not strict_hold, skip polling this device!
                if latest_rule.last_applied_date == today_str && !latest_rule.strict_hold {
                    continue;
                }
                let is_lan = crate::tuya_local::get_local_entry(&dev_id)
                    .await
                    .map(|e| e.has_lan_creds())
                    .unwrap_or(false);
                if !is_lan {
                    if tuya_quota_cooldown_remaining(tick_unix) > 0 {
                        continue;
                    }
                    let min_gap = if latest_rule.last_applied_date == today_str && latest_rule.strict_hold {
                        900 // 15 min between strict_hold re-checks (saves 20x Tuya quota)
                    } else {
                        300 // 5 min between offline/error retries
                    };
                    if let Some(&prev_ts) = last_cloud_poll.get(&dev_id) {
                        if tick_unix - prev_ts < min_gap {
                            continue;
                        }
                    }
                    last_cloud_poll.insert(dev_id.clone(), tick_unix);
                }

                // Fetch live device status
                let dev_info = match get_device_info(&cfg, &dev_id).await {
                    Ok(d) => {
                        clear_tuya_quota_cooldown();
                        d
                    }
                    Err(e) => {
                        if is_tuya_quota_error(&e) {
                            trigger_tuya_quota_cooldown(tick_unix, &e);
                            for ur in &mut updated_rules {
                                if ur.id == latest_rule.id {
                                    ur.last_status = format!("Квота Tuya исчерпана — пауза 6ч ({})", now.format("%H:%M"));
                                    store_dirty = true;
                                }
                            }
                            break;
                        }
                        warn!("[Tuya] Failed checking {} ({}): {}", latest_rule.device_name, dev_id, e);
                        continue;
                    }
                };

                if !dev_info.online {
                    for ur in &mut updated_rules {
                        if ur.id == latest_rule.id {
                            let new_st = format!("Офлайн ({}) — ждёт свет", now.format("%H:%M"));
                            if ur.last_status != new_st {
                                ur.last_status = new_st;
                                store_dirty = true;
                            }
                        }
                    }
                    continue;
                }

                let dp_code = if latest_rule.dp_code.trim().is_empty() {
                    dev_info.switch_code.clone()
                } else {
                    latest_rule.dp_code.clone()
                };

                let current_on = dev_info.is_on;
                let need_switch = current_on != Some(latest_rule.target_on);

                if need_switch {
                    match send_switch_command(&cfg, &dev_id, &dp_code, latest_rule.target_on).await {
                        Ok(()) => {
                            let delay_min = now_min.saturating_sub(latest_min);
                            let action_ru = if latest_rule.target_on { "ВКЛ" } else { "ВЫКЛ" };
                            let msg = if delay_min >= 3 {
                                format!(
                                    "⚡ Tuya (дожим после света): «{}» → {} (пропущено в {}, выполнено в {})",
                                    latest_rule.device_name,
                                    action_ru,
                                    latest_rule.time_hhmm,
                                    now.format("%H:%M")
                                )
                            } else {
                                format!(
                                    "🔌 Tuya: «{}» → {} (по расписанию {})",
                                    latest_rule.device_name, action_ru, latest_rule.time_hhmm
                                )
                            };
                            info!("[Tuya] {}", msg);
                            state.push_log("system", msg.clone()).await;

                            // Mark latest rule AND any earlier superseded rules for today as applied
                            for ur in &mut updated_rules {
                                if ur.device_id == dev_id {
                                    if let Some(m) = parse_hhmm_minutes(&ur.time_hhmm) {
                                        if m <= latest_min && rule_matches_weekday(ur, today_wd) {
                                            ur.last_applied_date = today_str.clone();
                                            if ur.id == latest_rule.id {
                                                ur.last_status = format!(
                                                    "Выполнено {} → {}",
                                                    now.format("%H:%M"),
                                                    action_ru
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                            store_dirty = true;

                            // Notify in Telegram if enabled
                            if cfg.tuya_notify_telegram && !cfg.telegram_bot_token.trim().is_empty() {
                                let chats = cfg.parsed_telegram_chats();
                                let client = build_http_client();
                                for cid in chats {
                                    let _ = crate::telegram::send_telegram_text(
                                        &client,
                                        cfg.telegram_bot_token.trim(),
                                        cid,
                                        &msg,
                                    )
                                    .await;
                                }
                            }
                        }
                        Err(e) => {
                            warn!(
                                "[Tuya] Failed switching {} ({}): {}",
                                latest_rule.device_name, dev_id, e
                            );
                            for ur in &mut updated_rules {
                                if ur.id == latest_rule.id {
                                    ur.last_status = format!("Ошибка: {}", e);
                                    store_dirty = true;
                                }
                            }
                        }
                    }
                } else {
                    // Already in target state — mark as applied so we don't fight later manual changes
                    let action_ru = if latest_rule.target_on { "ВКЛ" } else { "ВЫКЛ" };
                    for ur in &mut updated_rules {
                        if ur.device_id == dev_id {
                            if let Some(m) = parse_hhmm_minutes(&ur.time_hhmm) {
                                if m <= latest_min && rule_matches_weekday(ur, today_wd) {
                                    ur.last_applied_date = today_str.clone();
                                    if ur.id == latest_rule.id {
                                        ur.last_status = format!("Уже {} ({})", action_ru, now.format("%H:%M"));
                                    }
                                }
                            }
                        }
                    }
                    store_dirty = true;
                }
            }

            // v53.223: Cyclic ON/OFF auto-charging rules (e.g. DJI RM510B USB plug: 60m ON / 180m OFF)
            // Automatically flips phase when duration elapses and enforces target state after power/Wi-Fi drops.
            let now_unix = chrono::Utc::now().timestamp();
            let mut updated_cycles = cycles_snap.clone();
            let mut cycles_dirty = false;
            for cyc in &mut updated_cycles {
                if !cyc.enabled {
                    continue;
                }
                if cyc.phase_started_unix <= 0 {
                    cyc.phase_started_unix = now_unix;
                    cyc.last_applied_phase = None;
                    cycles_dirty = true;
                }

                let mon_url = cyc.monitor_url.trim().to_string();
                if !mon_url.is_empty() {
                    // v53.235: Battery Guard mode via AI Node Monitor HTTP API
                    let fetch_res = state
                        .http_lan
                        .get(&mon_url)
                        .timeout(std::time::Duration::from_secs(4))
                        .send()
                        .await;
                    match fetch_res {
                        Ok(resp) if resp.status().is_success() => {
                            if let Ok(mut tel) = resp.json::<NodeTelemetry>().await {
                                tel.updated_at = now.format("%H:%M:%S").to_string();
                                let decision = decide_battery_guard(
                                    cyc.phase_on,
                                    tel.battery_pct,
                                    tel.battery_temp_c,
                                    cyc.min_pct,
                                    cyc.max_pct,
                                    cyc.max_temp_c,
                                );
                                if let Some((target_on, reason)) = decision {
                                    cyc.phase_on = target_on;
                                    cyc.phase_started_unix = now_unix;
                                    cyc.last_applied_phase = None;
                                    last_cloud_poll.remove(&cyc.device_id);
                                    cyc.last_status = format!("{} ({})", reason, now.format("%H:%M"));
                                    info!("[Tuya BatteryGuard] {}: {}", cyc.device_name, reason);
                                } else {
                                    let mode = if cyc.phase_on { "Зарядка" } else { "Разряд" };
                                    cyc.last_status = format!(
                                        "{} · {}% ({:.1}°C) ({})",
                                        mode, tel.battery_pct, tel.battery_temp_c, now.format("%H:%M")
                                    );
                                }
                                cyc.last_telemetry = Some(tel);
                                cycles_dirty = true;
                            }
                        }
                        _ => {
                            // Failsafe: if node is offline while charging longer than max(on_mins, 90)m, turn OFF!
                            let max_on_secs = (cyc.on_mins.max(90) as i64) * 60;
                            if cyc.phase_on && (now_unix - cyc.phase_started_unix >= max_on_secs) {
                                cyc.phase_on = false;
                                cyc.phase_started_unix = now_unix;
                                cyc.last_applied_phase = None;
                                cyc.last_status = format!("⚠️ Нода офлайн >{}м → авто-ВЫКЛ ({})", cyc.on_mins.max(90), now.format("%H:%M"));
                                warn!("[Tuya BatteryGuard] {} failsafe OFF (node unreachable)", cyc.device_name);
                                cycles_dirty = true;
                            } else {
                                let st = format!("Нода офлайн ({})", now.format("%H:%M"));
                                if cyc.last_status != st {
                                    cyc.last_status = st;
                                    cycles_dirty = true;
                                }
                            }
                        }
                    }
                } else {
                    let phase_mins = if cyc.phase_on { cyc.on_mins } else { cyc.off_mins }.max(5);
                    let dur_secs = (phase_mins as i64) * 60;
                    if now_unix - cyc.phase_started_unix >= dur_secs {
                        cyc.phase_on = !cyc.phase_on;
                        cyc.phase_started_unix = now_unix;
                        cyc.last_applied_phase = None;
                        last_cloud_poll.remove(&cyc.device_id);
                        cycles_dirty = true;
                    }
                }
                if cyc.last_applied_phase != Some(cyc.phase_on) {
                    let is_lan = crate::tuya_local::get_local_entry(&cyc.device_id)
                        .await
                        .map(|e| e.has_lan_creds())
                        .unwrap_or(false);
                    if !is_lan {
                        if tuya_quota_cooldown_remaining(now_unix) > 0 {
                            let st = "Квота Tuya исчерпана — пауза 6ч".to_string();
                            if cyc.last_status != st {
                                cyc.last_status = st;
                                cycles_dirty = true;
                            }
                            continue;
                        }
                        if let Some(&prev_ts) = last_cloud_poll.get(&cyc.device_id) {
                            if now_unix - prev_ts < 300 {
                                continue;
                            }
                        }
                        last_cloud_poll.insert(cyc.device_id.clone(), now_unix);
                    }
                    let dev_info = match get_device_info(&cfg, &cyc.device_id).await {
                        Ok(d) => {
                            clear_tuya_quota_cooldown();
                            d
                        }
                        Err(e) => {
                            if is_tuya_quota_error(&e) {
                                trigger_tuya_quota_cooldown(now_unix, &e);
                                cyc.last_status = format!("Квота Tuya исчерпана — пауза 6ч ({})", now.format("%H:%M"));
                                cycles_dirty = true;
                                continue;
                            }
                            warn!("[Tuya Cycle] Failed checking {} ({}): {}", cyc.device_name, cyc.device_id, e);
                            cyc.last_status = format!("Ошибка сети ({})", now.format("%H:%M"));
                            cycles_dirty = true;
                            continue;
                        }
                    };
                    if !dev_info.online {
                        let st = format!("Офлайн ({}) — ждёт свет", now.format("%H:%M"));
                        if cyc.last_status != st {
                            cyc.last_status = st;
                            cycles_dirty = true;
                        }
                        continue;
                    }
                    let dp_code = if cyc.dp_code.trim().is_empty() {
                        dev_info.switch_code.clone()
                    } else {
                        cyc.dp_code.clone()
                    };
                    let action_ru = if cyc.phase_on { "ВКЛ" } else { "ВЫКЛ" };
                    if dev_info.is_on != Some(cyc.phase_on) {
                        match send_switch_command(&cfg, &cyc.device_id, &dp_code, cyc.phase_on).await {
                            Ok(()) => {
                                cyc.last_applied_phase = Some(cyc.phase_on);
                                cyc.last_status = format!("Цикл → {} ({})", action_ru, now.format("%H:%M"));
                                cycles_dirty = true;
                                info!("[Tuya Cycle] {} -> {} (on={}m / off={}m)", cyc.device_name, action_ru, cyc.on_mins, cyc.off_mins);
                            }
                            Err(e) => {
                                warn!("[Tuya Cycle] Failed switching {}: {}", cyc.device_name, e);
                                cyc.last_status = format!("Ошибка: {}", e);
                                cycles_dirty = true;
                            }
                        }
                    } else {
                        cyc.last_applied_phase = Some(cyc.phase_on);
                        cyc.last_status = format!("Уже {} ({})", action_ru, now.format("%H:%M"));
                        cycles_dirty = true;
                    }
                }
            }

            if store_dirty || cycles_dirty {
                let mut guard = state.tuya_schedules.write().await;
                if store_dirty {
                    guard.rules = updated_rules;
                }
                if cycles_dirty {
                    // Preserve any rules added/edited concurrently via web API by updating matching IDs
                    for uc in updated_cycles {
                        if let Some(slot) = guard.cycles.iter_mut().find(|c| c.id == uc.id) {
                            // Don't overwrite if user manually flipped phase while we were polling
                            if slot.phase_started_unix <= uc.phase_started_unix {
                                *slot = uc;
                            }
                        }
                    }
                }
                let _ = guard.save();
            }
        }
    });
}

#[cfg(test)]
mod tuya_v53_214_tests {
    use super::*;

    #[test]
    fn test_rgb_to_tuya_hsv() {
        assert_eq!(rgb_to_tuya_hsv(255, 0, 0), (0, 1000, 1000));
        assert_eq!(rgb_to_tuya_hsv(0, 255, 0), (120, 1000, 1000));
        assert_eq!(rgb_to_tuya_hsv(0, 0, 255), (240, 1000, 1000));
        let (h, s, v) = rgb_to_tuya_hsv(255, 30, 145);
        assert!(h <= 360 && s <= 1000 && v >= 10 && v <= 1000);
    }

    #[test]
    fn test_tuya_cycle_store_backward_compat() {
        let old_json = r#"{"rules":[]}"#;
        let parsed: TuyaScheduleStore = serde_json::from_str(old_json).unwrap();
        assert!(parsed.rules.is_empty());
        assert!(parsed.cycles.is_empty());
    }

    #[test]
    fn test_battery_guard_hysteresis_and_overheat() {
        // Below 40% while OFF -> turn ON
        assert_eq!(decide_battery_guard(false, 39, 31.0, 40, 80, 43.0).map(|x| x.0), Some(true));
        // Between 40% and 80% -> hold state
        assert!(decide_battery_guard(true, 60, 34.0, 40, 80, 43.0).is_none());
        assert!(decide_battery_guard(false, 60, 31.0, 40, 80, 43.0).is_none());
        // At 80% while ON -> turn OFF
        assert_eq!(decide_battery_guard(true, 80, 35.0, 40, 80, 43.0).map(|x| x.0), Some(false));
        // Overheat >= 43C while ON -> emergency OFF even at 50%
        assert_eq!(decide_battery_guard(true, 50, 43.5, 40, 80, 43.0).map(|x| x.0), Some(false));
        // Overheat while already OFF -> stay OFF (no turn-on even at 30%)
        assert!(decide_battery_guard(false, 30, 44.0, 40, 80, 43.0).is_none());
    }

    #[test]
    fn test_tuya_quota_error_detection_and_cooldown() {
        assert!(is_tuya_quota_error("Tuya API error (28841004): IoT Core trial quota is exhausted."));
        assert!(is_tuya_quota_error("Tuya API error (28841002): No permissions. Your subscription to cloud development plan has expired."));
        assert!(!is_tuya_quota_error("network timeout"));
        clear_tuya_quota_cooldown();
        assert_eq!(tuya_quota_cooldown_remaining(1_000_000), 0);
        trigger_tuya_quota_cooldown(1_000_000, "28841004");
        assert!(tuya_quota_cooldown_remaining(1_000_000) >= 6 * 3600);
        clear_tuya_quota_cooldown();
        assert_eq!(tuya_quota_cooldown_remaining(1_000_000), 0);
    }
}
