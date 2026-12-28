use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::RwLock;
use tracing::{debug, info};

use crate::tuya::TuyaDevice;

// ─── Pure-Rust AES-128 (FIPS 197) + ECB + GCM (NIST SP 800-38D) + CRC32 ───

const SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

const INV_SBOX: [u8; 256] = [
    0x52,0x09,0x6a,0xd5,0x30,0x36,0xa5,0x38,0xbf,0x40,0xa3,0x9e,0x81,0xf3,0xd7,0xfb,
    0x7c,0xe3,0x39,0x82,0x9b,0x2f,0xff,0x87,0x34,0x8e,0x43,0x44,0xc4,0xde,0xe9,0xcb,
    0x54,0x7b,0x94,0x32,0xa6,0xc2,0x23,0x3d,0xee,0x4c,0x95,0x0b,0x42,0xfa,0xc3,0x4e,
    0x08,0x2e,0xa1,0x66,0x28,0xd9,0x24,0xb2,0x76,0x5b,0xa2,0x49,0x6d,0x8b,0xd1,0x25,
    0x72,0xf8,0xf6,0x64,0x86,0x68,0x98,0x16,0xd4,0xa4,0x5c,0xcc,0x5d,0x65,0xb6,0x92,
    0x6c,0x70,0x48,0x50,0xfd,0xed,0xb9,0xda,0x5e,0x15,0x46,0x57,0xa7,0x8d,0x9d,0x84,
    0x90,0xd8,0xab,0x00,0x8c,0xbc,0xd3,0x0a,0xf7,0xe4,0x58,0x05,0xb8,0xb3,0x45,0x06,
    0xd0,0x2c,0x1e,0x8f,0xca,0x3f,0x0f,0x02,0xc1,0xaf,0xbd,0x03,0x01,0x13,0x8a,0x6b,
    0x3a,0x91,0x11,0x41,0x4f,0x67,0xdc,0xea,0x97,0xf2,0xcf,0xce,0xf0,0xb4,0xe6,0x73,
    0x96,0xac,0x74,0x22,0xe7,0xad,0x35,0x85,0xe2,0xf9,0x37,0xe8,0x1c,0x75,0xdf,0x6e,
    0x47,0xf1,0x1a,0x71,0x1d,0x29,0xc5,0x89,0x6f,0xb7,0x62,0x0e,0xaa,0x18,0xbe,0x1b,
    0xfc,0x56,0x3e,0x4b,0xc6,0xd2,0x79,0x20,0x9a,0xdb,0xc0,0xfe,0x78,0xcd,0x5a,0xf4,
    0x1f,0xdd,0xa8,0x33,0x88,0x07,0xc7,0x31,0xb1,0x12,0x10,0x59,0x27,0x80,0xec,0x5f,
    0x60,0x51,0x7f,0xa9,0x19,0xb5,0x4a,0x0d,0x2d,0xe5,0x7a,0x9f,0x93,0xc9,0x9c,0xef,
    0xa0,0xe0,0x3b,0x4d,0xae,0x2a,0xf5,0xb0,0xc8,0xeb,0xbb,0x3c,0x83,0x53,0x99,0x61,
    0x17,0x2b,0x04,0x7e,0xba,0x77,0xd6,0x26,0xe1,0x69,0x14,0x63,0x55,0x21,0x0c,0x7d,
];

const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

/// MD5("yGAdlopoPVldABfn") — fixed Tuya UDP broadcast decryption key (16 bytes).
const TUYA_UDP_KEY: [u8; 16] = [
    0x6c, 0x1e, 0xc8, 0xe2, 0xbb, 0x9b, 0xb5, 0x9a,
    0xb5, 0x0b, 0x0d, 0xaf, 0x64, 0x9b, 0x41, 0x0a,
];

#[inline]
fn xtime(x: u8) -> u8 {
    (x << 1) ^ (if x & 0x80 != 0 { 0x1b } else { 0 })
}

#[inline]
fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if b & 1 != 0 {
            p ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    p
}

fn aes128_expand_key(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut rk = [[0u8; 16]; 11];
    rk[0] = *key;
    for r in 1..=10 {
        let prev = rk[r - 1];
        let mut cur = [0u8; 16];
        cur[0] = prev[0] ^ SBOX[prev[13] as usize] ^ RCON[r - 1];
        cur[1] = prev[1] ^ SBOX[prev[14] as usize];
        cur[2] = prev[2] ^ SBOX[prev[15] as usize];
        cur[3] = prev[3] ^ SBOX[prev[12] as usize];
        for i in 4..16 {
            cur[i] = prev[i] ^ cur[i - 4];
        }
        rk[r] = cur;
    }
    rk
}

pub fn aes128_encrypt_block(key: &[u8; 16], block: &[u8; 16]) -> [u8; 16] {
    let rk = aes128_expand_key(key);
    let mut s = *block;
    for i in 0..16 {
        s[i] ^= rk[0][i];
    }
    for round in 1..=10 {
        // SubBytes
        for b in &mut s {
            *b = SBOX[*b as usize];
        }
        // ShiftRows (column-major state)
        let t = s[1]; s[1] = s[5]; s[5] = s[9]; s[9] = s[13]; s[13] = t;
        let t1 = s[2]; let t2 = s[6]; s[2] = s[10]; s[6] = s[14]; s[10] = t1; s[14] = t2;
        let t = s[15]; s[15] = s[11]; s[11] = s[7]; s[7] = s[3]; s[3] = t;
        // MixColumns (except final round)
        if round < 10 {
            for c in 0..4 {
                let i = c * 4;
                let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
                let xor = a0 ^ a1 ^ a2 ^ a3;
                s[i] ^= xor ^ xtime(a0 ^ a1);
                s[i + 1] ^= xor ^ xtime(a1 ^ a2);
                s[i + 2] ^= xor ^ xtime(a2 ^ a3);
                s[i + 3] ^= xor ^ xtime(a3 ^ a0);
            }
        }
        // AddRoundKey
        for i in 0..16 {
            s[i] ^= rk[round][i];
        }
    }
    s
}

pub fn aes128_decrypt_block(key: &[u8; 16], block: &[u8; 16]) -> [u8; 16] {
    let rk = aes128_expand_key(key);
    let mut s = *block;
    for i in 0..16 {
        s[i] ^= rk[10][i];
    }
    for round in (0..10).rev() {
        // InvShiftRows
        let t = s[13]; s[13] = s[9]; s[9] = s[5]; s[5] = s[1]; s[1] = t;
        let t1 = s[2]; let t2 = s[6]; s[2] = s[10]; s[6] = s[14]; s[10] = t1; s[14] = t2;
        let t = s[3]; s[3] = s[7]; s[7] = s[11]; s[11] = s[15]; s[15] = t;
        // InvSubBytes
        for b in &mut s {
            *b = INV_SBOX[*b as usize];
        }
        // AddRoundKey
        for i in 0..16 {
            s[i] ^= rk[round][i];
        }
        // InvMixColumns (except final round 0)
        if round > 0 {
            for c in 0..4 {
                let i = c * 4;
                let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
                s[i]     = gmul(a0, 14) ^ gmul(a1, 11) ^ gmul(a2, 13) ^ gmul(a3, 9);
                s[i + 1] = gmul(a0, 9)  ^ gmul(a1, 14) ^ gmul(a2, 11) ^ gmul(a3, 13);
                s[i + 2] = gmul(a0, 13) ^ gmul(a1, 9)  ^ gmul(a2, 14) ^ gmul(a3, 11);
                s[i + 3] = gmul(a0, 11) ^ gmul(a1, 13) ^ gmul(a2, 9)  ^ gmul(a3, 14);
            }
        }
    }
    s
}

pub fn aes128_ecb_encrypt_pkcs7(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let pad = 16 - (data.len() % 16);
    let mut padded = Vec::with_capacity(data.len() + pad);
    padded.extend_from_slice(data);
    padded.extend(std::iter::repeat(pad as u8).take(pad));
    let mut out = Vec::with_capacity(padded.len());
    for chunk in padded.chunks_exact(16) {
        let mut blk = [0u8; 16];
        blk.copy_from_slice(chunk);
        out.extend_from_slice(&aes128_encrypt_block(key, &blk));
    }
    out
}

pub fn aes128_ecb_decrypt_pkcs7(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, String> {
    if data.is_empty() || data.len() % 16 != 0 {
        return Err(format!("AES-ECB: неверная длина шифротекста ({})", data.len()));
    }
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(16) {
        let mut blk = [0u8; 16];
        blk.copy_from_slice(chunk);
        out.extend_from_slice(&aes128_decrypt_block(key, &blk));
    }
    let pad = *out.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > out.len() {
        return Err("AES-ECB: ошибка PKCS#7 padding (неверный local_key?)".to_string());
    }
    if !out[out.len() - pad..].iter().all(|&b| b as usize == pad) {
        return Err("AES-ECB: некорректный PKCS#7 padding (неверный local_key?)".to_string());
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

// ─── AES-128-GCM (NIST SP 800-38D) for Tuya v3.5 ───

fn ghash_mul(x: u128, y: u128) -> u128 {
    let mut z = 0u128;
    let mut v = y;
    for i in 0..128 {
        if (x >> (127 - i)) & 1 != 0 {
            z ^= v;
        }
        let lsb = v & 1;
        v >>= 1;
        if lsb != 0 {
            v ^= 0xE100_0000_0000_0000_0000_0000_0000_0000u128;
        }
    }
    z
}

fn ghash(h: u128, aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let mut y = 0u128;
    for chunk in aad.chunks(16) {
        let mut blk = [0u8; 16];
        blk[..chunk.len()].copy_from_slice(chunk);
        y = ghash_mul(y ^ u128::from_be_bytes(blk), h);
    }
    for chunk in ct.chunks(16) {
        let mut blk = [0u8; 16];
        blk[..chunk.len()].copy_from_slice(chunk);
        y = ghash_mul(y ^ u128::from_be_bytes(blk), h);
    }
    let mut len_blk = [0u8; 16];
    len_blk[0..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
    len_blk[8..16].copy_from_slice(&((ct.len() as u64) * 8).to_be_bytes());
    y = ghash_mul(y ^ u128::from_be_bytes(len_blk), h);
    y.to_be_bytes()
}

pub fn aes128_gcm_encrypt(
    key: &[u8; 16],
    iv: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> (Vec<u8>, [u8; 16]) {
    let h = u128::from_be_bytes(aes128_encrypt_block(key, &[0u8; 16]));
    let mut j0 = [0u8; 16];
    j0[0..12].copy_from_slice(iv);
    j0[15] = 1;
    let s0 = aes128_encrypt_block(key, &j0);

    let mut ctr = 1u32;
    let mut ct = Vec::with_capacity(plaintext.len());
    for chunk in plaintext.chunks(16) {
        ctr = ctr.wrapping_add(1);
        let mut cb = j0;
        cb[12..16].copy_from_slice(&ctr.to_be_bytes());
        let ks = aes128_encrypt_block(key, &cb);
        for (i, &p) in chunk.iter().enumerate() {
            ct.push(p ^ ks[i]);
        }
    }
    let gh = ghash(h, aad, &ct);
    let mut tag = [0u8; 16];
    for i in 0..16 {
        tag[i] = gh[i] ^ s0[i];
    }
    (ct, tag)
}

pub fn aes128_gcm_decrypt(
    key: &[u8; 16],
    iv: &[u8; 12],
    aad: &[u8],
    ciphertext: &[u8],
    tag: &[u8; 16],
) -> Result<Vec<u8>, String> {
    let h = u128::from_be_bytes(aes128_encrypt_block(key, &[0u8; 16]));
    let mut j0 = [0u8; 16];
    j0[0..12].copy_from_slice(iv);
    j0[15] = 1;
    let s0 = aes128_encrypt_block(key, &j0);

    let gh = ghash(h, aad, ciphertext);
    let mut expected_tag = [0u8; 16];
    for i in 0..16 {
        expected_tag[i] = gh[i] ^ s0[i];
    }
    if expected_tag != *tag {
        return Err("AES-GCM: несовпадение тега аутентификации (неверный local_key?)".to_string());
    }

    let mut ctr = 1u32;
    let mut pt = Vec::with_capacity(ciphertext.len());
    for chunk in ciphertext.chunks(16) {
        ctr = ctr.wrapping_add(1);
        let mut cb = j0;
        cb[12..16].copy_from_slice(&ctr.to_be_bytes());
        let ks = aes128_encrypt_block(key, &cb);
        for (i, &c) in chunk.iter().enumerate() {
            pt.push(c ^ ks[i]);
        }
    }
    Ok(pt)
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

// ─── Persistent Local Device Store (`tuya_local_devices.json`) ───

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TuyaLocalEntry {
    pub id: String,
    pub name: String,
    pub category: String,
    pub local_key: String,
    pub ip: String,
    pub version: String, // "3.3" | "3.4" | "3.5"
    pub switch_code: String,
    pub switch_codes: Vec<String>,
    pub dp_id: String, // numeric DP ID, e.g. "1" or "20"
    pub last_seen_unix: i64,
    pub last_is_on: Option<bool>,
    pub last_online: bool,
}

pub fn is_private_lan_ip(ip: &str) -> bool {
    ip.trim()
        .parse::<std::net::Ipv4Addr>()
        .map(|a| a.is_private())
        .unwrap_or(false)
}

impl TuyaLocalEntry {
    pub fn has_lan_creds(&self) -> bool {
        is_private_lan_ip(&self.ip) && self.local_key.as_bytes().len() == 16
    }

    pub fn effective_version(&self) -> &str {
        let v = self.version.trim();
        if v == "3.4" || v == "3.5" || v == "3.3" {
            v
        } else {
            "3.3"
        }
    }

    pub fn effective_dp_id(&self, override_dp_code: &str) -> String {
        if !override_dp_code.trim().is_empty() {
            return dp_code_to_id(override_dp_code.trim(), &self.category);
        }
        if !self.dp_id.trim().is_empty() {
            return self.dp_id.trim().to_string();
        }
        dp_code_to_id(&self.switch_code, &self.category)
    }

    pub fn to_tuya_device(&self, online: bool, is_on: Option<bool>) -> TuyaDevice {
        let sc = if self.switch_code.trim().is_empty() {
            if self.dp_id == "20" { "switch_led".to_string() } else { "switch_1".to_string() }
        } else {
            self.switch_code.clone()
        };
        let scs = if self.switch_codes.is_empty() {
            vec![sc.clone()]
        } else {
            self.switch_codes.clone()
        };
        TuyaDevice {
            id: self.id.clone(),
            name: if self.name.trim().is_empty() { self.id.clone() } else { self.name.clone() },
            category: self.category.clone(),
            online,
            switch_code: sc,
            is_on: is_on.or(self.last_is_on),
            switch_codes: scs,
            local_key: self.local_key.clone(),
            ip: self.ip.clone(),
            protocol_version: self.effective_version().to_string(),
            lan_ready: self.has_lan_creds(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TuyaLocalStore {
    pub devices: Vec<TuyaLocalEntry>,
    pub last_cloud_sync_unix: i64,
}

impl TuyaLocalStore {
    pub fn store_path() -> PathBuf {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                return dir.join("tuya_local_devices.json");
            }
        }
        PathBuf::from("tuya_local_devices.json")
    }

    pub fn load() -> Self {
        let p = Self::store_path();
        if let Ok(txt) = std::fs::read_to_string(&p) {
            if let Ok(mut parsed) = serde_json::from_str::<Self>(&txt) {
                let mut scrubbed = false;
                for d in &mut parsed.devices {
                    if !d.ip.trim().is_empty() && !is_private_lan_ip(&d.ip) {
                        d.ip.clear();
                        scrubbed = true;
                    }
                }
                if scrubbed {
                    let _ = parsed.save();
                }
                return parsed;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let p = Self::store_path();
        let txt = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::state::atomic_write_json(&p, &txt).map_err(|e| e.to_string())
    }
}

fn local_store() -> &'static RwLock<TuyaLocalStore> {
    static STORE: OnceLock<RwLock<TuyaLocalStore>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(TuyaLocalStore::load()))
}

pub fn dp_code_to_id(dp_code: &str, category: &str) -> String {
    let c = dp_code.trim();
    if !c.is_empty() && c.chars().all(|ch| ch.is_ascii_digit()) {
        return c.to_string();
    }
    match c {
        "switch_1" | "switch" | "power" => "1".to_string(),
        "switch_2" => "2".to_string(),
        "switch_3" => "3".to_string(),
        "switch_4" => "4".to_string(),
        "switch_5" => "5".to_string(),
        "switch_6" => "6".to_string(),
        "switch_led" | "led_switch" => "20".to_string(),
        "work_mode" => "21".to_string(),
        "bright_value_v2" => "22".to_string(),
        "temp_value_v2" => "23".to_string(),
        "colour_data_v2" => "24".to_string(),
        "bright_value" => "2".to_string(),
        "colour_data" => "5".to_string(),
        _ => {
            if category == "dj" || category == "dd" || category == "fwd" {
                "20".to_string()
            } else {
                "1".to_string()
            }
        }
    }
}

pub async fn get_local_entry(device_id: &str) -> Option<TuyaLocalEntry> {
    let st = local_store().read().await;
    st.devices.iter().find(|d| d.id == device_id).cloned()
}

pub async fn get_all_local_entries() -> Vec<TuyaLocalEntry> {
    local_store().read().await.devices.clone()
}

pub async fn update_local_last_state(device_id: &str, is_on: Option<bool>) {
    let now = chrono::Utc::now().timestamp();
    let mut st = local_store().write().await;
    if let Some(d) = st.devices.iter_mut().find(|d| d.id == device_id) {
        d.last_seen_unix = now;
        if is_on.is_some() {
            d.last_is_on = is_on;
        }
        let _ = st.save();
    }
}

pub async fn merge_cloud_devices(cloud: &[TuyaDevice]) {
    let now = chrono::Utc::now().timestamp();
    let mut st = local_store().write().await;
    for cd in cloud {
        if let Some(existing) = st.devices.iter_mut().find(|d| d.id == cd.id) {
            if !cd.name.trim().is_empty() {
                existing.name = cd.name.clone();
            }
            if !cd.category.trim().is_empty() {
                existing.category = cd.category.clone();
            }
            if cd.local_key.as_bytes().len() == 16 {
                existing.local_key = cd.local_key.clone();
            }
            if !cd.switch_code.trim().is_empty() {
                existing.switch_code = cd.switch_code.clone();
                if existing.dp_id.trim().is_empty() {
                    existing.dp_id = dp_code_to_id(&cd.switch_code, &cd.category);
                }
            }
            if !cd.switch_codes.is_empty() {
                existing.switch_codes = cd.switch_codes.clone();
            }
            if cd.is_on.is_some() {
                existing.last_is_on = cd.is_on;
            }
            existing.last_online = cd.online;
        } else {
            st.devices.push(TuyaLocalEntry {
                id: cd.id.clone(),
                name: cd.name.clone(),
                category: cd.category.clone(),
                local_key: cd.local_key.clone(),
                ip: if is_private_lan_ip(&cd.ip) { cd.ip.clone() } else { String::new() },
                version: if cd.protocol_version.is_empty() { "3.3".to_string() } else { cd.protocol_version.clone() },
                switch_code: cd.switch_code.clone(),
                switch_codes: cd.switch_codes.clone(),
                dp_id: dp_code_to_id(&cd.switch_code, &cd.category),
                last_seen_unix: now,
                last_is_on: cd.is_on,
                last_online: cd.online,
            });
        }
    }
    st.last_cloud_sync_unix = now;
    let _ = st.save();
}

pub async fn upsert_manual_local_device(
    id: String,
    name: String,
    ip: String,
    local_key: String,
    version: String,
    dp_id: String,
) -> Result<TuyaLocalEntry, String> {
    let id = id.trim().to_string();
    if id.is_empty() {
        return Err("Укажи device_id".to_string());
    }
    let key = local_key.trim().to_string();
    if !key.is_empty() && key.as_bytes().len() != 16 {
        return Err(format!("local_key должен быть длиной ровно 16 символов (сейчас {})", key.len()));
    }
    let ver = match version.trim() {
        "3.4" => "3.4".to_string(),
        "3.5" => "3.5".to_string(),
        _ => "3.3".to_string(),
    };
    let mut st = local_store().write().await;
    let entry = if let Some(ex) = st.devices.iter_mut().find(|d| d.id == id) {
        if !name.trim().is_empty() { ex.name = name.trim().to_string(); }
        if !ip.trim().is_empty() { ex.ip = ip.trim().to_string(); }
        if !key.is_empty() { ex.local_key = key; }
        ex.version = ver;
        if !dp_id.trim().is_empty() { ex.dp_id = dp_id.trim().to_string(); }
        ex.clone()
    } else {
        let e = TuyaLocalEntry {
            id: id.clone(),
            name: if name.trim().is_empty() { id.clone() } else { name.trim().to_string() },
            category: String::new(),
            local_key: key,
            ip: ip.trim().to_string(),
            version: ver,
            switch_code: if dp_id.trim() == "20" { "switch_led".to_string() } else { "switch_1".to_string() },
            switch_codes: vec![if dp_id.trim() == "20" { "switch_led".to_string() } else { "switch_1".to_string() }],
            dp_id: if dp_id.trim().is_empty() { "1".to_string() } else { dp_id.trim().to_string() },
            last_seen_unix: chrono::Utc::now().timestamp(),
            last_is_on: None,
            last_online: false,
        };
        st.devices.push(e.clone());
        e
    };
    st.save()?;
    Ok(entry)
}

async fn upsert_from_udp_beacon(gw_id: &str, ip: &str, version: &str) {
    let now = chrono::Utc::now().timestamp();
    let mut st = local_store().write().await;
    let mut changed = false;
    if let Some(ex) = st.devices.iter_mut().find(|d| d.id == gw_id) {
        if ex.ip != ip || (!version.is_empty() && ex.version != version) {
            info!("[Tuya LAN] Обнаружен {} ({}) -> IP={} v{}", ex.name, gw_id, ip, version);
            ex.ip = ip.to_string();
            if !version.is_empty() {
                ex.version = version.to_string();
            }
            changed = true;
        }
        ex.last_seen_unix = now;
    } else {
        info!("[Tuya LAN] Новое LAN-устройство {} -> IP={} v{}", gw_id, ip, version);
        st.devices.push(TuyaLocalEntry {
            id: gw_id.to_string(),
            name: gw_id.to_string(),
            category: String::new(),
            local_key: String::new(),
            ip: ip.to_string(),
            version: if version.is_empty() { "3.3".to_string() } else { version.to_string() },
            switch_code: "switch_1".to_string(),
            switch_codes: vec!["switch_1".to_string()],
            dp_id: "1".to_string(),
            last_seen_unix: now,
            last_is_on: None,
            last_online: true,
        });
        changed = true;
    }
    if changed {
        let _ = st.save();
    }
}

// ─── UDP Broadcast Discovery (Ports 6666 & 6667) ───

fn extract_beacon_json(json_bytes: &[u8], default_ver: &str) -> Option<(String, String, String)> {
    let start = json_bytes.iter().position(|&b| b == b'{')?;
    let v: Value = serde_json::from_slice(&json_bytes[start..]).ok()?;
    let gw_id = v
        .get("gwId")
        .or_else(|| v.get("devId"))
        .or_else(|| v.get("id"))
        .and_then(|x| x.as_str())?
        .to_string();
    let ip = v
        .get("ip")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let ver = v
        .get("version")
        .and_then(|x| x.as_str())
        .unwrap_or(default_ver)
        .to_string();
    Some((gw_id, ip, ver))
}

pub fn parse_udp_broadcast_packet(buf: &[u8]) -> Option<(String, String, String)> {
    // 1. 55AA packet (v3.1 plaintext on 6666, or v3.3/3.4 AES-ECB on 6667)
    // Real Tuya UDP 6666/6667 packets carry a 4-byte retcode (0x00000000) at buf[16..20] before payload!
    if buf.len() >= 24 && &buf[0..4] == b"\x00\x00\x55\xaa" {
        let payload_len = u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
        if payload_len >= 8 && 16 + payload_len <= buf.len() {
            let end = 16 + payload_len - 8;
            let candidates: Vec<&[u8]> = if end > 20 {
                vec![&buf[20..end], &buf[16..end]]
            } else {
                vec![&buf[16..end]]
            };
            for cand in candidates {
                let maybe_json = if cand.starts_with(b"{") {
                    Some(cand.to_vec())
                } else {
                    aes128_ecb_decrypt_pkcs7(&TUYA_UDP_KEY, cand).ok()
                };
                if let Some(json_bytes) = maybe_json {
                    if let Some(res) = extract_beacon_json(&json_bytes, "3.3") {
                        return Some(res);
                    }
                }
            }
        }
    }
    // 2. 6699 packet (v3.5 AES-GCM on 6667 or unicast reply on 7000)
    if buf.len() >= 46 && &buf[0..4] == b"\x00\x00\x66\x99" {
        let payload_len = u32::from_be_bytes([buf[14], buf[15], buf[16], buf[17]]) as usize;
        if payload_len >= 28 && 18 + payload_len <= buf.len() {
            let aad = &buf[4..18];
            let mut iv = [0u8; 12];
            iv.copy_from_slice(&buf[18..30]);
            let ct_end = 18 + payload_len - 16;
            let ct = &buf[30..ct_end];
            let mut tag = [0u8; 16];
            tag.copy_from_slice(&buf[ct_end..ct_end + 16]);
            let pt = aes128_gcm_decrypt(&TUYA_UDP_KEY, &iv, aad, ct, &tag).ok()?;
            return extract_beacon_json(&pt, "3.5");
        }
    }
    // 3. Raw plaintext JSON or raw AES-ECB blob (legacy / unframed broadcasts)
    if buf.starts_with(b"{") {
        if let Some(res) = extract_beacon_json(buf, "3.1") {
            return Some(res);
        }
    } else if buf.len() >= 16 && buf.len() % 16 == 0 {
        if let Ok(pt) = aes128_ecb_decrypt_pkcs7(&TUYA_UDP_KEY, buf) {
            if let Some(res) = extract_beacon_json(&pt, "3.3") {
                return Some(res);
            }
        }
    }
    None
}

fn detect_local_lan_ipv4() -> Option<std::net::Ipv4Addr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v4) if v4.is_private() => Some(v4),
        _ => None,
    }
}

/// Build Tuya v3.5 active UDP/7000 discovery solicitation frame (cmd=0x25 REQ_DEVINFO).
/// Silent newer v3.5 devices (e.g. Tuya Smart USB Switch) only reply after receiving this packet!
pub fn build_udp_7000_solicitation_packet(local_ip: &str) -> Vec<u8> {
    let payload = json!({ "from": "app", "ip": local_ip }).to_string();
    encode_6699_v35(1, 0x25, payload.as_bytes(), &TUYA_UDP_KEY, &gen_iv12())
}

/// Actively broadcast UDP/7000 REQ_DEVINFO (0x25) to wake up silent v3.5 Tuya devices on LAN.
pub async fn trigger_udp_7000_solicitation() {
    let Some(local_v4) = detect_local_lan_ipv4() else {
        return;
    };
    let local_ip = local_v4.to_string();
    let oct = local_v4.octets();
    let subnet_bcast = format!("{}.{}.{}.255:7000", oct[0], oct[1], oct[2]);
    let pkt = build_udp_7000_solicitation_packet(&local_ip);
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await else {
        return;
    };
    let _ = sock.set_broadcast(true);
    let _ = sock.send_to(&pkt, &subnet_bcast).await;
    let _ = sock.send_to(&pkt, "255.255.255.255:7000").await;
    debug!("[Tuya LAN] Отправлен UDP/7000 REQ_DEVINFO (ip={} -> {})", local_ip, subnet_bcast);
}

pub fn spawn_lan_discovery() {
    for port in [6666u16, 6667u16, 7000u16] {
        tokio::spawn(async move {
            let bind_addr = format!("0.0.0.0:{}", port);
            let sock = match UdpSocket::bind(&bind_addr).await {
                Ok(s) => s,
                Err(e) => {
                    debug!("[Tuya LAN] UDP port {} bind skipped: {}", port, e);
                    return;
                }
            };
            info!("[Tuya LAN] UDP discovery listening on 0.0.0.0:{}", port);
            let mut buf = [0u8; 2048];
            loop {
                match sock.recv_from(&mut buf).await {
                    Ok((n, src)) => {
                        if let Some((gw_id, ip, ver)) = parse_udp_broadcast_packet(&buf[..n]) {
                            let resolved_ip = if ip.is_empty() { src.ip().to_string() } else { ip };
                            upsert_from_udp_beacon(&gw_id, &resolved_ip, &ver).await;
                        }
                    }
                    Err(e) => {
                        debug!("[Tuya LAN] UDP {} recv error: {}", port, e);
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                }
            }
        });
    }
    // Periodically send v3.5 UDP/7000 solicitation so silent USB switches / v3.5 devices announce themselves
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            interval.tick().await;
            trigger_udp_7000_solicitation().await;
        }
    });
}

// ─── Tuya Local TCP Wire Framing (v3.3, v3.4, v3.5) ───

fn encode_55aa_v33(seq: u32, cmd: u32, payload: &[u8]) -> Vec<u8> {
    let len = (payload.len() + 8) as u32;
    let mut buf = Vec::with_capacity(16 + payload.len() + 8);
    buf.extend_from_slice(&[0x00, 0x00, 0x55, 0xAA]);
    buf.extend_from_slice(&seq.to_be_bytes());
    buf.extend_from_slice(&cmd.to_be_bytes());
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(payload);
    let crc = crc32_ieee(&buf);
    buf.extend_from_slice(&crc.to_be_bytes());
    buf.extend_from_slice(&[0x00, 0x00, 0xAA, 0x55]);
    buf
}

fn encode_55aa_v34(seq: u32, cmd: u32, payload: &[u8], hmac_key: &[u8; 16]) -> Vec<u8> {
    let len = (payload.len() + 36) as u32;
    let mut buf = Vec::with_capacity(16 + payload.len() + 36);
    buf.extend_from_slice(&[0x00, 0x00, 0x55, 0xAA]);
    buf.extend_from_slice(&seq.to_be_bytes());
    buf.extend_from_slice(&cmd.to_be_bytes());
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(payload);
    let mac = crate::tuya::hmac_sha256_raw(hmac_key, &buf);
    buf.extend_from_slice(&mac);
    buf.extend_from_slice(&[0x00, 0x00, 0xAA, 0x55]);
    buf
}

fn encode_6699_v35(seq: u32, cmd: u32, plaintext: &[u8], key: &[u8; 16], iv: &[u8; 12]) -> Vec<u8> {
    let payload_len = (12 + plaintext.len() + 16) as u32;
    let mut hdr = Vec::with_capacity(18);
    hdr.extend_from_slice(&[0x00, 0x00, 0x66, 0x99]);
    hdr.extend_from_slice(&[0x00, 0x00]); // unknown/padding
    hdr.extend_from_slice(&seq.to_be_bytes());
    hdr.extend_from_slice(&cmd.to_be_bytes());
    hdr.extend_from_slice(&payload_len.to_be_bytes());
    let (ct, tag) = aes128_gcm_encrypt(key, iv, &hdr[4..18], plaintext);
    let mut out = Vec::with_capacity(18 + 12 + ct.len() + 16 + 4);
    out.extend_from_slice(&hdr);
    out.extend_from_slice(iv);
    out.extend_from_slice(&ct);
    out.extend_from_slice(&tag);
    out.extend_from_slice(&[0x00, 0x00, 0x99, 0x66]);
    out
}

async fn read_55aa_frame(stream: &mut TcpStream, has_hmac: bool) -> Result<(u32, u32, Vec<u8>), String> {
    let mut hdr = [0u8; 16];
    stream.read_exact(&mut hdr).await.map_err(|e| format!("TCP read header: {}", e))?;
    if &hdr[0..4] != b"\x00\x00\x55\xaa" {
        return Err("Неверный заголовок Tuya 55AA".to_string());
    }
    let cmd = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
    let length = u32::from_be_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
    let tail_len = if has_hmac { 36 } else { 8 };
    if length < tail_len || length > 65536 {
        return Err(format!("Некорректная длина пакета 55AA: {}", length));
    }
    let mut rest = vec![0u8; length];
    stream.read_exact(&mut rest).await.map_err(|e| format!("TCP read body: {}", e))?;
    let body_len = length - tail_len;
    let (retcode, payload) = if body_len >= 4 {
        let rc = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
        (rc, rest[4..body_len].to_vec())
    } else {
        (0, Vec::new())
    };
    Ok((cmd, retcode, payload))
}

async fn read_6699_frame(stream: &mut TcpStream, key: &[u8; 16]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut hdr = [0u8; 18];
    stream.read_exact(&mut hdr).await.map_err(|e| format!("TCP read 6699 hdr: {}", e))?;
    if &hdr[0..4] != b"\x00\x00\x66\x99" {
        return Err("Неверный заголовок Tuya 6699".to_string());
    }
    let cmd = u32::from_be_bytes([hdr[10], hdr[11], hdr[12], hdr[13]]);
    let length = u32::from_be_bytes([hdr[14], hdr[15], hdr[16], hdr[17]]) as usize;
    if length < 28 || length > 65536 {
        return Err(format!("Некорректная длина пакета 6699: {}", length));
    }
    let mut rest = vec![0u8; length + 4];
    stream.read_exact(&mut rest).await.map_err(|e| format!("TCP read 6699 body: {}", e))?;
    let mut iv = [0u8; 12];
    iv.copy_from_slice(&rest[0..12]);
    let ct_end = length - 16;
    let ct = &rest[12..ct_end];
    let mut tag = [0u8; 16];
    tag.copy_from_slice(&rest[ct_end..length]);
    let pt = aes128_gcm_decrypt(key, &iv, &hdr[4..18], ct, &tag)?;
    let (retcode, payload) = if pt.len() >= 4 {
        let rc = u32::from_be_bytes([pt[0], pt[1], pt[2], pt[3]]);
        (rc, pt[4..].to_vec())
    } else {
        (0, pt)
    };
    Ok((cmd, retcode, payload))
}

fn key_bytes(local_key: &str) -> Result<[u8; 16], String> {
    let b = local_key.as_bytes();
    if b.len() != 16 {
        return Err(format!("local_key должен быть 16 байт (получено {})", b.len()));
    }
    let mut k = [0u8; 16];
    k.copy_from_slice(b);
    Ok(k)
}

fn gen_nonce16() -> [u8; 16] {
    *uuid::Uuid::new_v4().as_bytes()
}

fn gen_iv12() -> [u8; 12] {
    let b = *uuid::Uuid::new_v4().as_bytes();
    let mut iv = [0u8; 12];
    iv.copy_from_slice(&b[0..12]);
    iv
}

fn extract_dps_from_json_bytes(pt: &[u8]) -> Result<HashMap<String, Value>, String> {
    let start = pt.iter().position(|&b| b == b'{')
        .ok_or_else(|| "Ответ Tuya LAN не содержит JSON".to_string())?;
    let v: Value = serde_json::from_slice(&pt[start..])
        .map_err(|e| format!("Ошибка парсинга JSON от Tuya LAN: {}", e))?;
    let dps_obj = v.get("dps")
        .or_else(|| v.get("data").and_then(|d| d.get("dps")))
        .and_then(|x| x.as_object())
        .ok_or_else(|| "В ответе Tuya LAN отсутствует поле dps".to_string())?;
    let mut map = HashMap::new();
    for (k, val) in dps_obj {
        map.insert(k.clone(), val.clone());
    }
    Ok(map)
}

async fn lan_exec_v33(
    ip: &str,
    dev_id: &str,
    key: &[u8; 16],
    set_dp: Option<(&str, Value)>,
) -> Result<HashMap<String, Value>, String> {
    let mut stream = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        TcpStream::connect((ip, 6668)),
    )
    .await
    .map_err(|_| format!("Таймаут подключения к {}:6668", ip))?
    .map_err(|e| format!("Не удалось подключиться к {}:6668: {}", ip, e))?;

    let now_s = chrono::Utc::now().timestamp().to_string();
    let frame = if let Some((dp_id, val)) = set_dp {
        let mut dps = serde_json::Map::new();
        dps.insert(dp_id.to_string(), val);
        let body = json!({ "devId": dev_id, "uid": dev_id, "t": now_s, "dps": Value::Object(dps) }).to_string();
        let enc = aes128_ecb_encrypt_pkcs7(key, body.as_bytes());
        let mut payload = Vec::with_capacity(15 + enc.len());
        payload.extend_from_slice(b"3.3\0\0\0\0\0\0\0\0\0\0\0\0");
        payload.extend_from_slice(&enc);
        encode_55aa_v33(1, 0x07, &payload)
    } else {
        let body = json!({ "gwId": dev_id, "devId": dev_id, "uid": dev_id, "t": now_s }).to_string();
        let enc = aes128_ecb_encrypt_pkcs7(key, body.as_bytes());
        encode_55aa_v33(1, 0x0A, &enc)
    };

    tokio::time::timeout(std::time::Duration::from_secs(4), stream.write_all(&frame))
        .await
        .map_err(|_| "Таймаут записи Tuya v3.3".to_string())?
        .map_err(|e| format!("Ошибка записи Tuya v3.3: {}", e))?;

    let (_cmd, _rc, raw_payload) = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        read_55aa_frame(&mut stream, false),
    )
    .await
    .map_err(|_| "Таймаут ответа Tuya v3.3".to_string())??;

    if raw_payload.is_empty() {
        return Ok(HashMap::new());
    }
    let enc_part = if raw_payload.starts_with(b"3.3") && raw_payload.len() > 15 {
        &raw_payload[15..]
    } else {
        &raw_payload[..]
    };
    let pt = aes128_ecb_decrypt_pkcs7(key, enc_part)?;
    extract_dps_from_json_bytes(&pt)
}

async fn lan_exec_v34(
    ip: &str,
    key: &[u8; 16],
    set_dp: Option<(&str, Value)>,
) -> Result<HashMap<String, Value>, String> {
    let mut stream = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        TcpStream::connect((ip, 6668)),
    )
    .await
    .map_err(|_| format!("Таймаут подключения к {}:6668", ip))?
    .map_err(|e| format!("Не удалось подключиться к {}:6668: {}", ip, e))?;

    // 1. SESS_KEY_NEG_START (0x03)
    let client_nonce = gen_nonce16();
    let enc_nonce = aes128_ecb_encrypt_pkcs7(key, &client_nonce);
    let f1 = encode_55aa_v34(1, 0x03, &enc_nonce, key);
    tokio::time::timeout(std::time::Duration::from_secs(4), stream.write_all(&f1))
        .await
        .map_err(|_| "Таймаут handshake v3.4".to_string())?
        .map_err(|e| format!("Ошибка handshake v3.4: {}", e))?;

    // 2. SESS_KEY_NEG_RESP (0x04)
    let (_cmd, _rc, resp_enc) = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        read_55aa_frame(&mut stream, true),
    )
    .await
    .map_err(|_| "Таймаут ответа handshake v3.4".to_string())??;
    let resp_pt = aes128_ecb_decrypt_pkcs7(key, &resp_enc)?;
    if resp_pt.len() < 48 {
        return Err("Короткий ответ handshake v3.4".to_string());
    }
    let mut dev_nonce = [0u8; 16];
    dev_nonce.copy_from_slice(&resp_pt[0..16]);
    let expected_mac = crate::tuya::hmac_sha256_raw(key, &client_nonce);
    if &resp_pt[16..48] != expected_mac.as_slice() {
        return Err("HMAC handshake v3.4 не совпал (неверный local_key)".to_string());
    }

    // 3. SESS_KEY_NEG_FINISH (0x05)
    let dev_mac = crate::tuya::hmac_sha256_raw(key, &dev_nonce);
    let enc_fin = aes128_ecb_encrypt_pkcs7(key, &dev_mac);
    let f3 = encode_55aa_v34(2, 0x05, &enc_fin, key);
    tokio::time::timeout(std::time::Duration::from_secs(4), stream.write_all(&f3))
        .await
        .map_err(|_| "Таймаут finish handshake v3.4".to_string())?
        .map_err(|e| format!("Ошибка finish handshake v3.4: {}", e))?;

    // Derive session key: AES-ECB(local_key, client_nonce XOR dev_nonce)
    let mut xored = [0u8; 16];
    for i in 0..16 {
        xored[i] = client_nonce[i] ^ dev_nonce[i];
    }
    let session_key = aes128_encrypt_block(key, &xored);

    // 4. Send DP_QUERY_NEW (0x10) or CONTROL_NEW (0x0D)
    let now_u = chrono::Utc::now().timestamp();
    let f4 = if let Some((dp_id, val)) = set_dp {
        let mut dps = serde_json::Map::new();
        dps.insert(dp_id.to_string(), val);
        let body = json!({ "protocol": 5, "t": now_u, "data": { "dps": Value::Object(dps) } }).to_string();
        let mut inner = Vec::with_capacity(15 + body.len());
        inner.extend_from_slice(b"3.4\0\0\0\0\0\0\0\0\0\0\0\0");
        inner.extend_from_slice(body.as_bytes());
        let enc = aes128_ecb_encrypt_pkcs7(&session_key, &inner);
        encode_55aa_v34(3, 0x0D, &enc, &session_key)
    } else {
        let enc = aes128_ecb_encrypt_pkcs7(&session_key, b"{}");
        encode_55aa_v34(3, 0x10, &enc, &session_key)
    };
    tokio::time::timeout(std::time::Duration::from_secs(4), stream.write_all(&f4))
        .await
        .map_err(|_| "Таймаут команды v3.4".to_string())?
        .map_err(|e| format!("Ошибка команды v3.4: {}", e))?;

    let (_cmd, _rc, raw_payload) = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        read_55aa_frame(&mut stream, true),
    )
    .await
    .map_err(|_| "Таймаут ответа команды v3.4".to_string())??;

    if raw_payload.is_empty() {
        return Ok(HashMap::new());
    }
    let pt = aes128_ecb_decrypt_pkcs7(&session_key, &raw_payload)?;
    extract_dps_from_json_bytes(&pt)
}

async fn lan_exec_v35(
    ip: &str,
    key: &[u8; 16],
    set_dp: Option<(&str, Value)>,
) -> Result<HashMap<String, Value>, String> {
    let mut stream = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        TcpStream::connect((ip, 6668)),
    )
    .await
    .map_err(|_| format!("Таймаут подключения к {}:6668", ip))?
    .map_err(|e| format!("Не удалось подключиться к {}:6668: {}", ip, e))?;

    // 1. SESS_KEY_NEG_START (0x03)
    let client_nonce = gen_nonce16();
    let f1 = encode_6699_v35(1, 0x03, &client_nonce, key, &gen_iv12());
    tokio::time::timeout(std::time::Duration::from_secs(4), stream.write_all(&f1))
        .await
        .map_err(|_| "Таймаут handshake v3.5".to_string())?
        .map_err(|e| format!("Ошибка handshake v3.5: {}", e))?;

    // 2. SESS_KEY_NEG_RESP (0x04)
    let (_cmd, _rc, resp_pt) = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        read_6699_frame(&mut stream, key),
    )
    .await
    .map_err(|_| "Таймаут ответа handshake v3.5".to_string())??;
    if resp_pt.len() < 48 {
        return Err("Короткий ответ handshake v3.5".to_string());
    }
    let mut dev_nonce = [0u8; 16];
    dev_nonce.copy_from_slice(&resp_pt[0..16]);
    let expected_mac = crate::tuya::hmac_sha256_raw(key, &client_nonce);
    if &resp_pt[16..48] != expected_mac.as_slice() {
        return Err("HMAC handshake v3.5 не совпал (неверный local_key)".to_string());
    }

    // 3. SESS_KEY_NEG_FINISH (0x05)
    let dev_mac = crate::tuya::hmac_sha256_raw(key, &dev_nonce);
    let f3 = encode_6699_v35(2, 0x05, &dev_mac, key, &gen_iv12());
    tokio::time::timeout(std::time::Duration::from_secs(4), stream.write_all(&f3))
        .await
        .map_err(|_| "Таймаут finish handshake v3.5".to_string())?
        .map_err(|e| format!("Ошибка finish handshake v3.5: {}", e))?;

    // Derive session key: first 16 bytes of AES-GCM(local_key, iv=client_nonce[0..12], client_nonce XOR dev_nonce)
    let mut xored = [0u8; 16];
    for i in 0..16 {
        xored[i] = client_nonce[i] ^ dev_nonce[i];
    }
    let mut sess_iv = [0u8; 12];
    sess_iv.copy_from_slice(&client_nonce[0..12]);
    let (sess_ct, _) = aes128_gcm_encrypt(key, &sess_iv, &[], &xored);
    let mut session_key = [0u8; 16];
    session_key.copy_from_slice(&sess_ct[0..16]);

    // 4. Send DP_QUERY_NEW (0x10) or CONTROL_NEW (0x0D)
    let now_u = chrono::Utc::now().timestamp();
    let f4 = if let Some((dp_id, val)) = set_dp {
        let mut dps = serde_json::Map::new();
        dps.insert(dp_id.to_string(), val);
        let body = json!({ "protocol": 5, "t": now_u, "data": { "dps": Value::Object(dps) } }).to_string();
        let mut inner = Vec::with_capacity(15 + body.len());
        inner.extend_from_slice(b"3.5\0\0\0\0\0\0\0\0\0\0\0\0");
        inner.extend_from_slice(body.as_bytes());
        encode_6699_v35(3, 0x0D, &inner, &session_key, &gen_iv12())
    } else {
        encode_6699_v35(3, 0x10, b"{}", &session_key, &gen_iv12())
    };
    tokio::time::timeout(std::time::Duration::from_secs(4), stream.write_all(&f4))
        .await
        .map_err(|_| "Таймаут команды v3.5".to_string())?
        .map_err(|e| format!("Ошибка команды v3.5: {}", e))?;

    let (_cmd, _rc, pt) = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        read_6699_frame(&mut stream, &session_key),
    )
    .await
    .map_err(|_| "Таймаут ответа команды v3.5".to_string())??;

    if pt.is_empty() {
        return Ok(HashMap::new());
    }
    extract_dps_from_json_bytes(&pt)
}

async fn persist_working_version(device_id: &str, ver: &str) {
    let mut st = local_store().write().await;
    if let Some(d) = st.devices.iter_mut().find(|d| d.id == device_id) {
        if d.version != ver {
            info!("[Tuya LAN] Автоопределена версия протокола для {}: v{} -> v{}", d.name, d.version, ver);
            d.version = ver.to_string();
            let _ = st.save();
        }
    }
}

fn is_tcp_unreachable_error(err: &str) -> bool {
    err.contains("Таймаут подключения") || err.contains("Не удалось подключиться")
}

async fn lan_exec_with_version(
    ver: &str,
    ip: &str,
    dev_id: &str,
    key: &[u8; 16],
    set_dp: Option<(&str, Value)>,
) -> Result<HashMap<String, Value>, String> {
    match ver {
        "3.5" => lan_exec_v35(ip, key, set_dp).await,
        "3.4" => lan_exec_v34(ip, key, set_dp).await,
        _ => lan_exec_v33(ip, dev_id, key, set_dp).await,
    }
}

pub async fn lan_query_dps(entry: &TuyaLocalEntry) -> Result<HashMap<String, Value>, String> {
    let key = key_bytes(&entry.local_key)?;
    let ip = entry.ip.trim();
    if ip.is_empty() {
        return Err("IP-адрес устройства не указан".to_string());
    }
    let primary = entry.effective_version();
    match lan_exec_with_version(primary, ip, &entry.id, &key, None).await {
        Ok(dps) => Ok(dps),
        Err(first_err) => {
            if is_tcp_unreachable_error(&first_err) {
                return Err(first_err);
            }
            for alt in ["3.5", "3.4", "3.3"] {
                if alt == primary {
                    continue;
                }
                if let Ok(dps) = lan_exec_with_version(alt, ip, &entry.id, &key, None).await {
                    persist_working_version(&entry.id, alt).await;
                    return Ok(dps);
                }
            }
            Err(first_err)
        }
    }
}

pub async fn lan_set_dp(entry: &TuyaLocalEntry, dp_id: &str, value: Value) -> Result<(), String> {
    let key = key_bytes(&entry.local_key)?;
    let ip = entry.ip.trim();
    if ip.is_empty() {
        return Err("IP-адрес устройства не указан".to_string());
    }
    let primary = entry.effective_version();
    let check_res = |res: Result<HashMap<String, Value>, String>| -> Result<(), String> {
        match res {
            Ok(_) => Ok(()),
            Err(e) if e.contains("не содержит JSON") => Ok(()),
            Err(e) => Err(e),
        }
    };
    match check_res(lan_exec_with_version(primary, ip, &entry.id, &key, Some((dp_id, value.clone()))).await) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            if is_tcp_unreachable_error(&first_err) {
                return Err(first_err);
            }
            for alt in ["3.5", "3.4", "3.3"] {
                if alt == primary {
                    continue;
                }
                if check_res(lan_exec_with_version(alt, ip, &entry.id, &key, Some((dp_id, value.clone()))).await).is_ok() {
                    persist_working_version(&entry.id, alt).await;
                    return Ok(());
                }
            }
            Err(first_err)
        }
    }
}

pub fn pick_bool_from_dps(dps: &HashMap<String, Value>, preferred_dp: &str) -> Option<bool> {
    if let Some(v) = dps.get(preferred_dp).and_then(|x| x.as_bool()) {
        return Some(v);
    }
    for fallback in ["1", "20", "2"] {
        if let Some(v) = dps.get(fallback).and_then(|x| x.as_bool()) {
            return Some(v);
        }
    }
    None
}

#[cfg(test)]
mod tuya_local_tests {
    use super::*;

    #[test]
    fn test_aes128_fips197_vector() {
        // FIPS 197 Appendix C.1 AES-128
        let key: [u8; 16] = [
            0x00,0x01,0x02,0x03,0x04,0x05,0x06,0x07,
            0x08,0x09,0x0a,0x0b,0x0c,0x0d,0x0e,0x0f,
        ];
        let pt: [u8; 16] = [
            0x00,0x11,0x22,0x33,0x44,0x55,0x66,0x77,
            0x88,0x99,0xaa,0xbb,0xcc,0xdd,0xee,0xff,
        ];
        let expected: [u8; 16] = [
            0x69,0xc4,0xe0,0xd8,0x6a,0x7b,0x04,0x30,
            0xd8,0xcd,0xb7,0x80,0x70,0xb4,0xc5,0x5a,
        ];
        let ct = aes128_encrypt_block(&key, &pt);
        assert_eq!(ct, expected);
        let dec = aes128_decrypt_block(&key, &ct);
        assert_eq!(dec, pt);
    }

    #[test]
    fn test_aes128_gcm_nist_vector() {
        // NIST SP 800-38D Test Case 2 (16-byte zero key, 12-byte zero IV, 16-byte zero plaintext)
        let key = [0u8; 16];
        let iv = [0u8; 12];
        let pt = [0u8; 16];
        let (ct, tag) = aes128_gcm_encrypt(&key, &iv, &[], &pt);
        let expected_ct: [u8; 16] = [
            0x03,0x88,0xda,0xce,0x60,0xb6,0xa3,0x92,
            0xf3,0x28,0xc2,0xb9,0x71,0xb2,0xfe,0x78,
        ];
        let expected_tag: [u8; 16] = [
            0xab,0x6e,0x47,0xd4,0x2c,0xec,0x13,0xbd,
            0xf5,0x3a,0x67,0xb2,0x12,0x57,0xbd,0xdf,
        ];
        assert_eq!(ct.as_slice(), expected_ct.as_slice());
        assert_eq!(tag, expected_tag);
        let dec = aes128_gcm_decrypt(&key, &iv, &[], &ct, &tag).expect("gcm decrypt");
        assert_eq!(dec.as_slice(), pt.as_slice());
    }

    #[test]
    fn test_udp_broadcast_decrypt_v33_and_v35() {
        let json_str = r#"{"ip":"192.168.1.55","gwId":"bfed115d78b787aa93pakx","version":"3.3"}"#;
        let enc = aes128_ecb_encrypt_pkcs7(&TUYA_UDP_KEY, json_str.as_bytes());
        let pkt33 = encode_55aa_v33(0, 0x13, &enc);
        let (id, ip, ver) = parse_udp_broadcast_packet(&pkt33).expect("parse v3.3 udp");
        assert_eq!(id, "bfed115d78b787aa93pakx");
        assert_eq!(ip, "192.168.1.55");
        assert_eq!(ver, "3.3");

        // Real Tuya v3.3/3.4 UDP 6667 broadcast includes 4-byte retcode (0x00000000) before AES-ECB ciphertext
        let mut with_rc = vec![0u8; 4];
        with_rc.extend_from_slice(&enc);
        let pkt33_rc = encode_55aa_v33(0, 0x13, &with_rc);
        let (id_rc, ip_rc, ver_rc) = parse_udp_broadcast_packet(&pkt33_rc).expect("parse v3.3 udp with retcode");
        assert_eq!(id_rc, "bfed115d78b787aa93pakx");
        assert_eq!(ip_rc, "192.168.1.55");
        assert_eq!(ver_rc, "3.3");

        let json35 = r#"{"ip":"192.168.1.56","gwId":"bfed999999","version":"3.5"}"#;
        let pkt35 = encode_6699_v35(0, 0x13, json35.as_bytes(), &TUYA_UDP_KEY, &[7u8; 12]);
        let (id2, ip2, ver2) = parse_udp_broadcast_packet(&pkt35).expect("parse v3.5 udp");
        assert_eq!(id2, "bfed999999");
        assert_eq!(ip2, "192.168.1.56");
        assert_eq!(ver2, "3.5");
    }

    #[test]
    fn test_dp_code_mapping() {
        assert_eq!(dp_code_to_id("switch_1", "cz"), "1");
        assert_eq!(dp_code_to_id("switch_led", "dd"), "20");
        assert_eq!(dp_code_to_id("colour_data_v2", "dd"), "24");
        assert_eq!(dp_code_to_id("22", "dd"), "22");
    }

    #[test]
    fn test_private_lan_ip_filter() {
        assert!(is_private_lan_ip("192.168.1.96"));
        assert!(is_private_lan_ip("10.0.0.5"));
        assert!(is_private_lan_ip("172.16.4.2"));
        assert!(!is_private_lan_ip("46.175.246.146"));
        assert!(!is_private_lan_ip("91.192.113.7"));
        assert!(!is_private_lan_ip("37.73.2.215"));
        assert!(!is_private_lan_ip(""));
    }

    #[test]
    fn test_udp_7000_solicitation_and_raw_ecb_broadcast() {
        let pkt = build_udp_7000_solicitation_packet("192.168.1.42");
        assert_eq!(&pkt[0..4], b"\x00\x00\x66\x99");
        let cmd = u32::from_be_bytes([pkt[10], pkt[11], pkt[12], pkt[13]]);
        assert_eq!(cmd, 0x25);
        let payload_len = u32::from_be_bytes([pkt[14], pkt[15], pkt[16], pkt[17]]) as usize;
        let aad = &pkt[4..18];
        let mut iv = [0u8; 12];
        iv.copy_from_slice(&pkt[18..30]);
        let ct_end = 18 + payload_len - 16;
        let ct = &pkt[30..ct_end];
        let mut tag = [0u8; 16];
        tag.copy_from_slice(&pkt[ct_end..ct_end + 16]);
        let pt = aes128_gcm_decrypt(&TUYA_UDP_KEY, &iv, aad, ct, &tag).expect("decrypt req_devinfo");
        let v: Value = serde_json::from_slice(&pt).expect("json");
        assert_eq!(v["from"], "app");
        assert_eq!(v["ip"], "192.168.1.42");

        // Raw AES-ECB blob without 55AA framing (with devId field)
        let raw_json = r#"{"ip":"192.168.1.77","devId":"bfusb123456","version":"3.4"}"#;
        let raw_ecb = aes128_ecb_encrypt_pkcs7(&TUYA_UDP_KEY, raw_json.as_bytes());
        let (id, ip, ver) = parse_udp_broadcast_packet(&raw_ecb).expect("raw ecb");
        assert_eq!(id, "bfusb123456");
        assert_eq!(ip, "192.168.1.77");
        assert_eq!(ver, "3.4");
    }
}
