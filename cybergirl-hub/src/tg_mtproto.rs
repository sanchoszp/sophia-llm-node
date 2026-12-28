use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use calamine::{open_workbook_auto, Data, Reader};
use chrono::{NaiveDate, NaiveTime};
use grammers_client::types::{LoginToken, Media, PasswordToken};
use grammers_client::{Client, Config, SignInError};
use grammers_session::Session;
use tokio::sync::{Mutex, RwLock};
use tracing::{info, warn};

use crate::config::AppConfig;
use crate::zoe_power::{
    extract_date_and_time_from_cell, extract_street_stems, infer_end_date, norm_cyr,
    normalize_zoe_date, normalize_zoe_time, parse_ddmmyyyy_hhmm, PlannedOutageEntry,
};

const SESSION_FILENAME: &str = "sophia_tg.session";
const XLSX_CACHE_DIR: &str = "zoe_alarm_cache";
const XLSX_SYNC_TTL_SECS: u64 = 5 * 60;

fn app_dir() -> PathBuf {
    crate::config::data_dir()
}

pub fn session_path() -> PathBuf {
    app_dir().join(SESSION_FILENAME)
}

fn xlsx_cache_dir() -> PathBuf {
    let dir = app_dir().join(XLSX_CACHE_DIR);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

struct PendingAuth {
    client: Client,
    login_token: Option<LoginToken>,
    password_token: Option<PasswordToken>,
}

struct MtprotoState {
    client: Option<Client>,
    user_label: String,
    authorized: bool,
    pending: Option<PendingAuth>,
}

#[derive(Debug, Clone, Default)]
pub struct ZoeAlarmSyncResult {
    pub active_entries: Vec<PlannedOutageEntry>,
    pub recently_expired_entries: Vec<PlannedOutageEntry>,
    pub restored_streets: HashSet<(String, String)>, // (norm_cyr(street), date_start)
}

struct XlsxOutageCache {
    fetched_at: Instant,
    result: ZoeAlarmSyncResult,
    files_parsed: usize,
}

static MT_STATE: OnceLock<Mutex<MtprotoState>> = OnceLock::new();
static XLSX_CACHE: OnceLock<RwLock<Option<Arc<XlsxOutageCache>>>> = OnceLock::new();

fn mt_state() -> &'static Mutex<MtprotoState> {
    MT_STATE.get_or_init(|| {
        Mutex::new(MtprotoState {
            client: None,
            user_label: String::new(),
            authorized: false,
            pending: None,
        })
    })
}

fn xlsx_cache() -> &'static RwLock<Option<Arc<XlsxOutageCache>>> {
    XLSX_CACHE.get_or_init(|| RwLock::new(None))
}

async fn connect_raw_client(api_id: i32, api_hash: &str) -> Result<Client, String> {
    if api_id <= 0 || api_hash.trim().is_empty() {
        return Err("Укажи Telegram API ID и API Hash в настройках".to_string());
    }
    let spath = session_path();
    let session = Session::load_file_or_create(&spath)
        .map_err(|e| format!("Ошибка загрузки сессии Telegram: {}", e))?;
    let client = Client::connect(Config {
        session,
        api_id,
        api_hash: api_hash.trim().to_string(),
        params: Default::default(),
    })
    .await
    .map_err(|e| format!("Не удалось подключиться к Telegram MTProto: {}", e))?;
    Ok(client)
}

pub async fn get_status(cfg: &AppConfig) -> serde_json::Value {
    let configured = cfg.tg_mtproto_api_id > 0 && !cfg.tg_mtproto_api_hash.trim().is_empty();
    let session_exists = session_path().exists();

    let (mut authorized, mut user_label) = {
        let g = mt_state().lock().await;
        (g.authorized, g.user_label.clone())
    };

    // If session file exists on disk and we haven't connected yet, try silent reconnect
    if configured && session_exists && !authorized {
        if let Ok(c) = connect_raw_client(cfg.tg_mtproto_api_id, &cfg.tg_mtproto_api_hash).await {
            if c.is_authorized().await.unwrap_or(false) {
                let me_name = match c.get_me().await {
                    Ok(me) => format!(
                        "{}{}",
                        me.first_name(),
                        me.username().map(|u| format!(" (@{})", u)).unwrap_or_default()
                    ),
                    Err(_) => "Авторизован".to_string(),
                };
                let mut g = mt_state().lock().await;
                g.client = Some(c);
                g.authorized = true;
                g.user_label = me_name.clone();
                authorized = true;
                user_label = me_name;
            }
        }
    }

    let (cached_entries, files_parsed) = {
        let g = xlsx_cache().read().await;
        match &*g {
            Some(c) => (c.result.active_entries.len(), c.files_parsed),
            None => (0, 0),
        }
    };

    serde_json::json!({
        "configured": configured,
        "session_exists": session_exists,
        "authorized": authorized,
        "user": user_label,
        "cached_entries": cached_entries,
        "files_parsed": files_parsed,
    })
}

pub async fn send_login_code(cfg: &AppConfig, phone: &str) -> Result<String, String> {
    let phone_clean = phone.trim();
    if phone_clean.is_empty() {
        return Err("Введи номер телефона (например +380...)".to_string());
    }
    let client = connect_raw_client(cfg.tg_mtproto_api_id, &cfg.tg_mtproto_api_hash).await?;
    if client.is_authorized().await.unwrap_or(false) {
        let me_name = match client.get_me().await {
            Ok(me) => format!(
                "{}{}",
                me.first_name(),
                me.username().map(|u| format!(" (@{})", u)).unwrap_or_default()
            ),
            Err(_) => "Авторизован".to_string(),
        };
        let _ = client.session().save_to_file(session_path());
        let mut g = mt_state().lock().await;
        g.client = Some(client);
        g.authorized = true;
        g.user_label = me_name.clone();
        g.pending = None;
        return Ok(format!("Уже авторизован: {}", me_name));
    }

    let token = client
        .request_login_code(phone_clean)
        .await
        .map_err(|e| format!("Ошибка отправки кода: {}", e))?;

    let mut g = mt_state().lock().await;
    g.pending = Some(PendingAuth {
        client,
        login_token: Some(token),
        password_token: None,
    });
    Ok("Код подтверждения отправлен в Telegram! Введи его и нажми «Войти».".to_string())
}

pub async fn complete_sign_in(code: &str, password: &str) -> Result<(String, bool), String> {
    // Returns (message, need_password)
    let mut g = mt_state().lock().await;
    let Some(mut pend) = g.pending.take() else {
        if g.authorized {
            return Ok((format!("Уже авторизован: {}", g.user_label), false));
        }
        return Err("Сначала нажми «Отправить код»".to_string());
    };

    let sign_res = if let Some(pw_tok) = pend.password_token.take() {
        let pw = password.trim();
        if pw.is_empty() {
            pend.password_token = Some(pw_tok);
            g.pending = Some(pend);
            return Ok(("Введи облачный пароль (2FA) и нажми «Войти»".to_string(), true));
        }
        pend.client.check_password(pw_tok, pw).await
    } else if let Some(l_tok) = pend.login_token.take() {
        let c_clean = code.trim();
        if c_clean.is_empty() {
            pend.login_token = Some(l_tok);
            g.pending = Some(pend);
            return Err("Введи код из Telegram".to_string());
        }
        pend.client.sign_in(&l_tok, c_clean).await
    } else {
        return Err("Нет активной сессии входа — нажми «Отправить код» снова".to_string());
    };

    match sign_res {
        Ok(user) => {
            let label = format!(
                "{}{}",
                user.first_name(),
                user.username().map(|u| format!(" (@{})", u)).unwrap_or_default()
            );
            pend.client
                .session()
                .save_to_file(session_path())
                .map_err(|e| format!("Не удалось сохранить сессию: {}", e))?;
            g.client = Some(pend.client);
            g.authorized = true;
            g.user_label = label.clone();
            g.pending = None;
            info!("[TG MTProto] Authorized as {}", label);
            Ok((format!("✅ Telegram MTProto авторизован: {}", label), false))
        }
        Err(SignInError::PasswordRequired(pw_tok)) => {
            let pw = password.trim();
            if !pw.is_empty() {
                match pend.client.check_password(pw_tok, pw).await {
                    Ok(user) => {
                        let label = format!(
                            "{}{}",
                            user.first_name(),
                            user.username().map(|u| format!(" (@{})", u)).unwrap_or_default()
                        );
                        let _ = pend.client.session().save_to_file(session_path());
                        g.client = Some(pend.client);
                        g.authorized = true;
                        g.user_label = label.clone();
                        g.pending = None;
                        info!("[TG MTProto] Authorized (2FA) as {}", label);
                        return Ok((format!("✅ Telegram MTProto авторизован: {}", label), false));
                    }
                    Err(e) => {
                        return Err(format!("Неверный пароль 2FA: {}", e));
                    }
                }
            }
            pend.password_token = Some(pw_tok);
            g.pending = Some(pend);
            Ok(("🔒 Включён облачный пароль (2FA). Введи пароль и нажми «Войти».".to_string(), true))
        }
        Err(SignInError::InvalidCode) => {
            Err("Неверный код подтверждения. Запроси код заново.".to_string())
        }
        Err(e) => Err(format!("Ошибка входа: {}", e)),
    }
}

async fn ensure_authorized_client(cfg: &AppConfig) -> Option<Client> {
    if cfg.tg_mtproto_api_id <= 0 || cfg.tg_mtproto_api_hash.trim().is_empty() {
        return None;
    }
    let mut g = mt_state().lock().await;
    if let Some(ref c) = g.client {
        if g.authorized {
            return Some(c.clone());
        }
    }
    if !session_path().exists() {
        return None;
    }
    match connect_raw_client(cfg.tg_mtproto_api_id, &cfg.tg_mtproto_api_hash).await {
        Ok(c) => {
            if c.is_authorized().await.unwrap_or(false) {
                let label = match c.get_me().await {
                    Ok(me) => format!(
                        "{}{}",
                        me.first_name(),
                        me.username().map(|u| format!(" (@{})", u)).unwrap_or_default()
                    ),
                    Err(_) => "Авторизован".to_string(),
                };
                info!("[TG MTProto] Reconnected saved session ({})", label);
                g.client = Some(c.clone());
                g.authorized = true;
                g.user_label = label;
                Some(c)
            } else {
                None
            }
        }
        Err(e) => {
            warn!("[TG MTProto] Reconnect error: {}", e);
            None
        }
    }
}

// ---------- Pure Rust .xlsx parser for ZOE Alarm spreadsheets ----------

fn excel_serial_to_date(serial: f64) -> Option<String> {
    if !(40000.0..=60000.0).contains(&serial) {
        return None;
    }
    let days = serial.floor() as i64;
    let base = NaiveDate::from_ymd_opt(1899, 12, 30)?;
    let d = base + chrono::Duration::days(days);
    Some(d.format("%d.%m.%Y").to_string())
}

fn excel_fraction_to_time(val: f64) -> Option<String> {
    if val < 0.0 || !val.is_finite() {
        return None;
    }
    // Excel encodes 24:00 as exactly 1.0 (1 full day)
    if (val - 1.0).abs() < 1e-6 {
        return Some("24:00".to_string());
    }
    let frac = val.fract();
    // If val is a pure integer >= 2 (e.g., an integer serial date with no time part), skip
    if val >= 2.0 && frac < 1e-6 {
        return None;
    }
    let total_mins = (frac * 24.0 * 60.0).round() as u32;
    if total_mins >= 24 * 60 {
        return Some("24:00".to_string());
    }
    let hh = total_mins / 60;
    let mm = total_mins % 60;
    let _ = NaiveTime::from_hms_opt(hh, mm, 0)?;
    Some(format!("{:02}:{:02}", hh, mm))
}

fn cell_to_text(cell: &Data, is_date_col: bool, is_time_col: bool) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Int(i) => {
            if is_date_col && (40000..=60000).contains(i) {
                if let Some(d) = excel_serial_to_date(*i as f64) {
                    return d;
                }
            }
            if is_time_col && *i == 1 {
                return "24:00".to_string();
            }
            i.to_string()
        }
        Data::Float(f) => {
            if is_date_col {
                if let Some(d) = excel_serial_to_date(*f) {
                    return d;
                }
            }
            if is_time_col {
                if let Some(t) = excel_fraction_to_time(*f) {
                    return t;
                }
            }
            if (f.fract()).abs() < 1e-9 {
                format!("{}", *f as i64)
            } else {
                format!("{}", f)
            }
        }
        Data::DateTime(dt) => {
            let v = dt.as_f64();
            if is_time_col {
                excel_fraction_to_time(v).unwrap_or_default()
            } else if let Some(d) = excel_serial_to_date(v) {
                d
            } else {
                String::new()
            }
        }
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.trim().to_string(),
        Data::Bool(b) => b.to_string(),
        Data::Error(_) => String::new(),
    }
}

/// Extracts (date, time) if a single Excel cell holds both (e.g. DateTime serial with fraction or "17.12.26 08:00").
fn cell_datetime_parts(cell: &Data) -> (String, String) {
    match cell {
        Data::DateTime(dt) => {
            let v = dt.as_f64();
            let d = excel_serial_to_date(v).unwrap_or_default();
            let t = if v.fract() > 1e-6 || (v - 1.0).abs() < 1e-6 {
                excel_fraction_to_time(v).unwrap_or_default()
            } else {
                String::new()
            };
            (d, t)
        }
        Data::Float(f) => {
            let d = excel_serial_to_date(*f).unwrap_or_default();
            let t = if (*f < 2.0) || f.fract() > 1e-6 {
                excel_fraction_to_time(*f).unwrap_or_default()
            } else {
                String::new()
            };
            (d, t)
        }
        Data::Int(i) => {
            let d = if (40000..=60000).contains(i) {
                excel_serial_to_date(*i as f64).unwrap_or_default()
            } else {
                String::new()
            };
            (d, String::new())
        }
        Data::String(s) | Data::DateTimeIso(s) | Data::DurationIso(s) => {
            extract_date_and_time_from_cell(s)
        }
        _ => (String::new(), String::new()),
    }
}

pub fn parse_zoe_alarm_xlsx(
    path: &Path,
    override_end: Option<(String, String)>,
) -> Result<Vec<PlannedOutageEntry>, String> {
    parse_zoe_alarm_xlsx_with_fallback(path, override_end, None)
}

pub fn parse_zoe_alarm_xlsx_with_fallback(
    path: &Path,
    override_end: Option<(String, String)>,
    caption_fallback_end: Option<(String, String)>,
) -> Result<Vec<PlannedOutageEntry>, String> {
    let mut wb = open_workbook_auto(path).map_err(|e| format!("XLSX open err: {}", e))?;
    let mut entries = Vec::new();

    for sheet_name in wb.sheet_names().to_vec() {
        let Ok(range) = wb.worksheet_range(&sheet_name) else {
            continue;
        };

        let rows_vec: Vec<&[Data]> = range.rows().collect();
        if rows_vec.is_empty() {
            continue;
        }

        // Locate header row containing "Вулиця"
        let mut header_row_idx: Option<usize> = None;
        let mut col_street = 2usize;
        let mut col_bld = 3usize;
        let mut col_reason = 4usize;
        let mut col_ds = 5usize;
        let mut col_ts = 6usize;
        let mut col_de = 7usize;
        let mut col_te = 8usize;

        for (r_idx, row) in rows_vec.iter().enumerate().take(15) {
            for (c_idx, cell) in row.iter().enumerate() {
                let txt = cell_to_text(cell, false, false).to_lowercase();
                if txt.contains("вулиц") || txt == "улица" || txt.contains("улиц") {
                    header_row_idx = Some(r_idx);
                    col_street = c_idx;
                    col_bld = c_idx + 1;
                    col_reason = c_idx + 2;
                    col_ds = c_idx + 3;
                    col_ts = c_idx + 4;
                    col_de = c_idx + 5;
                    col_te = c_idx + 6;
                    break;
                }
            }
            if header_row_idx.is_some() {
                break;
            }
        }

        // Dynamic column detection from main header row + sub-header row ("Дата / Час / Дата / Час")
        let mut start_row = header_row_idx.map(|r| r + 1).unwrap_or(0);
        if let Some(hr) = header_row_idx {
            let hrow = rows_vec[hr];
            let mut found_start_group: Option<usize> = None;
            let mut found_end_group: Option<usize> = None;
            for (c_idx, cell) in hrow.iter().enumerate() {
                if c_idx <= col_street {
                    continue;
                }
                let txt = cell_to_text(cell, false, false).to_lowercase();
                if txt.contains("буд") || txt.contains("дом") {
                    col_bld = c_idx;
                } else if txt.contains("причин") || txt.contains("вид робіт") || txt.contains("вид робот") || txt.contains("характер") {
                    col_reason = c_idx;
                } else if txt.contains("почат") && found_start_group.is_none() {
                    found_start_group = Some(c_idx);
                } else if (txt.contains("віднов") || txt.contains("закінч") || txt.contains("заверш") || txt.contains("орієнтов"))
                    && found_end_group.is_none()
                {
                    found_end_group = Some(c_idx);
                }
            }
            if let Some(sg) = found_start_group {
                col_ds = sg;
                col_ts = sg + 1;
            }
            if let Some(eg) = found_end_group {
                col_de = eg;
                col_te = eg + 1;
            }

            // Inspect sub-header row (hr + 1) for explicit "Дата" / "Час" labels
            if let Some(subrow) = rows_vec.get(hr + 1) {
                let mut date_cols: Vec<usize> = Vec::new();
                let mut time_cols: Vec<usize> = Vec::new();
                for (c_idx, cell) in subrow.iter().enumerate() {
                    let txt = cell_to_text(cell, false, false).to_lowercase();
                    if txt.contains("дата") {
                        date_cols.push(c_idx);
                    } else if txt.contains("час") || txt.contains("время") {
                        time_cols.push(c_idx);
                    }
                }
                if !date_cols.is_empty() || !time_cols.is_empty() {
                    if let Some(&d1) = date_cols.first() {
                        col_ds = d1;
                    }
                    if let Some(&t1) = time_cols.first() {
                        col_ts = t1;
                    }
                    if let Some(&d2) = date_cols.get(1) {
                        col_de = d2;
                    } else if let Some(eg) = found_end_group {
                        col_de = eg;
                    }
                    if let Some(&t2) = time_cols.get(1) {
                        col_te = t2;
                    } else if date_cols.len() >= 2 {
                        col_te = date_cols[1] + 1;
                    }
                    // Skip the sub-header row itself
                    start_row = hr + 2;
                }
            }
        }

        let mut last_reason = String::new();
        let mut last_ds = String::new();
        let mut last_ts = String::new();
        let mut last_de = String::new();
        let mut last_te = String::new();

        for row in rows_vec.iter().skip(start_row) {
            let get = |idx: usize, is_d: bool, is_t: bool| -> String {
                row.get(idx)
                    .map(|c| cell_to_text(c, is_d, is_t))
                    .unwrap_or_default()
            };

            let street = get(col_street, false, false);
            let st_low = street.to_lowercase();
            if street.is_empty() || st_low.contains("вулиц") || st_low == "дата" || st_low == "улица" {
                continue;
            }
            let buildings = get(col_bld, false, false);
            let mut reason = get(col_reason, false, false);

            let (ds_p, ds_t) = row.get(col_ds).map(cell_datetime_parts).unwrap_or_default();
            let mut ds = if !ds_p.is_empty() {
                ds_p
            } else {
                normalize_zoe_date(&get(col_ds, true, false))
            };
            let mut ts = normalize_zoe_time(&get(col_ts, false, true));
            if ts.is_empty() && !ds_t.is_empty() {
                ts = ds_t;
            }

            let (de_p, de_t) = row.get(col_de).map(cell_datetime_parts).unwrap_or_default();
            let mut de = if !de_p.is_empty() {
                de_p
            } else {
                normalize_zoe_date(&get(col_de, true, false))
            };
            let mut te = normalize_zoe_time(&get(col_te, false, true));
            if te.is_empty() && !de_t.is_empty() {
                te = de_t;
            }

            // Forward-fill vertically merged Excel cells within this sheet
            if !reason.is_empty() {
                last_reason = reason.clone();
            } else {
                reason = last_reason.clone();
            }
            if !ds.is_empty() { last_ds = ds.clone(); } else { ds = last_ds.clone(); }
            if !ts.is_empty() { last_ts = ts.clone(); } else { ts = last_ts.clone(); }
            if !de.is_empty() { last_de = de.clone(); } else { de = last_de.clone(); }
            if !te.is_empty() { last_te = te.clone(); } else { te = last_te.clone(); }

            // Fill from Telegram post caption if the spreadsheet left end time/date blank
            if let Some((ref cde, ref cte)) = caption_fallback_end {
                if te.is_empty() && !cte.is_empty() {
                    te = cte.clone();
                }
                if de.is_empty() && !cde.is_empty() {
                    de = cde.clone();
                }
            }

            // Explicit reply extension ("Продовжено до ...") always overrides original end time
            if let Some((ref ode, ref ote)) = override_end {
                if !ode.is_empty() {
                    de = ode.clone();
                }
                if !ote.is_empty() {
                    te = ote.clone();
                    if ode.is_empty() && !ds.is_empty() {
                        de = infer_end_date(&ds, &ts, &te);
                    }
                }
            }

            // Infer end date from start date if time_end is known but date_end was omitted
            if de.is_empty() && !te.is_empty() && !ds.is_empty() {
                de = infer_end_date(&ds, &ts, &te);
            }

            let start_dt = parse_ddmmyyyy_hhmm(&ds, &ts);
            let end_dt = parse_ddmmyyyy_hhmm(&de, &te);
            let r_low = reason.to_lowercase();
            let now_check = chrono::Local::now().naive_local();
            let starts_in_future = start_dt
                .map(|s| s > now_check + chrono::Duration::minutes(15))
                .unwrap_or(false);
            let is_emergency = !starts_in_future
                && !r_low.contains("план")
                && !r_low.contains("термін")
                && (r_low.contains("авар")
                    || r_low.contains("пошкодж")
                    || r_low.contains("технолог")
                    || r_low.contains("знеструм")
                    || r_low.is_empty());
            let (main_stems, alias_stems) = extract_street_stems(&street);

            entries.push(PlannedOutageEntry {
                street,
                buildings,
                work_type: if reason.is_empty() { "Аварійне відключення".to_string() } else { reason },
                date_start: ds,
                time_start: ts,
                date_end: de,
                time_end: te,
                is_emergency,
                start_dt,
                end_dt,
                main_stems,
                alias_stems,
            });
        }
    }

    Ok(entries)
}

fn extract_extension_from_text(txt: &str) -> Option<(String, String)> {
    let low = txt.to_lowercase();
    let markers = [
        "продовжено до",
        "орієнтовно до",
        "орієнтовний час відновлення",
        "відновлення електропостачання до",
        "відновлення електропостачання о",
        "відновлення до",
        "відновлення о",
        "до ",
    ];
    let mut found_rest: Option<&str> = None;
    for mk in markers {
        if let Some(idx) = low.find(mk) {
            if mk == "до "
                && !low.contains("продовж")
                && !low.contains("зміна")
                && !low.contains("відновлен")
                && !low.contains("орієнтов")
            {
                continue;
            }
            found_rest = Some(&txt[idx + mk.len()..]);
            break;
        }
    }
    let rest = found_rest?;
    let mut t_end = String::new();
    let mut d_end = String::new();
    for tok in rest.split_whitespace().take(10) {
        if t_end.is_empty() {
            let norm_t = normalize_zoe_time(tok);
            if norm_t.len() == 5 && norm_t.contains(':') {
                t_end = norm_t;
                continue;
            }
        }
        if d_end.is_empty() {
            let norm_d = normalize_zoe_date(tok);
            if norm_d.len() == 10 {
                d_end = norm_d;
            }
        }
        if !t_end.is_empty() && !d_end.is_empty() {
            break;
        }
    }
    if !t_end.is_empty() {
        Some((d_end, t_end))
    } else {
        None
    }
}

pub async fn fetch_zoe_alarm_xlsx_full(
    cfg: &AppConfig,
    force_refresh: bool,
) -> Result<ZoeAlarmSyncResult, String> {
    if !force_refresh {
        let g = xlsx_cache().read().await;
        if let Some(ref c) = *g {
            if c.fetched_at.elapsed() < Duration::from_secs(XLSX_SYNC_TTL_SECS) {
                return Ok(c.result.clone());
            }
        }
    }

    let stale_result: ZoeAlarmSyncResult = {
        let g = xlsx_cache().read().await;
        g.as_ref().map(|c| c.result.clone()).unwrap_or_default()
    };

    let mut client_opt = ensure_authorized_client(cfg).await;
    if client_opt.is_none() {
        return Ok(stale_result);
    }

    let mut client = client_opt.take().unwrap();
    let mut msgs = Vec::new();
    let mut fetch_ok = false;

    for attempt in 0..2 {
        match client.resolve_username("zoe_alarm").await {
            Ok(Some(chat)) => {
                let mut tmp = Vec::new();
                let mut iter = client.iter_messages(&chat).limit(200);
                let mut iter_err = false;
                loop {
                    match iter.next().await {
                        Ok(Some(m)) => tmp.push(m),
                        Ok(None) => break,
                        Err(e) => {
                            warn!("[TG MTProto] iter_messages error (attempt {}): {}", attempt + 1, e);
                            iter_err = true;
                            break;
                        }
                    }
                }
                if !iter_err && !tmp.is_empty() {
                    msgs = tmp;
                    fetch_ok = true;
                    break;
                }
            }
            Ok(None) => {
                warn!("[TG MTProto] @zoe_alarm not found (attempt {})", attempt + 1);
            }
            Err(e) => {
                warn!("[TG MTProto] resolve @zoe_alarm error (attempt {}): {}", attempt + 1, e);
            }
        }

        if attempt == 0 {
            {
                let mut g = mt_state().lock().await;
                g.client = None;
            }
            info!("[TG MTProto] Reconnecting MTProto session after idle drop...");
            if let Some(fresh) = ensure_authorized_client(cfg).await {
                client = fresh;
            } else {
                break;
            }
        }
    }

    if !fetch_ok {
        if !stale_result.active_entries.is_empty() || !stale_result.recently_expired_entries.is_empty() {
            warn!(
                "[TG MTProto] Returning {} cached .xlsx rows after transient error",
                stale_result.active_entries.len()
            );
            return Ok(stale_result);
        }
        return Err("MTProto: не удалось прочитать @zoe_alarm после переподключения".to_string());
    }

    // Build parent reply map so multi-hop replies (Reply 2 -> Reply 1 -> XLSX) resolve to the root .xlsx message
    let mut parent_map: HashMap<i32, i32> = HashMap::new();
    for m in &msgs {
        if let Some(rid) = m.reply_to_message_id() {
            parent_map.insert(m.id(), rid);
        }
    }
    let resolve_root = |start_id: i32| -> i32 {
        let mut cur = start_id;
        for _ in 0..8 {
            if let Some(&p) = parent_map.get(&cur) {
                if p == cur { break; }
                cur = p;
            } else {
                break;
            }
        }
        cur
    };

    let mut restored_ids: HashSet<i32> = HashSet::new();
    let mut ext_by_id: HashMap<i32, (String, String)> = HashMap::new();

    for m in &msgs {
        let txt = m.text();
        let low = txt.to_lowercase();
        if let Some(reply_id) = m.reply_to_message_id() {
            let root_id = resolve_root(reply_id);
            if low.contains("електропостачання відновлено") || low.contains("живлення відновлено") {
                restored_ids.insert(reply_id);
                restored_ids.insert(root_id);
            } else if let Some(ext) = extract_extension_from_text(txt) {
                ext_by_id.entry(reply_id).or_insert_with(|| ext.clone());
                ext_by_id.entry(root_id).or_insert(ext);
            }
        }
    }

    let now_naive = chrono::Local::now().naive_local();
    let recent_cutoff = now_naive - chrono::Duration::hours(18);
    let mut result = ZoeAlarmSyncResult::default();
    let mut files_parsed = 0usize;
    let cache_dir = xlsx_cache_dir();

    for m in &msgs {
        let Some(Media::Document(doc)) = m.media() else {
            continue;
        };
        let fname = doc.name().to_string();
        let fname_low = fname.to_lowercase();
        if !fname_low.ends_with(".xlsx") && !fname_low.ends_with(".xls") {
            continue;
        }
        let txt_low = m.text().to_lowercase();
        let is_zaporizhzhia = fname_low.contains("змем")
            || fname_low.contains("zmem")
            || fname_low.contains("запоріж")
            || txt_low.contains("запоріж")
            || txt_low.contains("змем");
        if !is_zaporizhzhia {
            continue;
        }

        let safe_name: String = fname
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' })
            .collect();
        let local_path = cache_dir.join(format!("{}_{}", m.id(), safe_name));

        // If this .xlsx was explicitly marked restored, record its streets (if already cached locally)
        // so stale Свод_план rows can be cleaned up without showing "(до восстановления)" forever
        if restored_ids.contains(&m.id()) {
            let age_secs = chrono::Utc::now().timestamp() - m.date().timestamp();
            if !local_path.exists() && age_secs < 36 * 3600 {
                let _ = client
                    .download_media(&grammers_client::types::Downloadable::Media(Media::Document(doc)), &local_path)
                    .await;
            }
            if local_path.exists() {
                if let Ok(parsed) = parse_zoe_alarm_xlsx(&local_path, None) {
                    for e in parsed {
                        result.restored_streets.insert((norm_cyr(&e.street), e.date_start));
                    }
                }
            }
            continue;
        }

        if !local_path.exists() {
            if let Err(e) = client
                .download_media(&grammers_client::types::Downloadable::Media(Media::Document(doc)), &local_path)
                .await
            {
                warn!("[TG MTProto] Failed to download {}: {}", fname, e);
                continue;
            }
            info!("[TG MTProto] Downloaded @zoe_alarm file: {}", fname);
        }

        let ext_override = ext_by_id.get(&m.id()).cloned();
        let caption_fallback = extract_extension_from_text(m.text());
        match parse_zoe_alarm_xlsx_with_fallback(&local_path, ext_override, caption_fallback) {
            Ok(parsed) => {
                let mut kept_active = 0usize;
                let mut kept_recent_exp = 0usize;
                let mut missing_end_logged = false;
                for e in parsed {
                    if e.time_end.is_empty() && !missing_end_logged {
                        missing_end_logged = true;
                        warn!(
                            "[TG MTProto] File {} produced row without time_end: street='{}' start='{} {}' reason='{}'",
                            fname, e.street, e.date_start, e.time_start, e.work_type
                        );
                    }
                    if let Some(end_dt) = e.end_dt {
                        if end_dt < now_naive {
                            if end_dt >= recent_cutoff {
                                result.recently_expired_entries.push(e);
                                kept_recent_exp += 1;
                            }
                            continue;
                        }
                    }
                    result.active_entries.push(e);
                    kept_active += 1;
                }
                if kept_active > 0 || kept_recent_exp > 0 {
                    files_parsed += 1;
                    info!(
                        "[TG MTProto] Parsed {} -> {} active, {} recently-expired rows",
                        fname, kept_active, kept_recent_exp
                    );
                }
            }
            Err(e) => warn!("[TG MTProto] XLSX parse error ({}): {}", fname, e),
        }
    }

    let cache = Arc::new(XlsxOutageCache {
        fetched_at: Instant::now(),
        result: result.clone(),
        files_parsed,
    });
    *xlsx_cache().write().await = Some(cache);

    Ok(result)
}

pub async fn fetch_zoe_alarm_xlsx_outages(
    cfg: &AppConfig,
    force_refresh: bool,
) -> Result<Vec<PlannedOutageEntry>, String> {
    fetch_zoe_alarm_xlsx_full(cfg, force_refresh)
        .await
        .map(|r| r.active_entries)
}

static MT_RUNTIME_CREDS: OnceLock<RwLock<(i32, String)>> = OnceLock::new();

fn mt_runtime_creds() -> &'static RwLock<(i32, String)> {
    MT_RUNTIME_CREDS.get_or_init(|| RwLock::new((0, String::new())))
}

pub async fn set_runtime_creds(api_id: i32, api_hash: &str) {
    let mut g = mt_runtime_creds().write().await;
    *g = (api_id, api_hash.trim().to_string());
}

pub async fn fetch_zoe_alarm_xlsx_full_using_saved_cfg(
    force_refresh: bool,
) -> Result<ZoeAlarmSyncResult, String> {
    let (api_id, api_hash) = mt_runtime_creds().read().await.clone();
    if api_id <= 0 || api_hash.is_empty() {
        return Ok(ZoeAlarmSyncResult::default());
    }
    let mut cfg = AppConfig::default();
    cfg.tg_mtproto_api_id = api_id;
    cfg.tg_mtproto_api_hash = api_hash;
    fetch_zoe_alarm_xlsx_full(&cfg, force_refresh).await
}

#[allow(dead_code)]
pub async fn fetch_zoe_alarm_xlsx_using_saved_cfg(
    force_refresh: bool,
) -> Result<Vec<PlannedOutageEntry>, String> {
    fetch_zoe_alarm_xlsx_full_using_saved_cfg(force_refresh)
        .await
        .map(|r| r.active_entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_time_and_date_normalization() {
        assert_eq!(normalize_zoe_time("0-12"), "00:12");
        assert_eq!(normalize_zoe_time("19-38"), "19:38");
        assert_eq!(normalize_zoe_time("23-00"), "23:00");
        assert_eq!(normalize_zoe_time("08\u{2013}00"), "08:00");
        assert_eq!(normalize_zoe_time("до 08-00."), "08:00");
        assert_eq!(normalize_zoe_time("1899-12-30T08:00:00.000Z"), "08:00");
        assert_eq!(normalize_zoe_time("17.12.26 10:00"), "10:00");
        assert_eq!(normalize_zoe_time("до відновлення"), "");
        assert_eq!(normalize_zoe_date("15.12.26"), "15.12.2026");
        assert_eq!(normalize_zoe_date("17.12.26 10:00"), "17.12.2026");
        assert_eq!(normalize_zoe_date("2026-12-16T00:00:00.000Z"), "16.12.2026");
        assert_eq!(normalize_zoe_date("1899-12-30T08:00:00.000Z"), "");
        assert_eq!(excel_fraction_to_time(1.0), Some("24:00".to_string()));
        assert_eq!(excel_fraction_to_time(8.0 / 24.0), Some("08:00".to_string()));
        assert_eq!(infer_end_date("16.12.2026", "23:30", "10:00"), "17.12.2026");
        assert_eq!(infer_end_date("17.12.2026", "00:50", "08:00"), "17.12.2026");
    }

    #[test]
    fn test_extract_extension_from_text() {
        assert_eq!(
            extract_extension_from_text("Аварійні роботи продовжено до 08-00."),
            Some((String::new(), "08:00".to_string()))
        );
        assert_eq!(
            extract_extension_from_text("Орієнтовно до 10\u{2013}00 17.12.2026"),
            Some(("17.12.2026".to_string(), "10:00".to_string()))
        );
        assert_eq!(
            extract_extension_from_text("Орієнтовний час відновлення — 12:30 год."),
            Some((String::new(), "12:30".to_string()))
        );
    }

    #[test]
    fn test_parse_real_uploaded_zoe_xlsx_files() {
        let p1 = Path::new("/working_dir/c_6357077695b139df/user_uploaded_files/ttl=63d/user_uploaded/Перерви_в_ел_постач_ЗМЕМ_ПСР_7_15_12_26.xlsx");
        if p1.exists() {
            let rows = parse_zoe_alarm_xlsx(p1, None).expect("parse p1");
            assert!(!rows.is_empty(), "p1 should have rows");
            for r in &rows {
                assert_eq!(r.date_start, "15.12.2026");
                assert_eq!(r.time_start, "00:12");
                assert_eq!(r.date_end, "15.12.2026");
                assert_eq!(r.time_end, "12:00");
                assert!(r.end_dt.is_some());
            }
        }
        let p2 = Path::new("/working_dir/c_6357077695b139df/user_uploaded_files/ttl=63d/user_uploaded/Перерви_в_ел_постач_ЗМЕМ_ПБ_6_16_12_26.xlsx");
        if p2.exists() {
            let rows = parse_zoe_alarm_xlsx(p2, None).expect("parse p2");
            assert!(!rows.is_empty(), "p2 should have rows");
            for r in &rows {
                assert_eq!(r.date_start, "16.12.2026");
                assert_eq!(r.time_start, "19:38");
                assert_eq!(r.date_end, "16.12.2026");
                assert_eq!(r.time_end, "23:00");
                assert!(r.end_dt.is_some());
            }
        }
    }
}
