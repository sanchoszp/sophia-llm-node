use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::{info, warn};

use crate::state::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherState {
    pub city: String,
    pub lat: f64,
    pub lon: f64,
    /// "auto" | "clear" | "clouds" | "fog" | "rain" | "snow" | "storm" | "off"
    pub mode: String,
    /// Actual resolved condition sent to ESP32
    pub cond: String,
    pub temp_c: i32,
    pub wind_kmh: i32,
    pub is_day: bool,
    pub updated_at: String,
}

impl Default for WeatherState {
    fn default() -> Self {
        Self {
            city: "Запорожье".to_string(),
            lat: 47.8388,
            lon: 35.1396,
            mode: "auto".to_string(),
            cond: "clear".to_string(),
            temp_c: 0,
            wind_kmh: 5,
            is_day: true,
            updated_at: String::new(),
        }
    }
}

impl WeatherState {
    pub fn to_device_cmd(&self) -> String {
        let effective_cond = if self.mode == "auto" {
            self.cond.as_str()
        } else {
            self.mode.as_str()
        };
        json!({
            "type": "weather",
            "cond": effective_cond,
            "temp": self.temp_c,
            "wind": self.wind_kmh,
            "is_day": self.is_day
        })
        .to_string()
    }
}

fn map_wmo_code(code: i64) -> &'static str {
    match code {
        0 | 1 => "clear",
        2 | 3 => "clouds",
        45 | 48 => "fog",
        51 | 53 | 55 | 56 | 57 | 61 | 63 | 65 | 66 | 67 | 80 | 81 | 82 => "rain",
        71 | 73 | 75 | 77 | 85 | 86 => "snow",
        95 | 96 | 99 => "storm",
        _ => "clouds",
    }
}

fn weather_http_client() -> &'static reqwest::Client {
    static HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .pool_max_idle_per_host(2)
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

pub async fn fetch_live_weather(lat: f64, lon: f64) -> Result<(String, i32, i32, bool), String> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.4}&longitude={:.4}&current=temperature_2m,weather_code,is_day,wind_speed_10m&timezone=auto",
        lat, lon
    );
    let client = weather_http_client();
    let resp = client.get(&url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let val: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let cur = val.get("current").ok_or("missing current field")?;
    let temp = cur
        .get("temperature_2m")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
        .round() as i32;
    let wmo = cur.get("weather_code").and_then(|v| v.as_i64()).unwrap_or(0);
    let is_day = cur.get("is_day").and_then(|v| v.as_i64()).unwrap_or(1) != 0;
    let wind = cur
        .get("wind_speed_10m")
        .and_then(|v| v.as_f64())
        .unwrap_or(5.0)
        .round() as i32;
    Ok((map_wmo_code(wmo).to_string(), temp, wind, is_day))
}

pub async fn geocode_city(city: &str) -> Result<(String, f64, f64), String> {
    let encoded: String = city
        .trim()
        .bytes()
        .flat_map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => vec![b as char],
            b' ' => vec!['+'],
            _ => format!("%{:02X}", b).chars().collect(),
        })
        .collect();
    let url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language=ru&format=json",
        encoded
    );
    let client = weather_http_client();
    let val: serde_json::Value = client
        .get(&url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let first = val
        .get("results")
        .and_then(|r| r.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| "Город не найден".to_string())?;
    let name = first
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(city)
        .to_string();
    let lat = first.get("latitude").and_then(|v| v.as_f64()).ok_or("no lat")?;
    let lon = first.get("longitude").and_then(|v| v.as_f64()).ok_or("no lon")?;
    Ok((name, lat, lon))
}

pub async fn refresh_and_broadcast(state: &Arc<AppState>) {
    let (lat, lon) = {
        let w = state.weather.read().await;
        (w.lat, w.lon)
    };
    match fetch_live_weather(lat, lon).await {
        Ok((cond, temp, wind, is_day)) => {
            let cmd = {
                let mut w = state.weather.write().await;
                w.cond = cond.clone();
                w.temp_c = temp;
                w.wind_kmh = wind;
                w.is_day = is_day;
                w.updated_at = chrono::Local::now().format("%H:%M").to_string();
                w.to_device_cmd()
            };
            info!(
                "Weather updated: cond={} temp={}C wind={}km/h day={}",
                cond, temp, wind, is_day
            );
            let _ = state.device_cmd_tx.send(cmd);
        }
        Err(e) => {
            warn!("Weather fetch failed: {}", e);
        }
    }
}

pub fn spawn_weather_monitor(state: Arc<AppState>) {
    tokio::spawn(async move {
        // Initial fetch right away
        tokio::time::sleep(Duration::from_secs(2)).await;
        loop {
            refresh_and_broadcast(&state).await;
            tokio::time::sleep(Duration::from_secs(15 * 60)).await;
        }
    });
}


fn wmo_code_ru(code: i64) -> &'static str {
    match code {
        0 => "ясно",
        1 => "преимущественно ясно",
        2 => "переменная облачность",
        3 => "пасмурно",
        45 | 48 => "туман",
        51 | 53 | 55 => "морось",
        56 | 57 => "ледяная морось",
        61 | 63 => "дождь",
        65 => "сильный дождь",
        66 | 67 => "ледяной дождь",
        71 | 73 => "снег",
        75 => "сильный снег",
        77 => "снежная крупа",
        80 | 81 | 82 => "ливень",
        85 | 86 => "снегопад",
        95 => "гроза",
        96 | 99 => "гроза с градом",
        _ => "облачно",
    }
}

/// Fetches current weather + 7-day daily forecast via Open-Meteo (free, no API key).
pub async fn fetch_forecast_text(
    city: &str,
    default_city: &str,
    default_lat: f64,
    default_lon: f64,
) -> Result<String, String> {
    let q = city.trim();
    let (resolved_city, lat, lon) = if q.is_empty()
        || q.eq_ignore_ascii_case(default_city)
        || q.to_lowercase().contains("запорож")
        || q.to_lowercase().contains("запоріж")
    {
        (
            if default_city.is_empty() { "Запорожье".to_string() } else { default_city.to_string() },
            default_lat,
            default_lon,
        )
    } else {
        match geocode_city(q).await {
            Ok(res) => res,
            Err(_) => (
                if default_city.is_empty() { "Запорожье".to_string() } else { default_city.to_string() },
                default_lat,
                default_lon,
            ),
        }
    };

    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.4}&longitude={:.4}&current=temperature_2m,apparent_temperature,relative_humidity_2m,weather_code,wind_speed_10m&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max,wind_speed_10m_max&forecast_days=7&timezone=auto",
        lat, lon
    );
    let client = weather_http_client();
    let resp = client.get(&url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("Open-Meteo HTTP {}", resp.status()));
    }
    let val: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;

    let mut out = format!("Прогноз погоды ({}):
", resolved_city);
    if let Some(cur) = val.get("current") {
        let t = cur.get("temperature_2m").and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i32;
        let feels = cur.get("apparent_temperature").and_then(|v| v.as_f64()).unwrap_or(t as f64).round() as i32;
        let hum = cur.get("relative_humidity_2m").and_then(|v| v.as_i64()).unwrap_or(0);
        let wind = cur.get("wind_speed_10m").and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i32;
        let wmo = cur.get("weather_code").and_then(|v| v.as_i64()).unwrap_or(0);
        out.push_str(&format!(
            "Сейчас: {}°C (ощущается {}°C), {}, ветер {} км/ч, влажность {}%
",
            t, feels, wmo_code_ru(wmo), wind, hum
        ));
    }
    if let Some(daily) = val.get("daily") {
        let dates = daily.get("time").and_then(|v| v.as_array());
        let t_max = daily.get("temperature_2m_max").and_then(|v| v.as_array());
        let t_min = daily.get("temperature_2m_min").and_then(|v| v.as_array());
        let codes = daily.get("weather_code").and_then(|v| v.as_array());
        let precip = daily.get("precipitation_probability_max").and_then(|v| v.as_array());
        let winds = daily.get("wind_speed_10m_max").and_then(|v| v.as_array());
        if let (Some(ds), Some(tmaxs), Some(tmins), Some(wmos)) = (dates, t_max, t_min, codes) {
            for i in 0..ds.len().min(7) {
                let d = ds[i].as_str().unwrap_or("");
                let hi = tmaxs.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i32;
                let lo = tmins.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i32;
                let c = wmos.get(i).and_then(|v| v.as_i64()).unwrap_or(0);
                let pr = precip.and_then(|a| a.get(i)).and_then(|v| v.as_i64()).unwrap_or(0);
                let wi = winds.and_then(|a| a.get(i)).and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i32;
                out.push_str(&format!(
                    "- {}: от {}°C до {}°C, {}, осадки {}%, ветер до {} км/ч
",
                    d, lo, hi, wmo_code_ru(c), pr, wi
                ));
            }
        }
    }
    Ok(out)
}
