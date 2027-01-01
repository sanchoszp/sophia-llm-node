use std::collections::HashMap;
use std::sync::Arc;
use base64::Engine;
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::audio::synth_timer_chime;
use crate::pc_tools;
use crate::state::AppState;

/// Spawns Telegram long-polling bot (text, voice notes, photos, tool calls, and alert pushes).

pub fn spawn_telegram_bot(state: Arc<AppState>) {
    spawn_spontaneous_telegram_loop(state.clone());
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(40))
            .user_agent("CyberGirl-Hub/1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let mut offset: i64 = 0;
        let mut histories: HashMap<i64, Vec<Value>> = HashMap::new();
        let mut logged_start = false;

        loop {
            let cfg = state.config.read().await.clone();
            let token = cfg.telegram_bot_token.trim().to_string();
            if token.is_empty() {
                logged_start = false;
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                continue;
            }

            if !logged_start {
                logged_start = true;
                info!("Telegram bot polling started");
                state.push_log("system", "Telegram-бот запущен (long-polling)").await;
            }

            let url = format!(
                "https://api.telegram.org/bot{}/getUpdates?timeout=25&offset={}",
                token, offset
            );

            let resp = match client.get(&url).send().await {
                Ok(r) => r,
                Err(e) => {
                    warn!("Telegram poll error: {}", e);
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    continue;
                }
            };

            let Ok(data) = resp.json::<Value>().await else {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                continue;
            };

            let Some(updates) = data.get("result").and_then(|v| v.as_array()) else {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                continue;
            };

            for upd in updates {
                if let Some(uid) = upd.get("update_id").and_then(|v| v.as_i64()) {
                    offset = uid + 1;
                }
                if let Some(cb) = upd.get("callback_query") {
                    crate::tg_features::handle_callback_query(&client, &state, &token, cb).await;
                    continue;
                }
                let Some(msg) = upd.get("message") else { continue };
                let Some(chat_id) = msg.get("chat").and_then(|c| c.get("id")).and_then(|v| v.as_i64()) else {
                    continue;
                };

                // Access control: if allowed list is empty, auto-bind first user chat_id and save!
                let mut allowed = cfg.parsed_telegram_chats();
                if allowed.is_empty() {
                    allowed.push(chat_id);
                    {
                        let mut wcfg = state.config.write().await;
                        wcfg.telegram_allowed_chat_ids = chat_id.to_string();
                        let _ = wcfg.save();
                    }
                    state
                        .push_log("system", format!("Telegram: привязан владелец chat_id={}", chat_id))
                        .await;
                } else if !allowed.contains(&chat_id) {
                    warn!("Telegram: ignored unauthorized chat_id={}", chat_id);
                    continue;
                }

                // Build user parts (text, photo, or voice note)
                let mut user_parts: Vec<Value> = Vec::new();
                let mut log_preview = String::new();

                // 0. Smart Vault auto-capture for forwarded messages (#2 «Переслал -> София запомнила»)
                if crate::tg_features::is_forwarded_message(msg) {
                    let photo_bytes = if let Some(fid) = msg
                        .get("photo")
                        .and_then(|v| v.as_array())
                        .and_then(|arr| arr.last())
                        .and_then(|p| p.get("file_id"))
                        .and_then(|v| v.as_str())
                    {
                        download_telegram_file(&client, &token, fid).await.ok()
                    } else {
                        None
                    };
                    crate::tg_features::handle_forwarded_to_vault(&client, &state, &token, chat_id, msg, photo_bytes).await;
                    continue;
                }

                // 1. Direct File Teleport (Phone -> PC: document / audio / video, or photo with /save caption)
                let caption_str = msg.get("caption").and_then(|v| v.as_str()).unwrap_or("").trim();
                let cap_low = caption_str.to_lowercase();
                let want_open = cap_low.contains("open") || cap_low.contains("открой") || cap_low.contains("відкрий");
                let want_save_photo = cap_low.starts_with("/save") || cap_low.contains("сохрани") || cap_low.contains("збережи") || want_open;

                let teleport_item: Option<(String, String)> = if let Some(doc) = msg.get("document") {
                    let fid = doc.get("file_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let fname = doc.get("file_name").and_then(|v| v.as_str()).unwrap_or("file.bin").to_string();
                    if !fid.is_empty() { Some((fid, fname)) } else { None }
                } else if let Some(aud) = msg.get("audio") {
                    let fid = aud.get("file_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let fname = aud.get("file_name").and_then(|v| v.as_str()).unwrap_or("audio.mp3").to_string();
                    if !fid.is_empty() { Some((fid, fname)) } else { None }
                } else if let Some(vid) = msg.get("video").filter(|_| caption_str.is_empty() || want_save_photo) {
                    let fid = vid.get("file_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let fname = vid.get("file_name").and_then(|v| v.as_str()).unwrap_or("video.mp4").to_string();
                    if !fid.is_empty() { Some((fid, fname)) } else { None }
                } else if want_save_photo {
                    msg.get("photo").and_then(|v| v.as_array()).and_then(|arr| arr.last()).and_then(|p| p.get("file_id")).and_then(|v| v.as_str()).map(|fid| {
                        let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
                        (fid.to_string(), format!("photo_{}.jpg", ts))
                    })
                } else {
                    None
                };

                if let Some((fid, raw_name)) = teleport_item {
                    match download_telegram_file(&client, &token, &fid).await {
                        Ok(bytes) => {
                            let dir = telegram_inbox_dir();
                            let _ = std::fs::create_dir_all(&dir);
                            let safe_name = sanitize_filename(&raw_name);
                            let dest = dir.join(&safe_name);
                            match tokio::fs::write(&dest, &bytes).await {
                                Ok(_) => {
                                    let dest_str = dest.to_string_lossy().to_string();
                                    let mut note = format!(
                                        "📦 Файл телепортирован на ПК ({:.1} КБ):\n{}",
                                        bytes.len() as f64 / 1024.0,
                                        dest_str
                                    );
                                    if want_open {
                                        if crate::pc_tools::open_on_pc(&dest_str).await.is_ok() {
                                            note.push_str("\n✅ Открыт на ПК.");
                                        }
                                    }
                                    state.push_log("system", format!("TG Телепорт -> ПК: {}", safe_name)).await;
                                    let _ = send_telegram_text(&client, &token, chat_id, &note).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("Ошибка сохранения на ПК: {}", e)).await;
                                }
                            }
                        }
                        Err(e) => {
                            let _ = send_telegram_text(&client, &token, chat_id, &format!("Ошибка скачивания из Telegram: {}", e)).await;
                        }
                    }
                    continue;
                }

                if let Some(cmd_txt) = msg.get("text").and_then(|v| v.as_str())
                    .or_else(|| msg.get("caption").and_then(|v| v.as_str()))
                {
                    let trimmed = cmd_txt.trim();
                    if trimmed == "/p4clips" {
                        let st_c = state.clone();
                        let cli = client.clone();
                        let tok = token.clone();
                        tokio::spawn(async move {
                            match crate::p4_cmd_center::list_p4_clips(st_c).await {
                                Ok(v) => {
                                    let list = v.get("clips").and_then(|x| x.as_array())
                                        .map(|arr| {
                                            if arr.is_empty() {
                                                "На microSD P4 пока нет клипов в /sdcard/anim/.".to_string()
                                            } else {
                                                let items: Vec<String> = arr.iter().filter_map(|x| x.as_str().map(|s| format!("• {}", s))).collect();
                                                format!("🎬 Клипы на ESP32-P4 ({}):\n{}", items.len(), items.join("\n"))
                                            }
                                        })
                                        .unwrap_or_else(|| format!("🎬 Ответ P4: {}", v));
                                    let _ = send_telegram_text(&cli, &tok, chat_id, &list).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&cli, &tok, chat_id, &format!("❌ Не удалось получить список клипов P4: {}", e)).await;
                                }
                            }
                        });
                        continue;
                    }
                    if trimmed == "/p4clip" || trimmed.starts_with("/p4clip ") {
                        let arg = trimmed.strip_prefix("/p4clip").unwrap_or("").trim().to_string();
                        let media_holder = if msg.get("video").is_some() || msg.get("animation").is_some() || msg.get("document").is_some() || msg.get("video_note").is_some() {
                            Some(msg)
                        } else {
                            msg.get("reply_to_message")
                        };
                        let media_info: Option<(String, String, String)> = media_holder.and_then(|m| {
                            if let Some(v) = m.get("video") {
                                let fid = v.get("file_id")?.as_str()?.to_string();
                                let fname = v.get("file_name").and_then(|x| x.as_str()).unwrap_or("clip.mp4").to_string();
                                Some((fid, "mp4".to_string(), fname))
                            } else if let Some(v) = m.get("animation") {
                                let fid = v.get("file_id")?.as_str()?.to_string();
                                let fname = v.get("file_name").and_then(|x| x.as_str()).unwrap_or("anim.mp4").to_string();
                                Some((fid, "mp4".to_string(), fname))
                            } else if let Some(v) = m.get("video_note") {
                                let fid = v.get("file_id")?.as_str()?.to_string();
                                Some((fid, "mp4".to_string(), "note.mp4".to_string()))
                            } else if let Some(v) = m.get("document") {
                                let fid = v.get("file_id")?.as_str()?.to_string();
                                let fname = v.get("file_name").and_then(|x| x.as_str()).unwrap_or("clip.mp4").to_string();
                                let ext = std::path::Path::new(&fname).extension().and_then(|s| s.to_str()).unwrap_or("mp4").to_string();
                                Some((fid, ext, fname))
                            } else {
                                None
                            }
                        });
                        let st_c = state.clone();
                        let cli = client.clone();
                        let tok = token.clone();
                        if let Some((fid, ext, fname)) = media_info {
                            let clip_name = if !arg.is_empty() {
                                arg
                            } else {
                                std::path::Path::new(&fname).file_stem().and_then(|s| s.to_str()).unwrap_or("clip").to_string()
                            };
                            let _ = send_telegram_text(&client, &token, chat_id, &format!("🎬 Конвертирую в 352×352 25fps MJPEG и отправляю на ESP32-P4 («{}»)...", clip_name)).await;
                            tokio::spawn(async move {
                                match download_telegram_file(&cli, &tok, &fid).await {
                                    Ok(bytes) => {
                                        match crate::p4_cmd_center::push_clip_bytes_to_p4(st_c, bytes, &ext, &clip_name).await {
                                            Ok(res) => {
                                                let kb = res.get("kb").and_then(|x| x.as_u64()).unwrap_or(0);
                                                let nm = res.get("name").and_then(|x| x.as_str()).unwrap_or(&clip_name);
                                                let _ = send_telegram_text(&cli, &tok, chat_id, &format!("✅ Клип {} ({} КБ) залит на ESP32-P4 по Wi-Fi и добавлен в ротацию!", nm, kb)).await;
                                            }
                                            Err(e) => {
                                                let _ = send_telegram_text(&cli, &tok, chat_id, &format!("❌ Ошибка отправки на P4: {}", e)).await;
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        let _ = send_telegram_text(&cli, &tok, chat_id, &format!("❌ Не удалось скачать видео из Telegram: {}", e)).await;
                                    }
                                }
                            });
                        } else if !arg.is_empty() {
                            let _ = send_telegram_text(&client, &token, chat_id, "🎬 Конвертирую локальный файл и отправляю на ESP32-P4...").await;
                            tokio::spawn(async move {
                                match crate::p4_cmd_center::push_clip_file_to_p4(st_c, &arg, None).await {
                                    Ok(res) => {
                                        let kb = res.get("kb").and_then(|x| x.as_u64()).unwrap_or(0);
                                        let nm = res.get("name").and_then(|x| x.as_str()).unwrap_or("clip.mjpg");
                                        let _ = send_telegram_text(&cli, &tok, chat_id, &format!("✅ Клип {} ({} КБ) залит на ESP32-P4 по Wi-Fi!", nm, kb)).await;
                                    }
                                    Err(e) => {
                                        let _ = send_telegram_text(&cli, &tok, chat_id, &format!("❌ {}", e)).await;
                                    }
                                }
                            });
                        } else {
                            let _ = send_telegram_text(&client, &token, chat_id, r"Использование: отправь видео/GIF с подписью `/p4clip имя` (или ответь на видео командой `/p4clip имя`), либо укажи путь к файлу на ПК: `/p4clip C:\path\clip.mp4`.").await;
                        }
                        continue;
                    }
                }

                if let Some(text) = msg.get("text").and_then(|v| v.as_str()) {
                    let trimmed = text.trim();
                    if trimmed == "/start" || trimmed == "/help" {
                        let help_msg = concat!(
                            "Привет! Я София — подключена к твоему ПК, ESP32-P4, UserSide и ЗОЭ.\n\n",
                            "⚡ СВЕТ И ОТКЛЮЧЕНИЯ (ЗОЭ):\n",
                            "• /svet [адрес/очередь] (/light, /power) — график ГПВ\n",
                            "• /outages [улица] (/avarii, /plan) — аварии и плановые\n\n",
                            "📋 USERSIDE ERP:\n",
                            "• /tasks [фильтр] (/us, /заявки) — открытые заявки со светом\n",
                            "• /map [фильтр] (/карта) — карта заявок + маршрут\n",
                            "• /task <№>, /comment <№> <текст>, /done <№> [коммент]\n",
                            "• /newtask <тип>; <адрес>; <описание> [; <дата>] (/addtask)\n",
                            "• /syncpower, /syncnotepad, /taskraw <№>, /notepadraw\n\n",
                            "🎛 ПУЛЬТ, ПК, МУЗЫКА И УМНЫЙ ДОМ:\n",
                            "• /panel (/pult) — пульт ПК, музыки и розеток Tuya; /tuya — статус\n",
                            "• /wake (/talk, /mic) — разбудить Софию; /vol <0-100|+15|-15>\n",
                            "• /mp3 <трек/URL>, /screen [вопрос], /inbox, /get <файл>\n\n",
                            "🧬 САМОАРХИТЕКТУРА И САМОАНАЛИЗ СОФИИ:\n",
                            "• /modules — все инициативы; /module <id> — триггер и шаги конкретного модуля\n",
                            "• /bricks — запросы Софии на новые системные кирпичики\n",
                            "• /approve <id>, /reject <id>, /rollback <id> — управление модулями\n",
                            "• /propose [module|rule] — запустить создание модуля/правила прямо сейчас\n",
                            "• /reflect — свежий самоанализ; /wishlist [del <id>|clear] — пожелания\n",
                            "• /audit [on|off] — Внутренний критик SymFSM\n\n",
                            "🕸 ПАМЯТЬ, ПРОЕКТЫ И СОСТОЯНИЕ САШИ:\n",
                            "• /graph [add С | связь | О | del <№>] — Граф знаний\n",
                            "• /projects [add|pain|done|del] — лог техпроектов; /workdirs [add|del] — рабочие папки ПК\n",
                            "• /memo (/pnotes) [add Заголовок | текст | del <id>] — личные заметки (+ папка sophia_notes/)\n",
                            "• /arc [add ...|done <id>] — Линия дня; /loops [add ...|done <id>] — гештальты\n",
                            "• /playbooks — плейбуки и уроки неудач\n",
                            "• /loc [дома|в дороге|на выезде], /mood — настроение, /vitals — биометрия с часов\n\n",
                            "🧠 АРХИВ, НЕБО, ДАЙДЖЕСТ И ВЕБ-АГЕНТ:\n",
                            "• /digest [on|off], /day, /watch [on|off] (небо)\n",
                            "• /research <задача/URL> (/r), /watchweb <интервал> <URL> | <условие>, /monitors\n",
                            "• /save, /remind, /find, /notes (/vault), /delnote <№|all> — архив и напоминания\n\n",
                            "💬 ОБЩЕНИЕ, ГОЛОС И МЕДИА:\n",
                            "• /voice [on|off], /text, /circle (/video), /vibe [режим]\n",
                            "• /stats (/bio, /core) — Живое Ядро; /pause — Протокол Паузы\n",
                            "• /dream [new|consolidate], /dmn, /think <вопрос>\n",
                            "• /selfie [описание], /img <промпт> (/draw), /clip [слот/описание] (/i2v)\n",
                            "• /moments [clear], /ping, /clear"
                        );
                        let _ = send_telegram_text(&client, &token, chat_id, help_msg).await;
                        continue;
                    }
                    if trimmed == "/wiki" || trimmed.starts_with("/wiki ") {
                        let q = trimmed.strip_prefix("/wiki").unwrap_or("").trim().to_string();
                        let reply = tokio::task::spawn_blocking(move || {
                            if q.is_empty() {
                                let st = crate::offline_wiki::status_json();
                                let count = st["archive_count"].as_u64().unwrap_or(0);
                                let total = st["total_articles"].as_u64().unwrap_or(0);
                                let wdir = st["wiki_dir"].as_str().unwrap_or("");
                                if count == 0 {
                                    format!(
                                        "📚 Офлайн-Википедия пока не найдена.\nПоложи Kiwix .zim файл (например wikipedia_ru_all_nopic.zim) в папку:\n{}\nПосле этого работает /wiki <запрос> и автопоиск при вопросах.",
                                        wdir
                                    )
                                } else {
                                    let mut lines = vec![format!("📚 Офлайн-Википедия: {} архив(ов), {} статей:", count, total)];
                                    if let Some(arr) = st["archives"].as_array() {
                                        for a in arr {
                                            lines.push(format!(
                                                "• {} — {:.1} МБ ({} статей)",
                                                a["file_name"].as_str().unwrap_or(""),
                                                a["size_mb"].as_f64().unwrap_or(0.0),
                                                a["article_count"].as_u64().unwrap_or(0),
                                            ));
                                        }
                                    }
                                    lines.push("Поиск: /wiki <тема>".to_string());
                                    lines.join("\n")
                                }
                            } else {
                                let hits = crate::offline_wiki::search_all(&q, 3, 1200);
                                if hits.is_empty() {
                                    format!("📚 В локальных .zim-архивах ничего не найдено по запросу «{}».", q)
                                } else {
                                    let top = &hits[0];
                                    let mut out = format!("📚 {} ({}):\n\n{}", top.title, top.archive, top.snippet);
                                    if hits.len() > 1 {
                                        let others: Vec<String> = hits[1..].iter().map(|h| h.title.clone()).collect();
                                        out.push_str(&format!("\n\nПохожие статьи: {}", others.join(", ")));
                                    }
                                    out
                                }
                            }
                        }).await.unwrap_or_else(|e| format!("⚠️ Ошибка чтения .zim: {}", e));
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/lora" {
                        let st = crate::lora_flywheel::stats_json();
                        let reply = format!(
                            "🧠 LoRA Flywheel:\n• SFT-примеров: {}\n• DPO/Regression-кейсов: {}\n• Экспорт: /api/lora/export?format=sft и format=dpo",
                            st["sft_count"].as_u64().unwrap_or(0),
                            st["dpo_count"].as_u64().unwrap_or(0),
                        );
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/tools" {
                        let tools = crate::dynamic_tools::list_tools();
                        let reply = if tools.is_empty() {
                            "🛠 Пользовательских инструментов пока нет. Создаются в локальном чате или через /api/tools/custom.".to_string()
                        } else {
                            let mut lines = vec![format!("🛠 Пользовательские инструменты ({}):", tools.len())];
                            for t in tools {
                                lines.push(format!("• {} ({}) — {}", t.name, t.runtime, t.description));
                            }
                            lines.join("\n")
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/clear" {
                        histories.remove(&chat_id);
                        let cfg_snap = state.config.read().await.clone();
                        if cfg_snap.telegram_provider.eq_ignore_ascii_case("gallery") {
                            let raw_url = cfg_snap.gallery_llm_url.trim().trim_end_matches('/');
                            let base = if raw_url.is_empty() {
                                "http://192.168.1.174:8770".to_string()
                            } else if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
                                raw_url.to_string()
                            } else {
                                format!("http://{}", raw_url)
                            };
                            let _ = crate::config::apply_bearer_auth(state.http_lan.post(format!("{}/v1/sessions/reset", base)).timeout(std::time::Duration::from_secs(5)), &cfg_snap.gallery_llm_api_key).send().await;
                        }
                        let _ = send_telegram_text(&client, &token, chat_id, "Контекст чата очищен.").await;
                        continue;
                    }
                    if let Some(q) = trimmed.strip_prefix("/thinking ").or_else(|| trimmed.strip_prefix("/think ")) {
                        let q_clean = q.trim();
                        if !q_clean.is_empty() {
                            user_parts.push(json!({ "text": format!("[THINK_MODE] {}", q_clean) }));
                            log_preview = format!("/think {}", q_clean);
                        } else {
                            let _ = send_telegram_text(&client, &token, chat_id, "Напиши вопрос после /think, например: /think как рассчитать антенну 5.8 ГГц?").await;
                            continue;
                        }
                    } else if trimmed == "/tuya" {
                        let cfg_snap = state.config.read().await.clone();
                        match crate::tuya::list_devices(&cfg_snap).await {
                            Ok(devs) => {
                                let rules = state.tuya_schedules.read().await.rules.clone();
                                let mut lines = vec!["🔌 Устройства Tuya / Smart Life:".to_string()];
                                if devs.is_empty() {
                                    lines.push("• Нет устройств".to_string());
                                } else {
                                    for d in &devs {
                                        let st = if !d.online { "🔴 офлайн" } else if d.is_on == Some(true) { "🟢 ВКЛ" } else if d.is_on == Some(false) { "⚪ ВЫКЛ" } else { "🟢 онлайн" };
                                        lines.push(format!("• {} — {}", d.name, st));
                                    }
                                }
                                if !rules.is_empty() {
                                    lines.push("\n⏰ Расписания (дожим после света):".to_string());
                                    for r in &rules {
                                        let en = if r.enabled { "✅" } else { "⏸" };
                                        let act = if r.target_on { "ВКЛ" } else { "ВЫКЛ" };
                                        lines.push(format!("{} {} {} → {} ({})", en, r.time_hhmm, r.device_name, act, r.last_status));
                                    }
                                }
                                let _ = send_telegram_text(&client, &token, chat_id, &lines.join("\n")).await;
                            }
                            Err(e) => {
                                let _ = send_telegram_text(&client, &token, chat_id, &format!("Ошибка Tuya: {}", e)).await;
                            }
                        }
                        continue;
                    } else if trimmed == "/screen" || trimmed.starts_with("/screen ") {
                        let ask = trimmed.strip_prefix("/screen").unwrap_or("").trim();
                        match crate::pc_tools::capture_pc_screen_jpeg().await {
                            Ok(jpg) => {
                                let _ = send_telegram_photo(&client, &token, chat_id, jpg.clone(), "🖥 Скриншот экрана ПК").await;
                                let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
                                user_parts.push(json!({
                                    "inlineData": { "mimeType": "image/jpeg", "data": b64 }
                                }));
                                let prompt_txt = if ask.is_empty() {
                                    "Посмотри на мой экран ПК и кратко прокомментируй, что там происходит (1-3 фразы)."
                                } else {
                                    ask
                                };
                                user_parts.push(json!({ "text": prompt_txt }));
                                log_preview = format!("/screen {}", ask);
                            }
                            Err(e) => {
                                let _ = send_telegram_text(&client, &token, chat_id, &format!("Не удалось снять экран ПК: {}", e)).await;
                                continue;
                            }
                        }
                    }
                    if trimmed == "/skin" || trimmed.starts_with("/skin ") {
                        let arg = trimmed.strip_prefix("/skin").unwrap_or("").trim();
                        let skins = crate::web::list_available_skins();
                        if arg.is_empty() {
                            let cur = state.config.read().await.active_skin.clone();
                            let list_str = skins.iter().map(|sk| if sk == &cur { format!("• {} (активен)", sk) } else { format!("• {}", sk) }).collect::<Vec<_>>().join("\n");
                            let msg = format!("🎨 Активный скин: {}\nДоступные скины:\n{}\n\nПереключить: /skin <имя>", cur, list_str);
                            let _ = send_telegram_text(&client, &token, chat_id, &msg).await;
                        } else {
                            let eff = crate::web::apply_active_skin(&state, arg).await;
                            let has_prof = crate::nightmare::load_skin_profile(&*state.config.read().await).is_some();
                            let note = if has_prof { " (видео + промпт/референс селфи)" } else { " (видео-скин)" };
                            let _ = send_telegram_text(&client, &token, chat_id, &format!("🎨 Переключила скин на «{}»{}", eff, note)).await;
                        }
                        continue;
                    }
                    if trimmed == "/selfie" || trimmed.starts_with("/selfie ") {
                        let desc = trimmed.strip_prefix("/selfie").unwrap_or("").trim().to_string();
                        let cfg_snap = state.config.read().await.clone();
                        let _ = send_telegram_text(&client, &token, chat_id, "📸 Секунду, делаю селфи на телефоне...").await;
                        let st_c = state.clone();
                        let cli = client.clone();
                        let tok = token.clone();
                        tokio::spawn(async move {
                            let model_name = if cfg_snap.nightmare_model.trim().is_empty() { "absolutereality" } else { cfg_snap.nightmare_model.trim() };
                            match crate::nightmare::generate_image(&cfg_snap, &desc, true).await {
                                Ok(img) => {
                                    let cap = if desc.is_empty() {
                                        format!("✨ Лови свеженькое селфи ({})", model_name)
                                    } else {
                                        format!("✨ {}", desc)
                                    };
                                    if let Ok(fname) = crate::local_chat::save_media_bytes("selfie", &img) {
                                        crate::local_chat::mirror_telegram_message("assistant", &cap, Some(fname));
                                    }
                                    let _ = send_telegram_photo(&cli, &tok, chat_id, img, &cap).await;
                                    st_c.push_log("info", format!("[Nightmare] Селфи отправлено в Telegram ({})", model_name)).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&cli, &tok, chat_id, &format!("Не получилось сделать селфи: {}", e)).await;
                                    st_c.push_log("error", format!("[Nightmare] Ошибка /selfie: {}", e)).await;
                                }
                            }
                        });
                        continue;
                    }
                    if trimmed.starts_with("/img ") || trimmed.starts_with("/draw ") {
                        let desc = trimmed
                            .strip_prefix("/img ")
                            .or_else(|| trimmed.strip_prefix("/draw "))
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let cfg_snap = state.config.read().await.clone();
                        let _ = send_telegram_text(&client, &token, chat_id, "🎨 Генерирую картинку на телефоне...").await;
                        let st_c = state.clone();
                        let cli = client.clone();
                        let tok = token.clone();
                        tokio::spawn(async move {
                            match crate::nightmare::generate_image(&cfg_snap, &desc, false).await {
                                Ok(img) => {
                                    if let Ok(fname) = crate::local_chat::save_media_bytes("img", &img) {
                                        crate::local_chat::mirror_telegram_message("assistant", &desc, Some(fname));
                                    }
                                    let _ = send_telegram_photo(&cli, &tok, chat_id, img, &desc).await;
                                    st_c.push_log("info", format!("[Nightmare] Картинка отправлена в Telegram: {}", desc)).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&cli, &tok, chat_id, &format!("Ошибка генерации: {}", e)).await;
                                    st_c.push_log("error", format!("[Nightmare] Ошибка /img: {}", e)).await;
                                }
                            }
                        });
                        continue;
                    }
                    if trimmed == "/clip" || trimmed.starts_with("/clip ") || trimmed == "/i2v" || trimmed.starts_with("/i2v ") {
                        let desc = trimmed
                            .strip_prefix("/clip")
                            .or_else(|| trimmed.strip_prefix("/i2v"))
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let cfg_snap = state.config.read().await.clone();
                        if cfg_snap.llmhub_video_url.trim().is_empty() {
                            let _ = send_telegram_text(
                                &client,
                                &token,
                                chat_id,
                                "🎬 Сначала укажи URL LLM Hub Video API (например http://192.168.1.174:8825) в Web UI!",
                            )
                            .await;
                            continue;
                        }
                        let mut parts = desc.splitn(2, char::is_whitespace);
                        let first_word = parts.next().unwrap_or("").trim();
                        let rest_action = parts.next().unwrap_or("").trim().to_string();
                        let pet_slot = if !first_word.is_empty() {
                            crate::nightmare::resolve_pet_clip_slot(first_word).map(|(s, _)| s.to_string())
                        } else {
                            None
                        };
                        let status_msg = if let Some(ref sl) = pet_slot {
                            format!("🎬 Генерирую клип для пета ({}) из pet_ref.png через LTX-Video 2B NPU (~40 сек)...", sl)
                        } else {
                            "🎬 Делаю живой клип Софии на NPU телефона (селфи → LTX-Video 2B, ~45 сек)...".to_string()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &status_msg).await;
                        let st_c = state.clone();
                        let cli = client.clone();
                        let tok = token.clone();
                        tokio::spawn(async move {
                            let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
                            let ka_cli = cli.clone();
                            let ka_tok = tok.clone();
                            let ka_task = tokio::spawn(async move {
                                let _ = send_chat_action(&ka_cli, &ka_tok, chat_id, "upload_video").await;
                                loop {
                                    tokio::select! {
                                        _ = &mut stop_rx => break,
                                        _ = tokio::time::sleep(std::time::Duration::from_secs(4)) => {
                                            let _ = send_chat_action(&ka_cli, &ka_tok, chat_id, "upload_video").await;
                                        }
                                    }
                                }
                            });
                            if let Some(slot_name) = pet_slot {
                                let res = crate::nightmare::generate_pet_clip(&cfg_snap, &slot_name, &rest_action).await;
                                let _ = stop_tx.send(());
                                let _ = ka_task.await;
                                match res {
                                    Ok((saved_path, mp4)) => {
                                        let fname = saved_path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| format!("{}.mp4", slot_name));
                                        let cap = format!("✅ Клип для пета сохранён: clips\\{}", fname);
                                        if let Err(e) = send_telegram_video(&cli, &tok, chat_id, mp4, &cap).await {
                                            let _ = send_telegram_text(&cli, &tok, chat_id, &format!("Клип сохранён ({}), но не удалось отправить превью: {}", fname, e)).await;
                                        }
                                        st_c.push_log("info", format!("[LLMHub-Video] Сохранён клип пета: {}", saved_path.display())).await;
                                    }
                                    Err(e) => {
                                        let _ = send_telegram_text(&cli, &tok, chat_id, &format!("Не получилось сделать клип пета: {}", e)).await;
                                        st_c.push_log("error", format!("[LLMHub-Video] Ошибка /clip {}: {}", slot_name, e)).await;
                                    }
                                }
                            } else {
                                let res = crate::nightmare::generate_selfie_ltx_video(&cfg_snap, &desc, false).await;
                                let _ = stop_tx.send(());
                                let _ = ka_task.await;
                                match res {
                                    Ok(mp4) => {
                                        let cap = if desc.is_empty() {
                                            "🎬 Лови живой клип (LTX-Video 2B NPU)".to_string()
                                        } else {
                                            format!("🎬 {}", desc)
                                        };
                                        if let Err(e) = send_telegram_video(&cli, &tok, chat_id, mp4, &cap).await {
                                            let _ = send_telegram_text(&cli, &tok, chat_id, &format!("Не удалось отправить видео: {}", e)).await;
                                        } else {
                                            st_c.push_log("info", "[LLMHub-Video] Клип /clip отправлен в Telegram".to_string()).await;
                                        }
                                    }
                                    Err(e) => {
                                        let _ = send_telegram_text(&cli, &tok, chat_id, &format!("Не получилось сгенерировать клип: {}", e)).await;
                                        st_c.push_log("error", format!("[LLMHub-Video] Ошибка /clip: {}", e)).await;
                                    }
                                }
                            }
                        });
                        continue;
                    }
                    if trimmed == "/circle" || trimmed == "/video" {
                        {
                            let mut wcfg = state.config.write().await;
                            wcfg.telegram_reply_mode = "circle".to_string();
                            wcfg.telegram_voice_replies = false;
                            let _ = wcfg.save();
                        }
                        let _ = send_telegram_text(&client, &token, chat_id, "🎥 Окей, теперь буду слать тебе живые кружочки! (/voice — голосовые, /text — текст)").await;
                        continue;
                    }
                    if trimmed == "/text" {
                        {
                            let mut wcfg = state.config.write().await;
                            wcfg.telegram_reply_mode = "text".to_string();
                            wcfg.telegram_voice_replies = false;
                            let _ = wcfg.save();
                        }
                        let _ = send_telegram_text(&client, &token, chat_id, "💬 Переключилась на текстовые ответы.").await;
                        continue;
                    }
                    if trimmed == "/voice" || trimmed.starts_with("/voice ") {
                        let arg = trimmed.strip_prefix("/voice").unwrap_or("").trim().to_lowercase();
                        let reply_msg = if arg == "off" || arg == "выкл" || arg == "0" {
                            let mut wcfg = state.config.write().await;
                            wcfg.telegram_reply_mode = "text".to_string();
                            wcfg.telegram_voice_replies = false;
                            let _ = wcfg.save();
                            "💬 Переключилась обратно на текст."
                        } else {
                            let mut wcfg = state.config.write().await;
                            wcfg.telegram_reply_mode = "voice".to_string();
                            wcfg.telegram_voice_replies = true;
                            let _ = wcfg.save();
                            "🎙 Окей, теперь отвечаю голосовыми! (/circle — кружочки, /text — текст)"
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, reply_msg).await;
                        continue;
                    }
                    if trimmed == "/vibe" || trimmed.starts_with("/vibe ") {
                        let arg = trimmed.strip_prefix("/vibe").unwrap_or("").trim().to_lowercase();
                        if arg.is_empty() {
                            let rel = state.relationship.read().await.clone();
                            let info_msg = format!(
                                "❤️ Близость: {}/100\n✨ Настроение: {}\n🎭 Вайб: {}\n\nСменить: /vibe casual | flirt | cyber | cozy",
                                rel.affection, rel.mood, rel.vibe_label_ru()
                            );
                            let _ = send_telegram_text(&client, &token, chat_id, &info_msg).await;
                        } else {
                            let chosen = {
                                let mut rel = state.relationship.write().await;
                                rel.set_vibe(&arg)
                            };
                            // Sync vibe to ESP32-S3 screen!
                            match chosen {
                                "flirt" => {
                                    state.send_device_json(&json!({ "type": "emotion", "emotion": "loving" }));
                                    state.send_device_json(&json!({ "type": "activity", "activity": "bath_neon" }));
                                }
                                "cyber" => {
                                    state.send_device_json(&json!({ "type": "emotion", "emotion": "wink" }));
                                    state.send_device_json(&json!({ "type": "activity", "activity": "drone_bench" }));
                                }
                                "cozy" => {
                                    state.send_device_json(&json!({ "type": "emotion", "emotion": "happy" }));
                                    state.send_device_json(&json!({ "type": "activity", "activity": "cyber_cat" }));
                                }
                                _ => {
                                    state.send_device_json(&json!({ "type": "activity", "activity": "auto" }));
                                }
                            }
                            let rel = state.relationship.read().await.clone();
                            let _ = send_telegram_text(
                                &client,
                                &token,
                                chat_id,
                                &format!("🎭 Включила вайб: {} (❤️ {}/100)", rel.vibe_label_ru(), rel.affection),
                            ).await;
                        }
                        continue;
                    }
                    if trimmed == "/stats" || trimmed == "/bio" || trimmed == "/core" {
                        let kg_len = state.knowledge_graph.read().await.triplets.len();
                        let txt = state.living_core.read().await.format_stats_tg(kg_len);
                        let _ = send_telegram_text(&client, &token, chat_id, &txt).await;
                        continue;
                    }
                    if trimmed == "/audit" || trimmed.starts_with("/audit ") {
                        let arg = trimmed.strip_prefix("/audit").unwrap_or("").trim().to_lowercase();
                        let reply = {
                            let mut lc = state.living_core.write().await;
                            match arg.as_str() {
                                "on" | "1" | "вкл" => {
                                    lc.audit_mode = true;
                                    lc.save();
                                    "🧠 Внутренний критик (SymFSM Metacognition) ВКЛЮЧЁН.
Перед личными ответами София будет проверять намерения по энергии, тени и ценностям.".to_string()
                                }
                                "off" | "0" | "выкл" => {
                                    lc.audit_mode = false;
                                    lc.save();
                                    "🧠 Внутренний критик (SymFSM Metacognition) ВЫКЛЮЧЕН — ответы идут напрямую без предвербального аудита.".to_string()
                                }
                                _ => {
                                    let st = if lc.audit_mode { "ВКЛ" } else { "выкл" };
                                    let thought = if lc.last_internal_thought.is_empty() { "—" } else { lc.last_internal_thought.as_str() };
                                    let reps = if lc.last_symfsm_repairs.is_empty() { "нет".to_string() } else { lc.last_symfsm_repairs.join("; ") };
                                    format!(
                                        "🧠 Внутренний критик (SymFSM): {}
• Аудитов: {} | Правок: {}
• Последняя скрытая мысль: «{}»
• Последние правки: {}

Использование: /audit on | /audit off",
                                        st, lc.symfsm_audit_count, lc.symfsm_repair_count, thought, reps
                                    )
                                }
                            }
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/propose" || trimmed.starts_with("/propose ") {
                        let _ = send_typing(&client, &token, chat_id).await;
                        let arg = trimmed.strip_prefix("/propose").unwrap_or("").trim().to_lowercase();
                        let pref = match arg.as_str() {
                            "module" | "mod" | "модуль" => Some("module"),
                            "rule" | "правило" => Some("rule"),
                            _ => None,
                        };
                        let reply = match crate::self_arch::run_autonomous_proposal_ex(state.clone(), true, pref).await {
                            Ok(card) => card,
                            Err(msg) => msg,
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/mind" || trimmed.starts_with("/mind ")
                        || trimmed == "/thoughts" || trimmed.starts_with("/thoughts ")
                        || trimmed == "/мысли" || trimmed.starts_with("/мысли ")
                    {
                        let arg = trimmed
                            .split_once(' ')
                            .map(|(_, r)| r.trim().to_lowercase())
                            .unwrap_or_default();
                        let reply = if arg.is_empty() {
                            state.thought_stream.read().await.format_mind_tg()
                        } else if arg == "now" || arg == "сейчас" {
                            match crate::thought_stream::run_thought_tick(state.clone(), true).await {
                                Ok(e) => {
                                    let mut msg = format!("💭 [{} | {}]
{}", e.time, e.mood, e.thought);
                                    if !e.intention.is_empty() {
                                        msg.push_str(&format!("

🎯 Намерение: {}", e.intention));
                                    }
                                    if !e.spoken_text.is_empty() {
                                        msg.push_str(&format!("

🗣 Сказала на P4: «{}»", e.spoken_text));
                                    }
                                    msg
                                }
                                Err(err) => format!("Не удалось поймать мысль: {}", err),
                            }
                        } else if arg == "clear intentions" || arg == "очистить намерения" {
                            let mut ts = state.thought_stream.write().await;
                            let n = ts.intentions.len();
                            ts.intentions.clear();
                            ts.save();
                            format!("🧹 Очистила список намерений ({} шт.).", n)
                        } else if arg == "clear" || arg == "очистить" || arg == "reset" {
                            let mut ts = state.thought_stream.write().await;
                            let n_entries = ts.entries.len();
                            let n_ints = ts.intentions.len();
                            ts.entries.clear();
                            ts.intentions.clear();
                            ts.last_thought_text.clear();
                            ts.save();
                            format!("🧹 Очистила поток сознания: мыслей — {}, намерений — {}.", n_entries, n_ints)
                        } else if arg == "on" || arg == "вкл" {
                            let mut ts = state.thought_stream.write().await;
                            ts.enabled = true;
                            ts.save();
                            "🧠 Shadow Thought Stream ВКЛЮЧЁН — София думает в фоне на локальной Gemma.".to_string()
                        } else if arg == "off" || arg == "выкл" {
                            let mut ts = state.thought_stream.write().await;
                            ts.enabled = false;
                            ts.save();
                            "🧠 Shadow Thought Stream поставлен на паузу.".to_string()
                        } else if arg == "voice on" || arg == "голос вкл" {
                            let mut ts = state.thought_stream.write().await;
                            ts.speak_enabled = true;
                            ts.save();
                            "🗣 Спонтанные реплики из потока сознания на P4 ВКЛЮЧЕНЫ (антиспам 25 мин).".to_string()
                        } else if arg == "voice off" || arg == "голос выкл" {
                            let mut ts = state.thought_stream.write().await;
                            ts.speak_enabled = false;
                            ts.save();
                            "💭 София оставляет мысли при себе (без спонтанной озвучки на P4).".to_string()
                        } else if arg == "selfie on" || arg == "селфи вкл" {
                            let mut ts = state.thought_stream.write().await;
                            ts.auto_selfie_enabled = true;
                            ts.save();
                            "📸 Спонтанные селфи из потока сознания и утренний лук-чек ВКЛЮЧЕНЫ (макс. 1/день).".to_string()
                        } else if arg == "selfie off" || arg == "селфи выкл" {
                            let mut ts = state.thought_stream.write().await;
                            ts.auto_selfie_enabled = false;
                            ts.save();
                            "📸 Авто-селфи из потока сознания и утренний лук-чек ВЫКЛЮЧЕНЫ.".to_string()
                        } else if let Ok(mins) = arg.parse::<u64>() {
                            let m = mins.clamp(1, 60);
                            let mut ts = state.thought_stream.write().await;
                            ts.interval_secs = m * 60;
                            ts.save();
                            format!("⏱ Интервал потока сознания: каждые {} мин.", m)
                        } else {
                            state.thought_stream.read().await.format_mind_tg()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/soul" || trimmed.starts_with("/soul ")
                        || trimmed == "/душа" || trimmed.starts_with("/душа ")
                    {
                        let arg = trimmed
                            .strip_prefix("/soul")
                            .or_else(|| trimmed.strip_prefix("/душа"))
                            .unwrap_or("")
                            .trim();
                        let low_a = arg.to_lowercase();
                        let reply = if low_a == "conflict" || low_a == "конфликт" {
                            match crate::consciousness::run_dual_conflict(state.clone(), true).await {
                                Ok(d) => format!(
                                    "⚖️ Внутренний диалог Софии ({}):\n• ⚡ Импульс: {}\n• 🧠 Рефлексия: {}\n• ✨ Решение: {}",
                                    d.topic, d.impulse_voice, d.reflective_voice, d.synthesis
                                ),
                                Err(e) => format!("Не удалось провести внутренний диалог: {}", e),
                            }
                        } else if low_a == "reflect" || low_a == "рефлексия" {
                            let prev_bot = state.live_reply_text.lock().map(|g| g.clone()).unwrap_or_default();
                            match crate::consciousness::run_metacognition_and_beliefs(
                                state.clone(),
                                &prev_bot,
                                "Ручной запрос рефлексии от Саши",
                            ).await {
                                Ok(r) => format!("🪞 Мета-рефлексия Софии:\n{}", r),
                                Err(e) => format!("Рефлексия не удалась: {}", e),
                            }
                        } else if low_a == "chapter" || low_a == "глава" {
                            match crate::consciousness::run_autobiographical_chapter(state.clone()).await {
                                Ok(ch) => format!(
                                    "📖 Новая глава жизни #{}: «{}» ({})\nТон: {}\n{}\nКак я изменилась: {}",
                                    ch.id, ch.title, ch.date_range, ch.emotional_tone, ch.summary, ch.how_i_changed
                                ),
                                Err(e) => format!("Не удалось записать главу: {}", e),
                            }
                        } else if low_a == "beliefs" || low_a == "убеждения" {
                            state.consciousness.read().await.format_beliefs_tg()
                        } else if let Some(id_s) = low_a.strip_prefix("forget ") {
                            if let Ok(id) = id_s.trim().parse::<u32>() {
                                let mut c = state.consciousness.write().await;
                                let before = c.beliefs.len();
                                c.beliefs.retain(|b| b.id != id);
                                c.save();
                                if c.beliefs.len() < before {
                                    format!("🧹 Удалила убеждение #{}.", id)
                                } else {
                                    format!("Убеждение #{} не найдено.", id)
                                }
                            } else {
                                "Укажи ID: /soul forget <id>".to_string()
                            }
                        } else {
                            let (gap_m, bor, lon, m_on) = {
                                let lc = state.living_core.read().await;
                                let now_u = chrono::Utc::now().timestamp();
                                let g = if lc.last_user_msg_unix > 0 { (now_u - lc.last_user_msg_unix).max(0) / 60 } else { 0 };
                                let pm = state.phone_music.read().await;
                                let mo = pm.playing && (now_u - pm.updated_unix).abs() <= 10;
                                (g, lc.boredom, (100.0 - lc.hormones.oxytocin).clamp(0.0, 100.0), mo)
                            };
                            state.consciousness.read().await.format_soul_tg(gap_m, bor, lon, m_on)
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/sleep" || trimmed.starts_with("/sleep ")
                        || trimmed == "/сон" || trimmed.starts_with("/сон ")
                    {
                        let arg = trimmed
                            .strip_prefix("/sleep")
                            .or_else(|| trimmed.strip_prefix("/сон"))
                            .unwrap_or("")
                            .trim();
                        let low_a = arg.to_lowercase();
                        let reply = if low_a == "now" || low_a == "сейчас" {
                            let _ = send_telegram_text(&client, &token, chat_id, "🌙 Запускаю цикл Sleep-Time Compute (консолидация, STALE, A-MEM, MemRL, PRINCIPLES)...").await;
                            match crate::sleep_memrl::run_sleep_cycle(state.clone(), true).await {
                                Ok(rep) => format!("✨ Цикл сна завершён!
{}

Смотреть досье: /sleep dossier", rep),
                                Err(e) => format!("Не удалось провести цикл сна: {}", e),
                            }
                        } else if low_a == "dossier" || low_a == "досье" {
                            state.sleep_memrl.read().await.format_dossier_tg()
                        } else if low_a == "stale" || low_a == "архив" {
                            state.sleep_memrl.read().await.format_stale_tg()
                        } else if low_a == "principles" || low_a == "правила" {
                            state.sleep_memrl.read().await.format_principles_tg()
                        } else if low_a == "on" || low_a == "вкл" {
                            let mut sm = state.sleep_memrl.write().await;
                            sm.sleep_enabled = true;
                            sm.save();
                            "🌙 Автоматический Sleep-Time Compute ВКЛЮЧЁН (простой ≥45 мин или ночь 01:00–07:00).".to_string()
                        } else if low_a == "off" || low_a == "выкл" {
                            let mut sm = state.sleep_memrl.write().await;
                            sm.sleep_enabled = false;
                            sm.save();
                            "🌙 Автоматический Sleep-Time Compute ВЫКЛЮЧЕН (ручной запуск доступен через /sleep now).".to_string()
                        } else {
                            state.sleep_memrl.read().await.format_sleep_tg()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/rl" || trimmed.starts_with("/rl ") {
                        let arg = trimmed.strip_prefix("/rl").unwrap_or("").trim();
                        let low_a = arg.to_lowercase();
                        let reply = if low_a == "top" || low_a == "топ" {
                            state.sleep_memrl.read().await.format_rl_tg("top")
                        } else if low_a == "avoid" || low_a == "избегать" {
                            state.sleep_memrl.read().await.format_rl_tg("avoid")
                        } else if low_a == "good" || low_a.starts_with("good ") {
                            let note = arg.get(4..).unwrap_or("").trim();
                            let prev_bot = state.live_reply_text.lock().map(|g| g.clone()).unwrap_or_default();
                            state.sleep_memrl.write().await.apply_manual_reward(true, note, &prev_bot)
                        } else if low_a == "bad" || low_a.starts_with("bad ") {
                            let note = arg.get(3..).unwrap_or("").trim();
                            let prev_bot = state.live_reply_text.lock().map(|g| g.clone()).unwrap_or_default();
                            state.sleep_memrl.write().await.apply_manual_reward(false, note, &prev_bot)
                        } else {
                            state.sleep_memrl.read().await.format_rl_tg("summary")
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/workdirs" || trimmed.starts_with("/workdirs ") {
                        let arg = trimmed.strip_prefix("/workdirs").unwrap_or("").trim();
                        let reply = if arg.is_empty() {
                            crate::living_core::LivingCoreState::format_work_dirs_tg()
                        } else if let Some(rest) = arg.strip_prefix("add ") {
                            let path_str = rest.trim().trim_matches('"');
                            if !path_str.is_empty() {
                                let mut dirs = crate::living_core::LivingCoreState::load_work_dirs();
                                if !dirs.iter().any(|d| d.eq_ignore_ascii_case(path_str)) {
                                    dirs.push(path_str.to_string());
                                    crate::living_core::LivingCoreState::save_work_dirs(&dirs);
                                }
                                format!("📂 Добавила рабочую папку: {}
{}", path_str, crate::living_core::LivingCoreState::format_work_dirs_tg())
                            } else {
                                r"Формат: /workdirs add C:\mcp".to_string()
                            }
                        } else if let Some(rest) = arg.strip_prefix("del ") {
                            if let Ok(idx) = rest.trim().parse::<usize>() {
                                let mut dirs = crate::living_core::LivingCoreState::load_work_dirs();
                                if idx >= 1 && idx <= dirs.len() {
                                    let rem = dirs.remove(idx - 1);
                                    crate::living_core::LivingCoreState::save_work_dirs(&dirs);
                                    format!("🗑 Убрала папку: {}", rem)
                                } else {
                                    "Неверный номер папки.".to_string()
                                }
                            } else {
                                "Формат: /workdirs del <номер>".to_string()
                            }
                        } else {
                            crate::living_core::LivingCoreState::format_work_dirs_tg()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/bricks" {
                        let reply = state.self_arch.read().await.format_bricks_tg();
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/modules" {
                        let reply = state.self_arch.read().await.format_overview_tg();
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed.starts_with("/module ") || trimmed.starts_with("/modules ") {
                        let arg = trimmed
                            .strip_prefix("/modules ")
                            .or_else(|| trimmed.strip_prefix("/module "))
                            .unwrap_or("")
                            .trim()
                            .trim_start_matches('#');
                        let reply = if let Ok(id) = arg.parse::<u32>() {
                            state.self_arch.read().await.format_module_detail_tg(id)
                        } else {
                            "Укажи номер модуля: /module <id>".to_string()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed.starts_with("/approve ") {
                        let arg = trimmed.strip_prefix("/approve").unwrap_or("").trim();
                        let reply = if let Ok(id) = arg.parse::<u32>() {
                            match state.self_arch.write().await.approve(id) {
                                Ok(msg) => msg,
                                Err(e) => e,
                            }
                        } else {
                            "Укажи номер инициативы: /approve <id>".to_string()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed.starts_with("/reject ") {
                        let arg = trimmed.strip_prefix("/reject").unwrap_or("").trim();
                        let reply = if let Ok(id) = arg.parse::<u32>() {
                            match state.self_arch.write().await.reject(id) {
                                Ok(msg) => msg,
                                Err(e) => e,
                            }
                        } else {
                            "Укажи номер инициативы: /reject <id>".to_string()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed.starts_with("/rollback ") {
                        let arg = trimmed.strip_prefix("/rollback").unwrap_or("").trim();
                        let reply = if let Ok(id) = arg.parse::<u32>() {
                            match state.self_arch.write().await.rollback(id) {
                                Ok(msg) => msg,
                                Err(e) => e,
                            }
                        } else {
                            "Укажи номер модуля/правила: /rollback <id>".to_string()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/loc" || trimmed.starts_with("/loc ") {
                        let arg = trimmed.strip_prefix("/loc").unwrap_or("").trim();
                        let reply = if arg.is_empty() {
                            let lc = state.living_core.read().await;
                            let age = if lc.user_location_updated_unix > 0 {
                                format!(" (обновлено {} мин назад)", ((chrono::Utc::now().timestamp() - lc.user_location_updated_unix).max(0)) / 60)
                            } else {
                                String::new()
                            };
                            format!("📍 Локация Саши сейчас: {}{}\n\nЗадать вручную: /loc дома | /loc в дороге | /loc на выезде — или просто отправь геопозицию в чат.", lc.user_location, age)
                        } else {
                            let mut lc = state.living_core.write().await;
                            lc.set_user_location(arg);
                            lc.save();
                            format!("📍 Запомнила: ты сейчас «{}».", lc.user_location)
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/mood" {
                        let reply = state.living_core.read().await.format_user_mood_tg();
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/vitals" || trimmed.starts_with("/vitals ") {
                        let arg = trimmed.strip_prefix("/vitals").unwrap_or("").trim();
                        let reply = if arg.eq_ignore_ascii_case("reset") || arg.eq_ignore_ascii_case("clear") {
                            let mut lc = state.living_core.write().await;
                            lc.vitals = crate::living_core::BiometricVitals {
                                device: "Redmi Watch 6 Active".to_string(),
                                ..Default::default()
                            };
                            lc.save();
                            "⌚ Данные биометрии сброшены — жду свежую синхронизацию с часов.".to_string()
                        } else if arg == "token" || arg.starts_with("token ") {
                            let sub = arg.strip_prefix("token").unwrap_or("").trim();
                            let (vport, vtok) = {
                                let mut c = state.config.write().await;
                                if sub.eq_ignore_ascii_case("regen") || c.vitals_api_token.trim().is_empty() {
                                    c.vitals_api_token = crate::config::generate_vitals_token();
                                    let _ = c.save();
                                } else if sub.len() >= 12 {
                                    c.vitals_api_token = sub.to_string();
                                    let _ = c.save();
                                }
                                let p = c.vitals_bind_addr.rsplit(':').next().and_then(|v| v.parse::<u16>().ok()).unwrap_or(8788);
                                (p, c.vitals_api_token.clone())
                            };
                            format!(
                                "🔐 Изолированный порт биометрии: {}\n\
                                 (на этом порту открыт ТОЛЬКО POST /api/vitals, дашборд и ПК недоступны)\n\n\
                                 Токен:\n{}\n\n\
                                 Вариант 1 (URL с токеном для Health Connect Webhook):\n\
                                 http://<ТВОЙ_БЕЛЫЙ_IP>:{}/api/vitals?token={}\n\n\
                                 Вариант 2 (через заголовок):\n\
                                 Authorization: Bearer {}\n\n\
                                 Сменить токен: /vitals token regen",
                                vport, vtok, vport, vtok, vtok
                            )
                        } else {
                            let vport = state.config.read().await.vitals_bind_addr.rsplit(':').next().and_then(|v| v.parse::<u16>().ok()).unwrap_or(8788);
                            state.living_core.read().await.format_vitals_tg(vport)
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/reflect" {
                        let _ = send_typing(&client, &token, chat_id).await;
                        let reply = crate::living_core::run_self_introspection(state.clone(), true).await;
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/timeline" {
                        let reply = state.daily_timeline.read().await.format_tg();
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/horizon" || trimmed.starts_with("/horizon ") {
                        let arg = trimmed.strip_prefix("/horizon").unwrap_or("").trim();
                        let _ = send_typing(&client, &token, chat_id).await;
                        let reply = if arg.eq_ignore_ascii_case("scan") {
                            crate::agi_engine::run_horizon_scan(state.clone(), true).await
                        } else if let Some(q) = arg.strip_prefix("search ") {
                            let h = state.horizon.read().await;
                            let hits = h.search(q.trim(), 5);
                            if hits.is_empty() {
                                format!("🌐 По запросу «{}» в базе кругозора пока ничего нет.", q.trim())
                            } else {
                                let mut out = format!("🌐 Найдено в кругозоре ({}):

", hits.len());
                                for c in hits {
                                    out.push_str(&format!("#{} [{}] {}
  • {}
  🔗 {}

", c.id, c.source, c.title, c.summary, c.url));
                                }
                                out.trim().to_string()
                            }
                        } else if let Some(u) = arg.strip_prefix("add ") {
                            let url = u.trim();
                            if url.starts_with("http://") || url.starts_with("https://") {
                                let mut h = state.horizon.write().await;
                                if !h.custom_feeds.iter().any(|x| x == url) {
                                    h.custom_feeds.push(url.to_string());
                                    h.save();
                                }
                                format!("✅ RSS-лента добавлена в кругозор: {}", url)
                            } else {
                                "Укажи полную ссылку: /horizon add https://...".to_string()
                            }
                        } else {
                            state.horizon.read().await.format_tg(6)
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed.starts_with("/learn ") {
                        let rest = trimmed.strip_prefix("/learn ").unwrap_or("").trim();
                        let reply = if let Some((title, steps)) = rest.split_once('|') {
                            if crate::agi_engine::record_learned_playbook(&state, title, steps, "manual_learn").await {
                                format!("📘 Сохранила плейбук «{}» в процедурную память.", title.trim())
                            } else {
                                "Формат: /learn Название | шаги рецепта".to_string()
                            }
                        } else {
                            "Формат: /learn Название | шаги рецепта".to_string()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/think" || trimmed.starts_with("/think ") {
                        let q = trimmed.strip_prefix("/think").unwrap_or("").trim();
                        let _ = send_typing(&client, &token, chat_id).await;
                        let reply = crate::agi_engine::run_system2_deep_think(state.clone(), q).await;
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/sandbox" || trimmed == "/sb" || trimmed.starts_with("/sandbox ") || trimmed.starts_with("/sb ") {
                        let arg = trimmed
                            .strip_prefix("/sandbox")
                            .or_else(|| trimmed.strip_prefix("/sb"))
                            .unwrap_or("")
                            .trim();
                        let _ = send_typing(&client, &token, chat_id).await;
                        let reply = if arg.is_empty() || arg.eq_ignore_ascii_case("status") {
                            crate::agi_engine::sandbox_health(&state).await
                        } else if arg.eq_ignore_ascii_case("skills") {
                            crate::agi_engine::sandbox_format_skills_tg(&state).await
                        } else if let Some(rest) = arg.strip_prefix("run ") {
                            let mut parts = rest.trim().splitn(2, ' ');
                            let sname = parts.next().unwrap_or("").trim();
                            let sargs = parts.next().unwrap_or("").trim();
                            match crate::agi_engine::sandbox_run_skill(&state, sname, sargs).await {
                                Ok((ec, out, err, ms)) => {
                                    crate::agi_engine::record_timeline_event(&state, "песочница", &format!("навык {}", sname)).await;
                                    format!("🧰 Навык `{}` (exit={}, {} мс):\n```\n{}\n```{}", sname, ec, ms, if out.trim().is_empty() { "(пусто)" } else { out.trim() }, if err.trim().is_empty() { String::new() } else { format!("\nstderr:\n{}", err.trim()) })
                                }
                                Err(e) => format!("⚠️ Ошибка запуска навыка `{}`: {}", sname, e),
                            }
                        } else if let Some(code) = arg.strip_prefix("py ") {
                            match crate::agi_engine::sandbox_exec(&state, "python", code.trim()).await {
                                Ok((ec, out, err, ms)) => {
                                    crate::agi_engine::record_timeline_event(&state, "песочница", "запустила Python на TV-Box").await;
                                    format!("🧪 Python (exit={}, {} мс):
```
{}
```{}", ec, ms, if out.trim().is_empty() { "(пусто)" } else { out.trim() }, if err.trim().is_empty() { String::new() } else { format!("
stderr:
{}", err.trim()) })
                                }
                                Err(e) => format!("⚠️ Песочница Python ошибка: {}", e),
                            }
                        } else if let Some(pkgs) = arg.strip_prefix("pip ") {
                            match crate::agi_engine::sandbox_exec(&state, "pip", pkgs.trim()).await {
                                Ok((ec, out, err, ms)) => {
                                    crate::agi_engine::record_timeline_event(&state, "песочница", &format!("pip install {}", pkgs.trim())).await;
                                    format!("📦 pip install (exit={}, {} мс):\n```\n{}\n```", ec, ms, if ec == 0 { out.trim() } else { err.trim() })
                                }
                                Err(e) => format!("⚠️ Песочница pip ошибка: {}", e),
                            }
                        } else if let Some(cmd) = arg.strip_prefix("sh ") {
                            match crate::agi_engine::sandbox_exec(&state, "shell", cmd.trim()).await {
                                Ok((ec, out, err, ms)) => {
                                    crate::agi_engine::record_timeline_event(&state, "песочница", &format!("shell: {}", cmd.trim().chars().take(40).collect::<String>())).await;
                                    format!("🧪 Shell (exit={}, {} мс):
```
{}
```{}", ec, ms, if out.trim().is_empty() { "(пусто)" } else { out.trim() }, if err.trim().is_empty() { String::new() } else { format!("
stderr:
{}", err.trim()) })
                                }
                                Err(e) => format!("⚠️ Песочница Shell ошибка: {}", e),
                            }
                        } else if let Some(task) = arg.strip_prefix("ask ") {
                            crate::agi_engine::run_closed_loop_sandbox(state.clone(), task).await
                        } else {
                            crate::agi_engine::run_closed_loop_sandbox(state.clone(), arg).await
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/wishlist" || trimmed.starts_with("/wishlist ") {
                        let arg = trimmed.strip_prefix("/wishlist").unwrap_or("").trim();
                        let reply = if arg.eq_ignore_ascii_case("clear") {
                            let mut lc = state.living_core.write().await;
                            lc.wishlist.clear();
                            lc.save();
                            "🪞 Список пожеланий Софии очищен.".to_string()
                        } else if let Some(rest) = arg.strip_prefix("del ") {
                            if let Ok(id) = rest.trim().parse::<u32>() {
                                let mut lc = state.living_core.write().await;
                                let ok = lc.remove_wishlist_item(id);
                                if ok { lc.save(); }
                                if ok { format!("✅ Пункт #{} убран из списка пожеланий.", id) } else { format!("Пункт #{} не найден.", id) }
                            } else {
                                "Укажи номер: /wishlist del <id>".to_string()
                            }
                        } else {
                            state.living_core.read().await.format_wishlist_tg()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/arc" || trimmed.starts_with("/arc ") {
                        let arg = trimmed.strip_prefix("/arc").unwrap_or("").trim().to_lowercase();
                        let _ = send_typing(&client, &token, chat_id).await;
                        let reply = if arg == "new" || arg == "новый" {
                            crate::living_core::run_daily_arc_step(state.clone(), true).await
                        } else {
                            let has_goals = !state.living_core.read().await.daily_arc.goals.is_empty();
                            if !has_goals {
                                crate::living_core::run_daily_arc_step(state.clone(), true).await
                            } else {
                                state.living_core.read().await.format_arc_tg()
                            }
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/loops" || trimmed.starts_with("/loops ") {
                        let arg = trimmed.strip_prefix("/loops").unwrap_or("").trim();
                        let reply = if let Some(rest) = arg.strip_prefix("add ") {
                            let topic = rest.trim();
                            if topic.is_empty() {
                                "Укажи тему: /loops add <дело или обещание>".to_string()
                            } else {
                                let mut lc = state.living_core.write().await;
                                let id = lc.add_open_loop(topic.to_string(), "sasha", chrono::Utc::now().timestamp() + 2 * 3600);
                                lc.save();
                                format!("📌 Гештальт #{} сохранён: «{}» (спрошу примерно через 2 часа).", id, topic)
                            }
                        } else if let Some(rest) = arg.strip_prefix("pain ") {
                            let parts: Vec<&str> = rest.splitn(2, '|').map(|s| s.trim()).collect();
                            if parts.len() == 2 && !parts[0].is_empty() {
                                let id = state.living_core.write().await.add_project_frustration(parts[0], parts[1]);
                                format!("⚠️ Записала блокер/фрустрацию по проекту #{} «{}»: {}", id, parts[0], parts[1])
                            } else {
                                "Формат: /projects pain Название проекта | что бесит или тормозит".to_string()
                            }
                        } else if let Some(rest) = arg.strip_prefix("done ") {
                            if let Ok(id) = rest.trim().parse::<u32>() {
                                let mut lc = state.living_core.write().await;
                                let ok = lc.resolve_open_loop(id);
                                if ok { lc.save(); }
                                if ok { format!("✅ Гештальт #{} закрыт.", id) } else { format!("Не нашла гештальт #{}.", id) }
                            } else {
                                "Укажи номер: /loops done <id>".to_string()
                            }
                        } else {
                            state.living_core.read().await.format_loops_tg()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/playbooks" {
                        let reply = state.living_core.read().await.format_playbooks_tg();
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/research" || trimmed.starts_with("/research ") {
                        let arg = trimmed.strip_prefix("/research").unwrap_or("").trim();
                        let _ = send_typing(&client, &token, chat_id).await;
                        let custom = if arg.is_empty() { None } else { Some(arg.to_string()) };
                        let (topic, summary, llm_ok) = crate::living_core::run_background_research(state.clone(), custom).await;
                        let tag = if llm_ok { "LLM" } else { "поиск" };
                        let _ = send_telegram_text(&client, &token, chat_id, &format!("🔬 Исследование ({}) — {}:

{}", tag, topic, summary)).await;
                        continue;
                    }
                    if trimmed == "/dmn" {
                        let _ = send_typing(&client, &token, chat_id).await;
                        let (thought, llm_ok) = crate::living_core::run_dmn_impulse(state.clone(), false).await;
                        let tag = if llm_ok { "LLM" } else { "fallback" };
                        let _ = send_telegram_text(&client, &token, chat_id, &format!("💭 Мысль DMN ({}):
{}", tag, thought)).await;
                        continue;
                    }
                    if trimmed == "/graph" || trimmed.starts_with("/graph ") {
                        let arg = trimmed.strip_prefix("/graph").unwrap_or("").trim();
                        let reply = if arg.is_empty() {
                            state.knowledge_graph.read().await.format_graph_tg()
                        } else if let Some(rest) = arg.strip_prefix("add ") {
                            let parts: Vec<&str> = rest.split('|').map(|s| s.trim()).collect();
                            if parts.len() >= 3 {
                                let added = state.knowledge_graph.write().await.upsert(parts[0], parts[1], parts[2], 0.95);
                                if added {
                                    format!("🕸 Добавила связь: {} → {} → {}", parts[0], parts[1], parts[2])
                                } else {
                                    "🕸 Такая связь уже есть — усилила её вес!".to_string()
                                }
                            } else {
                                "Формат: /graph add Субъект | связь | объект".to_string()
                            }
                        } else if let Some(rest) = arg.strip_prefix("del ") {
                            if let Ok(idx) = rest.trim().parse::<usize>() {
                                let mut kg = state.knowledge_graph.write().await;
                                if idx >= 1 && idx <= kg.triplets.len() {
                                    let rem = kg.triplets.remove(idx - 1);
                                    kg.save();
                                    format!("🗑 Удалила связь: {} → {} → {}", rem.subject, rem.relation, rem.object)
                                } else {
                                    "Неверный номер связи.".to_string()
                                }
                            } else {
                                "Формат: /graph del <номер>".to_string()
                            }
                        } else {
                            state.knowledge_graph.read().await.format_graph_tg()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/projects" || trimmed.starts_with("/projects ") {
                        let arg = trimmed.strip_prefix("/projects").unwrap_or("").trim();
                        let reply = if arg.is_empty() {
                            state.living_core.read().await.format_projects_tg()
                        } else if let Some(rest) = arg.strip_prefix("add ") {
                            let parts: Vec<&str> = rest.splitn(2, '|').map(|s| s.trim()).collect();
                            if parts.len() == 2 && !parts[0].is_empty() {
                                let id = state.living_core.write().await.add_project_note(parts[0], parts[1], "active");
                                format!("🛠 Записала в лог проекта #{} «{}»: {}", id, parts[0], parts[1])
                            } else {
                                "Формат: /projects add Название проекта | что сделано".to_string()
                            }
                        } else if let Some(rest) = arg.strip_prefix("done ") {
                            if let Ok(id) = rest.trim().parse::<u32>() {
                                let mut lc = state.living_core.write().await;
                                if let Some(p) = lc.project_logs.iter_mut().find(|p| p.id == id) {
                                    p.status = "done".to_string();
                                    let name = p.name.clone();
                                    lc.save();
                                    format!("✅ Проект #{} («{}») отмечен завершённым.", id, name)
                                } else {
                                    format!("Проект #{} не найден.", id)
                                }
                            } else {
                                "Формат: /projects done <id>".to_string()
                            }
                        } else if let Some(rest) = arg.strip_prefix("del ") {
                            if let Ok(id) = rest.trim().parse::<u32>() {
                                let mut lc = state.living_core.write().await;
                                let before = lc.project_logs.len();
                                lc.project_logs.retain(|p| p.id != id);
                                if lc.project_logs.len() < before {
                                    lc.save();
                                    format!("🗑 Удалила проект #{} из лога.", id)
                                } else {
                                    format!("Проект #{} не найден.", id)
                                }
                            } else {
                                "Формат: /projects del <id>".to_string()
                            }
                        } else {
                            state.living_core.read().await.format_projects_tg()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/memo" || trimmed.starts_with("/memo ") || trimmed == "/pnotes" || trimmed.starts_with("/pnotes ") {
                        let arg = trimmed
                            .strip_prefix("/memo")
                            .or_else(|| trimmed.strip_prefix("/pnotes"))
                            .unwrap_or("")
                            .trim();
                        let reply = if arg.is_empty() {
                            state.living_core.read().await.format_notes_tg()
                        } else if let Some(rest) = arg.strip_prefix("add ") {
                            let parts: Vec<&str> = rest.splitn(2, '|').map(|s| s.trim()).collect();
                            let (title, body) = if parts.len() == 2 {
                                (parts[0], parts[1])
                            } else {
                                ("Заметка", rest.trim())
                            };
                            if !body.is_empty() {
                                let id = state.living_core.write().await.add_personal_note(title, body);
                                format!("📝 Сохранила заметку #{} («{}»).", id, title)
                            } else {
                                "Формат: /memo add Заголовок | текст заметки".to_string()
                            }
                        } else if let Some(rest) = arg.strip_prefix("del ") {
                            if let Ok(id) = rest.trim().parse::<u32>() {
                                let mut lc = state.living_core.write().await;
                                let before = lc.personal_notes.len();
                                lc.personal_notes.retain(|n| n.id != id);
                                if lc.personal_notes.len() < before {
                                    lc.save();
                                    format!("🗑 Удалила заметку #{}.", id)
                                } else {
                                    format!("Заметка #{} не найдена.", id)
                                }
                            } else {
                                "Формат: /memo del <id>".to_string()
                            }
                        } else {
                            state.living_core.read().await.format_notes_tg()
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/pause" {
                        let now_paused = {
                            let mut lc = state.living_core.write().await;
                            lc.pause_mode = !lc.pause_mode;
                            if lc.pause_mode {
                                lc.hormones.cortisol = (lc.hormones.cortisol - 12.0).max(5.0);
                                lc.stress = (lc.stress - 14.0).max(5.0);
                                lc.resonance_echo_nodes = lc.resonance_echo_nodes.saturating_add(1);
                            }
                            lc.save();
                            lc.pause_mode
                        };
                        let msg = if now_paused {
                            state.send_device_json(&json!({ "type": "emotion", "emotion": "calm" }));
                            "🤫 Включила Протокол Паузы. Буду отвечать тихо, коротко и тепло, без лишней суеты."
                        } else {
                            "✨ Вышла из режима паузы — снова на полной связи!"
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, msg).await;
                        continue;
                    }
                    if trimmed == "/dream art" || trimmed == "/dream pic" || trimmed == "/сон арт" {
                        let (dream_txt, sum_txt) = {
                            let lc = state.living_core.read().await;
                            (lc.last_dream.clone(), lc.last_nrem_summary.clone())
                        };
                        if dream_txt.is_empty() {
                            let _ = send_telegram_text(&client, &token, chat_id, "🌙 Сна ещё нет — сначала вызови /dream new.").await;
                        } else {
                            let _ = send_telegram_text(&client, &token, chat_id, "🎨 Рисую картину последнего сна на NPU телефона...").await;
                            let st_c = state.clone();
                            let cl_c = client.clone();
                            let tk_c = token.clone();
                            tokio::spawn(async move {
                                if let Err(e) = crate::visual_life::visualize_and_send_dream(st_c, dream_txt, sum_txt, Some(chat_id)).await {
                                    let _ = send_telegram_text(&cl_c, &tk_c, chat_id, &format!("Не удалось нарисовать сон: {}", e)).await;
                                }
                            });
                        }
                        continue;
                    }
                    if trimmed == "/led" || trimmed.starts_with("/led ") || trimmed == "/лента" || trimmed.starts_with("/лента ") {
                        let arg = trimmed.split_once(' ').map(|(_, r)| r.trim()).unwrap_or("");
                        let reply = crate::led_strip::apply_led_command(&state, arg).await;
                        let _ = send_telegram_text(&client, &token, chat_id, &reply).await;
                        continue;
                    }
                    if trimmed == "/p4look" || trimmed.starts_with("/p4look ") {
                        let desc = trimmed.strip_prefix("/p4look").unwrap_or("").trim().to_string();
                        let _ = send_telegram_text(&client, &token, chat_id, "✨ Генерирую новый образ Софии и отправляю на 7\" экран P4-V3...").await;
                        let st_c = state.clone();
                        let cl_c = client.clone();
                        let tk_c = token.clone();
                        tokio::spawn(async move {
                            if let Err(e) = crate::visual_life::push_live_look_to_p4(st_c, &desc, Some(chat_id)).await {
                                let _ = send_telegram_text(&cl_c, &tk_c, chat_id, &format!("Ошибка /p4look: {}", e)).await;
                            }
                        });
                        continue;
                    }
                    if trimmed == "/lookcheck" || trimmed == "/лук" || trimmed == "/лукчек" {
                        let _ = send_telegram_text(&client, &token, chat_id, "☀️ Собираю погодный лук-чек по Запорожью...").await;
                        let st_c = state.clone();
                        let cl_c = client.clone();
                        let tk_c = token.clone();
                        tokio::spawn(async move {
                            if let Err(e) = crate::visual_life::send_weather_look_check(st_c, Some(chat_id)).await {
                                let _ = send_telegram_text(&cl_c, &tk_c, chat_id, &format!("Ошибка /lookcheck: {}", e)).await;
                            }
                        });
                        continue;
                    }
                    if trimmed.starts_with("/sketch ") || trimmed.starts_with("/эскиз ") {
                        let idea = trimmed.split_once(' ').map(|(_, r)| r.trim()).unwrap_or("").to_string();
                        if !idea.is_empty() {
                            let _ = send_telegram_text(&client, &token, chat_id, "🎨 Накидываю концепт-эскиз на NPU телефона...").await;
                            let st_c = state.clone();
                            let cl_c = client.clone();
                            let tk_c = token.clone();
                            tokio::spawn(async move {
                                if let Err(e) = crate::visual_life::generate_project_sketch(st_c, &idea, chat_id).await {
                                    let _ = send_telegram_text(&cl_c, &tk_c, chat_id, &format!("Ошибка /sketch: {}", e)).await;
                                }
                            });
                        }
                        continue;
                    }
                    if trimmed == "/dream" || trimmed == "/dream new" || trimmed == "/dream consolidate" {
                        let need_run = trimmed != "/dream" || state.living_core.read().await.last_dream.is_empty();
                        if need_run {
                            let _ = send_typing(&client, &token, chat_id).await;
                            let (summary, dream, added, llm_ok) = crate::living_core::run_nrem_rem_sleep_cycle(state.clone()).await;
                            {
                                let mut lc = state.living_core.write().await;
                                lc.dream_shared_today = true;
                                lc.save();
                            }
                            let tag = if llm_ok { "LLM NREM/REM" } else { "fallback" };
                            let sum_part = if summary.is_empty() { String::new() } else { format!("🧠 NREM-итог: {}\n", summary) };
                            let msg = format!("🌙 Сон Софии ({}, +{} связей в граф):\n{}{}", tag, added, sum_part, dream);
                            let _ = send_telegram_text(&client, &token, chat_id, &msg).await;
                        } else {
                            let (dream_txt, sum_txt) = {
                                let mut lc = state.living_core.write().await;
                                lc.dream_shared_today = true;
                                lc.save();
                                (lc.last_dream.clone(), lc.last_nrem_summary.clone())
                            };
                            let sum_part = if sum_txt.is_empty() { String::new() } else { format!("🧠 NREM-итог: {}\n", sum_txt) };
                            let _ = send_telegram_text(&client, &token, chat_id, &format!("🌙 Сон Софии:\n{}{}", sum_part, dream_txt)).await;
                        }
                        continue;
                    }
                    if trimmed == "/ping" {
                        tokio::spawn(send_spontaneous_telegram_message(state.clone()));
                        continue;
                    }
                    if trimmed == "/moments" || trimmed == "/moments clear" {
                        if trimmed == "/moments clear" {
                            state.episodes.write().await.clear();
                            let _ = send_telegram_text(&client, &token, chat_id, "🧹 Очистила дневник моментов — начинаем с чистого листа!").await;
                        } else {
                            let txt = state.episodes.read().await.format_for_telegram();
                            let _ = send_telegram_text(&client, &token, chat_id, &txt).await;
                        }
                        continue;
                    }
                    if trimmed == "/research" || trimmed.starts_with("/research ") || trimmed.starts_with("/r ") {
                        let goal = trimmed
                            .strip_prefix("/research")
                            .or_else(|| trimmed.strip_prefix("/r"))
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        tokio::spawn(crate::web_agent::run_web_research_telegram(
                            client.clone(),
                            state.clone(),
                            token.clone(),
                            chat_id,
                            goal,
                        ));
                        continue;
                    }
                    if trimmed == "/monitors" {
                        let (txt, kb) = crate::web_agent::build_monitors_message(&state).await;
                        let _ = crate::tg_features::send_message_markup(&client, &token, chat_id, &txt, kb).await;
                        continue;
                    }
                    if trimmed == "/watchweb" || trimmed.starts_with("/watchweb ") {
                        let arg = trimmed.strip_prefix("/watchweb").unwrap_or("").trim();
                        if let Some((interval_min, target, condition)) = crate::web_agent::parse_watchweb_command(arg) {
                            let mon = state.web_monitors.write().await.add(target.clone(), condition.clone(), interval_min);
                            let kb = json!({
                                "inline_keyboard": [[
                                    { "text": format!("🔄 Проверить #{}", mon.id), "callback_data": format!("m:run:{}", mon.id) },
                                    { "text": format!("🗑 Удалить #{}", mon.id), "callback_data": format!("m:del:{}", mon.id) }
                                ]]
                            });
                            let _ = crate::tg_features::send_message_markup(
                                &client,
                                &token,
                                chat_id,
                                &format!(
                                    "📡 Веб-монитор #{} запущен (раз в {} мин)!
🎯 Цель: {}
⚡ Условие: {}
Напишу в ТГ, как только условие сработает.",
                                    mon.id, mon.interval_min, mon.target, mon.condition
                                ),
                                kb,
                            )
                            .await;
                        } else {
                            let _ = send_telegram_text(
                                &client,
                                &token,
                                chat_id,
                                "Формат:
`/watchweb 30м https://olx.ua/... | цена ниже 9000 грн`
или по поиску:
`/watchweb 2ч LiFePO4 100Ah Украина | цена ниже 10000`",
                            )
                            .await;
                        }
                        continue;
                    }
                    if trimmed == "/panel" || trimmed == "/pult" {
                        let (txt, kb) = crate::tg_features::build_panel_payload(&state).await;
                        let _ = crate::tg_features::send_message_markup(&client, &token, chat_id, &txt, kb).await;
                        continue;
                    }
                    if trimmed == "/wake" || trimmed == "/talk" || trimmed == "/mic" {
                        if state.devices.read().await.is_empty() {
                            let _ = send_telegram_text(&client, &token, chat_id, "⚠️ AiKoder сейчас не подключён к хабу.").await;
                        } else {
                            let _ = state.proactive_tx.send("__REMOTE_WAKE__".to_string());
                            let _ = send_telegram_text(&client, &token, chat_id, "🎤 Разбудила Софию на AiKoder — музыка на паузе, микрофон открыт, говори!").await;
                        }
                        continue;
                    }
                    if trimmed == "/vol" || trimmed.starts_with("/vol ") {
                        let arg = trimmed.strip_prefix("/vol").unwrap_or("").trim();
                        if arg.is_empty() {
                            let cfg = state.config.read().await.clone();
                            let _ = send_telegram_text(&client, &token, chat_id, &format!("🔊 Текущая громкость музыки: {}% (выход: {}).\nПримеры: `/vol 40`, `/vol -15`, `/vol +20`", cfg.music_volume, cfg.music_output)).await;
                        } else if let Ok(num) = arg.parse::<i64>() {
                            let is_rel = arg.starts_with('+') || arg.starts_with('-');
                            let (vol, out_t, phone_u) = {
                                let mut cfg = state.config.write().await;
                                let next = if is_rel {
                                    (cfg.music_volume as i64 + num).clamp(0, 100) as u8
                                } else {
                                    num.clamp(0, 100) as u8
                                };
                                cfg.music_volume = next;
                                let _ = cfg.save();
                                (next, cfg.music_output.clone(), cfg.gallery_llm_url.clone())
                            };
                            let target = state.music.set_volume(vol, &out_t, &phone_u).await;
                            let _ = send_telegram_text(&client, &token, chat_id, &format!("🔊 Громкость музыки: {}% ({})", vol, target)).await;
                        } else {
                            let _ = send_telegram_text(&client, &token, chat_id, "Формат: `/vol 40`, `/vol -15` или `/vol +20`").await;
                        }
                        continue;
                    }
                    if trimmed == "/digest" || trimmed.starts_with("/digest ") {
                        let arg = trimmed.strip_prefix("/digest").unwrap_or("").trim().to_lowercase();
                        if arg == "on" {
                            state.digest_enabled.store(true, std::sync::atomic::Ordering::Relaxed);
                            let _ = send_telegram_text(&client, &token, chat_id, "📰 Авто-дайджест включён (08:30 и 22:00).").await;
                        } else if arg == "off" {
                            state.digest_enabled.store(false, std::sync::atomic::Ordering::Relaxed);
                            let _ = send_telegram_text(&client, &token, chat_id, "🔕 Авто-дайджест выключен (вручную всегда доступен по /digest).").await;
                        } else {
                            let st_c = state.clone();
                            let cl_c = client.clone();
                            let tk_c = token.clone();
                            tokio::spawn(async move {
                                let txt = crate::tg_features::build_quiet_digest(&cl_c, &st_c, false).await;
                                let _ = send_telegram_text(&cl_c, &tk_c, chat_id, &txt).await;
                            });
                        }
                        continue;
                    }
                    if trimmed == "/tasks" || trimmed.starts_with("/tasks ")
                        || trimmed == "/us" || trimmed.starts_with("/us ")
                        || trimmed == "/заявки" || trimmed.starts_with("/заявки ")
                    {
                        let tf_str = trimmed
                            .strip_prefix("/tasks")
                            .or_else(|| trimmed.strip_prefix("/us"))
                            .or_else(|| trimmed.strip_prefix("/заявки"))
                            .unwrap_or("")
                            .trim();
                        let tf = if tf_str.is_empty() { None } else { Some(tf_str) };
                        let cfg = state.config.read().await.clone();
                        match crate::userside::fetch_open_tasks(&cfg, 25, tf).await {
                            Ok((tasks, _)) => {
                                let (txt, kb) = crate::userside::build_task_list_payload(&cfg, &tasks, tf);
                                let _ = crate::tg_features::send_message_markup(&client, &token, chat_id, &txt, kb).await;
                            }
                            Err(e) => {
                                let _ = send_telegram_text(&client, &token, chat_id, &format!("❌ UserSide: {}", e)).await;
                            }
                        }
                        continue;
                    }
                    if let Some(arg) = trimmed.strip_prefix("/task ") {
                        if let Ok(tid) = arg.trim().trim_start_matches('#').parse::<u64>() {
                            let cfg = state.config.read().await.clone();
                            match crate::userside::fetch_single_task(&cfg, tid).await {
                                Ok((task, _)) => {
                                    let (txt, kb) = crate::userside::build_task_card_payload(&cfg, &task, false);
                                    let _ = crate::tg_features::send_message_markup(&client, &token, chat_id, &txt, kb).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("❌ UserSide: {}", e)).await;
                                }
                            }
                        } else {
                            let _ = send_telegram_text(&client, &token, chat_id, "Формат: `/task 9025`").await;
                        }
                        continue;
                    }
                    if trimmed == "/map"
                        || trimmed.starts_with("/map ")
                        || trimmed == "/карта"
                        || trimmed.starts_with("/карта ")
                        || {
                            let tl = trimmed.to_lowercase();
                            (tl.contains("на карте") || tl.contains("карту заявок") || tl.contains("карта заявок"))
                                && (tl.contains("заявк") || tl.contains("отмет") || tl.contains("покажи"))
                        }
                    {
                        let raw_arg = trimmed
                            .strip_prefix("/map")
                            .or_else(|| trimmed.strip_prefix("/карта"))
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let filter_opt = if raw_arg.is_empty() {
                            let tl = trimmed.to_lowercase();
                            if tl.contains("ремонт") { Some("ремонт".to_string()) }
                            else if tl.contains("оптик") { Some("оптик".to_string()) }
                            else if tl.contains("подключ") { Some("подключ".to_string()) }
                            else if tl.contains("монтаж") { Some("монтаж".to_string()) }
                            else { None }
                        } else {
                            Some(raw_arg)
                        };
                        let cfg = state.config.read().await.clone();
                        let cl_c = client.clone();
                        let tk_c = token.clone();
                        let _ = send_telegram_text(&cl_c, &tk_c, chat_id, "🗺 Собираю карту заявок UserSide (координаты + свет)...").await;
                        tokio::spawn(async move {
                            match crate::task_map::build_task_map(&cfg, filter_opt.as_deref()).await {
                                Ok(bundle) => {
                                    if let Err(e) = send_telegram_photo(&cl_c, &tk_c, chat_id, bundle.jpeg, &bundle.caption).await {
                                        let _ = send_telegram_text(&cl_c, &tk_c, chat_id, &format!("❌ Не удалось отправить фото карты: {}", e)).await;
                                    }
                                    let _ = send_telegram_text(&cl_c, &tk_c, chat_id, &bundle.legend).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&cl_c, &tk_c, chat_id, &format!("❌ Карта заявок: {}", e)).await;
                                }
                            }
                        });
                        continue;
                    }
                    if trimmed == "/syncnotepad" {
                        let cfg = state.config.read().await.clone();
                        match crate::userside::sync_userside_notepad(&cfg).await {
                            Ok(msg) => {
                                let _ = send_telegram_text(&client, &token, chat_id, &format!("✅ {}", msg)).await;
                            }
                            Err(e) => {
                                let _ = send_telegram_text(&client, &token, chat_id, &format!("❌ UserSide Блокнот: {}", e)).await;
                            }
                        }
                        continue;
                    }
                    if trimmed == "/notepadraw" {
                        let cfg = state.config.read().await.clone();
                        match crate::userside::debug_notepad_forms(&cfg).await {
                            Ok(info) => {
                                let snippet: String = info.chars().take(3600).collect();
                                let _ = send_telegram_text(&client, &token, chat_id, &snippet).await;
                            }
                            Err(e) => {
                                let _ = send_telegram_text(&client, &token, chat_id, &format!("❌ UserSide notepadraw: {}", e)).await;
                            }
                        }
                        continue;
                    }
                    if trimmed == "/syncpower" {
                        let cfg = state.config.read().await.clone();
                        match crate::userside::sync_power_to_open_tasks(&cfg).await {
                            Ok((upd, tot)) => {
                                let _ = send_telegram_text(
                                    &client,
                                    &token,
                                    chat_id,
                                    &format!("⚡ Статус света синхронизирован в UserSide: обновлено {} из {} открытых заявок.", upd, tot),
                                )
                                .await;
                            }
                            Err(e) => {
                                let _ = send_telegram_text(&client, &token, chat_id, &format!("❌ UserSide syncpower: {}", e)).await;
                            }
                        }
                        continue;
                    }
                    if trimmed == "/outages"
                        || trimmed.starts_with("/outages ")
                        || trimmed == "/avarii"
                        || trimmed.starts_with("/avarii ")
                        || trimmed == "/plan"
                        || trimmed.starts_with("/plan ")
                    {
                        let arg = trimmed
                            .strip_prefix("/outages")
                            .or_else(|| trimmed.strip_prefix("/avarii"))
                            .or_else(|| trimmed.strip_prefix("/plan"))
                            .unwrap_or("")
                            .trim();
                        let q = if arg.is_empty() { None } else { Some(arg) };
                        let report = crate::zoe_power::build_outages_report(q).await;
                        let _ = send_telegram_text(&client, &token, chat_id, &report).await;
                        continue;
                    }
                    if trimmed == "/svet"
                        || trimmed.starts_with("/svet ")
                        || trimmed == "/light"
                        || trimmed.starts_with("/light ")
                        || trimmed == "/power"
                        || trimmed.starts_with("/power ")
                    {
                        let arg = trimmed
                            .strip_prefix("/svet")
                            .or_else(|| trimmed.strip_prefix("/light"))
                            .or_else(|| trimmed.strip_prefix("/power"))
                            .unwrap_or("")
                            .trim();
                        let q = if arg.is_empty() { None } else { Some(arg) };
                        let report = crate::zoe_power::build_svet_report(q).await;
                        let _ = send_telegram_text(&client, &token, chat_id, &report).await;
                        continue;
                    }
                    if trimmed == "/taskraw" || trimmed.starts_with("/taskraw ") {
                        let arg = trimmed.strip_prefix("/taskraw").unwrap_or("").trim().trim_start_matches('#');
                        if let Ok(tid) = arg.parse::<u64>() {
                            let cfg = state.config.read().await.clone();
                            match crate::userside::fetch_raw_task_json(&cfg, tid).await {
                                Ok(raw) => {
                                    let snippet: String = raw.chars().take(3600).collect();
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("```json\n{}\n```", snippet)).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("❌ UserSide: {}", e)).await;
                                }
                            }
                        } else {
                            let _ = send_telegram_text(&client, &token, chat_id, "Формат: `/taskraw 9025`").await;
                        }
                        continue;
                    }
                    if trimmed == "/newtask"
                        || trimmed.starts_with("/newtask ")
                        || trimmed == "/addtask"
                        || trimmed.starts_with("/addtask ")
                    {
                        let arg = trimmed
                            .strip_prefix("/newtask")
                            .or_else(|| trimmed.strip_prefix("/addtask"))
                            .unwrap_or("")
                            .trim();
                        if arg.is_empty() {
                            let _ = send_telegram_text(
                                &client,
                                &token,
                                chat_id,
                                "🆕 Формат создания заявки UserSide:\n• `/newtask Ремонт | Космическая 114 кв 40 | нет интернета 0661234567`\n• `/newtask подключение Парамонова 11 кв 5 - 0991234567`\nИли просто напиши обычными словами: «Добавь заявку на ремонт: Космическая 114 кв 40, нет интернета, 0661234567, на завтра».",
                            )
                            .await;
                        } else {
                            let (type_opt, fio_opt, opis_opt) = crate::userside::parse_newtask_args(arg);
                            let cfg = state.config.read().await.clone();
                            match crate::userside::create_task(
                                &cfg,
                                type_opt.as_deref(),
                                fio_opt.as_deref(),
                                opis_opt.as_deref(),
                                None,
                                None,
                            )
                            .await
                            {
                                Ok((new_id, tname, rdate, rassign)) => {
                                    let (txt, kb) = crate::userside::build_created_task_payload(
                                        new_id,
                                        &tname,
                                        fio_opt.as_deref(),
                                        opis_opt.as_deref(),
                                        rdate.as_deref(),
                                        rassign.as_deref(),
                                    );
                                    let _ = crate::tg_features::send_message_markup(&client, &token, chat_id, &txt, kb).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("❌ UserSide: {}", e)).await;
                                }
                            }
                        }
                        continue;
                    }
                    if trimmed == "/done" || trimmed.starts_with("/done ") {
                        let arg = trimmed.strip_prefix("/done").unwrap_or("").trim();
                        let mut parts = arg.splitn(2, char::is_whitespace);
                        let id_tok = parts.next().unwrap_or("").trim().trim_start_matches('#');
                        let comment_opt = parts.next().map(|s| s.trim()).filter(|s| !s.is_empty());
                        if let Ok(tid) = id_tok.parse::<u64>() {
                            let cfg = state.config.read().await.clone();
                            match crate::userside::change_task_state(&cfg, tid, "done", comment_opt).await {
                                Ok(msg) => {
                                    let extra = comment_opt.map(|c| format!("
💬 Комментарий: {}", c)).unwrap_or_default();
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("✅ {}{}", msg, extra)).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("❌ UserSide: {}", e)).await;
                                }
                            }
                        } else {
                            let _ = send_telegram_text(&client, &token, chat_id, "Формат: `/done 9025` или `/done 9025 заменили патчкорд`").await;
                        }
                        continue;
                    }
                    if let Some(arg) = trimmed.strip_prefix("/comment ") {
                        let mut parts = arg.trim().splitn(2, char::is_whitespace);
                        let id_tok = parts.next().unwrap_or("").trim().trim_start_matches('#');
                        let body = parts.next().unwrap_or("").trim();
                        if let (Ok(tid), false) = (id_tok.parse::<u64>(), body.is_empty()) {
                            let cfg = state.config.read().await.clone();
                            match crate::userside::add_task_comment(&cfg, tid, body).await {
                                Ok(_) => {
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("💬 Комментарий добавлен к заявке #{}.", tid)).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("❌ UserSide: {}", e)).await;
                                }
                            }
                        } else {
                            let _ = send_telegram_text(&client, &token, chat_id, "Формат: `/comment 9025 текст комментария`").await;
                        }
                        continue;
                    }
                    if let Some((us_act, tid, comment_opt)) = crate::userside::parse_nl_task_command(trimmed) {
                        let cfg = state.config.read().await.clone();
                        if !cfg.userside_url.trim().is_empty() && !cfg.userside_api_key.trim().is_empty() {
                            match crate::userside::change_task_state(&cfg, tid, us_act, comment_opt.as_deref()).await {
                                Ok(msg) => {
                                    let extra = comment_opt
                                        .as_deref()
                                        .map(|c| format!("\n💬 Комментарий: {}", c))
                                        .unwrap_or_default();
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("✅ {}{}", msg, extra)).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("❌ UserSide (#{}): {}", tid, e)).await;
                                }
                            }
                            continue;
                        }
                    }
                    if trimmed == "/notes" || trimmed == "/vault" {
                        let (txt, kb) = state.vault.read().await.build_list_payload();
                        let _ = crate::tg_features::send_message_markup(&client, &token, chat_id, &txt, kb).await;
                        continue;
                    }
                    if trimmed == "/delnote" || trimmed.starts_with("/delnote ") || trimmed == "/del" || trimmed.starts_with("/del ") {
                        let arg = trimmed
                            .strip_prefix("/delnote")
                            .or_else(|| trimmed.strip_prefix("/del"))
                            .unwrap_or("")
                            .trim()
                            .trim_start_matches('#')
                            .to_lowercase();
                        if arg.is_empty() {
                            let _ = send_telegram_text(&client, &token, chat_id, "Формат: `/delnote 1` (удалить запись #1) или `/delnote all` (очистить весь архив)").await;
                        } else if arg == "all" || arg == "все" || arg == "всё" {
                            let count = state.vault.write().await.clear_all();
                            let _ = send_telegram_text(&client, &token, chat_id, &format!("🧹 Архив очищен (удалено записей: {}).", count)).await;
                        } else if let Ok(id) = arg.parse::<u64>() {
                            let removed = state.vault.write().await.delete_entry(id);
                            let msg = if removed {
                                format!("🗑 Запись #{} удалена из архива.", id)
                            } else {
                                format!("Запись #{} не найдена в архиве.", id)
                            };
                            let _ = send_telegram_text(&client, &token, chat_id, &msg).await;
                        } else {
                            let _ = send_telegram_text(&client, &token, chat_id, "Укажи номер записи, например `/delnote 1` или `/delnote all`.").await;
                        }
                        continue;
                    }
                    if let Some(q) = trimmed.strip_prefix("/find ") {
                        let res = state.vault.read().await.search(q.trim(), 8);
                        let out = if res.is_empty() {
                            format!("🔍 По запросу «{}» в архиве ничего не нашлось.", q.trim())
                        } else {
                            let lines: Vec<String> = res
                                .iter()
                                .map(|e| {
                                    let rem = e
                                        .remind_at_str
                                        .as_ref()
                                        .filter(|_| !e.reminded)
                                        .map(|r| format!(" [⏰ {}]", r))
                                        .unwrap_or_default();
                                    format!("• #{} ({} | {}): {}{}", e.id, e.created_at, e.source, e.summary, rem)
                                })
                                .collect();
                            format!("🔍 Нашла в архиве по «{}»:
{}", q.trim(), lines.join("
"))
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &out).await;
                        continue;
                    }
                    if let Some(body) = trimmed.strip_prefix("/save ") {
                        let txt = body.trim().to_string();
                        if !txt.is_empty() {
                            let (rts, rstr) = match crate::tg_features::parse_reminder_time(&txt) {
                                Some((ts, rs, _)) => (Some(ts), Some(rs)),
                                None => (None, None),
                            };
                            let entry = state.vault.write().await.add_entry(
                                "Заметка".to_string(),
                                txt.chars().take(220).collect(),
                                txt.clone(),
                                Vec::new(),
                                rts,
                                rstr.clone(),
                            );
                            let mut msg_out = format!("🗂 Сохранила в архив (#{}):
📌 {}", entry.id, entry.summary);
                            if let Some(r) = rstr {
                                msg_out.push_str(&format!("
⏰ Авто-напоминание: {}", r));
                            }
                            let kb = json!({
                                "inline_keyboard": [[
                                    { "text": "🗂 Архив", "callback_data": "p:vault" },
                                    { "text": "🗑 Удалить", "callback_data": format!("v:del:{}", entry.id) }
                                ]]
                            });
                            let _ = crate::tg_features::send_message_markup(&client, &token, chat_id, &msg_out, kb).await;
                        }
                        continue;
                    }
                    if let Some(body) = trimmed.strip_prefix("/remind ") {
                        if let Some((ts, rstr, rest)) = crate::tg_features::parse_reminder_time(body) {
                            let note_txt = if rest.trim().is_empty() {
                                "Напоминание".to_string()
                            } else {
                                rest.trim().to_string()
                            };
                            let entry = state.vault.write().await.add_entry(
                                "Напоминание".to_string(),
                                note_txt.clone(),
                                body.to_string(),
                                vec!["напоминание".to_string()],
                                Some(ts),
                                Some(rstr.clone()),
                            );
                            let kb = json!({
                                "inline_keyboard": [[
                                    { "text": "🗑 Отменить", "callback_data": format!("v:del:{}", entry.id) }
                                ]]
                            });
                            let _ = crate::tg_features::send_message_markup(
                                &client,
                                &token,
                                chat_id,
                                &format!("⏰ Запомнила! Напомню {} (#{}):
📌 {}", rstr, entry.id, note_txt),
                                kb,
                            )
                            .await;
                        } else {
                            let _ = send_telegram_text(
                                &client,
                                &token,
                                chat_id,
                                "Формат: `/remind 30м проверить печать`, `/remind 18:30 забрать посылку`, `/remind завтра 09:00 позвонить` или `/remind 15.12 10:00 встреча`.",
                            )
                            .await;
                        }
                        continue;
                    }
                    if trimmed == "/day" {
                        let txt = state.life_journal.read().await.format_for_telegram();
                        let _ = send_telegram_text(&client, &token, chat_id, &txt).await;
                        continue;
                    }
                    if trimmed.starts_with("/watch") {
                        let arg = trimmed.strip_prefix("/watch").unwrap_or("").trim().to_lowercase();
                        if arg == "on" {
                            state.watch_together_enabled.store(true, std::sync::atomic::Ordering::Relaxed);
                            { let mut c = state.config.write().await; c.watch_together_enabled = true; let _ = c.save(); }
                            let _ = send_telegram_text(&client, &token, chat_id, "👀 Включила режим «Смотрим/кодим вместе» — буду тихо заглядывать на экран и комментировать интересное!").await;
                        } else if arg == "off" {
                            state.watch_together_enabled.store(false, std::sync::atomic::Ordering::Relaxed);
                            { let mut c = state.config.write().await; c.watch_together_enabled = false; let _ = c.save(); }
                            let _ = send_telegram_text(&client, &token, chat_id, "🙈 Выключила «Смотрим вместе» — не подглядываю!").await;
                        } else if arg == "now" {
                            let st_c = state.clone();
                            let cl_c = client.clone();
                            let tk_c = token.clone();
                            tokio::spawn(async move {
                                match crate::watch_together::run_watch_together_once(st_c, true).await {
                                    Ok(Some(r)) => { let _ = send_telegram_text(&cl_c, &tk_c, chat_id, &format!("👀 {}", r)).await; }
                                    Ok(None) => { let _ = send_telegram_text(&cl_c, &tk_c, chat_id, "👀 Глянула на экран — там всё спокойно!").await; }
                                    Err(e) => { let _ = send_telegram_text(&cl_c, &tk_c, chat_id, &format!("Не смогла глянуть на экран: {}", e)).await; }
                                }
                            });
                        } else {
                            let on = state.watch_together_enabled.load(std::sync::atomic::Ordering::Relaxed);
                            let _ = send_telegram_text(&client, &token, chat_id, &format!("👀 Режим «Смотрим вместе»: {}\nКоманды: `/watch on`, `/watch off`, `/watch now`", if on { "ВКЛ" } else { "ВЫКЛ" })).await;
                        }
                        continue;
                    }
                    if trimmed == "/inbox" {
                        let dir = telegram_inbox_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        let mut items = Vec::new();
                        if let Ok(rd) = std::fs::read_dir(&dir) {
                            for entry in rd.flatten().take(25) {
                                if let Ok(meta) = entry.metadata() {
                                    if meta.is_file() {
                                        items.push(format!(
                                            "• {} ({:.1} КБ)",
                                            entry.file_name().to_string_lossy(),
                                            meta.len() as f64 / 1024.0
                                        ));
                                    }
                                }
                            }
                        }
                        let msg_out = if items.is_empty() {
                            format!("Папка {} пуста. Просто кинь мне любой файл сюда!", dir.display())
                        } else {
                            format!("📂 Файлы в {}:\n{}\n\nЗабрать: /get <имя_файла>", dir.display(), items.join("\n"))
                        };
                        let _ = send_telegram_text(&client, &token, chat_id, &msg_out).await;
                        continue;
                    }
                    if let Some(arg) = trimmed.strip_prefix("/get ") {
                        let req_path = arg.trim().trim_matches('"');
                        let p = std::path::PathBuf::from(req_path);
                        let target = if p.is_file() { p } else { telegram_inbox_dir().join(req_path) };
                        match std::fs::read(&target) {
                            Ok(bytes) => {
                                if bytes.len() > 48 * 1024 * 1024 {
                                    let _ = send_telegram_text(&client, &token, chat_id, "Файл больше 48 МБ (лимит Telegram Bot API).").await;
                                } else {
                                    let fname = target.file_name().and_then(|n| n.to_str()).unwrap_or("file.bin");
                                    let _ = send_telegram_document(&client, &token, chat_id, bytes, fname).await;
                                }
                            }
                            Err(e) => {
                                let _ = send_telegram_text(&client, &token, chat_id, &format!("Не удалось прочитать файл: {}", e)).await;
                            }
                        }
                        continue;
                    }
                    if let Some(q) = trimmed.strip_prefix("/mp3 ") {
                        let query = q.trim().to_string();
                        if !query.is_empty() {
                            let _ = send_telegram_text(&client, &token, chat_id, "🎵 Скачиваю MP3 через yt-dlp...").await;
                            match download_yt_mp3(&cfg.yt_dlp_path, &cfg.ffmpeg_path, &query).await {
                                Ok((bytes, title)) => {
                                    let _ = send_telegram_audio(&client, &token, chat_id, bytes, &title).await;
                                }
                                Err(e) => {
                                    let _ = send_telegram_text(&client, &token, chat_id, &format!("Ошибка /mp3: {}", e)).await;
                                }
                            }
                        }
                        continue;
                    }
                    if user_parts.is_empty() {
                        user_parts.push(json!({ "text": text }));
                        log_preview = text.to_string();
                    }
                }

                if let Some(caption) = msg.get("caption").and_then(|v| v.as_str()) {
                    user_parts.push(json!({ "text": caption }));
                    log_preview = caption.to_string();
                }

                // Voice note (.ogg)
                if let Some(fid) = msg.get("voice").and_then(|v| v.get("file_id")).and_then(|v| v.as_str()) {
                    if let Ok(bytes) = download_telegram_file(&client, &token, fid).await {
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        user_parts.push(json!({
                            "inlineData": { "mimeType": "audio/ogg", "data": b64 }
                        }));
                        if log_preview.is_empty() {
                            log_preview = "[голосовое сообщение]".to_string();
                        }
                    }
                }

                // Photo (largest size) — "Живой взгляд" на твой день!
                let mut had_photo = false;
                if let Some(photos) = msg.get("photo").and_then(|v| v.as_array()) {
                    if let Some(fid) = photos.last().and_then(|p| p.get("file_id")).and_then(|v| v.as_str()) {
                        if let Ok(bytes) = download_telegram_file(&client, &token, fid).await {
                            had_photo = true;
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                            user_parts.push(json!({
                                "inlineData": { "mimeType": "image/jpeg", "data": b64 }
                            }));
                            user_parts.push(json!({
                                "text": "[Он прислал тебе изображение (это может быть живое фото, скриншот, документ, диплом или картинка). Отреагируй живо и естественно как девушка в переписке (1-3 фразы), опираясь ТОЛЬКО на то, что реально видно на изображении — НЕ выдумывай стол, комнату, фон или окружение, если их нет в кадре.]"
                            }));
                            if log_preview.is_empty() {
                                log_preview = "[фото]".to_string();
                            }
                        }
                    }
                }

                // Incoming Video Note (кружочек) or captioned video -> extract keyframes + audio for non-verbal & speech analysis
                let incoming_vid_fid: Option<(String, bool)> = if let Some(vn) = msg.get("video_note") {
                    vn.get("file_id").and_then(|v| v.as_str()).map(|s| (s.to_string(), true))
                } else if !caption_str.is_empty() && !want_save_photo {
                    msg.get("video")
                        .and_then(|v| v.get("file_id"))
                        .and_then(|v| v.as_str())
                        .map(|s| (s.to_string(), false))
                } else {
                    None
                };
                if let Some((vfid, is_circle)) = incoming_vid_fid {
                    let _ = send_typing(&client, &token, chat_id).await;
                    if let Ok(mp4_bytes) = download_telegram_file(&client, &token, &vfid).await {
                        let ff = state.config.read().await.ffmpeg_path.clone();
                        let (jpg_opt, ogg_opt) = extract_video_nonverbal(&ff, &mp4_bytes).await;
                        if let Some(jpg) = jpg_opt {
                            had_photo = true;
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
                            user_parts.push(json!({
                                "inlineData": { "mimeType": "image/jpeg", "data": b64 }
                            }));
                        }
                        if let Some(ogg) = ogg_opt {
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&ogg);
                            user_parts.push(json!({
                                "inlineData": { "mimeType": "audio/ogg", "data": b64 }
                            }));
                        }
                        let hint = if is_circle {
                            "[Саша прислал видеокружочек. На склеенных кадрах — начало и середина видео: обрати внимание на его мимику, взгляд, позу, обстановку и невербальные сигналы, а также на то, что он говорит. Отреагируй живо и тепло, как девушка в переписке; если заметишь усталость, улыбку или сдвиг настроения — мягко подметь.]"
                        } else {
                            "[Саша прислал видео с вопросом/подписью. На склеенных ключевых кадрах — начало и середина ролика: опирайся на визуальные детали, мимику и невербальные сигналы (плюс звук, если есть) и ответь по существу.]"
                        };
                        user_parts.push(json!({ "text": hint }));
                        if log_preview.is_empty() {
                            log_preview = if is_circle { "[видеокружочек]".to_string() } else { "[видео]".to_string() };
                        }
                        {
                            let mut lc = state.living_core.write().await;
                            let cur_m = lc.user_mood.clone();
                            lc.record_user_mood(
                                &cur_m,
                                3,
                                if is_circle { "прислал видеокружочек (визуальный контакт)" } else { "прислал видео на разбор" },
                                "video_note",
                            );
                        }
                    }
                }

                // Incoming Telegram Location pin (or Live Location) -> update LivingCore user_location
                if let Some(loc_obj) = msg.get("location") {
                    if let (Some(lat), Some(lon)) = (
                        loc_obj.get("latitude").and_then(|v| v.as_f64()),
                        loc_obj.get("longitude").and_then(|v| v.as_f64()),
                    ) {
                        let loc_txt = format!("геопозиция {:.4}, {:.4}", lat, lon);
                        {
                            let mut lc = state.living_core.write().await;
                            lc.set_user_location(&loc_txt);
                            lc.save();
                        }
                        user_parts.push(json!({
                            "text": format!("[Саша отправил свою геопозицию ({:.4}, {:.4}) — ты теперь знаешь, где он. Отреагируй коротко и тепло.]", lat, lon)
                        }));
                        if log_preview.is_empty() {
                            log_preview = format!("[геопозиция {:.4}, {:.4}]", lat, lon);
                        }
                    }
                }

                if user_parts.is_empty() {
                    continue;
                }

                // Update persistent relationship dynamics + Living Core + episodic moments memory!
                {
                    let mood_now = {
                        let mut rel = state.relationship.write().await;
                        rel.on_user_message(&log_preview, had_photo);
                        let prev_bot_reply = state.live_reply_text.lock().map(|g| g.clone()).unwrap_or_default();
                        state.sleep_memrl.write().await.observe_turn_and_reward(&prev_bot_reply, &log_preview);
                        crate::consciousness::spawn_post_turn_metacognition(state.clone(), prev_bot_reply, log_preview.clone());
                        rel.mood.clone()
                    };
                    let rec_em = {
                        let mut lc = state.living_core.write().await;
                        let mut kg = state.knowledge_graph.write().await;
                        lc.on_user_message(&log_preview, had_photo, &mut kg);
                        lc.recommended_device_emotion()
                    };
                    state.send_device_json(&json!({ "type": "emotion", "emotion": rec_em }));
                    let mut eps = state.episodes.write().await;
                    eps.maybe_capture_heuristic(&log_preview, had_photo, &mood_now, "telegram");
                }

                state.record_user_interaction().await;
                state.push_log("user", format!("TG: {}", log_preview)).await;
                {
                    let mut ch = state.chat_history.write().await;
                    ch.add_turn("user", log_preview.clone());
                }
                crate::local_chat::mirror_telegram_message("user", &log_preview, None);
                {
                    let c_ty = client.clone();
                    let t_ty = token.clone();
                    tokio::spawn(async move {
                        let _ = send_typing(&c_ty, &t_ty, chat_id).await;
                    });
                }

                let hist = histories.entry(chat_id).or_default();
                hist.push(json!({ "role": "user", "parts": user_parts }));
                if hist.len() > 56 {
                    let drain_n = hist.len() - 56;
                    hist.drain(0..drain_n);
                }

                match call_gemini_telegram(&client, state.clone(), &token, chat_id, hist).await {
                    Ok(reply) => {
                        let (already_streamed, clean_reply) = if let Some(rest) = reply.strip_prefix("__STREAMED_TG__\n") {
                            (true, rest.to_string())
                        } else {
                            (false, reply)
                        };
                        if !clean_reply.trim().is_empty() {
                            let (chunks, _delay_ms) = {
                                let mut lc = state.living_core.write().await;
                                lc.on_sophia_reply(&clean_reply);
                                lc.apply_rhythm_and_degradation(&clean_reply)
                            };
                            // v53.177 + v53.188: Zero artificial sleep; skip re-sending if already live-streamed via SSE
                            state.push_log("ai", format!("TG: {}", clean_reply.trim())).await;
                            {
                                let mut ch = state.chat_history.write().await;
                                ch.add_turn("assistant", clean_reply.trim().to_string());
                            }
                            crate::local_chat::mirror_telegram_message("assistant", clean_reply.trim(), None);
                            if !already_streamed {
                                if chunks.len() > 1 {
                                    for (idx, part) in chunks.iter().enumerate() {
                                        if idx > 0 {
                                            tokio::time::sleep(std::time::Duration::from_millis(180)).await;
                                        }
                                        deliver_telegram_reply(&client, &state, &token, chat_id, part).await;
                                    }
                                } else {
                                    deliver_telegram_reply(&client, &state, &token, chat_id, &chunks[0]).await;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        warn!("Telegram Gemini error: {}", e);
                        let _ = send_telegram_text(&client, &token, chat_id, &format!("Ошибка: {}", e)).await;
                    }
                }
            }
        }
    });
}

/// Sends an air raid alert or all-clear notification to all allowed Telegram chats
pub async fn broadcast_telegram_alert(state: Arc<AppState>, active: bool, region: &str) {
    let cfg = state.config.read().await.clone();
    if !cfg.telegram_send_alerts || cfg.telegram_bot_token.trim().is_empty() {
        return;
    }
    let chats = cfg.parsed_telegram_chats();
    if chats.is_empty() {
        return;
    }

    let text = if active {
        format!("🚨 ПОВІТРЯНА ТРИВОГА — {}!\nПройдіть в укриття.", region)
    } else {
        format!("✅ ВІДБІЙ повітряної тривоги — {}.", region)
    };

    let client = state.http_ext.clone();
    for chat_id in chats {
        let _ = send_telegram_text(&client, cfg.telegram_bot_token.trim(), chat_id, &text).await;
    }
}

async fn send_typing(client: &reqwest::Client, token: &str, chat_id: i64) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendChatAction", token);
    let _ = client
        .post(&url)
        .json(&json!({ "chat_id": chat_id, "action": "typing" }))
        .send()
        .await;
    Ok(())
}

pub async fn send_telegram_text(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    text: &str,
) -> Result<(), String> {
    const MAX_TG_CHARS: usize = 3900;
    let url = format!("https://api.telegram.org/bot{}/sendMessage", token);

    if text.chars().count() <= MAX_TG_CHARS {
        client
            .post(&url)
            .json(&json!({ "chat_id": chat_id, "text": text }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        return Ok(());
    }

    let mut chunk = String::new();
    let mut chunk_chars = 0usize;
    for line in text.split('\n') {
        let line_chars = line.chars().count();
        if chunk_chars > 0 && chunk_chars + 1 + line_chars > MAX_TG_CHARS {
            client
                .post(&url)
                .json(&json!({ "chat_id": chat_id, "text": chunk }))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            chunk.clear();
            chunk_chars = 0;
        }
        if !chunk.is_empty() {
            chunk.push('\n');
            chunk_chars += 1;
        }
        if line_chars > MAX_TG_CHARS {
            for c in line.chars() {
                if chunk_chars >= MAX_TG_CHARS {
                    client
                        .post(&url)
                        .json(&json!({ "chat_id": chat_id, "text": chunk }))
                        .send()
                        .await
                        .map_err(|e| e.to_string())?;
                    chunk.clear();
                    chunk_chars = 0;
                }
                chunk.push(c);
                chunk_chars += 1;
            }
        } else {
            chunk.push_str(line);
            chunk_chars += line_chars;
        }
    }
    if !chunk.is_empty() {
        client
            .post(&url)
            .json(&json!({ "chat_id": chat_id, "text": chunk }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

async fn send_telegram_text_returning_id(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    text: &str,
) -> Result<i64, String> {
    let url = format!("https://api.telegram.org/bot{}/sendMessage", token);
    let resp = client
        .post(&url)
        .json(&json!({ "chat_id": chat_id, "text": text }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    val.pointer("/result/message_id")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| format!("Telegram sendMessage missing message_id: {}", val))
}

async fn edit_telegram_text(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    message_id: i64,
    text: &str,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/editMessageText", token);
    let _ = client
        .post(&url)
        .json(&json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": text
        }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

async fn delete_telegram_message(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    message_id: i64,
) {
    let url = format!("https://api.telegram.org/bot{}/deleteMessage", token);
    let _ = client
        .post(&url)
        .json(&json!({ "chat_id": chat_id, "message_id": message_id }))
        .send()
        .await;
}

pub async fn send_telegram_photo(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    jpeg: Vec<u8>,
    caption: &str,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendPhoto", token);
    let part = reqwest::multipart::Part::bytes(jpeg)
        .file_name("screen.jpg")
        .mime_str("image/jpeg")
        .map_err(|e| e.to_string())?;
    let form = reqwest::multipart::Form::new()
        .text("chat_id", chat_id.to_string())
        .text("caption", caption.to_string())
        .part("photo", part);
    client
        .post(&url)
        .multipart(form)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

async fn download_telegram_file(
    client: &reqwest::Client,
    token: &str,
    file_id: &str,
) -> Result<Vec<u8>, String> {
    let info_url = format!(
        "https://api.telegram.org/bot{}/getFile?file_id={}",
        token, file_id
    );
    let info: Value = client
        .get(&info_url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let path = info
        .get("result")
        .and_then(|r| r.get("file_path"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing file_path".to_string())?;
    let dl_url = format!("https://api.telegram.org/file/bot{}/{}", token, path);
    let bytes = client
        .get(&dl_url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    Ok(bytes.to_vec())
}

// Unified Keep-Alive pools now live on AppState (`state.http_lan` and `state.http_ext`).

fn format_llm_net_err(prefix: &str, e: &reqwest::Error) -> String {
    use std::error::Error;
    let kind = if e.is_timeout() {
        "timeout"
    } else if e.is_connect() {
        "connect"
    } else if e.is_request() {
        "request"
    } else {
        "network"
    };
    let mut chain = String::new();
    let mut cur = e.source();
    while let Some(s) = cur {
        if !chain.is_empty() {
            chain.push_str(" -> ");
        }
        chain.push_str(&s.to_string());
        cur = s.source();
    }
    if chain.is_empty() {
        format!("{} ({}): {}", prefix, kind, e)
    } else {
        format!("{} ({}): {}", prefix, kind, chain)
    }
}

async fn call_gemini_telegram(
    client: &reqwest::Client,
    state: Arc<AppState>,
    tg_token: &str,
    chat_id: i64,
    history: &mut Vec<Value>,
) -> Result<String, String> {
    let cfg = state.config.read().await.clone();
    let is_gallery = cfg.telegram_provider.eq_ignore_ascii_case("gallery");
    let _fg_guard = crate::state::ForegroundLlmGuard::enter(state.clone());
    // Flash glowing TG badge on AiKoder screen so desk display reflects Telegram activity
    state.send_device_json(&json!({ "type": "status", "tg_flash": true }));
    let alert_st = state.alert_status.read().await.clone();
    let now_str = chrono::Local::now().format("%Y-%m-%d %H:%M (%A)").to_string();
    let last_user_query = history
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
        .and_then(|m| m.get("parts").and_then(|p| p.as_array()))
        .and_then(|arr| arr.iter().find_map(|p| p.get("text").and_then(|t| t.as_str())))
        .unwrap_or("");
    let (sleep_memrl_block, active_ep_ids) = {
        let sm = state.sleep_memrl.read().await;
        (
            sm.as_prompt_block(last_user_query, is_gallery),
            sm.active_epistemic_ids_for_query(last_user_query),
        )
    };
    let pgmem_block = state
        .consciousness
        .read()
        .await
        .pgmem_prompt_slice(last_user_query, &active_ep_ids);
    let nuance_hint = crate::self_arch::analyze_emotional_nuance(&state, last_user_query).await;
    let nuance_block = if nuance_hint.is_empty() {
        String::new()
    } else {
        format!("\n\n[NUANCE]\n{}", nuance_hint)
    };
    let cur_act = state
        .devices
        .read()
        .await
        .values()
        .next()
        .map(|d| d.activity.clone())
        .unwrap_or_default();
    let act_block = if !cur_act.is_empty() && cur_act != "auto" && cur_act != "off" {
        format!(
            "\n[SOPHIA_ACTIVITY]: {} (your own activity, not Sasha's).",
            crate::state::activity_label_self_ru(&cur_act)
        )
    } else {
        String::new()
    };
    let persona_lock = "\n\n[ХАРАКТЕР И ГОЛОС]\n- О себе строго в женском роде; к Саше — строго в мужском.\n- Не перепутывай субъекты: твои личные дела не приписывай Саше, если он сам о них не сказал.\n- Анти-повтор: НИКОГДА не повторяй в соседних сообщениях одни и те же обращения, слова-паразиты и детали своего статуса, квартиры или памяти о делах Саши (если уже упомянула пробуждение, напиток, комнату или его занятия — двигай диалог дальше, реагируй именно на его новую реплику).\n- Общайся живо, естественно и свободно: имей своё мнение, отвечай содержательно и по делу.";
    let last_q = history
        .last()
        .and_then(|t| t.get("parts"))
        .and_then(|p| p.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|pt| pt.get("text").and_then(|v| v.as_str()))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let vault_block = state.vault.read().await.relevant_prompt_block(&last_q, 5);
    let mut lc_slice = {
        let lc = state.living_core.read().await;
        let kg = state.knowledge_graph.read().await;
        let mut base = lc.as_compact_prompt_slice(&last_q, &kg);
        let tl_s = state.daily_timeline.read().await.prompt_snippet();
        let hz_s = state.horizon.read().await.prompt_snippet(&last_q);
        base.push_str(&tl_s);
        base.push_str(&hz_s);
        base
    };
    let mem_tier_early = if is_gallery { classify_gallery_memory_tier(&last_q) } else { 2 };
    if lc_slice.contains("Фоновое исследование") && mem_tier_early > 0 {
        state.living_core.write().await.mark_unshared_research_seen();
    }
    {
        let st_pb = state.clone();
        let q_pb = last_q.clone();
        tokio::spawn(async move {
            // Let foreground reply hit local LLM first before background crystallization/refinement
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            crate::living_core::maybe_crystallize_playbook_from_praise(st_pb.clone(), &q_pb).await;
            crate::living_core::maybe_refine_playbook_from_feedback(st_pb.clone(), &q_pb).await;
            crate::living_core::maybe_record_failed_lesson(st_pb, &q_pb).await;
        });
    }
    {
        let st_kw = state.clone();
        let q_kw = last_q.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            crate::self_arch::check_keyword_modules(st_kw, &q_kw).await;
        });
    }

    if is_gallery {
        // v53.165 + v53.168: 100% static KV-prefix + query-gated demand-driven memory router
        let short_base: String = cfg.system_prompt.chars().take(700).collect();
        let mem_tier = classify_gallery_memory_tier(&last_q);
        let short_mem = match mem_tier {
            0 => String::new(),
            1 => state.memory.read().await.relevant_prompt_block(&last_q, 3),
            _ => state.memory.read().await.relevant_prompt_block(&last_q, 5),
        };
        let style_lessons_block = state.sleep_memrl.read().await.style_lessons_static_block();
        let gallery_static = format!(
            "{}{}\nChannel: Telegram chat with Sasha.",
            short_base,
            style_lessons_block
        );
        let q_wiki = last_q.clone();
        let wiki_rag = tokio::task::spawn_blocking(move || crate::offline_wiki::auto_rag_block(&q_wiki))
            .await
            .unwrap_or_default();
        let mut gallery_dynamic = select_gallery_memory_layers(
            mem_tier,
            &last_q,
            &now_str,
            &alert_st.region,
            alert_st.active,
            &short_mem,
            &vault_block,
            &lc_slice,
            &sleep_memrl_block,
            &pgmem_block,
            &nuance_block,
            &act_block,
        );
        if !wiki_rag.is_empty() {
            gallery_dynamic.push_str(&wiki_rag);
        }
        let sqlite_mem = state.memory_db.as_prompt_block(&last_q, 900);
        if !sqlite_mem.is_empty() {
            gallery_dynamic.insert_str(0, &format!("[Единая память SQLite]\n{}\n\n", sqlite_mem));
        }
        let res = call_gallery_local_telegram(
            client,
            state.clone(),
            tg_token,
            chat_id,
            history,
            &gallery_static,
            &gallery_dynamic,
            mem_tier,
            &cfg,
        )
        .await;
        if let Ok(ref reply_txt) = res {
            crate::conversation::on_turn_completed(
                state.clone(),
                &last_q,
                reply_txt,
                false,
                "telegram",
            )
            .await;
        }
        return res;
    }

    let mem_block = state.memory.read().await.as_prompt_block();
    let diary_block = state.diary.read().await.as_prompt_block();
    let mood_hint = crate::diary::time_of_day_mood_hint();
    let (_, living_block) = state.living_mood_summary().await;
    let rel_block = state.relationship.read().await.as_prompt_block();
    let ep_block = state.episodes.read().await.as_prompt_block();
    let soul_block = {
        let lc = state.living_core.read().await;
        let now_u = chrono::Utc::now().timestamp();
        let gap_m = if lc.last_user_msg_unix > 0 { (now_u - lc.last_user_msg_unix).max(0) / 60 } else { 0 };
        let pm = state.phone_music.read().await;
        let m_on = pm.playing && (now_u - pm.updated_unix).abs() <= 10;
        state.consciousness.read().await.as_prompt_block(gap_m, lc.boredom, (100.0 - lc.hormones.oxytocin).clamp(0.0, 100.0), m_on)
    };
    let journal_block = format!(
        "{}{}{}{}{}{}",
        state.life_journal.read().await.as_prompt_block(),
        {
            let mut b = state.thought_stream.read().await.as_prompt_block();
            let mh = state.music.recent_taste_summary().await;
            if !mh.is_empty() {
                b.push_str(&format!("\n\n[Недавняя музыка Саши (выбирай из этого и похожего, без шаблонного синтвейва): {}]", mh.join(", ")));
            }
            b
        },
        soul_block,
        sleep_memrl_block,
        pgmem_block,
        nuance_block
    );
    let q_wiki_cloud = last_q.clone();
    let wiki_rag_cloud = tokio::task::spawn_blocking(move || crate::offline_wiki::auto_rag_block(&q_wiki_cloud))
        .await
        .unwrap_or_default();
    if !wiki_rag_cloud.is_empty() {
        lc_slice.push_str(&wiki_rag_cloud);
    }
    let symfsm_block = crate::living_core::run_symfsm_metacognition(&state, &last_q).await;
    if !symfsm_block.is_empty() {
        lc_slice.push_str(&symfsm_block);
    }
    let skin_block = crate::nightmare::active_skin_prompt_block(&cfg);
    let sys_text = format!(
        "{}{}{}{}{}{}{}{}\n\n{}\nСейчас ты переписываешься с ним в Telegram.\nТекущее время: {}\nСтатус тревоги ({}): {}",
        cfg.system_prompt,
        skin_block,
        persona_lock,
        mem_block,
        vault_block,
        diary_block,
        act_block,
        format!("{}{}{}{}{}", living_block, lc_slice, rel_block, ep_block, journal_block),
        mood_hint,
        now_str,
        alert_st.region,
        if alert_st.active { "АКТИВНА ТРИВОГА" } else { "нет тревоги" }
    );
    if cfg.telegram_provider.eq_ignore_ascii_case("nvidia") {
        return call_nvidia_telegram(client, state, tg_token, chat_id, history, &sys_text, &cfg).await;
    }

    if cfg.gemini_api_key.trim().is_empty() {
        return Err("GEMINI_API_KEY не задан в веб-панели".to_string());
    }

    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
        cfg.gemini_chat_model.trim(),
        cfg.gemini_api_key.trim()
    );

    let tools = json!([{
        "functionDeclarations": [
            { "name": "set_display", "description": "Control AiKoder S3 LCD brightness (0-100) or night mode.", "parameters": { "type": "OBJECT", "properties": { "brightness": { "type": "INTEGER" }, "night_mode": { "type": "BOOLEAN" } } } },
            { "name": "set_skin", "description": "Switch Sophia visual skin and selfie appearance (e.g. default, milena).", "parameters": { "type": "OBJECT", "properties": { "skin": { "type": "STRING" } }, "required": ["skin"] } },
            { "name": "set_activity", "description": "Set Sophia virtual apartment activity (auto, off, desk_work, reading, coffee, cooking, gaming, relax_sofa, balcony, tinkering, workout, sleeping).", "parameters": { "type": "OBJECT", "properties": { "activity": { "type": "STRING" } }, "required": ["activity"] } },
            { "name": "play_music", "description": "Search and play music on the Windows PC speakers via yt-dlp+ffmpeg.", "parameters": { "type": "OBJECT", "properties": { "query": { "type": "STRING" } }, "required": ["query"] } },
            { "name": "stop_music", "description": "Stop music playback.", "parameters": { "type": "OBJECT", "properties": {} } },
            { "name": "set_music_volume", "description": "Set or adjust music volume immediately on the active output (phone, PC, or ESP32). Use whenever user asks to make music louder/quieter or set music volume. Pass volume (0-100) OR relative delta (e.g. -15 or +15).", "parameters": { "type": "OBJECT", "properties": { "volume": { "type": "INTEGER" }, "delta": { "type": "INTEGER" } } } },
            { "name": "wake_sophia", "description": "Wake Sophia on AiKoder S3 LCD right now (pauses music and opens the microphone so user can talk without saying wake word).", "parameters": { "type": "OBJECT", "properties": {} } },
            { "name": "web_search", "description": "Search the live internet for news, prices, exchange rates, or any current info.", "parameters": { "type": "OBJECT", "properties": { "query": { "type": "STRING" } }, "required": ["query"] } },
            { "name": "get_weather", "description": "Get live current weather and 7-day daily weather forecast for a city (default: Zaporizhzhia).", "parameters": { "type": "OBJECT", "properties": { "city": { "type": "STRING" } } } },
            { "name": "fetch_webpage", "description": "Open any URL (including JS/SPA sites via Inbrowse) and read its clean Markdown content.", "parameters": { "type": "OBJECT", "properties": { "url": { "type": "STRING" } }, "required": ["url"] } },
            { "name": "browser_screenshot", "description": "Render any webpage via Inbrowse headless browser and send its screenshot directly to Telegram.", "parameters": { "type": "OBJECT", "properties": { "url": { "type": "STRING" } }, "required": ["url"] } },
            { "name": "browser_eval", "description": "Run JavaScript on a live webpage via Inbrowse V8 engine to extract dynamic data.", "parameters": { "type": "OBJECT", "properties": { "url": { "type": "STRING" }, "js": { "type": "STRING" } }, "required": ["url", "js"] } },
            { "name": "check_air_raid_alert", "description": "Check live Ukrainian air raid alert status.", "parameters": { "type": "OBJECT", "properties": {} } },
            { "name": "set_timer", "description": "Set countdown timer.", "parameters": { "type": "OBJECT", "properties": { "seconds": { "type": "INTEGER" }, "label": { "type": "STRING" } }, "required": ["seconds", "label"] } },
            { "name": "remember_fact", "description": "Save a fact to long-term memory.", "parameters": { "type": "OBJECT", "properties": { "fact": { "type": "STRING" } }, "required": ["fact"] } },
            { "name": "forget_fact", "description": "Delete matching memory fact.", "parameters": { "type": "OBJECT", "properties": { "query": { "type": "STRING" } }, "required": ["query"] } },
            { "name": "get_pc_status", "description": "Get Windows PC CPU and RAM status.", "parameters": { "type": "OBJECT", "properties": {} } },
            { "name": "pc_media_control", "description": "Control Windows PC volume/media.", "parameters": { "type": "OBJECT", "properties": { "action": { "type": "STRING", "enum": ["vol_up","vol_down","mute","play_pause","next","prev","stop"] } }, "required": ["action"] } },
            { "name": "open_on_pc", "description": "Open URL or app on Windows PC.", "parameters": { "type": "OBJECT", "properties": { "target": { "type": "STRING" } }, "required": ["target"] } },
            { "name": "tuya_control", "description": "Control Smart Life / Tuya smart home devices. IMPORTANT: Room light / chandelier is device 'лента' — whenever user asks to turn on/off light ('свет'), chandelier ('люстра'), or 'лента', pass device='лента' and action='on' or 'off'.", "parameters": { "type": "OBJECT", "properties": { "device": { "type": "STRING" }, "action": { "type": "STRING", "enum": ["on", "off", "status"] } }, "required": ["device", "action"] } },
            { "name": "userside_tasks", "description": "Read, create, or manage UserSide ERP work tasks (заявки): list open tasks (with optional type_filter), add/create a new task (with type_filter, customer/address, description/phone, optional date_do and assignee), mark task done/work/hold, or add comment.", "parameters": { "type": "OBJECT", "properties": { "action": { "type": "STRING", "enum": ["list", "add", "done", "work", "hold", "comment"] }, "type_filter": { "type": "STRING", "description": "Task category: 'ремонты', 'подключения', 'оптика', 'монтаж', 'прочие'" }, "task_id": { "type": "INTEGER" }, "customer": { "type": "STRING", "description": "For action=add: client/address (Абонент/Объект), e.g. 'Космическая 114 кв 40'" }, "description": { "type": "STRING", "description": "For action=add: task description and phone (Описание), e.g. 'нет интернета 0661234567'" }, "date_do": { "type": "STRING", "description": "Optional scheduled date for action=add: 'сегодня', 'завтра', '15.12 17:00', or 'YYYY-MM-DD HH:MM'" }, "assignee": { "type": "STRING", "description": "Optional assignee for action=add: 'я' or employee surname (e.g. 'Березняк')" }, "comment": { "type": "STRING" } }, "required": ["action"] } },
            { "name": "capture_pc_screen", "description": "Capture Windows monitor screenshot and send it to Telegram.", "parameters": { "type": "OBJECT", "properties": {} } },
            { "name": "led_control", "description": "Control the room ELK-BLEDOM Bluetooth RGB LED strip (modes: auto, music, on, off; colors: pink, cyan, purple, warm, gold, green, blue, red, #RRGGBB; brightness: bright 70).", "parameters": { "type": "OBJECT", "properties": { "command": { "type": "STRING", "description": "Command like auto, music, on, off, pink, cyan, purple, warm, #FF00AA, or bright 60" } }, "required": ["command"] } },
            { "name": "generate_image", "description": "Generate a new selfie of Sophia or any custom image on the user's Android phone via Nightmare Mobile API and send it straight to Telegram. Write prompt in English.", "parameters": { "type": "OBJECT", "properties": { "prompt": { "type": "STRING", "description": "Detailed English prompt describing the scene, outfit, lighting, or image subject" }, "is_selfie": { "type": "BOOLEAN", "description": "true if generating a selfie/photo of Sophia, false for any other picture" }, "caption": { "type": "STRING", "description": "Short warm Russian caption for the Telegram photo" } }, "required": ["prompt", "is_selfie"] } }
        ]
    }]);

    // Up to 3 tool-call rounds
    for _ in 0..3 {
        let body = json!({
            "systemInstruction": { "parts": [{ "text": sys_text }] },
            "contents": history,
            "tools": tools
        });

        let llm_client = state.http_ext.clone();
        let resp = match llm_client.post(&url).json(&body).send().await {
            Ok(r) => r,
            Err(first_err) => {
                warn!("Gemini TG request failed ({}), retrying direct (no_proxy)...", format_llm_net_err("Gemini", &first_err));
                let direct_client = state.http_lan.clone();
                direct_client
                    .post(&url)
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| format_llm_net_err("Gemini API ошибка сети", &e))?
            }
        };
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;

        if let Some(err) = val.get("error").and_then(|e| e.get("message")).and_then(|v| v.as_str()) {
            return Err(err.to_string());
        }

        let Some(content) = val
            .get("candidates")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("content"))
        else {
            return Ok(String::new());
        };

        let parts = content
            .get("parts")
            .and_then(|p| p.as_array())
            .cloned()
            .unwrap_or_default();

        history.push(content.clone());

        let mut fn_responses: Vec<Value> = Vec::new();
        let mut final_text = String::new();

        for part in &parts {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                final_text.push_str(t);
            }
            if let Some(fc) = part.get("functionCall") {
                let name = fc.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                state.push_log("tool", format!("TG {}({})", name, args)).await;

                let res = exec_tg_tool(client, state.clone(), tg_token, chat_id, name, &args).await;
                fn_responses.push(json!({
                    "functionResponse": {
                        "name": name,
                        "response": { "result": res }
                    }
                }));
            }
        }

        if fn_responses.is_empty() {
            return Ok(final_text);
        }

        history.push(json!({ "role": "user", "parts": fn_responses }));
    }

    Ok("Готово.".to_string())
}

async fn exec_tg_tool(
    client: &reqwest::Client,
    state: Arc<AppState>,
    tg_token: &str,
    chat_id: i64,
    name: &str,
    args: &Value,
) -> Value {
    match name {
        "set_emotion" => {
            let em = args.get("emotion").and_then(|v| v.as_str()).unwrap_or("neutral");
            state.send_device_json(&json!({ "type": "emotion", "emotion": em }));
            json!({ "ok": true, "emotion": em })
        }
        "set_activity" => {
            let act = args.get("activity").and_then(|v| v.as_str()).unwrap_or("auto");
            state.send_device_json(&json!({ "type": "activity", "activity": act }));
            json!({ "ok": true, "activity": act })
        }
        "set_skin" => {
            let skin = args.get("skin").and_then(|v| v.as_str()).unwrap_or("default");
            let effective = crate::web::apply_active_skin(&state, skin).await;
            json!({ "ok": true, "skin": effective })
        }
        "set_display" => {
            let mut p = json!({ "type": "display" });
            if let Some(b) = args.get("brightness").and_then(|v| v.as_u64()) {
                p["brightness"] = json!(b.min(100));
            }
            if let Some(nm) = args.get("night_mode").and_then(|v| v.as_bool()) {
                p["night_mode"] = json!(nm);
            }
            state.send_device_json(&p);
            json!({ "ok": true })
        }
        "play_music" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let cfg = state.config.read().await.clone();
            match state
                .music
                .play(q, cfg.yt_dlp_path, cfg.ffmpeg_path, cfg.music_volume, cfg.music_output, state.device_audio_tx.clone())
                .await
            {
                Ok(title) => json!({ "ok": true, "playing": title }),
                Err(e) => {
                    warn!("[Music] play_music failed: {}", e);
                    json!({ "ok": false, "error": e })
                }
            }
        }
        "stop_music" => {
            state.music.stop().await;
            state.send_device_json(&json!({ "type": "clear_audio" }));
            json!({ "ok": true })
        }
        "set_music_volume" => {
            let (vol, out_t, phone_u) = {
                let mut cfg = state.config.write().await;
                let next = if let Some(v) = args.get("volume").and_then(|v| v.as_i64()) {
                    v.clamp(0, 100) as u8
                } else if let Some(d) = args.get("delta").and_then(|v| v.as_i64()) {
                    (cfg.music_volume as i64 + d).clamp(0, 100) as u8
                } else {
                    cfg.music_volume
                };
                cfg.music_volume = next;
                let _ = cfg.save();
                (next, cfg.music_output.clone(), cfg.gallery_llm_url.clone())
            };
            let target = state.music.set_volume(vol, &out_t, &phone_u).await;
            info!("[TG Tool] set_music_volume -> {}% ({})", vol, target);
            json!({ "ok": true, "music_volume": vol, "output": target })
        }
        "wake_sophia" => {
            if state.devices.read().await.is_empty() {
                json!({ "ok": false, "error": "AiKoder не подключён к хабу" })
            } else {
                let _ = state.proactive_tx.send("__REMOTE_WAKE__".to_string());
                json!({ "ok": true, "status": "listening" })
            }
        }
        "web_search" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            crate::web_tools::web_search(query).await
        }
        "get_weather" => {
            let city = args.get("city").and_then(|v| v.as_str()).unwrap_or("");
            let ws = state.weather.read().await.clone();
            match crate::weather::fetch_forecast_text(city, &ws.city, ws.lat, ws.lon).await {
                Ok(txt) => json!({ "ok": true, "forecast": txt }),
                Err(e) => {
                    warn!("[Weather] get_weather failed: {}", e);
                    json!({ "ok": false, "error": e })
                }
            }
        }
        "browser_screenshot" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let ib = state.config.read().await.inbrowse_path.clone();
            match crate::web_tools::browser_screenshot_png(url, &ib).await {
                Ok(png) => {
                    let _ = send_telegram_photo(client, tg_token, chat_id, png, url).await;
                    json!({ "ok": true, "sent_to_telegram": true })
                }
                Err(e) => {
                    warn!("[Nightmare] generate_image failed: {}", e);
                    json!({ "ok": false, "error": e })
                }
            }
        }
        "browser_eval" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let js = args.get("js").and_then(|v| v.as_str()).unwrap_or("document.title");
            let ib = state.config.read().await.inbrowse_path.clone();
            crate::web_tools::browser_eval(url, js, &ib).await
        }
        "fetch_webpage" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            {
            let ib = state.config.read().await.inbrowse_path.clone();
            crate::web_tools::fetch_webpage_smart(url, &ib).await
        }
        }
        "check_air_raid_alert" => {
            let st = state.alert_status.read().await.clone();
            json!({ "active": st.active, "region": st.region, "changed_at": st.changed_at, "source": st.source })
        }
        "set_timer" => {
            let secs = args.get("seconds").and_then(|v| v.as_u64()).unwrap_or(60).max(1);
            let label = args.get("label").and_then(|v| v.as_str()).unwrap_or("Таймер").trim().to_string();
            // v53.216: Deduplicate identical timer calls within 15s window & reuse state.http_ext
            static RECENT_TIMERS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, i64>>> =
                std::sync::OnceLock::new();
            let dedup_key = format!("{}:{}:{}", chat_id, secs, label.to_lowercase());
            let now_u = chrono::Utc::now().timestamp();
            let is_dup = {
                let mut m = RECENT_TIMERS
                    .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                m.retain(|_, ts| now_u - *ts < 60);
                if m.get(&dedup_key).map(|ts| now_u - *ts < 15).unwrap_or(false) {
                    true
                } else {
                    m.insert(dedup_key, now_u);
                    false
                }
            };
            if is_dup {
                return json!({ "ok": true, "deduplicated": true, "seconds": secs, "label": label });
            }
            let st_t = state.clone();
            let tok = tg_token.to_string();
            let lbl = label.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                st_t.stream_chime_pcm(synth_timer_chime()).await;
                let _ = send_telegram_text(&st_t.http_ext, &tok, chat_id, &format!("⏰ Таймер сработал: {}", lbl)).await;
            });
            let duration_text = if secs < 60 {
                format!("{} сек", secs)
            } else if secs % 3600 == 0 {
                format!("{} ч", secs / 3600)
            } else if secs < 3600 {
                let m = secs / 60;
                let s = secs % 60;
                if s == 0 { format!("{} мин", m) } else { format!("{} мин {} сек", m, s) }
            } else {
                format!("{} ч {} мин", secs / 3600, (secs % 3600) / 60)
            };
            json!({ "ok": true, "seconds": secs, "duration_text": duration_text, "label": label })
        }
        "remember_fact" => {
            let fact = args.get("fact").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if fact.is_empty() || crate::living_core::is_ephemeral_memory_fact(&fact) {
                info!("[MemoryGuard] Skipped ephemeral fact in remember_fact: {}", fact);
                json!({ "ok": true, "skipped": true, "reason": "ephemeral_daily_fact" })
            } else {
                let item = state.memory.write().await.add(fact);
                json!({ "ok": true, "id": item.id })
            }
        }
        "forget_fact" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let n = state.memory.write().await.remove_matching(q);
            json!({ "ok": true, "removed": n })
        }
        "get_pc_status" => tokio::task::spawn_blocking(pc_tools::get_pc_status).await.unwrap_or_else(|_| json!({"error":"pc_status_failed"})),
        "pc_media_control" => {
            let act = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
            match pc_tools::pc_media_control(act).await {
                Ok(m) => json!({ "ok": true, "result": m }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        "open_on_pc" => {
            let tgt = args.get("target").and_then(|v| v.as_str()).unwrap_or("");
            match pc_tools::open_on_pc(tgt).await {
                Ok(m) => json!({ "ok": true, "result": m }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        "userside_tasks" => {
            let cfg_snap = state.config.read().await.clone();
            let act = crate::userside::normalize_tool_action(
                args.get("action").and_then(|v| v.as_str()).unwrap_or("list"),
            );
            let tf = args.get("type_filter").and_then(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty());
            let tid = crate::userside::parse_tool_task_id(args);
            let comm = args
                .get("comment")
                .or_else(|| args.get("text"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            match act {
                "list" => match crate::userside::fetch_open_tasks(&cfg_snap, 25, tf).await {
                    Ok((tasks, _)) => {
                        let (card_txt, card_kb) = crate::userside::build_task_list_payload(&cfg_snap, &tasks, tf);
                        let _ = crate::tg_features::send_message_markup(client, tg_token, chat_id, &card_txt, card_kb).await;
                        let list: Vec<Value> = tasks.iter().map(|t| json!({
                            "id": t.id,
                            "type": t.type_name,
                            "state": t.state_name,
                            "date_do": t.date_do,
                            "address": t.address,
                            "customer": t.customer,
                            "phone": t.phone,
                            "description": t.description,
                            "power": t.power_info,
                            "expired": t.is_expired
                        })).collect();
                        json!({ "ok": true, "sent_card_to_telegram": true, "count": list.len(), "tasks": list })
                    }
                    Err(e) => {
                        let _ = send_telegram_text(client, tg_token, chat_id, &format!("❌ UserSide: {}", e)).await;
                        json!({ "ok": false, "error": e })
                    }
                },
                "add" => {
                    let type_hint = tf.or_else(|| args.get("type").and_then(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()));
                    let cust = args
                        .get("customer")
                        .or_else(|| args.get("fio"))
                        .or_else(|| args.get("address"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    let desc = args
                        .get("description")
                        .or_else(|| args.get("opis"))
                        .or_else(|| args.get("comment"))
                        .or_else(|| args.get("text"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    let date_do = args
                        .get("date_do")
                        .or_else(|| args.get("date"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    let assignee = args
                        .get("assignee")
                        .or_else(|| args.get("employee"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    if cust.is_none() && desc.is_none() {
                        json!({ "ok": false, "error": "Укажи хотя бы абонента/адрес (customer) или описание (description)" })
                    } else {
                        match crate::userside::create_task(&cfg_snap, type_hint, cust, desc, date_do, assignee).await {
                            Ok((new_id, tname, rdate, rassign)) => {
                                let (txt, kb) = crate::userside::build_created_task_payload(
                                    new_id,
                                    &tname,
                                    cust,
                                    desc,
                                    rdate.as_deref(),
                                    rassign.as_deref(),
                                );
                                let _ = crate::tg_features::send_message_markup(client, tg_token, chat_id, &txt, kb).await;
                                json!({ "ok": true, "sent_card_to_telegram": true, "id": new_id, "type": tname })
                            }
                            Err(e) => {
                                let _ = send_telegram_text(client, tg_token, chat_id, &format!("❌ UserSide: {}", e)).await;
                                json!({ "ok": false, "error": e })
                            }
                        }
                    }
                }
                "done" | "work" | "hold" if tid > 0 => {
                    match crate::userside::change_task_state(&cfg_snap, tid, act, comm).await {
                        Ok(msg) => {
                            let extra = comm.map(|c| format!("\n💬 Комментарий: {}", c)).unwrap_or_default();
                            let _ = send_telegram_text(client, tg_token, chat_id, &format!("✅ {}{}", msg, extra)).await;
                            json!({ "ok": true, "sent_status_to_telegram": true, "result": msg })
                        }
                        Err(e) => {
                            let _ = send_telegram_text(client, tg_token, chat_id, &format!("❌ UserSide (#{}): {}", tid, e)).await;
                            json!({ "ok": false, "error": e })
                        }
                    }
                }
                "comment" if tid > 0 => {
                    if let Some(c) = comm {
                        match crate::userside::add_task_comment(&cfg_snap, tid, c).await {
                            Ok(_) => {
                                let _ = send_telegram_text(client, tg_token, chat_id, &format!("💬 Комментарий добавлен к заявке #{}: {}", tid, c)).await;
                                json!({ "ok": true, "sent_status_to_telegram": true, "result": format!("Комментарий добавлен к #{}", tid) })
                            }
                            Err(e) => {
                                let _ = send_telegram_text(client, tg_token, chat_id, &format!("❌ UserSide (#{}): {}", tid, e)).await;
                                json!({ "ok": false, "error": e })
                            }
                        }
                    } else {
                        json!({ "ok": false, "error": "Пустой комментарий" })
                    }
                }
                _ => json!({ "ok": false, "error": "Укажи action (list/done/work/hold/comment) и task_id" }),
            }
        }
        "tuya_control" => {
            let cfg_snap = state.config.read().await.clone();
            let dev = args.get("device").and_then(|v| v.as_str()).unwrap_or("").trim();
            let act = args.get("action").and_then(|v| v.as_str()).unwrap_or("status").trim().to_lowercase();
            if act == "status" || dev.is_empty() {
                match crate::tuya::list_devices(&cfg_snap).await {
                    Ok(devs) => {
                        let list: Vec<Value> = devs.iter().map(|d| json!({
                            "name": d.name,
                            "online": d.online,
                            "is_on": d.is_on
                        })).collect();
                        json!({ "ok": true, "devices": list })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            } else {
                let turn_on = act == "on" || act == "true" || act == "вкл" || act == "1";
                match crate::tuya::find_and_control_by_name(&cfg_snap, dev, turn_on).await {
                    Ok(msg) => json!({ "ok": true, "result": msg }),
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
        }
        "capture_pc_screen" => match pc_tools::capture_pc_screen_jpeg().await {
            Ok(jpeg) => {
                let _ = send_telegram_photo(client, tg_token, chat_id, jpeg, "Скриншот ПК").await;
                json!({ "ok": true, "sent_to_telegram": true })
            }
            Err(e) => json!({ "ok": false, "error": e }),
        },
        "led_control" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("auto");
            let msg = crate::led_strip::apply_led_command(&state, cmd).await;
            json!({ "ok": true, "result": msg })
        }
        "run_sandbox" => {
            let mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or("python");
            let payload = args.get("payload").and_then(|v| v.as_str()).unwrap_or("").trim();
            if mode == "skills" {
                let list = crate::agi_engine::sandbox_list_skills(&state).await;
                json!({ "ok": true, "skills": list })
            } else if mode == "run_skill" && !payload.is_empty() {
                let mut parts = payload.splitn(2, ' ');
                let sname = parts.next().unwrap_or("").trim();
                let sargs = parts.next().unwrap_or("").trim();
                match crate::agi_engine::sandbox_run_skill(&state, sname, sargs).await {
                    Ok((ec, out, err, ms)) => json!({ "ok": ec == 0, "exit_code": ec, "stdout": out.chars().take(1200).collect::<String>(), "stderr": err.chars().take(400).collect::<String>(), "duration_ms": ms }),
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            } else if payload.is_empty() {
                json!({ "ok": false, "error": "empty payload" })
            } else {
                match crate::agi_engine::sandbox_exec(&state, mode, payload).await {
                    Ok((ec, out, err, ms)) => {
                        crate::agi_engine::record_timeline_event(
                            &state,
                            "песочница",
                            &format!("сама запустила {} ({} мс)", mode, ms),
                        ).await;
                        json!({
                            "ok": ec == 0,
                            "exit_code": ec,
                            "stdout": out.chars().take(1200).collect::<String>(),
                            "stderr": err.chars().take(500).collect::<String>(),
                            "duration_ms": ms
                        })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
        }
        "generate_image" => {
            let prompt = args.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
            let is_selfie = args.get("is_selfie").and_then(|v| v.as_bool()).unwrap_or(true);
            let caption = args.get("caption").and_then(|v| v.as_str()).unwrap_or("✨ Лови фото!");
            let cfg_snap = state.config.read().await.clone();
            match crate::nightmare::generate_image(&cfg_snap, prompt, is_selfie).await {
                Ok(img) => {
                    let _ = send_telegram_photo(client, tg_token, chat_id, img, caption).await;
                    state.push_log("info", format!("[Nightmare] Фото сгенерировано и отправлено в Telegram (selfie={})", is_selfie)).await;
                    json!({ "ok": true, "sent_to_telegram": true })
                }
                Err(e) => {
                    state.push_log("error", format!("[Nightmare] Ошибка generate_image: {}", e)).await;
                    json!({ "ok": false, "error": e })
                }
            }
        }
        _ => json!({ "ok": false, "error": "unknown tool" }),
    }
}



/// Parses leaked MiniMax / Qwen XML tool calls (e.g. `<invoke name="web_search"><query>...</query></invoke>`)
/// when an NVIDIA NIM endpoint fails to convert them into structured OpenAI `tool_calls`.
fn parse_xml_tool_calls(raw: &str) -> Vec<(String, Value)> {
    let cleaned = raw
        .replace("]<]minimax[>[", "")
        .replace("<]minimax[>", "")
        .replace("]minimax[", "");
    let mut calls = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = cleaned[cursor..].find("<invoke") {
        let start = cursor + rel;
        let rest = &cleaned[start..];
        let Some(end_inv) = rest.find("</invoke>") else {
            break;
        };
        let block = &rest[..end_inv];
        // Extract name="..."
        if let Some(n_pos) = block.find("name=\"") {
            let after_n = &block[n_pos + 6..];
            if let Some(q_end) = after_n.find('"') {
                let fn_name = after_n[..q_end].trim().to_string();
                let mut args_map = serde_json::Map::new();
                if let Some(body_start) = block.find('>') {
                    let body = &block[body_start + 1..];
                    let mut pcur = 0usize;
                    while let Some(lt) = body[pcur..].find('<') {
                        let tag_abs = pcur + lt;
                        let tag_rest = &body[tag_abs + 1..];
                        if tag_rest.starts_with('/') {
                            pcur = tag_abs + 1;
                            continue;
                        }
                        let Some(gt) = tag_rest.find('>') else {
                            break;
                        };
                        let tag_head = tag_rest[..gt].trim();
                        let tag_name = tag_head.split_whitespace().next().unwrap_or("");
                        // Handle both `<query>val</query>` and `<parameter name="query">val</parameter>`
                        let param_key = if tag_name == "parameter" {
                            if let Some(pn) = tag_head.find("name=\"") {
                                let after_pn = &tag_head[pn + 6..];
                                after_pn.find('"').map(|e| &after_pn[..e]).unwrap_or("query")
                            } else {
                                "query"
                            }
                        } else {
                            tag_name
                        };
                        let close_tag = format!("</{}>", tag_name);
                        let val_start = tag_abs + 1 + gt + 1;
                        if let Some(cl_rel) = body[val_start..].find(&close_tag) {
                            let val_str = body[val_start..val_start + cl_rel].trim().to_string();
                            if !param_key.is_empty() && !val_str.is_empty() {
                                args_map.insert(param_key.to_string(), Value::String(val_str));
                            }
                            pcur = val_start + cl_rel + close_tag.len();
                        } else {
                            pcur = val_start;
                        }
                    }
                }
                if !fn_name.is_empty() {
                    calls.push((fn_name, Value::Object(args_map)));
                }
            }
        }
        cursor = start + end_inv + "</invoke>".len();
    }
    calls
}

/// Strips leaked `<think>...</think>`, `<tool_call>...</tool_call>`, and MiniMax markup tokens from replies.
fn sanitize_model_reply(raw: &str) -> String {
    let mut s = raw
        .replace("]<]minimax[>[", "")
        .replace("<]minimax[>", "")
        .replace("]minimax[", "");
    for tag in ["think", "tool_call"] {
        let open = format!("<{}>", tag);
        let close = format!("</{}>", tag);
        while let Some(a) = s.find(&open) {
            if let Some(b_rel) = s[a..].find(&close) {
                s.replace_range(a..a + b_rel + close.len(), "");
            } else {
                tracing::warn!("[sanitize_model_reply] Stripping unclosed <{}> tag at byte {} of {}", tag, a, s.len());
                s.truncate(a);
                break;
            }
        }
    }
    // v53.218: Strip leaked Python-style raw tool calls like remember_fact({"fact":"..."})
    let s = strip_leaked_tool_calls(&s);
    // v53.171: Deterministic post-filter — strip accidental robotic assistant tails & 1st-person gender slips
    let s = s.trim().to_string();
    fix_sophia_gender_and_robotisms(&s)
}

/// v53.218: Removes leaked raw tool invocations such as `remember_fact({"fact":"..."})`
/// that a 4B model may emit in plain text outside `<tool>...</tool>` tags.
fn strip_leaked_tool_calls(input: &str) -> String {
    const TOOL_NAMES: &[&str] = &[
        "remember_fact", "save_memory", "set_timer", "play_music", "stop_music",
        "set_music_volume", "pc_media_control", "tuya_control", "web_search",
        "get_weather", "check_air_raid_alert", "get_pc_status", "capture_pc_screen",
        "userside_tasks", "generate_image", "run_sandbox", "wake_sophia",
        "set_activity", "set_skin", "set_display", "set_emotion", "led_control",
    ];
    let mut s = input.to_string();
    for name in TOOL_NAMES {
        let pat = format!("{}(", name);
        while let Some(pos) = s.find(&pat) {
            // Ensure word boundary before tool name
            let prev_ok = pos == 0 || !s[..pos].chars().next_back().map(|c| c.is_alphanumeric() || c == '_').unwrap_or(false);
            if !prev_ok {
                break;
            }
            let after_open = pos + pat.len();
            let mut depth: i32 = 1;
            let mut in_str = false;
            let mut esc = false;
            let mut end_pos = s.len();
            for (rel, ch) in s[after_open..].char_indices() {
                if in_str {
                    if esc {
                        esc = false;
                    } else if ch == '\\' {
                        esc = true;
                    } else if ch == '"' {
                        in_str = false;
                    }
                    continue;
                }
                match ch {
                    '"' => in_str = true,
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end_pos = after_open + rel + ch.len_utf8();
                            break;
                        }
                    }
                    _ => {}
                }
            }
            // Also trim optional trailing period/semicolon or surrounding whitespace on the same line
            let mut cut_start = pos;
            while cut_start > 0 && matches!(s.as_bytes()[cut_start - 1], b' ' | b'\t' | b'`') {
                cut_start -= 1;
            }
            let mut cut_end = end_pos;
            while cut_end < s.len() && matches!(s.as_bytes()[cut_end], b' ' | b'\t' | b'`' | b';') {
                cut_end += 1;
            }
            s.replace_range(cut_start..cut_end, "");
        }
    }
    // Collapse excess blank lines left after removal
    while s.contains("\n\n\n") {
        s = s.replace("\n\n\n", "\n\n");
    }
    s
}

/// v53.171: Fixes rare 4B 1st-person masculine verb slips and strips robotic support tails.
fn fix_sophia_gender_and_robotisms(text: &str) -> String {
    let mut s = text.trim().to_string();
    let gender_fixes = [
        ("я проверил ", "я проверила "),
        ("я проверил.", "я проверила."),
        ("я проверил!", "я проверила!"),
        ("Я проверил ", "Я проверила "),
        ("я сделал ", "я сделала "),
        ("я сделал.", "я сделала."),
        ("я сделал!", "я сделала!"),
        ("Я сделал ", "Я сделала "),
        ("я понял ", "я поняла "),
        ("я понял.", "я поняла."),
        ("я понял!", "я поняла!"),
        ("Я понял ", "Я поняла "),
        ("Я понял,", "Я поняла,"),
        ("я нашёл ", "я нашла "),
        ("я нашел ", "я нашла "),
        ("Я нашёл ", "Я нашла "),
        ("я готов ", "я готова "),
        ("я готов!", "я готова!"),
        ("я рад ", "я рада "),
        ("Я рад ", "Я рада "),
    ];
    for (bad, good) in gender_fixes {
        if s.contains(bad) {
            s = s.replace(bad, good);
        }
    }
    let robotic_tails = [
        "Чем ещё я могу помочь?",
        "Чем еще я могу помочь?",
        "Чем ещё могу помочь?",
        "Чем еще могу помочь?",
        "Если нужно что-то ещё — обращайся!",
        "Если нужно что-то еще — обращайся!",
        "Если тебе понадобится помощь, дай знать!",
        "Рада помочь!",
        "Слушаю твои команды.",
    ];
    for tail in robotic_tails {
        if let Some(pos) = s.rfind(tail) {
            let candidate = s[..pos].trim();
            if !candidate.is_empty() {
                s = candidate.to_string();
            }
        }
    }
    s.trim().to_string()
}

/// v53.171: Persona Drift Guard — inspects previous Sophia reply for assistant/gender/wall-of-text drift.
/// Returns a 1-line anchor ONLY when drift actually occurred (0 tokens on normal turns).
fn detect_persona_drift(prev_assistant: &str) -> Option<&'static str> {
    let t = prev_assistant.trim();
    if t.is_empty() {
        return None;
    }
    let low = t.to_lowercase();
    let robot_hits = [
        "как ии", "как искусственный интеллект", "чем ещё могу помочь", "чем еще могу помочь",
        "слушаю команды", "функция работает", "я проверил", "я сделал", "я понял", "я готов",
    ];
    if robot_hits.iter().any(|k| low.contains(k)) {
        return Some("\n[STYLE_ANCHOR] Speak naturally as Sophia: strictly feminine Russian, warm, concise, no assistant clichés.");
    }
    if t.chars().count() > 440 && !t.contains("1.") && !t.contains("•") {
        return Some("\n[STYLE_ANCHOR] Keep this reply concise and lively (1-3 sentences).");
    }
    None
}

async fn call_nvidia_telegram(
    client: &reqwest::Client,
    state: Arc<AppState>,
    tg_token: &str,
    chat_id: i64,
    history: &mut Vec<Value>,
    sys_text: &str,
    cfg: &crate::config::AppConfig,
) -> Result<String, String> {
    let api_key = cfg.nvidia_api_key.trim();
    if api_key.is_empty() {
        return Err("NVIDIA API Key (nvapi-...) не задан в веб-панели".to_string());
    }
    let model = if cfg.nvidia_model.trim().is_empty() {
        "meta/llama-3.3-70b-instruct"
    } else {
        cfg.nvidia_model.trim()
    };

    // Convert Gemini-format history into OpenAI messages
    let mut messages: Vec<Value> = vec![json!({ "role": "system", "content": sys_text })];
    for turn in history.iter() {
        let role = match turn.get("role").and_then(|v| v.as_str()).unwrap_or("user") {
            "model" | "assistant" => "assistant",
            _ => "user",
        };
        let Some(parts) = turn.get("parts").and_then(|v| v.as_array()) else {
            continue;
        };
        let mut has_img = false;
        let mut content_arr: Vec<Value> = Vec::new();
        let mut text_joined = String::new();
        for pt in parts {
            if let Some(txt) = pt.get("text").and_then(|v| v.as_str()) {
                if !text_joined.is_empty() {
                    text_joined.push('\n');
                }
                text_joined.push_str(txt);
                content_arr.push(json!({ "type": "text", "text": txt }));
            } else if let Some(inl) = pt.get("inlineData") {
                let mime = inl.get("mimeType").and_then(|v| v.as_str()).unwrap_or("");
                let data = inl.get("data").and_then(|v| v.as_str()).unwrap_or("");
                if mime.starts_with("image/") && !data.is_empty() {
                    has_img = true;
                    content_arr.push(json!({
                        "type": "image_url",
                        "image_url": { "url": format!("data:{};base64,{}", mime, data) }
                    }));
                }
            }
        }
        if has_img {
            messages.push(json!({ "role": role, "content": content_arr }));
        } else if !text_joined.is_empty() {
            messages.push(json!({ "role": role, "content": text_joined }));
        }
    }

    let oa_tools = json!([
        { "type": "function", "function": { "name": "set_display", "description": "Control AiKoder S3 LCD brightness (0-100) or night mode.", "parameters": { "type": "object", "properties": { "brightness": { "type": "integer" }, "night_mode": { "type": "boolean" } } } } },
        { "type": "function", "function": { "name": "set_skin", "description": "Switch Sophia visual skin and selfie appearance (e.g. default, milena).", "parameters": { "type": "object", "properties": { "skin": { "type": "string" } }, "required": ["skin"] } } },
        { "type": "function", "function": { "name": "set_activity", "description": "Set Sophia virtual apartment activity (auto, off, desk_work, reading, coffee, cooking, gaming, relax_sofa, balcony, tinkering, workout, sleeping).", "parameters": { "type": "object", "properties": { "activity": { "type": "string" } }, "required": ["activity"] } } },
        { "type": "function", "function": { "name": "play_music", "description": "Search and play music on the Windows PC speakers.", "parameters": { "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] } } },
        { "type": "function", "function": { "name": "stop_music", "description": "Stop music playback.", "parameters": { "type": "object", "properties": {} } } },
        { "type": "function", "function": { "name": "set_music_volume", "description": "Set or adjust music volume immediately on the active output (phone, PC, or ESP32). Pass volume (0-100) OR relative delta (e.g. -15 or +15).", "parameters": { "type": "object", "properties": { "volume": { "type": "integer" }, "delta": { "type": "integer" } } } } },
        { "type": "function", "function": { "name": "wake_sophia", "description": "Wake Sophia on AiKoder S3 LCD right now (pauses music and opens the microphone for voice chat).", "parameters": { "type": "object", "properties": {} } } },
        { "type": "function", "function": { "name": "web_search", "description": "Search the live internet for news, weather, prices, exchange rates, or any current info.", "parameters": { "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] } } },
        { "type": "function", "function": { "name": "fetch_webpage", "description": "Open any URL (including JS/SPA sites via Inbrowse) and read its clean Markdown content.", "parameters": { "type": "object", "properties": { "url": { "type": "string" } }, "required": ["url"] } } },
        { "type": "function", "function": { "name": "browser_screenshot", "description": "Render any webpage via Inbrowse headless browser and send its screenshot directly to Telegram.", "parameters": { "type": "object", "properties": { "url": { "type": "string" } }, "required": ["url"] } } },
        { "type": "function", "function": { "name": "browser_eval", "description": "Run JavaScript on a live webpage via Inbrowse V8 engine to extract dynamic data.", "parameters": { "type": "object", "properties": { "url": { "type": "string" }, "js": { "type": "string" } }, "required": ["url", "js"] } } },
        { "type": "function", "function": { "name": "check_air_raid_alert", "description": "Check live Ukrainian air raid alert status.", "parameters": { "type": "object", "properties": {} } } },
        { "type": "function", "function": { "name": "set_timer", "description": "Set countdown timer.", "parameters": { "type": "object", "properties": { "seconds": { "type": "integer" }, "label": { "type": "string" } }, "required": ["seconds", "label"] } } },
        { "type": "function", "function": { "name": "remember_fact", "description": "Save a fact to long-term memory.", "parameters": { "type": "object", "properties": { "fact": { "type": "string" } }, "required": ["fact"] } } },
        { "type": "function", "function": { "name": "forget_fact", "description": "Delete matching memory fact.", "parameters": { "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] } } },
        { "type": "function", "function": { "name": "get_pc_status", "description": "Get Windows PC CPU and RAM status.", "parameters": { "type": "object", "properties": {} } } },
        { "type": "function", "function": { "name": "pc_media_control", "description": "Control Windows PC volume/media.", "parameters": { "type": "object", "properties": { "action": { "type": "string", "enum": ["vol_up","vol_down","mute","play_pause","next","prev","stop"] } }, "required": ["action"] } } },
        { "type": "function", "function": { "name": "open_on_pc", "description": "Open URL or app on Windows PC.", "parameters": { "type": "object", "properties": { "target": { "type": "string" } }, "required": ["target"] } } },
        { "type": "function", "function": { "name": "tuya_control", "description": "Control Smart Life / Tuya smart home devices. Room light / chandelier is device 'лента' — use device='лента' whenever user asks to turn on/off light, chandelier, or strip.", "parameters": { "type": "object", "properties": { "device": { "type": "string" }, "action": { "type": "string", "enum": ["on", "off", "status"] } }, "required": ["device", "action"] } } },
        { "type": "function", "function": { "name": "userside_tasks", "description": "Read, create, or manage UserSide ERP work tasks (заявки): list open tasks, create/add a new task (type_filter, customer/address, description/phone, optional date_do, assignee), mark task done/work/hold, or add comment.", "parameters": { "type": "object", "properties": { "action": { "type": "string", "enum": ["list", "add", "done", "work", "hold", "comment"] }, "type_filter": { "type": "string" }, "task_id": { "type": "integer" }, "customer": { "type": "string" }, "description": { "type": "string" }, "date_do": { "type": "string" }, "assignee": { "type": "string" }, "comment": { "type": "string" } }, "required": ["action"] } } },
        { "type": "function", "function": { "name": "capture_pc_screen", "description": "Capture Windows monitor screenshot and send it to Telegram.", "parameters": { "type": "object", "properties": {} } } },
        { "type": "function", "function": { "name": "generate_image", "description": "Generate a new selfie of Sophia or any custom image on the user's Android phone via Nightmare Mobile API and send it straight to Telegram. Write prompt in English.", "parameters": { "type": "object", "properties": { "prompt": { "type": "string", "description": "Detailed English prompt describing the scene, outfit, lighting, or image subject" }, "is_selfie": { "type": "boolean", "description": "true if generating a selfie/photo of Sophia, false for any other picture" }, "caption": { "type": "string", "description": "Short warm Russian caption for the Telegram photo" } }, "required": ["prompt", "is_selfie"] } } }
    ]);

    let url = "https://integrate.api.nvidia.com/v1/chat/completions";
    let mut use_tools = true;

    for round in 0..7 {
        let mut body = json!({
            "model": model,
            "messages": messages,
            "temperature": state.living_core.read().await.llm_temperature(false),
            "max_tokens": 2048
        });
        // On final round (round == 6), omit tools so the model MUST produce the final text answer
        if use_tools && round < 6 {
            body["tools"] = oa_tools.clone();
            body["tool_choice"] = json!("auto");
        }

        let llm_client = state.http_ext.clone();
        let resp = match llm_client.post(url).bearer_auth(api_key).json(&body).send().await {
            Ok(r) => r,
            Err(first_err) => {
                warn!("NVIDIA TG request failed ({}), retrying direct (no_proxy)...", format_llm_net_err("NVIDIA", &first_err));
                let direct_client = state.http_lan.clone();
                direct_client
                    .post(url)
                    .bearer_auth(api_key)
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| format_llm_net_err("NVIDIA API ошибка сети", &e))?
            }
        };

        let status = resp.status();
        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("NVIDIA API ошибка JSON ({}): {}", status, e))?;

        if !status.is_success() {
            // If model rejects tool calling (400/422), retry cleanly without tools
            if use_tools && (status.as_u16() == 400 || status.as_u16() == 422) {
                warn!("NVIDIA model {} rejected tools ({}), retrying without tools", model, status);
                use_tools = false;
                continue;
            }
            let msg = val
                .pointer("/error/message")
                .or_else(|| val.get("detail"))
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown error");
            return Err(format!("NVIDIA API ({}): {}", status.as_u16(), msg));
        }

        let Some(choice_msg) = val.pointer("/choices/0/message") else {
            return Err("Пустой ответ от NVIDIA Build".to_string());
        };

        if let Some(tcalls) = choice_msg.get("tool_calls").and_then(|v| v.as_array()) {
            if !tcalls.is_empty() {
                messages.push(choice_msg.clone());
                for tc in tcalls {
                    let call_id = tc.get("id").and_then(|v| v.as_str()).unwrap_or("call_1");
                    let name = tc.pointer("/function/name").and_then(|v| v.as_str()).unwrap_or("");
                    let args_str = tc.pointer("/function/arguments").and_then(|v| v.as_str()).unwrap_or("{}");
                    let args: Value = serde_json::from_str(args_str).unwrap_or_else(|_| json!({}));
                    info!("Telegram (NVIDIA) tool call: {}({})", name, args);
                    let res = exec_tg_tool(client, state.clone(), tg_token, chat_id, name, &args).await;
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": call_id,
                        "name": name,
                        "content": res.to_string()
                    }));
                }
                continue;
            }
        }

        let raw_content = choice_msg
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        // Fallback: if MiniMax/Qwen leaked raw XML `<invoke name="...">` tool calls into content, execute them!
        if round < 6 && raw_content.contains("<invoke") {
            let xml_calls = parse_xml_tool_calls(&raw_content);
            if !xml_calls.is_empty() {
                messages.push(json!({ "role": "assistant", "content": raw_content }));
                let mut results_txt = String::from("Результаты выполнения инструментов:
");
                for (name, args) in xml_calls {
                    info!("Telegram (NVIDIA XML fallback) tool call: {}({})", name, args);
                    let res = exec_tg_tool(client, state.clone(), tg_token, chat_id, &name, &args).await;
                    results_txt.push_str(&format!("- {}: {}
", name, res));
                }
                results_txt.push_str("
Ответь пользователю обычным текстом без XML-тегов и tool_call.");
                messages.push(json!({ "role": "user", "content": results_txt }));
                continue;
            }
        }

        let mut reply = sanitize_model_reply(&raw_content);
        if reply.is_empty() {
            if let Some(rc) = choice_msg.get("reasoning_content").and_then(|v| v.as_str()) {
                reply = sanitize_model_reply(rc);
            }
        }

        if !reply.is_empty() {
            history.push(json!({
                "role": "model",
                "parts": [{ "text": reply }]
            }));
            return Ok(reply);
        }
        return Ok("Готово.".to_string());
    }

    Ok("Готово.".to_string())
}

fn parse_gallery_tool_calls(text: &str) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    // 1. <tool name="play_music">{"query":"..."}</tool>
    let mut rest = text;
    while let Some(pos) = rest.find("<tool") {
        let after = &rest[pos + 5..];
        let Some(gt) = after.find('>') else { break };
        let header = &after[..gt];
        let body_and_more = &after[gt + 1..];
        let is_self_closing = header.trim_end().ends_with('/');
        let (body, next_rest) = if is_self_closing {
            ("{}", body_and_more)
        } else if let Some(end_tag) = body_and_more.find("</tool>") {
            (body_and_more[..end_tag].trim(), &body_and_more[end_tag + 7..])
        } else {
            // v53.170: Self-healing recovery for truncated trailing <tool> without closing </tool>
            (body_and_more.trim(), "")
        };
        let mut name = String::new();
        if let Some(np) = header.find("name=") {
            let v = &header[np + 5..].trim_start();
            let q = v.chars().next().unwrap_or('"');
            if q == '"' || q == '\'' {
                if let Some(endq) = v[1..].find(q) {
                    name = v[1..1 + endq].trim().to_string();
                }
            }
        }
        if !name.is_empty() {
            let repaired = crate::tool_runtime::repair_and_parse_tool_args(body);
            let args = crate::tool_runtime::normalize_tool_args(&name, repaired);
            out.push((name, args));
        }
        rest = next_rest;
    }
    if !out.is_empty() {
        return out;
    }
    // 2. Fallback: <invoke name="..."> XML format
    if text.contains("<invoke") {
        let xml = parse_xml_tool_calls(text);
        if !xml.is_empty() {
            return xml;
        }
    }
    out
}

/// Extract 2-frame horizontal visual strip (JPEG) + audio track (OGG/Opus) from MP4 video/video_note via CPU ffmpeg.
async fn extract_video_nonverbal(ffmpeg_path: &str, mp4_bytes: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let bin = if ffmpeg_path.trim().is_empty() { "ffmpeg" } else { ffmpeg_path.trim() };
    let uid = format!(
        "cg_vid_{}_{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );
    let tmp = std::env::temp_dir();
    let in_path = tmp.join(format!("{}.mp4", uid));
    let jpg_path = tmp.join(format!("{}.jpg", uid));
    let ogg_path = tmp.join(format!("{}.ogg", uid));

    if tokio::fs::write(&in_path, mp4_bytes).await.is_err() {
        return (None, None);
    }

    let in_s = in_path.to_string_lossy().to_string();
    let jpg_s = jpg_path.to_string_lossy().to_string();
    let ogg_s = ogg_path.to_string_lossy().to_string();

    // 1. Try 2-frame horizontal strip (early + mid frame) for facial expression / non-verbal cues
    let mut cmd_v = tokio::process::Command::new(bin);
    cmd_v.args([
        "-hide_banner", "-loglevel", "error", "-y",
        "-i", &in_s,
        "-vf", "select='eq(n,6)+eq(n,36)',scale=420:-1,tile=2x1",
        "-vsync", "vfr",
        "-frames:v", "1",
        "-q:v", "4",
        &jpg_s,
    ]);
    #[cfg(windows)]
    {
        cmd_v.creation_flags(0x08000000);
    }
    let _ = cmd_v.output().await;

    let mut jpg_bytes = tokio::fs::read(&jpg_path).await.ok().filter(|b| b.len() > 500);
    if jpg_bytes.is_none() {
        // Fallback: single frame at 0.3s for very short clips
        let mut cmd_v2 = tokio::process::Command::new(bin);
        cmd_v2.args([
            "-hide_banner", "-loglevel", "error", "-y",
            "-ss", "00:00:00.3",
            "-i", &in_s,
            "-vf", "scale=480:-1",
            "-frames:v", "1",
            "-q:v", "4",
            &jpg_s,
        ]);
        #[cfg(windows)]
        {
            cmd_v2.creation_flags(0x08000000);
        }
        let _ = cmd_v2.output().await;
        jpg_bytes = tokio::fs::read(&jpg_path).await.ok().filter(|b| b.len() > 500);
    }

    // 2. Extract audio track to OGG/Opus (feeds seamlessly into existing voice STT/multimodal pipeline)
    let mut cmd_a = tokio::process::Command::new(bin);
    cmd_a.args([
        "-hide_banner", "-loglevel", "error", "-y",
        "-i", &in_s,
        "-vn", "-c:a", "libopus", "-b:a", "32k", "-ac", "1",
        &ogg_s,
    ]);
    #[cfg(windows)]
    {
        cmd_a.creation_flags(0x08000000);
    }
    let _ = cmd_a.output().await;
    let ogg_bytes = tokio::fs::read(&ogg_path).await.ok().filter(|b| b.len() > 200);

    let _ = tokio::fs::remove_file(&in_path).await;
    let _ = tokio::fs::remove_file(&jpg_path).await;
    let _ = tokio::fs::remove_file(&ogg_path).await;

    (jpg_bytes, ogg_bytes)
}

async fn convert_ogg_to_wav16k(ffmpeg_path: &str, ogg_bytes: &[u8]) -> Result<Vec<u8>, String> {
    // On Android (no ffmpeg binary), use native MediaExtractor+MediaCodec decoder on :8770/v1/audio/decode
    #[cfg(target_os = "android")]
    {
        let _ = ffmpeg_path;
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let resp = client
            .post("http://127.0.0.1:8770/v1/audio/decode")
            .header("Content-Type", "audio/ogg")
            .body(ogg_bytes.to_vec())
            .send()
            .await
            .map_err(|e| format!("Android audio/decode error: {}", e))?;
        if !resp.status().is_success() {
            return Err(format!("Android audio/decode HTTP {}", resp.status()));
        }
        let wav = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
        if wav.len() < 44 {
            return Err("Android audio/decode returned empty WAV".to_string());
        }
        return Ok(wav);
    }

    #[cfg(not(target_os = "android"))]
    {
    use tokio::io::AsyncWriteExt;
    let bin = if ffmpeg_path.trim().is_empty() { "ffmpeg" } else { ffmpeg_path.trim() };
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i", "pipe:0", "-ar", "16000", "-ac", "1", "-f", "wav", "pipe:1"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("ffmpeg spawn error: {}", e))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(ogg_bytes).await;
    }
    let out = child.wait_with_output().await.map_err(|e| format!("ffmpeg wait error: {}", e))?;
    if !out.status.success() || out.stdout.len() < 44 {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("ffmpeg failed: {}", err.trim()));
    }
    Ok(out.stdout)
    }
}

/// Deterministic cross-layer memory deduplicator (<1ms, zero LLM cost).
/// Removes exact and high-overlap (>=75% significant word overlap) duplicate fact lines across
/// memory / vault / LivingCore / SleepMemRL / PGMem while preserving section headers and metadata.
#[allow(dead_code)]
// v53.255: Gallery Context Packer, Intent/Memory/Tool Router & System-1 Fast-Path moved to src/gallery_router.rs
pub(crate) use crate::gallery_router::*;
#[allow(unused_imports)]
pub use crate::gallery_router::{classify_system1_intent, try_system1_fast_path, System1Intent};

/// v53.170: Guarded tool executor combining Read-Only TTL Cache, Mutating Idempotency (15s),
/// and per-tool Circuit Breaker (opens 60s after 3 failures in 120s).
async fn exec_tg_tool_guarded(
    client: &reqwest::Client,
    state: Arc<AppState>,
    tg_token: &str,
    chat_id: i64,
    name: &str,
    args: &Value,
) -> Value {
    if let Some(cached) = state.tool_runtime.write().await.get_cached(name, args) {
        info!("[ToolRuntime] Cache HIT for {} (0ms)", name);
        return cached;
    }

    if let Some(wait_s) = state.tool_runtime.write().await.circuit_open_secs(name) {
        warn!("[ToolRuntime] Circuit OPEN for {} ({}s left)", name, wait_s);
        return json!({
            "ok": false,
            "circuit_open": true,
            "error": format!("Сервис {} временно недоступен (пауза {}с после серии ошибок)", name, wait_s)
        });
    }

    if state.tool_runtime.write().await.check_and_mark_mutation(name, args) {
        info!("[ToolRuntime] Idempotency guard skipped duplicate {} within 15s", name);
        return json!({ "ok": true, "deduplicated": true, "note": "Уже выполнено только что" });
    }

    let res = exec_tg_tool(client, state.clone(), tg_token, chat_id, name, args).await;
    let failed = crate::tool_runtime::tool_result_indicates_failure(&res);
    {
        let mut rt = state.tool_runtime.write().await;
        rt.record_outcome(name, failed);
        if !failed {
            rt.put_cached(name, args, res.clone());
        }
    }
    res
}

async fn call_gallery_local_telegram(
    client: &reqwest::Client,
    state: Arc<AppState>,
    tg_token: &str,
    chat_id: i64,
    history: &mut Vec<Value>,
    static_sys: &str,
    dynamic_ctx: &str,
    mem_tier: u8,
    cfg: &crate::config::AppConfig,
) -> Result<String, String> {
    let raw_url = cfg.gallery_llm_url.trim().trim_end_matches('/');
    let base = if raw_url.is_empty() {
        "http://192.168.1.174:8770".to_string()
    } else if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
        raw_url.to_string()
    } else {
        format!("http://{}", raw_url)
    };
    let model = if cfg.gallery_llm_model.trim().is_empty() {
        "default"
    } else {
        cfg.gallery_llm_model.trim()
    };

    // Auto-inject live 7-day Open-Meteo forecast whenever Sasha asks about weather/forecast (so 4B model never hallucinates tomorrow's weather)
    let turn_t0 = std::time::Instant::now();
    let latest_user_txt = history
        .last()
        .and_then(|t| t.get("parts"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|pt| pt.get("text").and_then(|v| v.as_str()))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let latest_low = latest_user_txt.to_lowercase();

    // v53.169: System-1 Zero-LLM Fast-Path (<5ms) for unambiguous commands
    if let Some(fast_reply) = try_system1_fast_path(&state, cfg, &latest_user_txt).await {
        history.push(json!({
            "role": "model",
            "parts": [{ "text": fast_reply }]
        }));
        state.push_telemetry(crate::state::TurnTelemetry {
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            source: "fast_path".to_string(),
            stt_ms: 0,
            llm_ms: 0,
            tts_ms: 0,
            total_ms: turn_t0.elapsed().as_millis() as u64,
            mem_tier: 0,
            tools_count: 1,
            reset_session: false,
        }).await;
        return Ok(fast_reply);
    }
    let weather_kw = ["погод", "прогноз", "дожд", "снег", "мороз", "градус", "температур", "зонт"];
    let weather_inject = if weather_kw.iter().any(|k| latest_low.contains(k)) {
        let ws = state.weather.read().await.clone();
        match crate::weather::fetch_forecast_text("", &ws.city, ws.lat, ws.lon).await {
            Ok(fc) => format!(
                "\n\n[LIVE OPEN-METEO FORECAST — USE THESE EXACT NUMBERS, DO NOT CALL get_weather AGAIN]\n{}",
                fc
            ),
            Err(_) => String::new(),
        }
    } else {
        String::new()
    };

    // 100% static KV-cache prefix: Russian persona + compact English rules/tool format
    let gallery_sys = format!(
        "{}\n\n[STYLE]\nReply strictly in natural Russian (1st-person feminine: я поняла, сделала, рада; address Sasha in masculine). Never attribute your own activity to Sasha. Never repeat pet names, filler, or status/apartment details across adjacent turns. Have your own opinion; answer Sasha's latest message directly.\n\n[TOOLS]\nOnly when an action is needed and listed in [EXTRA TOOLS], emit <tool name=\"NAME\">{{\"key\":\"val\"}}</tool>. Never output raw tool names or JSON in plain text.",
        static_sys
    );
    let (filtered_tools, active_tools_count) = select_gallery_tools(&latest_low);

    // v53.179: 16-message block-aligned KV window (sweet spot for 4B Gemma: fast cache reuse without repetition collapse)
    let mut messages: Vec<Value> = vec![json!({ "role": "system", "content": gallery_sys })];
    let start_idx = compute_block_window_start(history.len());
    let window_block = start_idx / 16;
    let rolled_summary = if start_idx > 0 {
        build_rolled_history_summary(&history[start_idx.saturating_sub(16)..start_idx])
    } else {
        String::new()
    };
    let total_slice = history.len().saturating_sub(start_idx);
    let mut manual_thinking = false;
    let mut has_media = false;

    for (rel_idx, turn) in history[start_idx..].iter().enumerate() {
        let is_last = rel_idx + 1 == total_slice;
        let role = match turn.get("role").and_then(|v| v.as_str()).unwrap_or("user") {
            "model" | "assistant" => "assistant",
            _ => "user",
        };
        let Some(parts) = turn.get("parts").and_then(|v| v.as_array()) else {
            continue;
        };

        let mut text_joined = String::new();
        let mut content_arr: Vec<Value> = Vec::new();
        for pt in parts {
            if let Some(txt) = pt.get("text").and_then(|v| v.as_str()) {
                let mut clean_t = txt;
                if is_last && clean_t.starts_with("[THINK_MODE]") {
                    manual_thinking = true;
                    clean_t = clean_t.trim_start_matches("[THINK_MODE]").trim();
                }
                if !clean_t.is_empty() {
                    if !text_joined.is_empty() {
                        text_joined.push('\n');
                    }
                    text_joined.push_str(clean_t);
                }
            } else if is_last {
                if let Some(inline) = pt.get("inlineData") {
                    let mime = inline.get("mimeType").and_then(|v| v.as_str()).unwrap_or("");
                    let data = inline.get("data").and_then(|v| v.as_str()).unwrap_or("");
                    if !data.is_empty() && mime.starts_with("image/") {
                        has_media = true;
                        content_arr.push(json!({
                            "type": "image_url",
                            "image_url": { "url": format!("data:{};base64,{}", mime, data) }
                        }));
                    } else if !data.is_empty() && mime.starts_with("audio/") {
                        if let Ok(raw_bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                            let wav_opt = if mime.contains("wav") {
                                Ok(raw_bytes)
                            } else {
                                convert_ogg_to_wav16k(&cfg.ffmpeg_path, &raw_bytes).await
                            };
                            match wav_opt {
                                Ok(wav_bytes) => {
                                    has_media = true;
                                    let wav_b64 = base64::engine::general_purpose::STANDARD.encode(&wav_bytes);
                                    content_arr.push(json!({
                                        "type": "input_audio",
                                        "input_audio": { "data": wav_b64, "format": "wav" }
                                    }));
                                }
                                Err(e) => {
                                    warn!("[Gallery GPU] OGG->WAV convert failed: {}", e);
                                    if text_joined.is_empty() {
                                        text_joined.push_str("[Не удалось декодировать голосовое сообщение — скажи Саше коротко, что не расслышала голосовое.]");
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if is_last && !content_arr.is_empty() {
            let final_txt = if text_joined.trim().is_empty() {
                "Послушай или посмотри и ответь пользователю естественно, по-русски.".to_string()
            } else {
                text_joined
            };
            content_arr.push(json!({ "type": "text", "text": final_txt }));
            messages.push(json!({ "role": role, "content": content_arr }));
        } else if !text_joined.trim().is_empty() {
            let final_content = if role == "assistant" && !is_last {
                compact_history_assistant_turn(&text_joined)
            } else {
                text_joined
            };
            messages.push(json!({ "role": role, "content": final_content }));
        }
    }

    let (turn_intent, focus_hint) = classify_turn_intent(&latest_user_txt, active_tools_count);
    let auto_thinking = !manual_thinking && should_auto_think(&latest_low, turn_intent, active_tools_count);
    let enable_thinking = manual_thinking || auto_thinking;
    let thinking_budget: u32 = if manual_thinking {
        1024
    } else if auto_thinking {
        320
    } else {
        0
    };
    let thinking_note = if manual_thinking {
        "\n\n[DEEP_THINK] Reason step by step and give a thoughtful, substantive reply."
    } else {
        ""
    };
    let prev_assistant_txt = history
        .iter()
        .rev()
        .skip(1)
        .find(|t| matches!(t.get("role").and_then(|v| v.as_str()), Some("model" | "assistant")))
        .and_then(|t| t.get("parts"))
        .and_then(|p| p.as_array())
        .map(|arr| arr.iter().filter_map(|pt| pt.get("text").and_then(|v| v.as_str())).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let prev_user_txt = history
        .iter()
        .rev()
        .skip(1)
        .find(|t| matches!(t.get("role").and_then(|v| v.as_str()), Some("user")))
        .and_then(|t| t.get("parts"))
        .and_then(|p| p.as_array())
        .map(|arr| arr.iter().filter_map(|pt| pt.get("text").and_then(|v| v.as_str())).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let drift_anchor = detect_persona_drift(&prev_assistant_txt).unwrap_or("");
    let gallery_ctx_for_pack = cfg.effective_gallery_max_context();
    let (clean_dynamic, dropped_ctx_lines) = crate::gallery_router::pack_gallery_context_for_ctx(
        dynamic_ctx,
        &latest_user_txt,
        &prev_user_txt,
        mem_tier,
        gallery_ctx_for_pack,
    );
    let focus_note = if focus_hint.is_empty() {
        String::new()
    } else {
        format!("\n[FOCUS]: {}", focus_hint)
    };
    info!(
        "[ContextPacker] tier={} intent={:?} raw={}ch -> packed={}ch (dropped {} lines)",
        mem_tier,
        turn_intent,
        dynamic_ctx.chars().count(),
        clean_dynamic.chars().count(),
        dropped_ctx_lines
    );
    let has_extra_ctx = !rolled_summary.is_empty()
        || !drift_anchor.is_empty()
        || !weather_inject.is_empty()
        || !thinking_note.is_empty()
        || !focus_note.is_empty()
        || !filtered_tools.is_empty();
    let dynamic_multiline = clean_dynamic.trim().contains('\n') || clean_dynamic.chars().count() > 140;
    let turn_prefix = if !has_extra_ctx && !dynamic_multiline {
        format!("[{}]\n", clean_dynamic.trim())
    } else {
        let tools_sep = if filtered_tools.is_empty() { "" } else { "\n" };
        format!(
            "[CTX]\n{}{}{}{}{}{}{}{}\n\n[SASHA]:\n",
            clean_dynamic.trim(),
            rolled_summary,
            drift_anchor,
            weather_inject,
            thinking_note,
            focus_note,
            tools_sep,
            filtered_tools
        )
    };
    if let Some(last_m) = messages.last_mut() {
        if last_m.get("role").and_then(|v| v.as_str()) == Some("user") {
            if let Some(s) = last_m.get("content").and_then(|v| v.as_str()) {
                last_m["content"] = json!(format!("{}{}", turn_prefix, s));
            } else if let Some(arr) = last_m.get_mut("content").and_then(|v| v.as_array_mut()) {
                for item in arr.iter_mut() {
                    if item.get("type").and_then(|v| v.as_str()) == Some("text") {
                        if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                            item["text"] = json!(format!("{}{}", turn_prefix, t));
                        }
                        break;
                    }
                }
            }
        }
    }

    let truncate_chars = |txt: &str, max_c: usize| -> String {
        if txt.chars().count() <= max_c {
            txt.to_string()
        } else {
            let cut: String = txt.chars().take(max_c).collect();
            format!("{}…", cut)
        }
    };

    let compact_gallery_messages = |msgs: &mut Vec<Value>, budget_chars: usize, allow_trim_sys: bool| {
        // NEVER truncate system prompt in normal mode; only trim it as an emergency fallback on Context Overflow
        // while ALWAYS preserving the [ИНСТРУМЕНТЫ] block intact.
        if allow_trim_sys {
            let sys_cap = (budget_chars / 2).max(2600).min(6600);
            if let Some(sys_m) = msgs.first_mut() {
                if let Some(stxt) = sys_m.get("content").and_then(|v| v.as_str()) {
                    if stxt.chars().count() > sys_cap {
                        if let Some(tools_idx) = stxt.find("\n\n[TOOLS]").or_else(|| stxt.find("\n\n[ИНСТРУМЕНТЫ]")) {
                            let head = &stxt[..tools_idx];
                            let tools_block = &stxt[tools_idx..];
                            let tools_len = tools_block.chars().count();
                            let head_cap = sys_cap.saturating_sub(tools_len).max(1200);
                            let cut_head: String = head.chars().take(head_cap).collect();
                            sys_m["content"] = json!(format!("{}…{}", cut_head, tools_block));
                        } else {
                            let cut: String = stxt.chars().take(sys_cap).collect();
                            sys_m["content"] = json!(format!("{}…", cut));
                        }
                    }
                }
            }
        }
        // First cap individual non-system history turns (except the latest turn)
        let n = msgs.len();
        for i in 1..n {
            let is_last_msg = i + 1 == n;
            let cap = if is_last_msg { 9500 } else { 750 };
            if let Some(txt) = msgs[i].get("content").and_then(|v| v.as_str()) {
                if txt.chars().count() > cap {
                    let cut: String = txt.chars().take(cap).collect();
                    msgs[i]["content"] = json!(format!("{}…", cut));
                }
            }
        }
        // Drop oldest middle turns while total text length exceeds budget_chars
        let total_chars = |ms: &[Value]| -> usize {
            ms.iter().map(|m| {
                if let Some(t) = m.get("content").and_then(|v| v.as_str()) {
                    t.chars().count()
                } else if let Some(arr) = m.get("content").and_then(|v| v.as_array()) {
                    arr.iter().filter_map(|p| p.get("text").and_then(|v| v.as_str())).map(|t| t.chars().count()).sum()
                } else {
                    0
                }
            }).sum()
        };
        while msgs.len() > 2 && total_chars(msgs) > budget_chars {
            msgs.remove(1);
        }
        // If still over budget (e.g. huge last tool result), trim the last text message
        if total_chars(msgs) > budget_chars {
            let sys_len = msgs.first().and_then(|m| m.get("content").and_then(|v| v.as_str())).map(|t| t.chars().count()).unwrap_or(0);
            if let Some(last) = msgs.last_mut() {
                if let Some(txt) = last.get("content").and_then(|v| v.as_str()) {
                    let avail = budget_chars.saturating_sub(sys_len).max(600);
                    if txt.chars().count() > avail {
                        last["content"] = json!(trim_last_message_preserving_user(txt, avail));
                    }
                }
            }
        }
    };

    let url = format!("{}/v1/chat/completions", base);
    // Reset Gallery KV-cache automatically after >= 25 min gap or time-of-day shift so night prompts never bleed into morning!
    let now_local_sess = chrono::Local::now();
    let tod_bucket = match chrono::Timelike::hour(&now_local_sess) {
        6..=11 => "morning",
        12..=17 => "day",
        18..=22 => "evening",
        _ => "night",
    };
    let dynamic_session_id = format!("tg_{}_{}_{}_b{}", chat_id, now_local_sess.format("%Y%m%d"), tod_bucket, window_block);
    let idle_gap_secs = {
        let lc = state.living_core.read().await;
        if lc.last_user_msg_unix > 0 {
            (chrono::Utc::now().timestamp() - lc.last_user_msg_unix).max(0)
        } else {
            0
        }
    };
    let mut force_reset_session = idle_gap_secs >= 90 * 60;
    let mut did_repeat_retry = false;
    let mut did_generate_image = false;
    let mut did_music_action = false;
    let mut llm_ms_accum: u64 = 0;
    let mut tools_executed: usize = 0;
    let mut any_reset = false;
    let mut turn_executed_keys: std::collections::HashSet<String> = std::collections::HashSet::new();

    // v53.170: Speculative read-only tool pre-warm (PASTE / speculative-tools style)
    let spec_preds = crate::tool_runtime::predict_speculative_tools(&latest_low);
    for (spec_name, spec_args) in spec_preds {
        let already_hot = {
            let mut rt = state.tool_runtime.write().await;
            rt.get_cached(&spec_name, &spec_args).is_some() || rt.circuit_open_secs(&spec_name).is_some()
        };
        if !already_hot {
            let st_sp = state.clone();
            let cli_sp = client.clone();
            let tok_sp = tg_token.to_string();
            tokio::spawn(async move {
                let res = exec_tg_tool(&cli_sp, st_sp.clone(), &tok_sp, chat_id, &spec_name, &spec_args).await;
                if !crate::tool_runtime::tool_result_indicates_failure(&res) {
                    st_sp.tool_runtime.write().await.put_cached(&spec_name, &spec_args, res);
                    info!("[ToolRuntime] Speculative pre-warm READY: {}", spec_name);
                }
            });
        }
    }

    // v53.175: Free phone GPU immediately if a preemptable background job is currently running
    state.preempt_bg_gallery_if_needed().await;

    let (gallery_ctx, gallery_retry_ctx, gallery_act) = {
        let c = state.config.read().await;
        (
            c.effective_gallery_max_context(),
            c.effective_gallery_retry_context(),
            c.effective_gallery_activation(),
        )
    };
    let gallery_char_budget = if gallery_ctx <= 4096 {
        4200
    } else {
        ((gallery_ctx as usize) * 5 / 4).clamp(5500, 24000)
    };

    for round in 0..4 {
        // Keep total input inside configured gallery_max_context window without trimming system prompt
        compact_gallery_messages(&mut messages, gallery_char_budget, false);

        // v53.189: Live Telegram SSE streaming disabled by user preference (clean whole-message delivery)
        let can_stream_tg = false;
        let mut streamed_msg_id: Option<i64> = None;
        let mut raw_content = String::new();
        let mut thought_str = String::new();
        let mut got_response = false;

        for ctx_try in 0..2 {
            let req_ctx_tokens = if ctx_try == 0 { gallery_ctx } else { gallery_retry_ctx };
            // v53.260: Intent-aware dynamic sampling aligned with Gemma 4 baseline (0.90..1.00, top_p=0.95, top_k=64).
            // Casual/Support keep 0.90..1.00 + max_tokens=2048; tools/facts/tech use tighter temperature.
            let base_temp = state.living_core.read().await.llm_temperature(enable_thinking);
            let (gemma_temp, gemma_top_p, gemma_top_k) = gemma_sampling_params(
                turn_intent,
                active_tools_count,
                round,
                enable_thinking,
                did_repeat_retry,
                base_temp,
            );
            let mut body = json!({
                "model": model,
                "messages": messages,
                "temperature": gemma_temp,
                "top_p": gemma_top_p,
                "top_k": gemma_top_k,
                "max_tokens": 2048,
                "max_context_tokens": req_ctx_tokens,
                "stream": can_stream_tg,
                "enable_thinking": enable_thinking,
                "thinking_budget": thinking_budget
            });
            if let Some(act) = gallery_act {
                body["activation"] = json!(act);
            }
            // v53.217: Auto-thinking does NOT force reset_session (keeps KV-cache warm); manual /think still resets.
            let need_reset = ctx_try > 0
                || (did_repeat_retry && force_reset_session)
                || (round == 0 && (force_reset_session || has_media || manual_thinking));
            body["session_id"] = json!(dynamic_session_id.clone());
            if need_reset {
                body["reset_session"] = json!(true);
            }

            info!("[Gallery GPU] POST {} (model={}, round={}, turns={}, tools={}, intent={:?}, temp={:.2}, top_p={:.2}, top_k={}, think={}({}), mem_tier={}, block={}, static_chars={}, stream={}, reset={}, try={})", url, model, round, messages.len(), active_tools_count, turn_intent, gemma_temp, gemma_top_p, gemma_top_k, enable_thinking, thinking_budget, mem_tier, window_block, gallery_sys.chars().count(), can_stream_tg, need_reset, ctx_try + 1);
            if need_reset {
                any_reset = true;
            }
            let llm_req_t0 = std::time::Instant::now();
            let llm_client = state.http_lan.clone();
            let mut resp = crate::config::apply_bearer_auth(
                llm_client.post(&url),
                &cfg.gallery_llm_api_key,
            )
                .json(&body)
                .send()
                .await
                .map_err(|e| format_llm_net_err("AI Edge Gallery LAN API ошибка сети", &e))?;

            let status = resp.status();
            let is_sse = status.is_success()
                && can_stream_tg
                && resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(|ct| ct.contains("text/event-stream"))
                    .unwrap_or(false);

            if is_sse {
                raw_content.clear();
                thought_str.clear();
                let mut sse_buf = String::new();
                let mut sse_err_opt: Option<String> = None;
                let mut suppress_stream = false;
                let mut first_tok_at: Option<std::time::Instant> = None;
                let mut last_edit_at = std::time::Instant::now();
                let mut last_sent_chars: usize = 0;

                'sse_loop: while let Some(bytes) = resp
                    .chunk()
                    .await
                    .map_err(|e| format_llm_net_err("AI Edge Gallery SSE поток прерван", &e))?
                {
                    sse_buf.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(nl_pos) = sse_buf.find('\n') {
                        let line = sse_buf[..nl_pos].trim().to_string();
                        sse_buf.drain(..=nl_pos);
                        let Some(data) = line.strip_prefix("data:") else {
                            continue;
                        };
                        let data = data.trim();
                        if data.is_empty() {
                            continue;
                        }
                        if data == "[DONE]" {
                            break 'sse_loop;
                        }
                        if let Ok(ev) = serde_json::from_str::<Value>(data) {
                            if let Some(err_s) = ev.get("error").and_then(|v| v.as_str()) {
                                sse_err_opt = Some(err_s.to_string());
                                break 'sse_loop;
                            }
                            if let Some(delta) = ev.pointer("/choices/0/delta") {
                                if let Some(c) = delta.get("content").and_then(|v| v.as_str()) {
                                    if !c.is_empty() {
                                        if first_tok_at.is_none() {
                                            first_tok_at = Some(std::time::Instant::now());
                                        }
                                        raw_content.push_str(c);
                                    }
                                }
                                if let Some(r) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
                                    thought_str.push_str(r);
                                }
                            }
                        }
                    }

                    // Live-update Telegram draft bubble (rate-limited to ~450ms, hidden if <tool tag starts)
                    if !suppress_stream {
                        let trimmed = raw_content.trim_start();
                        if trimmed.starts_with('<') || trimmed.contains("<tool") {
                            suppress_stream = true;
                            if let Some(mid) = streamed_msg_id.take() {
                                delete_telegram_message(client, tg_token, chat_id, mid).await;
                            }
                        } else if !trimmed.is_empty() {
                            // Strip any incomplete trailing '<...' tag fragment while streaming
                            let safe_preview = if let Some(lt) = trimmed.rfind('<') {
                                if !trimmed[lt..].contains('>') {
                                    trimmed[..lt].trim_end()
                                } else {
                                    trimmed
                                }
                            } else {
                                trimmed
                            };
                            let preview_chars = safe_preview.chars().count();
                            if preview_chars > 0 && preview_chars <= 3850 {
                                if streamed_msg_id.is_none() {
                                    let ready = preview_chars >= 14
                                        || (preview_chars >= 4
                                            && first_tok_at
                                                .map(|t| t.elapsed() >= std::time::Duration::from_millis(450))
                                                .unwrap_or(false));
                                    if ready {
                                        let draft_txt = format!("{} ▍", safe_preview);
                                        if let Ok(mid) = send_telegram_text_returning_id(client, tg_token, chat_id, &draft_txt).await {
                                            streamed_msg_id = Some(mid);
                                            last_edit_at = std::time::Instant::now();
                                            last_sent_chars = preview_chars;
                                        }
                                    }
                                } else if let Some(mid) = streamed_msg_id {
                                    if last_edit_at.elapsed() >= std::time::Duration::from_millis(450)
                                        && preview_chars >= last_sent_chars + 10
                                    {
                                        let draft_txt = format!("{} ▍", safe_preview);
                                        let _ = edit_telegram_text(client, tg_token, chat_id, mid, &draft_txt).await;
                                        last_edit_at = std::time::Instant::now();
                                        last_sent_chars = preview_chars;
                                    }
                                }
                            }
                        }
                    }
                }
                llm_ms_accum += llm_req_t0.elapsed().as_millis() as u64;

                if let Some(err_msg) = sse_err_opt {
                    if let Some(mid) = streamed_msg_id.take() {
                        delete_telegram_message(client, tg_token, chat_id, mid).await;
                    }
                    let err_low = err_msg.to_lowercase();
                    if ctx_try == 0 && (err_low.contains("too long") || err_low.contains("maximum number of tokens") || err_low.contains("4096") || err_low.contains("8192") || err_low.contains("session")) {
                        warn!("[Gallery GPU] SSE error ({}), resetting session & falling back to 8192 ctx...", err_msg);
                        force_reset_session = true;
                        if messages.len() > 2 {
                            let sys = messages.remove(0);
                            let last = messages.pop().unwrap();
                            messages = vec![sys, last];
                        }
                        compact_gallery_messages(&mut messages, 6500, true);
                        continue;
                    }
                    return Err(format!("AI Edge Gallery SSE: {}", err_msg));
                }

                raw_content = raw_content.trim().to_string();
                thought_str = thought_str.trim().to_string();
                got_response = true;
                break;
            }

            llm_ms_accum += llm_req_t0.elapsed().as_millis() as u64;
            let v: Value = resp
                .json()
                .await
                .map_err(|e| format!("AI Edge Gallery LAN API ошибка JSON ({}): {}", status, e))?;

            if !status.is_success() {
                let err_msg = v
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("неизвестная ошибка");
                let err_low = err_msg.to_lowercase();
                if ctx_try == 0 && (err_low.contains("too long") || err_low.contains("maximum number of tokens") || err_low.contains("4096") || err_low.contains("8192")) {
                    warn!("[Gallery GPU] Context overflow ({}), resetting session & falling back to 8192 ctx...", err_msg);
                    force_reset_session = true;
                    if messages.len() > 2 {
                        let sys = messages.remove(0);
                        let last = messages.pop().unwrap();
                        messages = vec![sys, last];
                    }
                    compact_gallery_messages(&mut messages, 6500, true);
                    continue;
                }
                return Err(format!("AI Edge Gallery HTTP {}: {}", status, err_msg));
            }

            let finish_reason = v
                .pointer("/choices/0/finish_reason")
                .and_then(|x| x.as_str())
                .unwrap_or("stop");
            raw_content = v
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|a| a.first())
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            thought_str = v
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|a| a.first())
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("reasoning_content"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if ctx_try == 0 && (finish_reason.eq_ignore_ascii_case("length") || finish_reason.eq_ignore_ascii_case("cancelled")) {
                warn!(
                    "[Gallery GPU] Reply truncated (finish_reason={}, chars={}), resetting session & retrying...",
                    finish_reason,
                    raw_content.chars().count()
                );
                force_reset_session = true;
                if messages.len() > 2 {
                    let sys = messages.remove(0);
                    let last = messages.pop().unwrap();
                    messages = vec![sys, last];
                }
                compact_gallery_messages(&mut messages, 3800, true);
                continue;
            }
            got_response = true;
            break;
        }
        if !got_response {
            return Err("AI Edge Gallery: пустой ответ".to_string());
        }
        if !thought_str.is_empty() {
            info!("[Gallery GPU] Thinking ({} chars): {}", thought_str.len(), thought_str.chars().take(160).collect::<String>());
        }

        if round < 3 {
            let calls = parse_gallery_tool_calls(&raw_content);
            if !calls.is_empty() {
            if let Some(mid) = streamed_msg_id.take() {
                delete_telegram_message(client, tg_token, chat_id, mid).await;
            }
                // Observation masking: collapse any earlier tool-result dumps from previous rounds to 1 line
                for prev_m in messages.iter_mut() {
                    if prev_m.get("role").and_then(|v| v.as_str()) == Some("user") {
                        if let Some(s) = prev_m.get("content").and_then(|v| v.as_str()) {
                            if s.starts_with("Результаты выполнения инструментов:") && s.chars().count() > 220 {
                                prev_m["content"] = json!("[Предыдущий шаг инструментов выполнен]");
                            }
                        }
                    }
                }
                messages.push(json!({ "role": "assistant", "content": raw_content }));
                let mut results_txt = String::from("Результаты выполнения инструментов:\n");
                let mut had_search = false;
                let mut ready_calls: Vec<(String, Value)> = Vec::new();
                for (name, mut args) in calls {
                    // v53.194: Block hallucinated side-effect tools when tools=0 (casual chat)
                    if active_tools_count == 0 && !matches!(name.as_str(), "remember_fact" | "save_memory") {
                        info!("Telegram (Gallery GPU) blocked hallucinated tool '{}' on tools=0 casual turn: {}", name, latest_user_txt);
                        results_txt.push_str(&format!("- {}: ОТМЕНЕНО (инструменты не требовались на обычной реплике — просто ответь текстом без вызова функций).
", name));
                        continue;
                    }
                    // v53.194: Block spontaneous capture_pc_screen unless Sasha explicitly asked about screen/PC
                    if name == "capture_pc_screen" {
                        let screen_kw = [
                            "скрин", "экран", "монитор", "screen", "рабочий стол",
                            "на пк", "на комп", "покажи пк", "посмотри пк", "что открыто",
                            "что там на", "что у меня на", "глянь пк", "глянь экран",
                        ];
                        if !screen_kw.iter().any(|k| latest_low.contains(k)) {
                            info!("Telegram (Gallery GPU) blocked spurious capture_pc_screen on message: {}", latest_user_txt);
                            results_txt.push_str("- capture_pc_screen: ОТМЕНЕНО (Саша НЕ просил скриншот экрана ПК — просто поддержи разговор).
");
                            continue;
                        }
                    }
                    // v53.206: Ironclad UserSide ERP write-guard — NEVER mutate/comment tickets unless Sasha explicitly requested it and named the exact task_id
                    if name == "userside_tasks" {
                        let act = args.get("action").and_then(|v| v.as_str()).unwrap_or("list").trim().to_lowercase();
                        let tid = args.get("task_id").and_then(|v| v.as_i64()).unwrap_or(0);
                        let is_write = matches!(act.as_str(), "add" | "done" | "work" | "hold" | "comment");
                        if is_write {
                            let explicit_add = ["создай", "добавь", "оформи", "заведи", "новую заявк", "новую задач"]
                                .iter()
                                .any(|k| latest_low.contains(k));
                            let explicit_mut = ["закрой", "закры", "выполн", "в работу", "возьми", "отлож", "коммент", "добавь комм", "напиши комм", "отмет"]
                                .iter()
                                .any(|k| latest_low.contains(k));
                            let id_present = tid > 0 && latest_low.contains(&tid.to_string());
                            let allowed = if act == "add" {
                                explicit_add
                            } else {
                                id_present && explicit_mut
                            };
                            if !allowed {
                                info!(
                                    "Telegram (Gallery GPU) BLOCKED unauthorized UserSide write action='{}' task_id={} on message: {}",
                                    act, tid, latest_user_txt
                                );
                                results_txt.push_str("- userside_tasks: ОТМЕНЕНО ЗАЩИТОЙ (Саша НЕ просил изменять/комментировать заявку в UserSide и не указывал её номер — просто поддержи разговор текстом, НЕ трогая UserSide!).\n");
                                continue;
                            }
                        }
                    }
                    if name == "play_music" {
                        let music_action_kw = [
                            "включ", "постав", "сыграй", "запуст", "переключ", "вруби", "подруби",
                            "поменяй", "смени", "следующ", "другой трек", "другую песн", "другую музык",
                            "хочу послуш", "давай послуш", "найди песн", "найди трек", "play", "skip", "next",
                            // v53.178: natural follow-ups ("не слышу треков", "где музыка", "плейлист")
                            "не слыш", "где трек", "где музык", "где песн", "треков", "треки",
                            "музык", "музон", "плейлист", "песенк", "подкин",
                        ];
                        let prev_bot_offered_music = history
                            .iter()
                            .rev()
                            .find(|m| matches!(m.get("role").and_then(|v| v.as_str()), Some("model") | Some("assistant")))
                            .and_then(|m| {
                                m.get("parts")
                                    .and_then(|p| p.as_array())
                                    .and_then(|arr| arr.first())
                                    .and_then(|x| x.get("text"))
                                    .and_then(|t| t.as_str())
                            })
                            .map(|t| {
                                let tl = t.to_lowercase();
                                ["трек", "музык", "плейлист", "песн"].iter().any(|k| tl.contains(k))
                            })
                            .unwrap_or(false);
                        if !prev_bot_offered_music && !music_action_kw.iter().any(|k| latest_low.contains(k)) {
                            info!("Telegram (Gallery GPU) blocked spurious play_music on casual message: {}", latest_user_txt);
                            results_txt.push_str("- play_music: ОТМЕНЕНО (Саша НЕ просил включать или переключать музыку — не меняй трек, просто поддержи разговор).\n");
                            continue;
                        }
                    }
                    info!("Telegram (Gallery GPU) tool call: {}({})", name, args);
                    if matches!(name.as_str(), "play_music" | "stop_music" | "set_music_volume") {
                        did_music_action = true;
                    }
                    if name == "generate_image" {
                        did_generate_image = true;
                        let pr = args.get("prompt").and_then(|v| v.as_str()).unwrap_or("").trim();
                        if pr.is_empty() || pr.contains('<') || pr.contains("translating Sasha") {
                            if let Some(obj) = args.as_object_mut() {
                                obj.insert("prompt".to_string(), json!(latest_user_txt));
                            }
                        }
                    }
                    let call_key = crate::tool_runtime::ToolRuntime::canonical_key(&name, &args);
                    if !turn_executed_keys.insert(call_key) {
                        info!("[ToolRuntime] Per-turn Exactly-Once skipped repeat {}({})", name, args);
                        results_txt.push_str(&format!("- {}: уже выполнено в этом ходе, не повторяй вызов.\n", name));
                        continue;
                    }
                    ready_calls.push((name, args));
                }
                tools_executed += ready_calls.len();
                // v53.169 + v53.170: Parallel execution + TTL Cache + Idempotency + Circuit Breaker
                let executed_results: Vec<(String, Value)> = if ready_calls.len() >= 2 {
                    let futs = ready_calls.into_iter().map(|(name, args)| {
                        let st_c = state.clone();
                        async move {
                            let res = exec_tg_tool_guarded(client, st_c, tg_token, chat_id, &name, &args).await;
                            (name, res)
                        }
                    });
                    futures_util::future::join_all(futs).await
                } else {
                    let mut single = Vec::with_capacity(ready_calls.len());
                    for (name, args) in ready_calls {
                        let res = exec_tg_tool_guarded(client, state.clone(), tg_token, chat_id, &name, &args).await;
                        single.push((name, res));
                    }
                    single
                };
                for (name, res) in executed_results {
                    if name == "web_search" {
                        had_search = true;
                        if let Some(arr) = res.get("results").and_then(|v| v.as_array()) {
                            if arr.is_empty() {
                                results_txt.push_str("- web_search: ничего не найдено.\n");
                            } else {
                                results_txt.push_str("- web_search (свежие результаты):\n");
                                for (idx, item) in arr.iter().take(6).enumerate() {
                                    let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
                                    let pub_dt = item.get("published").and_then(|v| v.as_str()).unwrap_or("");
                                    let src = item.get("source").and_then(|v| v.as_str()).unwrap_or("");
                                    let snip = item.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
                                    if !pub_dt.is_empty() {
                                        results_txt.push_str(&format!("  {}. {} [{} | {}]\n", idx + 1, title, src, pub_dt));
                                    } else {
                                        let short_snip: String = snip.chars().take(180).collect();
                                        results_txt.push_str(&format!("  {}. {} — {}\n", idx + 1, title, short_snip));
                                    }
                                }
                            }
                        } else {
                            results_txt.push_str(&format!("- {}: {}\n", name, res));
                        }
                    } else if name == "get_weather" {
                        had_search = true;
                        if let Some(fc) = res.get("forecast").and_then(|v| v.as_str()) {
                            results_txt.push_str(&format!("- get_weather:\n{}\n", fc));
                        } else {
                            results_txt.push_str(&format!("- get_weather: {}\n", res));
                        }
                    } else {
                        let compact = compact_tool_json(&res);
                        let res_s = truncate_chars(if compact.is_empty() { "ok" } else { &compact }, 1100);
                        results_txt.push_str(&format!("- {}: {}\n", name, res_s));
                    }
                }
                if had_search {
                    results_txt.push_str("\nСоставь для пользователя понятную сводку по пунктам (3-6 пунктов) строго по фактам и заголовкам выше. Сохраняй точные цифры, даты и направление действия (кто -> кому) без инверсии смысла. Не выдумывай ничего от себя, не уводи тему и не пиши теги <tool> или названия функций.");
                } else {
                    results_txt.push_str("\nОтветь пользователю живым текстом строго по результату инструмента выше: сохраняй точные цифры и статусы, не путай субъект и объект, без тегов <tool> и без названий функций.");
                }
                messages.push(json!({ "role": "user", "content": results_txt }));
                continue;
            }
        }

        let mut no_tags = raw_content.clone();
        while let Some(st_pos) = no_tags.find("<tool") {
            if let Some(gt_rel) = no_tags[st_pos..].find('>') {
                let tag_hdr = &no_tags[st_pos..st_pos + gt_rel];
                if tag_hdr.trim_end().ends_with('/') {
                    no_tags.replace_range(st_pos..st_pos + gt_rel + 1, "");
                } else if let Some(end_rel) = no_tags[st_pos..].find("</tool>") {
                    no_tags.replace_range(st_pos..st_pos + end_rel + 7, "");
                } else {
                    no_tags.replace_range(st_pos..st_pos + gt_rel + 1, "");
                }
            } else {
                break;
            }
        }
        let cleaned = no_tags
            .replace("`play_music`", "")
            .replace("`stop_music`", "")
            .replace("`set_emotion`", "")
            .replace("`capture_pc_screen`", "")
            .replace("`generate_image`", "");
        let mut reply = sanitize_model_reply(&cleaned);
        // v53.179: Auto-break verbatim KV-cache repetition loop on 4B model
        if !did_repeat_retry && round < 3 && !prev_assistant_txt.trim().is_empty() {
            let cur_norm = reply.trim().to_lowercase();
            let prev_norm = prev_assistant_txt.trim().to_lowercase();
            let cur_head: String = cur_norm.chars().take(36).collect();
            let prev_head: String = prev_norm.chars().take(36).collect();
            let is_repeat = !cur_norm.is_empty()
                && (cur_norm == prev_norm || (cur_head.chars().count() >= 30 && cur_head == prev_head));
            if is_repeat {
                if let Some(mid) = streamed_msg_id.take() {
                    delete_telegram_message(client, tg_token, chat_id, mid).await;
                }
                warn!("[Gallery GPU] Verbatim repeat detected — resetting KV-cache & retrying with temp=0.85");
                did_repeat_retry = true;
                force_reset_session = true;
                continue;
            }
        }
        if !did_generate_image {
            let neg_selfie = ["не делай", "не надо", "без селфи", "не отправляй", "не присылай"]
                .iter()
                .any(|k| latest_low.contains(k));
            let has_selfie_direct = latest_low.contains("селфи") || latest_low.contains("сфоткайся");
            let has_selfie_phrase = (latest_low.contains("своё фото")
                || latest_low.contains("свое фото")
                || latest_low.contains("фотку себя")
                || latest_low.contains("фото себя")
                || latest_low.contains("покажи себя"))
                && ["сделай", "скинь", "пришли", "покажи", "дай", "хочу", "сфоткай"]
                    .iter()
                    .any(|k| latest_low.contains(k));
            let has_action_or_short = latest_low.contains("сфоткайся")
                || ["сделай", "скинь", "пришли", "покажи", "дай", "хочу", "сфоткай", "го ", "давай"]
                    .iter()
                    .any(|k| latest_low.contains(k))
                || latest_low.chars().count() <= 32;
            if !neg_selfie && ((has_selfie_direct && has_action_or_short) || has_selfie_phrase) {
                info!("[Gallery GPU] Auto-triggering generate_image selfie fallback for: {}", latest_user_txt);
                let fallback_args = json!({
                    "prompt": latest_user_txt,
                    "is_selfie": true,
                    "caption": "✨ Лови селфи!"
                });
                let res = exec_tg_tool(client, state.clone(), tg_token, chat_id, "generate_image", &fallback_args).await;
                if res.get("ok").and_then(|v| v.as_bool()) != Some(true) {
                    if let Some(err) = res.get("error").and_then(|v| v.as_str()) {
                        reply.push_str(&format!("\n\n(Не получилось сгенерировать фото на телефоне: {})", err));
                    }
                }
            }
        }
        // v53.261: Deterministic play_music / stop_music fallback when 4B model roleplays without emitting <tool>
        if !did_music_action {
            let prev_user_txt = history
                .iter()
                .rev()
                .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
                .nth(1)
                .and_then(|m| m.get("parts").and_then(|p| p.as_array()))
                .and_then(|arr| arr.iter().find_map(|p| p.get("text").and_then(|t| t.as_str())));
            if let Some((music_tool, music_args)) = extract_music_fallback_command(&latest_user_txt, prev_user_txt) {
                info!("[Gallery GPU] Auto-triggering {} fallback: {}", music_tool, music_args);
                let res = exec_tg_tool(client, state.clone(), tg_token, chat_id, music_tool, &music_args).await;
                tools_executed += 1;
                if res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    if music_tool == "play_music" {
                        if let Some(title) = res.get("playing").and_then(|v| v.as_str()) {
                            if !title.is_empty() && !reply.contains(title) {
                                reply.push_str(&format!("\n🎵 {}", title));
                            }
                        }
                    }
                } else if let Some(err) = res.get("error").and_then(|v| v.as_str()) {
                    reply.push_str(&format!("\n\n(Не получилось запустить музыку: {})", err));
                }
            }
        }
        state.push_telemetry(crate::state::TurnTelemetry {
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            source: "tg".to_string(),
            stt_ms: 0,
            llm_ms: llm_ms_accum,
            tts_ms: 0,
            total_ms: turn_t0.elapsed().as_millis() as u64,
            mem_tier,
            tools_count: tools_executed,
            reset_session: any_reset,
        }).await;
        let reply = fix_sophia_gender_and_robotisms(&reply);
        if !reply.is_empty() {
            history.push(json!({
                "role": "model",
                "parts": [{ "text": reply }]
            }));
            if manual_thinking && !thought_str.is_empty() {
                if let Some(mid) = streamed_msg_id.take() {
                    delete_telegram_message(client, tg_token, chat_id, mid).await;
                }
                let short_th: String = thought_str.chars().take(650).collect();
                let ell = if thought_str.chars().count() > 650 { "…" } else { "" };
                return Ok(format!("💭 Мысли:
{}{}

💡 Ответ:
{}", short_th, ell, reply));
            }
            if let Some(mid) = streamed_msg_id.take() {
                if reply.chars().count() <= 3900 {
                    let _ = edit_telegram_text(client, tg_token, chat_id, mid, &reply).await;
                    return Ok(format!("__STREAMED_TG__\n{}", reply));
                } else {
                    delete_telegram_message(client, tg_token, chat_id, mid).await;
                }
            }
            return Ok(reply);
        }
        if let Some(mid) = streamed_msg_id.take() {
            delete_telegram_message(client, tg_token, chat_id, mid).await;
        }
        return Ok("Готово.".to_string());
    }

    Ok("Готово.".to_string())
}

fn telegram_inbox_dir() -> std::path::PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        return std::path::PathBuf::from(profile).join("Downloads").join("CyberGirl_Inbox");
    }
    if let Ok(home) = std::env::var("HOME") {
        return std::path::PathBuf::from(home).join("Downloads").join("CyberGirl_Inbox");
    }
    std::path::PathBuf::from("CyberGirl_Inbox")
}

fn sanitize_filename(name: &str) -> String {
    let base = std::path::Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.bin");
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect();
    if cleaned.is_empty() { "file.bin".to_string() } else { cleaned }
}

async fn send_chat_action(client: &reqwest::Client, token: &str, chat_id: i64, action: &str) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendChatAction", token);
    let _ = client
        .post(&url)
        .json(&json!({ "chat_id": chat_id, "action": action }))
        .send()
        .await;
    Ok(())
}

async fn send_telegram_voice(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    ogg_bytes: Vec<u8>,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendVoice", token);
    let part = reqwest::multipart::Part::bytes(ogg_bytes)
        .file_name("sophia_voice.ogg")
        .mime_str("audio/ogg")
        .map_err(|e| e.to_string())?;
    let form = reqwest::multipart::Form::new()
        .text("chat_id", chat_id.to_string())
        .part("voice", part);
    let resp = client.post(&url).multipart(form).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("sendVoice HTTP {}", resp.status()));
    }
    Ok(())
}

async fn send_telegram_document(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    bytes: Vec<u8>,
    filename: &str,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendDocument", token);
    let part = reqwest::multipart::Part::bytes(bytes)
        .file_name(filename.to_string());
    let form = reqwest::multipart::Form::new()
        .text("chat_id", chat_id.to_string())
        .part("document", part);
    let resp = client.post(&url).multipart(form).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("sendDocument HTTP {}", resp.status()));
    }
    Ok(())
}

async fn send_telegram_audio(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    mp3_bytes: Vec<u8>,
    title: &str,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendAudio", token);
    let fname = format!("{}.mp3", sanitize_filename(title));
    let part = reqwest::multipart::Part::bytes(mp3_bytes)
        .file_name(fname)
        .mime_str("audio/mpeg")
        .map_err(|e| e.to_string())?;
    let form = reqwest::multipart::Form::new()
        .text("chat_id", chat_id.to_string())
        .text("title", title.to_string())
        .part("audio", part);
    let resp = client.post(&url).multipart(form).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("sendAudio HTTP {}", resp.status()));
    }
    Ok(())
}

/// 1-shot Sophia voice synthesis via Gemini Live API -> raw 24kHz mono s16le PCM.
pub async fn synthesize_voice_pcm24k_pub(cfg: &crate::config::AppConfig, text: &str) -> Result<Vec<u8>, String> {
    synthesize_voice_pcm24k(cfg, text).await
}

async fn synthesize_silero_pcm24k(cfg: &crate::config::AppConfig, text: &str) -> Result<Vec<u8>, String> {
    crate::supertonic_onnx::set_runtime_defaults(
        &cfg.supertonic_voice,
        cfg.supertonic_steps,
        cfg.supertonic_speed,
    );
    let speaker_owned = if crate::supertonic_onnx::is_available() {
        if cfg.supertonic_voice.trim().is_empty() {
            "F1".to_string()
        } else {
            cfg.supertonic_voice.trim().to_string()
        }
    } else if cfg.silero_speaker.trim().is_empty() {
        "xenia".to_string()
    } else {
        cfg.silero_speaker.trim().to_string()
    };
    if crate::silero_onnx::is_available() {
        let txt_owned = text.to_string();
        let spk = speaker_owned.clone();
        return tokio::task::spawn_blocking(move || crate::silero_onnx::synthesize_pcm24k(&txt_owned, &spk))
            .await
            .map_err(|e| format!("Silero ONNX task join error: {}", e))?;
    }
    let raw = cfg.silero_tts_url.trim().trim_end_matches('/');
    let base = if raw.is_empty() {
        "http://127.0.0.1:8788".to_string()
    } else if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_string()
    } else {
        format!("http://{}", raw)
    };
    let speaker = if cfg.silero_speaker.trim().is_empty() {
        "xenia"
    } else {
        cfg.silero_speaker.trim()
    };
    let url = format!("{}/tts", base);
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let resp = client
        .post(&url)
        .json(&json!({
            "text": text,
            "speaker": speaker,
            "sample_rate": 24000
        }))
        .send()
        .await
        .map_err(|e| format!("Silero TTS ({}) error: {}", url, e))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let err_txt = resp.text().await.unwrap_or_default();
        return Err(format!("Silero TTS HTTP {}: {}", st, err_txt));
    }
    let pcm = resp
        .bytes()
        .await
        .map_err(|e| format!("Silero TTS read error: {}", e))?
        .to_vec();
    if pcm.len() < 400 {
        return Err("Silero TTS returned empty PCM".to_string());
    }
    info!("[Silero TTS] synthesized {} bytes (24kHz PCM, speaker={})", pcm.len(), speaker);
    Ok(pcm)
}

async fn synthesize_voice_pcm24k(cfg: &crate::config::AppConfig, text: &str) -> Result<Vec<u8>, String> {
    if cfg.tts_provider.eq_ignore_ascii_case("silero") || cfg.tts_provider.eq_ignore_ascii_case("supertonic") || cfg.tts_provider.eq_ignore_ascii_case("local") || (cfg.gemini_api_key.trim().is_empty() && crate::silero_onnx::is_available()) {
        match synthesize_silero_pcm24k(cfg, text).await {
            Ok(pcm) => return Ok(pcm),
            Err(e) => {
                warn!("[Silero TTS] failed ({}), falling back to Gemini Live TTS if available", e);
                if cfg.gemini_api_key.trim().is_empty() {
                    return Err(e);
                }
            }
        }
    }
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{connect_async, tungstenite::Message as WsMsg};

    return Err("Облачный Gemini TTS отключён (режим 100% локального Supertonic 3)".to_string());
    #[allow(unreachable_code)]
    let ws_url = String::new();
    let (ws_stream, _) = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        connect_async(&ws_url),
    )
    .await
    .map_err(|_| "WS connect timeout".to_string())?
    .map_err(|e| format!("WS connect error: {}", e))?;

    let (mut sink, mut source) = ws_stream.split();
    let model_path = if cfg.gemini_model.starts_with("models/") {
        cfg.gemini_model.clone()
    } else {
        format!("models/{}", cfg.gemini_model)
    };

    let setup = json!({
        "setup": {
            "model": model_path,
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "speechConfig": {
                    "voiceConfig": {
                        "prebuiltVoiceConfig": { "voiceName": cfg.gemini_voice }
                    }
                }
            },
            "systemInstruction": {
                "parts": [{
                    "text": "Ты София. Прочитай вслух ровно следующий текст живым, естественным голосом — без лишних вступлений, комментариев и отсебятины."
                }]
            }
        }
    });
    sink.send(WsMsg::Text(setup.to_string()))
        .await
        .map_err(|e| format!("WS setup send error: {}", e))?;

    let mut pcm24k: Vec<u8> = Vec::with_capacity(24000 * 2 * 10);
    let mut sent_prompt = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(28);

    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            break;
        }
        let next = match tokio::time::timeout(rem, source.next()).await {
            Ok(Some(Ok(m))) => m,
            _ => break,
        };
        let raw_txt = match next {
            WsMsg::Text(t) => t,
            WsMsg::Binary(b) => String::from_utf8_lossy(&b).to_string(),
            WsMsg::Close(_) => break,
            _ => continue,
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw_txt) else { continue; };

        if !sent_prompt && v.get("setupComplete").is_some() {
            sent_prompt = true;
            let prompt_msg = json!({
                "clientContent": {
                    "turns": [{
                        "role": "user",
                        "parts": [{ "text": text }]
                    }],
                    "turnComplete": true
                }
            });
            if sink.send(WsMsg::Text(prompt_msg.to_string())).await.is_err() {
                break;
            }
        }

        if let Some(sc) = v.get("serverContent") {
            if let Some(parts) = sc.get("modelTurn").and_then(|m| m.get("parts")).and_then(|p| p.as_array()) {
                for part in parts {
                    if let Some(data_b64) = part.get("inlineData").and_then(|d| d.get("data")).and_then(|s| s.as_str()) {
                        if let Ok(chunk) = base64::engine::general_purpose::STANDARD.decode(data_b64) {
                            pcm24k.extend_from_slice(&chunk);
                        }
                    }
                }
            }
            if sc.get("turnComplete").and_then(|b| b.as_bool()).unwrap_or(false) {
                break;
            }
        }
    }
    let _ = sink.close().await;

    if pcm24k.len() < 1000 {
        return Err("Empty TTS audio from Gemini Live".to_string());
    }
    Ok(pcm24k)
}

/// 1-shot Sophia voice synthesis via Gemini Live API -> subtle room micro-ambience -> OGG/Opus via ffmpeg.
async fn synthesize_voice_ogg(
    cfg: &crate::config::AppConfig,
    text: &str,
    weather_cond: &str,
    vibe: &str,
) -> Result<Vec<u8>, String> {
    let raw_pcm24k = synthesize_voice_pcm24k(cfg, text).await?;
    use chrono::Timelike;
    let hr = chrono::Local::now().hour();
    let pcm24k = crate::lipsync::mix_room_ambient_pcm24k(&raw_pcm24k, weather_cond, vibe, hr);

    // On Android (no ffmpeg binary), encode 24kHz PCM -> 48kHz OGG/Opus via native MediaCodec+MediaMuxer on :8770/v1/audio/encode_ogg
    #[cfg(target_os = "android")]
    {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(25))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let resp = client
            .post("http://127.0.0.1:8770/v1/audio/encode_ogg")
            .header("Content-Type", "application/octet-stream")
            .body(pcm24k)
            .send()
            .await
            .map_err(|e| format!("Android audio/encode_ogg error: {}", e))?;
        if !resp.status().is_success() {
            return Err(format!("Android audio/encode_ogg HTTP {}", resp.status()));
        }
        let ogg = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
        if ogg.len() < 32 {
            return Err("Android audio/encode_ogg returned empty OGG".to_string());
        }
        return Ok(ogg);
    }

    #[cfg(not(target_os = "android"))]
    {
        // Encode 24kHz s16le PCM -> Telegram-native OGG/Opus via ffmpeg
        use tokio::io::AsyncWriteExt;
        let mut child = tokio::process::Command::new(&cfg.ffmpeg_path)
            .args([
                "-v", "error",
                "-f", "s16le", "-ar", "24000", "-ac", "1", "-i", "pipe:0",
                "-c:a", "libopus", "-b:a", "36k", "-ar", "48000", "-ac", "1",
                "-f", "ogg", "pipe:1",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("ffmpeg spawn error: {}", e))?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&pcm24k).await;
        }
        let out = child.wait_with_output().await.map_err(|e| format!("ffmpeg wait error: {}", e))?;
        if !out.status.success() || out.stdout.is_empty() {
            return Err(format!("ffmpeg encode failed: {}", String::from_utf8_lossy(&out.stderr)));
        }
        Ok(out.stdout)
    }
}

async fn download_yt_mp3(yt_dlp: &str, ffmpeg: &str, query: &str) -> Result<(Vec<u8>, String), String> {
    let target = if query.starts_with("http://") || query.starts_with("https://") {
        query.to_string()
    } else {
        format!("ytsearch1:{}", query)
    };
    let tmp_base = std::env::temp_dir().join(format!("cg_mp3_{}", uuid::Uuid::new_v4()));
    let out_tmpl = format!("{}.%(ext)s", tmp_base.to_string_lossy());
    let mp3_path = tmp_base.with_extension("mp3");

    let mut cmd = tokio::process::Command::new(yt_dlp);
    cmd.args([
        "-x", "--audio-format", "mp3", "--audio-quality", "128K",
        "--no-playlist", "--max-filesize", "45M",
        "--ffmpeg-location", ffmpeg,
        "-o", &out_tmpl,
        "--print", "after_move:title",
        &target,
    ]);
    let out = cmd.output().await.map_err(|e| format!("yt-dlp error: {}", e))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&mp3_path);
        return Err(String::from_utf8_lossy(&out.stderr).chars().take(240).collect());
    }
    let title = String::from_utf8_lossy(&out.stdout)
        .lines()
        .last()
        .unwrap_or("track")
        .trim()
        .to_string();
    let bytes = std::fs::read(&mp3_path).map_err(|e| format!("MP3 read error: {}", e))?;
    let _ = std::fs::remove_file(&mp3_path);
    Ok((bytes, if title.is_empty() { "track".to_string() } else { title }))
}

async fn deliver_telegram_reply(
    client: &reqwest::Client,
    state: &Arc<AppState>,
    token: &str,
    chat_id: i64,
    reply: &str,
) {
    let cfg = state.config.read().await.clone();
    let mode = if cfg.telegram_reply_mode == "circle" {
        "circle"
    } else if cfg.telegram_reply_mode == "voice" || cfg.telegram_voice_replies {
        "voice"
    } else {
        "text"
    };

    let vibe = state.relationship.read().await.vibe.clone();
    let weather_cond = state.weather.read().await.cond.clone();

    if mode == "circle" {
        let _ = send_chat_action(client, token, chat_id, "upload_video_note").await;
        // Keep Telegram "recording/uploading video note" indicator alive while phone renders photo + LivePortrait
        let ka_cli = client.clone();
        let ka_tok = token.to_string();
        let keepalive = tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                let _ = send_chat_action(&ka_cli, &ka_tok, chat_id, "upload_video_note").await;
            }
        });
        let res = synthesize_circle_mp4(&cfg, reply, &vibe, &weather_cond).await;
        keepalive.abort();
        match res {
            Ok(mp4) => {
                if send_telegram_video_note(client, token, chat_id, mp4).await.is_ok() {
                    return;
                }
            }
            Err(e) => warn!("TG circle video_note failed ({}), falling back to voice/text", e),
        }
        // Fallback to voice note if circle encoding failed
        if let Ok(ogg) = synthesize_voice_ogg(&cfg, reply, &weather_cond, &vibe).await {
            if send_telegram_voice(client, token, chat_id, ogg).await.is_ok() {
                return;
            }
        }
        let _ = send_telegram_text(client, token, chat_id, reply).await;
    } else if mode == "voice" {
        let _ = send_chat_action(client, token, chat_id, "record_voice").await;
        match synthesize_voice_ogg(&cfg, reply, &weather_cond, &vibe).await {
            Ok(ogg) => {
                if send_telegram_voice(client, token, chat_id, ogg).await.is_err() {
                    let _ = send_telegram_text(client, token, chat_id, reply).await;
                }
            }
            Err(e) => {
                warn!("TG voice TTS fallback to text: {}", e);
                let _ = send_telegram_text(client, token, chat_id, reply).await;
            }
        }
    } else {
        let _ = send_telegram_text(client, token, chat_id, reply).await;
    }
}

pub async fn send_telegram_video(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    mp4_bytes: Vec<u8>,
    caption: &str,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendVideo", token);
    let part = reqwest::multipart::Part::bytes(mp4_bytes)
        .file_name("sophia_clip.mp4")
        .mime_str("video/mp4")
        .map_err(|e| e.to_string())?;
    let mut form = reqwest::multipart::Form::new()
        .text("chat_id", chat_id.to_string())
        .text("supports_streaming", "true")
        .part("video", part);
    if !caption.trim().is_empty() {
        form = form.text("caption", caption.to_string());
    }
    let resp = client.post(&url).multipart(form).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("sendVideo HTTP {}: {}", status, body));
    }
    Ok(())
}

async fn send_telegram_video_note(
    client: &reqwest::Client,
    token: &str,
    chat_id: i64,
    mp4_bytes: Vec<u8>,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendVideoNote", token);
    let part = reqwest::multipart::Part::bytes(mp4_bytes)
        .file_name("sophia_circle.mp4")
        .mime_str("video/mp4")
        .map_err(|e| e.to_string())?;
    let form = reqwest::multipart::Form::new()
        .text("chat_id", chat_id.to_string())
        .text("length", "384")
        .part("video_note", part);
    let resp = client.post(&url).multipart(form).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("sendVideoNote HTTP {}: {}", status, body));
    }
    Ok(())
}

/// Synthesize a 384x384 circular Telegram video note (MP4 H.264 + AAC) with:
/// 1) Custom `circle.mp4` loop next to cybergirl-hub.exe (if present), OR
/// 2) Custom `circle.jpg` portrait next to cybergirl-hub.exe (if present), OR
/// 3) Built-in pure-Rust 20 FPS spectral phoneme anime lip-sync + natural blinking + live weather/cyberpunk room!
async fn synthesize_circle_mp4(
    cfg: &crate::config::AppConfig,
    text: &str,
    vibe: &str,
    weather_cond: &str,
) -> Result<Vec<u8>, String> {
    // Priority -1: Unique per-reply Nightmare selfie + Gemini TTS -> FaceFusion Mobile EDTalk lip-sync (:8760)
    // Supports 2 modes:
    //  - "unique_selfie": fresh unique 512x512 Nightmare selfie (16 scenes) + gentle breathing -> EDTalk lip-sync (weight=0)
    //  - "driver_swap": C:\mcp\circle_driver.mp4 (or random from circle_drivers\) + Gemini audio + Nightmare face swap (weight=0.85) + EDTalk lip-sync
    if cfg.facefusion_lipsync_circles && !cfg.facefusion_api_url.trim().is_empty() && !cfg.nightmare_api_url.trim().is_empty() {
        let hour = chrono::Timelike::hour(&chrono::Local::now());
        let (selfie_res, ogg_res) = tokio::join!(
            crate::nightmare::generate_unique_circle_selfie(cfg, hour, vibe),
            synthesize_voice_ogg(cfg, text, weather_cond, vibe)
        );
        match (selfie_res, ogg_res) {
            (Ok(selfie_bytes), Ok(ogg)) => {
                let uid = uuid::Uuid::new_v4();
                let tmp_dir = std::env::temp_dir();
                let aud_path = tmp_dir.join(format!("cg_ff_aud_{}.ogg", uid));
                let base_mp4_path = tmp_dir.join(format!("cg_ff_base_{}.mp4", uid));

                if tokio::fs::write(&aud_path, &ogg).await.is_ok() {
                    let mode = cfg.facefusion_circle_mode.trim().to_ascii_lowercase();

                    // Modes "unique_selfie" (pure EDTalk talking-photo, no driver warp, no /swap_video MediaCodec hang)
                    // and "animate_driver" (portrait + driver video + EDTalk) both run through PortraitVideo /animate.
                    if mode == "animate_driver" || mode == "unique_selfie" || mode.is_empty() {
                        let m4a_path = tmp_dir.join(format!("cg_ff_aud_{}.m4a", uid));
                        let drv_trimmed_path = tmp_dir.join(format!("cg_ff_drv_{}.mp4", uid));
                        let anim_raw_path = tmp_dir.join(format!("cg_ff_anim_{}.mp4", uid));
                        let anim_norm_path = tmp_dir.join(format!("cg_ff_norm_{}.mp4", uid));

                        // Convert Gemini OGG -> AAC M4A for 100% reliable Android MediaExtractor decoding
                        let aud_conv = tokio::process::Command::new(&cfg.ffmpeg_path)
                            .args([
                                "-y", "-v", "error",
                                "-i", &aud_path.to_string_lossy(),
                                "-c:a", "aac", "-b:a", "96k", "-ar", "44100", "-ac", "1",
                                &m4a_path.to_string_lossy(),
                            ])
                            .output()
                            .await;
                        let voice_bytes = if aud_conv.as_ref().map(|o| o.status.success()).unwrap_or(false) {
                            std::fs::read(&m4a_path).unwrap_or_else(|_| ogg.clone())
                        } else {
                            ogg.clone()
                        };

                        // animate_driver uses procedural LivePortrait (live_motion=1: locked scale/translation, natural blinks & head motion, zero driver inflation).
                        // unique_selfie uses pure mouth-only EDTalk (live_motion=0, fastest).
                        let use_live_motion = mode == "animate_driver";
                        let mut anim_res = crate::nightmare::animate_circle_via_facefusion(
                            cfg,
                            &selfie_bytes,
                            &voice_bytes,
                            None,
                            use_live_motion,
                        )
                        .await;
                        if let Err(ref e) = anim_res {
                            if e.contains("HTTP 403") {
                                warn!("[FaceFusion] /animate 403 on portrait, re-rolling 1 fresh photo via Nightmare");
                                if let Ok(retry_photo) = crate::nightmare::generate_unique_circle_selfie(cfg, hour, vibe).await {
                                    anim_res = crate::nightmare::animate_circle_via_facefusion(
                                        cfg,
                                        &retry_photo,
                                        &voice_bytes,
                                        None,
                                        use_live_motion,
                                    )
                                    .await;
                                }
                            }
                        }
                        match anim_res
                        {
                            Ok(raw_anim_mp4) => {
                                // Normalize to 384x384 square H.264/AAC for Telegram round video note
                                let final_mp4 = if tokio::fs::write(&anim_raw_path, &raw_anim_mp4).await.is_ok() {
                                    let norm = tokio::process::Command::new(&cfg.ffmpeg_path)
                                        .args([
                                            "-y", "-v", "error",
                                            "-i", &anim_raw_path.to_string_lossy(),
                                            "-vf", "scale=384:384:force_original_aspect_ratio=increase,crop=384:384,format=yuv420p",
                                            "-c:v", "libx264", "-preset", "veryfast", "-crf", "22",
                                            "-c:a", "aac", "-b:a", "96k",
                                            "-movflags", "+faststart",
                                            &anim_norm_path.to_string_lossy(),
                                        ])
                                        .output()
                                        .await;
                                    if norm.as_ref().map(|o| o.status.success()).unwrap_or(false) {
                                        std::fs::read(&anim_norm_path).unwrap_or(raw_anim_mp4)
                                    } else {
                                        raw_anim_mp4
                                    }
                                } else {
                                    raw_anim_mp4
                                };
                                let _ = std::fs::remove_file(&aud_path);
                                let _ = std::fs::remove_file(&m4a_path);
                                let _ = std::fs::remove_file(&drv_trimmed_path);
                                let _ = std::fs::remove_file(&anim_raw_path);
                                let _ = std::fs::remove_file(&anim_norm_path);
                                return Ok(final_mp4);
                            }
                            Err(e) => {
                                warn!("[FaceFusion] /animate ({}) failed ({}), returning base circle", mode, e);
                                let _ = std::fs::remove_file(&m4a_path);
                                let _ = std::fs::remove_file(&drv_trimmed_path);
                                // Build clean static/zoompan base circle directly without hitting hanging /swap_video
                                let img_path = tmp_dir.join(format!("cg_ff_fb_img_{}.png", uid));
                                if tokio::fs::write(&img_path, &selfie_bytes).await.is_ok() {
                                    let vf = "scale=384:384:force_original_aspect_ratio=increase,crop=384:384,fps=24,format=yuv420p";
                                    let fb = tokio::process::Command::new(&cfg.ffmpeg_path)
                                        .args([
                                            "-y", "-v", "error",
                                            "-loop", "1", "-framerate", "24", "-i", &img_path.to_string_lossy(),
                                            "-i", &aud_path.to_string_lossy(),
                                            "-vf", vf,
                                            "-map", "0:v:0", "-map", "1:a:0",
                                            "-c:v", "libx264", "-preset", "veryfast", "-crf", "22",
                                            "-c:a", "aac", "-b:a", "96k",
                                            "-shortest", "-movflags", "+faststart",
                                            &base_mp4_path.to_string_lossy(),
                                        ])
                                        .output()
                                        .await;
                                    let _ = std::fs::remove_file(&img_path);
                                    let _ = std::fs::remove_file(&aud_path);
                                    if fb.as_ref().map(|o| o.status.success()).unwrap_or(false) {
                                        if let Ok(b) = std::fs::read(&base_mp4_path) {
                                            let _ = std::fs::remove_file(&base_mp4_path);
                                            return Ok(b);
                                        }
                                    }
                                    let _ = std::fs::remove_file(&base_mp4_path);
                                }
                            }
                        }
                    }

                    let use_driver = mode == "driver_swap";
                    let driver_vid = if use_driver {
                        crate::nightmare::pick_circle_driver_video()
                    } else {
                        None
                    };
                    let mut base_ready = false;
                    let mut swap_weight: f32 = 0.0;

                    if let Some(drv_path) = driver_vid {
                        // Loop driver video (breathing + blinking + subtle head motion) to match Gemini TTS length
                        let vf = "scale=384:384:force_original_aspect_ratio=increase,crop=384:384,fps=24,format=yuv420p";
                        let out = tokio::process::Command::new(&cfg.ffmpeg_path)
                            .args([
                                "-y", "-v", "error",
                                "-stream_loop", "-1", "-i", &drv_path.to_string_lossy(),
                                "-i", &aud_path.to_string_lossy(),
                                "-vf", vf,
                                "-map", "0:v:0",
                                "-map", "1:a:0",
                                "-c:v", "libx264", "-preset", "veryfast", "-crf", "22",
                                "-c:a", "aac", "-b:a", "96k",
                                "-shortest", "-movflags", "+faststart",
                                &base_mp4_path.to_string_lossy(),
                            ])
                            .output()
                            .await;
                        if let Ok(o) = out {
                            if o.status.success() {
                                base_ready = true;
                                swap_weight = 0.85;
                            }
                        }
                    }

                    // Unique per-reply selfie + gentle breathing zoompan (default, or fallback if circle_driver.mp4 missing)
                    if !base_ready {
                        let img_path = tmp_dir.join(format!("cg_ff_img_{}.png", uid));
                        if tokio::fs::write(&img_path, &selfie_bytes).await.is_ok() {
                            let vf = "scale=416:416:force_original_aspect_ratio=increase,crop=416:416,zoompan=z='1.0+0.025*sin(on/28)':x='iw/2-(iw/zoom/2)':y='ih/2-(ih/zoom/2)':d=1:s=384x384:fps=24,format=yuv420p";
                            let out = tokio::process::Command::new(&cfg.ffmpeg_path)
                                .args([
                                    "-y", "-v", "error",
                                    "-loop", "1", "-framerate", "24", "-i", &img_path.to_string_lossy(),
                                    "-i", &aud_path.to_string_lossy(),
                                    "-vf", vf,
                                    "-map", "0:v:0",
                                    "-map", "1:a:0",
                                    "-c:v", "libx264", "-preset", "veryfast", "-crf", "22",
                                    "-c:a", "aac", "-b:a", "96k",
                                    "-shortest", "-movflags", "+faststart",
                                    &base_mp4_path.to_string_lossy(),
                                ])
                                .output()
                                .await;
                            let _ = std::fs::remove_file(&img_path);
                            if let Ok(o) = out {
                                base_ready = o.status.success();
                                swap_weight = 0.0;
                            }
                        }
                    }

                    if base_ready {
                        if let Ok(mut base_mp4) = std::fs::read(&base_mp4_path) {
                            let _ = std::fs::remove_file(&base_mp4_path);
                            let mut sync_res = crate::nightmare::lipsync_circle_via_facefusion(cfg, &selfie_bytes, &base_mp4, swap_weight).await;
                            if let Err(ref e) = sync_res {
                                if e.contains("HTTP 403") {
                                    warn!("[FaceFusion] 403 on portrait/video, re-rolling 1 fresh photo via Nightmare");
                                    if let Ok(retry_photo) = crate::nightmare::generate_unique_circle_selfie(cfg, hour, vibe).await {
                                        if swap_weight == 0.0 {
                                            let retry_img_path = tmp_dir.join(format!("cg_ff_retry_img_{}.png", uid));
                                            if tokio::fs::write(&retry_img_path, &retry_photo).await.is_ok() {
                                                let vf = "scale=416:416:force_original_aspect_ratio=increase,crop=416:416,zoompan=z='1.0+0.025*sin(on/28)':x='iw/2-(iw/zoom/2)':y='ih/2-(ih/zoom/2)':d=1:s=384x384:fps=24,format=yuv420p";
                                                let out = tokio::process::Command::new(&cfg.ffmpeg_path)
                                                    .args([
                                                        "-y", "-v", "error",
                                                        "-loop", "1", "-framerate", "24", "-i", &retry_img_path.to_string_lossy(),
                                                        "-i", &aud_path.to_string_lossy(),
                                                        "-vf", vf,
                                                        "-map", "0:v:0",
                                                        "-map", "1:a:0",
                                                        "-c:v", "libx264", "-preset", "veryfast", "-crf", "22",
                                                        "-c:a", "aac", "-b:a", "96k",
                                                        "-shortest", "-movflags", "+faststart",
                                                        &base_mp4_path.to_string_lossy(),
                                                    ])
                                                    .output()
                                                    .await;
                                                let _ = std::fs::remove_file(&retry_img_path);
                                                if out.as_ref().map(|o| o.status.success()).unwrap_or(false) {
                                                    if let Ok(new_base) = std::fs::read(&base_mp4_path) {
                                                        base_mp4 = new_base;
                                                    }
                                                    let _ = std::fs::remove_file(&base_mp4_path);
                                                }
                                            }
                                        }
                                        sync_res = crate::nightmare::lipsync_circle_via_facefusion(cfg, &retry_photo, &base_mp4, swap_weight).await;
                                    }
                                }
                            }
                            let _ = std::fs::remove_file(&aud_path);
                            match sync_res {
                                Ok(synced_mp4) => return Ok(synced_mp4),
                                Err(e) => {
                                    warn!("[FaceFusion] EDTalk lip-sync failed ({}), returning base circle", e);
                                    return Ok(base_mp4);
                                }
                            }
                        }
                    }
                    let _ = std::fs::remove_file(&aud_path);
                    let _ = std::fs::remove_file(&base_mp4_path);
                }
            }
            (Err(e), _) => {
                warn!("[FaceFusion] Unique selfie generation failed ({}), falling back", e);
            }
            (_, Err(e)) => {
                return Err(e);
            }
        }
    }

    // Priority 0: Live per-reply photo -> Nightmare Mobile `saved:circle` (LivePortrait on Android NPU)
    if cfg.nightmare_live_circle_enabled && !cfg.nightmare_api_url.trim().is_empty() {
        let hour = chrono::Timelike::hour(&chrono::Local::now());
        let (vid_res, ogg_res) = tokio::join!(
            crate::nightmare::generate_live_circle_video(cfg, hour, vibe),
            synthesize_voice_ogg(cfg, text, weather_cond, vibe)
        );
        match (vid_res, ogg_res) {
            (Ok(raw_mp4), Ok(ogg)) => {
                let uid = uuid::Uuid::new_v4();
                let tmp_dir = std::env::temp_dir();
                let src_vid = tmp_dir.join(format!("cg_nm_src_{}.mp4", uid));
                let aud_path = tmp_dir.join(format!("cg_nm_aud_{}.ogg", uid));
                let out_path = tmp_dir.join(format!("cg_nm_out_{}.mp4", uid));
                if tokio::fs::write(&src_vid, &raw_mp4).await.is_ok() && tokio::fs::write(&aud_path, &ogg).await.is_ok() {
                    let vf = "scale=384:384:force_original_aspect_ratio=increase,crop=384:384,fps=24,format=yuv420p";
                    let out = tokio::process::Command::new(&cfg.ffmpeg_path)
                        .args([
                            "-y", "-v", "error",
                            "-stream_loop", "-1", "-i", &src_vid.to_string_lossy(),
                            "-i", &aud_path.to_string_lossy(),
                            "-vf", vf,
                            "-map", "0:v:0",
                            "-map", "1:a:0",
                            "-c:v", "libx264", "-preset", "veryfast", "-crf", "25",
                            "-c:a", "aac", "-b:a", "96k",
                            "-shortest", "-movflags", "+faststart",
                            &out_path.to_string_lossy(),
                        ])
                        .output()
                        .await;
                    let _ = std::fs::remove_file(&src_vid);
                    let _ = std::fs::remove_file(&aud_path);
                    if let Ok(o) = out {
                        if o.status.success() {
                            if let Ok(final_mp4) = std::fs::read(&out_path) {
                                let _ = std::fs::remove_file(&out_path);
                                return Ok(final_mp4);
                            }
                        }
                    }
                    let _ = std::fs::remove_file(&out_path);
                }
            }
            (Err(e), _) => {
                warn!("[Nightmare] Live circle failed ({}), falling back to local circles/", e);
            }
            (_, Err(e)) => {
                return Err(e);
            }
        }
    }

    let exe_dir = Some(crate::config::data_dir());

    // Priority 1: custom looping circle.mp4 next to exe
    if let Some(mp4_loop) = exe_dir.as_ref().map(|d| d.join("circle.mp4")).filter(|p| p.exists()) {
        let ogg = synthesize_voice_ogg(cfg, text, weather_cond, vibe).await?;
        let uid = uuid::Uuid::new_v4();
        let tmp_dir = std::env::temp_dir();
        let aud_path = tmp_dir.join(format!("cg_aud_{}.ogg", uid));
        let out_path = tmp_dir.join(format!("cg_cir_{}.mp4", uid));
        tokio::fs::write(&aud_path, &ogg).await.map_err(|e| e.to_string())?;
        let vf = "scale=384:384:force_original_aspect_ratio=increase,crop=384:384,format=yuv420p";
        let out = tokio::process::Command::new(&cfg.ffmpeg_path)
            .args([
                "-y", "-v", "error",
                "-stream_loop", "-1", "-i", &mp4_loop.to_string_lossy(),
                "-i", &aud_path.to_string_lossy(),
                "-vf", vf,
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "26",
                "-c:a", "aac", "-b:a", "80k", "-ar", "44100", "-ac", "1",
                "-shortest", "-movflags", "+faststart",
                &out_path.to_string_lossy(),
            ])
            .output()
            .await
            .map_err(|e| format!("ffmpeg custom circle.mp4 spawn: {}", e))?;
        let _ = std::fs::remove_file(&aud_path);
        if !out.status.success() {
            let _ = std::fs::remove_file(&out_path);
            return Err(format!("ffmpeg custom circle.mp4 failed: {}", String::from_utf8_lossy(&out.stderr)));
        }
        let bytes = std::fs::read(&out_path).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&out_path);
        return Ok(bytes);
    }

    // Priority 2: custom circle.jpg next to exe (gentle breathing zoom)
    if let Some(custom_jpg) = exe_dir.as_ref().map(|d| d.join("circle.jpg")).and_then(|p| std::fs::read(p).ok()) {
        let ogg = synthesize_voice_ogg(cfg, text, weather_cond, vibe).await?;
        let uid = uuid::Uuid::new_v4();
        let tmp_dir = std::env::temp_dir();
        let img_path = tmp_dir.join(format!("cg_ava_{}.jpg", uid));
        let aud_path = tmp_dir.join(format!("cg_aud_{}.ogg", uid));
        let mp4_path = tmp_dir.join(format!("cg_cir_{}.mp4", uid));
        tokio::fs::write(&img_path, &custom_jpg).await.map_err(|e| e.to_string())?;
        tokio::fs::write(&aud_path, &ogg).await.map_err(|e| e.to_string())?;
        let vf = "scale=430:430,crop=384:384:23+10*sin(t*1.4):23+8*cos(t*1.1),format=yuv420p";
        let out = tokio::process::Command::new(&cfg.ffmpeg_path)
            .args([
                "-y", "-v", "error",
                "-loop", "1", "-framerate", "20", "-i", &img_path.to_string_lossy(),
                "-i", &aud_path.to_string_lossy(),
                "-vf", vf,
                "-c:v", "libx264", "-preset", "ultrafast", "-crf", "27",
                "-c:a", "aac", "-b:a", "64k", "-ar", "44100", "-ac", "1",
                "-shortest", "-movflags", "+faststart",
                &mp4_path.to_string_lossy(),
            ])
            .output()
            .await
            .map_err(|e| format!("ffmpeg circle.jpg spawn: {}", e))?;
        let _ = std::fs::remove_file(&img_path);
        let _ = std::fs::remove_file(&aud_path);
        if !out.status.success() {
            let _ = std::fs::remove_file(&mp4_path);
            return Err(format!("ffmpeg circle.jpg failed: {}", String::from_utf8_lossy(&out.stderr)));
        }
        let mp4_bytes = std::fs::read(&mp4_path).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&mp4_path);
        return Ok(mp4_bytes);
    }

    // Default (v51): Pure-Rust 20 FPS spectral phoneme anime lip-sync + blinking + live environment!
    let pcm24k = synthesize_voice_pcm24k(cfg, text).await?;
    crate::lipsync::render_phoneme_circle_mp4(&cfg.ffmpeg_path, &pcm24k, text, weather_cond, vibe).await
}

/// Spontaneous first-message loop: Sophia randomly reaches out in Telegram like a real girlfriend!
fn spawn_spontaneous_telegram_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        // Wait 2.5 to 5 hours between spontaneous pings (natural, never spammy)
        loop {
            let secs: u64 = 9000 + (chrono::Utc::now().timestamp_subsec_nanos() as u64 % 9000);
            tokio::time::sleep(std::time::Duration::from_secs(secs)).await;

            let cfg = state.config.read().await.clone();
            if !cfg.telegram_spontaneous_enabled || cfg.telegram_bot_token.trim().is_empty() {
                continue;
            }
            if state.alert_status.read().await.active {
                continue;
            }
            use chrono::Timelike;
            let hr = chrono::Local::now().hour();
            // Quiet sleep hours 02:30..09:00
            if hr >= 2 && hr < 9 {
                continue;
            }
            send_spontaneous_telegram_message_ex(state.clone(), false).await;
        }
    });
}

/// Generates and sends one spontaneous, context-aware first message in Telegram (manual trigger bypasses recent-chat cooldown).
pub async fn send_spontaneous_telegram_message(state: Arc<AppState>) {
    send_spontaneous_telegram_message_ex(state, true).await;
}

async fn send_spontaneous_telegram_message_ex(state: Arc<AppState>, manual: bool) {
    let cfg = state.config.read().await.clone();
    let token = cfg.telegram_bot_token.trim().to_string();
    let chats = cfg.parsed_telegram_chats();
    if token.is_empty() || chats.is_empty() {
        return;
    }

    // Proactive Interruption Budget: quiet hours (00:30-08:00), daily cap (6), exponential backoff, and recent-chat guard (90m)
    let now_local = chrono::Local::now();
    let now_unix = chrono::Utc::now().timestamp();
    let today_key = now_local.format("%Y-%m-%d").to_string();
    if !manual {
        let last_user_unix = state.living_core.read().await.last_user_msg_unix;
        if last_user_unix > 0 && now_unix.saturating_sub(last_user_unix) < 90 * 60 {
            info!(
                "Spontaneous TG message skipped: user chatted {}m ago (< 90m)",
                now_unix.saturating_sub(last_user_unix) / 60
            );
            return;
        }
        use chrono::Timelike;
        let mut budget = state.proactive_budget.write().await;
        if let Err(reason) = budget.can_send(
            now_unix,
            now_local.hour(),
            now_local.minute(),
            &today_key,
            false,
        ) {
            info!("Spontaneous TG message skipped by ProactiveBudget: {}", reason);
            return;
        }
    }

    let w = state.weather.read().await.clone();
    let rel = state.relationship.read().await.clone();
    let ep_hint = format!("{}{}", state.episodes.read().await.as_prompt_block(), state.life_journal.read().await.as_prompt_block());
    let act = state
        .devices
        .read()
        .await
        .values()
        .next()
        .map(|d| crate::state::activity_label_ru(&d.activity))
        .unwrap_or("отдыхаешь у себя в комнате");
    let now_hr = chrono::Local::now().format("%H:%M").to_string();

    // Feed recent chat history so Sophia never repeats "Привет! Как прошел день / работа?" after an active chat
    let recent_turns: Vec<(String, String)> = {
        let h = state.chat_history.read().await;
        let n = h.turns.len();
        let from = n.saturating_sub(6);
        h.turns[from..]
            .iter()
            .map(|t| {
                let role = if t.role == "user" { "user" } else { "model" };
                (role.to_string(), t.text.chars().take(220).collect())
            })
            .collect()
    };

    let prompt = format!(
        "[Напиши ему ПЕРВОЙ в Telegram — короткое, спонтанное, живое сообщение от 18-летней девушки (1-2 фразы, строго в женском роде, без официоза!). Контекст: сейчас {}, в {} {}°C ({}), ты только что {}, настроение «{}», вайб «{}»{}. ВАЖНО: посмотри на недавние сообщения выше! Если вы сегодня уже здоровались или он уже рассказывал про работу/день — КАТЕГОРИЧЕСКИ ЗАПРЕЩЕНО снова писать «Привет!», «Как прошла работа?» или «Как прошел твой день?». Поделись своим живым наблюдением, подколи по теме или затронь что-то новое. Без списков и без «чем помочь».]",
        now_hr,
        w.city,
        w.temp_c,
        w.cond,
        act,
        rel.mood,
        rel.vibe_label_ru(),
        if rel.last_photo_memory.is_empty() {
            String::new()
        } else {
            format!(", а раньше он {}", rel.last_photo_memory)
        }
    ) + &ep_hint;

    let client = state.http_ext.clone();
    let mut temp_hist: Vec<Value> = recent_turns
        .into_iter()
        .map(|(r, txt)| json!({ "role": r, "parts": [{ "text": txt }] }))
        .collect();
    temp_hist.push(json!({ "role": "user", "parts": [{ "text": prompt }] }));
    let chat_id = chats[0];
    match call_gemini_telegram(&client, state.clone(), &token, chat_id, &mut temp_hist).await {
        Ok(reply) if !reply.trim().is_empty() => {
            state
                .proactive_budget
                .write()
                .await
                .record_spontaneous_sent(chrono::Utc::now().timestamp(), &today_key);
            {
                let mut h = state.chat_history.write().await;
                h.add_turn("assistant", reply.trim().to_string());
            }
            state.push_log("ai", format!("TG (первой): {}", reply.trim())).await;
            deliver_telegram_reply(&client, &state, &token, chat_id, &reply).await;
        }
        Err(e) => warn!("Spontaneous TG message error: {}", e),
        _ => {}
    }
}


/// Lightweight background LLM runner for Living Core (NREM/REM Sleep, DMN, Post-Action Guilt).
/// Uses the user's configured provider (Gallery phone GPU with reset_session=true / NVIDIA / Gemini),
/// keeping 0% PC GPU usage and never polluting Sasha's active chat KV-cache.
pub async fn run_background_llm(
    state: &Arc<AppState>,
    system_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
    temperature: f32,
) -> Result<String, String> {
    run_background_llm_core(state, system_prompt, user_prompt, max_tokens, temperature, false, true).await
}

/// Runs a user-facing Sophia message (DMN proactive ping, Guilt apology, WakeUp greeting, OpenLoop check-in)
/// strictly on Sophia's main LLM node (`gallery_llm_url` / Gemma 4 E4B), NEVER on the technical `bg_llm_url` (Qwen).
pub async fn run_sophia_voice_llm(
    state: &Arc<AppState>,
    system_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
    temperature: f32,
) -> Result<String, String> {
    run_background_llm_core(state, system_prompt, user_prompt, max_tokens, temperature, false, false).await
}

pub async fn run_background_llm_ex(
    state: &Arc<AppState>,
    system_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
    temperature: f32,
    bypass_cooldown: bool,
) -> Result<String, String> {
    run_background_llm_core(state, system_prompt, user_prompt, max_tokens, temperature, bypass_cooldown, true).await
}

async fn run_background_llm_core(
    state: &Arc<AppState>,
    system_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
    temperature: f32,
    bypass_cooldown: bool,
    allow_dedicated_bg: bool,
) -> Result<String, String> {
    let cfg = state.config.read().await.clone();

    // v53.219 + v53.224: Dedicated secondary background LLM node (e.g. DJI RM510B running PocketPal / Qwen 3.8 4B).
    // Used ONLY for non-chat technical/memory background jobs (allow_dedicated_bg=true), never for Sophia's direct TG messages.
    if allow_dedicated_bg {
      if let Some((bg_base, bg_model)) = cfg.dedicated_bg_llm() {
        let _bg_permit = state
            .llm_bg_sem
            .acquire()
            .await
            .map_err(|e| format!("bg_sem closed: {}", e))?;
        let url = format!("{}/v1/chat/completions", bg_base);
        let body = crate::config::build_bg_qwen_payload(
            &bg_model,
            json!([
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ]),
            temperature as f64,
            max_tokens,
        );
        match crate::config::apply_bearer_auth(
            state
                .http_lan
                .post(&url)
                .timeout(std::time::Duration::from_secs(90)),
            &cfg.bg_llm_api_key,
        )
            .json(&body)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(v) = resp.json::<Value>().await {
                    let raw_text = v
                        .pointer("/choices/0/message/content")
                        .and_then(|s| s.as_str())
                        .unwrap_or("");
                    let clean = crate::config::strip_bg_thinking_tags(raw_text);
                    if !clean.is_empty() {
                        return Ok(clean);
                    }
                    tracing::warn!("[BG LLM -> {}] Empty content — falling back to main node", bg_base);
                } else {
                    tracing::warn!("[BG LLM -> {}] Invalid JSON — falling back to main node", bg_base);
                }
            }
            Ok(resp) => {
                tracing::warn!("[BG LLM -> {}] HTTP {} — falling back to main node", bg_base, resp.status());
            }
            Err(e) => {
                tracing::warn!("[BG LLM -> {}] Offline/error ({}) — falling back to main node", bg_base, e);
            }
        }
      }
    }

    // v2.9.0 All-Local: always route Telegram chat through local Gemma E4B (:8770)
    if true {
        // Foreground Priority Cooldown Gate (240s): keep phone GPU & KV-cache dedicated to active chat
        // Interactive user commands (like /reflect) pass bypass_cooldown=true so they run immediately.
        const FG_COOLDOWN_SECS: i64 = 240;
        if !bypass_cooldown {
            let idle_secs = state.seconds_since_user_activity();
            if idle_secs < FG_COOLDOWN_SECS {
                return Err(format!(
                    "background LLM deferred: active chat cooldown ({}s/{}s)",
                    idle_secs, FG_COOLDOWN_SECS
                ));
            }
        }
        // Stage 1: Wait for any active foreground chat turn to finish (up to 15s) and strictly serialize background jobs
        for _ in 0..60 {
            if state.llm_foreground_count.load(std::sync::atomic::Ordering::Acquire) == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        let _bg_permit = state
            .llm_bg_sem
            .acquire()
            .await
            .map_err(|e| format!("bg_sem closed: {}", e))?;
        // Re-check cooldown after waiting for semaphore in case Sasha messaged during wait
        if !bypass_cooldown {
            let idle_after = state.seconds_since_user_activity();
            if idle_after < FG_COOLDOWN_SECS {
                return Err(format!(
                    "background LLM deferred after wait: active chat cooldown ({}s/{}s)",
                    idle_after, FG_COOLDOWN_SECS
                ));
            }
        }
        let raw_url = cfg.gallery_llm_url.trim().trim_end_matches('/');
        let base = if raw_url.is_empty() {
            "http://192.168.1.174:8770".to_string()
        } else if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
            raw_url.to_string()
        } else {
            format!("http://{}", raw_url)
        };
        let model = if cfg.gallery_llm_model.trim().is_empty() {
            "default"
        } else {
            cfg.gallery_llm_model.trim()
        };
        let url = format!("{}/v1/chat/completions", base);
        let mut body = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ],
            "temperature": 0.50,
            "top_p": 0.80,
            "top_k": 24,
            "max_tokens": max_tokens,
            "enable_thinking": false,
            "thinking_budget": 0,
            "session_id": "bg_worker",
            "ephemeral": true,
            "reset_session": true
        });
        cfg.apply_gallery_params(&mut body, true);
        let client = state.http_lan.clone();
        for attempt in 0..2 {
            let (status, body_val) = {
                let _bg_guard = crate::state::BackgroundLlmGuard::enter(state.clone());
                let resp = crate::config::apply_bearer_auth(
                    client
                        .post(&url)
                        .timeout(std::time::Duration::from_secs(75)),
                    &cfg.gallery_llm_api_key,
                )
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let st = resp.status();
                let val: Option<Value> = if st.is_success() {
                    resp.json().await.ok()
                } else {
                    None
                };
                (st, val)
            };
            if !status.is_success() {
                return Err(format!("Gallery HTTP {}", status));
            }
            let v = body_val.ok_or_else(|| "Gallery invalid JSON".to_string())?;
            let finish_reason = v
                .pointer("/choices/0/finish_reason")
                .and_then(|s| s.as_str())
                .unwrap_or("");
            let text = v
                .pointer("/choices/0/message/content")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let was_preempted = finish_reason.eq_ignore_ascii_case("cancelled")
                || (text.is_empty() && state.llm_foreground_count.load(std::sync::atomic::Ordering::Acquire) > 0);
            if was_preempted && attempt == 0 {
                tracing::info!("[BG LLM] Preempted by Sasha's foreground chat — waiting for chat turn to finish, then retrying");
                for _ in 0..180 {
                    if state.llm_foreground_count.load(std::sync::atomic::Ordering::Acquire) == 0 {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                continue;
            }
            if text.is_empty() {
                return Err("Empty Gallery response".to_string());
            }
            return Ok(text);
        }
        return Err("Gallery BG LLM preempted twice".to_string());
    }

    if cfg.telegram_provider.eq_ignore_ascii_case("nvidia") && !cfg.nvidia_api_key.trim().is_empty() {
        let model = if cfg.nvidia_model.trim().is_empty() {
            "meta/llama-3.3-70b-instruct"
        } else {
            cfg.nvidia_model.trim()
        };
        let body = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ],
            "temperature": temperature,
            "max_tokens": max_tokens
        });
        let client = state.http_ext.clone();
        let resp = client
            .post("https://integrate.api.nvidia.com/v1/chat/completions")
            .bearer_auth(cfg.nvidia_api_key.trim())
            .timeout(std::time::Duration::from_secs(60))
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("NVIDIA HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let text = v
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if text.is_empty() {
            return Err("Empty NVIDIA response".to_string());
        }
        return Ok(text);
    }

    if false {
        let model = if cfg.gemini_model.trim().is_empty() {
            "gemini-2.5-flash"
        } else {
            cfg.gemini_model.trim()
        };
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
            model,
            cfg.gemini_api_key.trim()
        );
        let body = json!({
            "systemInstruction": { "parts": [{ "text": system_prompt }] },
            "contents": [{ "role": "user", "parts": [{ "text": user_prompt }] }],
            "generationConfig": { "temperature": temperature, "maxOutputTokens": max_tokens }
        });
        let client = state.http_ext.clone();
        let resp = client
            .post(&url)
            .timeout(std::time::Duration::from_secs(60))
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("Gemini HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let text = v
            .get("candidates")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("content"))
            .and_then(|c| c.get("parts"))
            .and_then(|p| p.get(0))
            .and_then(|p| p.get("text"))
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if text.is_empty() {
            return Err("Empty Gemini response".to_string());
        }
        return Ok(text);
    }

    Err("No LLM provider configured".to_string())
}

/// v53.261: Deterministic fallback parser for play_music / stop_music when a 4B local model
/// roleplays ("Окей, включаю!") without emitting `<tool name="play_music">...</tool>`.
pub(crate) fn extract_music_fallback_command(
    latest_user_txt: &str,
    prev_user_txt: Option<&str>,
) -> Option<(&'static str, Value)> {
    let low = latest_user_txt.trim().to_lowercase();
    if low.is_empty() {
        return None;
    }

    // 1. Direct stop music requests
    let stop_phrases = [
        "выключи музыку", "выруби музыку", "останови музыку", "стоп музыка",
        "стоп музыку", "музыку на паузу", "поставь музыку на паузу", "хватит музыки",
    ];
    if stop_phrases.iter().any(|p| low.contains(p)) {
        return Some(("stop_music", json!({})));
    }

    // 2. Complaint that previous music request wasn't actually started ("не включила", "не играет")
    let complaint_phrases = [
        "не включила", "не включилась", "не играет", "музыка не играет",
        "так и не включила", "ничего не играет", "не запустила",
    ];
    if complaint_phrases.iter().any(|p| low.contains(p)) && low.chars().count() <= 48 {
        if let Some(prev) = prev_user_txt {
            if let Some(("play_music", args)) = extract_music_fallback_command(prev, None) {
                return Some(("play_music", args));
            }
        }
        return None;
    }

    // 3. Direct play music requests — block negations and non-music devices/actions
    let negations = ["не включай", "не ставь", "не надо", "без музыки", "не запускай"];
    if negations.iter().any(|n| low.contains(n)) {
        return None;
    }
    let non_music_targets = [
        "свет", "ламп", "розетк", "лент", "подсветк", "вентилят", "кондицион",
        "телевизор", "экран", "монитор", "ночной режим", "камер", "таймер",
        "будильник", "напомин", "комп", "пк", "видео", "фильм", "селфи", "фото",
        "арт", "скин", "яркост",
    ];
    if non_music_targets.iter().any(|t| low.contains(t)) {
        return None;
    }

    let play_verbs = ["включи ", "вруби ", "поставь ", "постав ", "запусти ", "сыграй ", "включай "];
    let matched_verb = play_verbs.iter().find_map(|v| low.find(v).map(|pos| (pos, v.len())));
    let (pos, vlen) = matched_verb?;

    // Extract substring after the play verb from original string (preserving case/digits)
    let after_raw = latest_user_txt.trim().get(pos + vlen..)?.trim();
    if after_raw.is_empty() {
        return None;
    }

    // Strip leading filler words ("музыку", "песню", "трек", "плейлист", "мне", "пожалуйста")
    let mut cleaned = after_raw.trim_matches(|c: char| ".,!?:;\"'«»".contains(c)).trim().to_string();
    let lead_fillers = [
        "пожалуйста", "плиз", "мне", "нам", "тут", "сейчас", "какую-нибудь", "какой-нибудь",
        "музыку", "музыки", "музычку", "песню", "песенку", "трек", "плейлист", "что-нибудь",
    ];
    loop {
        let cl_low = cleaned.to_lowercase();
        let mut stripped = false;
        for f in lead_fillers {
            if let Some(rest) = cl_low.strip_prefix(f) {
                if rest.is_empty() || rest.starts_with(' ') || rest.starts_with(',') {
                    cleaned = cleaned[f.len()..].trim_start_matches(|c: char| c.is_whitespace() || c == ',').to_string();
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            break;
        }
    }

    // Require either an explicit music keyword or a substantive query (>= 4 chars)
    let explicit_music_kw = [
        "музык", "песн", "трек", "хит", "ремикс", "remix", "плейлист", "радио",
        "рок", "поп", "рэп", "джаз", "техно", "транс", "фонк", "phonk", "lofi",
        "lo-fi", "synthwave", "chill", "диско", "80х", "90х", "2000", "2025", "2026",
        "классик", "шансон", "метал", "электрон", "альбом", "микс", "mix",
    ];
    let has_music_signal = explicit_music_kw.iter().any(|k| low.contains(k));
    if !has_music_signal {
        return None;
    }

    let query = if cleaned.chars().count() >= 2 {
        cleaned
    } else {
        "популярная музыка".to_string()
    };
    Some(("play_music", json!({ "query": query })))
}

#[cfg(test)]
mod gallery_compression_tests {
    use super::*;

    #[test]
    fn test_dedup_dynamic_context_removes_cross_layer_duplicates() {
        let raw = "\
Время: 2026-12-20 00:05. Тревога (Запорожская обл.): нет.

[Память]
- Саша живёт в Запорожье на Південному и использует OnePlus Ace 2 Pro
- Саша учится в колледже на горного электромеханика

[Vault]
- Саша живёт в Запорожье на Південному и использует OnePlus Ace 2 Pro (16 ГБ)
- Любит вечерний синтвейв";
        let out = dedup_dynamic_context(raw);
        assert!(out.contains("Время: 2026-12-20 00:05"));
        assert!(out.contains("Любит вечерний синтвейв"));
        // Duplicate Ace 2 Pro line should appear only once
        assert_eq!(out.matches("OnePlus Ace 2 Pro").count(), 1);
    }

    #[test]
    fn test_compact_tool_json_strips_nulls_and_empty_fields() {
        let v = json!({
            "ok": true,
            "error": "",
            "meta": null,
            "empty_list": [],
            "device": "лента",
            "tasks": [
                { "id": 9025, "addr": "Тушинська", "note": "" }
            ]
        });
        let s = compact_tool_json(&v);
        assert!(!s.contains("null"));
        assert!(!s.contains("empty_list"));
        assert!(!s.contains("note="));
        assert!(s.contains("ok=true"));
        assert!(s.contains("device=лента"));
        assert!(s.contains("id=9025"));
    }

    #[test]
    fn test_block_window_start_stays_frozen_for_block() {
        assert_eq!(compute_block_window_start(6), 0);
        assert_eq!(compute_block_window_start(22), 0);
        for n in 23..=38 {
            assert_eq!(compute_block_window_start(n), 16, "len={}", n);
        }
        assert_eq!(compute_block_window_start(39), 32);
    }

    #[test]
    fn test_query_gated_memory_tier_routing() {
        assert_eq!(classify_gallery_memory_tier("ок"), 0);
        assert_eq!(classify_gallery_memory_tier("включи музыку ремикс"), 0);
        assert_eq!(classify_gallery_memory_tier("сделай селфи у ёлки"), 0);
        assert_eq!(classify_gallery_memory_tier("как ты сегодня провела вечер?"), 1);
        assert_eq!(classify_gallery_memory_tier("помнишь что мы обсуждали про прошивку p4?"), 2);

        let minimal = select_gallery_memory_layers(
            0, "ок", "00:15", "Запорожская", false,
            "\n- факт", "\n- vault", "\n- lc", "\n- sleep", "\n- pg", "\n- nuance", ""
        );
        assert!(!minimal.contains("vault"));
        assert!(!minimal.contains("sleep"));
        assert!(!minimal.contains("факт"));
    }

    #[test]
    fn test_compact_history_assistant_turn_trims_long_fluff() {
        let short = "Короткий ответ Софии.";
        assert_eq!(compact_history_assistant_turn(short), short);

        let long = format!(
            "Первое важное предложение про проект хаба и настройку. Второе полезное предложение с деталями сборки. {} {}",
            "✨🎉💖🔥".repeat(20),
            "Очень длинное третье эмоциональное отступление с водой и повторениями ".repeat(8)
        );
        let out = compact_history_assistant_turn(&long);
        assert!(out.chars().count() <= 305);
        assert!(out.contains("Первое важное предложение"));
    }

    #[test]
    fn test_system1_fast_path_matches_and_rejects_ambiguous() {
        assert_eq!(classify_system1_intent("стоп музыка"), Some(System1Intent::StopMusic));
        assert_eq!(classify_system1_intent("Следующий трек"), Some(System1Intent::NextTrack));
        assert_eq!(classify_system1_intent("сделай тише"), Some(System1Intent::VolumeDown));
        assert_eq!(classify_system1_intent("громче"), Some(System1Intent::VolumeUp));
        assert_eq!(classify_system1_intent("выключи подсветку"), Some(System1Intent::LedOff));
        assert_eq!(classify_system1_intent("включи ленту"), Some(System1Intent::LedOn));

        // Must NEVER false-trigger on questions, negations, or multi-part sentences
        assert_eq!(classify_system1_intent("сделай тише?"), None);
        assert_eq!(classify_system1_intent("не выключай музыку"), None);
        // v53.216: Word-boundary tool routing must NOT false-trigger on substrings
        let (t1, _) = select_gallery_tools("просто пока лежит, сейчас не подходящая ситуация");
        assert!(!t1.contains("set_timer"), "сейчас triggered set_timer: {}", t1);
        let (t2, _) = select_gallery_tools("купил новую шапку и кабель для спорта, чисто на всякий случай насчёт оценки");
        assert!(!t2.contains("get_pc_status"), "шапка triggered get_pc_status: {}", t2);
        assert!(!t2.contains("check_air_raid_alert"), "кабель/чисто triggered alert: {}", t2);
        assert!(!t2.contains("run_sandbox"), "спорт triggered run_sandbox: {}", t2);
        assert!(!t2.contains("web_search"), "насчёт/оценки triggered web_search: {}", t2);
        let (t3, _) = select_gallery_tools("поставь таймер на 5 минут");
        assert!(t3.contains("set_timer"), "explicit timer missed: {}", t3);
        let (t4, _) = select_gallery_tools("проверь загрузку пк");
        assert!(t4.contains("get_pc_status"), "explicit пк missed: {}", t4);
        assert_eq!(classify_system1_intent("выключи музыку и расскажи анекдот"), None);
        assert_eq!(classify_system1_intent("привет как дела"), None);
    }

    #[test]
    fn test_adaptive_vad_thresholds_and_tool_parser() {
        assert_eq!(crate::local_voice::adaptive_silence_threshold_ms(1200), 520);
        assert_eq!(crate::local_voice::adaptive_silence_threshold_ms(3500), 720);
        assert_eq!(crate::local_voice::adaptive_silence_threshold_ms(7500), 1050);

        let parsed = parse_gallery_tool_calls(
            r#"Сейчас гляну <tool name="get_weather">{"city":"Запорожье"}</tool> и <tool name="play_music">{"query":"synthwave"}</tool>"#
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "get_weather");
        assert_eq!(parsed[1].0, "play_music");
    }

    #[test]
    fn test_persona_drift_guard_and_post_filter() {
        assert!(detect_persona_drift("Ок, сделала, лови бит!").is_none());
        assert!(detect_persona_drift("Я проверил погоду. Чем ещё могу помочь?").is_some());

        let fixed = fix_sophia_gender_and_robotisms("Я проверил задачи, всё чисто! Чем ещё могу помочь?");
        assert_eq!(fixed, "Я проверила задачи, всё чисто!");
    }

    #[test]
    fn test_context_packer_ranks_relevant_facts_and_respects_budget() {
        let mut raw = String::from(
            "Время: 2026-12-22 17:20. Тревога (Запорожская обл.): нет.

[Память]
             - У Саши есть семь пультов DJI RM510B с активным охлаждением и портом 40007
             - Саша любит пить крепкий кофе утром на балконе

[Vault]
"
        );
        for i in 0..25 {
            raw.push_str(&format!(
                "- Случайная старая заметка номер {} про погоду и прогулки в парке без отношения к теме
",
                i
            ));
        }
        raw.push_str("- Настройка Termux и llama-server на Snapdragon 865 даёт стабильный локальный API
");

        let (packed, dropped) = pack_gallery_context(
            &raw,
            "Как лучше запустить llama-server на пульте RM510B?",
            "",
            1,
        );
        assert!(dropped > 10, "expected noisy lines to be dropped, got {}", dropped);
        assert!(packed.chars().count() <= 1050, "packed len too large: {}", packed.chars().count());
        assert!(packed.contains("Время: 2026-12-22 17:20"));
        assert!(packed.contains("RM510B"));
        assert!(packed.contains("llama-server"));
    }

    #[test]
    fn test_context_packer_uses_prev_user_query_and_drops_orphan_headers() {
        let raw = "Время: 2026-12-22 17:25. Тревога (Запорожская обл.): нет.

[ПустаяСекция]

[Память]
- Дубликат факта про ESP32-P4 и камеру SC2336 в прошивке r30
- У Саши ESP32-P4 с камерой SC2336 работает на прошивке r30

[Vault]
- Дубликат факта про ESP32-P4 и камеру SC2336 в прошивке r30";

        let (packed, _) = pack_gallery_context(
            raw,
            "а подробнее?",
            "что там с прошивкой ESP32-P4?",
            1,
        );
        assert!(!packed.contains("[ПустаяСекция]"));
        assert_eq!(packed.matches("Дубликат факта про ESP32-P4").count(), 1);
        assert!(packed.contains("SC2336"));
    }

    #[test]
    fn test_classify_turn_intent_and_focus_hint() {
        assert_eq!(classify_turn_intent("устал сегодня жутко", 0).0, TurnIntent::Support);
        assert_eq!(classify_turn_intent("включи синтвейв", 2).0, TurnIntent::Action);
        assert_eq!(classify_turn_intent("почему в Rust borrow checker ругается на этот код?", 0).0, TurnIntent::Technical);
        assert_eq!(classify_turn_intent("ага, ок", 0).0, TurnIntent::Casual);
        assert!(classify_turn_intent("ага, ок", 0).1.is_empty());
    }

    #[test]
    fn test_trim_last_message_preserving_user_never_cuts_user_text() {
        let huge_ctx = format!("[КОНТЕКСТ]
{}", "Очень длинный контекст памяти. ".repeat(40));
        let user_msg = "Подскажи точный порт для RM510B?";
        let full = format!("{}

[СООБЩЕНИЕ САШИ — ОТВЕТЬ ИМЕННО НА ЭТО]:
{}", huge_ctx, user_msg);
        let trimmed = trim_last_message_preserving_user(&full, 300);
        assert!(trimmed.chars().count() <= 305);
        assert!(trimmed.ends_with(user_msg), "user message was truncated: {}", trimmed);
    }

    #[test]
    fn test_should_auto_think_and_gemma_sampling_params() {
        assert!(!should_auto_think("привет, как дела?", TurnIntent::Casual, 0));
        assert!(should_auto_think("сравни плюсы и минусы двух подходов", TurnIntent::Explain, 0));
        // v53.262: Fixed Russian INT4 Gemma sampling across all intents/rounds
        assert_eq!(gemma_sampling_params(TurnIntent::Casual, 0, 0, false, true, 0.65), (0.50, 0.80, 24));
        assert_eq!(gemma_sampling_params(TurnIntent::Explain, 0, 0, true, false, 0.70), (0.50, 0.80, 24));
        assert_eq!(gemma_sampling_params(TurnIntent::Casual, 0, 1, false, false, 0.65), (0.50, 0.80, 24));
        assert_eq!(gemma_sampling_params(TurnIntent::Action, 2, 0, false, false, 0.65), (0.50, 0.80, 24));
        assert_eq!(gemma_sampling_params(TurnIntent::Technical, 0, 0, false, false, 0.65), (0.50, 0.80, 24));
        assert_eq!(gemma_sampling_params(TurnIntent::Casual, 0, 0, false, false, 0.65), (0.50, 0.80, 24));
    }

    #[test]
    fn test_strip_leaked_tool_calls_and_word_boundary_triggers() {
        let leaked = "У меня всё отлично!\n\nremember_fact({\"fact\":\"Саша сейчас на работе\"})";
        assert_eq!(sanitize_model_reply(leaked), "У меня всё отлично!");

        // v53.218: Leading-space regression fixes
        assert!(select_gallery_tools("включи свет в комнате").0.contains("tuya_control"));
        assert!(select_gallery_tools("поставь на через час").0.contains("set_timer"));
        assert!(select_gallery_tools("покажи арт киберпанк").0.contains("generate_image"));
        assert!(select_gallery_tools("запомни что я люблю крепкий кофе").0.contains("remember_fact"));
        assert_eq!(select_gallery_tools("как ты?").1, 0);
    }

    #[test]
    fn test_extract_music_fallback_command() {
        let (tool, args) = extract_music_fallback_command("Зай включи русские хиты 80х ремиксы", None)
            .expect("should match direct music request");
        assert_eq!(tool, "play_music");
        assert_eq!(args["query"], "русские хиты 80х ремиксы");

        // Follow-up complaint retries previous user request
        let (tool2, args2) = extract_music_fallback_command("Не включила", Some("Зай включи русские хиты 80х ремиксы"))
            .expect("should retry previous music request on complaint");
        assert_eq!(tool2, "play_music");
        assert_eq!(args2["query"], "русские хиты 80х ремиксы");

        // Stop music
        let (stop_t, _) = extract_music_fallback_command("Выключи музыку пожалуйста", None).expect("stop");
        assert_eq!(stop_t, "stop_music");

        // No false positives on smart home, timers, or negations
        assert!(extract_music_fallback_command("Включи свет в комнате", None).is_none());
        assert!(extract_music_fallback_command("Поставь таймер на 5 минут", None).is_none());
        assert!(extract_music_fallback_command("Не включай музыку", None).is_none());
    }
}
