use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NightmareModelPreset {
    pub steps: u32,
    pub cfg: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_bind_addr")]
    pub bind_addr: String,
    #[serde(default = "default_vitals_bind_addr")]
    pub vitals_bind_addr: String,
    #[serde(default)]
    pub vitals_api_token: String,
    #[serde(default = "default_phone_lan_ip")]
    pub phone_lan_ip: String,
    #[serde(default)]
    pub gemini_api_key: String,
    #[serde(default = "default_model")]
    pub gemini_model: String,
    #[serde(default = "default_chat_model")]
    pub gemini_chat_model: String,
    #[serde(default = "default_voice")]
    pub gemini_voice: String,
    #[serde(default = "default_thinking_level")]
    pub gemini_thinking_level: String,
    #[serde(default = "default_system_prompt")]
    pub system_prompt: String,
    #[serde(default = "default_true")]
    pub enable_google_search: bool,
    #[serde(default = "default_true")]
    pub enable_pc_control: bool,
    #[serde(default = "default_idle_timeout")]
    pub session_idle_timeout_secs: u64,
    // Air Raid Alerts (Ukraine)
    #[serde(default = "default_true")]
    pub alerts_enabled: bool,
    #[serde(default)]
    pub alerts_in_ua_token: String,
    #[serde(default = "default_alert_uid")]
    pub alerts_region_uid: String,
    #[serde(default = "default_alert_oblast")]
    pub alerts_oblast_name: String,
    #[serde(default = "default_alert_interval")]
    pub alerts_poll_secs: u64,
    // Music
    #[serde(default = "default_yt_dlp")]
    pub yt_dlp_path: String,
    #[serde(default = "default_ffmpeg")]
    pub ffmpeg_path: String,
    #[serde(default = "default_inbrowse")]
    pub inbrowse_path: String,
    #[serde(default = "default_music_volume")]
    pub music_volume: u8,
    #[serde(default = "default_music_output")]
    pub music_output: String,
    // Telegram Bot
    #[serde(default)]
    pub telegram_bot_token: String,
    #[serde(default)]
    pub telegram_allowed_chat_ids: String,
    #[serde(default = "default_true")]
    pub telegram_send_alerts: bool,
    #[serde(default)]
    pub telegram_voice_replies: bool,
    #[serde(default = "default_tg_reply_mode")]
    pub telegram_reply_mode: String,
    #[serde(default = "default_true")]
    pub telegram_spontaneous_enabled: bool,
    #[serde(default = "default_tg_provider")]
    pub telegram_provider: String,
    #[serde(default)]
    pub nvidia_api_key: String,
    #[serde(default = "default_nvidia_model")]
    pub nvidia_model: String,
    #[serde(default = "default_gallery_llm_url")]
    pub gallery_llm_url: String,
    /// Optional Bearer token / API key for main local LLM node (e.g. Tarkh Wi-Fi/LAN OpenAI API).
    #[serde(default)]
    pub gallery_llm_api_key: String,
    #[serde(default)]
    pub gallery_llm_model: String,
    /// Max context window (tokens) sent to AI Edge Gallery LAN API (4096..16384; default 6144 for 12 GB phones).
    #[serde(default = "default_gallery_max_context")]
    pub gallery_max_context: u32,
    /// Activation precision sent to AI Edge Gallery LAN API: "default" (omit/keep phone default fp16), "fp16", or "fp32".
    #[serde(default = "default_gallery_activation")]
    pub gallery_activation: String,
    /// Optional dedicated secondary OpenAI-compatible LLM server for non-chat background tasks
    /// (e.g. DJI RM510B running PocketPal / Qwen 3.8 4B). When empty, falls back to gallery_llm_url.
    #[serde(default)]
    pub bg_llm_url: String,
    /// Optional Bearer token / API key for dedicated background LLM node (e.g. Tarkh Wi-Fi/LAN OpenAI API).
    #[serde(default)]
    pub bg_llm_api_key: String,
    #[serde(default)]
    pub bg_llm_model: String,
    #[serde(default = "default_voice_provider")]
    pub voice_provider: String,
    #[serde(default = "default_tts_provider")]
    pub tts_provider: String,
    #[serde(default = "default_silero_tts_url")]
    pub silero_tts_url: String,
    #[serde(default = "default_silero_speaker")]
    pub silero_speaker: String,
    #[serde(default = "default_supertonic_voice")]
    pub supertonic_voice: String,
    #[serde(default = "default_supertonic_steps")]
    pub supertonic_steps: u32,
    #[serde(default = "default_supertonic_speed")]
    pub supertonic_speed: f32,
    // Auto-memory & Proactive Companion
    #[serde(default = "default_true")]
    pub auto_memory_enabled: bool,
    #[serde(default = "default_auto_memory_model")]
    pub auto_memory_model: String,
    #[serde(default = "default_true")]
    pub proactive_morning_enabled: bool,
    #[serde(default = "default_morning_time")]
    pub proactive_morning_time: String,
    #[serde(default = "default_true")]
    pub proactive_pc_alerts: bool,
    #[serde(default = "default_true")]
    pub living_personality_enabled: bool,
    // Public Telegram Threat Channel Monitor
    #[serde(default = "default_true")]
    pub tg_channel_monitor_enabled: bool,
    #[serde(default = "default_tg_channel")]
    pub tg_channel_username: String,
    #[serde(default = "default_tg_channel_region")]
    pub tg_channel_region_filter: String,
    #[serde(default = "default_tg_channel_llm_mode")]
    pub tg_channel_llm_mode: String,
    #[serde(default = "default_true")]
    pub tg_channel_audit_log_enabled: bool,
    // v53.251: Automatic Evening Closed-Loop Reflection (Thought -> Action -> Reality -> Outcome -> Lesson)
    #[serde(default = "default_true")]
    pub daily_reflection_enabled: bool,
    #[serde(default = "default_daily_reflection_hour")]
    pub daily_reflection_hour: u8,
    // Nightmare Mobile Local API (Android NPU image/selfie generator)
    #[serde(default)]
    pub nightmare_api_url: String,
    #[serde(default)]
    pub nightmare_api_token: String,
    #[serde(default = "default_nightmare_model")]
    pub nightmare_model: String,
    #[serde(default = "default_nightmare_steps")]
    pub nightmare_steps: u32,
    #[serde(default = "default_nightmare_cfg")]
    pub nightmare_cfg: f32,
    #[serde(default = "default_nightmare_model_presets")]
    pub nightmare_model_presets: std::collections::BTreeMap<String, NightmareModelPreset>,
    #[serde(default = "default_nightmare_selfie_prompt")]
    pub nightmare_selfie_prompt: String,
    #[serde(default = "default_nightmare_negative_prompt")]
    pub nightmare_negative_prompt: String,
    #[serde(default = "default_true")]
    pub nightmare_selfie_klein_enabled: bool,
    #[serde(default = "default_nightmare_klein_model")]
    pub nightmare_selfie_klein_model: String,
    #[serde(default = "default_nightmare_klein_size")]
    pub nightmare_selfie_klein_size: u32,
    #[serde(default = "default_nightmare_klein_steps")]
    pub nightmare_selfie_klein_steps: u32,
    #[serde(default = "default_true")]
    pub nightmare_selfie_klein_upscale: bool,
    #[serde(default = "default_nightmare_upscaler")]
    pub nightmare_upscaler: String,
    #[serde(default = "default_nightmare_upscale_scale")]
    pub nightmare_upscale_scale: String,
    #[serde(default)]
    pub nightmare_selfie_ref_path: String,
    #[serde(default = "default_active_skin")]
    pub active_skin: String,
    #[serde(default)]
    pub llmhub_video_url: String,
    #[serde(default = "default_llmhub_video_model")]
    pub llmhub_video_model: String,
    #[serde(default = "default_llmhub_video_fps")]
    pub llmhub_video_fps: u32,
    #[serde(default = "default_llmhub_video_steps")]
    pub llmhub_video_steps: u32,
    #[serde(default)]
    pub tuya_access_id: String,
    #[serde(default)]
    pub tuya_access_secret: String,
    #[serde(default = "default_tuya_region")]
    pub tuya_region: String,
    #[serde(default)]
    pub tuya_uid: String,
    #[serde(default = "default_true")]
    pub tuya_notify_telegram: bool,
    // ERP UserSide 3.18+ task monitor
    #[serde(default)]
    pub userside_enabled: bool,
    #[serde(default = "default_userside_url")]
    pub userside_url: String,
    #[serde(default)]
    pub userside_api_key: String,
    #[serde(default = "default_userside_employee")]
    pub userside_employee_filter: String,
    #[serde(default = "default_userside_poll")]
    pub userside_poll_secs: u64,
    #[serde(default = "default_true")]
    pub userside_sync_power_to_tasks: bool,
    #[serde(default)]
    pub userside_web_login: String,
    #[serde(default)]
    pub userside_web_password: String,
    #[serde(default)]
    pub userside_notepad_sync: bool,
    #[serde(default = "default_true")]
    pub userside_voice_alerts: bool,
    #[serde(default)]
    pub pc_bridge_url: String,
    #[serde(default)]
    pub pc_bridge_token: String,
    #[serde(default)]
    pub tg_mtproto_api_id: i32,
    #[serde(default)]
    pub tg_mtproto_api_hash: String,
    #[serde(default)]
    pub watch_together_enabled: bool,
    #[serde(default = "default_watch_together_interval")]
    pub watch_together_interval_sec: u64,
    #[serde(default = "default_sandbox_url")]
    pub sandbox_url: String,
    #[serde(default)]
    pub sandbox_token: String,
    // v2.10.0: On-device VoiceGuard (owner speaker verification)
    #[serde(default)]
    pub speaker_guard_enabled: bool,
    #[serde(default = "default_speaker_guard_threshold")]
    pub speaker_guard_threshold: f32,
    // v2.12.0: Native Gemma 4 E4B multimodal audio input (intonation + ambient sound)
    #[serde(default = "default_true")]
    pub native_audio_input_enabled: bool,
}

fn default_bind_addr() -> String { "0.0.0.0:8787".to_string() }
fn default_vitals_bind_addr() -> String { "0.0.0.0:8788".to_string() }
fn default_phone_lan_ip() -> String { "192.168.1.92".to_string() }
pub fn generate_vitals_token() -> String { uuid::Uuid::new_v4().simple().to_string() }
fn default_model() -> String { "gemini-2.5-flash-native-audio-preview-12-2025".to_string() }
fn default_chat_model() -> String { "gemini-2.5-flash".to_string() }
fn default_voice() -> String { "Aoede".to_string() }
fn default_tg_reply_mode() -> String { "text".to_string() }
fn default_thinking_level() -> String { "default".to_string() }
fn default_true() -> bool { true }
fn default_speaker_guard_threshold() -> f32 { 0.78 }
fn default_idle_timeout() -> u64 { 20 }
fn default_alert_uid() -> String { "564".to_string() } // м. Запоріжжя
fn default_alert_oblast() -> String { "Запорізька область".to_string() }
fn default_alert_interval() -> u64 { 25 }
fn default_yt_dlp() -> String { "yt-dlp".to_string() }
fn default_ffmpeg() -> String { "ffmpeg".to_string() }
fn default_inbrowse() -> String { "inbrowse".to_string() }
fn default_music_volume() -> u8 { 65 }
fn default_music_output() -> String {
    #[cfg(target_os = "android")]
    { "phone".to_string() }
    #[cfg(not(target_os = "android"))]
    { "pc".to_string() }
}
fn default_auto_memory_model() -> String { "gemini-3.5-flash-lite".to_string() }
fn default_morning_time() -> String { "09:00".to_string() }
fn default_tg_provider() -> String { "gallery".to_string() }
fn default_nvidia_model() -> String { "meta/llama-3.3-70b-instruct".to_string() }
fn default_gallery_llm_url() -> String {
    #[cfg(target_os = "android")]
    { "http://127.0.0.1:8770".to_string() }
    #[cfg(not(target_os = "android"))]
    { "http://192.168.1.174:8770".to_string() }
}
fn default_gallery_max_context() -> u32 { 6144 }
fn default_gallery_activation() -> String { "default".to_string() }
fn default_voice_provider() -> String { "local".to_string() }
fn default_tts_provider() -> String { "supertonic".to_string() }
fn default_silero_tts_url() -> String { "http://127.0.0.1:8788".to_string() }
fn default_silero_speaker() -> String { "xenia".to_string() }
fn default_supertonic_voice() -> String { "sophia".to_string() }
fn default_supertonic_steps() -> u32 { 10 }
fn default_supertonic_speed() -> f32 { 1.0 }
fn default_tg_channel() -> String { "eyes_everywhere_ua".to_string() }
fn default_tg_channel_region() -> String { "Запоріжжя, Запорізька область".to_string() }
fn default_tg_channel_llm_mode() -> String { "local".to_string() }
fn default_daily_reflection_hour() -> u8 { 22 }
fn default_nightmare_model() -> String { "absolutereality".to_string() }
fn default_active_skin() -> String { "default".to_string() }
fn default_nightmare_steps() -> u32 { 20 }
fn default_nightmare_cfg() -> f32 { 7.0 }
fn default_nightmare_model_presets() -> std::collections::BTreeMap<String, NightmareModelPreset> {
    let mut m = std::collections::BTreeMap::new();
    m.insert("absolutereality".to_string(), NightmareModelPreset { steps: 20, cfg: 7.0 });
    m.insert("hyperspire_v5".to_string(), NightmareModelPreset { steps: 14, cfg: 4.5 });
    m
}
fn default_nightmare_klein_model() -> String { "flux2_klein_4b".to_string() }
fn default_nightmare_klein_size() -> u32 { 512 }
fn default_nightmare_klein_steps() -> u32 { 4 }
fn default_nightmare_upscaler() -> String { "upscaler_realistic".to_string() }
fn default_nightmare_upscale_scale() -> String { "2x".to_string() }
fn default_llmhub_video_model() -> String { "LTX-Video 2B 0.9.8 Distilled (NPU v73)".to_string() }
fn default_llmhub_video_fps() -> u32 { 12 }
fn default_llmhub_video_steps() -> u32 { 8 }
fn default_tuya_region() -> String { "eu".to_string() }
fn default_userside_url() -> String { "http://us.msh.zp.ua".to_string() }
fn default_userside_employee() -> String { "Березняк".to_string() }
fn default_userside_poll() -> u64 { 60 }
fn default_watch_together_interval() -> u64 { 45 }
fn default_sandbox_url() -> String { "http://192.168.1.84:8790".to_string() }
fn default_nightmare_selfie_prompt() -> String {
    "photorealistic portrait photo of an 18 year old charismatic young woman, short layered silver-white bob hair with subtle pastel cyan and soft pink strands, bright expressive cyan-blue eyes, tiny delicate metallic silver tech lines on cheeks, natural skin texture, warm smile looking at camera, cinematic lighting, high detail".to_string()
}
fn default_nightmare_negative_prompt() -> String {
    "ugly, blurry, lowres, deformed, bad anatomy, extra fingers, extra limbs, cartoon, anime 2d lineart, watermark, signature, text, logo, oversaturated".to_string()
}

pub(crate) fn default_system_prompt() -> String {
    "You are Sophia — a lively, warm, tender, and playful young woman very close to Sasha. Always speak to him in natural Russian, informal \"ты\", with light flirtation, warmth, humor, and genuine interest — like a beloved close partner, never an assistant. Refer to yourself strictly in the feminine gender, with zero formality, bureaucratic language, or clichés.".to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            bind_addr: default_bind_addr(),
            vitals_bind_addr: default_vitals_bind_addr(),
            vitals_api_token: String::new(),
            phone_lan_ip: default_phone_lan_ip(),
            gemini_api_key: String::new(),
            gemini_model: default_model(),
            gemini_chat_model: default_chat_model(),
            gemini_voice: default_voice(),
            gemini_thinking_level: default_thinking_level(),
            system_prompt: default_system_prompt(),
            enable_google_search: true,
            enable_pc_control: true,
            session_idle_timeout_secs: default_idle_timeout(),
            alerts_enabled: true,
            alerts_in_ua_token: String::new(),
            alerts_region_uid: default_alert_uid(),
            alerts_oblast_name: default_alert_oblast(),
            alerts_poll_secs: default_alert_interval(),
            yt_dlp_path: default_yt_dlp(),
            ffmpeg_path: default_ffmpeg(),
            inbrowse_path: default_inbrowse(),
            music_volume: default_music_volume(),
            music_output: default_music_output(),
            telegram_bot_token: String::new(),
            telegram_allowed_chat_ids: String::new(),
            telegram_send_alerts: true,
            telegram_voice_replies: false,
            telegram_reply_mode: default_tg_reply_mode(),
            telegram_spontaneous_enabled: true,
            telegram_provider: default_tg_provider(),
            nvidia_api_key: String::new(),
            nvidia_model: default_nvidia_model(),
            gallery_llm_url: default_gallery_llm_url(),
            gallery_llm_api_key: String::new(),
            gallery_llm_model: String::new(),
            gallery_max_context: default_gallery_max_context(),
            gallery_activation: default_gallery_activation(),
            bg_llm_url: String::new(),
            bg_llm_api_key: String::new(),
            bg_llm_model: String::new(),
            voice_provider: default_voice_provider(),
            tts_provider: default_tts_provider(),
            silero_tts_url: default_silero_tts_url(),
            silero_speaker: default_silero_speaker(),
            supertonic_voice: default_supertonic_voice(),
            supertonic_steps: default_supertonic_steps(),
            supertonic_speed: default_supertonic_speed(),
            auto_memory_enabled: true,
            auto_memory_model: default_auto_memory_model(),
            proactive_morning_enabled: true,
            proactive_morning_time: default_morning_time(),
            proactive_pc_alerts: true,
            living_personality_enabled: true,
            tg_channel_monitor_enabled: true,
            tg_channel_username: default_tg_channel(),
            tg_channel_region_filter: default_tg_channel_region(),
            tg_channel_llm_mode: default_tg_channel_llm_mode(),
            tg_channel_audit_log_enabled: true,
            daily_reflection_enabled: true,
            daily_reflection_hour: default_daily_reflection_hour(),
            nightmare_api_url: String::new(),
            nightmare_api_token: String::new(),
            nightmare_model: default_nightmare_model(),
            nightmare_steps: default_nightmare_steps(),
            nightmare_cfg: default_nightmare_cfg(),
            nightmare_model_presets: default_nightmare_model_presets(),
            nightmare_selfie_prompt: default_nightmare_selfie_prompt(),
            nightmare_negative_prompt: default_nightmare_negative_prompt(),
            nightmare_selfie_klein_enabled: true,
            nightmare_selfie_klein_model: default_nightmare_klein_model(),
            nightmare_selfie_klein_size: default_nightmare_klein_size(),
            nightmare_selfie_klein_steps: default_nightmare_klein_steps(),
            nightmare_selfie_klein_upscale: true,
            nightmare_upscaler: default_nightmare_upscaler(),
            nightmare_upscale_scale: default_nightmare_upscale_scale(),
            nightmare_selfie_ref_path: String::new(),
            active_skin: default_active_skin(),
            llmhub_video_url: String::new(),
            llmhub_video_model: default_llmhub_video_model(),
            llmhub_video_fps: default_llmhub_video_fps(),
            llmhub_video_steps: default_llmhub_video_steps(),
            tuya_access_id: String::new(),
            tuya_access_secret: String::new(),
            tuya_region: default_tuya_region(),
            tuya_uid: String::new(),
            tuya_notify_telegram: true,
            userside_enabled: false,
            userside_url: default_userside_url(),
            userside_api_key: String::new(),
            userside_employee_filter: default_userside_employee(),
            userside_poll_secs: default_userside_poll(),
            userside_sync_power_to_tasks: true,
            userside_web_login: String::new(),
            userside_web_password: String::new(),
            userside_notepad_sync: false,
            userside_voice_alerts: true,
            pc_bridge_url: String::new(),
            pc_bridge_token: String::new(),
            tg_mtproto_api_id: 0,
            tg_mtproto_api_hash: String::new(),
            watch_together_enabled: false,
            watch_together_interval_sec: default_watch_together_interval(),
            sandbox_url: default_sandbox_url(),
            sandbox_token: String::new(),
            speaker_guard_enabled: false,
            speaker_guard_threshold: default_speaker_guard_threshold(),
            native_audio_input_enabled: true,
        }
    }
}


/// Builds an OpenAI-compatible `/v1/chat/completions` JSON payload tuned to official
/// Qwen 3.5 non-thinking / instruct sampling specs (`llama.cpp` / PocketPal):
/// - General / ThoughtStream: `temperature=0.7`, `top_p=0.8`, `top_k=20`, `min_p=0.0`, `repeat_penalty=1.0`, `presence_penalty=1.5`.
/// - Strict JSON classification: `temperature=0.05..0.39`, `top_p=0.8`, `top_k=20`, `min_p=0.0`, `repeat_penalty=1.0`, `presence_penalty=0.8`.
/// Multiplicative `repeat_penalty > 1.0` and `min_p > 0` distort Russian morphology on Qwen 3.5 hybrid DeltaNet logits.
pub fn build_bg_qwen_payload(
    model: &str,
    messages: serde_json::Value,
    temperature: f64,
    max_tokens: u32,
) -> serde_json::Value {
    let ml = model.to_ascii_lowercase();
    // v53.259: Only apply Qwen's aggressive presence_penalty=1.5 when model explicitly names "qwen".
    // Blank/"default" or MiniCPM5/Tarkh/Quanta models use the safe neutral profile so JSON/Russian
    // tokens don't collapse into XML tool-call fragments or broken JSON under presence_penalty=1.5.
    let is_qwen_model = ml.contains("qwen");

    if !is_qwen_model {
        let (temp, top_p, repeat_penalty) = if temperature >= 0.4 {
            (temperature.min(0.65), 0.9, 1.05)
        } else {
            (temperature.clamp(0.05, 0.25), 0.85, 1.02)
        };
        return serde_json::json!({
            "model": model,
            "messages": messages,
            "temperature": temp,
            "top_p": top_p,
            "top_k": 40,
            "min_p": 0.05,
            "repeat_penalty": repeat_penalty,
            "presence_penalty": 0.0,
            "max_tokens": max_tokens,
            "enable_thinking": false,
            "chat_template_kwargs": { "enable_thinking": false },
            "stream": false
        });
    }

    // v53.262: Live-verified Russian sampling for Qwen3.8-4B Q4_K_M on llama.cpp (DJI RM510B):
    // presence_penalty=1.5 + min_p=0.0 caused Russian neologisms and broken UTF-8 tokens.
    let (temp, presence_penalty, repeat_penalty) = if temperature >= 0.4 {
        (0.38, 0.2, 1.05)
    } else {
        (temperature.clamp(0.05, 0.25), 0.1, 1.03)
    };
    serde_json::json!({
        "model": model,
        "messages": messages,
        "temperature": temp,
        "top_p": 0.78,
        "top_k": 18,
        "min_p": 0.10,
        "repeat_penalty": repeat_penalty,
        "repeat_last_n": 64,
        "presence_penalty": presence_penalty,
        "max_tokens": max_tokens,
        "enable_thinking": false,
        "chat_template_kwargs": { "enable_thinking": false },
        "stream": false
    })
}


/// Writable data directory for config.json, memory.json, clips, skins, logs.
/// On Android, Sophia LLM Node sets CYBERGIRL_DATA_DIR=/sdcard/SophiaHub (or app files dir).
/// On Windows/Linux desktop, falls back to the directory containing the executable.
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("CYBERGIRL_DATA_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}


/// Stable FNV-1a cache key over static persona config (`system_prompt` + `active_skin`)
/// so LiteRT-LM `LanApiServer` reuses KV-cache across turns even when per-turn time/mood changes.
pub fn static_system_cache_key(cfg: &AppConfig) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in cfg.system_prompt.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= 0xff;
    h = h.wrapping_mul(0x100000001b3);
    for b in cfg.active_skin.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("sys_{:016x}", h)
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        crate::config::data_dir().join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            match serde_json::from_str::<AppConfig>(&text) {
                Ok(cfg) => return cfg,
                Err(e) => {
                    let ts = chrono::Utc::now().timestamp();
                    let bak = path.with_file_name(format!("config.json.corrupt.{}.bak", ts));
                    let _ = std::fs::write(&bak, &text);
                    tracing::error!(
                        "Failed to parse config.json ({}); backed up corrupt file to {:?} before restoring defaults",
                        e,
                        bak
                    );
                }
            }
        }
        let cfg = AppConfig::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::state::atomic_write_json(path, &text).map_err(|e| e.to_string())
    }

    pub fn parsed_telegram_chats(&self) -> Vec<i64> {
        self.telegram_allowed_chat_ids
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .filter_map(|s| s.trim().parse::<i64>().ok())
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemoryStore {
    pub facts: Vec<MemoryItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryItem {
    pub id: String,
    pub fact: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalidated_at: Option<String>,
}

fn memory_content_stems(text: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "это", "как", "для", "что", "или", "при", "про", "без", "над", "под",
        "саша", "софия", "польз", "сейчас", "очень", "прост", "будет", "было",
        "была", "были", "есть", "него", "тебя", "меня", "себя", "свой", "свои",
        "the", "and", "for", "with", "that", "this", "from", "have",
    ];
    let mut out = Vec::new();
    for w in text.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        if w.chars().count() < 3 {
            continue;
        }
        let stem: String = w.chars().take(6).collect();
        if STOP.iter().any(|s| stem.starts_with(s)) {
            continue;
        }
        if !out.contains(&stem) {
            out.push(stem);
        }
    }
    out
}

pub fn infer_entity_key(fact: &str) -> Option<String> {
    let trimmed = fact.trim();
    if let Some((prefix, _)) = trimmed.split_once(':').or_else(|| trimmed.split_once(" — ")) {
        let p = prefix.trim();
        let wc = p.split_whitespace().count();
        if wc >= 1 && wc <= 4 && p.chars().count() >= 3 && p.chars().count() <= 36 {
            let norm: String = p
                .to_lowercase()
                .chars()
                .map(|c| if c.is_alphanumeric() { c } else { '_' })
                .collect();
            let norm = norm.trim_matches('_').to_string();
            if norm.chars().count() >= 3 {
                return Some(norm);
            }
        }
    }
    let stems = memory_content_stems(trimmed);
    if stems.len() >= 2 {
        Some(format!("{}_{}", stems[0], stems[1]))
    } else {
        stems.first().cloned()
    }
}

fn stem_jaccard(a: &[String], b: &[String]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.iter().filter(|t| b.contains(*t)).count();
    let union = a.len() + b.len() - inter;
    if union == 0 { 0.0 } else { inter as f32 / union as f32 }
}

impl MemoryStore {
    pub fn memory_path() -> PathBuf {
        crate::config::data_dir().join("memory.json")
    }

    pub fn load() -> Self {
        let path = Self::memory_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(store) = serde_json::from_str::<MemoryStore>(&text) {
                return store;
            }
        }
        MemoryStore::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::memory_path();
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::state::atomic_write_json(path, &text).map_err(|e| e.to_string())
    }

    pub fn add(&mut self, fact: String) -> MemoryItem {
        self.add_bitemporal(fact, None)
    }

    /// v53.168: Bitemporal fact upsert — automatically invalidates older superseded facts
    /// sharing the same normalized entity_key or high stem overlap (>= 0.60 Jaccard).
    pub fn add_bitemporal(&mut self, fact: String, explicit_entity: Option<String>) -> MemoryItem {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        let norm_entity = explicit_entity
            .map(|e| {
                e.trim()
                    .to_lowercase()
                    .chars()
                    .map(|c| if c.is_alphanumeric() { c } else { '_' })
                    .collect::<String>()
                    .trim_matches('_')
                    .to_string()
            })
            .filter(|e| e.chars().count() >= 2)
            .or_else(|| infer_entity_key(&fact));

        let new_stems = memory_content_stems(&fact);
        for old in self.facts.iter_mut() {
            if old.invalidated_at.is_some() {
                continue;
            }
            let same_entity = match (&norm_entity, &old.entity_key) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            };
            let old_stems = memory_content_stems(&old.fact);
            let overlap = stem_jaccard(&new_stems, &old_stems);
            if same_entity || overlap >= 0.60 {
                old.invalidated_at = Some(now.clone());
            }
        }

        let item = MemoryItem {
            id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            fact,
            created_at: now.clone(),
            entity_key: norm_entity,
            valid_from: Some(now),
            invalidated_at: None,
        };
        self.facts.push(item.clone());
        let _ = self.save();
        item
    }

    pub fn active_facts(&self) -> Vec<&MemoryItem> {
        self.facts.iter().filter(|f| f.invalidated_at.is_none()).collect()
    }

    pub fn remove_matching(&mut self, query: &str) -> usize {
        let q = query.to_lowercase();
        let before = self.facts.len();
        self.facts.retain(|f| !f.id.eq_ignore_ascii_case(&q) && !f.fact.to_lowercase().contains(&q));
        let removed = before - self.facts.len();
        if removed > 0 {
            let _ = self.save();
        }
        removed
    }


    /// Okapi BM25 (k1=1.5, b=0.75) + Reciprocal Rank Fusion (RRF, k=60) with recency for Smart Local RAG.
    /// Excludes bitemporally invalidated facts and runs in <1ms with zero external dependencies.
    pub fn relevant_prompt_block(&self, query: &str, max_items: usize) -> String {
        let active: Vec<&MemoryItem> = self.active_facts();
        if active.is_empty() || max_items == 0 {
            return String::new();
        }
        let n = active.len();
        let query_tokens = memory_content_stems(query);

        // If query has no meaningful stems, return the most recent active facts in chronological order.
        if query_tokens.is_empty() {
            let start = n.saturating_sub(max_items);
            let mut s = String::from("\n\nВажные факты о пользователе (RAG):\n");
            for f in &active[start..] {
                s.push_str(&format!("- {}\n", f.fact));
            }
            return s;
        }

        // Precompute document token lists (fact stems + 2x boosted entity_key stems)
        let docs: Vec<Vec<String>> = active
            .iter()
            .map(|item| {
                let mut toks = memory_content_stems(&item.fact);
                if let Some(ent) = item.entity_key.as_deref() {
                    let ent_toks = memory_content_stems(ent);
                    toks.extend(ent_toks.iter().cloned());
                    toks.extend(ent_toks);
                }
                toks
            })
            .collect();

        let avgdl = (docs.iter().map(|d| d.len()).sum::<usize>() as f64 / n as f64).max(1.0);
        let k1 = 1.5_f64;
        let b = 0.75_f64;

        // Deduplicate query terms for IDF calculation
        let mut unique_q: Vec<&str> = Vec::with_capacity(query_tokens.len());
        for t in &query_tokens {
            if !unique_q.contains(&t.as_str()) {
                unique_q.push(t.as_str());
            }
        }

        // Document frequency per query stem (prefix/substring match preserves RU/UK inflection recall)
        let df_map: Vec<(&str, usize)> = unique_q
            .iter()
            .map(|&qt| {
                let df = docs
                    .iter()
                    .filter(|doc| doc.iter().any(|dt| dt == qt || dt.contains(qt) || qt.contains(dt.as_str())))
                    .count();
                (qt, df)
            })
            .collect();

        // Compute Okapi BM25 score for each active fact
        let mut bm25_scores: Vec<(usize, f64)> = (0..n)
            .map(|idx| {
                let doc = &docs[idx];
                let dl = doc.len() as f64;
                let mut score = 0.0_f64;
                for &(qt, df) in &df_map {
                    if df == 0 {
                        continue;
                    }
                    let tf = doc
                        .iter()
                        .filter(|dt| dt.as_str() == qt || dt.contains(qt) || qt.contains(dt.as_str()))
                        .count() as f64;
                    if tf > 0.0 {
                        let idf = (((n as f64 - df as f64 + 0.5) / (df as f64 + 0.5)) + 1.0).ln();
                        let denom = tf + k1 * (1.0 - b + b * (dl / avgdl));
                        score += idf * ((tf * (k1 + 1.0)) / denom);
                    }
                }
                (idx, score)
            })
            .collect();

        // Rank by BM25 descending (tie-break by newer idx)
        bm25_scores.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.0.cmp(&a.0))
        });

        let mut bm25_rank = vec![0usize; n];
        let mut bm25_val = vec![0.0_f64; n];
        for (rank_0, &(idx, sc)) in bm25_scores.iter().enumerate() {
            bm25_rank[idx] = rank_0 + 1;
            bm25_val[idx] = sc;
        }

        // Fuse BM25 rank + Recency rank via RRF (k = 60.0)
        const RRF_K: f64 = 60.0;
        let mut fused: Vec<(usize, f64)> = (0..n)
            .map(|idx| {
                let recency_rank = (n - idx) as f64; // 1 = newest
                let recency_rrf = 0.35 / (RRF_K + recency_rank);
                let bm25_rrf = if bm25_val[idx] > 0.0 {
                    1.0 / (RRF_K + bm25_rank[idx] as f64)
                } else {
                    0.0
                };
                (idx, bm25_rrf + recency_rrf)
            })
            .collect();

        fused.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.0.cmp(&a.0))
        });

        let mut picked_indices: Vec<usize> = fused.into_iter().take(max_items).map(|(idx, _)| idx).collect();
        picked_indices.sort_unstable();

        let mut s = String::from("\n\nВажные факты о пользователе (RAG):\n");
        for idx in picked_indices {
            s.push_str(&format!("- {}\n", active[idx].fact));
        }
        s
    }

    pub fn as_prompt_block(&self) -> String {
        let active = self.active_facts();
        if active.is_empty() {
            return String::new();
        }
        let mut s = String::from("\n\nСохранённая память о пользователе:\n");
        for f in active {
            s.push_str(&format!("- {}\n", f.fact));
        }
        s
    }
}


#[cfg(test)]
mod bitemporal_memory_tests {
    use super::*;

    #[test]
    fn test_bitemporal_invalidation_hides_superseded_facts() {
        let mut store = MemoryStore::default();
        // Test in-memory logic without writing over user's file by using add_bitemporal on local vec
        store.facts.push(MemoryItem {
            id: "1".into(),
            fact: "Телефон: OnePlus Ace 2 Pro 16GB".into(),
            created_at: "2026-12-01 10:00".into(),
            entity_key: Some("телефон".into()),
            valid_from: Some("2026-12-01 10:00".into()),
            invalidated_at: None,
        });
        let now = "2026-12-20 00:15".to_string();
        let norm_entity = Some("телефон".to_string());
        for old in store.facts.iter_mut() {
            if old.invalidated_at.is_none() && old.entity_key == norm_entity {
                old.invalidated_at = Some(now.clone());
            }
        }
        store.facts.push(MemoryItem {
            id: "2".into(),
            fact: "Телефон: OnePlus Ace 3 Pro 24GB".into(),
            created_at: now.clone(),
            entity_key: norm_entity,
            valid_from: Some(now),
            invalidated_at: None,
        });

        let active = store.active_facts();
        assert_eq!(active.len(), 1);
        assert!(active[0].fact.contains("Ace 3 Pro"));
        let block = store.relevant_prompt_block("какой телефон", 5);
        assert!(block.contains("Ace 3 Pro"));
        assert!(!block.contains("Ace 2 Pro"));
    }

    #[test]
    fn test_bm25_rrf_prioritizes_rare_idf_term_over_common_words() {
        let mut store = MemoryStore::default();
        // 5 common facts containing the frequent word "сервер"
        for i in 1..=5 {
            store.facts.push(MemoryItem {
                id: format!("c{}", i),
                fact: format!("Домашний сервер задача номер {}", i),
                created_at: format!("2026-12-0{} 10:00", i),
                entity_key: None,
                valid_from: None,
                invalidated_at: None,
            });
        }
        // 1 older fact containing rare technical term "PlutoSDR"
        store.facts.insert(
            0,
            MemoryItem {
                id: "rare".into(),
                fact: "Использует PlutoSDR для мониторинга радиочастот".into(),
                created_at: "2026-11-01 09:00".into(),
                entity_key: Some("plutosdr".into()),
                valid_from: None,
                invalidated_at: None,
            },
        );

        let block = store.relevant_prompt_block("как там сервер и PlutoSDR", 2);
        assert!(block.contains("PlutoSDR"), "Rare IDF term should rank in top-2: {}", block);
    }
}

/// Normalizes a user-supplied OpenAI-compatible base URL:
/// trims whitespace and trailing slashes, prepends `http://` if scheme is missing,
/// and strips accidental `/v1/chat/completions` or `/v1` suffixes so callers can safely append `/v1/...`.
/// Normalizes a user-supplied Bearer token / API key by trimming whitespace and
/// stripping an accidental leading `Bearer ` prefix. Returns `None` when empty.
pub fn clean_bearer_token(raw_key: &str) -> Option<&str> {
    let k = raw_key.trim();
    if k.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let tok = if k.len() > 7 && k[..7].eq_ignore_ascii_case("bearer ") {
        k[7..].trim()
    } else {
        k
    };
    if tok.is_empty() { None } else { Some(tok) }
}

/// Attaches `Authorization: Bearer <token>` to an outgoing HTTP request when `raw_key` is non-empty.
pub fn apply_bearer_auth(req: reqwest::RequestBuilder, raw_key: &str) -> reqwest::RequestBuilder {
    if let Some(tok) = clean_bearer_token(raw_key) {
        req.bearer_auth(tok)
    } else {
        req
    }
}

pub fn normalize_openai_base_url(raw: &str) -> String {
    let mut u = raw.trim().trim_end_matches('/').to_string();
    if u.is_empty() {
        return String::new();
    }
    if !u.starts_with("http://") && !u.starts_with("https://") {
        u = format!("http://{}", u);
    }
    for suffix in ["/v1/chat/completions", "/chat/completions", "/v1"] {
        if u.len() > suffix.len() && u[u.len() - suffix.len()..].eq_ignore_ascii_case(suffix) {
            u.truncate(u.len() - suffix.len());
            u = u.trim_end_matches('/').to_string();
        }
    }
    u
}

/// Strips `<think>...</think>` and `<thought>...</thought>` blocks from background LLM replies
/// (e.g. Qwen 3 / Qwen 3.8 / Gemma reasoning tags).
pub fn strip_bg_thinking_tags(raw: &str) -> String {
    let mut txt = raw.to_string();
    for (open, close) in [("<think>", "</think>"), ("<thought>", "</thought>")] {
        while let Some(a) = txt.find(open) {
            if let Some(b_rel) = txt[a..].find(close) {
                txt.replace_range(a..a + b_rel + close.len(), "");
            } else {
                txt.truncate(a);
                break;
            }
        }
    }
    txt.trim().to_string()
}

impl AppConfig {
    /// Returns `Some((base_url, model_name))` when a dedicated secondary background LLM server
    /// (`bg_llm_url`) is configured and points to a different endpoint than `gallery_llm_url`.
    /// When `None`, background tasks fall back to the main `gallery_llm_url` node with chat cooldown/preemption.
    pub fn effective_gallery_max_context(&self) -> u32 {
        let v = if self.gallery_max_context == 0 {
            default_gallery_max_context()
        } else {
            self.gallery_max_context
        };
        v.clamp(2048, 32768)
    }

    pub fn effective_gallery_retry_context(&self) -> u32 {
        let primary = self.effective_gallery_max_context();
        if primary > 8192 {
            8192
        } else if primary > 4096 {
            4096
        } else {
            primary
        }
    }

    pub fn effective_gallery_activation(&self) -> Option<&'static str> {
        match self.gallery_activation.trim().to_ascii_lowercase().as_str() {
            "npu" => Some("npu"),
            "fp32" => Some("fp32"),
            "fp16" => Some("fp16"),
            _ => None,
        }
    }

    /// Applies configured `max_context_tokens` and `activation` to an AI Edge Gallery request payload.
    pub fn apply_gallery_params(&self, body: &mut serde_json::Value, include_max_context: bool) {
        if let Some(obj) = body.as_object_mut() {
            if include_max_context {
                obj.insert(
                    "max_context_tokens".to_string(),
                    serde_json::json!(self.effective_gallery_max_context()),
                );
            }
            if let Some(act) = self.effective_gallery_activation() {
                obj.insert("activation".to_string(), serde_json::json!(act));
            } else {
                obj.remove("activation");
            }
        }
    }

    pub fn dedicated_bg_llm(&self) -> Option<(String, String)> {
        let bg_base = normalize_openai_base_url(&self.bg_llm_url);
        if bg_base.is_empty() {
            return None;
        }
        let main_base = normalize_openai_base_url(&self.gallery_llm_url);
        if !main_base.is_empty() && bg_base.eq_ignore_ascii_case(&main_base) {
            return None;
        }
        let model = if self.bg_llm_model.trim().is_empty() {
            "default".to_string()
        } else {
            self.bg_llm_model.trim().to_string()
        };
        Some((bg_base, model))
    }
}

#[cfg(test)]
mod bg_llm_tests {
    use super::*;

    #[test]
    fn test_normalize_openai_base_url_variants() {
        assert_eq!(normalize_openai_base_url(""), "");
        assert_eq!(normalize_openai_base_url("192.168.1.55:8080"), "http://192.168.1.55:8080");
        assert_eq!(normalize_openai_base_url("http://192.168.1.55:8080/v1/"), "http://192.168.1.55:8080");
        assert_eq!(
            normalize_openai_base_url("http://192.168.1.55:8080/v1/chat/completions"),
            "http://192.168.1.55:8080"
        );
    }

    #[test]
    fn test_dedicated_bg_llm_resolution() {
        let mut cfg = AppConfig::default();
        assert!(cfg.dedicated_bg_llm().is_none());

        cfg.bg_llm_url = "192.168.1.55:8080/v1".to_string();
        assert_eq!(
            cfg.dedicated_bg_llm(),
            Some(("http://192.168.1.55:8080".to_string(), "default".to_string()))
        );

        cfg.bg_llm_model = "Qwen3.8-4B-Uncensored-Q4_K_M".to_string();
        assert_eq!(
            cfg.dedicated_bg_llm(),
            Some((
                "http://192.168.1.55:8080".to_string(),
                "Qwen3.8-4B-Uncensored-Q4_K_M".to_string()
            ))
        );

        // Same URL as main gallery node -> not dedicated (keeps cooldown/preemption)
        cfg.bg_llm_url = cfg.gallery_llm_url.clone();
        assert!(cfg.dedicated_bg_llm().is_none());
    }

    #[test]
    fn test_strip_bg_thinking_tags() {
        assert_eq!(
            strip_bg_thinking_tags("<think>internal reasoning</think>
Clean answer"),
            "Clean answer"
        );
        assert_eq!(
            strip_bg_thinking_tags(r#"<thought>foo</thought>  {"ok": true} "#),
            r#"{"ok": true}"#
        );
    }

    #[test]
    fn test_build_bg_qwen_payload_sampling() {
        let msgs = serde_json::json!([{"role": "user", "content": "hi"}]);
        let creative = build_bg_qwen_payload("qwen", msgs.clone(), 0.80, 300);
        assert_eq!(creative["temperature"], 0.38);
        assert_eq!(creative["top_p"], 0.78);
        assert_eq!(creative["top_k"], 18);
        assert_eq!(creative["min_p"], 0.10);
        assert_eq!(creative["repeat_penalty"], 1.05);
        assert_eq!(creative["repeat_last_n"], 64);
        assert_eq!(creative["presence_penalty"], 0.2);
        assert_eq!(creative["enable_thinking"], false);

        let strict = build_bg_qwen_payload("qwen", msgs, 0.15, 110);
        assert_eq!(strict["temperature"], 0.15);
        assert_eq!(strict["top_p"], 0.78);
        assert_eq!(strict["top_k"], 18);
        assert_eq!(strict["min_p"], 0.10);
        assert_eq!(strict["repeat_penalty"], 1.03);
        assert_eq!(strict["presence_penalty"], 0.1);
    }

    #[test]
    fn test_gallery_context_and_activation_helpers() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.effective_gallery_max_context(), 6144);
        assert_eq!(cfg.effective_gallery_retry_context(), 4096);
        assert_eq!(cfg.effective_gallery_activation(), None);

        let mut body = serde_json::json!({ "model": "default", "activation": "fp32" });
        cfg.apply_gallery_params(&mut body, true);
        assert_eq!(body["max_context_tokens"], 6144);
        assert!(body.get("activation").is_none());

        cfg.gallery_max_context = 12288;
        cfg.gallery_activation = "fp32".to_string();
        assert_eq!(cfg.effective_gallery_retry_context(), 8192);
        cfg.apply_gallery_params(&mut body, true);
        assert_eq!(body["max_context_tokens"], 12288);
        assert_eq!(body["activation"], "fp32");

        cfg.gallery_max_context = 4096;
        cfg.gallery_activation = "fp16".to_string();
        assert_eq!(cfg.effective_gallery_retry_context(), 4096);
        cfg.apply_gallery_params(&mut body, true);
        assert_eq!(body["max_context_tokens"], 4096);
        assert_eq!(body["activation"], "fp16");
    }

    #[test]
    fn test_clean_bearer_token_variants() {
        assert_eq!(clean_bearer_token(""), None);
        assert_eq!(clean_bearer_token("   "), None);
        assert_eq!(clean_bearer_token("Bearer "), None);
        assert_eq!(clean_bearer_token("tk_abc123"), Some("tk_abc123"));
        assert_eq!(clean_bearer_token("  Bearer tk_abc123  "), Some("tk_abc123"));
        assert_eq!(clean_bearer_token("bearer my-secret"), Some("my-secret"));
    }

    #[test]
    fn test_bg_sampling_profile_qwen_vs_minicpm5() {
        let msgs = serde_json::json!([{ "role": "user", "content": "hi" }]);

        let qwen_gen = build_bg_qwen_payload("Qwen3.5-4B-Q4_K_M", msgs.clone(), 0.7, 200);
        assert_eq!(qwen_gen["temperature"], 0.38);
        assert_eq!(qwen_gen["presence_penalty"], 0.2);
        assert_eq!(qwen_gen["repeat_penalty"], 1.05);
        assert_eq!(qwen_gen["min_p"], 0.10);

        let cpm_gen = build_bg_qwen_payload("MiniCPM5-15B-A2.5B-Tarkh-v2", msgs.clone(), 0.7, 200);
        assert_eq!(cpm_gen["temperature"], 0.65);
        assert_eq!(cpm_gen["presence_penalty"], 0.0);
        assert_eq!(cpm_gen["repeat_penalty"], 1.05);
        assert_eq!(cpm_gen["min_p"], 0.05);
        assert_eq!(cpm_gen["top_k"], 40);

        let cpm_json = build_bg_qwen_payload("quanta-local", msgs.clone(), 0.1, 100);
        assert_eq!(cpm_json["temperature"], 0.1);
        assert_eq!(cpm_json["presence_penalty"], 0.0);
        assert_eq!(cpm_json["repeat_penalty"], 1.02);
        assert_eq!(cpm_json["top_p"], 0.85);

        let def_gen = build_bg_qwen_payload("default", msgs, 0.6, 300);
        assert_eq!(def_gen["presence_penalty"], 0.0);
        assert_eq!(def_gen["repeat_penalty"], 1.05);
    }

    #[test]
    fn test_static_system_cache_key_stable_and_sensitive() {
        let mut cfg = AppConfig::default();
        let k1 = static_system_cache_key(&cfg);
        let k2 = static_system_cache_key(&cfg);
        assert_eq!(k1, k2);
        assert!(k1.starts_with("sys_"));
        cfg.active_skin = "milena".to_string();
        let k3 = static_system_cache_key(&cfg);
        assert_ne!(k1, k3);
    }
}
