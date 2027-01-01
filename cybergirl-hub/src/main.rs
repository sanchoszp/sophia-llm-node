mod alerts;
mod audio;
mod config;
mod diary;
mod episodes;
mod life_journal;
mod watch_together;
mod dj_visualizer;
mod gemini;
mod lipsync;
mod lipsync_assets;
mod music;
mod nightmare;
mod pc_tools;
mod state;
mod gallery_router;
mod telegram;
mod tg_channel;
mod weather;
mod web;
mod memory_auto;
mod proactive;
mod relationship;
mod gigaam_stt;
mod local_chat;
mod local_voice;
mod silero_onnx;
mod supertonic_onnx;
mod lora_flywheel;
mod dynamic_tools;
mod offline_wiki;
mod web_tools;
mod tuya;
mod tuya_local;
mod tg_features;
mod web_agent;
mod userside;
mod zoe_power;
mod task_map;
mod tg_mtproto;
mod living_core;
mod self_arch;
mod thought_stream;
mod consciousness;
mod sleep_memrl;
mod visual_life;
mod p4_cmd_center;
mod led_strip;
mod tool_runtime;
mod agi_engine;
mod llm_router;
mod memory_db;
mod conversation;

use std::net::SocketAddr;
use tracing::info;

#[cfg(target_os = "windows")]
#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(uPeriod: u32) -> u32;
}

#[cfg(target_os = "windows")]
#[link(name = "kernel32")]
extern "system" {
    fn SetConsoleCtrlHandler(
        handler: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn win_console_ctrl_handler(_ctrl_type: u32) -> i32 {
    music::stop_phone_music_sync();
    let _ = state::flush_debounced_writes_now();
    0 // Let Windows proceed with normal process termination
}

#[tokio::main]
async fn main() {
    #[cfg(target_os = "windows")]
    unsafe {
        timeBeginPeriod(1);
        SetConsoleCtrlHandler(Some(win_console_ctrl_handler), 1);
    }
    // Install rustls ring crypto provider for TLS WebSockets & HTTPS
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "cybergirl_hub=info,warn".into()),
        )
        .init();

    let state = state::AppState::new();
    state::spawn_disk_flusher();
    let (bind_addr, vitals_bind_addr, init_phone_url) = {
        let mut c = state.config.write().await;
        if c.vitals_api_token.trim().is_empty() {
            c.vitals_api_token = config::generate_vitals_token();
            let _ = c.save();
        }
        supertonic_onnx::set_runtime_defaults(&c.supertonic_voice, c.supertonic_steps, c.supertonic_speed);
        (c.bind_addr.clone(), c.vitals_bind_addr.clone(), c.gallery_llm_url.clone())
    };
    state.music.set_phone_url(init_phone_url).await;

    // Start background air raid alert monitor
    alerts::spawn_alert_monitor(state.clone());
    telegram::spawn_telegram_bot(state.clone());
    proactive::spawn_proactive_monitor(state.clone());
    tg_channel::spawn_channel_monitor(state.clone());
    // v2.9.6: Periodic Thermal Guard poller (every 45s reads :8770/health thermal_status & charging)
    {
        let st_th = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(45));
            loop {
                tick.tick().await;
                let base = st_th.config.read().await.gallery_llm_url.trim().trim_end_matches('/').to_string();
                if base.is_empty() {
                    continue;
                }
                let url = format!("{}/health", base);
                if let Ok(resp) = st_th.http_lan.get(&url).timeout(std::time::Duration::from_secs(4)).send().await {
                    if let Ok(v) = resp.json::<serde_json::Value>().await {
                        let thermal = v["thermal_status"].as_str().unwrap_or("unknown");
                        let charging = v["charging"].as_bool().unwrap_or(false);
                        st_th.llm_router.update_device_health(thermal, charging);
                    }
                }
            }
        });
    }
    // v2.9.6: Nightly Sleep Memory Consolidation (02:00-05:30 local, idle >15m, once per night) + 6h WAL checkpoint
    {
        let st_mem = state.clone();
        tokio::spawn(async move {
            use chrono::Timelike;
            let mut last_sleep_date = String::new();
            let mut ticks_since_compact: u32 = 0;
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(30 * 60));
            tick.tick().await; // skip immediate tick on boot
            loop {
                tick.tick().await;
                ticks_since_compact += 1;
                if ticks_since_compact >= 12 {
                    ticks_since_compact = 0;
                    let st_bg = st_mem.clone();
                    let _ = tokio::task::spawn_blocking(move || st_bg.memory_db.compact_and_checkpoint()).await;
                }
                let now = chrono::Local::now();
                let hr = now.hour();
                let today = now.format("%Y-%m-%d").to_string();
                if (2..=5).contains(&hr)
                    && last_sleep_date != today
                    && st_mem.seconds_since_user_activity() >= 900
                    && !st_mem.llm_router.thermal_paused.load(std::sync::atomic::Ordering::Relaxed)
                {
                    match crate::memory_db::run_sleep_consolidation(&st_mem, false).await {
                        Ok((arch, facts)) => {
                            last_sleep_date = today;
                            if arch > 0 || facts > 0 {
                                st_mem
                                    .push_log(
                                        "system",
                                        format!("🌙 Ночная консолидация памяти: {} эпизодов → {} фактов", arch, facts),
                                    )
                                    .await;
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
        });
    }
    dj_visualizer::spawn_dj_visualizer(state.clone());
    weather::spawn_weather_monitor(state.clone());
    life_journal::spawn_life_journal_loop(state.clone());
    watch_together::spawn_watch_together_loop(state.clone());
    tg_features::spawn_tg_features_loop(state.clone());
    web_agent::spawn_web_monitor_loop(state.clone());
    tuya::spawn_tuya_scheduler(state.clone());
    userside::spawn_userside_monitor(state.clone());
    zoe_power::spawn_zoe_outage_monitor(state.clone());
    living_core::spawn_living_core_loop(state.clone());
    thought_stream::spawn_thought_stream_loop(state.clone());
    consciousness::spawn_consciousness_loop(state.clone());
    sleep_memrl::spawn_sleep_compute_loop(state.clone());
    visual_life::spawn_visual_life_loop(state.clone());
    p4_cmd_center::spawn_p4_cmd_center_poller(state.clone());
    led_strip::spawn_led_sync_loop(state.clone());
    agi_engine::spawn_agi_background_loop(state.clone());

    // Spawn dedicated isolated port ONLY for /api/vitals (safe to port-forward behind public IP / reverse proxy)
    if !vitals_bind_addr.trim().is_empty() && vitals_bind_addr.trim() != bind_addr.trim() {
        let v_addr = vitals_bind_addr.clone();
        let v_state = state.clone();
        tokio::spawn(async move {
            match tokio::net::TcpListener::bind(&v_addr).await {
                Ok(v_listener) => {
                    info!("Isolated Vitals Webhook listening on {} (POST /api/vitals, token required)", v_addr);
                    let v_app = web::vitals_public_router(v_state);
                    if let Err(e) = axum::serve(
                        v_listener,
                        v_app.into_make_service_with_connect_info::<SocketAddr>(),
                    )
                    .await
                    {
                        tracing::error!("Vitals webhook server error: {}", e);
                    }
                }
                Err(e) => {
                    tracing::warn!("Failed to bind isolated vitals port {}: {}", v_addr, e);
                }
            }
        });
    }

    let app = web::router(state.clone());
    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .expect("Failed to bind TCP port (try another port in config.json)");

    println!("============================================================");
    println!("  CyberGirl Hub v2.9.0 (All-Local Gemma E4B + SQLite Memory + Supertonic 3)");
    println!("  Web UI:    http://127.0.0.1:8787");
    println!("  ESP32 WS:  ws://<IP_ВАШЕГО_ПК>:8787/ws/device");
    println!("  Vitals:    POST http://<IP>:{}/api/vitals (isolated, token auth)", vitals_bind_addr.rsplit(':').next().unwrap_or("8788"));
    println!("============================================================");
    info!("Listening on {}", bind_addr);

    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", "http://127.0.0.1:8787"])
            .spawn();
    }

    #[cfg(target_os = "windows")]
    {
        match launch_sophia_pet_exe() {
            Ok(msg) => info!("Desktop Pet auto-launch: {}", msg),
            Err(e) => info!("Desktop Pet auto-launch skipped: {}", e),
        }
    }

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("Server error");
}


pub fn launch_sophia_pet_exe() -> Result<String, String> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("sophia-pet.exe"));
        }
    }
    candidates.push(std::path::PathBuf::from("sophia-pet.exe"));
    for cand in candidates {
        if cand.exists() {
            match std::process::Command::new(&cand).spawn() {
                Ok(_) => return Ok(format!("Запущен {}", cand.display())),
                Err(e) => return Err(format!("Ошибка запуска {}: {}", cand.display(), e)),
            }
        }
    }
    Err("sophia-pet.exe не найден рядом с cybergirl-hub.exe".to_string())
}
