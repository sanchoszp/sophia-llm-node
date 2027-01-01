use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::sync::Arc;
use tokio::sync::{broadcast, RwLock};
use serde::Serialize;

use crate::config::{AppConfig, MemoryStore};
use crate::diary::DiaryStore;
use crate::music::MusicManager;
use crate::episodes::EpisodicMemory;
use crate::life_journal::LifeJournal;
use crate::relationship::RelationshipState;
use crate::weather::WeatherState;

#[derive(Debug, Clone, Serialize)]
pub struct AlertStatus {
    pub active: bool,
    pub partial: bool,
    pub region: String,
    pub source: String,
    pub changed_at: String,
    pub last_check: String,
    pub last_error: String,
}

impl Default for AlertStatus {
    fn default() -> Self {
        Self {
            active: false,
            partial: false,
            region: "Запорізька область".to_string(),
            source: "not checked yet".to_string(),
            changed_at: String::new(),
            last_check: String::new(),
            last_error: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub ip: String,
    pub state: String,
    pub emotion: String,
    pub connected_at: String,
    pub sd_ok: bool,
    pub skin: String,
    pub skins: Vec<String>,
    pub activity: String,
}

pub fn activity_label_ru(act: &str) -> &'static str {
    match act {
        "desk_work"  => "работает за своим неоновым компьютером",
        "reading"    => "читает книгу в кресле под тёплой лампой",
        "coffee"     => "пьёт горячий кофе на кухне у окна",
        "cooking"    => "готовит ужин на кухне",
        "gaming"     => "играет в приставку на диване с геймпадом",
        "relax_sofa" => "отдыхает на диване с голо-смартфоном",
        "balcony"    => "стоит на балконе и смотрит на ночной неоновый город",
        "tinkering"  => "паяет мини-дрона и электронику на верстаке",
        "workout"    => "делает растяжку и йогу на коврике в гостиной",
        "sleeping"   => "спит в своей кровати под пледом",
        "auto"       => "авторежим (сама ходит по квартире)",
        "off"        => "выключено (обычный портрет)",
        _            => "отдыхает у себя в квартире",
    }
}

/// v53.255: 2nd-person Russian phrasing strictly for Sophia's own LLM prompts so 4B/12K models
/// never confuse Sophia's virtual-apartment activity (e.g. gamepad/tinkering) with Sasha's actions.
pub fn activity_label_self_ru(act: &str) -> &'static str {
    match act {
        "desk_work"  => "работаешь за своим неоновым компьютером",
        "reading"    => "читаешь книгу в кресле под тёплой лампой",
        "coffee"     => "пьёшь горячий кофе на кухне у окна",
        "cooking"    => "готовишь ужин на кухне",
        "gaming"     => "играешь в приставку на диване с геймпадом",
        "relax_sofa" => "отдыхаешь на диване с голо-смартфоном",
        "balcony"    => "стоишь на балконе и смотришь на ночной неоновый город",
        "tinkering"  => "паяешь мини-дрона и электронику на верстаке",
        "workout"    => "делаешь растяжку и йогу на коврике в гостиной",
        "sleeping"   => "спишь в своей кровати под пледом",
        "auto"       => "живёшь в свободном ритме у себя в квартире",
        "off"        => "просто рядом на экране",
        _            => "отдыхаешь у себя в квартире",
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnTelemetry {
    pub time: String,
    pub source: String,
    pub stt_ms: u64,
    pub llm_ms: u64,
    pub tts_ms: u64,
    pub total_ms: u64,
    pub mem_tier: u8,
    pub tools_count: usize,
    pub reset_session: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub time: String,
    pub kind: String, // "user", "ai", "tool", "alert", "system"
    pub text: String,
}


#[derive(Debug, Clone, Serialize, Default)]
pub struct ThreatVisualEvent {
    pub id: u64,
    pub kind: String,
    pub label: String,
    pub summary: String,
    pub count: u32,
    pub severity: String,
    pub zone: String,
}


#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChatTurn {
    pub role: String, // "user" | "model"
    pub text: String,
    pub time: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct ChatHistoryStore {
    pub turns: Vec<ChatTurn>,
}

impl ChatHistoryStore {
    pub fn file_path() -> std::path::PathBuf {
        crate::config::data_dir().join("sophia_chat_history.json")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(store) = serde_json::from_str::<Self>(&raw) {
                return store;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let p = Self::file_path();
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = atomic_write_json(p, &json);
        }
    }

    pub fn add_turn(&mut self, role: &str, text: String) {
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        // v53.212: Normalize role ("model" -> "assistant") and cap consecutive unanswered assistant turns at 2
        let norm_role = if role == "model" { "assistant" } else { role };
        let now_str = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        if norm_role == "assistant" {
            let trailing_assistant = self
                .turns
                .iter()
                .rev()
                .take_while(|t| t.role != "user")
                .count();
            if trailing_assistant >= 2 {
                if let Some(last) = self.turns.last_mut() {
                    last.role = "assistant".to_string();
                    last.text = trimmed;
                    last.time = now_str;
                }
                self.save();
                return;
            }
        }
        self.turns.push(ChatTurn {
            role: norm_role.to_string(),
            text: trimmed,
            time: now_str,
        });
        if self.turns.len() > 24 {
            let excess = self.turns.len() - 24;
            self.turns.drain(0..excess);
        }
        self.save();
    }

    pub fn as_prompt_block(&self) -> String {
        if self.turns.is_empty() {
            return String::new();
        }
        let recent: Vec<String> = self
            .turns
            .iter()
            .rev()
            .take(8)
            .rev()
            .map(|t| {
                let who = if t.role == "user" { "Пользователь" } else { "София" };
                format!("[{}] {}: {}", t.time, who, t.text)
            })
            .collect();
        format!(
            "

[Последние реплики из прошлых диалогов (сохранены между перезапусками)]
{}",
            recent.join("
")
        )
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PhoneMusicState {
    pub playing: bool,
    pub vibe: u8,     // 1 = ClubRave (dance), 2 = GroovePop (groove), 3 = ChansonChill
    pub bpm: u16,     // 60..190
    pub energy: u8,   // 0..100
    pub bass: u8,     // 0..100
    pub updated_unix: i64,
}

pub struct AppState {
    pub config: RwLock<AppConfig>,
    pub memory: RwLock<MemoryStore>,
    pub memory_db: crate::memory_db::MemoryDb,
    pub llm_router: crate::llm_router::LlmRouterStats,
    pub diary: RwLock<DiaryStore>,
    pub chat_history: RwLock<ChatHistoryStore>,
    pub alert_status: RwLock<AlertStatus>,
    pub weather: RwLock<WeatherState>,
    pub relationship: RwLock<RelationshipState>,
    pub episodes: RwLock<EpisodicMemory>,
    pub life_journal: RwLock<LifeJournal>,
    pub devices: RwLock<HashMap<String, DeviceInfo>>,
    pub logs: RwLock<VecDeque<LogEntry>>,
    pub telemetry: RwLock<VecDeque<TurnTelemetry>>,
    pub tool_runtime: RwLock<crate::tool_runtime::ToolRuntime>,
    pub music: MusicManager,
    pub ota_firmware: RwLock<Option<Vec<u8>>>,
    pub dj_enabled: AtomicBool,
    pub dj_sensitivity: AtomicU32,
    pub voice_speaking_until_ms: AtomicU64,
    pub live_emotion: std::sync::Mutex<String>,
    pub live_emotion_seq: AtomicU64,
    pub live_reply_text: std::sync::Mutex<String>,
    pub live_reply_seq: AtomicU64,
    pub screen_copilot_enabled: AtomicBool,
    pub screen_copilot_interval_ms: AtomicU64,
    pub watch_together_enabled: AtomicBool,
    pub watch_together_interval_sec: AtomicU64,
    pub horizon: RwLock<crate::agi_engine::HorizonStore>,
    pub daily_timeline: RwLock<crate::agi_engine::DailyTimeline>,
    pub last_user_chat: RwLock<Option<std::time::Instant>>,
    pub chats_today: AtomicU32,
    pub chats_today_date: RwLock<String>,
    /// Text JSON commands sent to all connected ESP32 devices
    pub device_cmd_tx: broadcast::Sender<String>,
    /// Binary audio frames ([0x02]=voice, [0x03]=music/chime) sent to all connected ESP32 devices
    pub device_audio_tx: broadcast::Sender<Vec<u8>>,
    /// Text prompts injected into active Gemini Live sessions (for alerts/timers)
    pub announce_tx: broadcast::Sender<String>,
    /// Proactive companion triggers that open a fresh Gemini Live session even from idle
    pub proactive_tx: broadcast::Sender<String>,
    /// Real-time JSON events for Desktop Pet (/pet) & Browser Video Call (/call)
    pub pet_tx: broadcast::Sender<String>,
    pub latest_threat: RwLock<ThreatVisualEvent>,
    pub threat_seq: AtomicU64,
    pub tuya_schedules: RwLock<crate::tuya::TuyaScheduleStore>,
    pub vault: RwLock<crate::tg_features::VaultStore>,
    pub sky_history: RwLock<VecDeque<crate::tg_features::SkyHistoryItem>>,
    pub digest_enabled: AtomicBool,
    pub web_monitors: RwLock<crate::web_agent::WebMonitorStore>,
    pub last_research_text: RwLock<String>,
    pub living_core: RwLock<crate::living_core::LivingCoreState>,
    pub knowledge_graph: RwLock<crate::living_core::KnowledgeGraphStore>,
    pub self_arch: RwLock<crate::self_arch::SelfArchStore>,
    pub thought_stream: RwLock<crate::thought_stream::ThoughtStreamState>,
    pub consciousness: RwLock<crate::consciousness::ConsciousnessState>,
    pub sleep_memrl: RwLock<crate::sleep_memrl::SleepMemRlState>,
    pub p4_live_look_rgb565: RwLock<Vec<u8>>,
    pub p4_cmd_cache: RwLock<crate::p4_cmd_center::P4CmdCenterCache>,
    pub led_strip: RwLock<crate::led_strip::LedStripState>,
    pub phone_music: RwLock<PhoneMusicState>,
    pub led_tx: tokio::sync::broadcast::Sender<String>,
    /// Latest JPEG frame from ESP32-P4 OV02C10 camera ([0x05][JPEG] over /ws/device): (bytes, unix_ms, device_name)
    pub device_cam_jpeg: RwLock<Option<(Vec<u8>, u64, String)>>,
    pub device_cam_frames: AtomicU64,
    pub device_cam_last_desc: RwLock<String>,
    /// Stage 1 LLM gate: reference-counted active foreground chat turns (safe under overlapping messages).
    pub llm_foreground_count: std::sync::atomic::AtomicUsize,
    /// Stage 1 LLM gate: strictly serialize background LLM calls (1 permit) so local Gemma 4 E4B never stampedes.
    pub llm_bg_sem: Arc<tokio::sync::Semaphore>,
    /// True while a preemptable background LLM job (bg_worker / thought_stream) is actively in-flight on Gallery GPU.
    pub llm_bg_in_flight: AtomicBool,
    /// Unified Keep-Alive HTTP pool for LAN targets (phone AI Edge Gallery, ESP32, local LAN — bypasses system proxy).
    pub http_lan: reqwest::Client,
    /// Unified Keep-Alive HTTP pool for external APIs (Telegram, Gemini, NVIDIA, weather, alerts).
    pub http_ext: reqwest::Client,
    /// Unix timestamp (seconds) of Sasha's last foreground message (Telegram/Voice/Live) for background LLM cooldown gating.
    pub last_user_activity_unix: AtomicI64,
    /// Proactive interruption budget: quiet hours, daily cap, and exponential backoff on unanswered spontaneous messages.
    pub proactive_budget: RwLock<ProactiveBudget>,
}

#[derive(Debug, Clone)]
pub struct ProactiveBudget {
    pub day_key: String,
    pub sent_today: u32,
    pub unanswered_streak: u32,
    pub last_sent_unix: i64,
}

impl ProactiveBudget {
    pub const DAILY_CAP: u32 = 6;
    pub const BASE_COOLDOWN_SECS: i64 = 45 * 60; // 45 minutes
    pub const MAX_COOLDOWN_SECS: i64 = 6 * 3600; // 6 hours

    pub fn new() -> Self {
        Self {
            day_key: chrono::Local::now().format("%Y-%m-%d").to_string(),
            sent_today: 0,
            unanswered_streak: 0,
            last_sent_unix: 0,
        }
    }

    pub fn record_user_reply(&mut self) {
        self.unanswered_streak = 0;
    }

    pub fn cooldown_secs(&self) -> i64 {
        let shift = self.unanswered_streak.min(3);
        (Self::BASE_COOLDOWN_SECS.saturating_mul(1i64 << shift)).min(Self::MAX_COOLDOWN_SECS)
    }

    pub fn can_send(
        &mut self,
        now_unix: i64,
        local_hour: u32,
        local_min: u32,
        today_key: &str,
        is_critical: bool,
    ) -> Result<(), String> {
        if is_critical {
            return Ok(());
        }
        // Quiet night window: 00:30 .. 08:00 local time
        let mins = local_hour * 60 + local_min;
        if mins >= 30 && mins < 8 * 60 {
            return Err(format!("quiet night hours ({:02}:{:02})", local_hour, local_min));
        }
        if self.day_key != today_key {
            self.day_key = today_key.to_string();
            self.sent_today = 0;
        }
        if self.sent_today >= Self::DAILY_CAP {
            return Err(format!("daily proactive cap reached ({}/{})", self.sent_today, Self::DAILY_CAP));
        }
        if self.last_sent_unix > 0 {
            let elapsed = now_unix.saturating_sub(self.last_sent_unix);
            let required = self.cooldown_secs();
            if elapsed < required {
                return Err(format!(
                    "exponential backoff ({}s/{}s, streak={})",
                    elapsed, required, self.unanswered_streak
                ));
            }
        }
        Ok(())
    }

    pub fn record_spontaneous_sent(&mut self, now_unix: i64, today_key: &str) {
        if self.day_key != today_key {
            self.day_key = today_key.to_string();
            self.sent_today = 0;
        }
        self.sent_today = self.sent_today.saturating_add(1);
        self.unanswered_streak = self.unanswered_streak.saturating_add(1);
        self.last_sent_unix = now_unix;
    }
}

/// RAII guard that increments active foreground turns on enter and always decrements on Drop.
pub struct ForegroundLlmGuard(Arc<AppState>);

impl ForegroundLlmGuard {
    pub fn enter(state: Arc<AppState>) -> Self {
        state.llm_foreground_count.fetch_add(1, Ordering::AcqRel);
        Self(state)
    }
}

impl Drop for ForegroundLlmGuard {
    fn drop(&mut self) {
        self.0.llm_foreground_count.fetch_sub(1, Ordering::AcqRel);
    }
}

/// RAII guard marking a preemptable background Gallery LLM job as in-flight.
pub struct BackgroundLlmGuard(Arc<AppState>);

impl BackgroundLlmGuard {
    pub fn enter(state: Arc<AppState>) -> Self {
        state.llm_bg_in_flight.store(true, Ordering::Release);
        Self(state)
    }
}

impl Drop for BackgroundLlmGuard {
    fn drop(&mut self) {
        self.0.llm_bg_in_flight.store(false, Ordering::Release);
    }
}

impl AppState {
    /// v53.175: Safe foreground barge-in. If a preemptable background job (thought_stream / bg_worker)
    /// is occupying the phone GPU when Sasha sends a message, send a fast POST /v1/sessions/cancel
    /// so Sasha's reply doesn't sit 20-30s in engineLock queue. Background jobs automatically retry afterward.
    pub async fn preempt_bg_gallery_if_needed(&self) {
        if !self.llm_bg_in_flight.load(Ordering::Acquire) {
            return;
        }
        // Never cancel if another foreground chat turn is already active
        if self.llm_foreground_count.load(Ordering::Acquire) > 1 {
            return;
        }
        let (raw_url, gallery_api_key) = {
            let c = self.config.read().await;
            (c.gallery_llm_url.trim().trim_end_matches('/').to_string(), c.gallery_llm_api_key.clone())
        };
        if raw_url.is_empty() {
            return;
        }
        let base = if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
            raw_url
        } else {
            format!("http://{}", raw_url)
        };
        let cancel_url = format!("{}/v1/sessions/cancel", base);
        tracing::info!("[BargeIn] Preempting background Gallery LLM job for Sasha's foreground chat");
        let _ = crate::config::apply_bearer_auth(
            self.http_lan
                .post(&cancel_url)
                .timeout(std::time::Duration::from_millis(900)),
            &gallery_api_key,
        )
        .send()
        .await;
    }
}

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static DEBOUNCED_FLUSHER_STARTED: AtomicBool = AtomicBool::new(false);
static DEBOUNCED_WRITES: OnceLock<std::sync::Mutex<HashMap<std::path::PathBuf, String>>> = OnceLock::new();

fn debounced_writes_map() -> &'static std::sync::Mutex<HashMap<std::path::PathBuf, String>> {
    DEBOUNCED_WRITES.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn is_debounced_json_path(p: &std::path::Path) -> bool {
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(
        name,
        "chat_history.json"
            | "sophia_chat_history.json"
            | "living_core.json"
            | "thought_stream.json"
            | "sophia_sleep_memrl.json"
            | "sophia_consciousness.json"
            | "knowledge_graph.json"
            | "diary.json"
            | "episodes.json"
            | "life_journal.json"
            | "relationship.json"
    )
}

/// Flushes all pending debounced JSON writes to disk atomically (safe to call on shutdown or in tests).
pub fn flush_debounced_writes_now() -> usize {
    let drained: Vec<(std::path::PathBuf, String)> = {
        let Ok(mut map) = debounced_writes_map().lock() else {
            return 0;
        };
        if map.is_empty() {
            return 0;
        }
        map.drain().collect()
    };
    let count = drained.len();
    for (path, content) in drained {
        let _ = atomic_write_json_immediate(&path, &content);
    }
    count
}

/// Starts the background 3-second coalescing disk flusher for high-frequency JSON state files.
pub fn spawn_disk_flusher() {
    if DEBOUNCED_FLUSHER_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(3));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let has_pending = debounced_writes_map()
                .lock()
                .map(|m| !m.is_empty())
                .unwrap_or(false);
            if has_pending {
                let _ = tokio::task::spawn_blocking(flush_debounced_writes_now).await;
            }
        }
    });
}

/// Blackout-safe atomic write with 3-second debounced coalescing for high-frequency state JSON files.
/// Critical config/memory files (`config.json`, `memory.json`, etc.) always write immediately.
pub fn atomic_write_json<P: AsRef<std::path::Path>>(path: P, content: &str) -> std::io::Result<()> {
    let p = path.as_ref();
    if DEBOUNCED_FLUSHER_STARTED.load(Ordering::Acquire) && is_debounced_json_path(p) {
        if let Ok(mut map) = debounced_writes_map().lock() {
            map.insert(p.to_path_buf(), content.to_string());
            return Ok(());
        }
    }
    atomic_write_json_immediate(p, content)
}

/// Immediate blackout-safe atomic write: unique `<path>.tmp.<seq>` + `sync_all()`, saves `<path>.bak` of prior non-empty file, then replaces target.
pub fn atomic_write_json_immediate<P: AsRef<std::path::Path>>(path: P, content: &str) -> std::io::Result<()> {
    use std::ffi::OsString;
    use std::io::Write;
    let p = path.as_ref();
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = OsString::from(p.as_os_str());
    tmp_os.push(format!(".tmp.{}", seq));
    let tmp = std::path::PathBuf::from(tmp_os);

    let mut bak_os = OsString::from(p.as_os_str());
    bak_os.push(".bak");
    let bak = std::path::PathBuf::from(bak_os);

    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        let _ = f.sync_all();
    }
    if p.exists() {
        if let Ok(meta) = std::fs::metadata(p) {
            if meta.len() > 2 {
                let _ = std::fs::copy(p, &bak);
            }
        }
    }
    match std::fs::rename(&tmp, p) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = std::fs::remove_file(p);
            match std::fs::rename(&tmp, p) {
                Ok(()) => Ok(()),
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    Err(e)
                }
            }
        }
    }
}

impl AppState {
    pub fn new() -> Arc<Self> {
        let cfg = AppConfig::load();
        let wt_en = cfg.watch_together_enabled;
        let wt_int = cfg.watch_together_interval_sec.clamp(20, 600);
        let mem = MemoryStore::load();
        let diary = DiaryStore::load();
        let (device_cmd_tx, _) = broadcast::channel(128);
        let (device_audio_tx, _) = broadcast::channel(2048);
        let (announce_tx, _) = broadcast::channel(32);
        let (proactive_tx, _) = broadcast::channel(16);
        let (pet_tx, _) = broadcast::channel(64);

        Arc::new(Self {
            config: RwLock::new(cfg),
            memory: RwLock::new(mem),
            memory_db: crate::memory_db::MemoryDb::open_default(),
            llm_router: crate::llm_router::LlmRouterStats::default(),
            diary: RwLock::new(diary),
            chat_history: RwLock::new(ChatHistoryStore::load()),
            alert_status: RwLock::new(AlertStatus::default()),
            weather: RwLock::new(WeatherState::default()),
            relationship: RwLock::new(RelationshipState::load()),
            episodes: RwLock::new(EpisodicMemory::load()),
            life_journal: RwLock::new(LifeJournal::load()),
            devices: RwLock::new(HashMap::new()),
            logs: RwLock::new(VecDeque::with_capacity(200)),
            telemetry: RwLock::new(VecDeque::with_capacity(32)),
            tool_runtime: RwLock::new(crate::tool_runtime::ToolRuntime::new()),
            music: MusicManager::new(),
            ota_firmware: RwLock::new(None),
            dj_enabled: AtomicBool::new(true),
            dj_sensitivity: AtomicU32::new(1.0f32.to_bits()),
            voice_speaking_until_ms: AtomicU64::new(0),
            live_emotion: std::sync::Mutex::new("neutral".to_string()),
            live_emotion_seq: AtomicU64::new(0),
            live_reply_text: std::sync::Mutex::new(String::new()),
            live_reply_seq: AtomicU64::new(0),
            screen_copilot_enabled: AtomicBool::new(false),
            screen_copilot_interval_ms: AtomicU64::new(2000),
            watch_together_enabled: AtomicBool::new(wt_en),
            watch_together_interval_sec: AtomicU64::new(wt_int),
            horizon: RwLock::new(crate::agi_engine::HorizonStore::load()),
            daily_timeline: RwLock::new(crate::agi_engine::DailyTimeline::load()),
            last_user_chat: RwLock::new(None),
            chats_today: AtomicU32::new(0),
            chats_today_date: RwLock::new(chrono::Local::now().format("%Y-%m-%d").to_string()),
            device_cmd_tx,
            device_audio_tx,
            announce_tx,
            proactive_tx,
            pet_tx,
            latest_threat: RwLock::new(ThreatVisualEvent::default()),
            threat_seq: AtomicU64::new(0),
            tuya_schedules: RwLock::new(crate::tuya::TuyaScheduleStore::load()),
            vault: RwLock::new(crate::tg_features::VaultStore::load()),
            sky_history: RwLock::new(VecDeque::with_capacity(80)),
            digest_enabled: AtomicBool::new(true),
            web_monitors: RwLock::new(crate::web_agent::WebMonitorStore::load()),
            last_research_text: RwLock::new(String::new()),
            living_core: RwLock::new(crate::living_core::LivingCoreState::load()),
            knowledge_graph: RwLock::new(crate::living_core::KnowledgeGraphStore::load()),
            self_arch: RwLock::new(crate::self_arch::SelfArchStore::load()),
            thought_stream: RwLock::new(crate::thought_stream::ThoughtStreamState::load()),
            consciousness: RwLock::new(crate::consciousness::ConsciousnessState::load()),
            sleep_memrl: RwLock::new(crate::sleep_memrl::SleepMemRlState::load()),
            p4_live_look_rgb565: RwLock::new(crate::visual_life::load_saved_live_look()),
            p4_cmd_cache: RwLock::new(crate::p4_cmd_center::P4CmdCenterCache::default()),
            led_strip: RwLock::new(crate::led_strip::LedStripState::default()),
            phone_music: RwLock::new(PhoneMusicState::default()),
            led_tx: crate::led_strip::new_led_channel(),
            device_cam_jpeg: RwLock::new(None),
            device_cam_frames: AtomicU64::new(0),
            device_cam_last_desc: RwLock::new(String::new()),
            llm_foreground_count: std::sync::atomic::AtomicUsize::new(0),
            llm_bg_sem: Arc::new(tokio::sync::Semaphore::new(1)),
            llm_bg_in_flight: AtomicBool::new(false),
            http_lan: reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(std::time::Duration::from_secs(10))
                .timeout(std::time::Duration::from_secs(120))
                .pool_idle_timeout(std::time::Duration::from_secs(20))
                .pool_max_idle_per_host(8)
                .tcp_keepalive(std::time::Duration::from_secs(30))
                .user_agent("CyberGirl-Hub/1.0")
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            http_ext: reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(15))
                .timeout(std::time::Duration::from_secs(120))
                .pool_idle_timeout(std::time::Duration::from_secs(90))
                .pool_max_idle_per_host(12)
                .tcp_keepalive(std::time::Duration::from_secs(30))
                .user_agent("CyberGirl-Hub/1.0")
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            last_user_activity_unix: AtomicI64::new(0),
            proactive_budget: RwLock::new(ProactiveBudget::new()),
        })
    }

    #[allow(dead_code)]
    pub async fn emit_threat_visual(&self, kind: &str, label: &str, summary: &str, count: u32) -> ThreatVisualEvent {
        self.emit_threat_visual_ex(kind, label, summary, count, "critical", "Запорожье (город)").await
    }

    pub async fn emit_threat_visual_ex(
        &self,
        kind: &str,
        label: &str,
        summary: &str,
        count: u32,
        severity: &str,
        zone: &str,
    ) -> ThreatVisualEvent {
        let id = self.threat_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let ev = ThreatVisualEvent {
            id,
            kind: kind.to_string(),
            label: label.to_string(),
            summary: summary.to_string(),
            count: count.clamp(1, 6),
            severity: severity.to_string(),
            zone: zone.to_string(),
        };
        *self.latest_threat.write().await = ev.clone();
        if severity.eq_ignore_ascii_case("CRITICAL") || severity.eq_ignore_ascii_case("HIGH") {
            let txt = if label.trim().is_empty() {
                summary.to_string()
            } else if summary.trim().is_empty() {
                label.to_string()
            } else {
                format!("{}: {}", label.trim(), summary.trim())
            };
            self.send_device_json(&serde_json::json!({
                "type": "sky_critical",
                "active": true,
                "text": txt
            }));
        }
        {
            let mut h = self.sky_history.write().await;
            crate::tg_features::push_sky_history(&mut h, severity, zone, summary);
        }
        ev
    }

    pub async fn push_telemetry(&self, entry: TurnTelemetry) {
        let mut q = self.telemetry.write().await;
        if q.len() >= 30 {
            q.pop_front();
        }
        q.push_back(entry);
    }

    pub async fn push_log(&self, kind: &str, text: impl Into<String>) {
        let txt = text.into();
        if kind == "ai" {
            let clean = txt
                .strip_prefix("Call/Pet: ")
                .or_else(|| txt.strip_prefix("Call: "))
                .or_else(|| txt.strip_prefix("TG: "))
                .or_else(|| txt.strip_prefix("Telegram: "))
                .unwrap_or(&txt)
                .trim();
            if !clean.is_empty() {
                let full: String = clean.chars().take(1200).collect();
                if let Ok(mut g) = self.live_reply_text.lock() {
                    *g = full;
                }
                self.live_reply_seq.fetch_add(1, Ordering::Relaxed);
            }
        }
        let entry = LogEntry {
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            kind: kind.to_string(),
            text: txt,
        };
        let mut logs = self.logs.write().await;
        if logs.len() >= 150 {
            logs.pop_front();
        }
        logs.push_back(entry);
    }

    pub fn mark_voice_speaking_ms(&self, duration_ms: u64) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let target = now_ms.saturating_add(duration_ms);
        let prev = self.voice_speaking_until_ms.load(Ordering::Relaxed);
        if target > prev {
            self.voice_speaking_until_ms.store(target, Ordering::Relaxed);
        }
    }

    pub fn is_voice_speaking_now(&self) -> bool {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        now_ms < self.voice_speaking_until_ms.load(Ordering::Relaxed)
    }

    pub fn send_device_json(&self, val: &serde_json::Value) {
        if val.get("type").and_then(|v| v.as_str()) == Some("emotion") {
            if let Some(em) = val.get("emotion").and_then(|v| v.as_str()) {
                if let Ok(mut g) = self.live_emotion.lock() {
                    *g = em.to_string();
                }
                self.live_emotion_seq.fetch_add(1, Ordering::Relaxed);
            }
        }
        if let Ok(s) = serde_json::to_string(val) {
            let _ = self.device_cmd_tx.send(s);
        }
    }

    /// Streams a synthesized 24kHz mono s16le PCM buffer to ESP32 devices as type 0x03 (chime/music)
    pub async fn stream_chime_pcm(&self, pcm_bytes: Vec<u8>) {
        let chunk_bytes = 1920; // 40ms @ 24kHz mono s16le
        let mut next_send = tokio::time::Instant::now() - std::time::Duration::from_millis(160);

        for chunk in pcm_bytes.chunks(chunk_bytes) {
            let now = tokio::time::Instant::now();
            if next_send > now {
                tokio::time::sleep_until(next_send).await;
            }
            let mut frame = Vec::with_capacity(1 + chunk.len());
            frame.push(0x03u8);
            frame.extend_from_slice(chunk);
            let _ = self.device_audio_tx.send(frame);
            let dur = std::time::Duration::from_micros((chunk.len() as u64 * 1_000_000) / 48_000);
            next_send += dur;
        }
    }

    pub fn seconds_since_user_activity(&self) -> i64 {
        let last = self.last_user_activity_unix.load(Ordering::Relaxed);
        if last <= 0 {
            return i64::MAX;
        }
        chrono::Utc::now().timestamp().saturating_sub(last).max(0)
    }

    pub async fn record_user_interaction(&self) {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let mut date_guard = self.chats_today_date.write().await;
        if *date_guard != today {
            *date_guard = today;
            self.chats_today.store(1, Ordering::Relaxed);
        } else {
            self.chats_today.fetch_add(1, Ordering::Relaxed);
        }
        *self.last_user_chat.write().await = Some(std::time::Instant::now());
        self.last_user_activity_unix
            .store(chrono::Utc::now().timestamp(), Ordering::Relaxed);
        self.proactive_budget.write().await.record_user_reply();
    }

    pub async fn living_mood_summary(&self) -> (String, String) {
        use chrono::Timelike;
        let hr = chrono::Local::now().hour();
        let chats = self.chats_today.load(Ordering::Relaxed);
        let mins_since = {
            let g = self.last_user_chat.read().await;
            g.map(|t| t.elapsed().as_secs() / 60)
        };
        let w = self.weather.read().await.clone();
        let mood = if hr < 6 {
            "сонная, но уютная (глубокая ночь)"
        } else if w.cond == "rain" || w.cond == "storm" {
            "уютно-романтичная (за окном дождь)"
        } else if mins_since.map(|m| m > 180).unwrap_or(false) && hr >= 11 && hr <= 22 {
            "немного соскучилась, рада снова поболтать"
        } else if chats >= 5 {
            "бодрая и игривая (много общаемся сегодня)"
        } else if hr >= 6 && hr < 11 {
            "свежая утренняя, бодрая"
        } else {
            "тёплая, живая и внимательная"
        };
        let sign = if w.temp_c > 0 { "+" } else { "" };
        let weather_ru = match w.cond.as_str() {
            "rain" => "дождь",
            "storm" => "гроза",
            "snow" => "снег",
            "fog" => "туман",
            "clouds" => "облачно",
            _ => "ясно",
        };
        let block = format!(
            "

[Живое состояние Софии и погода за окном]
Твоё настроение сейчас: {}.
Погода в городе {}: {}{}°C, {}.
Диалогов сегодня: {}.{}",
            mood,
            w.city,
            sign,
            w.temp_c,
            weather_ru,
            chats,
            if hr < 5 {
                " Сейчас глубокая ночь — можешь мягко и с заботой подмечать, если пользователь засиделся."
            } else {
                ""
            }
        );
        (mood.to_string(), block)
    }
}


#[cfg(test)]
mod proactive_budget_tests {
    use super::*;

    #[test]
    fn test_proactive_budget_quiet_hours_backoff_and_reset() {
        let mut b = ProactiveBudget {
            day_key: "2026-12-20".into(),
            sent_today: 0,
            unanswered_streak: 0,
            last_sent_unix: 0,
        };
        // Quiet hours 00:30..08:00 block non-critical, allow critical
        assert!(b.can_send(10_000, 2, 15, "2026-12-20", false).is_err());
        assert!(b.can_send(10_000, 2, 15, "2026-12-20", true).is_ok());
        // Daytime allowed initially
        assert!(b.can_send(10_000, 12, 0, "2026-12-20", false).is_ok());
        b.record_spontaneous_sent(10_000, "2026-12-20");
        assert_eq!(b.sent_today, 1);
        assert_eq!(b.unanswered_streak, 1);
        assert_eq!(b.cooldown_secs(), 90 * 60); // 45m * 2^1
        // Too soon after 1st unanswered -> blocked
        assert!(b.can_send(10_000 + 60 * 60, 13, 0, "2026-12-20", false).is_err());
        // After 90m -> allowed
        assert!(b.can_send(10_000 + 90 * 60, 13, 30, "2026-12-20", false).is_ok());
        b.record_spontaneous_sent(10_000 + 90 * 60, "2026-12-20");
        assert_eq!(b.cooldown_secs(), 180 * 60); // 45m * 2^2
        // User replies -> streak resets to 0 (45m base)
        b.record_user_reply();
        assert_eq!(b.unanswered_streak, 0);
        assert_eq!(b.cooldown_secs(), 45 * 60);
        // Daily cap check
        b.sent_today = ProactiveBudget::DAILY_CAP;
        assert!(b.can_send(50_000, 18, 0, "2026-12-20", false).is_err());
        // Next day resets daily cap
        assert!(b.can_send(90_000, 10, 0, "2026-12-21", false).is_ok());
    }

    #[test]
    fn test_debounced_json_coalescing_and_flush() {
        let tmp_dir = std::env::temp_dir().join("cybergirl_hub_debounce_test");
        let _ = std::fs::create_dir_all(&tmp_dir);
        let p = tmp_dir.join("chat_history.json");
        let _ = std::fs::remove_file(&p);
        assert!(is_debounced_json_path(&p));
        assert!(is_debounced_json_path(&tmp_dir.join("sophia_chat_history.json")));
        assert!(is_debounced_json_path(&tmp_dir.join("knowledge_graph.json")));
        assert!(activity_label_self_ru("gaming").contains("играешь"));
        assert!(!activity_label_self_ru("gaming").contains("играет"));
        assert!(!is_debounced_json_path(&tmp_dir.join("config.json")));
        assert!(!is_debounced_json_path(&tmp_dir.join("memory.json")));
        // Coalesce directly via map and flush
        {
            let mut map = debounced_writes_map().lock().unwrap();
            map.insert(p.clone(), r#"{"v":1}"#.to_string());
            map.insert(p.clone(), r#"{"v":2}"#.to_string());
        }
        let flushed = flush_debounced_writes_now();
        assert!(flushed >= 1);
        let content = std::fs::read_to_string(&p).unwrap();
        assert_eq!(content, r#"{"v":2}"#);
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(tmp_dir.join("chat_history.json.bak"));
    }
}
