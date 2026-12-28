use std::collections::HashMap;
use std::f64::consts::PI;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use image::{ImageFormat, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::info;

use crate::config::AppConfig;
use crate::userside::UserSideTask;

const GEOCODE_CACHE_FILE: &str = "us_geocode_cache.json";
const MAP_W: u32 = 960;
const MAP_H: u32 = 720;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MappedTask {
    pub num: usize,
    pub id: u64,
    pub type_name: String,
    pub label: String,
    pub address_query: String,
    pub description: String,
    pub phone: String,
    pub date_do: String,
    pub power_info: String,
    pub power_state: String, // "on" | "off" | "unknown"
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone)]
pub struct TaskMapBundle {
    pub jpeg: Vec<u8>,
    pub caption: String,
    pub legend: String,
    #[allow(dead_code)]
    pub pins: Vec<MappedTask>,
    #[allow(dead_code)]
    pub unmapped_count: usize,
}

static GEOCODE_CACHE: OnceLock<RwLock<HashMap<String, (f64, f64)>>> = OnceLock::new();
static TILE_CACHE: OnceLock<RwLock<HashMap<(u8, u32, u32), RgbaImage>>> = OnceLock::new();

fn geocode_cache() -> &'static RwLock<HashMap<String, (f64, f64)>> {
    GEOCODE_CACHE.get_or_init(|| {
        let mut map = HashMap::new();
        let path = crate::config::data_dir().join(GEOCODE_CACHE_FILE);
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<HashMap<String, [f64; 2]>>(&raw) {
                for (k, [lat, lon]) in parsed {
                    if lat.is_finite() && lon.is_finite() {
                        map.insert(k, (lat, lon));
                    }
                }
                info!("[TaskMap] Loaded {} geocoded addresses from cache", map.len());
            }
        }
        RwLock::new(map)
    })
}

fn save_geocode_cache(map: &HashMap<String, (f64, f64)>) {
    let ser: HashMap<&String, [f64; 2]> = map.iter().map(|(k, &(a, b))| (k, [a, b])).collect();
    if let Ok(txt) = serde_json::to_string_pretty(&ser) {
        let _ = crate::state::atomic_write_json(crate::config::data_dir().join(GEOCODE_CACHE_FILE), &txt);
    }
}

fn tile_cache() -> &'static RwLock<HashMap<(u8, u32, u32), RgbaImage>> {
    TILE_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn build_http_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent("CyberGirlHub/1.0 (Zaporizhzhia ISP Task Map; contact=local)")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn classify_power_state(power_info: &str) -> &'static str {
    let p = power_info.to_lowercase();
    if p.contains("🚨")
        || p.contains("🔴")
        || p.contains("нет света")
        || p.contains("аварийное")
        || p.contains("плановое откл")
    {
        "off"
    } else if p.contains("🟢")
        || p.contains("есть свет")
        || p.contains("не отключается")
    {
        "on"
    } else {
        "unknown"
    }
}

fn detect_settlement(text: &str) -> (&'static str, &'static str) {
    let low = text.to_lowercase();
    if low.contains("балабин") {
        return ("Балабине", "Балабино");
    }
    if low.contains("кушугум") {
        return ("Кушугум", "Кушугум");
    }
    if low.contains("малокатерин") {
        return ("Малокатеринівка", "Малокатериновка");
    }
    if low.contains("новоолександр") || low.contains("новоалександр") {
        return ("Новоолександрівка", "Новоалександровка");
    }
    if low.contains("сонячн") || low.contains("солнечн") {
        return ("Сонячне", "Солнечное");
    }
    ("Запоріжжя", "Запорожье")
}

fn clean_address_chunk(raw: &str) -> String {
    let mut s = raw
        .replace('\n', " ")
        .replace('\r', " ")
        .replace('—', " ")
        .replace('–', " ");

    // Strip parenthetical notes like "(Муравский шлях)" or "(9 пов)"
    while let (Some(a), Some(b)) = (s.find('('), s.find(')')) {
        if b > a {
            s.replace_range(a..=b, " ");
        } else {
            break;
        }
    }

    // Cut off trailing ISP task phrases / apartment markers
    let cut_markers = [
        " кв.", " кв ", " под.", " подъезд", " п.", " переход ", " оптика", " оптику",
        " onu ", " без интерн", " без інтерн", " хочет ", " ремонт", " подключ",
        " прокидка", " переварить", " нет инета", " немає інет",
    ];
    let mut cut_at = s.len();
    let low = s.to_lowercase();
    for m in cut_markers {
        if let Some(pos) = low.find(m) {
            if pos > 3 && pos < cut_at {
                cut_at = pos;
            }
        }
    }
    s.truncate(cut_at);

    // Strip phone-like sequences (9+ digits) and excess prefixes
    let tokens: Vec<String> = s
        .split_whitespace()
        .filter(|tok| {
            let digits = tok.chars().filter(|c| c.is_ascii_digit()).count();
            digits < 7
        })
        .map(|t| t.trim_matches(|c: char| c == ',' || c == ';' || c == ':').to_string())
        .filter(|t| !t.is_empty())
        .collect();

    tokens.join(" ")
}

fn extract_street_and_house(text: &str) -> Option<(String, Option<String>)> {
    let cleaned = clean_address_chunk(text);
    if cleaned.len() < 3 {
        return None;
    }

    // Remove city / noise prefixes
    let drop_words = [
        "запоріжжя", "запорожье", "балабине", "балабино", "кушугум",
        "малокатеринівка", "малокатериновка", "м.", "г.", "смт", "с.",
        "вул.", "вул", "ул.", "ул", "пр.", "пр-т", "просп.", "бул.", "б-р", "пер.", "пров.",
        "от", "від", "до", "дом", "дом:", "д.", "буд.", "буд", "корп.", "к.", "-",
    ];

    let raw_words: Vec<&str> = cleaned.split_whitespace().collect();
    let mut street_parts: Vec<&str> = Vec::new();
    let mut house: Option<String> = None;

    for w in raw_words {
        let wl = w.to_lowercase();
        let wl_trim = wl.trim_matches(|c: char| c == ',' || c == ':');
        if drop_words.contains(&wl_trim) {
            continue;
        }
        // Check if token looks like a house number (starts with digit, e.g. "11", "11а", "33/0")
        if w.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            if !street_parts.is_empty() {
                // Strip "/0" or "/74" apartment suffix after slash
                let base_h = w.split('/').next().unwrap_or(w);
                let h = base_h.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
                if !h.is_empty() && h.len() <= 8 {
                    house = Some(h.to_string());
                    break;
                }
            }
            continue;
        }
        // Stop if we already collected 2-3 street words and hit a non-street filler
        if street_parts.len() >= 3 {
            break;
        }
        if w.chars().any(|c| c.is_alphabetic()) {
            street_parts.push(w);
        }
    }

    if street_parts.is_empty() {
        return None;
    }
    let street = street_parts.join(" ");
    if street.chars().count() < 3 {
        return None;
    }
    Some((street, house))
}

fn build_geocode_candidates(
    task: &UserSideTask,
    canonical_uk: Option<(String, String)>,
) -> Vec<String> {
    let combined = format!("{} {}", task.address, task.customer);
    let (city_uk, city_ru) = detect_settlement(&combined);
    let mut out = Vec::new();

    // 0. Highest priority: canonical Ukrainian street name from ZOE 13,082-row Zaporizhzhia DB!
    if let Some((uk_street, uk_house)) = canonical_uk {
        let st_clean = uk_street
            .replace("вул.", "")
            .replace("пр.", "")
            .replace("бул.", "")
            .replace("пров.", "")
            .trim()
            .to_string();
        let h_clean = uk_house.split('/').next().unwrap_or(&uk_house).trim().to_string();
        if !st_clean.is_empty() {
            if !h_clean.is_empty() {
                let q = format!("{} {}, {}", st_clean, h_clean, city_uk);
                if !out.contains(&q) {
                    out.push(q);
                }
            }
            let q_st = format!("{}, {}", st_clean, city_uk);
            if !out.contains(&q_st) {
                out.push(q_st);
            }
        }
    }

    // 1. Parse raw customer & address strings (including after '-' for "Второмайский - Батарейная 33/0")
    let mut raw_sources: Vec<String> = Vec::new();
    for s in [&task.customer, &task.address] {
        let t = s.trim();
        if !t.is_empty() {
            if let Some((_, after_dash)) = t.split_once(" - ") {
                raw_sources.push(after_dash.trim().to_string());
            }
            raw_sources.push(t.to_string());
        }
    }

    for src_t in raw_sources {
        if let Some((street, house)) = extract_street_and_house(&src_t) {
            if let Some(ref h) = house {
                let q1 = format!("{} {}, {}", street, h, city_uk);
                if !out.contains(&q1) {
                    out.push(q1);
                }
                if city_ru != city_uk {
                    let q2 = format!("{} {}, {}", street, h, city_ru);
                    if !out.contains(&q2) {
                        out.push(q2);
                    }
                }
            }
            let q_st = format!("{}, {}", street, city_uk);
            if !out.contains(&q_st) {
                out.push(q_st);
            }
        }
    }
    out
}

async fn photon_lookup(client: &reqwest::Client, query: &str) -> Option<(f64, f64)> {
    let resp = client
        .get("https://photon.komoot.io/api/")
        .query(&[
            ("q", query),
            ("lat", "47.8388"),
            ("lon", "35.1396"),
            ("limit", "3"),
        ])
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val: serde_json::Value = resp.json().await.ok()?;
    let feats = val.get("features")?.as_array()?;
    for f in feats {
        let coords = f.get("geometry")?.get("coordinates")?.as_array()?;
        if coords.len() >= 2 {
            let lon = coords[0].as_f64()?;
            let lat = coords[1].as_f64()?;
            if (47.4..=48.3).contains(&lat) && (34.5..=35.8).contains(&lon) {
                return Some((lat, lon));
            }
        }
    }
    None
}

async fn nominatim_lookup(client: &reqwest::Client, query: &str) -> Option<(f64, f64)> {
    let resp = client
        .get("https://nominatim.openstreetmap.org/search")
        .query(&[
            ("q", query),
            ("format", "json"),
            ("limit", "1"),
            ("countrycodes", "ua"),
            ("viewbox", "34.80,48.05,35.55,47.60"),
            ("bounded", "1"),
        ])
        .send()
        .await
        .ok()?;

    if !resp.status().is_success() {
        return None;
    }
    let arr: Vec<serde_json::Value> = resp.json().await.ok()?;
    let first = arr.first()?;
    let lat = first.get("lat")?.as_str()?.parse::<f64>().ok()?;
    let lon = first.get("lon")?.as_str()?.parse::<f64>().ok()?;
    if (47.4..=48.3).contains(&lat) && (34.5..=35.8).contains(&lon) {
        Some((lat, lon))
    } else {
        None
    }
}

async fn geocode_task(
    client: &reqwest::Client,
    task: &UserSideTask,
    canonical_uk: Option<(String, String)>,
    cache_dirty: &mut bool,
    network_calls: &mut usize,
) -> Option<(f64, f64, String)> {
    let candidates = build_geocode_candidates(task, canonical_uk);
    if candidates.is_empty() {
        return None;
    }

    // 1. Check cache first (0ms)
    {
        let guard = geocode_cache().read().await;
        for q in &candidates {
            let key = q.to_lowercase();
            if let Some(&(lat, lon)) = guard.get(&key) {
                return Some((lat, lon, q.clone()));
            }
        }
    }

    // 2. Try Photon first (fast, fuzzy RU/UK, no strict 1s block)
    for q in &candidates {
        if *network_calls > 0 {
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        *network_calls += 1;
        if let Some((lat, lon)) = photon_lookup(client, q).await {
            let mut guard = geocode_cache().write().await;
            guard.insert(q.to_lowercase(), (lat, lon));
            *cache_dirty = true;
            return Some((lat, lon, q.clone()));
        }
    }

    // 3. Fallback to Nominatim on first candidate only (polite 1s delay)
    if let Some(q) = candidates.first() {
        tokio::time::sleep(Duration::from_millis(1050)).await;
        if let Some((lat, lon)) = nominatim_lookup(client, q).await {
            let mut guard = geocode_cache().write().await;
            guard.insert(q.to_lowercase(), (lat, lon));
            *cache_dirty = true;
            return Some((lat, lon, q.clone()));
        }
    }
    None
}

// ---------- Web Mercator & Tile Rendering ----------

fn lat_lon_to_world_px(lat: f64, lon: f64, zoom: u8) -> (f64, f64) {
    let n = 2.0_f64.powi(zoom as i32) * 256.0;
    let x = (lon + 180.0) / 360.0 * n;
    let lat_rad = lat.to_radians();
    let y = (1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / PI) / 2.0 * n;
    (x, y)
}

fn choose_zoom_and_center(pins: &[MappedTask]) -> (u8, f64, f64) {
    if pins.is_empty() {
        return (12, 47.8388, 35.1396); // Zaporizhzhia center
    }
    if pins.len() == 1 {
        return (15, pins[0].lat, pins[0].lon);
    }

    let mut min_lat = f64::INFINITY;
    let mut max_lat = f64::NEG_INFINITY;
    let mut min_lon = f64::INFINITY;
    let mut max_lon = f64::NEG_INFINITY;
    for p in pins {
        min_lat = min_lat.min(p.lat);
        max_lat = max_lat.max(p.lat);
        min_lon = min_lon.min(p.lon);
        max_lon = max_lon.max(p.lon);
    }
    let c_lat = (min_lat + max_lat) / 2.0;
    let c_lon = (min_lon + max_lon) / 2.0;

    let usable_w = (MAP_W as f64) - 130.0;
    let usable_h = (MAP_H as f64) - 130.0;

    for z in (10..=16).rev() {
        let (x1, y1) = lat_lon_to_world_px(max_lat, min_lon, z);
        let (x2, y2) = lat_lon_to_world_px(min_lat, max_lon, z);
        if (x2 - x1).abs() <= usable_w && (y2 - y1).abs() <= usable_h {
            return (z, c_lat, c_lon);
        }
    }
    (10, c_lat, c_lon)
}

async fn fetch_tile(client: &reqwest::Client, z: u8, x: u32, y: u32) -> Option<RgbaImage> {
    {
        let guard = tile_cache().read().await;
        if let Some(img) = guard.get(&(z, x, y)) {
            return Some(img.clone());
        }
    }

    let urls = [
        format!("https://tile.openstreetmap.org/{}/{}/{}.png", z, x, y),
        format!("https://tile.openstreetmap.de/{}/{}/{}.png", z, x, y),
    ];

    for url in urls {
        if let Ok(resp) = client.get(&url).send().await {
            if resp.status().is_success() {
                if let Ok(bytes) = resp.bytes().await {
                    if let Ok(dyn_img) = image::load_from_memory(&bytes) {
                        let rgba = dyn_img.to_rgba8();
                        let mut guard = tile_cache().write().await;
                        if guard.len() > 256 {
                            guard.clear();
                        }
                        guard.insert((z, x, y), rgba.clone());
                        return Some(rgba);
                    }
                }
            }
        }
    }
    None
}

// 5x7 crisp bitmap font for digits 0-9
const DIGIT_FONT: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110], // 0
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110], // 1
    [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111], // 2
    [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110], // 3
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010], // 4
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110], // 5
    [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110], // 6
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000], // 7
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110], // 8
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100], // 9
];

fn blend_pixel(img: &mut RgbaImage, x: i32, y: i32, color: Rgba<u8>) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    let ux = x as u32;
    let uy = y as u32;
    let a = color[3] as f32 / 255.0;
    if a >= 0.999 {
        img.put_pixel(ux, uy, color);
        return;
    }
    let dst = img.get_pixel(ux, uy);
    let inv = 1.0 - a;
    let out = Rgba([
        (color[0] as f32 * a + dst[0] as f32 * inv).round() as u8,
        (color[1] as f32 * a + dst[1] as f32 * inv).round() as u8,
        (color[2] as f32 * a + dst[2] as f32 * inv).round() as u8,
        255,
    ]);
    img.put_pixel(ux, uy, out);
}

fn draw_filled_circle(img: &mut RgbaImage, cx: i32, cy: i32, r: i32, color: Rgba<u8>) {
    let r2 = r * r;
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r2 {
                blend_pixel(img, cx + dx, cy + dy, color);
            }
        }
    }
}

fn draw_number(img: &mut RgbaImage, cx: i32, cy: i32, num: usize, scale: i32, color: Rgba<u8>) {
    let s = num.to_string();
    let digits: Vec<usize> = s.bytes().filter_map(|b| (b >= b'0' && b <= b'9').then_some((b - b'0') as usize)).collect();
    if digits.is_empty() {
        return;
    }
    let char_w = 5 * scale;
    let char_h = 7 * scale;
    let gap = scale;
    let total_w = digits.len() as i32 * char_w + (digits.len() as i32 - 1) * gap;
    let start_x = cx - total_w / 2;
    let start_y = cy - char_h / 2;

    for (di, d) in digits.iter().enumerate() {
        let ox = start_x + di as i32 * (char_w + gap);
        let glyph = DIGIT_FONT[*d];
        for (row, &bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if (bits & (1 << (4 - col))) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            blend_pixel(
                                img,
                                ox + col * scale + sx,
                                start_y + row as i32 * scale + sy,
                                color,
                            );
                        }
                    }
                }
            }
        }
    }
}

fn draw_pin(img: &mut RgbaImage, x: i32, y: i32, num: usize, power_state: &str) {
    let fill = match power_state {
        "on" => Rgba([22, 163, 74, 255]),    // Green
        "off" => Rgba([220, 38, 38, 255]),   // Red
        _ => Rgba([217, 154, 6, 255]),       // Amber/Yellow
    };

    let r = if num >= 10 { 16 } else { 14 };
    // Subtle drop shadow
    draw_filled_circle(img, x + 2, y + 3, r + 2, Rgba([0, 0, 0, 95]));
    // White crisp border ring
    draw_filled_circle(img, x, y, r + 2, Rgba([255, 255, 255, 255]));
    // Inner colored circle
    draw_filled_circle(img, x, y, r, fill);
    // Crisp bold number
    let scale = if num >= 10 { 2 } else { 2 };
    draw_number(img, x, y, num, scale, Rgba([255, 255, 255, 255]));
}

async fn render_map_jpeg(client: &reqwest::Client, pins: &[MappedTask]) -> Result<Vec<u8>, String> {
    let (zoom, c_lat, c_lon) = choose_zoom_and_center(pins);
    let (center_wx, center_wy) = lat_lon_to_world_px(c_lat, c_lon, zoom);
    let top_left_wx = center_wx - (MAP_W as f64) / 2.0;
    let top_left_wy = center_wy - (MAP_H as f64) / 2.0;

    let min_tx = (top_left_wx / 256.0).floor().max(0.0) as u32;
    let max_tx = ((top_left_wx + MAP_W as f64) / 256.0).floor().max(0.0) as u32;
    let min_ty = (top_left_wy / 256.0).floor().max(0.0) as u32;
    let max_ty = ((top_left_wy + MAP_H as f64) / 256.0).floor().max(0.0) as u32;

    let max_tile = (1u32 << zoom).saturating_sub(1);
    let mut coords = Vec::new();
    for ty in min_ty..=max_ty.min(max_tile) {
        for tx in min_tx..=max_tx.min(max_tile) {
            coords.push((tx, ty));
        }
    }

    let futs = coords.iter().map(|&(tx, ty)| async move {
        let img = fetch_tile(client, zoom, tx, ty).await;
        (tx, ty, img)
    });
    let tiles = futures_util::future::join_all(futs).await;

    let mut canvas = RgbaImage::from_pixel(MAP_W, MAP_H, Rgba([235, 238, 242, 255]));

    for (tx, ty, tile_opt) in tiles {
        let Some(tile) = tile_opt else { continue; };
        let ox = (tx as f64 * 256.0 - top_left_wx).round() as i32;
        let oy = (ty as f64 * 256.0 - top_left_wy).round() as i32;
        for py in 0..tile.height() {
            let dy = oy + py as i32;
            if dy < 0 || dy >= MAP_H as i32 {
                continue;
            }
            for px in 0..tile.width() {
                let dx = ox + px as i32;
                if dx < 0 || dx >= MAP_W as i32 {
                    continue;
                }
                canvas.put_pixel(dx as u32, dy as u32, *tile.get_pixel(px, py));
            }
        }
    }

    // Spread overlapping pins slightly so every number is readable
    let mut placed: Vec<(i32, i32)> = Vec::new();
    let mut draw_order: Vec<(i32, i32, &MappedTask)> = Vec::new();
    for p in pins {
        let (wx, wy) = lat_lon_to_world_px(p.lat, p.lon, zoom);
        let mut sx = (wx - top_left_wx).round() as i32;
        let mut sy = (wy - top_left_wy).round() as i32;

        let mut step = 0;
        while placed.iter().any(|&(px, py)| (px - sx).abs() < 24 && (py - sy).abs() < 24) && step < 12 {
            step += 1;
            let angle = (step as f64) * 1.1;
            let rad = 22.0 + (step as f64) * 4.0;
            sx = ((wx - top_left_wx) + angle.cos() * rad).round() as i32;
            sy = ((wy - top_left_wy) + angle.sin() * rad).round() as i32;
        }
        sx = sx.clamp(22, (MAP_W as i32) - 22);
        sy = sy.clamp(22, (MAP_H as i32) - 22);
        placed.push((sx, sy));
        draw_order.push((sx, sy, p));
    }

    for (sx, sy, p) in draw_order {
        draw_pin(&mut canvas, sx, sy, p.num, &p.power_state);
    }

    let rgb = image::DynamicImage::ImageRgba8(canvas).to_rgb8();
    let mut out = Cursor::new(Vec::new());
    rgb.write_to(&mut out, ImageFormat::Jpeg)
        .map_err(|e| format!("JPEG encode error: {}", e))?;
    Ok(out.into_inner())
}

pub async fn build_task_map_pins(
    cfg: &AppConfig,
    type_filter: Option<&str>,
) -> Result<(Vec<MappedTask>, Vec<String>), String> {
    let (tasks, _) = crate::userside::fetch_open_tasks(cfg, 35, type_filter).await?;
    let client = build_http_client(12);

    let mut pins = Vec::new();
    let mut unmapped = Vec::new();
    let mut cache_dirty = false;
    let mut network_calls = 0usize;

    let zoe_db = crate::zoe_power::get_queue_db().await.ok();

    for t in &tasks {
        let canonical_uk = zoe_db.as_ref().and_then(|db| {
            let combined = format!("{} {}", t.customer, t.address);
            crate::zoe_power::lookup_queue_in_db(db, &combined)
                .map(|r| (r.street, r.house))
        });
        if let Some((lat, lon, addr_q)) = geocode_task(&client, t, canonical_uk, &mut cache_dirty, &mut network_calls).await {
            let pstate = classify_power_state(&t.power_info).to_string();
            let label = if !t.customer.trim().is_empty() {
                t.customer.trim().to_string()
            } else if !t.address.trim().is_empty() {
                t.address.trim().to_string()
            } else {
                addr_q.clone()
            };
            pins.push(MappedTask {
                num: pins.len() + 1,
                id: t.id,
                type_name: t.type_name.clone(),
                label,
                address_query: addr_q,
                description: t.description.clone(),
                phone: t.phone.clone(),
                date_do: t.date_do.clone(),
                power_info: t.power_info.clone(),
                power_state: pstate,
                lat,
                lon,
            });
        } else {
            let label = if !t.customer.trim().is_empty() {
                t.customer.trim()
            } else if !t.address.trim().is_empty() {
                t.address.trim()
            } else {
                "без адреса"
            };
            unmapped.push(format!("#{} ({})", t.id, label));
        }
    }

    if cache_dirty {
        let guard = geocode_cache().read().await;
        save_geocode_cache(&guard);
    }

    Ok((pins, unmapped))
}

pub async fn build_task_map(
    cfg: &AppConfig,
    type_filter: Option<&str>,
) -> Result<TaskMapBundle, String> {
    let (pins, unmapped) = build_task_map_pins(cfg, type_filter).await?;
    if pins.is_empty() {
        return Err("Не удалось определить координаты ни для одной открытой заявки.".to_string());
    }

    let client = build_http_client(12);
    let jpeg = render_map_jpeg(&client, &pins).await?;

    let on_cnt = pins.iter().filter(|p| p.power_state == "on").count();
    let off_cnt = pins.iter().filter(|p| p.power_state == "off").count();
    let unk_cnt = pins.iter().filter(|p| p.power_state == "unknown").count();

    let filter_tag = type_filter
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| format!(" [{}]", s))
        .unwrap_or_default();

    let caption = format!(
        "🗺 Карта заявок UserSide{} — на карте: {}\n🟢 Свет есть: {}  |  🔴 Нет света: {}  |  🟡 Неизвестно: {}",
        filter_tag,
        pins.len(),
        on_cnt,
        off_cnt,
        unk_cnt
    );

    let mut lines = vec![format!("📍 Список точек на карте{}:", filter_tag)];
    for p in &pins {
        let icon = match p.power_state.as_str() {
            "on" => "🟢",
            "off" => "🔴",
            _ => "🟡",
        };
        let mut line = format!("{}. {} #{} ({}) — {}", p.num, icon, p.id, p.type_name, p.label);
        if !p.power_info.is_empty() {
            let short_p: String = p.power_info.replace('\n', " · ").chars().take(90).collect();
            line.push_str(&format!("\n   {}", short_p));
        }
        lines.push(line);
    }

    // Build Google Maps route URL for power-ON pins (or all pins if none ON), up to 9 stops
    let route_pins: Vec<&MappedTask> = {
        let greens: Vec<&MappedTask> = pins.iter().filter(|p| p.power_state == "on").collect();
        if !greens.is_empty() {
            greens.into_iter().take(9).collect()
        } else {
            pins.iter().take(9).collect()
        }
    };
    if !route_pins.is_empty() {
        let last = route_pins.last().unwrap();
        let dest = format!("{:.6},{:.6}", last.lat, last.lon);
        let url = if route_pins.len() > 1 {
            let wps: Vec<String> = route_pins[..route_pins.len() - 1]
                .iter()
                .map(|p| format!("{:.6},{:.6}", p.lat, p.lon))
                .collect();
            format!(
                "https://www.google.com/maps/dir/?api=1&destination={}&waypoints={}&travelmode=driving",
                dest,
                wps.join("%7C")
            )
        } else {
            format!("https://www.google.com/maps/search/?api=1&query={}", dest)
        };
        lines.push(format!("\n🚗 Маршрут Google Maps (где есть свет): {}", url));
    }

    if !unmapped.is_empty() {
        lines.push(format!(
            "\n⚠️ Без координат ({}): {}",
            unmapped.len(),
            unmapped.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
        ));
    }

    let legend = lines.join("\n");
    info!(
        "[TaskMap] Rendered map: {} pins (on={}, off={}, unk={}), {} unmapped, jpeg={} bytes",
        pins.len(),
        on_cnt,
        off_cnt,
        unk_cnt,
        unmapped.len(),
        jpeg.len()
    );

    Ok(TaskMapBundle {
        jpeg,
        caption,
        legend,
        pins,
        unmapped_count: unmapped.len(),
    })
}

pub const MAP_PAGE_HTML: &str = r#"<!DOCTYPE html>
<html lang="ru">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Карта заявок UserSide — CyberGirl Hub</title>
<link rel="stylesheet" href="https://unpkg.com/leaflet@1.9.4/dist/leaflet.css"/>
<script src="https://unpkg.com/leaflet@1.9.4/dist/leaflet.js"></script>
<style>
  * { box-sizing: border-box; margin: 0; padding: 0; }
  body { background: #0d1117; color: #e6edf3; font-family: system-ui, -apple-system, sans-serif; height: 100vh; display: flex; flex-direction: column; }
  header { padding: 10px 14px; background: #161b22; border-bottom: 1px solid #30363d; display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  header h1 { font-size: 15px; font-weight: 700; margin-right: 10px; color: #58a6ff; }
  button { background: #21262d; color: #e6edf3; border: 1px solid #30363d; border-radius: 6px; padding: 5px 10px; font-size: 12.5px; cursor: pointer; }
  button:hover, button.active { background: #1f6feb; border-color: #388bfd; }
  #stats { margin-left: auto; font-size: 12.5px; color: #8b949e; }
  #map { flex: 1; width: 100%; }
  .pin-badge { width: 28px; height: 28px; border-radius: 50%; border: 2px solid #fff; color: #fff; font-weight: 700; font-size: 13px; display: flex; align-items: center; justify-content: center; box-shadow: 0 2px 6px rgba(0,0,0,0.45); }
  .pin-on { background: #16a34a; }
  .pin-off { background: #dc2626; }
  .pin-unknown { background: #d99a06; }
</style>
</head>
<body>
<header>
  <h1>🗺 Карта заявок UserSide</h1>
  <button class="active" onclick="loadMap('', this)">Все</button>
  <button onclick="loadMap('ремонт', this)">Ремонты</button>
  <button onclick="loadMap('оптик', this)">Оптика</button>
  <button onclick="loadMap('подключ', this)">Подключения</button>
  <button onclick="loadMap('монтаж', this)">Монтаж</button>
  <span id="stats">Загрузка...</span>
</header>
<div id="map"></div>
<script>
  const map = L.map('map').setView([47.8388, 35.1396], 12);
  L.tileLayer('https://tile.openstreetmap.org/{z}/{x}/{y}.png', {
    maxZoom: 19,
    attribution: '&copy; OpenStreetMap contributors'
  }).addTo(map);
  const layer = L.layerGroup().addTo(map);

  async function loadMap(filter, btn) {
    document.querySelectorAll('header button').forEach(b => b.classList.remove('active'));
    if (btn) btn.classList.add('active');
    document.getElementById('stats').textContent = 'Геокодирование заявок...';
    layer.clearLayers();
    try {
      const q = filter ? ('?filter=' + encodeURIComponent(filter)) : '';
      const r = await fetch('/api/userside/map_data' + q);
      const d = await r.json();
      if (!d.ok) {
        document.getElementById('stats').textContent = 'Ошибка: ' + (d.error || 'неизвестно');
        return;
      }
      const bounds = [];
      let on = 0, off = 0, unk = 0;
      for (const p of d.pins) {
        if (p.power_state === 'on') on++;
        else if (p.power_state === 'off') off++;
        else unk++;
        const icon = L.divIcon({
          className: '',
          html: `<div class="pin-badge pin-${p.power_state}">${p.num}</div>`,
          iconSize: [28, 28],
          iconAnchor: [14, 14]
        });
        const popup = `<b>#${p.id} (${p.type_name})</b><br>${p.label}<br>`
          + (p.phone ? `📞 ${p.phone}<br>` : '')
          + (p.description ? `📝 ${p.description}<br>` : '')
          + (p.power_info ? `<br>${p.power_info.replace(/\n/g, '<br>')}` : '');
        L.marker([p.lat, p.lon], { icon }).bindPopup(popup).addTo(layer);
        bounds.push([p.lat, p.lon]);
      }
      if (bounds.length) map.fitBounds(bounds, { padding: [45, 45], maxZoom: 15 });
      document.getElementById('stats').textContent = `На карте: ${d.pins.length} (🟢 ${on} | 🔴 ${off} | 🟡 ${unk})` + (d.unmapped.length ? ` · без координат: ${d.unmapped.length}` : '');
    } catch (e) {
      document.getElementById('stats').textContent = 'Ошибка: ' + e;
    }
  }
  loadMap('', document.querySelector('header button'));
</script>
</body>
</html>
"#;
