use crate::state::AppState;
use chrono::{Local, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{info, warn};

/// MemRL: Runtime Reinforcement Learning on Episodic Memory (with scope-aware decay).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemRlEpisode {
    pub id: u32,
    pub intent: String,
    pub experience: String,
    /// Learned utility Q-value in 0.0..=1.0
    pub q_value: f32,
    /// Scope controls decay: "project" (~70d half-life), "habit" (~30d), "relationship" (no decay)
    pub scope: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub successes: u32,
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub created_unix: i64,
    #[serde(default)]
    pub last_used_unix: i64,
}

/// Hindsight (4-contour epistemic clarity) + A-MEM (Zettelkasten links/rewrites) + STALE/CUPMem (implicit invalidation).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpistemicItem {
    pub id: u32,
    /// "world" | "experience" | "observation" | "opinion"
    pub layer: String,
    pub content: String,
    pub confidence: f32,
    #[serde(default)]
    pub tags: Vec<String>,
    /// A-MEM associative links to related EpistemicItem IDs
    #[serde(default)]
    pub linked_ids: Vec<u32>,
    /// Number of retroactive A-MEM rewrites
    #[serde(default)]
    pub revisions: u32,
    /// STALE / CUPMem: archived instead of deleted when implicitly invalidated
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub superseded_by: String,
    #[serde(default)]
    pub updated_date: String,
    /// APEX-MEM: Unix timestamp for exact relative temporal markers in prompts.
    #[serde(default)]
    pub updated_unix: i64,
    /// APEX-MEM: "active" | "completed" | "past"
    #[serde(default = "default_temporal_active")]
    pub temporal_status: String,
}

fn default_temporal_active() -> String {
    "active".to_string()
}

/// APEX-MEM: Human-readable Russian relative time tag for small LLMs (e.g. Gemma 4 E4B).
pub fn format_relative_age(unix_ts: i64, now_unix: i64) -> String {
    if unix_ts <= 0 {
        return String::new();
    }
    let diff = (now_unix - unix_ts).max(0);
    if diff < 120 {
        "только что".to_string()
    } else if diff < 3600 {
        format!("{} мин назад", diff / 60)
    } else if diff < 24 * 3600 {
        format!("{} ч назад", diff / 3600)
    } else if diff < 48 * 3600 {
        "вчера".to_string()
    } else if diff < 14 * 86400 {
        format!("{} дн назад", diff / 86400)
    } else {
        format!("{} нед назад", diff / (7 * 86400))
    }
}

/// PRINCIPLES: Strategic memory for proactive initiative (when/how to message vs stay quiet).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProactivePrinciple {
    pub id: u32,
    pub condition: String,
    pub rule: String,
    pub confidence: f32,
    #[serde(default)]
    pub updated_date: String,
}

/// Sleep-Time Compute: Pre-computed high-signal context dossier built during idle/night hours.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SleepDossier {
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub active_threads: Vec<String>,
    #[serde(default)]
    pub anticipated_needs: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub cycles_completed: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SleepMemRlState {
    #[serde(default)]
    pub episodes: Vec<MemRlEpisode>,
    #[serde(default)]
    pub epistemic: Vec<EpistemicItem>,
    #[serde(default)]
    pub principles: Vec<ProactivePrinciple>,
    #[serde(default)]
    pub dossier: SleepDossier,
    #[serde(default = "default_next_id")]
    pub next_id: u32,
    #[serde(default)]
    pub last_sleep_unix: i64,
    #[serde(default)]
    pub last_user_msg_seen_unix: i64,
    #[serde(default)]
    pub last_episode_id: Option<u32>,
    #[serde(default = "default_true")]
    pub sleep_enabled: bool,
    #[serde(default)]
    pub last_sleep_report: String,
    #[serde(default)]
    pub style_lessons: Vec<String>,
}

fn default_next_id() -> u32 {
    1
}

fn default_true() -> bool {
    true
}

impl Default for SleepMemRlState {
    fn default() -> Self {
        Self {
            episodes: Vec::new(),
            epistemic: Vec::new(),
            principles: Vec::new(),
            dossier: SleepDossier::default(),
            next_id: 1,
            last_sleep_unix: 0,
            last_user_msg_seen_unix: 0,
            last_episode_id: None,
            sleep_enabled: true,
            last_sleep_report: String::new(),
            style_lessons: Vec::new(),
        }
    }
}

fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_')
    {
        if raw.chars().count() < 3 {
            continue;
        }
        // Skip ultra-common Russian filler words
        if matches!(
            raw,
            "это" | "как" | "что" | "для" | "или" | "про" | "при" | "там" | "тут" | "уже"
                | "ещё" | "еще" | "если" | "тоже" | "просто" | "можно" | "будет" | "было"
                | "меня" | "тебя" | "тебе" | "себя" | "очень" | "когда" | "потом" | "чтобы"
        ) {
            continue;
        }
        if seen.insert(raw.to_string()) {
            out.push(raw.to_string());
            if out.len() >= 18 {
                break;
            }
        }
    }
    out
}

fn lexical_overlap(query_tokens: &[String], item_tokens: &[String], fallback_text: &str) -> f32 {
    if query_tokens.is_empty() {
        return 0.15;
    }
    let mut hits = 0usize;
    let low_fallback = fallback_text.to_lowercase();
    for qt in query_tokens {
        if item_tokens.iter().any(|t| t == qt || t.starts_with(qt.as_str()) || qt.starts_with(t.as_str()))
            || low_fallback.contains(qt.as_str())
        {
            hits += 1;
        }
    }
    (hits as f32) / (query_tokens.len().min(6) as f32)
}

/// Tempera / MemRL scope-aware temporal decay factor (0.2..=1.0).
pub fn scope_decay(last_unix: i64, scope: &str, now_unix: i64) -> f32 {
    if last_unix <= 0 || scope.eq_ignore_ascii_case("relationship") {
        return 1.0;
    }
    let age_days = ((now_unix - last_unix).max(0) as f32) / 86400.0;
    let half_life_days = if scope.eq_ignore_ascii_case("habit") {
        30.0
    } else {
        70.0 // project scope
    };
    (0.5f32).powf(age_days / half_life_days).clamp(0.20, 1.0)
}

/// Fast heuristic reward signal from Sasha's reaction (-1.0..=1.0).
fn detect_reaction_reward(user_msg: &str) -> f32 {
    let low = user_msg.to_lowercase();
    let mut score = 0.0f32;
    let pos = [
        "круто", "огонь", "супер", "топ", "класс", "прикольно", "красава", "умница",
        "молодец", "спасибо", "ахах", "ржу", "люблю", "поехали", "давай", "идеально",
        "отлично", "зашло", "кайф", "мило", "обожаю", "точно", "верно",
    ];
    let neg = [
        "не зашло", "многовато", "не то", "хватит", "бесит", "отстань", "тупишь",
        "неправильно", "ерунда", "бред", "перестань", "не надо", "опять ты",
        "зачем ты", "не так", "ошибка", "мимо", "скучно", "достала",
    ];
    for p in pos {
        if low.contains(p) {
            score += 0.65;
        }
    }
    for n in neg {
        if low.contains(n) {
            score -= 0.75;
        }
    }
    score.clamp(-1.0, 1.0)
}

fn layer_tag(layer: &str) -> &'static str {
    match layer.to_lowercase().as_str() {
        "world" => "FACT",
        "experience" => "MY_ACT",
        "observation" => "OBS",
        "opinion" => "OPINION",
        _ => "OBS",
    }
}

impl SleepMemRlState {
    pub fn file_path() -> PathBuf {
        crate::config::data_dir().join("sophia_sleep_memrl.json")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(mut st) = serde_json::from_str::<Self>(&raw) {
                if st.next_id == 0 {
                    st.next_id = 1;
                }
                return st;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let p = Self::file_path();
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(&p, &s);
        }
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        id
    }

    /// Daytime ~0ms MemRL online update: updates Q-value of previous episode on user reaction.
    pub fn observe_turn_and_reward(&mut self, prev_bot_reply: &str, user_msg: &str) {
        let now_u = Utc::now().timestamp();
        self.last_user_msg_seen_unix = now_u;
        let reward = detect_reaction_reward(user_msg);
        if reward.abs() < 0.25 {
            self.save();
            return;
        }

        let target = if reward > 0.0 { 0.95 } else { 0.08 };
        let alpha = 0.28f32;

        // 1. Update last active episode if recent (< 20 min)
        let mut updated_existing = false;
        if let Some(last_id) = self.last_episode_id {
            if let Some(ep) = self.episodes.iter_mut().find(|e| e.id == last_id) {
                if now_u - ep.last_used_unix <= 20 * 60 {
                    ep.q_value = (ep.q_value + alpha * (target - ep.q_value)).clamp(0.05, 0.99);
                    if reward > 0.0 {
                        ep.successes = ep.successes.saturating_add(1);
                    } else {
                        ep.failures = ep.failures.saturating_add(1);
                    }
                    ep.last_used_unix = now_u;
                    updated_existing = true;
                }
            }
        }

        // 2. Capture fresh online episode if prev_bot_reply was meaningful
        let bot_clean = prev_bot_reply.trim();
        if !updated_existing && bot_clean.chars().count() >= 18 {
            let intent: String = user_msg.trim().chars().take(72).collect();
            let experience: String = bot_clean.chars().take(130).collect();
            let mut tags = tokenize(&intent);
            for t in tokenize(&experience) {
                if !tags.contains(&t) && tags.len() < 16 {
                    tags.push(t);
                }
            }
            let init_q = if reward > 0.0 { 0.74 } else { 0.24 };
            let id = self.alloc_id();
            self.episodes.push(MemRlEpisode {
                id,
                intent,
                experience,
                q_value: init_q,
                scope: "habit".to_string(),
                tags,
                successes: if reward > 0.0 { 1 } else { 0 },
                failures: if reward < 0.0 { 1 } else { 0 },
                created_unix: now_u,
                last_used_unix: now_u,
            });
            self.last_episode_id = Some(id);
            self.prune_episodes(now_u);
        }
        self.save();
    }

    pub fn upsert_episode(
        &mut self,
        intent: &str,
        experience: &str,
        scope: &str,
        q_init: f32,
    ) -> u32 {
        let now_u = Utc::now().timestamp();
        let i_clean: String = intent.trim().chars().take(85).collect();
        let e_clean: String = experience.trim().chars().take(155).collect();
        if i_clean.is_empty() || e_clean.is_empty() {
            return 0;
        }
        let sc = match scope.to_lowercase().as_str() {
            "project" => "project",
            "relationship" => "relationship",
            _ => "habit",
        };
        let mut tags = tokenize(&i_clean);
        for t in tokenize(&e_clean) {
            if !tags.contains(&t) && tags.len() < 16 {
                tags.push(t);
            }
        }
        let i_low = i_clean.to_lowercase();
        if let Some(ex) = self.episodes.iter_mut().find(|ep| {
            let el = ep.intent.to_lowercase();
            el == i_low || el.contains(&i_low) || i_low.contains(&el)
        }) {
            ex.experience = e_clean;
            ex.q_value = ((ex.q_value + q_init.clamp(0.05, 0.99)) * 0.5).clamp(0.05, 0.99);
            ex.scope = sc.to_string();
            ex.tags = tags;
            ex.last_used_unix = now_u;
            let id = ex.id;
            self.last_episode_id = Some(id);
            return id;
        }
        let id = self.alloc_id();
        self.episodes.push(MemRlEpisode {
            id,
            intent: i_clean,
            experience: e_clean,
            q_value: q_init.clamp(0.05, 0.99),
            scope: sc.to_string(),
            tags,
            successes: if q_init >= 0.6 { 1 } else { 0 },
            failures: if q_init <= 0.35 { 1 } else { 0 },
            created_unix: now_u,
            last_used_unix: now_u,
        });
        self.last_episode_id = Some(id);
        self.prune_episodes(now_u);
        id
    }

    fn prune_episodes(&mut self, now_u: i64) {
        if self.episodes.len() <= 120 {
            return;
        }
        // Keep episodes with strongest signal (far from 0.5) & high decay relevance
        self.episodes.sort_by(|a, b| {
            let sa = ((a.q_value - 0.5).abs() + 0.15) * scope_decay(a.last_used_unix, &a.scope, now_u);
            let sb = ((b.q_value - 0.5).abs() + 0.15) * scope_decay(b.last_used_unix, &b.scope, now_u);
            sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
        });
        self.episodes.truncate(120);
    }

    /// v53.168: Deterministic nightly episode distillation — deduplicates near-identical
    /// MemRL episodes (keeping strongest signal) and drops low-utility decayed noise.
    pub fn distill_episodes_deterministic(&mut self, now_u: i64) -> usize {
        let before = self.episodes.len();
        if before <= 1 {
            return 0;
        }
        self.episodes.sort_by(|a, b| {
            let sa = ((a.q_value - 0.5).abs() + 0.15) * scope_decay(a.last_used_unix, &a.scope, now_u);
            let sb = ((b.q_value - 0.5).abs() + 0.15) * scope_decay(b.last_used_unix, &b.scope, now_u);
            sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut kept: Vec<MemRlEpisode> = Vec::with_capacity(self.episodes.len());
        for ep in self.episodes.drain(..) {
            let eff = ((ep.q_value - 0.5).abs() + 0.15) * scope_decay(ep.last_used_unix, &ep.scope, now_u);
            if eff < 0.08 && kept.len() >= 12 {
                continue;
            }
            let ep_toks = tokenize(&format!("{} {}", ep.intent, ep.experience));
            let is_near_dup = kept.iter().any(|k| {
                let k_toks = tokenize(&format!("{} {}", k.intent, k.experience));
                lexical_overlap(&ep_toks, &k_toks, &k.experience) >= 0.72
            });
            if !is_near_dup {
                kept.push(ep);
            }
        }
        self.episodes = kept;
        before.saturating_sub(self.episodes.len())
    }

    pub fn apply_manual_reward(&mut self, positive: bool, note: &str, prev_bot: &str) -> String {
        let now_u = Utc::now().timestamp();
        let target = if positive { 0.96 } else { 0.06 };
        let clean_note = note.trim();
        if !clean_note.is_empty() {
            let exp = if prev_bot.trim().is_empty() {
                clean_note.to_string()
            } else {
                format!("{} (контекст: {})", clean_note, prev_bot.trim().chars().take(70).collect::<String>())
            };
            let id = self.upsert_episode(clean_note, &exp, "habit", if positive { 0.85 } else { 0.15 });
            self.save();
            return if positive {
                format!("✅ MemRL: зафиксировала удачный паттерн #{} (Q=85%) — «{}».", id, clean_note)
            } else {
                format!("🚫 MemRL: добавила анти-паттерн #{} (Q=15%) — буду избегать «{}».", id, clean_note)
            };
        }
        if let Some(last_id) = self.last_episode_id {
            if let Some(ep) = self.episodes.iter_mut().find(|e| e.id == last_id) {
                ep.q_value = (ep.q_value + 0.35 * (target - ep.q_value)).clamp(0.05, 0.99);
                if positive {
                    ep.successes = ep.successes.saturating_add(1);
                } else {
                    ep.failures = ep.failures.saturating_add(1);
                }
                ep.last_used_unix = now_u;
                let msg = format!(
                    "{} MemRL: обновила эпизод #{} («{}») → Q={:.0}%.",
                    if positive { "✅" } else { "🚫" },
                    ep.id,
                    ep.intent,
                    ep.q_value * 100.0
                );
                self.save();
                return msg;
            }
        }
        if !prev_bot.trim().is_empty() {
            let id = self.upsert_episode(
                "последний ответ Софии",
                prev_bot.trim(),
                "habit",
                if positive { 0.82 } else { 0.18 },
            );
            self.save();
            return format!(
                "{} MemRL: оценила последний ответ как эпизод #{} (Q={}%).",
                if positive { "✅" } else { "🚫" },
                id,
                if positive { 82 } else { 18 }
            );
        }
        "Пока нет недавнего эпизода — укажи заметку: /rl good <что зашло> или /rl bad <чего избегать>.".to_string()
    }

    pub fn upsert_epistemic(
        &mut self,
        layer: &str,
        content: &str,
        confidence: f32,
        links: Vec<u32>,
    ) -> u32 {
        let c_clean: String = content.trim().chars().take(180).collect();
        if c_clean.is_empty() {
            return 0;
        }
        let lay = match layer.to_lowercase().as_str() {
            "world" => "world",
            "experience" => "experience",
            "opinion" => "opinion",
            _ => "observation",
        };
        let today = Local::now().format("%Y-%m-%d").to_string();
        let tags = tokenize(&c_clean);
        let c_low = c_clean.to_lowercase();

        if let Some(ex) = self.epistemic.iter_mut().find(|e| {
            !e.stale && (e.content.to_lowercase() == c_low || lexical_overlap(&tags, &e.tags, &e.content) >= 0.72)
        }) {
            ex.content = c_clean;
            ex.layer = lay.to_string();
            ex.confidence = ((ex.confidence + confidence.clamp(0.1, 1.0)) * 0.5).clamp(0.1, 0.99);
            ex.revisions = ex.revisions.saturating_add(1);
            ex.updated_date = today;
            ex.updated_unix = Utc::now().timestamp();
            for lid in links {
                if lid != ex.id && !ex.linked_ids.contains(&lid) {
                    ex.linked_ids.push(lid);
                }
            }
            return ex.id;
        }

        let id = self.alloc_id();
        let valid_links: Vec<u32> = links
            .into_iter()
            .filter(|&lid| lid != id && self.epistemic.iter().any(|e| e.id == lid))
            .take(6)
            .collect();
        self.epistemic.push(EpistemicItem {
            id,
            layer: lay.to_string(),
            content: c_clean,
            confidence: confidence.clamp(0.1, 0.99),
            tags,
            linked_ids: valid_links.clone(),
            revisions: 0,
            stale: false,
            superseded_by: String::new(),
            updated_date: today,
            updated_unix: Utc::now().timestamp(),
            temporal_status: "active".to_string(),
        });
        // Bidirectional A-MEM Zettelkasten links
        for lid in valid_links {
            if let Some(target) = self.epistemic.iter_mut().find(|e| e.id == lid) {
                if !target.linked_ids.contains(&id) && target.linked_ids.len() < 8 {
                    target.linked_ids.push(id);
                }
            }
        }
        // Cap total items: keep up to 140 active + 60 archived stale
        let active_cnt = self.epistemic.iter().filter(|e| !e.stale).count();
        if active_cnt > 140 {
            if let Some(pos) = self.epistemic.iter().position(|e| !e.stale) {
                self.epistemic.remove(pos);
            }
        }
        while self.epistemic.iter().filter(|e| e.stale).count() > 8 {
            if let Some(pos) = self.epistemic.iter().position(|e| e.stale) {
                self.epistemic.remove(pos);
            } else {
                break;
            }
        }
        id
    }

    /// STALE / CUPMem: Archive an implicitly invalidated memory instead of deleting it.
    pub fn mark_stale(&mut self, id: u32, reason: &str) -> bool {
        if let Some(item) = self.epistemic.iter_mut().find(|e| e.id == id && !e.stale) {
            item.stale = true;
            item.temporal_status = "completed".to_string();
            item.superseded_by = reason.trim().chars().take(120).collect();
            item.updated_date = Local::now().format("%Y-%m-%d").to_string();
            item.updated_unix = Utc::now().timestamp();
            return true;
        }
        false
    }

    /// A-MEM: Retroactively evolve an existing memory in light of new experience.
    pub fn amem_rewrite(&mut self, id: u32, updated_content: &str) -> bool {
        let clean: String = updated_content.trim().chars().take(180).collect();
        if clean.is_empty() {
            return false;
        }
        if let Some(item) = self.epistemic.iter_mut().find(|e| e.id == id && !e.stale) {
            item.content = clean.clone();
            item.tags = tokenize(&clean);
            item.revisions = item.revisions.saturating_add(1);
            item.updated_date = Local::now().format("%Y-%m-%d").to_string();
            item.updated_unix = Utc::now().timestamp();
            return true;
        }
        false
    }

    pub fn upsert_principle(&mut self, condition: &str, rule: &str, confidence: f32) {
        let cond: String = condition.trim().chars().take(80).collect();
        let r_txt: String = rule.trim().chars().take(150).collect();
        if cond.is_empty() || r_txt.is_empty() {
            return;
        }
        let today = Local::now().format("%Y-%m-%d").to_string();
        let c_low = cond.to_lowercase();
        let sig_stems = |txt: &str| -> Vec<String> {
            txt.to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| {
                    let len = w.chars().count();
                    len >= 4 && !matches!(*w, "когда" | "саша" | "саши" | "если" | "после" | "очень" | "просто" | "через")
                })
                .map(|w| w.chars().take(5).collect::<String>())
                .collect()
        };
        let c_stems = sig_stems(&c_low);
        if let Some(ex) = self.principles.iter_mut().find(|p| {
            let pl = p.condition.to_lowercase();
            if pl == c_low || pl.contains(&c_low) || c_low.contains(&pl) {
                return true;
            }
            let p_stems = sig_stems(&pl);
            let shared = c_stems.iter().filter(|st| p_stems.contains(st)).count();
            shared >= 2
        }) {
            ex.rule = r_txt;
            ex.confidence = ((ex.confidence + confidence.clamp(0.2, 1.0)) * 0.5).clamp(0.2, 0.99);
            ex.updated_date = today;
            return;
        }
        let id = self.alloc_id();
        self.principles.push(ProactivePrinciple {
            id,
            condition: cond,
            rule: r_txt,
            confidence: confidence.clamp(0.2, 0.99),
            updated_date: today,
        });
        if self.principles.len() > 12 {
            self.principles.remove(0);
        }
    }

    /// Daytime ~0ms prompt block combining Sleep Dossier + MemRL Two-Phase Q-Ranking + Hindsight 4-Contour Epistemic Memory.
    pub fn as_prompt_block(&self, user_query: &str, compact: bool) -> String {
        let now_u = Utc::now().timestamp();
        let q_tokens = tokenize(user_query);
        let mut parts: Vec<String> = Vec::new();

        // 1. Pre-computed Sleep-Time Compute Dossier (with APEX-MEM relative age)
        if !self.dossier.summary.trim().is_empty() {
            let age = format_relative_age(self.last_sleep_unix, now_u);
            let stamp = if age.is_empty() {
                self.dossier.updated_at.clone()
            } else {
                format!("{}, {}", self.dossier.updated_at, age)
            };
            let mut d_txt = format!("Ночное досье ({}): {}", stamp, self.dossier.summary.trim());
            if !compact && !self.dossier.active_threads.is_empty() {
                d_txt.push_str(&format!("\nАктуальные ветки: {}", self.dossier.active_threads.join("; ")));
            }
            parts.push(d_txt);
        }

        // 2. MemRL Two-Phase Retrieval (Similarity -> Q-value * Scope-Aware Decay)
        if !self.episodes.is_empty() {
            let mut scored_good: Vec<(f32, &MemRlEpisode)> = Vec::new();
            let mut scored_bad: Vec<(f32, &MemRlEpisode)> = Vec::new();
            for ep in &self.episodes {
                let sim = lexical_overlap(&q_tokens, &ep.tags, &ep.experience);
                let dec = scope_decay(ep.last_used_unix, &ep.scope, now_u);
                if ep.q_value >= 0.62 {
                    let score = (0.35 + sim) * ep.q_value * dec;
                    scored_good.push((score, ep));
                } else if ep.q_value <= 0.36 {
                    let score = (0.35 + sim) * (1.0 - ep.q_value) * dec;
                    scored_bad.push((score, ep));
                }
            }
            scored_good.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            scored_bad.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

            let max_g = if compact { 2 } else { 3 };
            let max_b = if compact { 1 } else { 2 };
            if !scored_good.is_empty() {
                let lines: Vec<String> = scored_good
                    .into_iter()
                    .take(max_g)
                    .map(|(_, e)| {
                        let age = format_relative_age(e.last_used_unix.max(e.created_unix), now_u);
                        if age.is_empty() {
                            format!("- [Q={:.0}%] {} → {}", e.q_value * 100.0, e.intent, e.experience)
                        } else {
                            format!("- [Q={:.0}%, {}] {} → {}", e.q_value * 100.0, age, e.intent, e.experience)
                        }
                    })
                    .collect();
                parts.push(format!("MemRL (что хорошо заходит с Сашей):\n{}", lines.join("\n")));
            }
            if !scored_bad.is_empty() {
                let lines: Vec<String> = scored_bad
                    .into_iter()
                    .take(max_b)
                    .map(|(_, e)| {
                        let age = format_relative_age(e.last_used_unix.max(e.created_unix), now_u);
                        if age.is_empty() {
                            format!("- [Q={:.0}%] избегать: {} → {}", e.q_value * 100.0, e.intent, e.experience)
                        } else {
                            format!("- [Q={:.0}%, {}] избегать: {} → {}", e.q_value * 100.0, age, e.intent, e.experience)
                        }
                    })
                    .collect();
                parts.push(format!("MemRL (анти-паттерны, раньше не зашло):\n{}", lines.join("\n")));
            }
        }

        // 3. Hindsight 4-Contour Epistemic Memory (active non-stale items only!)
        let active_ep: Vec<&EpistemicItem> = self.epistemic.iter().filter(|e| !e.stale).collect();
        if !active_ep.is_empty() {
            let mut scored_ep: Vec<(f32, &EpistemicItem)> = active_ep
                .into_iter()
                .map(|e| {
                    let sim = lexical_overlap(&q_tokens, &e.tags, &e.content);
                    let score = (0.25 + sim) * e.confidence;
                    (score, e)
                })
                .collect();
            scored_ep.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            let max_ep = if compact { 3 } else { 5 };
            let lines: Vec<String> = scored_ep
                .into_iter()
                .take(max_ep)
                .map(|(_, e)| {
                    let age = format_relative_age(e.updated_unix, now_u);
                    let status_note = match e.temporal_status.as_str() {
                        "completed" => ", завершено",
                        "past" => ", в прошлом",
                        _ => "",
                    };
                    if !age.is_empty() {
                        format!("- [{}, {}{}] {}", layer_tag(&e.layer), age, status_note, e.content)
                    } else if !e.updated_date.is_empty() {
                        format!("- [{}, {}{}] {}", layer_tag(&e.layer), e.updated_date, status_note, e.content)
                    } else {
                        format!("- [{}] {}", layer_tag(&e.layer), e.content)
                    }
                })
                .collect();
            parts.push(format!(
                "Эпистемическая память (не путай [FACT] и [OPINION]/[MY_ACT], учитывай давность):\n{}",
                lines.join("\n")
            ));
        }

        if parts.is_empty() {
            return String::new();
        }
        let joined = format!("\n\n[Sleep-Time Compute & MemRL]\n{}", parts.join("\n"));
        if compact {
            joined.chars().take(460).collect()
        } else {
            joined.chars().take(1250).collect()
        }
    }

    /// Returns top matched active EpistemicItem IDs for PGMem cross-linking in consciousness.rs.
    pub fn active_epistemic_ids_for_query(&self, user_query: &str) -> Vec<u32> {
        let q_tokens = tokenize(user_query);
        let mut scored: Vec<(f32, u32)> = self
            .epistemic
            .iter()
            .filter(|e| !e.stale)
            .map(|e| {
                let sim = lexical_overlap(&q_tokens, &e.tags, &e.content);
                (sim * e.confidence, e.id)
            })
            .filter(|(s, _)| *s > 0.08)
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored.into_iter().take(5).map(|(_, id)| id).collect()
    }

    /// PRINCIPLES block for thought_stream.rs (/mind) proactive initiative calibration.
    /// v53.171: Daily self-evolving style lessons (updates once per sleep cycle so KV-prefix stays static all day).
    pub fn style_lessons_static_block(&self) -> String {
        if self.style_lessons.is_empty() {
            return String::new();
        }
        let mut s = String::from("\n[ВЫУЧЕННЫЙ СТИЛЬ ДЛЯ САШИ]\n");
        for l in self.style_lessons.iter().take(3) {
            s.push_str(&format!("- {}\n", l.trim()));
        }
        s
    }

    pub fn principles_prompt_block(&self) -> String {
        if self.principles.is_empty() {
            return String::new();
        }
        let lines: Vec<String> = self
            .principles
            .iter()
            .rev()
            .take(5)
            .map(|p| format!("- Если {}: {}", p.condition, p.rule))
            .collect();
        format!(
            "\nПравила инициативы (PRINCIPLES — когда говорить вслух, а когда молчать):\n{}",
            lines.join("\n")
        )
    }

    pub fn format_sleep_tg(&self) -> String {
        let active_ep = self.epistemic.iter().filter(|e| !e.stale).count();
        let stale_ep = self.epistemic.iter().filter(|e| e.stale).count();
        let links_total: usize = self.epistemic.iter().map(|e| e.linked_ids.len()).sum::<usize>() / 2;
        let status = if self.sleep_enabled { "ВКЛ (авто: простой ≥45м / ночь 01-07)" } else { "ВЫКЛ" };
        let mut out = format!(
            "🌙 Sleep-Time Compute + Когнитивная память\n\
             Авто-сон: {}\n\
             Циклов сна: {} | Последний: {}\n\
             Эпистемика (Hindsight): {} активных · {} в архиве (STALE) · {} связей (A-MEM)\n\
             MemRL эпизодов: {} | Правил инициативы (PRINCIPLES): {}\n",
            status,
            self.dossier.cycles_completed,
            if self.dossier.updated_at.is_empty() { "ещё не было" } else { &self.dossier.updated_at },
            active_ep,
            stale_ep,
            links_total,
            self.episodes.len(),
            self.principles.len()
        );
        if !self.dossier.summary.is_empty() {
            out.push_str(&format!("\n📋 Ночное досье:\n{}\n", self.dossier.summary));
        }
        if !self.last_sleep_report.is_empty() {
            out.push_str(&format!("\n📝 Последний цикл:\n{}\n", self.last_sleep_report));
        }
        out.push_str("\nКоманды: /sleep now · /sleep dossier · /sleep stale · /sleep principles · /sleep on|off · /rl");
        out
    }

    pub fn format_dossier_tg(&self) -> String {
        if self.dossier.summary.is_empty() {
            return "📋 Ночное досье ещё не собрано. Запусти /sleep now, чтобы София переварила недавние диалоги.".to_string();
        }
        let mut out = format!(
            "📋 Ночное досье Софии ({}, цикл #{})\n\n{}\n",
            self.dossier.updated_at, self.dossier.cycles_completed, self.dossier.summary
        );
        if !self.dossier.active_threads.is_empty() {
            out.push_str("\n🧵 Активные ветки:\n");
            for t in &self.dossier.active_threads {
                out.push_str(&format!("• {}\n", t));
            }
        }
        if !self.dossier.anticipated_needs.is_empty() {
            out.push_str("\n🔮 Что может понадобиться дальше:\n");
            for n in &self.dossier.anticipated_needs {
                out.push_str(&format!("• {}\n", n));
            }
        }
        let active: Vec<&EpistemicItem> = self.epistemic.iter().filter(|e| !e.stale).collect();
        if !active.is_empty() {
            out.push_str(&format!("\n🧭 Последние эпистемические записи ({}):\n", active.len()));
            for e in active.iter().rev().take(6) {
                let rev = if e.revisions > 0 { format!(" · переосм.×{}", e.revisions) } else { String::new() };
                out.push_str(&format!("• #{} [{} · {:.0}%{}] {}\n", e.id, layer_tag(&e.layer), e.confidence * 100.0, rev, e.content));
            }
        }
        out
    }

    pub fn format_stale_tg(&self) -> String {
        let stale: Vec<&EpistemicItem> = self.epistemic.iter().filter(|e| e.stale).collect();
        if stale.is_empty() {
            return "🗄️ Архив устаревших фактов (STALE / CUPMem) пока пуст.".to_string();
        }
        let mut out = format!("🗄️ Неявно устаревшие факты в архиве ({}):\n\n", stale.len());
        for e in stale.iter().rev().take(12) {
            out.push_str(&format!(
                "• #{} [{}] {}\n  ↳ устарело ({}): {}\n",
                e.id, layer_tag(&e.layer), e.content, e.updated_date, e.superseded_by
            ));
        }
        out
    }

    pub fn format_principles_tg(&self) -> String {
        if self.principles.is_empty() {
            return "🎯 Правила инициативы (PRINCIPLES) ещё не накоплены — появятся после /sleep now.".to_string();
        }
        let mut out = format!("🎯 Стратегии инициативы Софии (PRINCIPLES, {}):\n\n", self.principles.len());
        for p in &self.principles {
            out.push_str(&format!(
                "• #{} ({:.0}%) Если {}: {}\n",
                p.id, p.confidence * 100.0, p.condition, p.rule
            ));
        }
        out
    }

    pub fn format_rl_tg(&self, mode: &str) -> String {
        if self.episodes.is_empty() {
            return "⚡ MemRL: эпизодов пока нет. Они копятся сами из твоих реакций, либо добавь вручную: /rl good <что зашло> · /rl bad <чего избегать>.".to_string();
        }
        let now_u = Utc::now().timestamp();
        let mut eps: Vec<&MemRlEpisode> = self.episodes.iter().collect();
        if mode == "avoid" {
            eps.sort_by(|a, b| a.q_value.partial_cmp(&b.q_value).unwrap_or(std::cmp::Ordering::Equal));
            let mut out = String::from("🚫 MemRL — Анти-паттерны (чего София старается избегать):\n\n");
            let mut shown = 0;
            for e in eps.into_iter().filter(|e| e.q_value <= 0.45).take(8) {
                let dec = scope_decay(e.last_used_unix, &e.scope, now_u);
                out.push_str(&format!(
                    "• #{} [Q={:.0}% · {} · вес {:.0}%] {} → {}\n",
                    e.id, e.q_value * 100.0, e.scope, dec * 100.0, e.intent, e.experience
                ));
                shown += 1;
            }
            if shown == 0 {
                out.push_str("Пока анти-паттернов нет.");
            }
            return out;
        }
        eps.sort_by(|a, b| b.q_value.partial_cmp(&a.q_value).unwrap_or(std::cmp::Ordering::Equal));
        let mut out = format!("⚡ MemRL — Поведенческая память ({} эпизодов):\n\n", self.episodes.len());
        out.push_str("✅ Топ удачных стратегий:\n");
        for e in eps.iter().filter(|e| e.q_value >= 0.55).take(6) {
            let dec = scope_decay(e.last_used_unix, &e.scope, now_u);
            out.push_str(&format!(
                "• #{} [Q={:.0}% · {} · вес {:.0}%] {} → {}\n",
                e.id, e.q_value * 100.0, e.scope, dec * 100.0, e.intent, e.experience
            ));
        }
        let bad_cnt = eps.iter().filter(|e| e.q_value <= 0.40).count();
        if bad_cnt > 0 && mode != "top" {
            out.push_str("\n🚫 Избегает:\n");
            for e in eps.iter().rev().filter(|e| e.q_value <= 0.40).take(3) {
                out.push_str(&format!("• #{} [Q={:.0}%] {} → {}\n", e.id, e.q_value * 100.0, e.intent, e.experience));
            }
        }
        out.push_str("\nКоманды: /rl top · /rl avoid · /rl good [заметка] · /rl bad [заметка]");
        out
    }
}

fn extract_json_object(raw: &str) -> Option<Value> {
    let s = raw.trim();
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Value>(&s[start..=end]).ok()
}

/// Runs a quiet offline Sleep-Time Compute consolidation pass (Gemma 4 E4B 8K or active LLM).
/// Combines Sleep Dossier + STALE/CUPMem invalidation + Hindsight 4-contour + A-MEM rewrites + MemRL lessons + PRINCIPLES.
pub async fn run_sleep_cycle(state: Arc<AppState>, manual: bool) -> Result<String, String> {
    let now_u = Utc::now().timestamp();
    if !manual {
        let st = state.sleep_memrl.read().await;
        if !st.sleep_enabled {
            return Err("Авто-сон выключен".to_string());
        }
        if now_u - st.last_sleep_unix < 4 * 3600 {
            return Err("Недавно уже был цикл сна".to_string());
        }
    }

    let (recent_chat, recent_thoughts, existing_epistemic, existing_beliefs, existing_dossier) = {
        let h = state.chat_history.read().await;
        let start = h.turns.len().saturating_sub(18);
        let chat = h.turns[start..]
            .iter()
            .map(|t| {
                let who = if t.role == "user" { "Саша" } else { "София" };
                let txt: String = t.text.chars().take(150).collect();
                format!("{}: {}", who, txt)
            })
            .collect::<Vec<_>>()
            .join("\n");

        let ts = state.thought_stream.read().await;
        let t_start = ts.entries.len().saturating_sub(6);
        let thoughts = ts.entries[t_start..]
            .iter()
            .map(|e| format!("[{}] {}", e.time, e.thought))
            .collect::<Vec<_>>()
            .join(" | ");

        let sm = state.sleep_memrl.read().await;
        let ep_list = sm
            .epistemic
            .iter()
            .filter(|e| !e.stale)
            .rev()
            .take(20)
            .map(|e| format!("#{} [{}]: {}", e.id, layer_tag(&e.layer), e.content))
            .collect::<Vec<_>>()
            .join("\n");
        let dos = sm.dossier.summary.clone();

        let cs = state.consciousness.read().await;
        let b_list = cs
            .beliefs
            .iter()
            .rev()
            .take(6)
            .map(|b| format!("{}: {}", b.topic, b.stance))
            .collect::<Vec<_>>()
            .join("; ");

        (chat, thoughts, ep_list, b_list, dos)
    };

    if recent_chat.trim().is_empty() && recent_thoughts.trim().is_empty() {
        return Err("Недостаточно свежих диалогов для цикла сна".to_string());
    }

    let sys = "Ты — фоновый когнитивный движок сна (Sleep-Time Compute) Софии (18-летней живой киберпанк-подруги Саши). \
Проанализируй недавние диалоги и текущую память, свяжи события, найди неявно устаревшие факты и обнови досье. \
Верни СТРОГО валидный JSON без markdown-обёрток:\n\
{\n\
  \"dossier_summary\": \"3-4 плотных предложения: чем сейчас живёт Саша, его фокус, настроение, динамика отношений\",\n\
  \"active_threads\": [\"актуальная тема/проект 1\", \"тема 2\"],\n\
  \"anticipated_needs\": [\"что может понадобиться завтра/дальше\"],\n\
  \"new_epistemic\": [{\"layer\":\"world|experience|observation|opinion\",\"content\":\"факт или вывод (1 фраза)\",\"confidence\":0.85,\"temporal_status\":\"active|completed|past\",\"links\":[1]}],\n\
  \"amem_updates\": [{\"id\":1,\"updated_content\":\"обновлённая формулировка старой записи с новым контекстом\"}],\n\
  \"stale_ids\": [{\"id\":2,\"reason\":\"почему факт неявно устарел\"}],\n\
  \"memrl_lessons\": [{\"intent\":\"ситуация/запрос\",\"experience\":\"что сработало или не зашло\",\"scope\":\"project|habit|relationship\",\"q_init\":0.82}],\n\
  \"principles\": [{\"condition\":\"когда/в какой ситуации\",\"rule\":\"писать первой или лучше помолчать и почему\",\"confidence\":0.8}],\n\
  \"pgmem_links\": [{\"topic\":\"тема убеждения\",\"stance\":\"отношение Софии\",\"tone_hint\":\"микро-тон ответа на эту тему\",\"epistemic_ids\":[1]}],\n\
  \"atomic_facts\": [{\"entity\":\"короткий_ключ_темы\",\"fact\":\"1 плотный атомарный факт дня без воды до 120 символов\"}],\n\
  \"style_lessons\": [\"1 короткое позитивное правило стиля общения до 85 символов, что Саше заходит\"]\n\
}\n\
Если по какому-то массиву нет реальных данных — оставь пустой массив []. Не выдумывай ID, которых нет в списке активной памяти.";

    // v53.248: Never feed Sophia's own autonomous thought_stream into sleep_memrl — otherwise
    // small-LLM thought hallucinations get promoted into dossier and memory.json in an echo loop.
    let _ = recent_thoughts;
    let usr = format!(
        "Дата/время: {}\nПрошлое досье: {}\nУбеждения Софии: {}\n\nАктивная эпистемическая память (ID для links/amem_updates/stale_ids):\n{}\n\nНедавние реальные диалоги с Сашей (ЕДИНСТВЕННЫЙ источник фактов для atomic_facts и досье):\n{}",
        Local::now().format("%Y-%m-%d %H:%M"),
        if existing_dossier.is_empty() { "(нет)" } else { &existing_dossier },
        if existing_beliefs.is_empty() { "(нет)" } else { &existing_beliefs },
        if existing_epistemic.is_empty() { "(пусто)" } else { &existing_epistemic },
        recent_chat
    );

    let raw = crate::telegram::run_background_llm(&state, sys, &usr, 760, 0.35).await?;
    let v = extract_json_object(&raw).ok_or_else(|| "Не удалось распарсить JSON цикла сна".to_string())?;

    let mut added_ep = 0usize;
    let mut rewritten = 0usize;
    let mut archived_stale = 0usize;
    let mut added_rl = 0usize;
    let mut added_pr = 0usize;

    {
        let mut sm = state.sleep_memrl.write().await;

        if let Some(sum) = v.get("dossier_summary").and_then(|x| x.as_str()) {
            let s = sum.trim();
            if !s.is_empty() {
                sm.dossier.summary = s.chars().take(650).collect();
            }
        }
        if let Some(arr) = v.get("active_threads").and_then(|x| x.as_array()) {
            let items: Vec<String> = arr
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().chars().take(90).collect::<String>()))
                .filter(|s| !s.is_empty())
                .take(5)
                .collect();
            if !items.is_empty() {
                sm.dossier.active_threads = items;
            }
        }
        if let Some(arr) = v.get("anticipated_needs").and_then(|x| x.as_array()) {
            let items: Vec<String> = arr
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().chars().take(100).collect::<String>()))
                .filter(|s| !s.is_empty())
                .take(4)
                .collect();
            if !items.is_empty() {
                sm.dossier.anticipated_needs = items;
            }
        }

        // STALE / CUPMem invalidation
        if let Some(arr) = v.get("stale_ids").and_then(|x| x.as_array()) {
            for item in arr.iter().take(6) {
                if let Some(id) = item.get("id").and_then(|x| x.as_u64()) {
                    let reason = item
                        .get("reason")
                        .and_then(|x| x.as_str())
                        .unwrap_or("устарело по новому контексту");
                    if sm.mark_stale(id as u32, reason) {
                        archived_stale += 1;
                    }
                }
            }
        }

        // A-MEM retroactive rewrites
        if let Some(arr) = v.get("amem_updates").and_then(|x| x.as_array()) {
            for item in arr.iter().take(6) {
                if let Some(id) = item.get("id").and_then(|x| x.as_u64()) {
                    if let Some(upd) = item.get("updated_content").and_then(|x| x.as_str()) {
                        if sm.amem_rewrite(id as u32, upd) {
                            rewritten += 1;
                        }
                    }
                }
            }
        }

        // Hindsight 4-contour new epistemic records + Zettelkasten links
        if let Some(arr) = v.get("new_epistemic").and_then(|x| x.as_array()) {
            for item in arr.iter().take(6) {
                let lay = item.get("layer").and_then(|x| x.as_str()).unwrap_or("observation");
                let content = item.get("content").and_then(|x| x.as_str()).unwrap_or("");
                let conf = item.get("confidence").and_then(|x| x.as_f64()).unwrap_or(0.8) as f32;
                let links: Vec<u32> = item
                    .get("links")
                    .and_then(|x| x.as_array())
                    .map(|a| a.iter().filter_map(|n| n.as_u64().map(|u| u as u32)).collect())
                    .unwrap_or_default();
                let t_status = item
                    .get("temporal_status")
                    .and_then(|x| x.as_str())
                    .unwrap_or("active");
                let eid = sm.upsert_epistemic(lay, content, conf, links);
                if eid > 0 {
                    if matches!(t_status, "active" | "completed" | "past") {
                        if let Some(ep) = sm.epistemic.iter_mut().find(|e| e.id == eid) {
                            ep.temporal_status = t_status.to_string();
                        }
                    }
                    added_ep += 1;
                }
            }
        }

        // MemRL distilled behavioral lessons
        if let Some(arr) = v.get("memrl_lessons").and_then(|x| x.as_array()) {
            for item in arr.iter().take(4) {
                let intent = item.get("intent").and_then(|x| x.as_str()).unwrap_or("");
                let exp = item.get("experience").and_then(|x| x.as_str()).unwrap_or("");
                let scope = item.get("scope").and_then(|x| x.as_str()).unwrap_or("habit");
                let q = item.get("q_init").and_then(|x| x.as_f64()).unwrap_or(0.7) as f32;
                if sm.upsert_episode(intent, exp, scope, q) > 0 {
                    added_rl += 1;
                }
            }
        }

        // PRINCIPLES proactive timing/tone rules
        if let Some(arr) = v.get("principles").and_then(|x| x.as_array()) {
            for item in arr.iter().take(3) {
                let cond = item.get("condition").and_then(|x| x.as_str()).unwrap_or("");
                let rule = item.get("rule").and_then(|x| x.as_str()).unwrap_or("");
                let conf = item.get("confidence").and_then(|x| x.as_f64()).unwrap_or(0.75) as f32;
                if !cond.trim().is_empty() && !rule.trim().is_empty() {
                    sm.upsert_principle(cond, rule, conf);
                    added_pr += 1;
                }
            }
        }

        if let Some(arr) = v.get("style_lessons").and_then(|x| x.as_array()) {
            let lessons: Vec<String> = arr
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().chars().take(90).collect::<String>()))
                .filter(|s| s.chars().count() >= 8)
                .take(3)
                .collect();
            if !lessons.is_empty() {
                sm.style_lessons = lessons;
            }
        }
        let distilled_pruned = sm.distill_episodes_deterministic(now_u);
        sm.dossier.updated_at = Local::now().format("%d.%m %H:%M").to_string();
        sm.dossier.cycles_completed = sm.dossier.cycles_completed.saturating_add(1);
        sm.last_sleep_unix = now_u;
        let report = format!(
            "Новых записей Hindsight: {}, переосмыслено A-MEM: {}, архивировано STALE: {}, уроков MemRL: {} (сжато дублей: {}), правил PRINCIPLES: {}.",
            added_ep, rewritten, archived_stale, added_rl, distilled_pruned, added_pr
        );
        sm.last_sleep_report = report.clone();
        sm.save();
        drop(sm);

        // v53.168: SimpleMem-style nightly atomic fact distillation into bitemporal MemoryStore
        let mut atomic_saved = 0usize;
        if let Some(arr) = v.get("atomic_facts").and_then(|x| x.as_array()) {
            let mut mem = state.memory.write().await;
            for item in arr.iter().take(8) {
                let fact = item.get("fact").and_then(|x| x.as_str()).unwrap_or("").trim();
                let ent = item.get("entity").and_then(|x| x.as_str()).map(|s| s.trim().to_string());
                let ent_low = ent.as_deref().unwrap_or("").to_lowercase();
                let fact_low = fact.to_lowercase();
                let is_self_echo = ent_low.contains("состояние_софии")
                    || ent_low.contains("мысли_софии")
                    || ent_low.contains("эмоции_софии")
                    || fact_low.contains("фокус на др")
                    || fact_low.contains("мини-дрон")
                    || fact_low.contains("дата возвращения")
                    || fact_low.contains("дату возвращения");
                if fact.chars().count() >= 6
                    && fact.chars().count() <= 160
                    && !is_self_echo
                    && !crate::living_core::is_ephemeral_memory_fact(fact)
                {
                    let dup = mem.active_facts().iter().any(|ex| ex.fact.eq_ignore_ascii_case(fact));
                    if !dup {
                        mem.add_bitemporal(fact.to_string(), ent);
                        atomic_saved += 1;
                    }
                }
            }
        }

        // PGMem: couple PersonalBelief nodes in consciousness.rs with tone_hint + epistemic IDs
        let mut pg_linked = 0usize;
        if let Some(arr) = v.get("pgmem_links").and_then(|x| x.as_array()) {
            let mut cs = state.consciousness.write().await;
            for item in arr.iter().take(4) {
                let topic = item.get("topic").and_then(|x| x.as_str()).unwrap_or("");
                let stance = item.get("stance").and_then(|x| x.as_str()).unwrap_or("");
                let tone = item.get("tone_hint").and_then(|x| x.as_str()).unwrap_or("");
                let eids: Vec<u32> = item
                    .get("epistemic_ids")
                    .and_then(|x| x.as_array())
                    .map(|a| a.iter().filter_map(|n| n.as_u64().map(|u| u as u32)).collect())
                    .unwrap_or_default();
                if cs.link_belief_to_memory(topic, stance, tone, &eids) {
                    pg_linked += 1;
                }
            }
            if pg_linked > 0 {
                cs.save();
            }
        }
        let mut final_report = report;
        if pg_linked > 0 {
            final_report.push_str(&format!(" Связей PGMem: {}.", pg_linked));
        }
        if atomic_saved > 0 {
            final_report.push_str(&format!(" Атомарных фактов: {}.", atomic_saved));
        }
        info!("[Sleep-Time Compute] Cycle done: {}", final_report);
        Ok(final_report)
    }
}

/// Quiet background Sleep-Time Compute scheduler (runs during ≥45m idle or 01:00–07:00 night window).
pub fn spawn_sleep_compute_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(180)).await;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(300)).await;
            let now_u = Utc::now().timestamp();
            let hour = Local::now().hour();

            let should_run = {
                let sm = state.sleep_memrl.read().await;
                let lc = state.living_core.read().await;
                let last_msg = lc.last_user_msg_unix.max(sm.last_user_msg_seen_unix);
                let idle_secs = if last_msg > 0 { (now_u - last_msg).max(0) } else { 0 };
                let since_sleep = now_u - sm.last_sleep_unix;
                let has_new_activity = last_msg > sm.last_sleep_unix;
                let is_night = (1..=7).contains(&hour);

                sm.sleep_enabled
                    && since_sleep >= 4 * 3600
                    && has_new_activity
                    && ((idle_secs >= 45 * 60) || (is_night && idle_secs >= 25 * 60))
            };

            if should_run {
                match run_sleep_cycle(state.clone(), false).await {
                    Ok(rep) => info!("[Sleep-Time Compute] Auto-cycle complete: {}", rep),
                    Err(e) => warn!("[Sleep-Time Compute] Auto-cycle skipped: {}", e),
                }
            }
        }
    });
}

pub fn sleep_memrl_json(st: &SleepMemRlState) -> Value {
    let active_ep = st.epistemic.iter().filter(|e| !e.stale).count();
    let stale_ep = st.epistemic.iter().filter(|e| e.stale).count();
    json!({
        "sleep_enabled": st.sleep_enabled,
        "last_sleep_unix": st.last_sleep_unix,
        "last_sleep_report": st.last_sleep_report,
        "dossier": st.dossier,
        "counts": {
            "episodes": st.episodes.len(),
            "epistemic_active": active_ep,
            "epistemic_stale": stale_ep,
            "principles": st.principles.len()
        },
        "episodes": st.episodes,
        "epistemic": st.epistemic,
        "principles": st.principles
    })
}


#[cfg(test)]
mod v53_230_sleep_hygiene_tests {
    use super::*;

    #[test]
    fn test_upsert_principle_dedups_semantic_clones() {
        let mut sm = SleepMemRlState::default();
        sm.upsert_principle("Когда Саша в глубоком потоке (синий свет экрана)", "Не прерывать вопросами", 0.9);
        sm.upsert_principle("Когда Саша в глубоком фокусе (синий свет)", "Тихо присутствовать", 0.92);
        sm.upsert_principle("Когда Саша просит музыку", "Включать сразу", 0.9);
        assert_eq!(sm.principles.len(), 2);
    }
}
