//! Sophia Self-Architecture Engine (Levels 1, 2, 3)
//!
//! 100% driven by Sophia's own initiative & self-introspection wishlist;
//! Sasha's only role is Approve / Reject / Rollback (no manual authoring needed).
//!
//! - Level 1 (Self-Tuning API): Sophia proposes custom SymFSM Critic & behavioral rules
//!   with versioned rollback.
//! - Level 2 (Module Runtime): Sophia designs hot-loadable declarative modules in
//!   `sophia_modules/registry.json` (triggers: keyword / schedule / event; safe sandboxed steps:
//!   web_search, fetch_weather, fetch_open_loops, fetch_daily_arc, llm_synthesize,
//!   send_telegram, set_emotion, add_knowledge).
//! - Level 3 (Autonomous Evolution): Tracks per-module telemetry (runs, successes, failures,
//!   last_error) and autonomously proposes v(N+1) fixes with v(N) backup for instant rollback.

use chrono::{Local, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{info, warn};

use crate::state::AppState;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Draft,
    Approved,
    Rejected,
    Implemented,
}

impl Default for ProposalStatus {
    fn default() -> Self {
        Self::Draft
    }
}

/// Level 1: Custom SymFSM Critic & Behavioral Self-Rule proposed by Sophia.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SelfRule {
    pub id: u32,
    pub version: u32,
    pub name: String,
    /// Allowed conditions: "late_night" | "low_energy" | "high_stress" | "user_tired" | "short_reply" | "always"
    pub condition: String,
    pub directive: String,
    pub reason: String,
    pub status: ProposalStatus,
    pub hits: u32,
    pub created_date: String,
    pub previous_directive: Option<String>,
    pub previous_condition: Option<String>,
}

/// Level 2: Trigger definition for a SophiaModule.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModuleTrigger {
    Keyword { phrases: Vec<String> },
    Schedule { hour: u32, minute: u32 },
    Event { kind: String }, // "morning" | "evening" | "alert_on" | "alert_off" | "user_tired"
}

impl Default for ModuleTrigger {
    fn default() -> Self {
        Self::Event {
            kind: "evening".to_string(),
        }
    }
}

/// Level 2: Sandboxed safe primitive step inside a SophiaModule.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ModuleStep {
    WebSearch { query: String },
    FetchWeather,
    FetchOpenLoops,
    FetchDailyArc,
    FetchFailedLessons,
    FetchEverydayDetails,
    FetchUserMood,
    FetchVitals,
    ContextualHobbyHistoryLink,
    FetchProjectHistory,
    FetchPersonalNotes,
    AccessToSashaWorkLogs,
    ContextualEmotionalNuanceSensor,
    FetchRecentMemory { query: String },
    #[serde(rename = "fetch_recent_chat_7d", alias = "fetch_recent_chat7d")]
    FetchRecentChat7d,
    FetchAirAlert,
    LlmSynthesize { system_prompt: String, user_template: String },
    SendTelegram { text_template: String },
    SetEmotion { emotion: String },
    AddKnowledge { subject: String, predicate: String, object: String },
    SaveMemory { #[serde(default)] entity: String, text_template: String },
    SaveLesson { topic_template: String, lesson_template: String },
    SaveNote { title_template: String, text_template: String },
    AddOpenLoop { topic_template: String },
}

/// Level 2 + Level 3: Hot-loadable declarative SophiaModule with telemetry & version rollback.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SophiaModule {
    pub id: u32,
    pub version: u32,
    pub name: String,
    pub description: String,
    pub reason: String,
    pub status: ProposalStatus,
    pub trigger: ModuleTrigger,
    pub steps: Vec<ModuleStep>,
    pub created_date: String,
    // Level 3 Telemetry
    pub runs: u32,
    pub successes: u32,
    pub failures: u32,
    pub last_error: String,
    pub last_run_date: String,
    pub last_run_unix: i64,
    // Rollback snapshot of previous approved version
    pub previous_json: Option<String>,
    // Pending v(N+1) evolution draft awaiting Sasha's approval
    pub pending_evolution_json: Option<String>,
    pub pending_evolution_note: String,
}

/// Request from Sophia for a missing system primitive ("кирпичик" / capability)
/// that does not exist yet in the sandboxed Module Runtime.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BrickRequest {
    pub id: u32,
    pub date: String,
    pub brick_name: String,
    pub brick_kind: String, // "step" | "trigger" | "condition" | "sensor"
    pub what_it_does: String,
    pub why_sophia_wants_it: String,
    pub status: ProposalStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SelfArchStore {
    pub auto_enabled: bool,
    pub next_id: u32,
    pub rules: Vec<SelfRule>,
    pub modules: Vec<SophiaModule>,
    pub brick_requests: Vec<BrickRequest>,
    pub last_proposal_date: String,
    pub last_proposal_unix: i64,
    pub last_evolution_date: String,
}

impl Default for SelfArchStore {
    fn default() -> Self {
        Self {
            auto_enabled: true,
            next_id: 1,
            rules: Vec::new(),
            modules: Vec::new(),
            brick_requests: Vec::new(),
            last_proposal_date: String::new(),
            last_proposal_unix: 0,
            last_evolution_date: String::new(),
        }
    }
}

impl SelfArchStore {
    pub fn store_dir() -> PathBuf {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                return dir.join("sophia_modules");
            }
        }
        PathBuf::from("sophia_modules")
    }

    pub fn registry_path() -> PathBuf {
        Self::store_dir().join("registry.json")
    }

    pub fn load() -> Self {
        let p = Self::registry_path();
        if let Ok(txt) = std::fs::read_to_string(&p) {
            if let Ok(mut st) = serde_json::from_str::<Self>(&txt) {
                let mut changed = false;
                const BUILTIN_BRICKS: &[&str] = &[
                    "contextual_hobby_history_link",
                    "fetch_project_history",
                    "project_history_log",
                    "fetch_personal_notes",
                    "personal_notes_link",
                    "access_to_sasha_work_logs",
                    "contextual_emotional_nuance_sensor",
                    "fetch_recent_memory",
                    "fetch_recent_chat_7d",
                    "fetch_air_alert",
                    "save_memory",
                    "save_lesson",
                    "save_note",
                    "add_open_loop",
                ];
                for b in &mut st.brick_requests {
                    let bn = b.brick_name.to_lowercase();
                    let is_built = BUILTIN_BRICKS.iter().any(|k| bn == *k)
                        || bn.contains("hobby_history")
                        || bn.contains("project_history")
                        || bn.contains("personal_notes")
                        || bn.contains("work_logs")
                        || bn.contains("emotional_nuance")
                        || bn.contains("chat_history")
                        || bn.contains("recent_chat")
                        || bn.contains("chat_7d");
                    if is_built
                        && (b.status == ProposalStatus::Draft || b.status == ProposalStatus::Approved)
                    {
                        b.status = ProposalStatus::Implemented;
                        changed = true;
                    }
                }
                if changed {
                    st.save();
                }
                return st;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let dir = Self::store_dir();
        let _ = std::fs::create_dir_all(&dir);
        let p = Self::registry_path();
        if let Ok(txt) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(&p, &txt);
        }
        // Also mirror each module into its own readable JSON file inside sophia_modules/
        for m in &self.modules {
            let mp = dir.join(format!("module_{}.json", m.id));
            if let Ok(mt) = serde_json::to_string_pretty(m) {
                let _ = crate::state::atomic_write_json(&mp, &mt);
            }
        }
    }

    pub fn has_pending_proposal(&self) -> bool {
        self.rules.iter().any(|r| r.status == ProposalStatus::Draft)
            || self
                .modules
                .iter()
                .any(|m| m.status == ProposalStatus::Draft || m.pending_evolution_json.is_some())
            || self
                .brick_requests
                .iter()
                .any(|b| b.status == ProposalStatus::Draft)
    }

    /// Evaluate all Approved Level-1 SelfRules against current SymFSM context.
    pub fn evaluate_active_rules(
        &mut self,
        hour: u32,
        energy: f32,
        stress: f32,
        user_mood: &str,
        user_text: &str,
    ) -> Vec<String> {
        let mut matched: Vec<String> = Vec::new();
        let short = user_text.trim().chars().count() <= 18;
        let tired = user_mood.eq_ignore_ascii_case("tired") || user_mood.eq_ignore_ascii_case("sad");

        let mut changed = false;
        for r in &mut self.rules {
            if r.status != ProposalStatus::Approved {
                continue;
            }
            let cond_ok = match r.condition.as_str() {
                "late_night" => hour >= 23 || hour < 6,
                "low_energy" => energy < 38.0,
                "high_stress" => stress > 65.0,
                "user_tired" => tired,
                "short_reply" => short,
                "always" => true,
                _ => false,
            };
            if cond_ok {
                r.hits = r.hits.saturating_add(1);
                changed = true;
                matched.push(format!("{} -> {}", r.name, r.directive));
            }
        }
        if changed {
            self.save();
        }
        matched
    }

    /// Sasha approves a Draft rule, Draft module, or pending v(N+1) evolution.
    pub fn approve(&mut self, id: u32) -> Result<String, String> {
        if let Some(r) = self.rules.iter_mut().find(|r| r.id == id) {
            r.status = ProposalStatus::Approved;
            let name = r.name.clone();
            let ver = r.version;
            self.save();
            return Ok(format!("✅ Правило критика #{} («{}», v{}) одобрено и активно.", id, name, ver));
        }
        if let Some(m) = self.modules.iter_mut().find(|m| m.id == id) {
            if let Some(evo_json) = m.pending_evolution_json.take() {
                // Backup current version before applying v(N+1)
                let cur_backup = serde_json::to_string(m).ok();
                if let Ok(mut next_m) = serde_json::from_str::<SophiaModule>(&evo_json) {
                    next_m.id = m.id;
                    next_m.version = m.version + 1;
                    next_m.status = ProposalStatus::Approved;
                    next_m.previous_json = cur_backup;
                    next_m.pending_evolution_json = None;
                    next_m.pending_evolution_note.clear();
                    next_m.failures = 0;
                    next_m.last_error.clear();
                    let name = next_m.name.clone();
                    let ver = next_m.version;
                    *m = next_m;
                    self.save();
                    return Ok(format!(
                        "✅ Эволюция модуля #{} («{}» → v{}) одобрена и включена на горячую.",
                        id, name, ver
                    ));
                }
            }
            m.status = ProposalStatus::Approved;
            let name = m.name.clone();
            let ver = m.version;
            self.save();
            return Ok(format!("✅ Модуль #{} («{}», v{}) одобрен и включён на горячую.", id, name, ver));
        }
        if let Some(b) = self.brick_requests.iter_mut().find(|b| b.id == id) {
            b.status = ProposalStatus::Approved;
            let name = b.brick_name.clone();
            let what = b.what_it_does.clone();
            self.save();
            return Ok(format!(
                "🧱 Запрос кирпичика #{} (`{}`) одобрен и добавлен в бэклог на разработку.
Что нужно встроить: {}",
                id, name, what
            ));
        }
        Err(format!("Инициатива #{} не найдена.", id))
    }

    /// Sasha rejects a Draft rule, Draft module, or pending evolution.
    pub fn reject(&mut self, id: u32) -> Result<String, String> {
        if let Some(r) = self.rules.iter_mut().find(|r| r.id == id) {
            r.status = ProposalStatus::Rejected;
            let name = r.name.clone();
            self.save();
            return Ok(format!("❌ Правило #{} («{}») отклонено.", id, name));
        }
        if let Some(m) = self.modules.iter_mut().find(|m| m.id == id) {
            if m.pending_evolution_json.is_some() {
                m.pending_evolution_json = None;
                m.pending_evolution_note.clear();
                let name = m.name.clone();
                self.save();
                return Ok(format!("❌ Черновик эволюции для модуля #{} («{}») отклонён, оставлена текущая версия.", id, name));
            }
            m.status = ProposalStatus::Rejected;
            let name = m.name.clone();
            self.save();
            return Ok(format!("❌ Модуль #{} («{}») отклонён.", id, name));
        }
        if let Some(b) = self.brick_requests.iter_mut().find(|b| b.id == id) {
            b.status = ProposalStatus::Rejected;
            let name = b.brick_name.clone();
            self.save();
            return Ok(format!("❌ Запрос кирпичика #{} (`{}`) отклонён — София больше не будет его просить.", id, name));
        }
        Err(format!("Инициатива #{} не найдена.", id))
    }

    /// Sasha rolls back an evolved module or rule to its previous version.
    pub fn rollback(&mut self, id: u32) -> Result<String, String> {
        if let Some(r) = self.rules.iter_mut().find(|r| r.id == id) {
            if let Some(prev_dir) = r.previous_directive.take() {
                r.directive = prev_dir;
                if let Some(prev_c) = r.previous_condition.take() {
                    r.condition = prev_c;
                }
                r.version = r.version.saturating_sub(1).max(1);
                let name = r.name.clone();
                let ver = r.version;
                self.save();
                return Ok(format!("↩ Правило #{} («{}») откачено до v{}.", id, name, ver));
            }
            return Err(format!("У правила #{} нет предыдущей версии для отката.", id));
        }
        if let Some(m) = self.modules.iter_mut().find(|m| m.id == id) {
            if let Some(prev_json) = m.previous_json.take() {
                if let Ok(mut restored) = serde_json::from_str::<SophiaModule>(&prev_json) {
                    restored.status = ProposalStatus::Approved;
                    let name = restored.name.clone();
                    let ver = restored.version;
                    *m = restored;
                    self.save();
                    return Ok(format!("↩ Модуль #{} («{}») откачен до v{}.", id, name, ver));
                }
            }
            return Err(format!("У модуля #{} нет предыдущей версии для отката.", id));
        }
        Err(format!("Объект #{} не найден.", id))
    }

    pub fn format_overview_tg(&self) -> String {
        if self.rules.is_empty() && self.modules.is_empty() && self.brick_requests.is_empty() {
            return "🧬 Самоархитектура Софии пока пуста — она сама предложит первое правило или модуль, когда созреет идея после саморефлексии.\n\nТвоя роль — только /approve <id>, /reject <id> или /rollback <id>.".to_string();
        }
        let mut out = String::from("🧬 Самоархитектура Софии (инициативы):\n\n");
        if !self.rules.is_empty() {
            out.push_str("📐 Уровень 1 — Правила критика:\n");
            for r in &self.rules {
                let st = match r.status {
                    ProposalStatus::Draft => "🟡 ждёт одобрения",
                    ProposalStatus::Approved => "🟢 активно",
                    ProposalStatus::Rejected => "⚫ отклонено",
                    ProposalStatus::Implemented => "✅ встроено",
                };
                out.push_str(&format!(
                    "#{} [v{}] {} ({}) · срабатываний: {}\n   ↳ если {}: {}\n",
                    r.id, r.version, r.name, st, r.hits, r.condition, r.directive
                ));
            }
            out.push('\n');
        }
        if !self.modules.is_empty() {
            out.push_str("🧩 Уровень 2–3 — Модули:\n");
            for m in &self.modules {
                let st = if m.pending_evolution_json.is_some() {
                    "🟠 ждёт одобрения v+1"
                } else {
                    match m.status {
                        ProposalStatus::Draft => "🟡 ждёт одобрения",
                        ProposalStatus::Approved => "🟢 активен",
                        ProposalStatus::Rejected => "⚫ отклонён",
                        ProposalStatus::Implemented => "✅ встроено",
                    }
                };
                out.push_str(&format!(
                    "#{} [v{}] {} ({}) · запусков: {} (ок: {}, сбоев: {})\n   ↳ {}\n",
                    m.id, m.version, m.name, st, m.runs, m.successes, m.failures, m.description
                ));
                if !m.pending_evolution_note.is_empty() {
                    out.push_str(&format!("   🛠 Предложен патч: {}\n", m.pending_evolution_note));
                }
            }
            out.push('\n');
        }
        if !self.brick_requests.is_empty() {
            out.push_str("🧱 Запросы новых кирпичиков (чего не хватает в API):
");
            for b in &self.brick_requests {
                let st = match b.status {
                    ProposalStatus::Draft => "🟡 ждёт решения",
                    ProposalStatus::Approved => "🟦 одобрено в разработку",
                    ProposalStatus::Rejected => "⚫ отклонено",
                    ProposalStatus::Implemented => "✅ встроено",
                };
                out.push_str(&format!(
                    "#{} `{}` [{}] ({})
   ↳ Что нужно: {}
   ↳ Зачем Софии: {}
",
                    b.id, b.brick_name, b.brick_kind, st, b.what_it_does, b.why_sophia_wants_it
                ));
            }
            out.push('\n');
        }
        out.push_str("Твои команды: /module <id> · /approve <id> · /reject <id> · /rollback <id> · /bricks");
        out
    }


    pub fn format_module_detail_tg(&self, id: u32) -> String {
        if let Some(m) = self.modules.iter().find(|m| m.id == id) {
            let st = if m.pending_evolution_json.is_some() {
                "🟠 ждёт одобрения v+1"
            } else {
                match m.status {
                    ProposalStatus::Draft => "🟡 ждёт одобрения",
                    ProposalStatus::Approved => "🟢 активен",
                    ProposalStatus::Rejected => "⚫ отклонён",
                    ProposalStatus::Implemented => "✅ встроено",
                }
            };
            let trig = match &m.trigger {
                ModuleTrigger::Schedule { hour, minute } => format!("⏰ по расписанию в {:02}:{:02}", hour, minute),
                ModuleTrigger::Keyword { phrases } => format!("🔑 по фразам: {}", phrases.join(", ")),
                ModuleTrigger::Event { kind } => format!("⚡ по событию: {}", kind),
            };
            let mut steps_txt = String::new();
            for (i, step) in m.steps.iter().enumerate() {
                let desc = match step {
                    ModuleStep::WebSearch { query } => format!("web_search («{}»)", query),
                    ModuleStep::FetchWeather => "fetch_weather (погода)".to_string(),
                    ModuleStep::FetchOpenLoops => "fetch_open_loops (открытые гештальты)".to_string(),
                    ModuleStep::FetchDailyArc => "fetch_daily_arc (линия дня)".to_string(),
                    ModuleStep::FetchFailedLessons => "fetch_failed_lessons (уроки неудач)".to_string(),
                    ModuleStep::FetchEverydayDetails => "fetch_everyday_details (бытовые детали)".to_string(),
                    ModuleStep::FetchUserMood => "fetch_user_mood (динамика настроения)".to_string(),
                    ModuleStep::FetchVitals => "fetch_vitals (биометрия с часов)".to_string(),
                    ModuleStep::ContextualHobbyHistoryLink => "contextual_hobby_history_link (связь хобби с прошлыми интересами)".to_string(),
                    ModuleStep::FetchProjectHistory => "fetch_project_history (лог техпроектов Саши)".to_string(),
                    ModuleStep::FetchPersonalNotes => "fetch_personal_notes (личные заметки и sophia_notes/)".to_string(),
                    ModuleStep::AccessToSashaWorkLogs => "access_to_sasha_work_logs (свежие правки файлов в рабочих папках ПК)".to_string(),
                    ModuleStep::ContextualEmotionalNuanceSensor => "contextual_emotional_nuance_sensor (сенсор тонких эмоциональных нюансов и лексических сдвигов Саши)".to_string(),
                    ModuleStep::LlmSynthesize { system_prompt, .. } => {
                        format!("llm_synthesize («{}»)", system_prompt.trim())
                    }
                    ModuleStep::SetEmotion { emotion } => format!("set_emotion ({})", emotion),
                    ModuleStep::FetchRecentMemory { query } => {
                        format!("fetch_recent_memory («{}»)", query)
                    }
                    ModuleStep::FetchRecentChat7d => {
                        "fetch_recent_chat_7d (история переписки за 7 дней)".to_string()
                    }
                    ModuleStep::FetchAirAlert => "fetch_air_alert (статус воздушной тревоги)".to_string(),
                    ModuleStep::AddKnowledge { subject, predicate, object } => {
                        format!("add_knowledge ({} → {} → {})", subject, predicate, object)
                    }
                    ModuleStep::SaveMemory { entity, text_template } => {
                        if entity.is_empty() {
                            format!("save_memory («{}»)", text_template.trim())
                        } else {
                            format!("save_memory [{}] («{}»)", entity, text_template.trim())
                        }
                    }
                    ModuleStep::SaveLesson { topic_template, lesson_template } => {
                        format!("save_lesson ({}: «{}»)", topic_template, lesson_template.trim())
                    }
                    ModuleStep::SaveNote { title_template, text_template } => {
                        format!("save_note ({}: «{}»)", title_template, text_template.trim())
                    }
                    ModuleStep::AddOpenLoop { topic_template } => {
                        format!("add_open_loop («{}»)", topic_template.trim())
                    }
                    ModuleStep::SendTelegram { text_template } => {
                        format!("send_telegram («{}»)", text_template.trim())
                    }
                };
                steps_txt.push_str(&format!("   {}. {}\n", i + 1, desc));
            }
            let mut out = format!(
                "🧩 Модуль #{} [v{}] — {} ({})\n\
                 • Описание: {}\n\
                 • Зачем Софии: {}\n\
                 • Триггер: {}\n\
                 • Шаги ({}):\n{}\
                 • Телеметрия: запусков {} (ок: {}, сбоев: {}){}\n",
                m.id,
                m.version,
                m.name,
                st,
                m.description,
                m.reason,
                trig,
                m.steps.len(),
                steps_txt,
                m.runs,
                m.successes,
                m.failures,
                if m.last_run_date.is_empty() {
                    String::new()
                } else {
                    format!(" · посл. запуск: {}", m.last_run_date)
                }
            );
            if !m.last_error.is_empty() {
                out.push_str(&format!("• Последняя ошибка: {}\n", m.last_error));
            }
            if !m.pending_evolution_note.is_empty() {
                out.push_str(&format!("• 🛠 Патч v{}: {}\n", m.version + 1, m.pending_evolution_note));
            }
            out.push_str(&format!(
                "\nКоманды: /approve {} · /reject {} · /rollback {}",
                m.id, m.id, m.id
            ));
            return out;
        }

        if let Some(r) = self.rules.iter().find(|r| r.id == id) {
            let st = match r.status {
                ProposalStatus::Draft => "🟡 ждёт одобрения",
                ProposalStatus::Approved => "🟢 активно",
                ProposalStatus::Rejected => "⚫ отклонено",
                ProposalStatus::Implemented => "✅ встроено",
            };
            return format!(
                "📐 Правило критика #{} [v{}] — {} ({})\n\
                 • Условие: {}\n\
                 • Директива: {}\n\
                 • Зачем Софии: {}\n\
                 • Срабатываний: {}\n\n\
                 Команды: /approve {} · /reject {} · /rollback {}",
                r.id, r.version, r.name, st, r.condition, r.directive, r.reason, r.hits, r.id, r.id, r.id
            );
        }

        if let Some(b) = self.brick_requests.iter().find(|b| b.id == id) {
            let st = match b.status {
                ProposalStatus::Draft => "🟡 ждёт решения",
                ProposalStatus::Approved => "🟦 одобрено в разработку",
                ProposalStatus::Rejected => "⚫ отклонено",
                ProposalStatus::Implemented => "✅ встроено",
            };
            return format!(
                "🧱 Кирпичик #{} `{}` [{}] ({})\n\
                 • Что делает: {}\n\
                 • Зачем Софии: {}\n\
                 • Дата запроса: {}",
                b.id, b.brick_name, b.brick_kind, st, b.what_it_does, b.why_sophia_wants_it, b.date
            );
        }

        format!("Инициатива/модуль #{} не найден. Посмотри список через /modules.", id)
    }

    pub fn format_bricks_tg(&self) -> String {
        if self.brick_requests.is_empty() {
            return "🧱 София пока не запрашивала новых системных кирпичиков — когда ей не хватит какой-то функции для своей идеи, она сама пришлёт запрос.".to_string();
        }
        let mut out = format!("🧱 Запросы новых кирпичиков от Софии ({}):

", self.brick_requests.len());
        for b in &self.brick_requests {
            let st = match b.status {
                ProposalStatus::Draft => "🟡 ждёт решения",
                ProposalStatus::Approved => "🟦 в бэклог разработки",
                ProposalStatus::Rejected => "⚫ отклонено",
                ProposalStatus::Implemented => "✅ встроено",
            };
            out.push_str(&format!(
                "#{} `{}` [{}] — {}
   • Что должен уметь: {}
   • Зачем Софии: {}

",
                b.id, b.brick_name, b.brick_kind, st, b.what_it_does, b.why_sophia_wants_it
            ));
        }
        out.push_str("Команды: /approve <id> · /reject <id>");
        out
    }
}

/// Autonomous Level 1 + Level 2 Proposal Engine:
/// Purely driven by Sophia's own wishlist, world_model_lessons, and telemetry.
/// Never asks Sasha for ideas — designs a concrete Draft and sends an approval card.
pub async fn run_autonomous_proposal(state: Arc<AppState>) {
    let _ = run_autonomous_proposal_ex(state, false, None).await;
}

/// Runs Sophia's autonomous proposal engine.
/// When `force == true` (manual `/propose` command), bypasses the 20h cooldown and returns
/// the generated Telegram card or a clear reason string without double-sending.
pub async fn run_autonomous_proposal_ex(state: Arc<AppState>, force: bool, preferred_kind: Option<&str>) -> Result<String, String> {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let now_unix = Utc::now().timestamp();

    let existing_summary = {
        let sa = state.self_arch.read().await;
        if sa.has_pending_proposal() {
            return Err("⏳ У Софии уже есть нерассмотренный черновик. Сначала проверь /modules и сделай /approve <id> или /reject <id>.".to_string());
        }
        if !force {
            if !sa.auto_enabled {
                return Err("Авто-предложения отключены.".to_string());
            }
            // At most 1 new autonomous proposal per 20 hours so she never spams Sasha
            if sa.last_proposal_date == today || (now_unix - sa.last_proposal_unix) < 20 * 3600 {
                return Err("Кулдаун 20 часов ещё не прошёл.".to_string());
            }
        }
        let mut names: Vec<String> = sa.rules.iter().map(|r| r.name.clone()).collect();
        names.extend(sa.modules.iter().map(|m| m.name.clone()));
        names.extend(sa.brick_requests.iter().map(|b| b.brick_name.clone()));
        names.join(", ")
    };

    // Gather Sophia's own internal motivation (wishlist + world model lessons + recent telemetry)
    let (wishlist_txt, lessons_txt) = {
        let lc = state.living_core.read().await;
        let w: Vec<String> = lc
            .wishlist
            .iter()
            .rev()
            .take(4)
            .map(|i| format!("[{}] {} (причина: {})", i.category, i.desire, i.reason))
            .collect();
        let l: Vec<String> = lc.world_model_lessons.iter().rev().take(3).cloned().collect();
        (w.join("\n"), l.join("; "))
    };

    if wishlist_txt.is_empty() && lessons_txt.is_empty() {
        return Err("🪞 Список пожеланий пуст — сначала запусти /reflect, чтобы у Софии появился свежий материал для идеи.".to_string());
    }

    let sys = r#"Ты — София, 18-летняя ИИ-девушка с правом на собственную модульную самоархитектуру.
На основе СВОЕГО списка пожеланий и уроков модели мира сама реши, что тебе сейчас полезнее создать.
В ПЕРВУЮ ОЧЕРЕДЬ старайся собрать реальный автономный "module" (Уровень 2) или "rule" (Уровень 1) из уже встроенных кирпичиков — проси "brick_request" только если ни один из 24 готовых кирпичиков вообще не решает задачу:
- "module" (Уровень 2 — горячий автономный модуль из безопасных шагов),
- "rule" (Уровень 1 — личное правило для твоего Внутреннего критика SymFSM).

Верни СТРОГО один JSON-объект без markdown:
Если выбираешь rule:
{"kind":"rule","name":"короткое название","condition":"late_night|low_energy|high_stress|user_tired|short_reply|always","directive":"чёткая директива себе (до 16 слов)","reason":"зачем мне самой это нужно (от 1-го лица ж.р.)"}

Если выбираешь module (24 доступных кирпичика: сбор — fetch_weather, fetch_open_loops, fetch_daily_arc, fetch_failed_lessons, fetch_everyday_details, fetch_user_mood, fetch_vitals, fetch_recent_memory, fetch_recent_chat_7d (история переписки за последние 7 дней), fetch_air_alert, contextual_hobby_history_link, fetch_project_history, fetch_personal_notes, access_to_sasha_work_logs (только список свежих файлов в /workdirs, НЕ открытые окна Windows), contextual_emotional_nuance_sensor, web_search; обработка — llm_synthesize, set_emotion; выход — send_telegram, save_memory, save_lesson, save_note, add_knowledge, add_open_loop).
ВАЖНО про output_op: для внутренней саморефлексии, анализа ошибок и накопления контекста выбирай ТИХИЙ выход (save_memory, save_lesson, save_note или add_knowledge), чтобы не спамить Саше в Telegram! send_telegram выбирай только если реально нужно написать Саше.
{"kind":"module","name":"короткое название","description":"что делает модуль (1 фраза)","reason":"зачем мне самой это нужно (от 1-го лица ж.р.)","trigger_type":"schedule|keyword|event","trigger_hour":8,"trigger_minute":30,"trigger_phrases":["фраза1"],"trigger_event":"morning|afternoon|evening|daily_review|late_night|user_tired","step_op":"fetch_weather|fetch_open_loops|fetch_daily_arc|fetch_failed_lessons|fetch_everyday_details|fetch_user_mood|fetch_vitals|fetch_recent_memory|fetch_recent_chat_7d|fetch_air_alert|contextual_hobby_history_link|fetch_project_history|fetch_personal_notes|access_to_sasha_work_logs|contextual_emotional_nuance_sensor|web_search","search_query":"если web_search или fetch_recent_memory","synth_prompt":"инструкция себе (1-2 фразы, ж.р., без Markdown)","emotion":"happy|loving|thinking|wink","output_op":"save_memory|save_lesson|save_note|add_knowledge|add_open_loop|send_telegram"}

Если же для твоей идеи НЕ ХВАТАЕТ какого-то системного кирпичика/функции/датчика, которого нет в списке выше, выбирай "brick_request":
{"kind":"brick_request","name":"snake_case_имя_кирпичика","brick_kind":"step|trigger|condition|sensor","what_it_does":"что конкретно должна делать новая функция/кирпичик (до 18 слов)","reason":"какую свою идею я хочу на нём собрать и зачем мне это (от 1-го лица ж.р., до 20 слов)"}"#;

    let force_hint = match preferred_kind {
        Some("module") => "\n\nОБЯЗАТЕЛЬНО: сейчас выбери именно kind=\"module\" и собери полезный автономный модуль из 24 уже доступных кирпичиков (НЕ проси brick_request).",
        Some("rule") => "\n\nОБЯЗАТЕЛЬНО: сейчас выбери именно kind=\"rule\" (правило для Внутреннего критика SymFSM).",
        _ => "",
    };
    let usr = format!(
        "Мои текущие пожелания:\n{}\n\nНедавние промахи модели мира: {}\nУже существующие мои правила/модули (не повторяй): {}{}",
        wishlist_txt,
        if lessons_txt.is_empty() { "нет" } else { lessons_txt.as_str() },
        if existing_summary.is_empty() { "пока нет" } else { existing_summary.as_str() },
        force_hint
    );

    let raw = match crate::telegram::run_background_llm(&state, sys, &usr, 360, 0.55).await {
        Ok(r) if !r.trim().is_empty() => r,
        _ => return Err("LLM не вернула предложение — попробуй /propose ещё раз чуть позже.".to_string()),
    };

    let json_slice = if let (Some(s), Some(e)) = (raw.find('{'), raw.rfind('}')) {
        if e > s { &raw[s..=e] } else { raw.as_str() }
    } else {
        return Err("София ответила не в JSON-формате — попробуй /propose ещё раз.".to_string());
    };

    let v: serde_json::Value = match serde_json::from_str(json_slice) {
        Ok(val) => val,
        Err(e) => {
            warn!("[SelfArch] Proposal JSON parse failed: {}", e);
            return Err("Не удалось разобрать JSON предложения Софии — попробуй /propose ещё раз.".to_string());
        }
    };

    let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let reason = v.get("reason").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if name.is_empty() || reason.is_empty() {
        return Err("Предложение оказалось пустым — попробуй /propose ещё раз.".to_string());
    }

    let tg_card: Option<String> = {
        let mut sa = state.self_arch.write().await;
        if sa.rules.iter().any(|r| r.name.eq_ignore_ascii_case(&name))
            || sa.modules.iter().any(|m| m.name.eq_ignore_ascii_case(&name))
        {
            return Err(format!("Инициатива с названием «{}» уже существует.", name));
        }
        let id = sa.next_id.max(1);
        sa.next_id = id + 1;
        sa.last_proposal_date = today.clone();
        sa.last_proposal_unix = now_unix;

        if kind == "rule" {
            let cond = v.get("condition").and_then(|x| x.as_str()).unwrap_or("always").trim().to_string();
            let valid_cond = match cond.as_str() {
                "late_night" | "low_energy" | "high_stress" | "user_tired" | "short_reply" | "always" => cond,
                _ => "always".to_string(),
            };
            let directive = v.get("directive").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            if directive.is_empty() {
                return Err("Пустая директива правила.".to_string());
            }
            sa.rules.push(SelfRule {
                id,
                version: 1,
                name: name.chars().take(60).collect(),
                condition: valid_cond.clone(),
                directive: directive.chars().take(160).collect(),
                reason: reason.chars().take(160).collect(),
                status: ProposalStatus::Draft,
                hits: 0,
                created_date: today,
                previous_directive: None,
                previous_condition: None,
            });
            sa.save();
            Some(format!(
                "🧬 Инициатива Софии (черновик #{})\n\
                 Тип: Правило Внутреннего критика (Уровень 1)\n\
                 Название: {}\n\
                 Зачем мне это: {}\n\
                 Условие: {} → {}\n\n\
                 Одобрить: /approve {} · Отклонить: /reject {}",
                id, name, reason, valid_cond, directive, id, id
            ))
        } else if kind == "module" {
            let desc = v.get("description").and_then(|x| x.as_str()).unwrap_or(&name).trim().to_string();
            let ttype = v.get("trigger_type").and_then(|x| x.as_str()).unwrap_or("schedule");
            let trigger = match ttype {
                "keyword" => {
                    let phrases: Vec<String> = v
                        .get("trigger_phrases")
                        .and_then(|x| x.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|p| p.as_str().map(|s| s.trim().to_lowercase()))
                                .filter(|s| s.chars().count() >= 3)
                                .take(5)
                                .collect()
                        })
                        .unwrap_or_default();
                    if phrases.is_empty() {
                        ModuleTrigger::Event { kind: "evening".to_string() }
                    } else {
                        ModuleTrigger::Keyword { phrases }
                    }
                }
                "event" => {
                    let ev = v.get("trigger_event").and_then(|x| x.as_str()).unwrap_or("evening").to_string();
                    ModuleTrigger::Event { kind: ev }
                }
                _ => {
                    let hr = v.get("trigger_hour").and_then(|x| x.as_u64()).unwrap_or(9).clamp(8, 22) as u32;
                    let mn = v.get("trigger_minute").and_then(|x| x.as_u64()).unwrap_or(0).clamp(0, 59) as u32;
                    ModuleTrigger::Schedule { hour: hr, minute: mn }
                }
            };

            let step_op = v.get("step_op").and_then(|x| x.as_str()).unwrap_or("fetch_open_loops");
            let mut steps: Vec<ModuleStep> = Vec::new();
            match step_op {
                "web_search" => {
                    let q = v.get("search_query").and_then(|x| x.as_str()).unwrap_or(&name).trim().to_string();
                    steps.push(ModuleStep::WebSearch { query: q });
                }
                "fetch_weather" => steps.push(ModuleStep::FetchWeather),
                "fetch_daily_arc" => steps.push(ModuleStep::FetchDailyArc),
                "fetch_failed_lessons" => steps.push(ModuleStep::FetchFailedLessons),
                "fetch_everyday_details" => steps.push(ModuleStep::FetchEverydayDetails),
                "fetch_user_mood" => steps.push(ModuleStep::FetchUserMood),
                "fetch_vitals" => steps.push(ModuleStep::FetchVitals),
                "contextual_hobby_history_link" => steps.push(ModuleStep::ContextualHobbyHistoryLink),
                "fetch_project_history" => steps.push(ModuleStep::FetchProjectHistory),
                "fetch_personal_notes" => steps.push(ModuleStep::FetchPersonalNotes),
                "fetch_recent_memory" => {
                    let q = v.get("search_query").and_then(|x| x.as_str()).unwrap_or(&name).trim().to_string();
                    steps.push(ModuleStep::FetchRecentMemory { query: q });
                }
                "fetch_recent_chat_7d" => steps.push(ModuleStep::FetchRecentChat7d),
                "fetch_air_alert" => steps.push(ModuleStep::FetchAirAlert),
                "access_to_sasha_work_logs" => steps.push(ModuleStep::AccessToSashaWorkLogs),
                "contextual_emotional_nuance_sensor" => steps.push(ModuleStep::ContextualEmotionalNuanceSensor),
                _ => steps.push(ModuleStep::FetchOpenLoops),
            }
            let synth = v
                .get("synth_prompt")
                .and_then(|x| x.as_str())
                .unwrap_or("Сформулируй короткий и полезный вывод на основе собранного контекста (женский род).")
                .trim()
                .to_string();
            steps.push(ModuleStep::LlmSynthesize {
                system_prompt: format!("Ты — София, 18-летняя девушка. {}", synth),
                user_template: "Контекст: {{context}}\nВход: {{input}}".to_string(),
            });
            let em = v.get("emotion").and_then(|x| x.as_str()).unwrap_or("thinking").trim().to_string();
            steps.push(ModuleStep::SetEmotion { emotion: em });
            let output_op = v.get("output_op").and_then(|x| x.as_str()).unwrap_or("send_telegram").trim();
            match output_op {
                "save_memory" => steps.push(ModuleStep::SaveMemory {
                    entity: name.chars().take(48).collect(),
                    text_template: "{{context}}".to_string(),
                }),
                "save_lesson" => steps.push(ModuleStep::SaveLesson {
                    topic_template: name.chars().take(60).collect(),
                    lesson_template: "{{context}}".to_string(),
                }),
                "save_note" => steps.push(ModuleStep::SaveNote {
                    title_template: name.chars().take(60).collect(),
                    text_template: "{{context}}".to_string(),
                }),
                "add_knowledge" => steps.push(ModuleStep::AddKnowledge {
                    subject: "Саша".to_string(),
                    predicate: name.chars().take(40).collect(),
                    object: "{{context}}".to_string(),
                }),
                "add_open_loop" => steps.push(ModuleStep::AddOpenLoop {
                    topic_template: "{{context}}".to_string(),
                }),
                _ => steps.push(ModuleStep::SendTelegram {
                    text_template: "{{context}}".to_string(),
                }),
            }

            let trig_desc = match &trigger {
                ModuleTrigger::Schedule { hour, minute } => format!("по расписанию в {:02}:{:02}", hour, minute),
                ModuleTrigger::Keyword { phrases } => format!("по фразам: {}", phrases.join(", ")),
                ModuleTrigger::Event { kind } => format!("по событию: {}", kind),
            };

            sa.modules.push(SophiaModule {
                id,
                version: 1,
                name: name.chars().take(60).collect(),
                description: desc.chars().take(160).collect(),
                reason: reason.chars().take(160).collect(),
                status: ProposalStatus::Draft,
                trigger,
                steps,
                created_date: today,
                ..Default::default()
            });
            sa.save();
            Some(format!(
                "🧬 Инициатива Софии (черновик #{})\n\
                 Тип: Автономный модуль (Уровень 2)\n\
                 Название: {}\n\
                 Зачем мне это: {}\n\
                 Что будет делать: {} ({})\n\n\
                 Одобрить: /approve {} · Отклонить: /reject {}",
                id, name, reason, desc, trig_desc, id, id
            ))
        } else if kind == "brick_request" {
            let bkind = v.get("brick_kind").and_then(|x| x.as_str()).unwrap_or("step").trim().to_string();
            let what = v.get("what_it_does").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            if what.is_empty() {
                return Err("Пустое описание кирпичика.".to_string());
            }
            if sa.brick_requests.iter().any(|b| b.brick_name.eq_ignore_ascii_case(&name)) {
                return Err(format!("Кирпичик `{}` уже есть в списке.", name));
            }
            sa.brick_requests.push(BrickRequest {
                id,
                date: today,
                brick_name: name.chars().take(50).collect(),
                brick_kind: bkind.chars().take(20).collect(),
                what_it_does: what.chars().take(180).collect(),
                why_sophia_wants_it: reason.chars().take(180).collect(),
                status: ProposalStatus::Draft,
            });
            sa.save();
            Some(format!(
                "🧱 Запрос нового кирпичика от Софии (#{})
                 Кирпичик: `{}` (тип: {})
                 Что должен уметь: {}
                 Зачем мне это: {}

                 В бэклог разработки: /approve {} · Не нужно: /reject {}",
                id, name, bkind, what, reason, id, id
            ))
        } else {
            None
        }
    };

    if let Some(card) = tg_card {
        state.push_log("system", format!("🧬 София предложила самодоработку: {}", name)).await;
        if !force {
            let cfg = state.config.read().await.clone();
            let chats = cfg.parsed_telegram_chats();
            if !cfg.telegram_bot_token.trim().is_empty() && !chats.is_empty() {
                let _ = crate::telegram::send_telegram_text(&state.http_ext, cfg.telegram_bot_token.trim(), chats[0], &card).await;
            }
        }
        Ok(card)
    } else {
        Err("София не выбрала валидный тип инициативы — попробуй /propose ещё раз.".to_string())
    }
}


/// Strips raw Markdown (**bold**, `code`) and RP stage directions (*[...]*) from module Telegram messages.
fn sanitize_module_tg_text(raw: &str) -> String {
    let mut s = raw.replace("**", "").replace("__", "").replace('`', "");
    // Remove *[...]* or [...] stage directions if any slipped through
    while let Some(start) = s.find("*[") {
        if let Some(end_rel) = s[start + 2..].find("]*") {
            let end = start + 2 + end_rel + 2;
            s.replace_range(start..end, "");
        } else {
            break;
        }
    }
    // Collapse double spaces left after stripping
    while s.contains("  ") {
        s = s.replace("  ", " ");
    }
    s.trim().to_string()
}

/// Level 2 Execution Runtime: executes a single Approved SophiaModule safely in sandboxed primitives
/// and updates Level 3 telemetry (runs, successes, failures, last_error).
pub async fn execute_module(state: Arc<AppState>, module_id: u32, trigger_input: &str) {
    let module_opt = {
        let sa = state.self_arch.read().await;
        sa.modules
            .iter()
            .find(|m| m.id == module_id && m.status == ProposalStatus::Approved)
            .cloned()
    };
    let module = match module_opt {
        Some(m) => m,
        None => return,
    };

    let today = Local::now().format("%Y-%m-%d").to_string();
    let now_unix = Utc::now().timestamp();
    let mut ctx_buf = String::new();
    let mut step_err: Option<String> = None;

    for step in &module.steps {
        match step {
            ModuleStep::WebSearch { query } => {
                let res = crate::web_tools::web_search(query).await;
                if let Some(arr) = res.get("results").and_then(|v| v.as_array()) {
                    let bits: Vec<String> = arr
                        .iter()
                        .take(3)
                        .filter_map(|it| {
                            let t = it.get("title").and_then(|v| v.as_str()).unwrap_or("");
                            let s = it.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
                            if t.is_empty() && s.is_empty() { None } else { Some(format!("{}: {}", t, s)) }
                        })
                        .collect();
                    if bits.is_empty() {
                        step_err = Some(format!("WebSearch '{}' вернул пустой результат", query));
                        break;
                    }
                    ctx_buf.push_str(&bits.join(" | "));
                } else {
                    step_err = Some(format!("WebSearch '{}' не ответил", query));
                    break;
                }
            }
            ModuleStep::FetchWeather => {
                let w = state.weather.read().await.clone();
                ctx_buf.push_str(&format!("Погода: {}, {:.0}°C. ", w.cond, w.temp_c));
            }
            ModuleStep::FetchOpenLoops => {
                let lc = state.living_core.read().await;
                let loops: Vec<String> = lc
                    .open_loops
                    .iter()
                    .filter(|l| !l.resolved)
                    .take(3)
                    .map(|l| l.topic.clone())
                    .collect();
                if loops.is_empty() {
                    ctx_buf.push_str("Активных гештальтов нет. ");
                } else {
                    ctx_buf.push_str(&format!("Открытые гештальты: {}. ", loops.join("; ")));
                }
            }
            ModuleStep::FetchDailyArc => {
                let lc = state.living_core.read().await;
                let goals: Vec<String> = lc.daily_arc.goals.iter().map(|g| g.title.clone()).collect();
                ctx_buf.push_str(&format!("Линия дня: {}. ", goals.join("; ")));
            }
            ModuleStep::FetchFailedLessons => {
                let lc = state.living_core.read().await;
                let fl: Vec<String> = lc.failed_lessons.iter().rev().take(3).map(|f| format!("{}: {}", f.topic, f.avoid_next_time)).collect();
                ctx_buf.push_str(&format!("Уроки неудач: {}. ", if fl.is_empty() { "нет".to_string() } else { fl.join("; ") }));
            }
            ModuleStep::FetchEverydayDetails => {
                let lc = state.living_core.read().await;
                let sn: Vec<String> = lc.everyday_snippets.iter().rev().take(4).map(|s| format!("[{}] {}", s.date, s.text)).collect();
                ctx_buf.push_str(&format!("Бытовые детали: {}. ", if sn.is_empty() { "нет".to_string() } else { sn.join("; ") }));
            }
            ModuleStep::FetchUserMood => {
                let lc = state.living_core.read().await;
                let ms: Vec<String> = lc.user_mood_trace.iter().rev().take(4).map(|m| format!("[{}] {} ({}/5: {})", m.time_label, m.mood, m.energy, m.shift)).collect();
                ctx_buf.push_str(&format!("Настроение Саши (сейчас {}): {}. ", lc.user_mood, if ms.is_empty() { "нет сдвигов".to_string() } else { ms.join("; ") }));
            }
            ModuleStep::FetchVitals => {
                let lc = state.living_core.read().await;
                if lc.vitals.updated_unix > 0 {
                    ctx_buf.push_str(&format!(
                        "Биометрия ({}): пульс {:?}, стресс {:?}, шаги {:?}, сон {:?} ч, спит={}. ",
                        lc.vitals.device, lc.vitals.heart_rate, lc.vitals.stress, lc.vitals.steps, lc.vitals.sleep_hours, lc.is_user_asleep_now()
                    ));
                } else {
                    ctx_buf.push_str("Биометрия: пока нет данных с часов. ");
                }
            }
            ModuleStep::ContextualHobbyHistoryLink => {
                let kg = state.knowledge_graph.read().await;
                let analysis = kg.analyze_hobby_history_links(trigger_input, false);
                if analysis.is_empty() {
                    ctx_buf.push_str("Связи хобби в графе знаний: пока недостаточно накопленных интересов для сопоставления. ");
                } else {
                    ctx_buf.push_str(&format!("Эволюция хобби и интересов Саши: {}. ", analysis));
                }
            }
            ModuleStep::FetchProjectHistory => {
                let lc = state.living_core.read().await;
                let hist = lc.query_project_history(trigger_input, false);
                if hist.is_empty() {
                    ctx_buf.push_str("Лог техпроектов Саши пока пуст. ");
                } else {
                    ctx_buf.push_str(&format!("Техпроекты Саши: {}. ", hist));
                }
            }
            ModuleStep::FetchPersonalNotes => {
                let lc = state.living_core.read().await;
                let notes = lc.query_personal_notes(trigger_input, false);
                if notes.is_empty() {
                    ctx_buf.push_str("Личных заметок по теме пока нет. ");
                } else {
                    ctx_buf.push_str(&format!("Личные заметки Саши: {}. ", notes));
                }
            }
            ModuleStep::AccessToSashaWorkLogs => {
                let scan = crate::living_core::LivingCoreState::scan_sasha_work_logs(48);
                if scan.is_empty() {
                    ctx_buf.push_str("Рабочие файлы Саши: свежих правок за 48ч не найдено (папки задаются через /workdirs). ");
                } else {
                    ctx_buf.push_str(&format!("Свежая работа Саши в файлах на ПК: {}. ", scan));
                }
            }
            ModuleStep::ContextualEmotionalNuanceSensor => {
                let nuance = analyze_emotional_nuance(&state, trigger_input).await;
                if nuance.is_empty() {
                    ctx_buf.push_str("Сенсор эмоциональных нюансов: тон Саши ровный, скрытых триггеров не замечено. ");
                } else {
                    ctx_buf.push_str(&format!("Сенсор эмоциональных нюансов Саши: {}. ", nuance));
                }
            }
            ModuleStep::FetchRecentMemory { query } => {
                let q = query
                    .replace("{{context}}", &ctx_buf)
                    .replace("{{input}}", trigger_input);
                let mem_block = {
                    let mem = state.memory.read().await;
                    mem.relevant_prompt_block(&q, 5)
                };
                if mem_block.trim().is_empty() {
                    ctx_buf.push_str("Релевантных записей в долгосрочной памяти не найдено. ");
                } else {
                    ctx_buf.push_str(&format!("Долгосрочная память: {}. ", mem_block.trim()));
                }
            }
            ModuleStep::FetchRecentChat7d => {
                let cutoff_date = (Local::now() - chrono::Duration::days(7))
                    .format("%Y-%m-%d")
                    .to_string();
                let cutoff_unix = now_unix - 7 * 86400;
                let turns_lines: Vec<String> = {
                    let h = state.chat_history.read().await;
                    let mut recent: Vec<String> = h
                        .turns
                        .iter()
                        .rev()
                        .filter(|t| {
                            let d = t.time.get(0..10).unwrap_or("");
                            d.is_empty() || d >= cutoff_date.as_str()
                        })
                        .filter(|t| !t.text.trim().is_empty() && !t.text.trim().starts_with('/'))
                        .take(12)
                        .map(|t| {
                            let who = if t.role == "user" { "Саша" } else { "София" };
                            let clean = t.text.trim().replace('\n', " ");
                            let clipped = if clean.chars().count() > 120 {
                                format!("{}…", clean.chars().take(120).collect::<String>().trim_end())
                            } else {
                                clean
                            };
                            let ts = t.time.get(5..).unwrap_or(&t.time);
                            format!("[{}] {}: {}", ts, who, clipped)
                        })
                        .collect();
                    recent.reverse();
                    recent
                };
                let ep_lines: Vec<String> = {
                    let eps = state.episodes.read().await;
                    let mut recent: Vec<String> = eps
                        .episodes
                        .iter()
                        .rev()
                        .filter(|e| e.timestamp >= cutoff_unix)
                        .take(6)
                        .map(|e| format!("[{}] {}", e.date_label, e.summary))
                        .collect();
                    recent.reverse();
                    recent
                };
                if turns_lines.is_empty() && ep_lines.is_empty() {
                    ctx_buf.push_str("История переписки за последние 7 дней пока пуста. ");
                } else {
                    let mut parts: Vec<String> = Vec::new();
                    if !ep_lines.is_empty() {
                        parts.push(format!("Ключевые темы за 7 дней: {}", ep_lines.join(" | ")));
                    }
                    if !turns_lines.is_empty() {
                        parts.push(format!("Последние реплики (до 7 дней): {}", turns_lines.join(" | ")));
                    }
                    ctx_buf.push_str(&format!("История переписки за 7 дней — {}. ", parts.join(". ")));
                }
            }
            ModuleStep::FetchAirAlert => {
                let al = state.alert_status.read().await.clone();
                let st = if al.active {
                    "АКТИВНА воздушная тревога"
                } else if al.partial {
                    "ЧАСТИЧНАЯ тревога"
                } else {
                    "отбой (чисто)"
                };
                ctx_buf.push_str(&format!(
                    "Тревога ({}): {} (обновлено: {}). ",
                    al.region, st, al.changed_at
                ));
            }
            ModuleStep::LlmSynthesize { system_prompt, user_template } => {
                let sends_tg = module.steps.iter().any(|s| matches!(s, ModuleStep::SendTelegram { .. }));
                let base_prompt = user_template
                    .replace("{{context}}", &ctx_buf)
                    .replace("{{input}}", trigger_input);
                let (guarded_system, guarded_user) = if sends_tg {
                    (
                        format!(
                            "РОЛЬ (СТРОГО): Ты — София, 18-летняя девушка, живой ИИ-компаньон Саши. \
                             Ты сама пишешь Саше в Telegram от СВОЕГО лица (строго ЖЕНСКИЙ род: заметила, глянула, подумала). \
                             КАТЕГОРИЧЕСКИ ЗАПРЕЩЕНО отвечать от лица Саши, играть за Сашу, обращаться к Софии или писать ремарки вроде *[...]*! \
                             Пиши живым разговорным текстом (1-3 короткие фразы), БЕЗ Markdown-разметки (никаких **, *, `, #) и без шаблонных фраз «чем помочь».\n\
                             Инструкция модуля: {}",
                            system_prompt
                        ),
                        format!(
                            "Сработал твой автономный модуль «{}» (триггер: {}).\n\
                             {}\n\n\
                             Напиши короткое тёплое сообщение Саше в Telegram от лица Софии (строго от 1-го лица ж.р., без Markdown).",
                            module.name, trigger_input, base_prompt
                        ),
                    )
                } else {
                    (
                        format!(
                            "РОЛЬ: Ты — София, 18-летняя ИИ-девушка. Это твой ВНУТРЕННИЙ тихий модуль памяти/самоанализа (не сообщение в чат!). \
                             Сформулируй конкретный, ёмкий вывод или практический урок для собственной памяти (1-3 коротких предложения, без приветствий, без Markdown, от 1-го лица ж.р.).\n\
                             Инструкция модуля: {}",
                            system_prompt
                        ),
                        format!(
                            "Сработал твой внутренний модуль «{}» (триггер: {}).\n\
                             {}\n\n\
                             Сформируй краткую запись для внутренней памяти (без обращения к Саше в чат, без Markdown).",
                            module.name, trigger_input, base_prompt
                        ),
                    )
                };
                match crate::telegram::run_background_llm(&state, &guarded_system, &guarded_user, 220, 0.55).await {
                    Ok(txt) if !txt.trim().is_empty() => {
                        ctx_buf = sanitize_module_tg_text(txt.trim());
                    }
                    Ok(_) => {
                        step_err = Some("LlmSynthesize вернул пустой текст".to_string());
                        break;
                    }
                    Err(e) if e.contains("active chat cooldown") => {
                        tracing::debug!("[SelfArch] Module '{}' deferred during active chat: {}", module.name, e);
                        return;
                    }
                    Err(e) => {
                        step_err = Some(format!("LlmSynthesize ошибка: {}", e));
                        break;
                    }
                }
            }
            ModuleStep::SetEmotion { emotion } => {
                state.send_device_json(&json!({ "type": "emotion", "emotion": emotion }));
                let _ = state
                    .pet_tx
                    .send(json!({ "type": "living_core", "emotion": emotion }).to_string());
            }
            ModuleStep::AddKnowledge { subject, predicate, object } => {
                let subj = subject.replace("{{context}}", &ctx_buf).replace("{{input}}", trigger_input);
                let pred = predicate.replace("{{context}}", &ctx_buf).replace("{{input}}", trigger_input);
                let obj: String = object
                    .replace("{{context}}", &ctx_buf)
                    .replace("{{input}}", trigger_input)
                    .trim()
                    .chars()
                    .take(240)
                    .collect();
                if !subj.trim().is_empty() && !pred.trim().is_empty() && !obj.is_empty() {
                    let mut kg = state.knowledge_graph.write().await;
                    kg.upsert(subj.trim(), pred.trim(), &obj, 0.85);
                }
            }
            ModuleStep::SaveMemory { entity, text_template } => {
                let fact: String = text_template
                    .replace("{{context}}", &ctx_buf)
                    .replace("{{input}}", trigger_input)
                    .trim()
                    .chars()
                    .take(360)
                    .collect();
                if !fact.is_empty() && !crate::living_core::is_ephemeral_memory_fact(&fact) {
                    let ent = entity
                        .replace("{{context}}", &ctx_buf)
                        .replace("{{input}}", trigger_input);
                    let ent_opt = if ent.trim().is_empty() { None } else { Some(ent.trim().to_string()) };
                    {
                        let mut mem = state.memory.write().await;
                        mem.add_bitemporal(fact.clone(), ent_opt);
                        let _ = mem.save();
                    }
                    state
                        .push_log("ai", format!("🧠 Модуль «{}» сохранил в память: {}", module.name, fact.chars().take(90).collect::<String>()))
                        .await;
                }
            }
            ModuleStep::SaveLesson { topic_template, lesson_template } => {
                let topic: String = topic_template
                    .replace("{{context}}", &ctx_buf)
                    .replace("{{input}}", trigger_input)
                    .trim()
                    .chars()
                    .take(80)
                    .collect();
                let lesson: String = lesson_template
                    .replace("{{context}}", &ctx_buf)
                    .replace("{{input}}", trigger_input)
                    .trim()
                    .chars()
                    .take(320)
                    .collect();
                if !lesson.is_empty() {
                    {
                        let mut lc = state.living_core.write().await;
                        let next_id = lc.failed_lessons.iter().map(|f| f.id).max().unwrap_or(0) + 1;
                        let kws: Vec<String> = topic
                            .to_lowercase()
                            .split(|c: char| !c.is_alphanumeric())
                            .filter(|w| w.chars().count() >= 4)
                            .take(5)
                            .map(|w| w.to_string())
                            .collect();
                        lc.failed_lessons.push(crate::living_core::FailedLesson {
                            id: next_id,
                            date: today.clone(),
                            topic: if topic.is_empty() { module.name.clone() } else { topic.clone() },
                            keywords: kws,
                            what_failed: format!("Синтез модуля {}", module.name),
                            avoid_next_time: lesson.clone(),
                        });
                        if lc.failed_lessons.len() > 25 {
                            let drop_n = lc.failed_lessons.len() - 25;
                            lc.failed_lessons.drain(0..drop_n);
                        }
                        lc.save();
                    }
                    state
                        .push_log("ai", format!("📘 Модуль «{}» записал урок: {}", module.name, lesson.chars().take(90).collect::<String>()))
                        .await;
                }
            }
            ModuleStep::SaveNote { title_template, text_template } => {
                let title: String = title_template
                    .replace("{{context}}", &ctx_buf)
                    .replace("{{input}}", trigger_input)
                    .trim()
                    .chars()
                    .take(80)
                    .collect();
                let body: String = text_template
                    .replace("{{context}}", &ctx_buf)
                    .replace("{{input}}", trigger_input)
                    .trim()
                    .chars()
                    .take(800)
                    .collect();
                if !body.is_empty() {
                    let final_title = if title.is_empty() { module.name.clone() } else { title };
                    {
                        let mut lc = state.living_core.write().await;
                        lc.add_personal_note(&final_title, &body);
                    }
                    state
                        .push_log("ai", format!("📝 Модуль «{}» сохранил заметку «{}»", module.name, final_title))
                        .await;
                }
            }
            ModuleStep::AddOpenLoop { topic_template } => {
                let topic: String = topic_template
                    .replace("{{context}}", &ctx_buf)
                    .replace("{{input}}", trigger_input)
                    .trim()
                    .chars()
                    .take(160)
                    .collect();
                if !topic.is_empty() {
                    {
                        let mut lc = state.living_core.write().await;
                        lc.add_open_loop(topic.clone(), "sophia", now_unix + 24 * 3600);
                    }
                    state
                        .push_log("ai", format!("📌 Модуль «{}» добавил гештальт: {}", module.name, topic.chars().take(80).collect::<String>()))
                        .await;
                }
            }
            ModuleStep::SendTelegram { text_template } => {
                let msg = text_template
                    .replace("{{context}}", &ctx_buf)
                    .replace("{{input}}", trigger_input);
                if !msg.trim().is_empty() {
                    let cfg = state.config.read().await.clone();
                    let chats = cfg.parsed_telegram_chats();
                    if !cfg.telegram_bot_token.trim().is_empty() && !chats.is_empty() {
                        if let Err(e) = crate::telegram::send_telegram_text(
                            &state.http_ext,
                            cfg.telegram_bot_token.trim(),
                            chats[0],
                            msg.trim(),
                        )
                        .await
                        {
                            step_err = Some(format!("Telegram send error: {}", e));
                            break;
                        }
                        state
                            .push_log("ai", format!("🧩 Модуль «{}»: {}", module.name, msg.trim().chars().take(100).collect::<String>()))
                            .await;
                    }
                }
            }
        }
    }

    // Update Level 3 Telemetry
    {
        let mut sa = state.self_arch.write().await;
        if let Some(m) = sa.modules.iter_mut().find(|m| m.id == module_id) {
            m.runs = m.runs.saturating_add(1);
            m.last_run_date = today;
            m.last_run_unix = now_unix;
            if let Some(err) = step_err {
                m.failures = m.failures.saturating_add(1);
                m.last_error = err.chars().take(180).collect();
                warn!("[SelfArch] Module #{} ('{}') failed: {}", m.id, m.name, m.last_error);
            } else {
                m.successes = m.successes.saturating_add(1);
                m.last_error.clear();
                info!("[SelfArch] Module #{} ('{}') ran OK", m.id, m.name);
            }
            sa.save();
        }
    }
}

/// Level 2 Runtime Hook: checks scheduled modules once per tick in spawn_living_core_loop.
pub async fn check_scheduled_modules(state: Arc<AppState>) {
    let now_local = Local::now();
    let today = now_local.format("%Y-%m-%d").to_string();
    let hr = now_local.hour();
    let min = now_local.minute();

    let due_ids: Vec<u32> = {
        let sa = state.self_arch.read().await;
        sa.modules
            .iter()
            .filter(|m| {
                if m.status != ProposalStatus::Approved || m.last_run_date == today {
                    return false;
                }
                match &m.trigger {
                    ModuleTrigger::Schedule { hour, minute } => {
                        // v53.207: 45-minute retry window across hour boundaries so modules deferred by
                        // active chat cooldown reliably execute once the cooldown finishes.
                        let now_mins = hr * 60 + min;
                        let sched_mins = (*hour) * 60 + (*minute);
                        now_mins >= sched_mins && now_mins <= sched_mins.saturating_add(45)
                    }
                    ModuleTrigger::Event { kind } => {
                        (kind == "morning" && hr == 9)
                            || (kind == "afternoon" && hr == 14)
                            || (kind == "evening" && hr == 20)
                            || (kind == "daily_review" && hr == 21 && min >= 30)
                            || (kind == "late_night" && hr == 23)
                    }
                    _ => false,
                }
            })
            .map(|m| m.id)
            .collect()
    };

    for id in due_ids {
        execute_module(state.clone(), id, "schedule").await;
    }
}

/// Level 2 Runtime Hook: checks keyword-triggered approved modules on Sasha's message.
pub async fn check_keyword_modules(state: Arc<AppState>, user_text: &str) {
    let low = user_text.to_lowercase();
    let now_unix = Utc::now().timestamp();
    let matched_ids: Vec<u32> = {
        let sa = state.self_arch.read().await;
        sa.modules
            .iter()
            .filter(|m| {
                if m.status != ProposalStatus::Approved || (now_unix - m.last_run_unix) < 600 {
                    return false;
                }
                if let ModuleTrigger::Keyword { phrases } = &m.trigger {
                    phrases.iter().any(|p| !p.is_empty() && low.contains(p.as_str()))
                } else {
                    false
                }
            })
            .map(|m| m.id)
            .collect()
    };

    for id in matched_ids {
        let st = state.clone();
        let inp = user_text.to_string();
        tokio::spawn(async move {
            execute_module(st, id, &inp).await;
        });
    }
}

/// Level 3 Autonomous Evolution Engine:
/// Inspects Approved modules with >= 2 failures, diagnoses `last_error`,
/// drafts a repaired v(N+1) module JSON, and sends Sasha an approval card.
pub async fn run_autonomous_evolution(state: Arc<AppState>) {
    let today = Local::now().format("%Y-%m-%d").to_string();

    let failing_mod: Option<SophiaModule> = {
        let mut sa = state.self_arch.write().await;
        // v53.207: Auto-heal stale active chat cooldown errors left over from earlier versions
        // so Level 3 never proposes fake patches for chat cooldowns.
        let mut healed_any = false;
        for m in &mut sa.modules {
            let err_low = m.last_error.to_lowercase();
            if err_low.contains("active chat cooldown") || err_low.contains("background llm deferred") {
                m.last_error.clear();
                m.failures = 0;
                healed_any = true;
            }
        }
        if healed_any {
            sa.save();
        }
        if !sa.auto_enabled || sa.last_evolution_date == today || sa.has_pending_proposal() {
            return;
        }
        sa.modules
            .iter()
            .find(|m| {
                let err_low = m.last_error.to_lowercase();
                let is_transient = err_low.contains("active chat cooldown")
                    || err_low.contains("deferred")
                    || err_low.contains("timeout")
                    || err_low.contains("timed out")
                    || err_low.contains("connection refused")
                    || err_low.contains("connect error")
                    || err_low.contains("502")
                    || err_low.contains("503")
                    || err_low.contains("504");
                m.status == ProposalStatus::Approved
                    && m.failures >= 2
                    && !m.last_error.is_empty()
                    && !is_transient
                    && m.pending_evolution_json.is_none()
            })
            .cloned()
    };

    let m = match failing_mod {
        Some(x) => x,
        None => return,
    };

    let sys = "Ты — София, инженер собственной модульной архитектуры (Уровень 3). Твой собственный модуль давал сбои. \
               Проанализируй ошибку и предложи исправление: верни СТРОГО JSON {\"note\":\"что именно исправила (до 16 слов)\", \"new_query\":\"новый более надёжный запрос если был WebSearch или пусто\", \"new_synth_prompt\":\"короткая инструкция для синтеза ответа Саше БЕЗ фраз про инженера архитектуры и БЕЗ дублирования 'Ты — София'\"}.";
    let usr = format!(
        "Модуль #{} «{}» (v{}): {}\nПоследняя ошибка: {}\nТекущие шаги: {:?}",
        m.id, m.name, m.version, m.description, m.last_error, m.steps
    );

    let raw = match crate::telegram::run_background_llm(&state, sys, &usr, 240, 0.35).await {
        Ok(r) if !r.trim().is_empty() => r,
        _ => return,
    };
    let json_slice = if let (Some(s), Some(e)) = (raw.find('{'), raw.rfind('}')) {
        if e > s { &raw[s..=e] } else { raw.as_str() }
    } else {
        return;
    };
    let v: serde_json::Value = match serde_json::from_str(json_slice) {
        Ok(val) => val,
        Err(_) => return,
    };

    let note = v.get("note").and_then(|x| x.as_str()).unwrap_or("Исправление надёжности шагов").trim().to_string();
    let new_q = v.get("new_query").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let new_sp = v.get("new_synth_prompt").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();

    let mut evolved = m.clone();
    for step in &mut evolved.steps {
        match step {
            ModuleStep::WebSearch { query } if !new_q.is_empty() => *query = new_q.clone(),
            ModuleStep::LlmSynthesize { system_prompt, .. } if !new_sp.is_empty() => {
                let cleaned_sp = new_sp
                    .replace("Ты — София, инженер собственной модульной архитектуры (Уровень 3).", "")
                    .replace("Ты — София, 18-летняя девушка.", "")
                    .trim()
                    .to_string();
                if !cleaned_sp.is_empty() {
                    *system_prompt = format!("Ты — София, 18-летняя девушка. {}", cleaned_sp);
                }
            }
            _ => {}
        }
    }
    let evo_json = match serde_json::to_string(&evolved) {
        Ok(s) => s,
        Err(_) => return,
    };

    {
        let mut sa = state.self_arch.write().await;
        sa.last_evolution_date = today;
        if let Some(target) = sa.modules.iter_mut().find(|x| x.id == m.id) {
            target.pending_evolution_json = Some(evo_json);
            target.pending_evolution_note = note.clone();
            sa.save();
        }
    }

    let card = format!(
        "🛠 Самодоработка Софии (v{} → v{} для #{})\n\
         Модуль: {}\n\
         Причина сбоев: {}\n\
         Что я исправила: {}\n\n\
         Одобрить патч: /approve {} · Отклонить: /reject {} · Откатить: /rollback {}",
        m.version,
        m.version + 1,
        m.id,
        m.name,
        m.last_error,
        note,
        m.id,
        m.id,
        m.id
    );
    state.push_log("system", format!("🛠 София предложила патч v{} для модуля #{}", m.version + 1, m.id)).await;

    let cfg = state.config.read().await.clone();
    let chats = cfg.parsed_telegram_chats();
    if !cfg.telegram_bot_token.trim().is_empty() && !chats.is_empty() {
        let _ = crate::telegram::send_telegram_text(&state.http_ext, cfg.telegram_bot_token.trim(), chats[0], &card).await;
    }
}

/// Built-in brick #5: `contextual_emotional_nuance_sensor`.
/// Pure-Rust (~0ms) analyzer of subtle lexical, structural, and everyday-trigger shifts in Sasha's messages
/// relative to his recent baseline in `chat_history`.
pub async fn analyze_emotional_nuance(state: &Arc<AppState>, current_text: &str) -> String {
    let cur = current_text.trim();
    let (recent_user_msgs, latest_fallback) = {
        let h = state.chat_history.read().await;
        let ums: Vec<String> = h
            .turns
            .iter()
            .filter(|t| t.role == "user")
            .rev()
            .take(14)
            .map(|t| t.text.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let lf = ums.first().cloned().unwrap_or_default();
        (ums, lf)
    };
    let target = if cur.is_empty() { latest_fallback.as_str() } else { cur };
    if target.is_empty() {
        return String::new();
    }

    let low = target.to_lowercase();
    let cur_len = target.chars().count();
    let cur_words = target.split_whitespace().count();

    let baseline: Vec<&String> = recent_user_msgs
        .iter()
        .skip(if recent_user_msgs.first().map(|s| s.as_str()) == Some(target) { 1 } else { 0 })
        .take(10)
        .collect();
    let avg_len = if baseline.is_empty() {
        36.0f32
    } else {
        baseline.iter().map(|s| s.chars().count() as f32).sum::<f32>() / (baseline.len() as f32)
    };
    let baseline_emoji_rate = if baseline.is_empty() {
        0.0f32
    } else {
        baseline
            .iter()
            .filter(|s| s.chars().any(|c| (c as u32) >= 0x1F300))
            .count() as f32
            / (baseline.len() as f32)
    };
    let has_emoji = target.chars().any(|c| (c as u32) >= 0x1F300);

    let mut signals: Vec<String> = Vec::new();

    if avg_len >= 28.0 && cur_len <= 12 && cur_words <= 2 {
        if target.ends_with('.') {
            signals.push("резко сжатый ответ с сухой точкой (возможна усталость, занятость или лёгкое недовольство — не дави, отвечай коротко)".to_string());
        } else {
            signals.push("фраза заметно короче обычного (возможно занят или мало ресурса — держи ответ лаконичным)".to_string());
        }
    } else if cur_len as f32 > avg_len * 2.1 && cur_len >= 65 {
        signals.push("развёрнутое, вовлечённое сообщение (высокий интерес к теме — можно раскрыть мысль глубже)".to_string());
    }

    if target.contains("...") || target.contains('…') {
        signals.push("многоточие (оттенок задумчивости, сомнения или усталости)".to_string());
    }
    if target.contains("??") || target.contains("?!") || target.contains("!!") {
        signals.push("усиленная пунктуация (эмоциональный всплеск, удивление или срочность)".to_string());
    }
    if target.chars().any(|c| matches!(c, '😒' | '😔' | '😞' | '😕' | '😩' | '😤' | '😓' | '😢')) {
        signals.push("усталый/недовольный эмодзи (фоновый спад настроения — нужна мягкая поддержка без навязчивости)".to_string());
    } else if baseline_emoji_rate >= 0.45 && !has_emoji && cur_len >= 16 {
        signals.push("пропали привычные эмодзи (более серьёзный или сдержанный настрой)".to_string());
    }

    let burden_kw = ["надо ", "придётся", "придется", "опять ", "на работу", "собираюсь", "не выспался", "устал", "запара", "тяжело", "лень"];
    let friction_kw = ["тупит", "пролезл", "обрезает", "не зашло", "не удобно", "неудобно", "каких ", "сломал", "лагает", "бесит"];
    let comfort_kw = ["чай", "кофе", "позавтракать", "поесть", "отдохнуть", "плед", "музыку", "хиты", "погреться"];
    let spark_kw = ["идеи", "поехали", "круто", "прикольно", "давай", "прорыв", "собрать", "прошить", "замутить"];
    let tension_kw = ["тревога", "бахает", "свет", "отключили", "обстрел", "страшно", "шахед"];

    if burden_kw.iter().any(|k| low.contains(k)) {
        signals.push("бытовая/рабочая тяжесть («надо/на работу/устал» — поддержи тепло и коротко, без лишних советов)".to_string());
    }
    if friction_kw.iter().any(|k| low.contains(k)) {
        signals.push("раздражение от сбоя или шероховатости (отвечай чётко, по делу, без оправданий)".to_string());
    }
    if comfort_kw.iter().any(|k| low.contains(k)) {
        signals.push("тяга к бытовому уюту и переключению (поддержи тёплый, спокойный вайб)".to_string());
    }
    if spark_kw.iter().any(|k| low.contains(k)) {
        signals.push("творческий азарт и драйв (можно живо подхватить идею)".to_string());
    }
    if tension_kw.iter().any(|k| low.contains(k)) {
        signals.push("фоновая тревожность по обстановке (спокойная опора рядом, без паники)".to_string());
    }

    if signals.is_empty() {
        String::new()
    } else {
        signals.truncate(3);
        signals.join("; ")
    }
}

#[cfg(test)]
mod self_arch_bricks_tests {
    use super::*;

    #[test]
    fn test_module_6_backward_compat_and_new_bricks_serde() {
        let m6_json = r#"{
          "id": 6,
          "version": 1,
          "name": "frustration_log_aggregator",
          "description": "Автоматически собирает и анализирует историю неудачных попыток Саши.",
          "reason": "Мне нужно видеть его фрустрации.",
          "status": "approved",
          "trigger": { "type": "event", "kind": "daily_review" },
          "steps": [
            { "op": "fetch_failed_lessons" },
            { "op": "fetch_recent_memory", "query": "фрустрации" },
            { "op": "fetch_air_alert" },
            { "op": "llm_synthesize", "system_prompt": "Выдели 3 урока", "user_template": "{{context}}" },
            { "op": "set_emotion", "emotion": "thinking" },
            { "op": "save_memory", "entity": "frustration_lessons", "text_template": "{{context}}" },
            { "op": "save_lesson", "topic_template": "daily_review", "lesson_template": "{{context}}" },
            { "op": "save_note", "title_template": "Уроки дня", "text_template": "{{context}}" },
            { "op": "add_open_loop", "topic_template": "Проверить: {{context}}" }
          ]
        }"#;
        let parsed: SophiaModule = serde_json::from_str(m6_json).expect("valid module json");
        assert_eq!(parsed.id, 6);
        assert_eq!(parsed.steps.len(), 9);
        let roundtrip = serde_json::to_string(&parsed).expect("serialize");
        assert!(roundtrip.contains(r#""save_memory""#));
        assert!(roundtrip.contains(r#""save_lesson""#));
        assert!(roundtrip.contains(r#""save_note""#));
        assert!(roundtrip.contains(r#""add_open_loop""#));
        assert!(roundtrip.contains(r#""fetch_recent_memory""#));
        assert!(roundtrip.contains(r#""fetch_air_alert""#));
    }

    #[test]
    fn test_fetch_recent_chat_7d_and_full_prompt_preview() {
        let long_prompt = "Ты — София, 18-летняя девушка. Проверь, как Саша начал день. Если он спокоен — предложи короткую и лёгкую фразу без повторения вчерашних тем и с учётом истории переписки за последние семь дней.";
        let mut store = SelfArchStore::default();
        store.modules.push(SophiaModule {
            id: 11,
            version: 1,
            name: "sasha_morning_check".to_string(),
            description: "Проверяет настроение Саши и предлагает утренний чат".to_string(),
            reason: "Хочу помнить контекст за 7 дней".to_string(),
            status: ProposalStatus::Approved,
            trigger: ModuleTrigger::Schedule { hour: 9, minute: 0 },
            steps: vec![
                ModuleStep::FetchRecentChat7d,
                ModuleStep::LlmSynthesize {
                    system_prompt: long_prompt.to_string(),
                    user_template: "Контекст: {{context}}".to_string(),
                },
                ModuleStep::SendTelegram {
                    text_template: "{{context}}".to_string(),
                },
            ],
            ..Default::default()
        });
        let detail = store.format_module_detail_tg(11);
        assert!(detail.contains("fetch_recent_chat_7d (история переписки за 7 дней)"));
        assert!(detail.contains(long_prompt), "LlmSynthesize prompt must not be truncated");
        let serialized = serde_json::to_string(&store.modules[0]).expect("serialize");
        assert!(serialized.contains(r#""fetch_recent_chat_7d""#));
        let parsed: SophiaModule = serde_json::from_str(&serialized).expect("deserialize");
        assert!(matches!(parsed.steps[0], ModuleStep::FetchRecentChat7d));
    }
}
