use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::config::AppConfig;
use crate::state::AppState;

#[derive(Debug, Clone)]
pub struct UserSideTask {
    pub id: u64,
    pub type_name: String,
    #[allow(dead_code)]
    pub state_id: i64,
    pub state_name: String,
    pub description: String,
    pub address: String,
    pub customer: String,
    pub phone: String,
    pub date_do: String,
    #[allow(dead_code)]
    pub date_add: String,
    pub assignees: Vec<String>,
    pub customer_ids: Vec<i64>,
    pub is_expired: bool,
    pub power_info: String,
}

#[derive(Debug, Clone, Default)]
pub struct UserSideCatalogs {
    pub states: HashMap<i64, String>,
    pub types: HashMap<i64, String>,
    pub employees: HashMap<i64, String>,
    pub done_state_id: Option<i64>,
    pub in_progress_state_id: Option<i64>,
    pub postponed_state_id: Option<i64>,
    pub open_state_ids: Vec<i64>,
}

fn build_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn normalize_base_url(raw: &str) -> String {
    let s = raw.trim().trim_end_matches('/');
    if s.is_empty() {
        return String::new();
    }
    if let Some(idx) = s.find("/oper") {
        s[..idx].trim_end_matches('/').to_string()
    } else if let Some(idx) = s.find("/api.php") {
        s[..idx].trim_end_matches('/').to_string()
    } else {
        s.to_string()
    }
}

pub fn task_web_url(cfg: &AppConfig, task_id: u64) -> String {
    let base = normalize_base_url(&cfg.userside_url);
    format!("{}/oper/?core_section=task&action=show&id={}", base, task_id)
}

async fn us_api_get(
    cfg: &AppConfig,
    cat: &str,
    action: &str,
    params: &[(&str, String)],
) -> Result<Value, String> {
    let base = normalize_base_url(&cfg.userside_url);
    if base.is_empty() {
        return Err("Не указан URL UserSide в настройках".to_string());
    }
    let key = cfg.userside_api_key.trim();
    if key.is_empty() {
        return Err("Не указан API-ключ UserSide в настройках".to_string());
    }

    let url = format!("{}/api.php", base);
    let mut query: Vec<(String, String)> = vec![
        ("key".to_string(), key.to_string()),
        ("cat".to_string(), cat.to_string()),
        ("action".to_string(), action.to_string()),
    ];
    for (k, v) in params {
        if !v.is_empty() {
            query.push(((*k).to_string(), v.clone()));
        }
    }

    let client = build_client();
    let resp = client
        .get(&url)
        .query(&query)
        .send()
        .await
        .map_err(|e| format!("UserSide HTTP error: {}", e))?;

    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("UserSide read error: {}", e))?;

    if !status.is_success() {
        return Err(format!(
            "UserSide HTTP {}: {}",
            status,
            text.chars().take(160).collect::<String>()
        ));
    }

    let val: Value = serde_json::from_str(&text).map_err(|e| {
        format!(
            "UserSide JSON error ({}): {}",
            e,
            text.chars().take(160).collect::<String>()
        )
    })?;

    if let Some(res) = val.get("Result").or_else(|| val.get("result")).and_then(|v| v.as_str()) {
        if res.eq_ignore_ascii_case("ERROR") {
            let err_txt = val
                .get("ErrorText")
                .or_else(|| val.get("error_text"))
                .or_else(|| val.get("error"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown API error");
            return Err(format!("UserSide API ERROR: {}", err_txt));
        }
    }
    Ok(val)
}

fn extract_payload(val: &Value) -> &Value {
    val.get("Data")
        .or_else(|| val.get("data"))
        .unwrap_or(val)
}

fn val_to_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().map(|u| u as i64))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn val_to_string(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        s.trim().to_string()
    } else if let Some(n) = v.as_i64() {
        n.to_string()
    } else if let Some(n) = v.as_u64() {
        n.to_string()
    } else {
        String::new()
    }
}

fn strip_html_compact(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#047;", "/")
        .replace("&#47;", "/")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub async fn fetch_catalogs(cfg: &AppConfig) -> Result<UserSideCatalogs, String> {
    let mut cat = UserSideCatalogs::default();

    // 1. Task states catalog
    if let Ok(v) = us_api_get(cfg, "task", "get_catalog_state", &[]).await {
        let data = extract_payload(&v);
        let iter_entries: Vec<(Option<i64>, &Value)> = if let Some(map) = data.as_object() {
            map.iter()
                .map(|(k, item)| (k.parse::<i64>().ok(), item))
                .collect()
        } else if let Some(arr) = data.as_array() {
            arr.iter().map(|item| (None, item)).collect()
        } else {
            Vec::new()
        };

        for (key_id, item) in iter_entries {
            let id = item
                .get("id")
                .and_then(val_to_i64)
                .or(key_id)
                .unwrap_or(-1);
            if id < 0 {
                continue;
            }
            let name = item
                .get("name")
                .or_else(|| item.get("title"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let low = name.to_lowercase();
            let role = item.get("role").and_then(val_to_i64).unwrap_or(-1);

            cat.states.insert(id, name.clone());

            let is_done = role == 2
                || low == "выполнено"
                || low == "виконано"
                || low.starts_with("выполнен")
                || low.starts_with("виконан")
                || low.contains("закрыт");
            let is_cancelled = low.contains("отмен") || low.contains("скасован") || low.contains("удален");
            let is_in_prog = low.contains("выполняет")
                || low.contains("виконуєт")
                || low.contains("в работе")
                || low.contains("в роботі");
            let is_postponed = low.contains("отложен") || low.contains("відкладен");

            if is_done && cat.done_state_id.is_none() {
                cat.done_state_id = Some(id);
            }
            if is_in_prog && cat.in_progress_state_id.is_none() {
                cat.in_progress_state_id = Some(id);
            }
            if is_postponed && cat.postponed_state_id.is_none() {
                cat.postponed_state_id = Some(id);
            }
            if !is_done && !is_cancelled {
                cat.open_state_ids.push(id);
            }
        }
    }

    // Sensible UserSide defaults if catalog didn't return states
    if cat.done_state_id.is_none() {
        cat.done_state_id = Some(2);
    }

    // 2. Task types catalog
    if let Ok(v) = us_api_get(cfg, "task", "get_catalog_type", &[]).await {
        let data = extract_payload(&v);
        if let Some(map) = data.as_object() {
            for (k, item) in map {
                let id = item
                    .get("id")
                    .and_then(val_to_i64)
                    .or_else(|| k.parse::<i64>().ok())
                    .unwrap_or(-1);
                let name = item
                    .get("name")
                    .or_else(|| item.get("title"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if id >= 0 && !name.is_empty() {
                    cat.types.insert(id, name);
                }
            }
        } else if let Some(arr) = data.as_array() {
            for item in arr {
                if let Some(id) = item.get("id").and_then(val_to_i64) {
                    let name = item
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !name.is_empty() {
                        cat.types.insert(id, name);
                    }
                }
            }
        }
    }

    // 3. Employees directory
    if let Ok(v) = us_api_get(cfg, "employee", "get_data", &[]).await {
        let data = extract_payload(&v);
        if let Some(map) = data.as_object() {
            for (k, item) in map {
                let id = item
                    .get("id")
                    .and_then(val_to_i64)
                    .or_else(|| k.parse::<i64>().ok())
                    .unwrap_or(-1);
                let name = item
                    .get("name")
                    .or_else(|| item.get("short_name"))
                    .or_else(|| item.get("fio"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if id >= 0 && !name.is_empty() {
                    cat.employees.insert(id, name);
                }
            }
        }
    }

    Ok(cat)
}

pub fn resolve_employee_id(cfg: &AppConfig, cat: &UserSideCatalogs) -> Option<i64> {
    let raw = cfg.userside_employee_filter.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(id) = raw.parse::<i64>() {
        return Some(id);
    }
    let q = raw.to_lowercase();
    cat.employees
        .iter()
        .find(|(_, name)| name.to_lowercase().contains(&q))
        .map(|(id, _)| *id)
}

fn parse_task_id_list(val: &Value) -> Vec<u64> {
    let mut ids = Vec::new();
    let cand = val
        .get("list")
        .or_else(|| val.get("List"))
        .or_else(|| val.get("data"))
        .or_else(|| val.get("Data"))
        .unwrap_or(val);

    if let Some(s) = cand.as_str() {
        for part in s.split(',') {
            if let Ok(id) = part.trim().parse::<u64>() {
                ids.push(id);
            }
        }
    } else if let Some(arr) = cand.as_array() {
        for item in arr {
            if let Some(id) = val_to_i64(item).filter(|&x| x > 0) {
                ids.push(id as u64);
            } else if let Some(id) = item.get("id").and_then(val_to_i64).filter(|&x| x > 0) {
                ids.push(id as u64);
            }
        }
    } else if let Some(map) = cand.as_object() {
        for (k, item) in map {
            if let Ok(id) = k.parse::<u64>() {
                ids.push(id);
            } else if let Some(id) = val_to_i64(item).filter(|&x| x > 0) {
                ids.push(id as u64);
            }
        }
    }
    ids
}


fn extract_text_from_any(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return strip_html_compact(s);
    }
    if let Some(obj) = v.as_object() {
        for key in [
            "fio",
            "full_name",
            "fullName",
            "name",
            "text",
            "address",
            "title",
            "customer_name",
            "value",
            "login",
        ] {
            if let Some(sub) = obj.get(key) {
                let t = extract_text_from_any(sub);
                if !t.is_empty() {
                    return t;
                }
            }
        }
        // Fallback: check nested values in map (e.g. keyed by id)
        for sub in obj.values() {
            if sub.is_object() || sub.is_array() {
                let t = extract_text_from_any(sub);
                if !t.is_empty() {
                    return t;
                }
            }
        }
    } else if let Some(arr) = v.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            let t = extract_text_from_any(item);
            if !t.is_empty() && !parts.contains(&t) {
                parts.push(t);
            }
        }
        if !parts.is_empty() {
            return parts.join(", ");
        }
    }
    String::new()
}

pub async fn fetch_raw_task_json(cfg: &AppConfig, task_id: u64) -> Result<String, String> {
    let v = us_api_get(
        cfg,
        "task",
        "show",
        &[
            ("id", task_id.to_string()),
            ("is_without_comments", "1".to_string()),
        ],
    )
    .await?;
    serde_json::to_string_pretty(&v).map_err(|e| e.to_string())
}

fn parse_single_task(item: &Value, cat: &UserSideCatalogs) -> Option<UserSideTask> {
    let id = item.get("id").and_then(val_to_i64).filter(|&x| x > 0)? as u64;

    let type_id = item
        .pointer("/type/id")
        .or_else(|| item.get("type_id"))
        .and_then(val_to_i64)
        .unwrap_or(0);
    let type_name = strip_html_compact(
        &item
            .pointer("/type/name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| cat.types.get(&type_id).cloned())
            .unwrap_or_else(|| "Задание".to_string()),
    );

    let state_id = item
        .pointer("/state/id")
        .or_else(|| item.get("state_id"))
        .and_then(val_to_i64)
        .unwrap_or(0);
    let state_name = item
        .pointer("/state/name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| cat.states.get(&state_id).cloned())
        .unwrap_or_else(|| format!("Статус #{}", state_id));

    let raw_desc = item
        .get("description")
        .or_else(|| item.get("opis"))
        .or_else(|| item.get("body"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let description = strip_html_compact(raw_desc);

    let mut address = item
        .get("address_text")
        .or_else(|| item.get("address"))
        .map(extract_text_from_any)
        .unwrap_or_default();
    if let Some(apt) = item.pointer("/address/apartment").or_else(|| item.pointer("/address/apartament")).and_then(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if !address.is_empty() && !address.contains(apt) {
            address = format!("{}, кв. {}", address, apt);
        }
    }

    let mut customer = String::new();
    for key in [
        "optional_customer_name",
        "additional_customer_data",
        "customer_data",
        "customer_name",
        "customer_fio",
        "client",
        "fio",
        "abonent",
        "customer",
        "customers",
        "object",
        "objects",
    ] {
        if let Some(v) = item.get(key) {
            let t = extract_text_from_any(v);
            if !t.is_empty() && !t.chars().all(|c| c.is_ascii_digit()) {
                customer = t;
                break;
            }
        }
    }

    let mut customer_ids: Vec<i64> = Vec::new();
    if let Some(cid) = item.get("customer_id").and_then(val_to_i64).filter(|&x| x > 0) {
        customer_ids.push(cid);
    }
    if let Some(cval) = item.get("customer").or_else(|| item.get("customers")) {
        if let Some(cid) = val_to_i64(cval).filter(|&x| x > 0) {
            customer_ids.push(cid);
        } else if let Some(arr) = cval.as_array() {
            for entry in arr {
                if let Some(cid) = val_to_i64(entry)
                    .or_else(|| entry.get("id").or_else(|| entry.get("customer_id")).and_then(val_to_i64))
                    .filter(|&x| x > 0)
                {
                    customer_ids.push(cid);
                }
                if customer.is_empty() {
                    if let Some(n) = entry
                        .get("fullName")
                        .or_else(|| entry.get("full_name"))
                        .or_else(|| entry.get("name"))
                        .and_then(|v| v.as_str())
                    {
                        customer = strip_html_compact(n);
                    }
                }
            }
        } else if let Some(map) = cval.as_object() {
            if let Some(cid) = map.get("id").or_else(|| map.get("customer_id")).and_then(val_to_i64).filter(|&x| x > 0) {
                customer_ids.push(cid);
            } else {
                for (k, entry) in map {
                    if let Some(cid) = k
                        .parse::<i64>()
                        .ok()
                        .or_else(|| entry.get("id").or_else(|| entry.get("customer_id")).and_then(val_to_i64))
                        .filter(|&x| x > 0)
                    {
                        customer_ids.push(cid);
                    }
                    if customer.is_empty() {
                        if let Some(n) = entry
                            .get("fullName")
                            .or_else(|| entry.get("full_name"))
                            .or_else(|| entry.get("name"))
                            .and_then(|v| v.as_str())
                        {
                            customer = strip_html_compact(n);
                        }
                    }
                }
            }
        }
    }
    customer_ids.sort();
    customer_ids.dedup();

    // Check node name if address/customer is empty
    if address.is_empty() && customer.is_empty() {
        if let Some(node_name) = item
            .pointer("/node/name")
            .or_else(|| item.pointer("/node/address"))
            .and_then(|v| v.as_str())
        {
            address = strip_html_compact(node_name);
        }
    }

    let mut phone = item
        .get("phone")
        .or_else(|| item.pointer("/additional_customer_data/phone"))
        .or_else(|| item.pointer("/customer/phone"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if phone.is_empty() {
        if let Some(arr) = item.pointer("/customer/phone").and_then(|v| v.as_array()) {
            let p: Vec<String> = arr
                .iter()
                .filter_map(|x| x.get("number").or(Some(x)).and_then(|n| n.as_str()))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            phone = p.join(", ");
        }
    }

    let date_do = item
        .pointer("/date/todo")
        .or_else(|| item.get("date_do"))
        .or_else(|| item.get("work_datedo"))
        .map(val_to_string)
        .unwrap_or_default();

    let date_add = item
        .pointer("/date/create")
        .or_else(|| item.get("date_add"))
        .map(val_to_string)
        .unwrap_or_default();

    let mut assignees = Vec::new();
    if let Some(staff_obj) = item.pointer("/staff/employee").or_else(|| item.get("employee")) {
        if let Some(map) = staff_obj.as_object() {
            for (k, v) in map {
                let eid = v
                    .get("employee_id")
                    .or_else(|| v.get("id"))
                    .and_then(val_to_i64)
                    .or_else(|| k.parse::<i64>().ok());
                if let Some(eid) = eid {
                    if let Some(name) = cat.employees.get(&eid) {
                        assignees.push(name.clone());
                    }
                }
            }
        } else if let Some(arr) = staff_obj.as_array() {
            for v in arr {
                if let Some(eid) = val_to_i64(v).or_else(|| v.get("id").and_then(val_to_i64)) {
                    if let Some(name) = cat.employees.get(&eid) {
                        assignees.push(name.clone());
                    }
                }
            }
        }
    }

    let is_expired = item
        .get("is_expired")
        .and_then(|v| v.as_bool().or_else(|| val_to_i64(v).map(|n| n != 0)))
        .unwrap_or(false);

    Some(UserSideTask {
        id,
        type_name,
        state_id,
        state_name,
        description,
        address,
        customer,
        phone,
        date_do,
        date_add,
        assignees,
        customer_ids,
        is_expired,
        power_info: String::new(),
    })
}

fn extract_phones_from_val(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if !t.is_empty() {
            out.push(t.to_string());
        }
    } else if let Some(arr) = v.as_array() {
        for item in arr {
            if let Some(s) = item
                .get("number")
                .or_else(|| item.get("phone"))
                .or(Some(item))
                .and_then(|x| x.as_str())
            {
                let t = s.trim();
                if !t.is_empty() {
                    out.push(t.to_string());
                }
            }
        }
    } else if let Some(map) = v.as_object() {
        for item in map.values() {
            if let Some(s) = item
                .get("number")
                .or_else(|| item.get("phone"))
                .or(Some(item))
                .and_then(|x| x.as_str())
            {
                let t = s.trim();
                if !t.is_empty() {
                    out.push(t.to_string());
                }
            }
        }
    }
    out.dedup();
    out
}

fn extract_customer_address(c: &Value) -> String {
    if let Some(s) = c
        .pointer("/address/text")
        .or_else(|| c.pointer("/address/fullName"))
        .or_else(|| c.pointer("/address/full_name"))
        .or_else(|| c.get("address_text"))
        .or_else(|| c.get("address"))
        .and_then(|v| v.as_str())
    {
        return strip_html_compact(s);
    }
    if let Some(arr) = c.get("address").and_then(|v| v.as_array()) {
        for a in arr {
            if let Some(s) = a
                .get("fullName")
                .or_else(|| a.get("full_name"))
                .or_else(|| a.get("text"))
                .or_else(|| a.get("address"))
                .and_then(|v| v.as_str())
            {
                let clean = strip_html_compact(s);
                if !clean.is_empty() {
                    return clean;
                }
            }
        }
    }
    String::new()
}

async fn enrich_tasks_with_customers(cfg: &AppConfig, tasks: &mut [UserSideTask]) {
    let mut cids: Vec<i64> = tasks
        .iter()
        .filter(|t| t.customer.is_empty() || t.address.is_empty() || t.phone.is_empty())
        .flat_map(|t| t.customer_ids.iter().copied())
        .collect();
    cids.sort();
    cids.dedup();
    if cids.is_empty() {
        return;
    }

    let id_csv = cids
        .iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let v = match us_api_get(cfg, "customer", "get_data", &[("customer_id", id_csv.clone())]).await {
        Ok(val) => val,
        Err(e) => {
            warn!("[UserSide] customer->get_data({}) failed: {}", id_csv, e);
            return;
        }
    };
    let data = extract_payload(&v);
    let mut cmap: HashMap<i64, (String, String, String)> = HashMap::new();

    let mut parse_cust = |fallback_id: Option<i64>, c: &Value| {
        let Some(cid) = c
            .get("id")
            .or_else(|| c.get("customer_id"))
            .and_then(val_to_i64)
            .or(fallback_id)
        else {
            return;
        };
        let name = c
            .get("full_name")
            .or_else(|| c.get("fullName"))
            .or_else(|| c.get("name"))
            .or_else(|| c.get("fio"))
            .or_else(|| c.get("login"))
            .and_then(|x| x.as_str())
            .map(strip_html_compact)
            .unwrap_or_default();
        let addr = extract_customer_address(c);
        let phones = c
            .get("phone")
            .or_else(|| c.get("phones"))
            .map(extract_phones_from_val)
            .unwrap_or_default()
            .join(", ");
        cmap.insert(cid, (name, addr, phones));
    };

    if data.get("id").is_some() || data.get("full_name").is_some() || data.get("fullName").is_some() {
        parse_cust(cids.first().copied(), data);
    } else if let Some(map) = data.as_object() {
        for (k, item) in map {
            parse_cust(k.parse::<i64>().ok(), item);
        }
    } else if let Some(arr) = data.as_array() {
        for item in arr {
            parse_cust(None, item);
        }
    }

    for t in tasks.iter_mut() {
        for cid in &t.customer_ids {
            if let Some((name, addr, phones)) = cmap.get(cid) {
                if t.customer.is_empty() && !name.is_empty() {
                    t.customer = name.clone();
                }
                if t.address.is_empty() && !addr.is_empty() {
                    t.address = addr.clone();
                }
                if t.phone.is_empty() && !phones.is_empty() {
                    t.phone = phones.clone();
                }
            }
        }
    }
}

pub async fn fetch_tasks_by_ids(
    cfg: &AppConfig,
    cat: &UserSideCatalogs,
    ids: &[u64],
) -> Result<Vec<UserSideTask>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let id_str = ids
        .iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let v = us_api_get(
        cfg,
        "task",
        "show",
        &[
            ("id", id_str),
            ("is_without_comments", "1".to_string()),
        ],
    )
    .await?;

    let data = extract_payload(&v);
    let mut out = Vec::new();
    if let Some(single) = parse_single_task(data, cat) {
        out.push(single);
    } else if let Some(map) = data.as_object() {
        for (_k, item) in map {
            if let Some(t) = parse_single_task(item, cat) {
                out.push(t);
            }
        }
    } else if let Some(arr) = data.as_array() {
        for item in arr {
            if let Some(t) = parse_single_task(item, cat) {
                out.push(t);
            }
        }
    }
    enrich_tasks_with_customers(cfg, &mut out).await;
    let power_inputs: Vec<(String, String)> = out
        .iter()
        .map(|t| {
            let mut combined = String::new();
            if !t.customer.is_empty() {
                combined.push_str(&t.customer);
                combined.push(' ');
            }
            if !t.address.is_empty() {
                combined.push_str(&t.address);
                combined.push(' ');
            }
            if combined.trim().is_empty() {
                combined.push_str(&t.description);
            }
            (combined, t.date_do.clone())
        })
        .collect();
    let power_lines = crate::zoe_power::resolve_power_for_texts(&power_inputs).await;
    for (t, p_line) in out.iter_mut().zip(power_lines.into_iter()) {
        t.power_info = p_line;
    }
    if let Some(first) = out.first() {
        info!(
            "[UserSide] Parsed task #{}: cust='{}', addr='{}', phone='{}', cids={:?}",
            first.id, first.customer, first.address, first.phone, first.customer_ids
        );
        if first.customer.is_empty() && first.address.is_empty() {
            let raw_preview: String = serde_json::to_string(data)
                .unwrap_or_default()
                .chars()
                .take(700)
                .collect();
            info!("[UserSide] Raw task->show sample: {}", raw_preview);
        }
    }
    out.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(out)
}

pub fn resolve_type_ids(cat: &UserSideCatalogs, type_filter: &str) -> Vec<i64> {
    let q = type_filter.trim().to_lowercase();
    if q.is_empty() || q == "все" || q == "всё" || q == "all" {
        return Vec::new();
    }
    let stem: String = {
        let chars: Vec<char> = q.chars().collect();
        if chars.len() >= 6 {
            chars[..chars.len() - 2].iter().collect()
        } else if chars.len() >= 5 {
            chars[..chars.len() - 1].iter().collect()
        } else {
            q.clone()
        }
    };
    let mut out = Vec::new();
    for (id, name) in &cat.types {
        let low = name.to_lowercase();
        if low.contains(&q) || low.contains(&stem) {
            out.push(*id);
        }
    }
    out
}

pub async fn fetch_open_task_ids(
    cfg: &AppConfig,
    cat: &UserSideCatalogs,
    type_filter: Option<&str>,
) -> Result<Vec<u64>, String> {
    let mut params: Vec<(&str, String)> = vec![
        ("limit", "500".to_string()),
    ];
    if let Some(eid) = resolve_employee_id(cfg, cat) {
        params.push(("employee_id", eid.to_string()));
    }
    if cat.open_state_ids.is_empty() {
        return Err("UserSide open_state_ids catalog is empty; refusing unfiltered task->get_list".to_string());
    }
    {
        let s = cat
            .open_state_ids
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        params.push(("state_id", s));
    }
    if let Some(tf) = type_filter.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let tids = resolve_type_ids(cat, tf);
        if !tids.is_empty() {
            let s = tids
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",");
            params.push(("type_id", s));
        }
    }

    let list_val = us_api_get(cfg, "task", "get_list", &params).await?;
    let mut ids = parse_task_id_list(&list_val);
    ids.sort_by(|a, b| b.cmp(a));
    ids.dedup();
    Ok(ids)
}

pub async fn fetch_open_tasks(
    cfg: &AppConfig,
    limit: usize,
    type_filter: Option<&str>,
) -> Result<(Vec<UserSideTask>, UserSideCatalogs), String> {
    let cat = fetch_catalogs(cfg).await?;
    let tf = type_filter.map(|s| s.trim()).filter(|s| !s.is_empty());
    let matched_tids = tf.map(|f| resolve_type_ids(&cat, f)).unwrap_or_default();

    let mut ids = fetch_open_task_ids(cfg, &cat, tf).await?;
    ids.truncate(limit.clamp(1, 100));

    let mut tasks = fetch_tasks_by_ids(cfg, &cat, &ids).await?;
    // Fallback text filter if catalog didn't match a specific type_id
    if let Some(f) = tf {
        if matched_tids.is_empty() && f != "все" && f != "всё" && f != "all" {
            let low_f = f.to_lowercase();
            let stem: String = {
                let chars: Vec<char> = low_f.chars().collect();
                if chars.len() >= 5 { chars[..chars.len() - 1].iter().collect() } else { low_f.clone() }
            };
            tasks.retain(|t| {
                let tn = t.type_name.to_lowercase();
                tn.contains(&low_f) || tn.contains(&stem)
            });
        }
    }
    Ok((tasks, cat))
}

pub async fn fetch_single_task(
    cfg: &AppConfig,
    task_id: u64,
) -> Result<(UserSideTask, UserSideCatalogs), String> {
    let cat = fetch_catalogs(cfg).await?;
    let tasks = fetch_tasks_by_ids(cfg, &cat, &[task_id]).await?;
    let task = tasks
        .into_iter()
        .next()
        .ok_or_else(|| format!("Заявка #{} не найдена в UserSide", task_id))?;
    Ok((task, cat))
}

pub async fn add_task_comment(
    cfg: &AppConfig,
    task_id: u64,
    comment: &str,
) -> Result<(), String> {
    let cat = fetch_catalogs(cfg).await?;
    let mut params = vec![
        ("id", task_id.to_string()),
        ("comment", comment.trim().to_string()),
    ];
    if let Some(eid) = resolve_employee_id(cfg, &cat) {
        params.push(("employee_id", eid.to_string()));
    }
    let _ = us_api_get(cfg, "task", "comment_add", &params).await?;
    Ok(())
}

/// action_kind: "done" | "work" | "hold"
pub async fn change_task_state(
    cfg: &AppConfig,
    task_id: u64,
    action_kind: &str,
    comment_opt: Option<&str>,
) -> Result<String, String> {
    let cat = fetch_catalogs(cfg).await?;
    let state_id = match action_kind {
        "done" => cat.done_state_id.ok_or("Не найден статус «Выполнено» в UserSide")?,
        "work" => cat
            .in_progress_state_id
            .ok_or("Не найден статус «Выполняется» в UserSide")?,
        "hold" => cat
            .postponed_state_id
            .ok_or("Не найден статус «Отложено» в UserSide")?,
        _ => return Err(format!("Неизвестный статус: {}", action_kind)),
    };

    let eid = resolve_employee_id(cfg, &cat);

    // Add comment first if provided (also works on UserSide 3.18 where change_state comment param wasn't added yet)
    if let Some(c) = comment_opt {
        let ct = c.trim();
        if !ct.is_empty() {
            let mut c_params = vec![
                ("id", task_id.to_string()),
                ("comment", ct.to_string()),
            ];
            if let Some(id_e) = eid {
                c_params.push(("employee_id", id_e.to_string()));
            }
            match us_api_get(cfg, "task", "comment_add", &c_params).await {
                Ok(v) => info!("[UserSide] comment_add #{} ok: {}", task_id, v),
                Err(e) => warn!("[UserSide] comment_add #{} failed: {}", task_id, e),
            }
        }
    }

    let mut params = vec![
        ("id", task_id.to_string()),
        ("state_id", state_id.to_string()),
    ];
    if let Some(id_e) = eid {
        params.push(("employee_id", id_e.to_string()));
    }
    let resp_val = us_api_get(cfg, "task", "change_state", &params).await?;

    let state_name = cat
        .states
        .get(&state_id)
        .cloned()
        .unwrap_or_else(|| format!("#{}", state_id));
    info!(
        "[UserSide] change_state #{} -> state_id={} ({}) emp={:?} resp={}",
        task_id, state_id, state_name, eid, resp_val
    );
    Ok(format!("Заявка #{} → {}", task_id, state_name))
}

pub fn build_task_card_payload(cfg: &AppConfig, task: &UserSideTask, is_new: bool) -> (String, Value) {
    let header = if is_new {
        format!("🆕 Новая заявка #{} — {}", task.id, task.type_name)
    } else {
        format!("📋 Заявка #{} — {}", task.id, task.type_name)
    };
    let mut lines = vec![header];
    let exp = if task.is_expired { " ⚠️ ПРОСРОЧЕНО" } else { "" };
    lines.push(format!("📌 Статус: {}{}", task.state_name, exp));
    if !task.date_do.is_empty() {
        lines.push(format!("🗓 Назначено: {}", task.date_do));
    }
    if !task.address.is_empty() {
        lines.push(format!("📍 Адрес: {}", task.address));
    }
    if !task.customer.is_empty() && task.customer != task.address {
        lines.push(format!("👤 Клиент: {}", task.customer));
    }
    if !task.power_info.is_empty() {
        lines.push(task.power_info.clone());
    }
    if !task.phone.is_empty() {
        lines.push(format!("📞 Тел: {}", task.phone));
    }
    let clean_desc = strip_zoe_power_block(&task.description);
    if !clean_desc.is_empty() {
        let short_desc: String = clean_desc.chars().take(350).collect();
        lines.push(format!("📝 Описание: {}", short_desc));
    }
    if !task.assignees.is_empty() {
        lines.push(format!("👷 Исполнители: {}", task.assignees.join(", ")));
    }
    lines.push(format!("🔗 {}", task_web_url(cfg, task.id)));
    lines.push(format!(
        "\nЗакрыть с комментарием: `/done {} <текст>`",
        task.id
    ));

    let kb = json!({
        "inline_keyboard": [
            [
                { "text": "✅ Выполнено", "callback_data": format!("us:done:{}", task.id) },
                { "text": "🔧 В работе", "callback_data": format!("us:work:{}", task.id) }
            ],
            [
                { "text": "⏸ Отложено", "callback_data": format!("us:hold:{}", task.id) },
                { "text": "🔄 Обновить", "callback_data": format!("us:show:{}", task.id) }
            ]
        ]
    });

    (lines.join("\n"), kb)
}

pub fn build_task_list_payload(
    cfg: &AppConfig,
    tasks: &[UserSideTask],
    type_filter: Option<&str>,
) -> (String, Value) {
    let filter_tag = type_filter
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all") && *s != "все" && *s != "всё");

    let filter_row1 = vec![
        json!({ "text": "🔧 Ремонты", "callback_data": "us:list:ремонт" }),
        json!({ "text": "🔌 Подключения", "callback_data": "us:list:подключ" }),
        json!({ "text": "🌐 Оптика", "callback_data": "us:list:оптик" }),
    ];
    let filter_row2 = vec![
        json!({ "text": "🪜 Монтаж", "callback_data": "us:list:монтаж" }),
        json!({ "text": "📋 Все заявки", "callback_data": "us:list" }),
    ];

    if tasks.is_empty() {
        let msg = if let Some(ft) = filter_tag {
            format!("📋 Открытых заявок по фильтру «{}» сейчас нет.", ft)
        } else {
            "📋 Открытых заявок в UserSide сейчас нет — всё чисто! 🎉".to_string()
        };
        return (
            msg,
            json!({
                "inline_keyboard": [filter_row1, filter_row2]
            }),
        );
    }

    let header = if let Some(ft) = filter_tag {
        format!("📋 Открытые заявки UserSide [{}] ({}):", ft, tasks.len())
    } else {
        format!("📋 Открытые заявки UserSide ({}):", tasks.len())
    };
    let mut lines = vec![header];
    let mut rows: Vec<Vec<Value>> = vec![filter_row1, filter_row2];

    for t in tasks.iter().take(10) {
        let exp = if t.is_expired { "🔴 " } else { "🟡 " };
        let date_clean = t.date_do.strip_suffix(":00").unwrap_or(&t.date_do);
        let date_s = if date_clean.is_empty() {
            String::new()
        } else {
            format!(" · {}", date_clean)
        };
        let mut entry_lines = vec![format!("\n{}#{} ({}{})", exp, t.id, t.type_name, date_s)];
        if !t.address.is_empty() {
            entry_lines.push(format!("📍 {}", t.address.chars().take(75).collect::<String>()));
        }
        if !t.customer.is_empty() && t.customer != t.address {
            entry_lines.push(format!("👤 {}", t.customer.chars().take(75).collect::<String>()));
        }
        if !t.power_info.is_empty() {
            entry_lines.push(t.power_info.clone());
        }
        if !t.phone.is_empty() && !t.description.contains(&t.phone) && !t.customer.contains(&t.phone) {
            entry_lines.push(format!("📞 {}", t.phone));
        }
        let clean_desc = strip_zoe_power_block(&t.description);
        if !clean_desc.is_empty() {
            entry_lines.push(format!("📝 {}", clean_desc.chars().take(90).collect::<String>()));
        }
        lines.push(entry_lines.join("\n"));
        rows.push(vec![
            json!({ "text": format!("📋 #{} Подробнее", t.id), "callback_data": format!("us:show:{}", t.id) }),
            json!({ "text": format!("✅ Закрыть #{}", t.id), "callback_data": format!("us:done:{}", t.id) }),
        ]);
    }

    lines.push("\nЗакрыть с комментарием: `/done <номер> <текст>`".to_string());
    rows.push(vec![json!({ "text": "🔄 Обновить список", "callback_data": "us:list" })]);

    let _ = cfg;
    (lines.join("\n"), json!({ "inline_keyboard": rows }))
}

pub async fn test_connection(cfg: &AppConfig) -> Result<String, String> {
    let cat = fetch_catalogs(cfg).await?;
    let tasks = fetch_open_task_ids(cfg, &cat, None).await?;
    let emp_info = if let Some(eid) = resolve_employee_id(cfg, &cat) {
        let name = cat
            .employees
            .get(&eid)
            .cloned()
            .unwrap_or_else(|| format!("ID {}", eid));
        format!("исполнитель: {} (ID {})", name, eid)
    } else if !cfg.userside_employee_filter.trim().is_empty() {
        format!(
            "фильтр «{}» не найден среди {} сотрудников (показаны все)",
            cfg.userside_employee_filter.trim(),
            cat.employees.len()
        )
    } else {
        "все сотрудники".to_string()
    };
    Ok(format!(
        "OK! Статусов: {}, открытых заявок: {} ({})",
        cat.states.len(),
        tasks.len(),
        emp_info
    ))
}

pub fn build_new_task_voice_prompt(task: &UserSideTask) -> String {
    let clean_desc = strip_zoe_power_block(&task.description);
    let short_desc: String = clean_desc.chars().take(160).collect();
    let ru_type: String = task.type_name.split_whitespace().collect::<Vec<_>>().join(" ");
    let raw_addr = if !task.address.trim().is_empty() {
        task.address.as_str()
    } else {
        task.customer.as_str()
    };
    let ru_addr: String = raw_addr.split_whitespace().collect::<Vec<_>>().join(" ");
    let ru_desc: String = short_desc.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut details = format!("Заявка номер {}", task.id);
    if !ru_type.trim().is_empty() {
        details.push_str(&format!(", тип: {}", ru_type.trim()));
    }
    if !ru_addr.trim().is_empty() {
        details.push_str(&format!(", адрес: {}", ru_addr.trim()));
    }
    if !ru_desc.trim().is_empty() {
        details.push_str(&format!(", суть: {}", ru_desc.trim()));
    }
    format!(
        "[Новая заявка в Юзерсайд]: {}\n\
         Сообщи Саше об этом вслух строго по-русски, коротко, чётко и по-свойски на «ты» (1-2 предложения: назови номер заявки, адрес и суть). НЕ вызывай никакие инструменты и НЕ комментируй заявку в Юзерсайд.",
        details
    )
}

fn is_closed_state_name(state_name: &str) -> bool {
    let low = state_name.trim().to_lowercase();
    if low.contains("не выполнен")
        || low.contains("не виконан")
        || low.contains("не закрыт")
        || low.contains("не закрит")
        || low.starts_with("невыполн")
        || low.starts_with("невикон")
    {
        return false;
    }
    low.starts_with("выполнен")
        || low.starts_with("виконан")
        || low == "выполнено"
        || low == "виконано"
        || low.contains("закрыт")
        || low.contains("закрит")
        || low.contains("отменен")
        || low.contains("скасован")
        || low.contains("архив")
        || low.contains("архів")
}

pub fn spawn_userside_monitor(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut seen_ids: HashSet<u64> = HashSet::new();
        let mut max_seen_id: u64 = 0;
        let mut initialized = false;
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        tokio::time::sleep(std::time::Duration::from_secs(12)).await;

        loop {
            let cfg = state.config.read().await.clone();
            let poll_secs = cfg.userside_poll_secs.clamp(20, 3600);

            if !cfg.userside_enabled
                || cfg.userside_url.trim().is_empty()
                || cfg.userside_api_key.trim().is_empty()
            {
                initialized = false;
                seen_ids.clear();
                max_seen_id = 0;
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                continue;
            }

            match fetch_catalogs(&cfg).await {
                Ok(cat) => match fetch_open_task_ids(&cfg, &cat, None).await {
                    Ok(all_ids) => {
                        if !initialized {
                            for id in all_ids {
                                if id > max_seen_id {
                                    max_seen_id = id;
                                }
                                seen_ids.insert(id);
                            }
                            initialized = true;
                            info!(
                                "[UserSide] Monitor initialized: {} open tasks tracked (max_id={})",
                                seen_ids.len(),
                                max_seen_id
                            );
                        } else {
                            let mut new_ids: Vec<u64> = all_ids
                                .into_iter()
                                .filter(|id| !seen_ids.contains(id) && *id > max_seen_id)
                                .collect();
                            new_ids.sort();
                            if new_ids.len() > 15 {
                                warn!(
                                    "[UserSide] Flood guard triggered: {} unseen tasks in one poll — absorbing silently",
                                    new_ids.len()
                                );
                                for id in new_ids {
                                    if id > max_seen_id {
                                        max_seen_id = id;
                                    }
                                    seen_ids.insert(id);
                                }
                            } else if !new_ids.is_empty() {
                                match fetch_tasks_by_ids(&cfg, &cat, &new_ids).await {
                                    Ok(mut new_tasks) => {
                                        new_tasks.sort_by_key(|t| t.id);
                                        let token = cfg.telegram_bot_token.trim().to_string();
                                        let chats = cfg.parsed_telegram_chats();
                                        for t in new_tasks {
                                            seen_ids.insert(t.id);
                                            if t.id > max_seen_id {
                                                max_seen_id = t.id;
                                            }
                                            if !cat.open_state_ids.contains(&t.state_id)
                                                || is_closed_state_name(&t.state_name)
                                            {
                                                info!(
                                                    "[UserSide] Skipping closed/non-open task #{} (state={} '{}')",
                                                    t.id, t.state_id, t.state_name
                                                );
                                                continue;
                                            }
                                            info!("[UserSide] New task detected: #{} ({})", t.id, t.type_name);
                                            state
                                                .push_log(
                                                    "system",
                                                    format!("🆕 UserSide #{}: {} ({})", t.id, t.type_name, if !t.address.is_empty() { &t.address } else { &t.customer }),
                                                )
                                                .await;

                                            if cfg.userside_voice_alerts {
                                                state.send_device_json(&json!({ "type": "emotion", "emotion": "surprised" }));
                                                let voice_prompt = build_new_task_voice_prompt(&t);
                                                let _ = state.proactive_tx.send(voice_prompt);
                                            }

                                            if !token.is_empty() && !chats.is_empty() {
                                                let (txt, kb) = build_task_card_payload(&cfg, &t, true);
                                                for chat_id in &chats {
                                                    let _ = crate::tg_features::send_message_markup(
                                                        &client, &token, *chat_id, &txt, kb.clone(),
                                                    )
                                                    .await;
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => warn!("[UserSide] Failed to load new task details: {}", e),
                                }
                            }
                        }
                    }
                    Err(e) => warn!("[UserSide] Poll get_list failed: {}", e),
                },
                Err(e) => warn!("[UserSide] Poll catalogs failed: {}", e),
            }

            tokio::time::sleep(std::time::Duration::from_secs(poll_secs)).await;
        }
    });
}


pub fn parse_tool_task_id(args: &Value) -> u64 {
    let raw = args.get("task_id").or_else(|| args.get("id"));
    match raw {
        Some(v) => {
            if let Some(u) = v.as_u64() {
                u
            } else if let Some(i) = v.as_i64() {
                if i > 0 { i as u64 } else { 0 }
            } else if let Some(f) = v.as_f64() {
                if f > 0.0 { f as u64 } else { 0 }
            } else if let Some(s) = v.as_str() {
                let digits: String = s.trim().trim_start_matches('#').trim_start_matches('№').chars().take_while(|c| c.is_ascii_digit()).collect();
                digits.parse::<u64>().unwrap_or(0)
            } else {
                0
            }
        }
        None => 0,
    }
}

pub fn normalize_tool_action(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        "done" | "close" | "complete" | "finish" | "закрыть" | "закрой" | "выполнено" | "выполнить" => "done",
        "work" | "in_progress" | "progress" | "start" | "в работу" | "выполняется" => "work",
        "hold" | "postpone" | "defer" | "отложить" | "отложено" => "hold",
        "comment" | "note" | "комментарий" => "comment",
        "add" | "create" | "new" | "создать" | "добавить" | "добавь" | "новая" => "add",
        "list" | "show" | "get" | "список" | "" => "list",
        _ => "unknown",
    }
}

/// Fast-path parser for unambiguous natural-language UserSide task commands in Telegram,
/// e.g. "Закрой 8899 перевели", "Закрыть заявку #8899", "В работу 9025", "Отложи 9025 на завтра".
pub fn parse_nl_task_command(text: &str) -> Option<(&'static str, u64, Option<String>)> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return None;
    }
    let low = trimmed.to_lowercase();
    let (action, prefix_chars) = if low.starts_with("закрой ") || low.starts_with("закрыть ") || low.starts_with("выполнено ") || low.starts_with("выполнил ") {
        let first_word_len = trimmed.split_whitespace().next()?.len();
        ("done", first_word_len)
    } else if low.starts_with("в работу ") {
        // "в работу" in UTF-8 bytes
        let mut idx = 0;
        let mut words = 0;
        for (i, ch) in trimmed.char_indices() {
            if ch.is_whitespace() {
                words += 1;
                if words == 2 {
                    idx = i;
                    break;
                }
            }
        }
        if idx == 0 { return None; }
        ("work", idx)
    } else if low.starts_with("выполняется ") {
        let first_word_len = trimmed.split_whitespace().next()?.len();
        ("work", first_word_len)
    } else if low.starts_with("отложи ") || low.starts_with("отложить ") {
        let first_word_len = trimmed.split_whitespace().next()?.len();
        ("hold", first_word_len)
    } else {
        return None;
    };

    let mut rest = trimmed.get(prefix_chars..)?.trim();
    // Skip optional filler noun right before the task number
    for filler in ["заявку ", "задачу ", "задание ", "номер ", "№ "] {
        let r_low = rest.to_lowercase();
        if r_low.starts_with(filler) {
            let skip_len = rest.split_whitespace().next()?.len();
            rest = rest.get(skip_len..)?.trim();
            break;
        }
    }

    let mut parts = rest.splitn(2, char::is_whitespace);
    let raw_id = parts.next()?.trim().trim_start_matches('#').trim_start_matches('№').trim_end_matches(|c: char| matches!(c, ',' | '.' | ':' | ';'));
    if raw_id.is_empty() || !raw_id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let tid = raw_id.parse::<u64>().ok()?;
    if tid == 0 {
        return None;
    }
    let comment = parts
        .next()
        .map(|s| s.trim().trim_start_matches(|c: char| matches!(c, '-' | '—' | ':' | ',')).trim().to_string())
        .filter(|s| !s.is_empty());
    Some((action, tid, comment))
}


pub fn resolve_employee_ids_from_query(
    cfg: &AppConfig,
    cat: &UserSideCatalogs,
    query: &str,
) -> Vec<i64> {
    let mut out = Vec::new();
    for raw_part in query.split(|c| c == ',' || c == ';') {
        let q = raw_part.trim();
        if q.is_empty() {
            continue;
        }
        let low = q.to_lowercase();
        if matches!(
            low.as_str(),
            "я" | "меня" | "мне" | "себе" | "на меня" | "me" | "self"
        ) {
            if let Some(eid) = resolve_employee_id(cfg, cat) {
                if !out.contains(&eid) {
                    out.push(eid);
                }
            }
            continue;
        }
        if let Ok(num) = q.parse::<i64>() {
            if num > 0 && !out.contains(&num) {
                out.push(num);
            }
            continue;
        }
        for (id, name) in &cat.employees {
            if name.to_lowercase().contains(&low) && !out.contains(id) {
                out.push(*id);
                break;
            }
        }
    }
    out
}

pub fn normalize_work_datedo(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let low = s.to_lowercase();
    let now = chrono::Local::now();

    // Extract optional HH:MM time token if present
    let time_part = s
        .split_whitespace()
        .find(|tok| {
            let parts: Vec<&str> = tok.split(':').collect();
            parts.len() >= 2
                && parts[0].len() <= 2
                && parts[1].len() == 2
                && parts[0].chars().all(|c| c.is_ascii_digit())
                && parts[1].chars().all(|c| c.is_ascii_digit())
        })
        .map(|tok| {
            let parts: Vec<&str> = tok.split(':').collect();
            let h: u32 = parts[0].parse().unwrap_or(17).min(23);
            let m: u32 = parts[1].parse().unwrap_or(0).min(59);
            format!("{:02}:{:02}:00", h, m)
        })
        .unwrap_or_else(|| "17:00:00".to_string());

    if low.starts_with("сегодня") || low.starts_with("today") {
        return Some(format!("{} {}", now.format("%Y-%m-%d"), time_part));
    }
    if low.starts_with("завтра") || low.starts_with("tomorrow") {
        let d = now + chrono::Duration::days(1);
        return Some(format!("{} {}", d.format("%Y-%m-%d"), time_part));
    }
    if low.starts_with("послезавтра") {
        let d = now + chrono::Duration::days(2);
        return Some(format!("{} {}", d.format("%Y-%m-%d"), time_part));
    }

    // Check DD.MM.YYYY or DD.MM
    let first = s.split_whitespace().next().unwrap_or("");
    let dot_parts: Vec<&str> = first.split('.').collect();
    if (dot_parts.len() == 2 || dot_parts.len() == 3)
        && dot_parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
    {
        let day: u32 = dot_parts[0].parse().ok()?;
        let month: u32 = dot_parts[1].parse().ok()?;
        let year: i32 = if dot_parts.len() == 3 {
            let y: i32 = dot_parts[2].parse().ok()?;
            if y < 100 { 2000 + y } else { y }
        } else {
            now.format("%Y").to_string().parse().unwrap_or(2026)
        };
        if (1..=31).contains(&day) && (1..=12).contains(&month) {
            return Some(format!("{:04}-{:02}-{:02} {}", year, month, day, time_part));
        }
    }

    // Already YYYY-MM-DD...
    if first.len() == 10 && first.chars().nth(4) == Some('-') && first.chars().nth(7) == Some('-') {
        if s.contains(':') {
            return Some(s.to_string());
        } else {
            return Some(format!("{} {}", first, time_part));
        }
    }

    Some(s.to_string())
}

pub async fn create_task(
    cfg: &AppConfig,
    type_hint: Option<&str>,
    customer_fio: Option<&str>,
    description: Option<&str>,
    date_do: Option<&str>,
    assignee: Option<&str>,
) -> Result<(u64, String, Option<String>, Option<String>), String> {
    let cat = fetch_catalogs(cfg).await?;
    if cat.types.is_empty() {
        return Err("Не удалось получить каталог типов заданий UserSide".to_string());
    }

    let type_id = type_hint
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .and_then(|th| resolve_type_ids(&cat, th).into_iter().next())
        .or_else(|| resolve_type_ids(&cat, "ремонт").into_iter().next())
        .or_else(|| cat.types.keys().min().copied())
        .ok_or("Не найден тип задания в UserSide")?;

    let type_name = cat
        .types
        .get(&type_id)
        .cloned()
        .unwrap_or_else(|| format!("Тип #{}", type_id));

    let mut params: Vec<(&str, String)> = vec![("work_typer", type_id.to_string())];

    let fio_clean = customer_fio.map(|s| s.trim()).filter(|s| !s.is_empty());
    let opis_clean = description.map(|s| s.trim()).filter(|s| !s.is_empty());

    if let Some(f) = fio_clean {
        params.push(("fio", f.to_string()));
    }
    if let Some(d) = opis_clean {
        params.push(("opis", d.to_string()));
    }

    let resolved_date = date_do.and_then(normalize_work_datedo);
    if let Some(ref dt) = resolved_date {
        params.push(("work_datedo", dt.clone()));
    }

    let mut resolved_assignee_names: Vec<String> = Vec::new();
    if let Some(aq) = assignee.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let eids = resolve_employee_ids_from_query(cfg, &cat, aq);
        if !eids.is_empty() {
            let csv = eids
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",");
            params.push(("employee_id", csv));
            for id in &eids {
                if let Some(nm) = cat.employees.get(id) {
                    resolved_assignee_names.push(nm.clone());
                }
            }
        }
    }

    if let Some(author_id) = resolve_employee_id(cfg, &cat) {
        params.push(("author_employee_id", author_id.to_string()));
    }

    let resp = us_api_get(cfg, "task", "add", &params).await?;
    let payload = extract_payload(&resp);
    let new_id = resp
        .get("Id")
        .or_else(|| resp.get("id"))
        .or_else(|| payload.get("id"))
        .or_else(|| payload.get("Id"))
        .and_then(val_to_i64)
        .map(|n| n.max(0) as u64)
        .unwrap_or(0);

    info!(
        "[UserSide] task->add id={} type={} ({}) fio={:?} opis={:?} date={:?} resp={}",
        new_id, type_id, type_name, fio_clean, opis_clean, resolved_date, resp
    );

    let assignee_display = if resolved_assignee_names.is_empty() {
        None
    } else {
        Some(resolved_assignee_names.join(", "))
    };
    Ok((new_id, type_name, resolved_date, assignee_display))
}

pub fn build_created_task_payload(
    new_id: u64,
    type_name: &str,
    fio: Option<&str>,
    opis: Option<&str>,
    date_do: Option<&str>,
    assignee: Option<&str>,
) -> (String, Value) {
    let header = if new_id > 0 {
        format!("🆕 Создана заявка #{} — {}", new_id, type_name)
    } else {
        format!("🆕 Заявка создана — {}", type_name)
    };
    let mut lines = vec![header];
    if let Some(f) = fio.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        lines.push(format!("👤 {}", f));
    }
    if let Some(o) = opis.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        lines.push(format!("📝 {}", o));
    }
    if let Some(d) = date_do.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        lines.push(format!("📅 Назначено: {}", d));
    }
    if let Some(a) = assignee.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        lines.push(format!("👷 Исполнитель: {}", a));
    }
    let kb = if new_id > 0 {
        json!({
            "inline_keyboard": [
                [
                    { "text": format!("📋 #{} Подробнее", new_id), "callback_data": format!("us:show:{}", new_id) },
                    { "text": format!("✅ Закрыть #{}", new_id), "callback_data": format!("us:done:{}", new_id) }
                ],
                [
                    { "text": format!("▶️ В работу #{}", new_id), "callback_data": format!("us:work:{}", new_id) },
                    { "text": "📋 Все заявки", "callback_data": "us:list" }
                ]
            ]
        })
    } else {
        json!({
            "inline_keyboard": [[
                { "text": "📋 Все заявки", "callback_data": "us:list" }
            ]]
        })
    };
    (lines.join("
"), kb)
}

fn is_type_keyword(word: &str) -> bool {
    let low = word.trim().to_lowercase();
    low.starts_with("ремонт")
        || low.starts_with("подключ")
        || low.starts_with("оптик")
        || low.starts_with("переключ")
        || low.starts_with("монтаж")
        || low.starts_with("демонтаж")
        || low.starts_with("проч")
}

/// Parses `/newtask` arguments:
/// 1) Pipe format: `Тип | Абонент/Объект | Описание` or `Абонент/Объект | Описание`
/// 2) Space/dash format: `[тип] Абонент/Объект - Описание`
pub fn parse_newtask_args(raw: &str) -> (Option<String>, Option<String>, Option<String>) {
    let s = raw.trim();
    if s.is_empty() {
        return (None, None, None);
    }
    if s.contains('|') {
        let parts: Vec<&str> = s.split('|').map(|p| p.trim()).collect();
        return match parts.len() {
            3.. => (
                Some(parts[0].to_string()).filter(|x| !x.is_empty()),
                Some(parts[1].to_string()).filter(|x| !x.is_empty()),
                Some(parts[2..].join(" | ")).filter(|x| !x.is_empty()),
            ),
            2 => {
                if is_type_keyword(parts[0]) {
                    (
                        Some(parts[0].to_string()),
                        Some(parts[1].to_string()).filter(|x| !x.is_empty()),
                        None,
                    )
                } else {
                    (
                        None,
                        Some(parts[0].to_string()).filter(|x| !x.is_empty()),
                        Some(parts[1].to_string()).filter(|x| !x.is_empty()),
                    )
                }
            }
            _ => (None, Some(s.to_string()), None),
        };
    }

    let mut rest = s;
    let mut type_opt: Option<String> = None;
    if let Some(first) = rest.split_whitespace().next() {
        let clean_first = first.trim_end_matches(|c: char| matches!(c, ':' | ',' | ';'));
        if is_type_keyword(clean_first) {
            type_opt = Some(clean_first.to_string());
            rest = rest.get(first.len()..).unwrap_or("").trim();
        }
    }

    if let Some((left, right)) = rest
        .split_once(" — ")
        .or_else(|| rest.split_once(" - "))
    {
        (
            type_opt,
            Some(left.trim().to_string()).filter(|x| !x.is_empty()),
            Some(right.trim().to_string()).filter(|x| !x.is_empty()),
        )
    } else {
        (type_opt, Some(rest.to_string()).filter(|x| !x.is_empty()), None)
    }
}


const ZOE_DESC_MARKER: &str = "⚡ [ЗОЭ]";

pub fn strip_zoe_power_block(desc: &str) -> String {
    if let Some(idx) = desc.find(ZOE_DESC_MARKER) {
        desc[..idx].trim().to_string()
    } else {
        desc.trim().to_string()
    }
}

async fn us_api_post(
    cfg: &AppConfig,
    cat: &str,
    action: &str,
    query_extra: &[(&str, String)],
    form_extra: &[(&str, String)],
) -> Result<Value, String> {
    let base = normalize_base_url(&cfg.userside_url);
    if base.is_empty() {
        return Err("UserSide URL не указан в настройках".to_string());
    }
    let key = cfg.userside_api_key.trim();
    if key.is_empty() {
        return Err("UserSide API-ключ не указан в настройках".to_string());
    }

    let url = format!("{}/api.php", base);
    let mut query: Vec<(&str, String)> = vec![
        ("key", key.to_string()),
        ("cat", cat.to_string()),
        ("action", action.to_string()),
    ];
    for (k, v) in query_extra {
        query.push((*k, v.clone()));
    }

    let client = build_client();
    let resp = client
        .post(&url)
        .query(&query)
        .form(form_extra)
        .send()
        .await
        .map_err(|e| format!("UserSide POST HTTP error: {}", e))?;

    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("UserSide POST read error: {}", e))?;

    if !status.is_success() {
        return Err(format!(
            "UserSide HTTP {}: {}",
            status,
            text.chars().take(160).collect::<String>()
        ));
    }
    let val: Value = serde_json::from_str(&text).map_err(|e| {
        format!(
            "UserSide JSON error ({}): {}",
            e,
            text.chars().take(160).collect::<String>()
        )
    })?;
    if let Some(res) = val.get("Result").or_else(|| val.get("result")).and_then(|v| v.as_str()) {
        if res.eq_ignore_ascii_case("ERROR") {
            let err_txt = val
                .get("ErrorText")
                .or_else(|| val.get("error_text"))
                .or_else(|| val.get("error"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown API error");
            return Err(format!("UserSide API ERROR: {}", err_txt));
        }
    }
    Ok(val)
}

pub async fn update_task_body(cfg: &AppConfig, task_id: u64, body: &str) -> Result<(), String> {
    let resp = us_api_post(
        cfg,
        "task",
        "edit",
        &[("id", task_id.to_string())],
        &[("body", body.to_string())],
    )
    .await?;
    info!("[UserSide] task->edit #{} ok: {}", task_id, resp);
    Ok(())
}

/// Syncs live ZOE power queue + outage status into the `Описание` (body) of open UserSide tasks.
/// Preserves the original description text and only updates when the power status actually changes.
pub async fn sync_power_to_open_tasks(cfg: &AppConfig) -> Result<(usize, usize), String> {
    if cfg.userside_url.trim().is_empty() || cfg.userside_api_key.trim().is_empty() {
        return Err("UserSide не настроен".to_string());
    }
    let (tasks, _) = fetch_open_tasks(cfg, 60, None).await?;
    let total = tasks.len();
    let mut updated = 0usize;

    for t in &tasks {
        if t.power_info.trim().is_empty() {
            continue;
        }
        let orig_desc = strip_zoe_power_block(&t.description);
        let power_compact = t.power_info.replace('\n', " | ");
        let new_body = if orig_desc.is_empty() {
            format!("{} {}", ZOE_DESC_MARKER, power_compact)
        } else {
            format!("{}\n{} {}", orig_desc, ZOE_DESC_MARKER, power_compact)
        };

        let cur_norm: String = t.description.split_whitespace().collect::<Vec<_>>().join(" ");
        let new_norm: String = new_body.split_whitespace().collect::<Vec<_>>().join(" ");
        if cur_norm == new_norm {
            continue;
        }

        match update_task_body(cfg, t.id, &new_body).await {
            Ok(_) => updated += 1,
            Err(e) => warn!("[UserSide] sync_power edit #{} failed: {}", t.id, e),
        }
    }
    info!("[UserSide] Power sync complete: updated {}/{} open tasks", updated, total);
    Ok((updated, total))
}


// ===================== UserSide 3.18 Web Operator Session & Notepad Sync =====================

struct UsWebSession {
    client: reqwest::Client,
    base: String,
    cookies: HashMap<String, String>,
}

impl UsWebSession {
    fn new(base: String) -> Self {
        let client = reqwest::Client::builder()
            .no_proxy()
            .danger_accept_invalid_certs(true)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36")
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            base,
            cookies: HashMap::new(),
        }
    }

    fn cookie_header(&self) -> String {
        self.cookies
            .iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn absorb_cookies(&mut self, headers: &reqwest::header::HeaderMap) {
        for val in headers.get_all(reqwest::header::SET_COOKIE) {
            if let Ok(s) = val.to_str() {
                if let Some(first) = s.split(';').next() {
                    if let Some((k, v)) = first.split_once('=') {
                        let key = k.trim().to_string();
                        let val_s = v.trim().to_string();
                        if !key.is_empty() {
                            self.cookies.insert(key, val_s);
                        }
                    }
                }
            }
        }
    }

    fn resolve_url(&self, href: &str) -> String {
        let h = href.trim().replace("&amp;", "&");
        if h.starts_with("http://") || h.starts_with("https://") {
            h
        } else if h.starts_with('/') {
            format!("{}{}", self.base, h)
        } else if h.starts_with('?') {
            format!("{}/oper/{}", self.base, h)
        } else if h.is_empty() {
            format!("{}/oper/", self.base)
        } else {
            format!("{}/oper/{}", self.base, h)
        }
    }

    async fn get(&mut self, url: &str) -> Result<(String, String), String> {
        let mut cur = self.resolve_url(url);
        for _ in 0..6 {
            let mut req = self.client.get(&cur);
            let ck = self.cookie_header();
            if !ck.is_empty() {
                req = req.header("Cookie", ck);
            }
            let resp = req.send().await.map_err(|e| format!("GET {} err: {}", cur, e))?;
            self.absorb_cookies(resp.headers());
            let status = resp.status();
            if status.is_redirection() {
                if let Some(loc) = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()) {
                    cur = self.resolve_url(loc);
                    continue;
                }
            }
            let body = resp.text().await.map_err(|e| format!("read err: {}", e))?;
            return Ok((cur, body));
        }
        Err("Too many redirects".to_string())
    }

    async fn post_form(&mut self, url: &str, fields: &[(String, String)]) -> Result<(String, String), String> {
        let target = self.resolve_url(url);
        let mut req = self.client.post(&target).form(fields);
        let ck = self.cookie_header();
        if !ck.is_empty() {
            req = req.header("Cookie", ck);
        }
        let resp = req.send().await.map_err(|e| format!("POST {} err: {}", target, e))?;
        self.absorb_cookies(resp.headers());
        let status = resp.status();
        if status.is_redirection() {
            if let Some(loc) = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()) {
                let next = self.resolve_url(loc);
                return self.get(&next).await;
            }
        }
        let body = resp.text().await.map_err(|e| format!("POST read err: {}", e))?;
        Ok((target, body))
    }
}

fn html_attr(tag: &str, attr: &str) -> Option<String> {
    let low = tag.to_lowercase();
    let bytes = low.as_bytes();
    let needle = format!("{}=", attr.to_lowercase());
    let mut search_from = 0;
    while let Some(rel) = low[search_from..].find(&needle) {
        let idx = search_from + rel;
        // Require whitespace or '<' before attribute name (avoid matching data-name= or classname=)
        if idx > 0 {
            let prev = bytes[idx - 1];
            if !prev.is_ascii_whitespace() && prev != b'<' {
                search_from = idx + needle.len();
                continue;
            }
        }
        let val_start = idx + needle.len();
        let rest = &tag[val_start..];
        let trimmed = rest.trim_start();
        let lead_ws = rest.len() - trimmed.len();
        let abs_start = val_start + lead_ws;
        if let Some(q) = trimmed.chars().next() {
            if q == '"' || q == '\'' {
                if let Some(end) = tag[abs_start + 1..].find(q) {
                    return Some(tag[abs_start + 1..abs_start + 1 + end].to_string());
                }
            } else {
                // Unquoted attribute value up to whitespace or '>' or '/'
                let end = trimmed
                    .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
                    .unwrap_or(trimmed.len());
                return Some(trimmed[..end].to_string());
            }
        }
        search_from = idx + needle.len();
    }
    None
}

struct ParsedHtmlForm {
    action: String,
    hidden: Vec<(String, String)>,
    text_inputs: Vec<(String, String)>,
    password_inputs: Vec<String>,
    textareas: Vec<String>,
    selects: Vec<String>,
    checkboxes: Vec<(String, String)>,
    raw_snippet: String,
}

fn parse_html_forms(html: &str) -> Vec<ParsedHtmlForm> {
    let mut forms = Vec::new();
    let low = html.to_lowercase();
    let mut pos = 0;
    while let Some(f_start_rel) = low[pos..].find("<form") {
        let f_start = pos + f_start_rel;
        let Some(tag_end_rel) = html[f_start..].find('>') else { break; };
        let open_tag = &html[f_start..f_start + tag_end_rel + 1];
        let action = html_attr(open_tag, "action").unwrap_or_default();
        let body_start = f_start + tag_end_rel + 1;
        let f_end = low[body_start..]
            .find("</form>")
            .map(|x| body_start + x)
            .unwrap_or(html.len());
        let inner = &html[body_start..f_end];
        let inner_low = &low[body_start..f_end];

        let mut hidden = Vec::new();
        let mut text_inputs = Vec::new();
        let mut password_inputs = Vec::new();
        let mut textareas = Vec::new();
        let mut selects = Vec::new();
        let mut checkboxes = Vec::new();

        // Scan <input ...>
        let mut p = 0;
        while let Some(ir) = inner_low[p..].find("<input") {
            let ist = p + ir;
            let Some(ie) = inner[ist..].find('>') else { break; };
            let tag = &inner[ist..ist + ie + 1];
            if let Some(name) = html_attr(tag, "name").filter(|s| !s.is_empty()) {
                let itype = html_attr(tag, "type").unwrap_or_else(|| "text".to_string()).to_lowercase();
                let ival = html_attr(tag, "value").unwrap_or_default();
                match itype.as_str() {
                    "hidden" => hidden.push((name, ival)),
                    "password" => password_inputs.push(name),
                    "text" | "email" | "search" => text_inputs.push((name, ival)),
                    "checkbox" => {
                        let v = if ival.is_empty() { "1".to_string() } else { ival };
                        checkboxes.push((name, v));
                    }
                    _ => {}
                }
            }
            p = ist + ie + 1;
        }
        // Scan <textarea ...>
        p = 0;
        while let Some(tr) = inner_low[p..].find("<textarea") {
            let tst = p + tr;
            let Some(te) = inner[tst..].find('>') else { break; };
            let tag = &inner[tst..tst + te + 1];
            if let Some(name) = html_attr(tag, "name").filter(|s| !s.is_empty()) {
                textareas.push(name);
            } else if let Some(id) = html_attr(tag, "id").filter(|s| !s.is_empty()) {
                textareas.push(id);
            }
            p = tst + te + 1;
        }
        // Scan <select ...>
        p = 0;
        while let Some(sr) = inner_low[p..].find("<select") {
            let sst = p + sr;
            let Some(se) = inner[sst..].find('>') else { break; };
            let tag = &inner[sst..sst + se + 1];
            if let Some(name) = html_attr(tag, "name").filter(|s| !s.is_empty()) {
                selects.push(name);
            }
            p = sst + se + 1;
        }

        let raw_snippet: String = inner.chars().take(400).collect();

        forms.push(ParsedHtmlForm {
            action,
            hidden,
            text_inputs,
            password_inputs,
            textareas,
            selects,
            checkboxes,
            raw_snippet,
        });
        pos = (f_end + 7).min(html.len());
    }
    forms
}

#[allow(dead_code)]
fn extract_links_matching(html: &str, needle: &str) -> Vec<String> {
    let mut out = Vec::new();
    let low = html.to_lowercase();
    let mut pos = 0;
    while let Some(i) = low[pos..].find("href=") {
        let st = pos + i + 5;
        let rest = &html[st..];
        let quote = rest.chars().next().unwrap_or(' ');
        if quote == '"' || quote == '\'' {
            if let Some(end) = rest[1..].find(quote) {
                let href = rest[1..1 + end].replace("&amp;", "&");
                if href.to_lowercase().contains(needle) && !out.contains(&href) {
                    out.push(href);
                }
                pos = st + end + 2;
                continue;
            }
        }
        pos = st + 1;
    }
    out
}

async fn userside_web_login(cfg: &AppConfig) -> Result<UsWebSession, String> {
    let base = normalize_base_url(&cfg.userside_url);
    if base.is_empty() {
        return Err("UserSide URL не указан".to_string());
    }
    let login = cfg.userside_web_login.trim();
    let pass = cfg.userside_web_password.trim();
    if login.is_empty() || pass.is_empty() {
        return Err("Укажи логин и пароль оператора UserSide в настройках".to_string());
    }

    let mut sess = UsWebSession::new(base);
    let (login_url, html) = sess.get("/oper/").await?;
    let forms = parse_html_forms(&html);
    let login_form = forms
        .into_iter()
        .find(|f| !f.password_inputs.is_empty())
        .ok_or("Не найдена форма входа на /oper/ (возможно уже авторизован или нестандартный URL)")?;

    let mut fields = login_form.hidden.clone();
    let user_field = login_form
        .text_inputs
        .iter()
        .find(|(n, _)| {
            let l = n.to_lowercase();
            l.contains("login") || l.contains("user") || l.contains("name") || l.contains("oper")
        })
        .or_else(|| login_form.text_inputs.first())
        .map(|(n, _)| n.clone())
        .unwrap_or_else(|| "login".to_string());
    let pass_field = login_form
        .password_inputs
        .first()
        .cloned()
        .unwrap_or_else(|| "pass".to_string());

    fields.push((user_field, login.to_string()));
    fields.push((pass_field, pass.to_string()));

    let action = if login_form.action.is_empty() {
        login_url
    } else {
        login_form.action
    };
    let (_after_url, after_html) = sess.post_form(&action, &fields).await?;
    if after_html.to_lowercase().contains("type=\"password\"")
        || after_html.to_lowercase().contains("type='password'")
    {
        return Err("Не удалось войти в UserSide — проверь логин и пароль оператора".to_string());
    }
    info!("[UserSide Web] Logged in as '{}'", login);
    Ok(sess)
}

async fn get_notepad_chapters_api(cfg: &AppConfig) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    if let Ok(v) = us_api_get(cfg, "notepad", "get_chapter", &[]).await {
        let data = extract_payload(&v);
        if let Some(obj) = data.as_object() {
            for (k, item) in obj {
                let id = item.get("id").and_then(val_to_i64).or_else(|| k.parse::<i64>().ok()).unwrap_or(0);
                let name = item.get("name").or_else(|| item.get("title")).and_then(|x| x.as_str()).unwrap_or("").trim();
                if id > 0 && !name.is_empty() {
                    map.insert(name.to_lowercase(), id);
                }
            }
        } else if let Some(arr) = data.as_array() {
            for item in arr {
                let id = item.get("id").and_then(val_to_i64).unwrap_or(0);
                let name = item.get("name").or_else(|| item.get("title")).and_then(|x| x.as_str()).unwrap_or("").trim();
                if id > 0 && !name.is_empty() {
                    map.insert(name.to_lowercase(), id);
                }
            }
        }
    }
    map
}

async fn get_notepad_notes_api(cfg: &AppConfig) -> Vec<(i64, i64, String)> {
    // Returns (note_id, chapter_id, title)
    let mut out = Vec::new();
    if let Ok(v) = us_api_get(cfg, "notepad", "get_note", &[]).await {
        let data = extract_payload(&v);
        let items: Vec<(Option<i64>, &Value)> = if let Some(obj) = data.as_object() {
            obj.iter().map(|(k, v)| (k.parse::<i64>().ok(), v)).collect()
        } else if let Some(arr) = data.as_array() {
            arr.iter().map(|v| (None, v)).collect()
        } else {
            Vec::new()
        };
        for (fallback_id, item) in items {
            let nid = item.get("id").and_then(val_to_i64).or(fallback_id).unwrap_or(0);
            let ch_id = item.get("chapter_id").and_then(val_to_i64).unwrap_or(0);
            let name = item
                .get("name")
                .or_else(|| item.get("title"))
                .or_else(|| item.get("caption"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if nid > 0 {
                out.push((nid, ch_id, name));
            }
        }
    }
    out
}

fn is_global_search_form(f: &ParsedHtmlForm) -> bool {
    f.hidden.iter().any(|(k, v)| {
        k == "core_section" && (v == "customer_list" || v == "device")
    })
}

fn plain_to_notepad_html(title: &str, text: &str) -> String {
    let esc = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\n', "<br>\n");
    format!("<h3>{}</h3>\n<p>{}</p>", title, esc)
}

async fn submit_notepad_form(
    sess: &mut UsWebSession,
    page_url: &str,
    title: &str,
    body_html: &str,
    chapter_id: Option<i64>,
    check_all_checkboxes: bool,
) -> Result<(), String> {
    let (cur_url, html) = sess.get(page_url).await?;
    let forms = parse_html_forms(&html);
    let form = forms
        .into_iter()
        .filter(|f| !is_global_search_form(f))
        .find(|f| {
            f.hidden.iter().any(|(k, v)| k == "core_section" && v == "notepad")
                || !f.textareas.is_empty()
                || !f.text_inputs.is_empty()
        })
        .ok_or_else(|| format!("Форма Блокнота не найдена на {}", cur_url))?;

    let mut fields: Vec<(String, String)> = form.hidden.clone();
    if !title.is_empty() {
        let title_field = form
            .text_inputs
            .iter()
            .find(|(n, _)| {
                let l = n.to_lowercase();
                l == "name" || l.contains("title") || l.contains("caption") || l.contains("subject")
            })
            .or_else(|| form.text_inputs.first())
            .map(|(n, _)| n.clone());
        if let Some(tf) = title_field {
            fields.retain(|(k, _)| k != &tf);
            fields.push((tf, title.to_string()));
        }
    }

    // For UserSide chapter_save (dialog_add_chapter / dialog_edit_chapter):
    // Preserve any existing chapter_field[...] columns; if none exist yet, populate chapter_field_new[1]
    // so dialog_new_note / dialog_edit_note has a <textarea name="field[...]">!
    if check_all_checkboxes {
        let mut has_existing_col = false;
        for (k, v) in &form.text_inputs {
            if k.starts_with("chapter_field[") && !v.trim().is_empty() {
                has_existing_col = true;
                fields.push((k.clone(), v.clone()));
            }
        }
        if !has_existing_col {
            if let Some((new_col, _)) = form
                .text_inputs
                .iter()
                .find(|(k, _)| k == "chapter_field_new[1]" || k.starts_with("chapter_field_new["))
            {
                fields.push((new_col.clone(), "Актуальные данные".to_string()));
            }
        }
    }

    if !body_html.is_empty() {
        if let Some(ta) = form.textareas.first().cloned() {
            fields.retain(|(k, _)| k != &ta);
            fields.push((ta, body_html.to_string()));
        } else {
            warn!(
                "[UserSide Notepad] No <textarea> found on {}! form_snippet={}",
                page_url,
                form.raw_snippet.replace('\n', " ").replace('\r', " ")
            );
        }
    }

    if let Some(cid) = chapter_id {
        if let Some(sf) = form
            .selects
            .iter()
            .find(|n| n.to_lowercase().contains("chapter") || n.to_lowercase().contains("razdel"))
            .or_else(|| form.selects.first())
            .cloned()
        {
            fields.retain(|(k, _)| k != &sf);
            fields.push((sf, cid.to_string()));
        } else {
            for (k, v) in fields.iter_mut() {
                if k.to_lowercase().contains("chapter") {
                    *v = cid.to_string();
                }
            }
        }
    }

    if check_all_checkboxes {
        for (ck, cv) in &form.checkboxes {
            fields.push((ck.clone(), cv.clone()));
        }
    }

    let action = if form.action.is_empty() {
        cur_url.clone()
    } else {
        form.action
    };
    let field_names: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
    info!(
        "[UserSide Notepad] POST {} (from {}) fields={:?} checkboxes={}",
        action,
        page_url,
        field_names,
        form.checkboxes.len()
    );
    let (_after, _resp) = sess.post_form(&action, &fields).await?;
    Ok(())
}

pub async fn sync_userside_notepad(cfg: &AppConfig) -> Result<String, String> {
    let mut sess = userside_web_login(cfg).await?;
    let now_s = chrono::Local::now().format("%d.%m.%Y %H:%M").to_string();

    let gpv_plain = format!(
        "Обновлено: {}\n\n{}",
        now_s,
        crate::zoe_power::build_svet_report(None).await
    );
    let outages_plain = format!(
        "Обновлено: {}\n\n{}",
        now_s,
        crate::zoe_power::build_outages_report(None).await
    );

    let boards = [
        ("Графики выключений", plain_to_notepad_html("Графики выключений (ЗОЭ)", &gpv_plain)),
        (
            "Плановые и Аварийные Выключения",
            plain_to_notepad_html("Плановые и Аварийные Выключения (ЗОЭ)", &outages_plain),
        ),
    ];

    let mut chapters = get_notepad_chapters_api(cfg).await;
    let notes = get_notepad_notes_api(cfg).await;
    let mut done_titles = Vec::new();

    for (title, body_html) in boards {
        let low_title = title.to_lowercase();
        let mut ch_id = chapters.get(&low_title).copied();

        // 1. Create chapter (with all profile checkboxes enabled so all operators see it)
        if ch_id.is_none() {
            submit_notepad_form(
                &mut sess,
                "/oper/?core_section=notepad&action=dialog_add_chapter",
                title,
                "",
                None,
                true,
            )
            .await?;
            chapters = get_notepad_chapters_api(cfg).await;
            ch_id = chapters.get(&low_title).copied();
            info!("[UserSide Notepad] Created chapter '{}' -> id={:?}", title, ch_id);
        } else if let Some(existing_cid) = ch_id {
            // Ensure existing chapter also has visibility checkboxes enabled for all profiles
            let edit_ch_url = format!(
                "/oper/?core_section=notepad&action=dialog_edit_chapter&id={}",
                existing_cid
            );
            let _ = submit_notepad_form(&mut sess, &edit_ch_url, title, "", None, true).await;
        }

        let Some(cid) = ch_id else {
            return Err(format!(
                "Раздел «{}» не появился в Блокноте — проверь права учётки «{}» на создание разделов Блокнота",
                title, cfg.userside_web_login
            ));
        };

        // 2. Find existing note in this chapter (API notes have chapter_id)
        let existing_note = notes
            .iter()
            .find(|(_, c, _)| *c == cid)
            .map(|(nid, _, _)| *nid);

        if let Some(nid) = existing_note {
            let edit_url = format!("/oper/?core_section=notepad&action=dialog_edit_note&id={}", nid);
            submit_notepad_form(&mut sess, &edit_url, title, &body_html, Some(cid), false).await?;
            done_titles.push(format!("{} (обновлено #{})", title, nid));
        } else {
            let new_url = format!(
                "/oper/?core_section=notepad&action=dialog_new_note&chapter_id={}",
                cid
            );
            submit_notepad_form(&mut sess, &new_url, title, &body_html, Some(cid), false).await?;
            done_titles.push(format!("{} (создано в разделе #{})", title, cid));
        }
    }

    let summary = format!("Блокнот обновлён: {}", done_titles.join("; "));
    info!("[UserSide Notepad] {}", summary);
    Ok(summary)
}

pub async fn debug_notepad_forms(cfg: &AppConfig) -> Result<String, String> {
    let mut sess = userside_web_login(cfg).await?;
    let chapters = get_notepad_chapters_api(cfg).await;
    let notes = get_notepad_notes_api(cfg).await;
    let mut out = vec![
        format!("API chapters: {:?}", chapters),
        format!("API notes ({}): {:?}", notes.len(), notes.iter().take(10).collect::<Vec<_>>()),
    ];

    let sample_ch = chapters.values().next().copied().unwrap_or(1);
    let sample_note = notes.last().map(|(nid, _, _)| *nid).unwrap_or(1);
    let pages = [
        ("add_ch", "/oper/?core_section=notepad&action=dialog_add_chapter".to_string()),
        ("edit_ch", format!("/oper/?core_section=notepad&action=dialog_edit_chapter&id={}", sample_ch)),
        ("edit_note", format!("/oper/?core_section=notepad&action=dialog_edit_note&id={}", sample_note)),
    ];

    for (label, path) in pages {
        if let Ok((_u, html)) = sess.get(&path).await {
            let forms: Vec<_> = parse_html_forms(&html)
                .into_iter()
                .filter(|f| !is_global_search_form(f))
                .collect();
            out.push(format!("[{}] forms={}", label, forms.len()));
            for (i, f) in forms.iter().enumerate() {
                out.push(format!(
                    "  F#{}: act='{}' hid={:?} txt={:?} ta={:?} sel={:?} chk={:?}",
                    i, f.action, f.hidden, f.text_inputs, f.textareas, f.selects, f.checkboxes
                ));
            }
            if forms.iter().all(|f| f.textareas.is_empty()) && label == "edit_note" {
                let snip: String = html.chars().take(500).collect();
                out.push(format!("  edit_note HTML: {}", snip.replace('\n', " ")));
            }
        }
    }
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_state_name_does_not_match_not_completed() {
        assert!(!is_closed_state_name("Не выполнено"));
        assert!(!is_closed_state_name("Не виконано"));
        assert!(!is_closed_state_name("Не закрыто"));
        assert!(!is_closed_state_name("В работе"));
        assert!(!is_closed_state_name("Отложено"));
        assert!(is_closed_state_name("Выполнено"));
        assert!(is_closed_state_name("Виконано"));
        assert!(is_closed_state_name("Закрыто"));
        assert!(is_closed_state_name("Отменено"));
        assert!(is_closed_state_name("Скасовано"));
    }

    #[test]
    fn voice_prompt_falls_back_to_customer_when_address_empty() {
        let task = UserSideTask {
            id: 9075,
            type_name: "Ремонт".to_string(),
            state_id: 1,
            state_name: "Не выполнено".to_string(),
            description: "Нет интернета".to_string(),
            address: String::new(),
            customer: "Дом: Космическая, 91 Подъезд: 2 Этаж: 3 Квартира: 47".to_string(),
            phone: String::new(),
            date_do: String::new(),
            date_add: String::new(),
            assignees: vec![],
            customer_ids: vec![],
            is_expired: false,
            power_info: String::new(),
        };
        let prompt = build_new_task_voice_prompt(&task);
        assert!(prompt.contains("9075"));
        assert!(prompt.contains("Космическая"));
    }
}
