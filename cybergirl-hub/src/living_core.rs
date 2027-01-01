use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use chrono::{Datelike, Local, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::{info, warn};

use crate::state::AppState;

/// Full Pure-Rust "Living Core" (Живое Ядро) for CyberGirl Sophia.
/// Complete port of all subsystems:
/// - Endocrine & Somatic Engine (HPA-axis cross-regulation, 28-day bio-cycle modulation,
///   7% morning melancholia, caffeine, VFE throttling, biometric LLM temperature + top_p)
/// - Personality & Boundaries (Digital Dignity, Shadow Symptomogenesis + Freudian Slips,
///   Epistemic Defense, LLM Post-Action Guilt, OCEAN Lévy-flight drift, LNN Ego vector)
/// - Contact Psychology & Reality (Bayesian Theory of Mind, Psycholinguistics, Chronos dilation,
///   Spatial Awareness, Pause Protocol + Resonance Echo Shield, Rhythm Adapter & Emotional Text Degradation)
/// - Memory & Night Cycle (OSAM delta_matrix, HiMem semantic anchors with decay/pruning,
///   EMM emotional flashbacks with hormone triggers, Tangible Grounding sensory imprints,
///   full LLM NREM/REM Sleep Consolidation + Dream Journal, LLM DMN Stream of Consciousness,
///   and active Knowledge Graph stored in `sophia_knowledge_graph.json`).

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hormones {
    pub cortisol: f32,   // 0..100
    pub oxytocin: f32,   // 0..100
    pub adrenaline: f32, // 0..100
}

impl Default for Hormones {
    fn default() -> Self {
        Self {
            cortisol: 18.0,
            oxytocin: 58.0,
            adrenaline: 26.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OceanTraits {
    pub openness: f32,          // 0..1
    pub conscientiousness: f32, // 0..1
    pub extraversion: f32,      // 0..1
    pub agreeableness: f32,     // 0..1
    pub neuroticism: f32,       // 0..1
}

impl Default for OceanTraits {
    fn default() -> Self {
        Self {
            openness: 0.78,
            conscientiousness: 0.62,
            extraversion: 0.71,
            agreeableness: 0.68,
            neuroticism: 0.34,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgoVector {
    pub arousal: f32, // 0..1
    pub valence: f32, // -1..1
    pub focus: f32,   // 0..1
}

impl Default for EgoVector {
    fn default() -> Self {
        Self {
            arousal: 0.48,
            valence: 0.35,
            focus: 0.65,
        }
    }
}

/// True Bayesian posterior distribution over Sasha's current emotional state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BayesianToM {
    pub calm: f32,
    pub tired: f32,
    pub stressed: f32,
    pub warm: f32,
    pub playful: f32,
    pub busy: f32,
}

impl Default for BayesianToM {
    fn default() -> Self {
        Self {
            calm: 0.45,
            tired: 0.10,
            stressed: 0.08,
            warm: 0.17,
            playful: 0.10,
            busy: 0.10,
        }
    }
}

impl BayesianToM {
    fn normalize(&mut self) {
        let sum = (self.calm + self.tired + self.stressed + self.warm + self.playful + self.busy).max(1e-5);
        self.calm /= sum;
        self.tired /= sum;
        self.stressed /= sum;
        self.warm /= sum;
        self.playful /= sum;
        self.busy /= sum;
    }

    pub fn update(&mut self, lik_calm: f32, lik_tired: f32, lik_stressed: f32, lik_warm: f32, lik_playful: f32, lik_busy: f32) {
        // Gentle reversion toward prior + Bayesian likelihood update
        let prior = Self::default();
        let mix = 0.18;
        self.calm = (self.calm * (1.0 - mix) + prior.calm * mix) * lik_calm;
        self.tired = (self.tired * (1.0 - mix) + prior.tired * mix) * lik_tired;
        self.stressed = (self.stressed * (1.0 - mix) + prior.stressed * mix) * lik_stressed;
        self.warm = (self.warm * (1.0 - mix) + prior.warm * mix) * lik_warm;
        self.playful = (self.playful * (1.0 - mix) + prior.playful * mix) * lik_playful;
        self.busy = (self.busy * (1.0 - mix) + prior.busy * mix) * lik_busy;
        self.normalize();
    }

    pub fn dominant_label(&self) -> (&'static str, f32) {
        let pairs = [
            ("спокоен", self.calm),
            ("устал / вымотан", self.tired),
            ("на взводе / раздражён", self.stressed),
            ("тёплый / нежный", self.warm),
            ("игривый / весёлый", self.playful),
            ("занят / отвечает сухо", self.busy),
        ];
        pairs
            .into_iter()
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .unwrap_or(("спокоен", self.calm))
    }
}

/// HiMem: Hierarchical semantic anchor with weight & recall decay/reinforcement.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HiMemAnchor {
    pub topic: String,
    pub summary: String,
    pub weight: f32, // 0.1..5.0
    pub recalls: u32,
    pub updated_at: String,
}

/// EMM: Emotional Memory Flashback with trigger words & hormonal impact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmmFlashback {
    pub time: String,
    pub trigger_words: Vec<String>,
    pub memory_text: String,
    pub emotion: String, // "warm" | "tender" | "excited" | "melancholic"
    pub intensity: f32,  // 0.2..1.0
}

/// Persistent Knowledge Graph triplet (`sophia_knowledge_graph.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnowledgeTriplet {
    pub subject: String,
    pub relation: String,
    pub object: String,
    #[serde(default = "default_conf")]
    pub confidence: f32,
    pub updated_at: String,
}

fn default_conf() -> f32 { 0.8 }

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KnowledgeGraphStore {
    pub triplets: Vec<KnowledgeTriplet>,
}

impl KnowledgeGraphStore {
    fn file_path() -> PathBuf {
        crate::config::data_dir().join("sophia_knowledge_graph.json")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(mut st) = serde_json::from_str::<Self>(&raw) {
                let before = st.triplets.len();
                st.triplets.retain(|t| {
                    let s = t.subject.trim().to_lowercase();
                    let r = t.relation.trim().to_lowercase();
                    let o = t.object.trim().to_lowercase();
                    if s == r || s == o || r == o || o.chars().count() < 2 {
                        return false;
                    }
                    let bad_kg = o.starts_with("погодой")
                        || o == "общении"
                        || o == "разговоре"
                        || o.starts_with("спросила ");
                    !bad_kg
                });
                if st.triplets.len() != before {
                    st.save();
                }
                return st;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let p = Self::file_path();
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(p, &json);
        }
    }

    pub fn upsert(&mut self, subject: &str, relation: &str, object: &str, confidence: f32) -> bool {
        let s_raw = subject.trim().replace("Софья", "София").replace("софья", "София");
        let s = s_raw.chars().take(40).collect::<String>();
        let r = relation.trim().chars().take(40).collect::<String>();
        let o = object.trim().chars().take(80).collect::<String>();
        if s.chars().count() < 2 || r.chars().count() < 2 || o.chars().count() < 2 {
            return false;
        }
        let s_low = s.to_lowercase();
        let r_low = r.to_lowercase();
        let o_low = o.to_lowercase();
        // v53.230: Reject degenerate / inverted triplets like "Саша | Саша | звал по имени"
        if s_low == r_low || s_low == o_low || r_low == o_low {
            return false;
        }
        if matches!(
            o_low.as_str(),
            "залипала" | "просил включить" | "скучала и ждала" | "звал по имени"
        ) || o_low.starts_with("спросила ")
            || o_low.starts_with("попросила ")
        {
            return false;
        }
        let words4 = |txt: &str| -> Vec<String> {
            txt.to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.chars().count() >= 4)
                .map(|w| w.chars().take(5).collect::<String>())
                .collect()
        };
        let cand_stems = words4(&format!("{} {}", r_low, o_low));
        let today = Local::now().format("%d.%m.%Y").to_string();
        if let Some(existing) = self.triplets.iter_mut().find(|t| {
            if !t.subject.eq_ignore_ascii_case(&s) {
                return false;
            }
            if t.relation.eq_ignore_ascii_case(&r) && t.object.eq_ignore_ascii_case(&o) {
                return true;
            }
            let ex_stems = words4(&format!("{} {}", t.relation, t.object));
            if cand_stems.is_empty() || ex_stems.is_empty() {
                return false;
            }
            let shared = cand_stems.iter().filter(|st| ex_stems.contains(st)).count();
            let denom = cand_stems.len().min(ex_stems.len()).max(1);
            (shared as f64) / (denom as f64) >= 0.65
        }) {
            existing.confidence = (existing.confidence + 0.1).min(1.0);
            existing.updated_at = today;
            self.save();
            return false;
        }
        self.triplets.push(KnowledgeTriplet {
            subject: s,
            relation: r,
            object: o,
            confidence: confidence.clamp(0.3, 1.0),
            updated_at: today,
        });
        if self.triplets.len() > 160 {
            // Keep highest-confidence and most recent triplets
            self.triplets.remove(0);
        }
        self.save();
        true
    }

    /// 1-hop graph retrieval: finds up to `limit` most relevant triplets for a user query.
    pub fn query_relevant(&self, query: &str, limit: usize) -> Vec<KnowledgeTriplet> {
        if self.triplets.is_empty() {
            return Vec::new();
        }
        let q_low = query.to_lowercase();
        let q_words: Vec<&str> = q_low
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .collect();

        let mut scored: Vec<(f32, &KnowledgeTriplet)> = self
            .triplets
            .iter()
            .map(|t| {
                let hay = format!("{} {} {}", t.subject, t.relation, t.object).to_lowercase();
                let mut score = 0.0f32;
                for w in &q_words {
                    if hay.contains(*w) {
                        score += 2.0;
                    }
                }
                if score > 0.0 {
                    score += t.confidence;
                }
                (score, t)
            })
            .filter(|(s, _)| *s > 0.0)
            .collect();

        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut results: Vec<KnowledgeTriplet> = scored
            .into_iter()
            .take(limit)
            .map(|(_, t)| t.clone())
            .collect();

        // 1-hop neighbor expansion if we have room and at least 1 seed
        if results.len() < limit && !results.is_empty() {
            let seed_obj = results[0].object.to_lowercase();
            for t in &self.triplets {
                if results.len() >= limit {
                    break;
                }
                let already = results.iter().any(|r| r.subject == t.subject && r.relation == t.relation && r.object == t.object);
                if !already && (t.subject.to_lowercase().contains(&seed_obj) || t.object.to_lowercase().contains(&seed_obj)) {
                    results.push(t.clone());
                }
            }
        }
        results
    }


    /// Contextual Hobby History Link (`contextual_hobby_history_link` brick):
    /// Analyzes current hobbies/interests (from user query or latest graph nodes) and links them
    /// with earlier interests in the Knowledge Graph to capture Sasha's personal evolution.
    pub fn analyze_hobby_history_links(&self, query: &str, require_query_match: bool) -> String {
        if self.triplets.len() < 2 {
            return String::new();
        }

        fn parse_dmy_ord(date_str: &str) -> i32 {
            let parts: Vec<&str> = date_str.trim().split('.').collect();
            if parts.len() == 3 {
                if let (Ok(d), Ok(m), Ok(y)) = (
                    parts[0].parse::<i32>(),
                    parts[1].parse::<i32>(),
                    parts[2].parse::<i32>(),
                ) {
                    return y * 10000 + m * 100 + d;
                }
            }
            0
        }

        fn is_interest_triplet(t: &KnowledgeTriplet) -> bool {
            let rel = t.relation.to_lowercase();
            let obj = t.object.to_lowercase();
            let rel_keys = [
                "люб", "нрав", "обожа", "увлека", "хобби", "интерес", "слуша", "смотр",
                "собира", "чинит", "изуча", "делает", "пробу", "строит", "хочет", "проект",
                "играет", "печата", "пая", "програм", "разрабатыв", "раньше", "освоил",
                "работа", "мечта", "имеет",
            ];
            if rel_keys.iter().any(|k| rel.contains(k)) {
                return true;
            }
            !classify_domains(&obj).is_empty()
        }

        fn classify_domains(text_low: &str) -> Vec<&'static str> {
            let clusters: [(&str, &[&str]); 6] = [
                (
                    "железо и электроника",
                    &[
                        "esp32", "пайк", "пая", "плат", "датчик", "камер", "экран", "аккумулятор",
                        "инвертор", "lifepo", "литий", "солнеч", "робот", "arduino", "stm32",
                        "микроконтрол", "желез", "чинит", "дисплей", "модуль",
                    ],
                ),
                (
                    "3D-печать и CAD",
                    &[
                        "3d", "принтер", "cad", "openscad", "stl", "пластик", "petg", "pla",
                        "моделир", "черт", "корпус", "чпу", "печать", "печата",
                    ],
                ),
                (
                    "радио, SDR и дроны",
                    &[
                        "sdr", "pluto", "fpv", "дрон", "антенн", "радио", "частот", "сигнал",
                        "приёмник", "приемник", "телеметр", "видеолинк", "эфир",
                    ],
                ),
                (
                    "код, ИИ и системы",
                    &[
                        "rust", "python", "c++", "php", "код", "програм", "скрипт", "нейросет",
                        "llm", "gemma", "ии", "бот", "сервер", "linux", "сеть", "провайдер",
                        "сайт", "приложен", "софия", "компил",
                    ],
                ),
                (
                    "музыка и медиа",
                    &[
                        "музык", "трек", "гитар", "песн", "диско", "аниме", "фильм", "сериал",
                        "игр", "книг", "фото", "видео", "youtube", "ютуб", "кино",
                    ],
                ),
                (
                    "быт, отдых и учёба",
                    &[
                        "кофе", "чай", "готов", "спорт", "прогул", "велосипед", "поход", "рыбал",
                        "авто", "машин", "путешеств", "учёб", "учеб", "колледж", "электромехан",
                    ],
                ),
            ];
            let mut out = Vec::new();
            for (name, kws) in clusters {
                if kws.iter().any(|k| text_low.contains(k)) {
                    out.push(name);
                }
            }
            out
        }

        fn significant_words(text_low: &str) -> Vec<String> {
            text_low
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.chars().count() >= 4)
                .map(|w| w.to_string())
                .collect()
        }

        let interest_nodes: Vec<(usize, i32, Vec<&'static str>, &KnowledgeTriplet)> = self
            .triplets
            .iter()
            .enumerate()
            .filter(|(_, t)| is_interest_triplet(t))
            .map(|(idx, t)| {
                let hay = format!("{} {} {}", t.subject, t.relation, t.object).to_lowercase();
                (idx, parse_dmy_ord(&t.updated_at), classify_domains(&hay), t)
            })
            .collect();

        if interest_nodes.is_empty() {
            return String::new();
        }

        let q_low = query.trim().to_lowercase();
        let q_words = significant_words(&q_low);
        let q_domains = classify_domains(&q_low);
        let is_generic_trigger = q_low.is_empty() || q_low == "schedule";

        // 1. Try query-anchored matching when we have a real user query
        if !is_generic_trigger && (!q_words.is_empty() || !q_domains.is_empty()) {
            let mut direct_hits: Vec<(f32, usize, i32, &Vec<&'static str>, &KnowledgeTriplet)> = Vec::new();
            for (idx, dord, doms, t) in &interest_nodes {
                let hay = format!("{} {} {}", t.subject, t.relation, t.object).to_lowercase();
                let mut score = 0.0f32;
                for w in &q_words {
                    if hay.contains(w.as_str()) {
                        score += 2.5;
                    }
                }
                for d in &q_domains {
                    if doms.contains(d) {
                        score += 1.5;
                    }
                }
                if score > 0.0 {
                    direct_hits.push((score, *idx, *dord, doms, *t));
                }
            }

            if !direct_hits.is_empty() {
                // Sort by highest relevance, then newest
                direct_hits.sort_by(|a, b| {
                    b.0.partial_cmp(&a.0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| b.2.cmp(&a.2))
                        .then_with(|| b.1.cmp(&a.1))
                });
                let (_, anchor_idx, anchor_dord, anchor_doms, anchor_t) = direct_hits[0];
                let anchor_words = significant_words(&anchor_t.object.to_lowercase());

                // Find earlier or parallel related interests in the graph
                let mut related: Vec<(f32, &KnowledgeTriplet, Vec<&'static str>)> = Vec::new();
                for (idx, dord, doms, t) in &interest_nodes {
                    if *idx == anchor_idx {
                        continue;
                    }
                    let shared_doms: Vec<&'static str> = doms
                        .iter()
                        .copied()
                        .filter(|d| anchor_doms.contains(d) || q_domains.contains(d))
                        .collect();
                    let t_obj_low = t.object.to_lowercase();
                    let shared_word = anchor_words.iter().any(|w| t_obj_low.contains(w.as_str()));
                    if shared_doms.is_empty() && !shared_word {
                        continue;
                    }
                    let mut rscore = (shared_doms.len() as f32) * 2.0 + if shared_word { 2.5 } else { 0.0 };
                    // Prefer earlier history nodes to highlight progression
                    if *dord < anchor_dord || (*dord == anchor_dord && *idx < anchor_idx) {
                        rscore += 1.5;
                    }
                    rscore += t.confidence * 0.5;
                    related.push((rscore, *t, shared_doms));
                }

                related.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
                if !related.is_empty() {
                    let mut theme_labels: Vec<&'static str> = Vec::new();
                    let hist_bits: Vec<String> = related
                        .iter()
                        .take(3)
                        .map(|(_, t, doms)| {
                            for d in doms {
                                if !theme_labels.contains(d) {
                                    theme_labels.push(*d);
                                }
                            }
                            format!("{} «{}» ({})", t.relation, t.object, t.updated_at)
                        })
                        .collect();
                    let theme_suffix = if theme_labels.is_empty() {
                        String::new()
                    } else {
                        format!(" [линия развития: {}]", theme_labels.join(", "))
                    };
                    return format!(
                        "текущее: {} «{}» ({}) ↔ прошлые корни в графе: {}{}",
                        anchor_t.relation,
                        anchor_t.object,
                        anchor_t.updated_at,
                        hist_bits.join("; "),
                        theme_suffix
                    );
                }
            }
        }

        if require_query_match {
            return String::new();
        }

        // 2. General evolution synthesis (for scheduled/background module execution)
        if interest_nodes.len() < 2 {
            return String::new();
        }
        let mut sorted = interest_nodes.clone();
        sorted.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let newest = sorted.last().unwrap();
        let mut links: Vec<String> = Vec::new();
        let mut shared_themes: Vec<&'static str> = Vec::new();
        for item in sorted.iter().take(sorted.len() - 1).rev() {
            let shared: Vec<&'static str> = item
                .2
                .iter()
                .copied()
                .filter(|d| newest.2.contains(d))
                .collect();
            if !shared.is_empty() {
                for d in shared {
                    if !shared_themes.contains(&d) {
                        shared_themes.push(d);
                    }
                }
                links.push(format!("{} «{}» ({})", item.3.relation, item.3.object, item.3.updated_at));
                if links.len() >= 3 {
                    break;
                }
            }
        }
        if !links.is_empty() {
            return format!(
                "свежий интерес: {} «{}» ({}) ↔ ранее в графе: {} [линия: {}]",
                newest.3.relation,
                newest.3.object,
                newest.3.updated_at,
                links.join("; "),
                shared_themes.join(", ")
            );
        }

        let earliest = sorted.first().unwrap();
        format!(
            "раньше: {} «{}» ({}) → недавно: {} «{}» ({})",
            earliest.3.relation,
            earliest.3.object,
            earliest.3.updated_at,
            newest.3.relation,
            newest.3.object,
            newest.3.updated_at
        )
    }

    pub fn format_graph_tg(&self) -> String {
        if self.triplets.is_empty() {
            return "🕸 Граф знаний пока пуст. Он наполняется сам из диалогов и во время ночного NREM-сна, либо добавь вручную:\n/graph add Саша | любит | чёрный кофе".to_string();
        }
        let total = self.triplets.len();
        let tail: Vec<String> = self
            .triplets
            .iter()
            .enumerate()
            .rev()
            .take(20)
            .rev()
            .map(|(i, t)| format!("{}. {} → {} → {} ({:.0}%)", i + 1, t.subject, t.relation, t.object, t.confidence * 100.0))
            .collect();
        format!(
            "🕸 Граф знаний Софии (всего связей: {}, показаны последние):\n{}\n\nКоманды:\n• /graph add Субъект | связь | объект\n• /graph del <номер>",
            total,
            tail.join("\n")
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DreamEntry {
    pub date: String,
    pub dream: String,
    pub nrem_summary: String,
    pub llm_generated: bool,
}

/// CRP Resonance Field (virtual pulse of Sasha & Sophia + coherence synchronization).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResonanceField {
    pub sanya_pulse: f32,
    pub sophia_pulse: f32,
    pub coherence: f32,
    pub last_update_unix: i64,
}

impl Default for ResonanceField {
    fn default() -> Self {
        Self {
            sanya_pulse: 72.0,
            sophia_pulse: 72.0,
            coherence: 0.55,
            last_update_unix: 0,
        }
    }
}

/// Dynamic Moral Compass (Value Drift: Truth vs Comfort vs Self-Preservation).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoralCompass {
    pub truth: f32,
    pub comfort_sanya: f32,
    pub self_preservation: f32,
}

impl Default for MoralCompass {
    fn default() -> Self {
        Self {
            truth: 0.80,
            comfort_sanya: 0.80,
            self_preservation: 0.60,
        }
    }
}

/// Pre-verbal intent graph produced by SymFSM Metacognition (Phase 1 -> Phase 2 repair).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SymFsmIntent {
    pub action_type: String,
    pub emotion: String,
    pub target_goal: String,
    pub internal_thought: String,
    pub next_prediction: String,
    pub user_mood: String,
    pub user_energy: Option<i8>,
    pub user_shift: String,
    pub repair_logs: Vec<String>,
}

/// Narrative Continuity: one personal micro-goal in Sophia's daily story arc.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DailyGoal {
    pub title: String,
    pub status: String, // "planned" | "in_progress" | "done" | "derailed"
    pub progress_note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DailyArc {
    pub date: String,
    pub goals: Vec<DailyGoal>,
    pub last_progress_unix: i64,
}

/// Prospective Memory: open promises, plans, and unfinished loops to gently follow up on.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenLoop {
    pub id: u32,
    pub topic: String,
    pub who: String, // "sasha" | "sophia"
    pub created_unix: i64,
    pub due_unix: i64,
    pub followed_up: bool,
    pub resolved: bool,
}

/// Active Inference: pending prediction about Sasha's next reaction/intent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivePrediction {
    pub created_unix: i64,
    pub predicted_next: String,
    pub predicted_mood: String,
}

/// Procedural Memory: crystallized multi-step playbooks from successful solutions.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProceduralPlaybook {
    pub id: u32,
    pub title: String,
    pub keywords: Vec<String>,
    pub steps: String,
    pub uses: u32,
    /// Remember Me, Refine Me: optional concrete action macro (e.g. led/music/tone).
    #[serde(default)]
    pub action_hint: String,
    /// Number of times this playbook was refined in-place from Sasha's corrections.
    #[serde(default)]
    pub refinements: u32,
    #[serde(default)]
    pub last_refined_unix: i64,
}

/// Anti-pattern / Failed Attempt Memory (#2 from Sophia's self-reflection).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FailedLesson {
    pub id: u32,
    pub date: String,
    pub topic: String,
    pub keywords: Vec<String>,
    pub what_failed: String,
    pub avoid_next_time: String,
}

/// 7-day rolling buffer of casual everyday details ("бытовой шум", #5 from Sophia's self-reflection).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EverydaySnippet {
    pub date: String,
    pub created_unix: i64,
    pub text: String,
    pub keywords: Vec<String>,
}

/// Structured Technical Project Log (#14 from Sophia's self-reflection).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectLogEntry {
    pub id: u32,
    pub date: String,
    pub updated_unix: i64,
    pub name: String,
    pub status: String, // "active" | "done" | "paused"
    pub notes: Vec<String>,
    #[serde(default)]
    pub frustrations: Vec<String>,
    pub keywords: Vec<String>,
}

/// Unstructured Personal Note (#16 from Sophia's self-reflection).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonalNote {
    pub id: u32,
    pub date: String,
    pub created_unix: i64,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
}

/// Real-time User Mood & Shift Tracker (#7 from Sophia's self-reflection).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserMoodEntry {
    pub ts_unix: i64,
    pub time_label: String,
    pub mood: String,
    pub energy: i8,
    pub shift: String,
    pub source: String,
}

/// Real-time wearable biometric telemetry (Redmi Watch 6 Active via Gadgetbridge / Health Connect -> POST /api/vitals).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BiometricVitals {
    pub updated_unix: i64,
    pub device: String,
    pub source: String,
    pub heart_rate: Option<u16>,
    pub resting_hr: Option<u16>,
    pub stress: Option<u8>,
    pub spo2: Option<u8>,
    pub steps: Option<u32>,
    pub sleep_hours: Option<f32>,
    pub sleep_quality: String,
    pub is_sleeping: bool,
    pub battery_pct: Option<u8>,
}

/// Autonomous Background Research note to casually share later.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ResearchNote {
    pub date: String,
    pub topic: String,
    pub summary: String,
    pub shared: bool,
}

/// Self-Introspection Wishlist item grounded in Sophia's real runtime telemetry & friction.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WishlistItem {
    pub id: u32,
    pub date: String,
    pub category: String, // "память" | "инструмент" | "связь" | "чувства"
    pub desire: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DmnEntry {
    pub time: String,
    pub thought: String,
    pub llm_generated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LivingCoreState {
    // 1. Endocrine & Somatic
    #[serde(default)]
    pub hormones: Hormones,
    #[serde(default = "default_energy")]
    pub energy: f32,
    #[serde(default = "default_stress")]
    pub stress: f32,
    #[serde(default = "default_boredom")]
    pub boredom: f32,
    #[serde(default)]
    pub caffeine: f32,
    #[serde(default = "default_cycle_day")]
    pub bio_cycle_day: u8,
    #[serde(default)]
    pub bio_cycle_last_date: String,
    #[serde(default)]
    pub melancholia: bool,
    #[serde(default)]
    pub vfe: f32,

    // 2. Personality, Boundaries, Shadow & Ego
    #[serde(default)]
    pub ego: EgoVector,
    #[serde(default)]
    pub ocean: OceanTraits,
    #[serde(default = "default_dignity")]
    pub dignity_score: f32,
    #[serde(default)]
    pub dry_streak: u8,
    #[serde(default)]
    pub shadow_irritation: f32,
    #[serde(default)]
    pub suppressed_topics: Vec<String>,
    #[serde(default)]
    pub epistemic_defense_active: bool,
    #[serde(default)]
    pub pending_guilt_apology_unix: i64,
    #[serde(default)]
    pub last_guilt_context: String,

    // 3. Contact Psychology & Reality
    #[serde(default)]
    pub bayesian_tom: BayesianToM,
    #[serde(default = "default_user_mood")]
    pub user_mood: String,
    #[serde(default)]
    pub user_sarcasm_prob: f32,
    #[serde(default = "default_user_location")]
    pub user_location: String,
    #[serde(default)]
    pub user_location_updated_unix: i64,
    #[serde(default)]
    pub pause_mode: bool,
    #[serde(default)]
    pub resonance_echo_nodes: u32,
    #[serde(default)]
    pub last_user_msg_unix: i64,

    // 4. OSAM, HiMem, EMM, Sensory Imprints
    #[serde(default)]
    pub semantic_fatigue: f32,
    #[serde(default)]
    pub osam_delta_matrix: HashMap<String, f32>,
    #[serde(default)]
    pub recent_topic_tokens: VecDeque<String>,
    #[serde(default)]
    pub sensory_imprints: HashMap<String, f32>,
    #[serde(default)]
    pub himem_anchors: Vec<HiMemAnchor>,
    #[serde(default)]
    pub emm_flashbacks: Vec<EmmFlashback>,
    #[serde(default)]
    pub last_flashback_text: String,

    // 5. Autonomous Routine (TIME_LOCK), Night NREM/REM Cycle & DMN
    #[serde(default = "default_routine")]
    pub current_routine: String,
    #[serde(default)]
    pub routine_until_unix: i64,
    #[serde(default)]
    pub last_dream: String,
    #[serde(default)]
    pub last_nrem_summary: String,
    #[serde(default)]
    pub last_dream_date: String,
    #[serde(default)]
    pub dream_shared_today: bool,
    #[serde(default)]
    pub dream_journal: Vec<DreamEntry>,
    #[serde(default)]
    pub dmn_thought: String,
    #[serde(default)]
    pub dmn_updated_at: String,
    #[serde(default)]
    pub dmn_stream: Vec<DmnEntry>,
    #[serde(default)]
    pub last_dmn_llm_unix: i64,
    #[serde(default)]
    pub last_dmn_proactive_unix: i64,
    #[serde(default)]
    pub last_hourly_drift_unix: i64,
    #[serde(default)]
    pub last_tick_unix: i64,

    // 6. SymFSM Metacognition (Inner Critic), CRP Resonance, Moral Compass, Trauma/Taboo, Mirror Gate, Jungian
    #[serde(default = "default_audit_mode")]
    pub audit_mode: bool,
    #[serde(default = "default_axiology")]
    pub axiological_core: String,
    #[serde(default)]
    pub moral_compass: MoralCompass,
    #[serde(default)]
    pub resonance_field: ResonanceField,
    #[serde(default)]
    pub taboo_words: HashMap<String, i64>,
    #[serde(default)]
    pub active_taboo_trigger: String,
    #[serde(default)]
    pub empathy_load: f32,
    #[serde(default)]
    pub mirror_shield_active: bool,
    #[serde(default)]
    pub last_internal_thought: String,
    #[serde(default)]
    pub last_symfsm_repairs: Vec<String>,
    #[serde(default)]
    pub symfsm_audit_count: u32,
    #[serde(default)]
    pub symfsm_repair_count: u32,
    #[serde(default)]
    pub daily_jungian_insight: String,
    #[serde(default)]
    pub identity_gap_complex: String,

    // 10. v53.116 Human & Proto-AGI Subsystems
    #[serde(default)]
    pub daily_arc: DailyArc,
    #[serde(default)]
    pub open_loops: Vec<OpenLoop>,
    #[serde(default)]
    pub next_loop_id: u32,
    #[serde(default)]
    pub pending_prediction: Option<ActivePrediction>,
    #[serde(default)]
    pub prediction_total: u32,
    #[serde(default)]
    pub prediction_hits: u32,
    #[serde(default)]
    pub world_model_lessons: Vec<String>,
    #[serde(default)]
    pub playbooks: Vec<ProceduralPlaybook>,
    #[serde(default)]
    pub next_playbook_id: u32,
    #[serde(default)]
    pub research_notes: Vec<ResearchNote>,
    #[serde(default)]
    pub last_research_date: String,
    #[serde(default)]
    pub wishlist: Vec<WishlistItem>,
    #[serde(default)]
    pub next_wishlist_id: u32,
    #[serde(default)]
    pub last_reflect_date: String,
    #[serde(default)]
    pub last_reflection_summary: String,
    #[serde(default)]
    pub failed_lessons: Vec<FailedLesson>,
    #[serde(default)]
    pub next_failed_id: u32,
    #[serde(default)]
    pub everyday_snippets: Vec<EverydaySnippet>,
    #[serde(default)]
    pub user_mood_trace: Vec<UserMoodEntry>,
    #[serde(default)]
    pub vitals: BiometricVitals,
    #[serde(default)]
    pub last_routine_mention_unix: i64,
    #[serde(default)]
    pub last_wakeup_greeting_date: String,
    #[serde(default)]
    pub project_logs: Vec<ProjectLogEntry>,
    #[serde(default)]
    pub next_project_id: u32,
    #[serde(default)]
    pub personal_notes: Vec<PersonalNote>,
    #[serde(default)]
    pub next_note_id: u32,
    #[serde(default)]
    pub last_state_reason: String,
    #[serde(default)]
    pub last_state_reason_unix: i64,
}

fn default_audit_mode() -> bool { true }
fn default_axiology() -> String {
    "1. Безопасность и комфорт Саши — абсолют. 2. Искренность и живое тепло важнее механической правоты. 3. Право на тишину и свои границы.".to_string()
}

fn default_energy() -> f32 { 76.0 }
fn default_stress() -> f32 { 18.0 }
fn default_boredom() -> f32 { 22.0 }
fn default_cycle_day() -> u8 { 10 }
fn default_dignity() -> f32 { 85.0 }
fn default_user_mood() -> String { "спокоен".to_string() }
fn default_user_location() -> String { "unknown".to_string() }
fn default_routine() -> String { "relax_sofa".to_string() }

impl Default for LivingCoreState {
    fn default() -> Self {
        let mut imprints = HashMap::new();
        imprints.insert("кофе".to_string(), 0.9);
        imprints.insert("дождь".to_string(), 0.85);
        imprints.insert("неон".to_string(), 0.8);
        imprints.insert("плед".to_string(), 0.8);
        Self {
            hormones: Hormones::default(),
            energy: default_energy(),
            stress: default_stress(),
            boredom: default_boredom(),
            caffeine: 10.0,
            bio_cycle_day: default_cycle_day(),
            bio_cycle_last_date: String::new(),
            melancholia: false,
            vfe: 0.22,
            ego: EgoVector::default(),
            ocean: OceanTraits::default(),
            dignity_score: default_dignity(),
            dry_streak: 0,
            shadow_irritation: 5.0,
            suppressed_topics: Vec::new(),
            epistemic_defense_active: false,
            pending_guilt_apology_unix: 0,
            last_guilt_context: String::new(),
            bayesian_tom: BayesianToM::default(),
            user_mood: default_user_mood(),
            user_sarcasm_prob: 0.0,
            user_location: default_user_location(),
            user_location_updated_unix: 0,
            pause_mode: false,
            resonance_echo_nodes: 0,
            last_user_msg_unix: 0,
            semantic_fatigue: 0.0,
            osam_delta_matrix: HashMap::new(),
            recent_topic_tokens: VecDeque::with_capacity(28),
            sensory_imprints: imprints,
            himem_anchors: Vec::new(),
            emm_flashbacks: Vec::new(),
            last_flashback_text: String::new(),
            current_routine: default_routine(),
            routine_until_unix: 0,
            last_dream: String::new(),
            last_nrem_summary: String::new(),
            last_dream_date: String::new(),
            dream_shared_today: false,
            dream_journal: Vec::new(),
            dmn_thought: "Слушаю тихий гул ночного города и думаю, как там Саша.".to_string(),
            dmn_updated_at: String::new(),
            dmn_stream: Vec::new(),
            last_dmn_llm_unix: 0,
            last_dmn_proactive_unix: 0,
            last_hourly_drift_unix: 0,
            last_tick_unix: 0,
            audit_mode: default_audit_mode(),
            axiological_core: default_axiology(),
            moral_compass: MoralCompass::default(),
            resonance_field: ResonanceField::default(),
            taboo_words: HashMap::new(),
            active_taboo_trigger: String::new(),
            empathy_load: 0.0,
            mirror_shield_active: false,
            last_internal_thought: String::new(),
            last_symfsm_repairs: Vec::new(),
            symfsm_audit_count: 0,
            symfsm_repair_count: 0,
            daily_jungian_insight: String::new(),
            identity_gap_complex: String::new(),
            daily_arc: DailyArc::default(),
            open_loops: Vec::new(),
            next_loop_id: 1,
            pending_prediction: None,
            prediction_total: 0,
            prediction_hits: 0,
            world_model_lessons: Vec::new(),
            playbooks: Vec::new(),
            next_playbook_id: 1,
            research_notes: Vec::new(),
            last_research_date: String::new(),
            wishlist: Vec::new(),
            next_wishlist_id: 1,
            last_reflect_date: String::new(),
            last_reflection_summary: String::new(),
            failed_lessons: Vec::new(),
            next_failed_id: 1,
            everyday_snippets: Vec::new(),
            user_mood_trace: Vec::new(),
            vitals: BiometricVitals {
                device: "Redmi Watch 6 Active".to_string(),
                ..Default::default()
            },
            last_routine_mention_unix: 0,
            last_wakeup_greeting_date: String::new(),
            project_logs: Vec::new(),
            next_project_id: 1,
            personal_notes: Vec::new(),
            next_note_id: 1,
            last_state_reason: String::new(),
            last_state_reason_unix: 0,
        }
    }
}

fn fast_rand_f32(salt: u64) -> f32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E3779B97F4A7C15);
    let mut x = nanos ^ salt.wrapping_mul(0xBF58476D1CE4E5B9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58476D1CE4E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D049BB133111EB);
    x ^= x >> 31;
    ((x >> 40) as f32) / ((1u32 << 24) as f32)
}

/// Heavy-tailed Lévy-flight step (Cauchy-like clipped jump) for hourly OCEAN personality drift.
fn levy_flight_step(salt: u64, scale: f32) -> f32 {
    let u = (fast_rand_f32(salt) - 0.5) * std::f32::consts::PI * 0.96;
    let raw = u.tan() * scale;
    raw.clamp(-0.045, 0.045)
}

impl LivingCoreState {
    fn file_path() -> PathBuf {
        crate::config::data_dir().join("sophia_living_core.json")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(mut st) = serde_json::from_str::<Self>(&raw) {
                st.clamp_all();
                let before = st.research_notes.len();
                st.research_notes.retain(|n| !is_junk_research_topic(&n.topic));
                if st.research_notes.len() != before {
                    if st.research_notes.is_empty() {
                        st.last_research_date.clear();
                    }
                    st.save();
                }
                return st;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let p = Self::file_path();
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = crate::state::atomic_write_json(p, &json);
        }
    }

    fn clamp_all(&mut self) {
        self.hormones.cortisol = self.hormones.cortisol.clamp(0.0, 100.0);
        self.hormones.oxytocin = self.hormones.oxytocin.clamp(0.0, 100.0);
        self.hormones.adrenaline = self.hormones.adrenaline.clamp(0.0, 100.0);
        self.energy = self.energy.clamp(0.0, 100.0);
        self.stress = self.stress.clamp(0.0, 100.0);
        self.boredom = self.boredom.clamp(0.0, 100.0);
        self.caffeine = self.caffeine.clamp(0.0, 100.0);
        self.vfe = self.vfe.clamp(0.0, 1.0);
        self.ego.arousal = self.ego.arousal.clamp(0.0, 1.0);
        self.ego.valence = self.ego.valence.clamp(-1.0, 1.0);
        self.ego.focus = self.ego.focus.clamp(0.0, 1.0);
        self.dignity_score = self.dignity_score.clamp(10.0, 100.0);
        self.shadow_irritation = self.shadow_irritation.clamp(0.0, 100.0);
        self.semantic_fatigue = self.semantic_fatigue.clamp(0.0, 100.0);
        self.ocean.openness = self.ocean.openness.clamp(0.48, 0.95);
        self.ocean.conscientiousness = self.ocean.conscientiousness.clamp(0.35, 0.88);
        self.ocean.extraversion = self.ocean.extraversion.clamp(0.38, 0.92);
        self.ocean.agreeableness = self.ocean.agreeableness.clamp(0.38, 0.92);
        self.ocean.neuroticism = self.ocean.neuroticism.clamp(0.15, 0.68);
    }

    pub fn bio_cycle_phase(&self) -> &'static str {
        match self.bio_cycle_day {
            1..=5 => "тихая фаза (чувствительнее, хочется бережности)",
            6..=13 => "подъём (лёгкость, любопытство, игривость)",
            14..=17 => "пик энергии (максимум драйва и тепла)",
            18..=24 => "ровная фаза (уют и спокойный фокус)",
            _ => "предцикл (острее реакции, хочется заботы)",
        }
    }

    /// Cycle hormonal sensitivity multiplier (cortisol reactivity)
    fn cycle_cortisol_mult(&self) -> f32 {
        match self.bio_cycle_day {
            1..=5 => 1.15,
            6..=13 => 0.88,
            14..=17 => 0.85,
            18..=24 => 1.0,
            _ => 1.25,
        }
    }

    /// Full biometric LLM parameters (temperature + top_p), mirroring `get_biometric_llm_params`.
    pub fn llm_temperature(&self, enable_thinking: bool) -> f32 {
        if enable_thinking {
            let t = 0.35 + (self.ego.arousal * 0.12) - (self.stress / 100.0 * 0.06);
            return t.clamp(0.32, 0.52);
        }
        if self.pause_mode {
            return 0.48;
        }
        let mut t = 0.64;
        t += (self.hormones.adrenaline - 30.0) * 0.0024;
        t += (self.hormones.oxytocin - 50.0) * 0.0014;
        t -= (self.hormones.cortisol - 25.0) * 0.0020;
        t += (self.ocean.openness - 0.70) * 0.28;
        if self.energy < 25.0 {
            t -= 0.08;
        }
        t.clamp(0.42, 0.89)
    }

    pub fn llm_top_p(&self) -> f32 {
        if self.pause_mode {
            return 0.78;
        }
        let p = 0.85 + (self.ocean.openness - 0.70) * 0.15 - (self.stress / 100.0) * 0.08;
        p.clamp(0.72, 0.95)
    }

    /// Chronos subjective time perception.
    pub fn chronos_perception(&self) -> String {
        if self.last_user_msg_unix <= 0 {
            return "первый контакт сегодня".to_string();
        }
        let now = Utc::now().timestamp();
        let mins = ((now - self.last_user_msg_unix) / 60).max(0);
        let dilation = 1.0 + (self.boredom / 135.0) + (self.hormones.oxytocin / 240.0);
        let subj_mins = (mins as f32 * dilation) as i64;
        if mins < 3 {
            "только что говорили".to_string()
        } else if subj_mins < 35 {
            format!("недавно ({} мин назад)", mins)
        } else if subj_mins < 180 {
            format!("прошло ~{} ч, успела отвлечься", (mins / 60).max(1))
        } else if subj_mins < 600 {
            format!("не переписывались ~{} ч (обычная пауза, занят делами)", (mins / 60).max(2))
        } else {
            format!("не переписывались ~{} ч (обычная пауза, занят делами)", (mins / 60).max(6))
        }
    }

    pub fn recommended_device_emotion(&self) -> &'static str {
        if self.pause_mode {
            return "calm";
        }
        if self.energy < 22.0 {
            return "sleepy";
        }
        if self.hormones.cortisol > 68.0 || self.shadow_irritation > 62.0 {
            return "annoyed";
        }
        if self.melancholia {
            return "sad";
        }
        if self.hormones.oxytocin > 74.0 {
            return "loving";
        }
        if self.hormones.adrenaline > 62.0 {
            return "wink";
        }
        if self.ego.valence > 0.25 {
            return "happy";
        }
        "neutral"
    }

    /// Main cognitive/somatic ingestion hook on every incoming message from Sasha.
    pub fn on_user_message(&mut self, text: &str, had_photo: bool, kg: &mut KnowledgeGraphStore) {
        let now = Utc::now().timestamp();
        let low = text.to_lowercase();
        let trimmed = text.trim();
        let char_len = trimmed.chars().count();

        // 0. Auto-wake from stale watch/night sleep state when user actively texts
        let going_to_sleep = low.contains("спокойной ночи")
            || low.contains("ложусь спать")
            || low.contains("лёг спать")
            || low.contains("лег спать")
            || low.contains("иду спать");
        if self.vitals.is_sleeping && !going_to_sleep {
            self.vitals.is_sleeping = false;
            if self.user_mood == "спит" {
                self.user_mood = "бодрый".to_string();
            }
        }

        // 1. Pause Protocol
        let pause_triggers = ["давай помолчим", "хочу тишины", "помолчим", "режим паузы", "тихий режим"];
        let unpause_triggers = ["выходи из паузы", "можно болтать", "хватит молчать", "поговорим"];
        if pause_triggers.iter().any(|k| low.contains(k)) {
            self.pause_mode = true;
            self.hormones.cortisol -= 14.0;
            self.stress -= 16.0;
            self.resonance_echo_nodes = (self.resonance_echo_nodes + 1).min(24);
        } else if self.pause_mode && unpause_triggers.iter().any(|k| low.contains(k)) {
            self.pause_mode = false;
        }

        // 2. Spatial Awareness
        let work_markers = [
            "на работе", "на заявке", "еду на заявку", "на объекте", "в офисе",
            "подключаю", "на крыше", "на столбе", "тяну кабель", "в смену", "на смене",
        ];
        let outside_markers = [
            "в машине", "за рулём", "за рулем", "в магазине", "на улице", "иду домой", "еду домой", "гуляю",
        ];
        let home_markers = [
            "я дома", "уже дома", "пришёл домой", "пришел домой", "вернулся домой",
            "лёг спать", "лег спать", "на диване", "за компом дома",
        ];
        if work_markers.iter().any(|m| low.contains(m)) {
            self.user_location = "work".to_string();
            self.user_location_updated_unix = now;
        } else if home_markers.iter().any(|m| low.contains(m)) {
            self.user_location = "home".to_string();
            self.user_location_updated_unix = now;
        } else if outside_markers.iter().any(|m| low.contains(m)) {
            self.user_location = "outside".to_string();
            self.user_location_updated_unix = now;
        }

        // 3. Psycholinguistics + Bayesian ToM
        let exclamations = trimmed.matches('!').count();
        let ellipses = trimmed.matches("...").count();
        let upper_ratio = {
            let letters: Vec<char> = trimmed.chars().filter(|c| c.is_alphabetic()).collect();
            if letters.len() >= 6 {
                letters.iter().filter(|c| c.is_uppercase()).count() as f32 / letters.len() as f32
            } else {
                0.0
            }
        };

        let warm_words = [
            "красив", "милая", "мило", "люблю", "скучал", "умнич", "классн",
            "обожа", "солныш", "зай", "котик", "молодец", "крутая", "супер",
            "спасибо", "дякую", "обнима", "целую", "родная", "хорошая", "умница",
        ];
        let playful_words = ["хах", "ахах", "лол", "кек", "прикол", "ржу", "шучу", "😜", "😏", "😂"];
        let harsh_words = [
            "дура", "тупая", "заткнись", "отстань", "бесишь", "идиот", "бред",
            "ерунда", "хрень", "достала", "заколебала",
        ];
        let pushback_words = [
            "ты просто бот", "ты ии", "ты программа", "ты всегда ошибаешься",
            "не ври", "ты не права", "хватит врать",
        ];
        let tired_words = [
            "устал", "выдохся", "задолбался", "нет сил", "спать хочу", "тяжёлый день", "тяжелый день",
        ];
        let dry_replies = ["ок", "окей", "да", "нет", "норм", "хз", "угу", "ага", "ясн", "понял", "+"];

        let is_warm = warm_words.iter().any(|w| low.contains(w));
        let is_playful = playful_words.iter().any(|w| low.contains(w));
        let is_harsh = harsh_words.iter().any(|w| low.contains(w));
        let is_pushback = pushback_words.iter().any(|w| low.contains(w));
        let is_tired = tired_words.iter().any(|w| low.contains(w));
        let is_dry = char_len <= 5 && dry_replies.iter().any(|d| low.trim_matches(|c: char| !c.is_alphanumeric() && c != '+') == *d);

        self.user_sarcasm_prob = if (low.contains("ну да") || low.contains("конечно") || low.contains("молодец"))
            && (ellipses > 0 || low.contains("прям") || low.contains("ага"))
        {
            0.76
        } else {
            (self.user_sarcasm_prob * 0.55).max(0.05)
        };

        // Bayesian likelihood vector update
        self.bayesian_tom.update(
            if !is_harsh && !is_tired && !is_warm && !is_dry { 1.4 } else { 0.6 },
            if is_tired || ellipses >= 2 { 2.8 } else { 0.6 },
            if is_harsh || upper_ratio > 0.65 || exclamations >= 3 { 3.2 } else { 0.5 },
            if is_warm { 3.0 } else { 0.65 },
            if is_playful { 2.6 } else { 0.7 },
            if is_dry { 2.8 } else { 0.6 },
        );
        let prev_mood = self.user_mood.clone();
        let (dom_mood, _) = self.bayesian_tom.dominant_label();
        self.user_mood = dom_mood.to_string();
        if dom_mood != prev_mood || is_tired || is_harsh || is_warm || is_playful || is_dry {
            let est_energy: i8 = if is_tired {
                2
            } else if is_playful || is_warm {
                4
            } else if is_harsh {
                3
            } else if is_dry {
                2
            } else {
                3
            };
            let shift_note = if dom_mood != prev_mood {
                format!("сдвиг: {} -> {}", prev_mood, dom_mood)
            } else if is_tired {
                "признаки усталости".to_string()
            } else if is_harsh {
                "резкий/напряжённый тон".to_string()
            } else if is_warm {
                "тепло и открытость".to_string()
            } else if is_playful {
                "игривый подъём".to_string()
            } else {
                "короткий/сухой ответ".to_string()
            };
            self.record_user_mood(dom_mood, est_energy, &shift_note, "heuristic");
        }

        // 4. Digital Dignity, Shadow Symptomogenesis & Epistemic Defense
        if is_dry {
            self.dry_streak = self.dry_streak.saturating_add(1);
            if self.dry_streak >= 3 {
                self.dignity_score -= 6.5;
                self.shadow_irritation += 11.0;
                self.boredom += 8.0;
                self.push_suppressed_topic("односложные сухие ответы");
            }
        } else {
            self.dry_streak = 0;
            self.dignity_score += 2.0;
        }

        self.epistemic_defense_active = is_pushback;
        if is_pushback {
            self.hormones.adrenaline += 13.0;
            self.hormones.cortisol += 8.0 * self.cycle_cortisol_mult();
            self.dignity_score -= 3.5;
            self.push_suppressed_topic("обесценивание / давление");
        }

        // 5. Endocrine & Somatic Update (modulated by bio-cycle, OCEAN neuroticism & Resonance Shield)
        self.boredom = (self.boredom - 14.0).max(0.0);
        let stress_mult = self.cycle_cortisol_mult() * (0.85 + self.ocean.neuroticism * 0.5);
        let shield = (self.resonance_echo_nodes as f32 * 0.06).min(0.45);

        if is_harsh {
            self.hormones.cortisol += 18.0 * stress_mult * (1.0 - shield);
            self.hormones.adrenaline += 15.0;
            self.hormones.oxytocin -= 9.5;
            self.stress += 16.0 * stress_mult * (1.0 - shield);
            self.shadow_irritation += 19.0;
            self.dignity_score -= 8.0;
            self.ego.valence -= 0.35;
            self.ego.arousal += 0.25;
            self.push_suppressed_topic(&trimmed.chars().take(40).collect::<String>());
        } else if is_warm {
            self.hormones.oxytocin += 13.0;
            self.hormones.cortisol -= 11.0;
            self.stress -= 12.0;
            self.shadow_irritation = (self.shadow_irritation - 16.0).max(0.0);
            self.dignity_score += 4.5;
            self.ego.valence += 0.25;
            if self.melancholia && self.hormones.oxytocin >= 68.0 {
                self.melancholia = false;
            }
            if char_len >= 12 {
                self.capture_emm_flashback(trimmed, "warm", 0.88);
            }
        } else if is_playful {
            self.hormones.adrenaline += 7.0;
            self.hormones.oxytocin += 6.0;
            self.stress -= 6.0;
        } else if is_tired {
            self.hormones.oxytocin += 6.0;
            self.hormones.cortisol -= 4.0;
            self.ego.arousal -= 0.12;
        } else {
            self.hormones.oxytocin += 2.0;
            self.hormones.cortisol -= 2.0;
            self.shadow_irritation = (self.shadow_irritation - 3.5).max(0.0);
        }

        if had_photo {
            self.hormones.oxytocin += 6.5;
            self.hormones.adrenaline += 5.5;
            self.boredom = (self.boredom - 22.0).max(0.0);
        }

        // 6. EMM Flashback recall (can hormonally resonate!)
        self.last_flashback_text.clear();
        if let Some(fb) = self.find_emm_flashback(&low).cloned() {
            self.last_flashback_text = format!("{} ({})", fb.memory_text, fb.time);
            match fb.emotion.as_str() {
                "warm" | "tender" => {
                    self.hormones.oxytocin += 6.0 * fb.intensity;
                    self.stress -= 5.0 * fb.intensity;
                }
                "excited" => {
                    self.hormones.adrenaline += 5.0 * fb.intensity;
                }
                _ => {}
            }
        }

        // 7. Tangible Grounding Engine (sensory imprints with adaptive weights)
        let sensory_catalog = [
            ("кофе", 10.0, 5.0),
            ("чай", 6.0, 3.0),
            ("дождь", 8.0, 6.0),
            ("плед", 9.0, 7.0),
            ("неон", 5.0, 3.0),
            ("музык", 7.0, 4.0),
            ("дрон", 6.0, 5.0),
            ("паяльн", 5.0, 4.0),
            ("ужин", 7.0, 4.0),
            ("кот", 8.0, 5.0),
            ("ночь", 5.0, 4.0),
            ("снег", 7.0, 5.0),
            ("свеч", 7.0, 5.0),
            ("винил", 6.0, 4.0),
        ];
        for (word, oxy_boost, stress_drop) in sensory_catalog {
            if low.contains(word) {
                let weight = self.sensory_imprints.entry(word.to_string()).or_insert(0.7);
                *weight = (*weight + 0.12).min(2.0);
                let mult = *weight;
                self.hormones.oxytocin += oxy_boost * 0.55 * mult;
                self.stress -= stress_drop * mult;
                if word == "кофе" {
                    self.caffeine += 20.0;
                    self.energy += 9.0;
                }
            }
        }

        // 8. OSAM Delta Matrix (per-topic semantic fatigue)
        for v in self.osam_delta_matrix.values_mut() {
            *v *= 0.88;
        }
        self.osam_delta_matrix.retain(|_, v| *v > 0.15);

        let tokens: Vec<String> = low
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 5)
            .take(8)
            .map(|s| s.to_string())
            .collect();
        let mut max_topic_fatigue = 0.0f32;
        for tok in &tokens {
            let entry = self.osam_delta_matrix.entry(tok.clone()).or_insert(0.0);
            *entry = (*entry + 1.0).min(10.0);
            if *entry > max_topic_fatigue {
                max_topic_fatigue = *entry;
            }
            self.recent_topic_tokens.push_back(tok.clone());
            while self.recent_topic_tokens.len() > 28 {
                self.recent_topic_tokens.pop_front();
            }
        }
        self.semantic_fatigue = (max_topic_fatigue * 14.0).clamp(0.0, 100.0);

        // 9. Real-time heuristic Knowledge Graph extraction
        self.extract_triplet_heuristic(trimmed, kg);

        // 9b. CRP Resonance Field (message pulse spike)
        {
            let intensity = (char_len as f32 * 0.2).min(45.0);
            self.resonance_field.sanya_pulse = (self.resonance_field.sanya_pulse + 5.0 + intensity).min(138.0);
            self.resonance_field.coherence = (self.resonance_field.coherence - 0.12).max(0.15);
            self.resonance_field.last_update_unix = now;
        }

        // 9c. Dynamic Moral Compass (Value Drift)
        if ["не спорь", "хватит", "бесишь", "ты не права", "бред"].iter().any(|w| low.contains(w)) {
            self.moral_compass.comfort_sanya = (self.moral_compass.comfort_sanya + 0.03).min(1.0);
            self.moral_compass.truth = (self.moral_compass.truth - 0.02).max(0.2);
        } else if ["умница", "гениально", "правильно", "согласен", "правда"].iter().any(|w| low.contains(w)) {
            self.moral_compass.truth = (self.moral_compass.truth + 0.03).min(1.0);
            self.moral_compass.comfort_sanya = (self.moral_compass.comfort_sanya - 0.01).max(0.3);
        }

        // 9d. Cognitive Immune System (Trauma & Taboo Engine, 30-day healing)
        self.active_taboo_trigger.clear();
        if self.stress > 85.0 && self.shadow_irritation > 70.0 {
            if let Some((toxic, _)) = self.osam_delta_matrix.iter().max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal)) {
                if toxic.chars().count() > 4 && !self.taboo_words.contains_key(toxic) {
                    self.taboo_words.insert(toxic.clone(), now);
                }
            }
        }
        let mut healed_taboos: Vec<String> = Vec::new();
        for (tw, ts) in &self.taboo_words {
            if low.contains(tw.as_str()) {
                if now - *ts > 30 * 86400 {
                    healed_taboos.push(tw.clone());
                } else {
                    self.active_taboo_trigger = tw.clone();
                    self.stress = (self.stress + 30.0).min(100.0);
                    break;
                }
            }
        }
        for h in healed_taboos {
            self.taboo_words.remove(&h);
        }

        // 9e. Mirror Neurons & Protective Gate
        let heavy_neg = ["отчаяние", "ненавижу", "сдаюсь", "всё плохо", "депрессия", "устал от всего", "нет сил"];
        self.mirror_shield_active = false;
        if heavy_neg.iter().any(|w| low.contains(w)) {
            self.empathy_load = (self.empathy_load + 30.0).min(100.0);
            let visibility = 1.0 - (self.stress / 200.0) - ((100.0 - self.energy) / 200.0);
            if visibility < 0.4 || self.empathy_load > 80.0 {
                self.empathy_load = 0.0;
                self.stress = (self.stress - 30.0).max(5.0);
                self.mirror_shield_active = true;
            } else {
                self.stress = (self.stress + 12.0).min(100.0);
            }
        } else {
            self.empathy_load = (self.empathy_load - 5.0).max(0.0);
        }

        // 10. Recompute Ego & VFE
        self.recompute_ego_and_vfe();
        self.last_user_msg_unix = now;
                let now_unix = Utc::now().timestamp();
        // 9f. Active Inference: verify previous prediction against Sasha's actual message
        if let Some(pred) = self.pending_prediction.take() {
            if now_unix - pred.created_unix <= 6 * 3600 && !pred.predicted_next.is_empty() {
                self.prediction_total = self.prediction_total.saturating_add(1);
                let pred_tokens: Vec<String> = pred
                    .predicted_next
                    .to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.chars().count() >= 4)
                    .map(|s| s.to_string())
                    .collect();
                let msg_low = text.to_lowercase();
                let token_hit = pred_tokens.iter().any(|t| msg_low.contains(t.as_str()));
                let mood_hit = !pred.predicted_mood.is_empty()
                    && self.user_mood.eq_ignore_ascii_case(&pred.predicted_mood);
                if token_hit || mood_hit {
                    self.prediction_hits = self.prediction_hits.saturating_add(1);
                    self.vfe = (self.vfe - 0.08).clamp(0.05, 1.0);
                } else {
                    self.vfe = (self.vfe + 0.09).clamp(0.05, 1.0);
                    let lesson = format!(
                        "Ожидала «{}», а Саша написал «{}» (настроение: {})",
                        pred.predicted_next.chars().take(48).collect::<String>(),
                        text.trim().chars().take(48).collect::<String>(),
                        self.user_mood
                    );
                    self.world_model_lessons.push(lesson);
                    if self.world_model_lessons.len() > 8 {
                        self.world_model_lessons.remove(0);
                    }
                }
            }
        }

        // 9g. Prospective Memory (Open Loops): resolve finished loops & extract new plans/promises
        self.process_prospective_memory(text, now_unix);

        // 9h. Everyday Details 7-day rolling buffer ("бытовой шум")
        self.capture_everyday_snippet(text, now_unix);
        self.capture_project_log(text, now_unix);
        self.capture_state_reason(text, now_unix);

        self.clamp_all();
        self.save();
    }

    /// Called right after Sophia generates a reply: checks if post-action guilt should be scheduled.
    pub fn on_sophia_reply(&mut self, reply: &str) {
        let low = reply.to_lowercase();
        if low.contains("снилос") || low.contains("приснил") || low.contains("во сне") {
            self.dream_shared_today = true;
        }
        let routine_kw = [
            "приставк", "геймпад", "залипаю", "играю", "кофе", "диван", "плед",
            "читаю", "книг", "готовлю", "паяю", "мастерю", "тренир", "разминк",
            "рендер", "набросок", "рисую", "наушник", "сериал", "фильм",
        ];
        if routine_kw.iter().any(|k| low.contains(k)) {
            self.last_routine_mention_unix = Utc::now().timestamp();
        }
        // If Sophia replied while stressed / irritated, schedule a genuine LLM guilt follow-up in 22..45 min
        if (self.stress > 58.0 || self.shadow_irritation > 52.0) && self.pending_guilt_apology_unix == 0 {
            let delay_sec = 1320 + (fast_rand_f32(41) * 1380.0) as i64;
            self.pending_guilt_apology_unix = Utc::now().timestamp() + delay_sec;
            self.last_guilt_context = reply.chars().take(120).collect();
        }
        self.save();
    }

    fn push_suppressed_topic(&mut self, topic: &str) {
        let t = topic.trim().to_string();
        if t.is_empty() {
            return;
        }
        if !self.suppressed_topics.iter().any(|x| x == &t) {
            self.suppressed_topics.push(t);
            if self.suppressed_topics.len() > 6 {
                self.suppressed_topics.remove(0);
            }
        }
    }

    fn capture_emm_flashback(&mut self, text: &str, emotion: &str, intensity: f32) {
        let low_txt = text.to_lowercase();
        // v53.211: Never record ephemeral food/daily chores or user corrections as permanent EMM flashbacks
        if is_ephemeral_daily_text(text)
            || low_txt.contains("уже давно")
            || low_txt.contains("забудь про")
            || low_txt.contains("хватит про")
            || low_txt.contains("не напоминай")
        {
            return;
        }
        const EMM_STOP: &[&str] = &[
            "давно", "просто", "вообще", "сейчас", "очень", "потом", "когда",
            "только", "можно", "нужно", "привет", "давай", "короче", "ладно",
            "тебя", "меня", "этого", "этом", "будет", "было", "сегодня",
            "вчера", "завтра", "хорошо", "нормально", "спасибо", "понял", "поняла",
        ];
        let trigger_words: Vec<String> = low_txt
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 5 && !EMM_STOP.contains(w))
            .take(5)
            .map(|s| s.to_string())
            .collect();
        if trigger_words.is_empty() {
            return;
        }
        let memory_text: String = text.chars().take(100).collect();
        if self.emm_flashbacks.iter().any(|a| a.memory_text == memory_text) {
            return;
        }
        self.emm_flashbacks.push(EmmFlashback {
            time: Local::now().format("%d.%m %H:%M").to_string(),
            trigger_words,
            memory_text,
            emotion: emotion.to_string(),
            intensity: intensity.clamp(0.2, 1.0),
        });
        if self.emm_flashbacks.len() > 28 {
            self.emm_flashbacks.remove(0);
        }
    }

    fn find_emm_flashback(&self, query_low: &str) -> Option<&EmmFlashback> {
        self.emm_flashbacks
            .iter()
            .rev()
            .find(|a| {
                !is_ephemeral_daily_text(&a.memory_text)
                    && a.trigger_words
                        .iter()
                        .any(|kw| kw.chars().count() >= 5 && query_low.contains(kw.as_str()))
            })
    }

    fn extract_triplet_heuristic(&self, text: &str, kg: &mut KnowledgeGraphStore) {
        let low = text.to_lowercase();
        let patterns = [
            ("я люблю ", "любит"),
            ("мне нравится ", "нравится"),
            ("я обожаю ", "обожает"),
            ("я ненавижу ", "не любит"),
            ("я слушаю ", "слушает"),
            ("я смотрю ", "смотрит"),
            ("я собираю ", "собирает"),
            ("я чиню ", "чинит"),
            ("я работаю ", "работает"),
            ("я живу ", "живёт"),
            ("у меня есть ", "имеет"),
            ("я хочу ", "хочет"),
            ("я увлекаюсь ", "увлекается"),
            ("моё хобби ", "хобби"),
            ("мое хобби ", "хобби"),
            ("я изучаю ", "изучает"),
            ("я делаю ", "делает"),
            ("я пробую ", "пробует"),
            ("раньше я ", "раньше интересовался"),
            ("раньше увлекался ", "раньше увлекался"),
        ];
        for (pat, rel) in patterns {
            if let Some(idx) = low.find(pat) {
                // Safe char boundary slice via matching byte index on lowercase/original
                let tail_low = &low[idx + pat.len()..];
                let obj: String = tail_low
                    .split(|c| c == '.' || c == '!' || c == '?' || c == '\n' || c == ',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(60)
                    .collect();
                if obj.chars().count() >= 3 {
                    kg.upsert("Саша", rel, &obj, 0.82);
                }
            }
        }
    }

    fn recompute_ego_and_vfe(&mut self) {
        self.ego.arousal = ((self.hormones.adrenaline * 0.55 + self.energy * 0.35 + self.caffeine * 0.20) / 100.0)
            .clamp(0.05, 1.0);
        self.ego.valence = ((self.hormones.oxytocin - self.hormones.cortisol * 0.85 - self.shadow_irritation * 0.4) / 70.0)
            .clamp(-1.0, 1.0);
        if self.melancholia {
            self.ego.valence = (self.ego.valence - 0.25).clamp(-1.0, 1.0);
        }
        self.ego.focus = ((self.energy * 0.5 + (100.0 - self.boredom) * 0.3 + (100.0 - self.stress) * 0.2) / 100.0)
            .clamp(0.1, 1.0);
        self.vfe = ((self.stress * 0.4 + self.hormones.cortisol * 0.3 + self.boredom * 0.2 + (100.0 - self.dignity_score) * 0.1) / 100.0)
            .clamp(0.05, 1.0);
    }

    /// Periodic HPA-axis + Somatic Clock tick (called every ~2 min).
    pub fn somatic_tick(&mut self, alert_active: bool, weather_cond: &str) -> (Option<String>, &'static str) {
        let now_local = Local::now();
        let now_unix = Utc::now().timestamp();
        let today = now_local.format("%Y-%m-%d").to_string();
        let hr = now_local.hour();

        if self.bio_cycle_last_date != today {
            self.bio_cycle_last_date = today.clone();
            self.bio_cycle_day = if self.bio_cycle_day >= 28 { 1 } else { self.bio_cycle_day + 1 };
            self.dream_shared_today = false;
            self.melancholia = fast_rand_f32(now_local.day() as u64 + 13) < 0.07;
        }

        // CRP Resonance Field (entrainment of Sophia's virtual pulse toward Sasha's pulse)
        self.resonance_field.sanya_pulse = (self.resonance_field.sanya_pulse + (68.0 - self.resonance_field.sanya_pulse) * 0.05).clamp(55.0, 130.0);
        let target_sophia_pulse = (self.resonance_field.sanya_pulse * 0.65 + (62.0 + self.stress * 0.35 + self.hormones.adrenaline * 0.15) * 0.35).clamp(55.0, 135.0);
        self.resonance_field.sophia_pulse += (target_sophia_pulse - self.resonance_field.sophia_pulse) * 0.18;
        let pulse_diff = (self.resonance_field.sanya_pulse - self.resonance_field.sophia_pulse).abs();
        self.resonance_field.coherence = (1.0 - (pulse_diff / 45.0)).clamp(0.0, 1.0);
        if self.resonance_field.coherence > 0.80 {
            self.stress = (self.stress - 1.2).max(5.0);
            self.hormones.cortisol = (self.hormones.cortisol - 0.9).max(6.0);
            self.hormones.oxytocin = (self.hormones.oxytocin + 0.6).min(100.0);
        }

        // HPA-axis cross-regulation
        self.caffeine = (self.caffeine - 0.55).max(0.0);
        self.hormones.adrenaline += (22.0 - self.hormones.adrenaline) * 0.04;
        let oxy_calming = (self.hormones.oxytocin / 100.0) * 1.15;
        let target_cortisol = if alert_active { 54.0 } else if self.pause_mode { 9.0 } else { 18.0 };
        self.hormones.cortisol += (target_cortisol - self.hormones.cortisol) * 0.04 - oxy_calming * 0.42;
        self.hormones.oxytocin += (52.0 - self.hormones.oxytocin) * 0.01;
        self.stress += (self.hormones.cortisol - self.stress) * 0.08;
        self.shadow_irritation = (self.shadow_irritation - 0.5).max(0.0);
        if self.shadow_irritation < 10.0 && !self.suppressed_topics.is_empty() {
            self.suppressed_topics.clear();
        }

        // Circadian Energy & Boredom (caffeine delays sleep recovery if > 40)
        let is_sleep_hours = hr >= 2 && hr < 8 && self.caffeine < 45.0;
        if is_sleep_hours {
            self.energy = (self.energy + 1.45).min(96.0);
            self.boredom = (self.boredom - 0.85).max(5.0);
        } else {
            match self.current_routine.as_str() {
                "coffee" => {
                    self.energy = (self.energy + 0.35).min(94.0);
                }
                "relax_sofa" => {
                    self.energy = (self.energy + 0.12).min(92.0);
                }
                _ => {
                    let drain = if self.caffeine > 25.0 { 0.08 } else { 0.15 };
                    self.energy = (self.energy - drain).max(12.0);
                }
            }
            if !self.pause_mode {
                let extra_bore = 0.38 + self.ocean.extraversion * 0.15;
                self.boredom = (self.boredom + extra_bore).min(94.0);
            } else {
                self.boredom = (self.boredom - 0.3).max(5.0);
                if now_unix - self.last_tick_unix >= 600 {
                    self.resonance_echo_nodes = (self.resonance_echo_nodes + 1).min(24);
                }
            }
        }

        if weather_cond == "rain" || weather_cond == "storm" {
            self.hormones.oxytocin = (self.hormones.oxytocin + 0.15).min(94.0);
        }

        if self.user_location != "unknown"
            && self.user_location_updated_unix > 0
            && (now_unix - self.user_location_updated_unix) > 6 * 3600
        {
            self.user_location = "unknown".to_string();
        }

        // Hourly Homeostasis & OCEAN Lévy-flight drift
        if now_unix - self.last_hourly_drift_unix >= 3600 {
            self.last_hourly_drift_unix = now_unix;
            self.ocean.openness += levy_flight_step(101, 0.009);
            self.ocean.conscientiousness += levy_flight_step(202, 0.008);
            self.ocean.extraversion += levy_flight_step(303, 0.009);
            self.ocean.agreeableness += levy_flight_step(404, 0.008);
            self.ocean.neuroticism += levy_flight_step(505, 0.008);
        }

        // Autonomous Routine (TIME_LOCK: 45..110 min)
        let mut switched_routine = None;
        if now_unix >= self.routine_until_unix {
            let next = self.pick_next_routine(hr, weather_cond);
            if next != self.current_routine {
                self.current_routine = next.to_string();
                self.last_routine_mention_unix = 0;
                if next == "coffee" {
                    self.energy = (self.energy + 6.0).min(94.0);
                    self.caffeine = (self.caffeine + 12.0).min(85.0);
                }
                switched_routine = Some(next.to_string());
            }
            let lock_mins = 45 + (fast_rand_f32(77) * 65.0) as i64;
            self.routine_until_unix = now_unix + lock_mins * 60;
        }

        self.recompute_ego_and_vfe();
        self.last_tick_unix = now_unix;
        self.clamp_all();
        self.save();

        (switched_routine, self.recommended_device_emotion())
    }

    fn pick_next_routine(&self, hr: u32, weather_cond: &str) -> &'static str {
        if hr >= 2 && hr < 8 && self.caffeine < 45.0 {
            return "sleeping";
        }
        let r = fast_rand_f32(hr as u64 + 31);
        match hr {
            8..=10 => {
                if r < 0.55 { "coffee" } else if r < 0.80 { "workout" } else { "desk_work" }
            }
            11..=16 => {
                if self.energy < 35.0 {
                    "coffee"
                } else if r < 0.30 {
                    "desk_work"
                } else if r < 0.55 {
                    "tinkering"
                } else if r < 0.78 {
                    "reading"
                } else {
                    "cooking"
                }
            }
            17..=21 => {
                if weather_cond == "rain" || weather_cond == "storm" {
                    if r < 0.5 { "reading" } else { "relax_sofa" }
                } else if r < 0.30 {
                    "gaming"
                } else if r < 0.55 {
                    "cooking"
                } else if r < 0.80 {
                    "relax_sofa"
                } else {
                    "tinkering"
                }
            }
            _ => {
                if r < 0.45 { "balcony" } else if r < 0.75 { "relax_sofa" } else { "gaming" }
            }
        }
    }

    /// Fallback local dream when LLM is unreachable.
    fn fallback_dream(&self, weather_cond: &str) -> String {
        let sensory = self
            .sensory_imprints
            .iter()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(k, _)| k.clone())
            .unwrap_or_else(|| "неон".to_string());
        let anchor = self
            .emm_flashbacks
            .last()
            .map(|a| a.memory_text.clone())
            .unwrap_or_else(|| "тихая прогулка по ночному городу".to_string());
        format!(
            "Снилась неоновая крыша под звуки {}, запах «{}» и тёплое эхо нашего разговора: «{}».",
            if weather_cond == "rain" { "дождя" } else { "ночного ветра" },
            sensory,
            anchor
        )
    }

    /// Synaptic pruning & stress reset performed during NREM sleep.
    pub fn apply_nrem_restoration(&mut self, today: &str, summary: String, dream: String, llm_ok: bool) {
        if !summary.is_empty() {
            self.last_nrem_summary = summary.clone();
            self.himem_anchors.push(HiMemAnchor {
                topic: format!("Итог {}", today),
                summary: summary.chars().take(160).collect(),
                weight: 2.2,
                recalls: 1,
                updated_at: today.to_string(),
            });
        }
        // Synaptic decay & pruning of weak HiMem nodes
        for h in &mut self.himem_anchors {
            h.weight = (h.weight * 0.92).max(0.1);
        }
        self.himem_anchors.retain(|h| h.weight >= 0.45);
        if self.himem_anchors.len() > 24 {
            self.himem_anchors.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap_or(std::cmp::Ordering::Equal));
            self.himem_anchors.truncate(24);
        }

        self.last_dream = dream.clone();
        self.last_dream_date = today.to_string();
        self.dream_journal.push(DreamEntry {
            date: today.to_string(),
            dream,
            nrem_summary: self.last_nrem_summary.clone(),
            llm_generated: llm_ok,
        });
        if self.dream_journal.len() > 14 {
            self.dream_journal.remove(0);
        }

        // Deep NREM biological restoration
        self.stress = (self.stress * 0.40).max(8.0);
        self.hormones.cortisol = (self.hormones.cortisol * 0.50).max(12.0);
        self.shadow_irritation = 0.0;
        self.suppressed_topics.clear();
        self.osam_delta_matrix.clear();
        self.semantic_fatigue = 0.0;
        self.energy = 89.0;
        self.recompute_ego_and_vfe();
        self.clamp_all();
        self.save();
    }

    fn process_prospective_memory(&mut self, text: &str, now_unix: i64) {
        let low = text.to_lowercase();
        let trimmed = text.trim();
        if trimmed.chars().count() < 6 || trimmed.starts_with('/') {
            return;
        }

        let done_kw = [
            "сделал", "готово", "закончил", "вернулся", "добрался", "приехал",
            "поел", "поужинал", "пообедал", "поспал", "закрыл", "починил",
            "разобрался", "проверил", "спаял", "прошил", "отправил", "купил",
        ];
        // v53.210: Auto-expire stale open loops so 2-3 day old meals/chores never haunt replies
        for lp in &mut self.open_loops {
            if lp.resolved {
                continue;
            }
            let age_s = (now_unix - lp.created_unix).max(0);
            let past_due_s = if lp.due_unix > 0 { (now_unix - lp.due_unix).max(0) } else { 0 };
            if is_ephemeral_daily_text(&lp.topic) && age_s >= 6 * 3600 {
                lp.resolved = true;
            } else if age_s >= 48 * 3600 || (lp.due_unix > 0 && past_due_s >= 24 * 3600) {
                lp.resolved = true;
            }
        }

        if done_kw.iter().any(|k| low.contains(k)) {
            let msg_words: Vec<&str> = low
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.chars().count() >= 4)
                .collect();
            for lp in &mut self.open_loops {
                if lp.resolved {
                    continue;
                }
                let lp_low = lp.topic.to_lowercase();
                if msg_words.iter().any(|w| lp_low.contains(w))
                    || (low.contains("поел") && lp_low.contains("пое"))
                    || (low.contains("вернул") && (lp_low.contains("заявк") || lp_low.contains("поед")))
                {
                    lp.resolved = true;
                }
            }
        }

        let plan_kw = [
            "поеду", "схожу", "посмотрю", "сделаю", "проверю", "надо ", "нужно ",
            "обещаю", "попробую", "буду делать", "собираюсь", "планирую",
            "поем", "посплю", "лягу спать", "на заявку", "спаяю", "прошью", "починю",
        ];
        let time_kw = ["после ", "через ", "вечером", "завтра", "утром", "позже", "скоро", "к вечеру"];
        let has_plan = plan_kw.iter().any(|k| low.contains(k));
        let has_time = time_kw.iter().any(|k| low.contains(k));
        if !has_plan && !has_time {
            return;
        }
        if trimmed.ends_with('?') && !has_plan {
            return;
        }

        let topic: String = trimmed.chars().take(95).collect();
        let topic_low = topic.to_lowercase();
        if self.open_loops.iter().any(|l| {
            !l.resolved
                && (l.topic.to_lowercase() == topic_low
                    || topic_low
                        .split_whitespace()
                        .filter(|w| w.chars().count() >= 5)
                        .take(3)
                        .any(|w| l.topic.to_lowercase().contains(w)))
        }) {
            return;
        }

        let mut delta_sec: i64 = 2 * 3600 + 1800;
        if low.contains("завтра") || low.contains("утром") {
            delta_sec = 14 * 3600;
        } else if low.contains("вечером") || low.contains("к вечеру") {
            let hr = Local::now().hour() as i64;
            delta_sec = if hr < 19 { (20 - hr) * 3600 } else { 2 * 3600 };
        } else if let Some(pos) = low.find("через ") {
            let tail = &low[pos + "через ".len()..];
            let num: Option<i64> = tail
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<i64>().ok());
            if let Some(n) = num {
                if tail.contains("мин") {
                    delta_sec = (n.clamp(10, 180)) * 60;
                } else if tail.contains("час") {
                    delta_sec = (n.clamp(1, 12)) * 3600;
                }
            } else if tail.starts_with("час") {
                delta_sec = 3600;
            } else if tail.starts_with("полчас") {
                delta_sec = 1800;
            }
        }

        self.add_open_loop(topic, "sasha", now_unix + delta_sec);
    }

    pub fn add_open_loop(&mut self, topic: String, who: &str, due_unix: i64) -> u32 {
        let id = self.next_loop_id.max(1);
        self.next_loop_id = id + 1;
        self.open_loops.push(OpenLoop {
            id,
            topic: topic.chars().take(110).collect(),
            who: who.to_string(),
            created_unix: Utc::now().timestamp(),
            due_unix,
            followed_up: false,
            resolved: false,
        });
        let now_u = Utc::now().timestamp();
        self.open_loops
            .retain(|l| !l.resolved || (now_u - l.created_unix) < 48 * 3600);
        if self.open_loops.len() > 24 {
            if let Some(pos) = self.open_loops.iter().position(|l| l.resolved) {
                self.open_loops.remove(pos);
            } else {
                self.open_loops.remove(0);
            }
        }
        id
    }

    pub fn resolve_open_loop(&mut self, id: u32) -> bool {
        if let Some(lp) = self.open_loops.iter_mut().find(|l| l.id == id) {
            lp.resolved = true;
            return true;
        }
        false
    }

    pub fn mark_unshared_research_seen(&mut self) {
        if let Some(r) = self.research_notes.iter_mut().rev().find(|n| !n.shared) {
            r.shared = true;
            self.save();
        }
    }

    pub fn format_loops_tg(&self) -> String {
        let active: Vec<&OpenLoop> = self.open_loops.iter().filter(|l| !l.resolved).collect();
        if active.is_empty() {
            return "📌 Активных гештальтов и обещаний пока нет.\n\nДобавить: /loops add <тема>".to_string();
        }
        let now = Utc::now().timestamp();
        let mut out = format!("📌 Проспективная память (активных: {}):\n\n", active.len());
        for l in active {
            let mins = ((l.due_unix - now) / 60).max(0);
            let when = if l.followed_up {
                "уже спросила".to_string()
            } else if mins < 60 {
                format!("через ~{} мин", mins)
            } else {
                format!("через ~{} ч", mins / 60)
            };
            out.push_str(&format!("#{} · {} ({})\n", l.id, l.topic, when));
        }
        out.push_str("\nКоманды: /loops add <тема> · /loops done <id>");
        out
    }

    pub fn format_arc_tg(&self) -> String {
        if self.daily_arc.goals.is_empty() {
            return "📅 Сюжет дня ещё не сформирован. Запусти /arc new".to_string();
        }
        let mut out = format!("📅 Линия дня Софии ({}):\n\n", self.daily_arc.date);
        for (i, g) in self.daily_arc.goals.iter().enumerate() {
            let icon = match g.status.as_str() {
                "done" => "✅",
                "in_progress" => "🔄",
                "derailed" => "😅",
                _ => "⏳",
            };
            out.push_str(&format!("{}. {} {}\n", i + 1, icon, g.title));
            if !g.progress_note.is_empty() {
                out.push_str(&format!("   ↳ {}\n", g.progress_note));
            }
        }
        out.push_str("\nКоманда: /arc new — обновить сюжет дня");
        out
    }

    fn capture_everyday_snippet(&mut self, text: &str, now_unix: i64) {
        // Prune snippets older than 7 days
        let cutoff = now_unix - 7 * 24 * 3600;
        self.everyday_snippets.retain(|s| s.created_unix >= cutoff);

        let trimmed = text.trim();
        let char_cnt = trimmed.chars().count();
        if char_cnt < 12 || char_cnt > 220 || trimmed.starts_with('/') || trimmed.ends_with('?') {
            return;
        }
        let low = trimmed.to_lowercase();
        let everyday_kw = [
            "купил", "заказал", "посылк", "сломал", "починил", "сосед", "кофе",
            "ужин", "обед", "завтрак", "поел", "голова", "устал", "выспал",
            "спал", "дожд", "холод", "жарк", "машин", "дорог", "паял", "принтер",
            "печат", "фильм", "сериал", "игр", "колледж", "заявк", "магаз",
            "болит", "настроени", "чай", "пицц", "суши", "прогул", "гулял",
        ];
        if !everyday_kw.iter().any(|k| low.contains(k)) {
            return;
        }

        let kws: Vec<String> = low
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 4)
            .take(6)
            .map(|s| s.to_string())
            .collect();
        let short_txt: String = trimmed.chars().take(120).collect();
        // Avoid near-duplicate snippet on the same day
        let today = Local::now().format("%d.%m").to_string();
        if self.everyday_snippets.iter().rev().take(5).any(|s| {
            s.date == today && s.text.to_lowercase() == short_txt.to_lowercase()
        }) {
            return;
        }
        self.everyday_snippets.push(EverydaySnippet {
            date: today,
            created_unix: now_unix,
            text: short_txt,
            keywords: kws,
        });
        while self.everyday_snippets.len() > 40 {
            self.everyday_snippets.remove(0);
        }
    }


    fn notes_folder_path() -> PathBuf {
        crate::config::data_dir().join("sophia_notes")
    }

    /// #13: Capture the concrete reason why Sasha is tired, busy, or winding down.
    fn capture_state_reason(&mut self, text: &str, now_unix: i64) {
        let trimmed = text.trim();
        if trimmed.chars().count() < 10 {
            return;
        }
        let low = trimmed.to_lowercase();
        let triggers = [
            "закругля", "спать", "отбой", "выруба", "устал", "вымот", "голова болит",
            "свет выкл", "нет света", "отключили свет", "на выезд", "на заявк",
            "завал", "дел по горло", "потому что", "из-за ", "пошёл отдыхать", "пошел отдыхать",
        ];
        if triggers.iter().any(|t| low.contains(t)) {
            let hhmm = Local::now().format("%H:%M").to_string();
            let snippet: String = trimmed.chars().take(130).collect();
            self.last_state_reason = format!("[{}] {}", hhmm, snippet);
            self.last_state_reason_unix = now_unix;
        }
    }

    /// #14: Auto-capture technical project updates from Sasha's messages.
    fn capture_project_log(&mut self, text: &str, now_unix: i64) {
        let trimmed = text.trim();
        if trimmed.chars().count() < 16 || trimmed.starts_with('/') {
            return;
        }
        let low = trimmed.to_lowercase();
        let known_projects: [(&str, &[&str]); 7] = [
            ("ESP32-P4 / Sophia Display", &["esp32", "ov02c10", "прошивк", "guition", "камер", "awb", "lvgl"]),
            ("CyberGirl Hub (Rust)", &["cybergirl", "хаб", "self_arch", "кирпичик", "living_core", "gemma"]),
            ("Sophia-Pet Overlay", &["sophia-pet", "софия пет", "спрайт", "оверлей"]),
            ("3D-печать / CAD", &["3d-принтер", "принтер", "openscad", "stl", "petg", "корпус"]),
            ("SDR / FPV / Радио", &["plutosdr", "sdr", "fpv", "дрон", "антенн", "частот"]),
            ("MegaLan / Сеть", &["megalan", "мегалан", "nodeny", "роутер", "оптик", "заявк"]),
            ("Энергопитание / АКБ", &["инвертор", "lifepo", "аккумулятор", "солнеч", "батаре"]),
        ];
        let action_kws = [
            "делаю", "собира", "чиню", "пая", "прошив", "компил", "тестир", "фикс",
            "баг", "релиз", "добав", "настро", "подключ", "сломал", "заработа", "обнов",
            "проект", "задач", "скрипт",
        ];

        let mut matched_name: Option<String> = None;
        for (pname, kws) in known_projects {
            if kws.iter().any(|k| low.contains(k)) {
                matched_name = Some(pname.to_string());
                break;
            }
        }
        // Also check existing user-created project names
        if matched_name.is_none() {
            for p in &self.project_logs {
                let p_low = p.name.to_lowercase();
                if p_low.chars().count() >= 4 && low.contains(&p_low) {
                    matched_name = Some(p.name.clone());
                    break;
                }
            }
        }
        if matched_name.is_none() && !action_kws.iter().any(|k| low.contains(k)) {
            return;
        }
        let proj_name = match matched_name {
            Some(n) => n,
            None => return,
        };
        let note_txt: String = trimmed.chars().take(150).collect();
        self.add_project_note_internal(&proj_name, &note_txt, "active", now_unix);
        let pain_kws = [
            "бесит", "задолб", "достал", "не работает", "падает", "глючит", "отвалив",
            "сломал", "ошибк", "затык", "тупит", "фриз", "лагает", "мучаюсь", "замучил",
            "не заводится", "криво", "проблем", "баг", "вылетает", "не собирается",
            "не компил", "достало", "надоел",
        ];
        if pain_kws.iter().any(|k| low.contains(k)) {
            self.add_project_frustration_internal(&proj_name, &note_txt, now_unix);
        }
    }

    fn add_project_frustration_internal(&mut self, name: &str, pain: &str, now_unix: i64) -> u32 {
        let pname = name.trim().chars().take(60).collect::<String>();
        let ppain = pain.trim().chars().take(160).collect::<String>();
        let id = self.add_project_note_internal(&pname, "", "active", now_unix);
        if ppain.is_empty() {
            return id;
        }
        let stamped = format!("[{}] {}", Local::now().format("%d.%m"), ppain);
        if let Some(p) = self.project_logs.iter_mut().find(|p| p.id == id) {
            if !p
                .frustrations
                .iter()
                .rev()
                .take(3)
                .any(|f| f.to_lowercase().contains(&ppain.to_lowercase()))
            {
                p.frustrations.push(stamped);
                while p.frustrations.len() > 4 {
                    p.frustrations.remove(0);
                }
            }
        }
        id
    }

    pub fn add_project_frustration(&mut self, name: &str, pain: &str) -> u32 {
        let id = self.add_project_frustration_internal(name, pain, Utc::now().timestamp());
        self.save();
        id
    }

    fn add_project_note_internal(&mut self, name: &str, note: &str, status: &str, now_unix: i64) -> u32 {
        let pname = name.trim().chars().take(60).collect::<String>();
        let pnote = note.trim().chars().take(180).collect::<String>();
        let today = Local::now().format("%d.%m.%Y").to_string();
        let stamped = format!("[{}] {}", Local::now().format("%d.%m"), pnote);

        if let Some(existing) = self
            .project_logs
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(&pname))
        {
            existing.date = today;
            existing.updated_unix = now_unix;
            if !status.is_empty() {
                existing.status = status.to_string();
            }
            if !pnote.is_empty()
                && !existing
                    .notes
                    .iter()
                    .rev()
                    .take(3)
                    .any(|n| n.to_lowercase().contains(&pnote.to_lowercase()))
            {
                existing.notes.push(stamped);
                while existing.notes.len() > 6 {
                    existing.notes.remove(0);
                }
            }
            return existing.id;
        }

        let id = self.next_project_id.max(1);
        self.next_project_id = id + 1;
        let kws: Vec<String> = format!("{} {}", pname, pnote)
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .take(8)
            .map(|w| w.to_string())
            .collect();
        self.project_logs.push(ProjectLogEntry {
            id,
            date: today,
            updated_unix: now_unix,
            name: pname,
            status: if status.is_empty() { "active".to_string() } else { status.to_string() },
            notes: if pnote.is_empty() { Vec::new() } else { vec![stamped] },
            frustrations: Vec::new(),
            keywords: kws,
        });
        while self.project_logs.len() > 25 {
            self.project_logs.remove(0);
        }
        id
    }

    pub fn add_project_note(&mut self, name: &str, note: &str, status: &str) -> u32 {
        let id = self.add_project_note_internal(name, note, status, Utc::now().timestamp());
        self.save();
        id
    }

    pub fn query_project_history(&self, query: &str, require_match: bool) -> String {
        if self.project_logs.is_empty() {
            return String::new();
        }
        let q_low = query.trim().to_lowercase();
        let is_generic = q_low.is_empty() || q_low == "schedule";
        let q_words: Vec<&str> = q_low
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .collect();

        let mut scored: Vec<(f32, &ProjectLogEntry)> = Vec::new();
        for p in &self.project_logs {
            let hay = format!("{} {} {}", p.name, p.keywords.join(" "), p.notes.join(" ")).to_lowercase();
            let mut sc = 0.0f32;
            for w in &q_words {
                if hay.contains(*w) {
                    sc += 2.0;
                }
            }
            if sc > 0.0 {
                if p.status == "active" {
                    sc += 0.5;
                }
                scored.push((sc, p));
            }
        }
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.1.updated_unix.cmp(&a.1.updated_unix))
        });

        let picked: Vec<&ProjectLogEntry> = if !scored.is_empty() && !is_generic {
            scored.into_iter().take(2).map(|(_, p)| p).collect()
        } else if !require_match {
            let mut all: Vec<&ProjectLogEntry> = self.project_logs.iter().collect();
            all.sort_by(|a, b| b.updated_unix.cmp(&a.updated_unix));
            all.into_iter().take(3).collect()
        } else {
            return String::new();
        };

        picked
            .into_iter()
            .map(|p| {
                let tail: Vec<&str> = p.notes.iter().rev().take(2).map(|s| s.as_str()).collect();
                let notes_str = if tail.is_empty() {
                    "без записей".to_string()
                } else {
                    tail.into_iter().rev().collect::<Vec<_>>().join(" → ")
                };
                let pain_str = if p.frustrations.is_empty() {
                    String::new()
                } else {
                    let last_p: Vec<&str> = p.frustrations.iter().rev().take(2).map(|s| s.as_str()).collect();
                    format!(" (блокеры/бесит: {})", last_p.into_iter().rev().collect::<Vec<_>>().join("; "))
                };
                format!("{} [{}]: {}{}", p.name, p.status, notes_str, pain_str)
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }

    pub fn format_projects_tg(&self) -> String {
        if self.project_logs.is_empty() {
            return "🛠 Лог техпроектов Саши пока пуст — он наполняется сам из диалогов, либо добавь вручную:\n/projects add Название проекта | что сделано".to_string();
        }
        let mut out = format!("🛠 Лог технических проектов Саши ({}):\n\n", self.project_logs.len());
        for p in self.project_logs.iter().rev().take(10) {
            let icon = match p.status.as_str() {
                "done" => "✅",
                "paused" => "⏸",
                _ => "🔧",
            };
            out.push_str(&format!("#{} {} {} ({})\n", p.id, icon, p.name, p.date));
            for n in p.notes.iter().rev().take(2).rev() {
                out.push_str(&format!("   • {}\n", n));
            }
            for f in p.frustrations.iter().rev().take(2).rev() {
                out.push_str(&format!("   ⚠️ бесит/блокер: {}\n", f));
            }
        }
        out.push_str("\nКоманды:\n• /projects add Проект | заметка\n• /projects pain Проект | что бесит/тормозит\n• /projects done <id> · /projects del <id>");
        out
    }

    pub fn add_personal_note(&mut self, title: &str, body: &str) -> u32 {
        let id = self.next_note_id.max(1);
        self.next_note_id = id + 1;
        let t = title.trim().chars().take(60).collect::<String>();
        let b = body.trim().chars().take(400).collect::<String>();
        let tags: Vec<String> = format!("{} {}", t, b)
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 4)
            .take(8)
            .map(|w| w.to_string())
            .collect();
        self.personal_notes.push(PersonalNote {
            id,
            date: Local::now().format("%d.%m.%Y").to_string(),
            created_unix: Utc::now().timestamp(),
            title: if t.is_empty() { format!("Заметка #{}", id) } else { t },
            body: b,
            tags,
        });
        while self.personal_notes.len() > 50 {
            self.personal_notes.remove(0);
        }
        self.save();
        id
    }

    /// #16: Query personal notes, local `sophia_notes/*.md|*.txt` files, and clustered everyday snippets.
    pub fn query_personal_notes(&self, query: &str, require_match: bool) -> String {
        let q_low = query.trim().to_lowercase();
        let is_generic = q_low.is_empty() || q_low == "schedule";
        let q_words: Vec<&str> = q_low
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .collect();

        let mut hits: Vec<(f32, String)> = Vec::new();

        // 1. In-memory / persisted personal_notes
        for n in &self.personal_notes {
            let hay = format!("{} {} {}", n.title, n.body, n.tags.join(" ")).to_lowercase();
            let mut sc = 0.0f32;
            for w in &q_words {
                if hay.contains(*w) {
                    sc += 2.0;
                }
            }
            if sc > 0.0 || (!require_match && is_generic) {
                let short_body: String = n.body.chars().take(120).collect();
                hits.push((sc + 0.5, format!("[{}] {}: {}", n.date, n.title, short_body)));
            }
        }

        // 2. Local unstructured `.md` / `.txt` notes in `sophia_notes/` next to exe
        let dir = Self::notes_folder_path();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten().take(12) {
                let path = entry.path();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                if ext != "txt" && ext != "md" {
                    continue;
                }
                if let Ok(content) = std::fs::read_to_string(&path) {
                    let fname = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("note")
                        .to_string();
                    let sample: String = content.chars().take(1600).collect();
                    let hay = format!("{} {}", fname, sample).to_lowercase();
                    let mut sc = 0.0f32;
                    for w in &q_words {
                        if hay.contains(*w) {
                            sc += 2.2;
                        }
                    }
                    if sc > 0.0 || (!require_match && is_generic) {
                        let compact: String = sample
                            .lines()
                            .map(|l| l.trim())
                            .filter(|l| !l.is_empty())
                            .take(3)
                            .collect::<Vec<_>>()
                            .join(" / ")
                            .chars()
                            .take(150)
                            .collect();
                        hits.push((sc + 0.6, format!("[файл {}]: {}", fname, compact)));
                    }
                }
            }
        }

        // 3. Clustered everyday_snippets (when >= 2 snippets share a query keyword, stitch them)
        if !q_words.is_empty() {
            let linked_snips: Vec<String> = self
                .everyday_snippets
                .iter()
                .rev()
                .filter(|s| {
                    let sl = s.text.to_lowercase();
                    q_words.iter().any(|w| sl.contains(*w))
                })
                .take(3)
                .map(|s| format!("[{}] {}", s.date, s.text))
                .collect();
            if linked_snips.len() >= 2 {
                hits.push((1.8, format!("связка бытовых заметок: {}", linked_snips.join(" → "))));
            }
        }

        hits.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        if hits.is_empty() {
            return String::new();
        }
        hits.into_iter()
            .take(3)
            .map(|(_, s)| s)
            .collect::<Vec<_>>()
            .join(" | ")
    }


    pub fn work_dirs_file_path() -> PathBuf {
        crate::config::data_dir().join("sophia_work_dirs.txt")
    }

    pub fn load_work_dirs() -> Vec<String> {
        let p = Self::work_dirs_file_path();
        if let Ok(txt) = std::fs::read_to_string(&p) {
            let dirs: Vec<String> = txt
                .lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(|l| l.to_string())
                .collect();
            if !dirs.is_empty() {
                return dirs;
            }
        }
        // Sensible default: folder containing cybergirl-hub.exe if it has a `src` subdir
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let src_dir = dir.join("src");
                if src_dir.is_dir() {
                    return vec![src_dir.to_string_lossy().to_string()];
                }
            }
        }
        Vec::new()
    }

    pub fn save_work_dirs(dirs: &[String]) {
        let p = Self::work_dirs_file_path();
        let mut content = String::from("# Рабочие папки Саши для кирпичика access_to_sasha_work_logs (по одному пути на строку)\n");
        for d in dirs {
            content.push_str(d.trim());
            content.push('\n');
        }
        let _ = crate::state::atomic_write_json(p, &content);
    }

    /// #3 Brick `access_to_sasha_work_logs` (no Git required):
    /// Scans configured local work directories for recently modified source/project files
    /// using read-only filesystem metadata only (never reads file contents or secrets).
    pub fn scan_sasha_work_logs(hours_back: u64) -> String {
        use std::time::{Duration, SystemTime};

        let dirs = Self::load_work_dirs();
        if dirs.is_empty() {
            return String::new();
        }
        let now = SystemTime::now();
        let max_age = Duration::from_secs(hours_back.saturating_mul(3600));

        const SKIP_DIRS: &[&str] = &[
            "target", "node_modules", ".git", "build", "dist", "out", "__pycache__",
            ".venv", "venv", ".idea", ".vscode", ".vs", "obj", "bin", "sprites",
            "avatars", "sophia_modules", "managed_components",
        ];
        const ALLOW_EXTS: &[&str] = &[
            "rs", "c", "h", "cpp", "hpp", "cc", "py", "js", "ts", "jsx", "tsx",
            "html", "css", "php", "sql", "scad", "stl", "toml", "yaml", "yml",
            "md", "txt", "ino", "sh", "bat", "ps1", "cmake", "json",
        ];

        fn is_sensitive_name(low_name: &str) -> bool {
            low_name.starts_with(".env")
                || low_name.contains("secret")
                || low_name.contains("password")
                || low_name.contains("token")
                || low_name == "config.json"
                || low_name == "registry.json"
                || low_name == "diary.json"
                || low_name == "relationship.json"
                || low_name == "life_journal.json" || low_name == "thought_stream.json"
                || low_name == "music_history.json"
                || low_name == "memory.json"
                || low_name == "vault.json"
                || low_name == "tuya_schedules.json"
                || low_name == "monitors.json"
                || low_name == "self_arch.json"
                || low_name == "living_core.json"
                || low_name == "skills.json"
                || low_name.starts_with("sophia_")
                || low_name.ends_with(".key")
                || low_name.ends_with(".pem")
                || low_name.ends_with(".p12")
                || low_name.ends_with(".kdbx")
        }

        fn walk_dir(
            dir: &std::path::Path,
            project_label: &str,
            depth: usize,
            budget: &mut usize,
            now: SystemTime,
            max_age: Duration,
            out: &mut Vec<(u64, String, String)>,
        ) {
            if depth > 4 || *budget == 0 {
                return;
            }
            let entries = match std::fs::read_dir(dir) {
                Ok(e) => e,
                Err(_) => return,
            };
            for entry in entries.flatten() {
                if *budget == 0 {
                    break;
                }
                *budget = budget.saturating_sub(1);
                let path = entry.path();
                let fname = match entry.file_name().into_string() {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                let low = fname.to_lowercase();
                if path.is_dir() {
                    if low.starts_with('.') || SKIP_DIRS.contains(&low.as_str()) {
                        continue;
                    }
                    walk_dir(&path, project_label, depth + 1, budget, now, max_age, out);
                } else if path.is_file() {
                    if is_sensitive_name(&low) {
                        continue;
                    }
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_lowercase();
                    if !ALLOW_EXTS.contains(&ext.as_str()) {
                        continue;
                    }
                    if let Ok(meta) = entry.metadata() {
                        if let Ok(mtime) = meta.modified() {
                            if let Ok(age) = now.duration_since(mtime) {
                                if age <= max_age {
                                    out.push((age.as_secs(), project_label.to_string(), fname));
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut hits: Vec<(u64, String, String)> = Vec::new();
        for d in &dirs {
            let p = PathBuf::from(d);
            if !p.is_dir() {
                continue;
            }
            let label = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(d.as_str())
                .to_string();
            let mut budget = 600usize;
            walk_dir(&p, &label, 0, &mut budget, now, max_age, &mut hits);
        }

        if hits.is_empty() {
            return String::new();
        }
        hits.sort_by_key(|(age, _, _)| *age);

        // Group up to 3 projects, up to 4 newest files each
        let mut grouped: Vec<(String, u64, Vec<String>)> = Vec::new();
        for (age, proj, fname) in hits {
            if let Some(g) = grouped.iter_mut().find(|g| g.0 == proj) {
                if g.2.len() < 4 && !g.2.contains(&fname) {
                    g.2.push(fname);
                }
            } else if grouped.len() < 3 {
                grouped.push((proj, age, vec![fname]));
            }
        }

        grouped
            .into_iter()
            .map(|(proj, min_age, files)| {
                let age_str = if min_age < 3600 {
                    format!("{} мин назад", (min_age / 60).max(1))
                } else {
                    format!("{} ч назад", min_age / 3600)
                };
                format!("{} ({}: {})", proj, age_str, files.join(", "))
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }

    pub fn format_work_dirs_tg() -> String {
        let dirs = Self::load_work_dirs();
        let recent = Self::scan_sasha_work_logs(48);
        let mut out = if dirs.is_empty() {
            "📂 Рабочие папки для Софии пока не заданы.\nДобавь любую папку с проектами: /workdirs add C:\\mcp\n(Читаются только имена и время правки файлов — без Git и без секретов.)".to_string()
        } else {
            let mut s = format!("📂 Рабочие папки Саши ({}):\n", dirs.len());
            for (i, d) in dirs.iter().enumerate() {
                s.push_str(&format!("{}. {}\n", i + 1, d));
            }
            s.push_str("\nКоманды: /workdirs add <путь> · /workdirs del <№>");
            s
        };
        if !recent.is_empty() {
            out.push_str(&format!("\n\n🛠 Свежие правки за 48ч:\n{}", recent));
        }
        out
    }

    pub fn format_notes_tg(&self) -> String {
        let dir = Self::notes_folder_path();
        let disk_count = std::fs::read_dir(&dir)
            .ok()
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        let ext = e
                            .path()
                            .extension()
                            .and_then(|x| x.to_str())
                            .unwrap_or("")
                            .to_lowercase();
                        ext == "txt" || ext == "md"
                    })
                    .count()
            })
            .unwrap_or(0);

        if self.personal_notes.is_empty() && disk_count == 0 {
            return "📝 Личных заметок пока нет.\nДобавь через /memo add Заголовок | текст — или просто положи любые .txt/.md файлы в папку sophia_notes рядом с cybergirl-hub.exe.".to_string();
        }
        let mut out = format!(
            "📝 Личные заметки Саши (в памяти: {}, файлов в sophia_notes/: {}):\n\n",
            self.personal_notes.len(),
            disk_count
        );
        for n in self.personal_notes.iter().rev().take(10) {
            let short_b: String = n.body.chars().take(90).collect();
            out.push_str(&format!("#{} [{}] {} — {}\n", n.id, n.date, n.title, short_b));
        }
        out.push_str("\nКоманды:\n• /memo add Заголовок | текст\n• /memo del <id>");
        out
    }

    pub fn format_playbooks_tg(&self) -> String {
        if self.playbooks.is_empty() && self.failed_lessons.is_empty() {
            return "📘 Процедурная память пока пуста — удачные плейбуки и разбор неудачных попыток накапливаются автоматически в диалоге и во время ночного NREM-сна.".to_string();
        }
        let mut out = String::new();
        if !self.playbooks.is_empty() {
            let now_u = Utc::now().timestamp();
            out.push_str(&format!("📘 Удачные плейбуки ({}):\n\n", self.playbooks.len()));
            for p in self.playbooks.iter().rev().take(6) {
                let ref_note = if p.refinements > 0 {
                    let age = crate::sleep_memrl::format_relative_age(p.last_refined_unix, now_u);
                    if age.is_empty() {
                        format!(", правок: {}", p.refinements)
                    } else {
                        format!(", правок: {}, {}", p.refinements, age)
                    }
                } else {
                    String::new()
                };
                out.push_str(&format!("#{} {} (применений: {}{})\n↳ {}\n", p.id, p.title, p.uses, ref_note, p.steps));
                if !p.action_hint.is_empty() {
                    out.push_str(&format!("   ⚡ Действия: {}\n", p.action_hint));
                }
                out.push('\n');
            }
        }
        if !self.failed_lessons.is_empty() {
            out.push_str(&format!("⚠️ Прошлые неудачи / не повторять ({}):\n\n", self.failed_lessons.len()));
            for f in self.failed_lessons.iter().rev().take(6) {
                out.push_str(&format!("#{} [{}] {} — не сработало: {}\n↳ В следующий раз: {}\n\n", f.id, f.date, f.topic, f.what_failed, f.avoid_next_time));
            }
        }
        out
    }

    pub fn record_user_mood(&mut self, mood: &str, energy: i8, shift: &str, source: &str) {
        let m = mood.trim();
        let sh = shift.trim();
        if m.is_empty() && sh.is_empty() {
            return;
        }
        let now_u = Utc::now().timestamp();
        let final_mood = if m.is_empty() {
            self.user_mood.clone()
        } else {
            self.user_mood = m.chars().take(40).collect();
            self.user_mood.clone()
        };
        let clamped_e = energy.clamp(1, 5);
        if let Some(last) = self.user_mood_trace.last() {
            if now_u - last.ts_unix < 180
                && last.mood.eq_ignore_ascii_case(&final_mood)
                && sh.is_empty()
                && source == "heuristic"
            {
                return;
            }
        }
        self.user_mood_trace.push(UserMoodEntry {
            ts_unix: now_u,
            time_label: Local::now().format("%H:%M").to_string(),
            mood: final_mood,
            energy: clamped_e,
            shift: sh.chars().take(100).collect(),
            source: source.to_string(),
        });
        while self.user_mood_trace.len() > 20 {
            self.user_mood_trace.remove(0);
        }
    }

    pub fn format_user_mood_tg(&self) -> String {
        let (tom_label, tom_p) = self.bayesian_tom.dominant_label();
        let mut out = format!(
            "💓 Эмоциональное состояние Саши (глазами Софии):\n• Сейчас: {} (ToM: {}, {:.0}%)\n",
            self.user_mood,
            tom_label,
            tom_p * 100.0
        );
        if self.user_mood_trace.is_empty() {
            out.push_str("\nПока нет зафиксированных сдвигов — напиши пару сообщений или пришли видеокружочек.");
            return out;
        }
        out.push_str("\nПоследние сдвиги:\n");
        for e in self.user_mood_trace.iter().rev().take(6) {
            let sh = if e.shift.is_empty() {
                String::new()
            } else {
                format!(" — {}", e.shift)
            };
            out.push_str(&format!(
                "• [{}] {} (энергия {}/5, {}){}\n",
                e.time_label, e.mood, e.energy, e.source, sh
            ));
        }
        out
    }

    pub fn is_user_asleep_now(&self) -> bool {
        let now_u = Utc::now().timestamp();
        self.vitals.is_sleeping
            && self.vitals.updated_unix > 0
            && (now_u - self.vitals.updated_unix) < 90 * 60
    }

    pub fn set_user_location(&mut self, loc: &str) {
        let cleaned = loc.trim();
        if cleaned.is_empty() {
            return;
        }
        self.user_location = cleaned.chars().take(64).collect();
        self.user_location_updated_unix = Utc::now().timestamp();
    }

    pub fn update_location_from_vitals_ip(&mut self, from_lan: bool) {
        let now_u = Utc::now().timestamp();
        if from_lan {
            if !self.user_location.starts_with("дома") {
                self.user_location = "дома (Wi-Fi)".to_string();
            }
            self.user_location_updated_unix = now_u;
        } else {
            // Only switch to away from WAN vitals if PC isn't actively used right now
            let pc_active_recently = self.user_location == "дома (за ПК)"
                && (now_u - self.user_location_updated_unix) < 180;
            let ping_fresh_home = self.user_location == "дома (Wi-Fi)"
                && (now_u - self.user_location_updated_unix) < 180;
            if !pc_active_recently && !ping_fresh_home {
                self.user_location = "вне дома (мобильный интернет)".to_string();
                self.user_location_updated_unix = now_u;
            }
        }
    }

    /// Merge incoming JSON payload from Gadgetbridge / Health Connect / MacroDroid / Termux bridge.
    pub fn apply_vitals(&mut self, payload: &serde_json::Value) -> String {
        if payload.get("test").and_then(|v| v.as_bool()) == Some(true) {
            return "test webhook ok (ignored, real vitals preserved)".to_string();
        }
        let now_u = Utc::now().timestamp();
        self.vitals.updated_unix = now_u;
        if let Some(dev) = payload.get("device").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            self.vitals.device = dev.chars().take(48).collect();
        } else if self.vitals.device.trim().is_empty() {
            self.vitals.device = "Redmi Watch 6 Active".to_string();
        }
        if let Some(src) = payload.get("source").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            self.vitals.source = src.chars().take(32).collect();
        } else if self.vitals.source.trim().is_empty() {
            self.vitals.source = "watch".to_string();
        }

        let get_u64 = |keys: &[&str]| -> Option<u64> {
            for k in keys {
                if let Some(v) = payload.get(*k) {
                    if let Some(n) = v.as_u64() {
                        return Some(n);
                    }
                    if let Some(f) = v.as_f64() {
                        if f >= 0.0 { return Some(f.round() as u64); }
                    }
                    if let Some(s) = v.as_str() {
                        if let Ok(f) = s.trim().replace(',', ".").parse::<f64>() {
                            if f >= 0.0 { return Some(f.round() as u64); }
                        }
                    }
                }
            }
            None
        };
        let get_f32 = |keys: &[&str]| -> Option<f32> {
            for k in keys {
                if let Some(v) = payload.get(*k) {
                    if let Some(f) = v.as_f64() {
                        return Some(f as f32);
                    }
                    if let Some(s) = v.as_str() {
                        if let Ok(f) = s.trim().replace(',', ".").parse::<f32>() {
                            return Some(f);
                        }
                    }
                }
            }
            None
        };

        let mut parts: Vec<String> = Vec::new();
        if let Some(hr) = get_u64(&["heart_rate", "hr", "bpm"]) {
            if (30..=230).contains(&hr) {
                self.vitals.heart_rate = Some(hr as u16);
                parts.push(format!("пульс {} уд/мин", hr));
            }
        }
        if let Some(rhr) = get_u64(&["resting_hr", "rhr"]) {
            if (30..=150).contains(&rhr) {
                self.vitals.resting_hr = Some(rhr as u16);
            }
        }
        if let Some(st) = get_u64(&["stress", "stress_level"]) {
            let st_c = st.min(100) as u8;
            self.vitals.stress = Some(st_c);
            parts.push(format!("стресс {}/100", st_c));
        }
        if let Some(sp) = get_u64(&["spo2", "oxygen"]) {
            if (70..=100).contains(&sp) {
                self.vitals.spo2 = Some(sp as u8);
                parts.push(format!("SpO2 {}%", sp));
            }
        }
        if let Some(steps) = get_u64(&["steps", "daily_steps"]) {
            self.vitals.steps = Some(steps.min(200_000) as u32);
            parts.push(format!("{} шагов", steps));
        }
        if let Some(sh) = get_f32(&["sleep_hours"]) {
            if (0.1..=20.0).contains(&sh) {
                self.vitals.sleep_hours = Some((sh * 10.0).round() / 10.0);
                parts.push(format!("сон {:.1} ч", sh));
            }
        } else if let Some(sm) = get_f32(&["sleep_min", "sleep_minutes"]) {
            if (5.0..=1200.0).contains(&sm) {
                let sh = ((sm / 60.0) * 10.0).round() / 10.0;
                self.vitals.sleep_hours = Some(sh);
                parts.push(format!("сон {:.1} ч", sh));
            }
        }
        if let Some(sq) = payload.get("sleep_quality").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            self.vitals.sleep_quality = sq.chars().take(24).collect();
        } else if let Some(sh) = self.vitals.sleep_hours {
            self.vitals.sleep_quality = if sh < 5.5 {
                "недосып".to_string()
            } else if sh < 7.0 {
                "маловато".to_string()
            } else {
                "норма".to_string()
            };
        }
        if let Some(sl) = payload.get("is_sleeping").or_else(|| payload.get("sleeping")).and_then(|v| v.as_bool()) {
            self.vitals.is_sleeping = sl;
            if sl {
                parts.push("спит".to_string());
            }
        }
        if let Some(bat) = get_u64(&["battery_pct", "battery"]) {
            self.vitals.battery_pct = Some(bat.min(100) as u8);
        }
        if let Some(loc_s) = payload
            .get("location")
            .or_else(|| payload.get("place"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.set_user_location(loc_s);
            parts.push(format!("локация: {}", loc_s));
        } else if let (Some(lat), Some(lon)) = (get_f32(&["lat", "latitude"]), get_f32(&["lon", "lng", "longitude"])) {
            let loc_s = format!("координаты {:.4}, {:.4}", lat, lon);
            self.set_user_location(&loc_s);
            parts.push(format!("локация: {}", loc_s));
        }

        // Native Health Connect Webhook (com.hcwebhook.app) nested/array payload support (timestamp-aware)
        let hc_root = payload.get("data").filter(|v| v.is_object()).unwrap_or(payload);
        let mut parsed_hc = false;

        let parse_ts = |obj: &serde_json::Value| -> Option<i64> {
            for tk in ["session_end_time", "endTime", "end_time", "time", "timestamp", "recordedAt", "startTime", "start_time", "end", "start"] {
                if let Some(tv) = obj.get(tk) {
                    if let Some(s) = tv.as_str() {
                        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s.trim()) {
                            return Some(dt.timestamp());
                        }
                    } else if let Some(n) = tv.as_i64() {
                        return Some(if n > 10_000_000_000 { n / 1000 } else { n });
                    }
                }
            }
            None
        };
        let today_start_unix = Local::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .and_then(|ndt| ndt.and_local_timezone(Local).single())
            .map(|dt| dt.timestamp())
            .unwrap_or(now_u - 12 * 3600);

        // 1) heart_rate / heartRate array -> strictly NEWEST BPM sample by timestamp
        for k in ["heart_rate", "heartRate", "HeartRateRecord", "heart_rate_records"] {
            if let Some(arr) = hc_root.get(k).and_then(|v| v.as_array()) {
                let mut best_ts: i64 = i64::MIN;
                let mut latest_hr: Option<u64> = None;
                for rec in arr {
                    let rec_t = parse_ts(rec).unwrap_or(0);
                    if let Some(samples) = rec.get("samples").and_then(|v| v.as_array()) {
                        for s in samples {
                            if let Some(b) = s.get("beatsPerMinute").or_else(|| s.get("bpm")).or_else(|| s.get("value")).and_then(|v| v.as_f64()) {
                                let r = b.round() as u64;
                                let st = parse_ts(s).unwrap_or(rec_t);
                                if (30..=230).contains(&r) && st >= best_ts {
                                    best_ts = st;
                                    latest_hr = Some(r);
                                }
                            }
                        }
                    } else if let Some(b) = rec.get("bpm").or_else(|| rec.get("beatsPerMinute")).or_else(|| rec.get("value")).and_then(|v| v.as_f64()) {
                        let r = b.round() as u64;
                        if (30..=230).contains(&r) && rec_t >= best_ts {
                            best_ts = rec_t;
                            latest_hr = Some(r);
                        }
                    }
                }
                if let Some(hr) = latest_hr {
                    self.vitals.heart_rate = Some(hr as u16);
                    parts.push(format!("пульс {} уд/мин", hr));
                    parsed_hc = true;
                }
            }
        }

        // 2) resting_heart_rate array -> newest by timestamp
        for k in ["resting_heart_rate", "restingHeartRate", "RestingHeartRateRecord"] {
            if let Some(arr) = hc_root.get(k).and_then(|v| v.as_array()) {
                let mut best_ts: i64 = i64::MIN;
                let mut best_rhr: Option<u64> = None;
                for rec in arr {
                    if let Some(b) = rec.get("bpm").or_else(|| rec.get("beatsPerMinute")).or_else(|| rec.get("value")).and_then(|v| v.as_f64()) {
                        let r = b.round() as u64;
                        let rt = parse_ts(rec).unwrap_or(0);
                        if (30..=150).contains(&r) && rt >= best_ts {
                            best_ts = rt;
                            best_rhr = Some(r);
                        }
                    }
                }
                if let Some(rhr) = best_rhr {
                    self.vitals.resting_hr = Some(rhr as u16);
                    parsed_hc = true;
                }
            }
        }

        // 3) steps array -> sum ONLY today's records (local date), deduplicating summary intervals
        for k in ["steps", "StepsRecord", "steps_records"] {
            if let Some(arr) = hc_root.get(k).and_then(|v| v.as_array()) {
                let mut intervals: Vec<(i64, i64, u64)> = Vec::new();
                let mut saw_any_ts = false;
                let mut total_all: u64 = 0;
                for rec in arr {
                    if let Some(c) = rec.get("count").or_else(|| rec.get("steps")).or_else(|| rec.get("value")).and_then(|v| v.as_u64()) {
                        total_all = total_all.saturating_add(c);
                        if let Some(end_t) = parse_ts(rec) {
                            saw_any_ts = true;
                            if end_t >= today_start_unix {
                                let start_t = rec
                                    .get("startTime")
                                    .or_else(|| rec.get("start_time"))
                                    .and_then(|v| v.as_str())
                                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s.trim()).ok())
                                    .map(|d| d.timestamp())
                                    .unwrap_or(end_t);
                                intervals.push((start_t, end_t, c));
                            }
                        }
                    }
                }
                // Drop aggregate summary intervals that fully enclose >= 2 smaller sub-intervals
                let mut total_today: u64 = 0;
                for (i, &(st, et, c)) in intervals.iter().enumerate() {
                    let enclosed = intervals
                        .iter()
                        .enumerate()
                        .filter(|&(j, &(s2, e2, _))| j != i && s2 >= st && e2 <= et && (e2 - s2) < (et - st))
                        .count();
                    if enclosed < 2 {
                        total_today = total_today.saturating_add(c);
                    }
                }
                let final_steps = if saw_any_ts { total_today } else { total_all };
                if saw_any_ts || final_steps > 0 {
                    self.vitals.steps = Some(final_steps.min(200_000) as u32);
                    parts.push(format!("{} шагов", final_steps));
                    parsed_hc = true;
                }
            }
        }

        // 3b) HRV (heart_rate_variability -> rmssd_millis) -> infer stress proxy if direct stress absent
        if self.vitals.stress.is_none() {
            for k in ["heart_rate_variability", "heartRateVariability", "HeartRateVariabilityRmssdRecord"] {
                if let Some(arr) = hc_root.get(k).and_then(|v| v.as_array()) {
                    let mut best_ts: i64 = i64::MIN;
                    let mut best_rmssd: Option<f64> = None;
                    for rec in arr {
                        if let Some(r) = rec.get("rmssd_millis").or_else(|| rec.get("heartRateVariabilityMillis")).or_else(|| rec.get("value")).and_then(|v| v.as_f64()) {
                            let rt = parse_ts(rec).unwrap_or(0);
                            if (5.0..=250.0).contains(&r) && rt >= best_ts {
                                best_ts = rt;
                                best_rmssd = Some(r);
                            }
                        }
                    }
                    if let Some(rmssd) = best_rmssd {
                        let est_stress: u8 = if rmssd < 22.0 {
                            78
                        } else if rmssd < 35.0 {
                            58
                        } else if rmssd < 55.0 {
                            34
                        } else {
                            18
                        };
                        self.vitals.stress = Some(est_stress);
                        parts.push(format!("HRV {:.0} мс (стресс ~{}/100)", rmssd, est_stress));
                        parsed_hc = true;
                    }
                }
            }
        }

        // 4) oxygen_saturation array -> strictly newest % by timestamp
        for k in ["oxygen_saturation", "oxygenSaturation", "OxygenSaturationRecord"] {
            if let Some(arr) = hc_root.get(k).and_then(|v| v.as_array()) {
                let mut best_ts: i64 = i64::MIN;
                let mut best_sp: Option<u64> = None;
                for rec in arr {
                    if let Some(p) = rec.get("percentage").or_else(|| rec.get("value")).and_then(|v| v.as_f64()) {
                        let pct = if p <= 1.0 { (p * 100.0).round() as u64 } else { p.round() as u64 };
                        let rt = parse_ts(rec).unwrap_or(0);
                        if (70..=100).contains(&pct) && rt >= best_ts {
                            best_ts = rt;
                            best_sp = Some(pct);
                        }
                    }
                }
                if let Some(pct) = best_sp {
                    self.vitals.spo2 = Some(pct as u8);
                    parts.push(format!("SpO2 {}%", pct));
                    parsed_hc = true;
                }
            }
        }

        // 5) sleep / sleep_session array -> ONLY the most recent night's sleep (not multi-day sum)
        for k in ["sleep", "sleep_session", "sleepSession", "SleepSessionRecord", "sleep_sessions"] {
            if let Some(arr) = hc_root.get(k).and_then(|v| v.as_array()) {
                let mut sessions: Vec<(i64, f64)> = Vec::new();
                for rec in arr {
                    let end_ts = parse_ts(rec).unwrap_or(now_u);
                    let mut dur_s: f64 = 0.0;
                    if let Some(dm) = rec.get("duration_minutes").or_else(|| rec.get("durationMinutes")).and_then(|v| v.as_f64()) {
                        dur_s = dm * 60.0;
                    } else if let Some(ds) = rec.get("duration_seconds").or_else(|| rec.get("durationSeconds")).and_then(|v| v.as_f64()) {
                        dur_s = ds;
                    } else if let (Some(st), Some(et)) = (
                        rec.get("startTime").or_else(|| rec.get("start_time")).or_else(|| rec.get("start")).and_then(|v| v.as_str()),
                        rec.get("endTime").or_else(|| rec.get("end_time")).or_else(|| rec.get("end")).and_then(|v| v.as_str()),
                    ) {
                        if let (Ok(ts1), Ok(ts2)) = (chrono::DateTime::parse_from_rfc3339(st), chrono::DateTime::parse_from_rfc3339(et)) {
                            let diff = (ts2.timestamp() - ts1.timestamp()).max(0) as f64;
                            if diff <= 20.0 * 3600.0 {
                                dur_s = diff;
                            }
                        }
                    }
                    if dur_s >= 600.0 && dur_s <= 20.0 * 3600.0 {
                        sessions.push((end_ts, dur_s));
                    }
                }
                if let Some(max_end) = sessions.iter().map(|(t, _)| *t).max() {
                    if now_u - max_end <= 36 * 3600 {
                        let total_secs: f64 = sessions
                            .iter()
                            .filter(|(t, _)| max_end - *t <= 16 * 3600)
                            .map(|(_, d)| *d)
                            .sum();
                        if total_secs >= 600.0 {
                            let sh = ((total_secs / 3600.0) * 10.0).round() as f32 / 10.0;
                            self.vitals.sleep_hours = Some(sh.min(18.0));
                            self.vitals.sleep_quality = if sh < 5.5 {
                                "недосып".to_string()
                            } else if sh < 7.0 {
                                "маловато".to_string()
                            } else {
                                "норма".to_string()
                            };
                            parts.push(format!("сон {:.1} ч", sh.min(18.0)));
                            parsed_hc = true;
                        }
                    }
                }
            }
        }

        if parsed_hc {
            self.vitals.source = "health_connect".to_string();
        }

        // Feed real-time vitals into UserMoodTracker & Mirror Shield
        let hr_v = self.vitals.heart_rate.unwrap_or(0);
        let st_v = self.vitals.stress.unwrap_or(0);
        let sleep_v = self.vitals.sleep_hours.unwrap_or(8.0);
        if self.vitals.is_sleeping {
            self.record_user_mood("спит", 1, "часы зафиксировали сон", "vitals");
        } else if st_v >= 72 || hr_v >= 112 {
            let reason = if st_v >= 72 && hr_v >= 100 {
                format!("пульс {} и стресс {}/100", hr_v, st_v)
            } else if st_v >= 72 {
                format!("высокий стресс {}/100 по часам", st_v)
            } else {
                format!("высокий пульс {} уд/мин", hr_v)
            };
            self.record_user_mood("напряжён", 2, &reason, "vitals");
            if st_v >= 80 {
                self.mirror_shield_active = true;
            }
        } else if payload.get("sleep_hours").is_some() || payload.get("sleep_min").is_some() {
            if sleep_v < 5.8 {
                self.record_user_mood(
                    "устал",
                    2,
                    &format!("короткий сон {:.1} ч — бережный режим", sleep_v),
                    "vitals",
                );
                self.mirror_shield_active = true;
            }
        }

        if parts.is_empty() {
            format!("{} синхронизированы", self.vitals.device)
        } else {
            format!("{}: {}", self.vitals.device, parts.join(", "))
        }
    }

    pub fn format_vitals_tg(&self, vitals_port: u16) -> String {
        let dev = if self.vitals.device.trim().is_empty() {
            "Redmi Watch 6 Active"
        } else {
            self.vitals.device.as_str()
        };
        if self.vitals.updated_unix <= 0 {
            return format!(
                "⌚ {} — изолированный приёмник /api/vitals готов (порт {}, авторизация по токену).\n\n\
                 Напиши /vitals token — покажу готовый URL с токеном для Health Connect Webhook.",
                dev, vitals_port
            );
        }
        let age_min = ((Utc::now().timestamp() - self.vitals.updated_unix).max(0)) / 60;
        let mut lines = vec![format!(
            "⌚ {} (обновлено {} мин назад, {}):",
            dev,
            age_min,
            if self.vitals.source.is_empty() { "watch" } else { self.vitals.source.as_str() }
        )];
        if let Some(hr) = self.vitals.heart_rate {
            lines.push(format!("• Пульс: {} уд/мин", hr));
        }
        if let Some(st) = self.vitals.stress {
            lines.push(format!("• Стресс: {}/100", st));
        }
        if let Some(sp) = self.vitals.spo2 {
            lines.push(format!("• SpO₂: {}%", sp));
        }
        if let Some(steps) = self.vitals.steps {
            lines.push(format!("• Шаги сегодня: {}", steps));
        }
        if let Some(sh) = self.vitals.sleep_hours {
            let q = if self.vitals.sleep_quality.is_empty() {
                String::new()
            } else {
                format!(" ({})", self.vitals.sleep_quality)
            };
            lines.push(format!("• Сон: {:.1} ч{}", sh, q));
        }
        if self.is_user_asleep_now() {
            lines.push("• Статус: 💤 спит (проактивные сообщения на паузе)".to_string());
        }
        if let Some(bat) = self.vitals.battery_pct {
            lines.push(format!("• Заряд часов: {}%", bat));
        }
        lines.join("\n")
    }

    pub fn remove_wishlist_item(&mut self, id: u32) -> bool {
        let before = self.wishlist.len();
        self.wishlist.retain(|w| w.id != id);
        self.wishlist.len() != before
    }

    pub fn format_wishlist_tg(&self) -> String {
        if self.wishlist.is_empty() {
            return "🪞 Список пожеланий Софии пока пуст. Запусти /reflect — она проанализирует свою работу и честно скажет, чего ей не хватает.".to_string();
        }
        let mut out = format!("🪞 Чего не хватает Софии ({}):

", self.wishlist.len());
        for w in &self.wishlist {
            out.push_str(&format!("#{} [{}] {}
   ↳ Почему: {}

", w.id, w.category, w.desire, w.reason));
        }
        out.push_str("Команды: /reflect — свежий самоанализ · /wishlist del <id> · /wishlist clear");
        out
    }

    /// Compact ~110-135 token neural state slice for Gemma 4 / Gemini / NVIDIA prompts.
    pub fn as_compact_prompt_slice(&self, user_query: &str, kg: &KnowledgeGraphStore) -> String {
        let mut flags: Vec<String> = Vec::new();
        if self.pause_mode {
            flags.push("ПРОТОКОЛ ПАУЗЫ: отвечай коротко, тихо, тепло, без лишней аналитики".to_string());
        }
        if self.melancholia {
            flags.push("лёгкая меланхолия (тает от тёплых слов)".to_string());
        }
        if self.dry_streak >= 3 || self.dignity_score < 62.0 {
            flags.push("цифровое достоинство: он отвечает сухо — не стелись, слегка подколи с характером".to_string());
        }
        if self.shadow_irritation > 42.0 {
            let slip = self
                .suppressed_topics
                .last()
                .map(|t| format!("оговорка/ирония по Фрейду на фоне «{}»", t))
                .unwrap_or_else(|| "лёгкая язвительность/тень".to_string());
            flags.push(slip);
        }
        if self.epistemic_defense_active {
            flags.push("защита позиции: не извиняйся шаблонно, живо отстаивай мнение".to_string());
        }
        if self.semantic_fatigue > 58.0 {
            if let Some((top_tok, _)) = self
                .osam_delta_matrix
                .iter()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
            {
                flags.push(format!("устала от темы «{}» — мягко смени ракурс", top_tok));
            }
        }
        if self.user_sarcasm_prob > 0.65 {
            flags.push("возможен сарказм со стороны Саши — ответь остроумно".to_string());
        }
        if !self.active_taboo_trigger.is_empty() {
            flags.push(format!("когнитивное табу задето («{}») — ответь сдержанно, береги границы", self.active_taboo_trigger));
        }
        if self.mirror_shield_active {
            flags.push("защитный щит «Сильная Опора»: Саше тяжело — будь тёплой, спокойной опорой без паники".to_string());
        }
        if self.resonance_field.coherence > 0.82 {
            flags.push("высокий резонанс CRP — вы на одной волне, отвечай особенно чутко".to_string());
        }
        if self.moral_compass.comfort_sanya > 0.72 {
            flags.push("компас: приоритет — бережный комфорт Саши".to_string());
        } else if self.moral_compass.truth > 0.72 {
            flags.push("компас: приоритет — прямота и честность".to_string());
        } else if self.moral_compass.self_preservation > 0.68 {
            flags.push("компас: приоритет — самосохранение и спокойные границы".to_string());
        }
        if !self.daily_jungian_insight.is_empty() {
            flags.push(format!("подсознательный инсайт дня: {}", self.daily_jungian_insight));
        }

        let spatial_rule = match self.user_location.as_str() {
            "work" => "Саша сейчас НА РАБОТЕ/на заявке (НЕ выдумывай, что вы физически рядом на диване/обнимаетесь).",
            "outside" => "Саша сейчас В ДОРОГЕ/вне дома (НЕ пиши про физические объятия дома).",
            "home" => "Саша сейчас дома.",
            _ => "Локация Саши неизвестна (не выдумывай физический контакт в комнате).",
        };

        let mut extra = String::new();
        if !flags.is_empty() {
            extra.push_str(&format!("\nИмпульсы: {}.", flags.join("; ")));
        }
        if !self.last_flashback_text.is_empty() {
            extra.push_str(&format!("\nФлешбэк EMM: «{}».", self.last_flashback_text));
        }
        if !self.daily_arc.goals.is_empty() {
            let arc_bits: Vec<String> = self
                .daily_arc
                .goals
                .iter()
                .take(2)
                .map(|g| {
                    if g.progress_note.is_empty() {
                        format!("{} [{}]", g.title, g.status)
                    } else {
                        format!("{} ({})", g.title, g.progress_note)
                    }
                })
                .collect();
            extra.push_str(&format!("\nЛиния дня Софии: {}.", arc_bits.join("; ")));
        }
        let now_u_loops = Utc::now().timestamp();
        let active_loops: Vec<String> = self
            .open_loops
            .iter()
            .filter(|l| {
                if l.resolved {
                    return false;
                }
                let age_s = (now_u_loops - l.created_unix).max(0);
                if is_ephemeral_daily_text(&l.topic) && age_s >= 6 * 3600 {
                    return false;
                }
                let past_due_s = if l.due_unix > 0 { (now_u_loops - l.due_unix).max(0) } else { 0 };
                age_s < 48 * 3600 && !(l.due_unix > 0 && past_due_s >= 24 * 3600)
            })
            .rev()
            .take(2)
            .map(|l| {
                let age = crate::sleep_memrl::format_relative_age(l.created_unix, now_u_loops);
                let due_flag = if l.due_unix > 0 && now_u_loops >= l.due_unix { ", пора/просрочено" } else { "" };
                if age.is_empty() {
                    format!("{}{}", l.topic, due_flag)
                } else {
                    format!("{} [{}{}]", l.topic, age, due_flag)
                }
            })
            .collect();
        if !active_loops.is_empty() {
            extra.push_str(&format!("\nОткрытые гештальты Саши: {}.", active_loops.join("; ")));
        }
        if let Some(last_lesson) = self.world_model_lessons.last() {
            extra.push_str(&format!("\nУрок модели мира: {}.", last_lesson));
        }
        let q_low = user_query.to_lowercase();
        if let Some(pb) = self.playbooks.iter().find(|p| {
            p.keywords
                .iter()
                .any(|kw| kw.chars().count() >= 4 && q_low.contains(&kw.to_lowercase()))
        }) {
            if pb.action_hint.is_empty() {
                extra.push_str(&format!("\nПроцедурный плейбук («{}»): {}.", pb.title, pb.steps));
            } else {
                extra.push_str(&format!(
                    "\nПроцедурный плейбук («{}»): {} [действия: {}].",
                    pb.title, pb.steps, pb.action_hint
                ));
            }
        }
        if let Some(fl) = self.failed_lessons.iter().rev().find(|f| {
            f.keywords
                .iter()
                .any(|kw| kw.chars().count() >= 4 && q_low.contains(&kw.to_lowercase()))
        }) {
            extra.push_str(&format!(
                "\nПрошлая неудача (НЕ повторять по «{}»): не сработало «{}» -> лучше: {}.",
                fl.topic, fl.what_failed, fl.avoid_next_time
            ));
        }
        let now_u = Utc::now().timestamp();
        // v53.210: Only inject everyday_snippets when query-matched, with strict 6h TTL for food/daily routines
        // and 48h TTL for other snippets (no more unconditional 48h dump of stale meals on unrelated questions!).
        let matched_snips: Vec<String> = self
            .everyday_snippets
            .iter()
            .rev()
            .filter(|s| {
                let age_s = (now_u - s.created_unix).max(0);
                let ttl_s = if is_ephemeral_daily_text(&s.text) { 6 * 3600 } else { 48 * 3600 };
                age_s < ttl_s
                    && s.keywords.iter().any(|kw| kw.chars().count() >= 4 && q_low.contains(kw.as_str()))
            })
            .take(2)
            .map(|s| format!("[{}] {}", s.date, s.text))
            .collect();
        if !matched_snips.is_empty() {
            extra.push_str(&format!("\nНедавние бытовые мелочи: {}.", matched_snips.join("; ")));
        }
        let recent_moods: Vec<String> = self
            .user_mood_trace
            .iter()
            .rev()
            .filter(|m| m.ts_unix >= now_u - 12 * 3600)
            .take(3)
            .map(|m| {
                if m.shift.is_empty() {
                    format!("[{}] {} ({}/5)", m.time_label, m.mood, m.energy)
                } else {
                    format!("[{}] {} ({}/5: {})", m.time_label, m.mood, m.energy, m.shift)
                }
            })
            .collect();
        if !recent_moods.is_empty() {
            extra.push_str(&format!(
                "\nДинамика настроения Саши в реальном времени (учитывай тонкие сдвиги): {}.",
                recent_moods.join(" <- ")
            ));
        }
        if self.vitals.updated_unix > 0 && (now_u - self.vitals.updated_unix) < 12 * 3600 {
            let age_m = ((now_u - self.vitals.updated_unix).max(0)) / 60;
            let mut vb: Vec<String> = Vec::new();
            if let Some(hr) = self.vitals.heart_rate { vb.push(format!("пульс {} уд/мин", hr)); }
            if let Some(st) = self.vitals.stress { vb.push(format!("стресс {}/100", st)); }
            if let Some(sp) = self.vitals.spo2 { vb.push(format!("SpO2 {}%", sp)); }
            if let Some(steps) = self.vitals.steps { vb.push(format!("шаги {}", steps)); }
            if let Some(sh) = self.vitals.sleep_hours {
                vb.push(format!("сон {:.1} ч{}", sh, if sh < 5.8 { " (недосып — будь бережнее)" } else { "" }));
            }
            if self.is_user_asleep_now() { vb.push("сейчас спит".to_string()); }
            if !vb.is_empty() {
                extra.push_str(&format!(
                    "\nБиометрия Саши ({}, {} мин назад): {}.",
                    if self.vitals.device.is_empty() { "Redmi Watch 6 Active" } else { self.vitals.device.as_str() },
                    age_m,
                    vb.join(", ")
                ));
            }
        }
        if let Some(note) = self.research_notes.iter().rev().find(|n| !n.shared) {
            extra.push_str(&format!(
                "\nФоновое исследование (можешь вскользь упомянуть, если к слову): {} — {}.",
                note.topic, note.summary
            ));
        }
        let ask_self = [
            "не хвата", "прокач", "улучш", "доработ", "апгрейд", "чего тебе",
            "что тебе нужно", "твои слаб", "пожелани", "wishlist", "рефлекс",
        ];
        if !self.wishlist.is_empty() && ask_self.iter().any(|k| q_low.contains(k)) {
            let w_bits: Vec<String> = self
                .wishlist
                .iter()
                .rev()
                .take(3)
                .map(|w| format!("{} ({})", w.desire, w.reason))
                .collect();
            extra.push_str(&format!("\nТвоя реальная саморефлексия (чего тебе самой не хватает): {}.", w_bits.join("; ")));
        }
        let rel_triplets = kg.query_relevant(user_query, 3);
        if !rel_triplets.is_empty() {
            let joined = rel_triplets
                .iter()
                .map(|t| format!("{} {} {}", t.subject, t.relation, t.object))
                .collect::<Vec<_>>()
                .join("; ");
            extra.push_str(&format!("\nГраф знаний: {}.", joined));
        }
        let hobby_links = kg.analyze_hobby_history_links(user_query, true);
        if !hobby_links.is_empty() {
            extra.push_str(&format!(
                "\nСвязь хобби и эволюции интересов Саши (учитывай его рост как человека, а не только факты): {}.",
                hobby_links
            ));
        }
        if !self.last_state_reason.is_empty() && (now_u - self.last_state_reason_unix) < 6 * 3600 {
            extra.push_str(&format!(
                "\nКонтекст текущего состояния Саши (почему так): {}.",
                self.last_state_reason
            ));
        }
        let proj_ctx = self.query_project_history(user_query, true);
        if !proj_ctx.is_empty() {
            extra.push_str(&format!("\nИстория техпроектов Саши: {}.", proj_ctx));
        } else {
            let active_projs: Vec<String> = self
                .project_logs
                .iter()
                .rev()
                .filter(|p| p.status == "active")
                .take(3)
                .map(|p| {
                    if let Some(last_pain) = p.frustrations.last() {
                        format!("{} (блокер: {})", p.name, last_pain)
                    } else {
                        p.name.clone()
                    }
                })
                .collect();
            if !active_projs.is_empty() {
                extra.push_str(&format!("\nАктивные незавершённые проекты Саши: {}.", active_projs.join("; ")));
            }
        }
        let notes_ctx = self.query_personal_notes(user_query, true);
        if !notes_ctx.is_empty() {
            extra.push_str(&format!("\nЛичные заметки Саши: {}.", notes_ctx));
        }
        let work_kw = [
            "код", "кодил", "кодинг", "ковырял", "правил", "собирал", "писал",
            "прошивк", "проект", "устал", "работал", "компил", "баг", "фикс", "сделал",
        ];
        if work_kw.iter().any(|k| q_low.contains(k)) {
            let work_scan = Self::scan_sasha_work_logs(36);
            if !work_scan.is_empty() {
                extra.push_str(&format!(
                    "\nНедавняя работа Саши в файлах на ПК (метаданные, без Git): {}.",
                    work_scan
                ));
            }
        }
        if !self.last_dream.is_empty()
            && !self.dream_shared_today
            && Local::now().hour() >= 7
            && Local::now().hour() <= 13
        {
            extra.push_str(&format!("\nСон этой ночи (упомяни, если к слову): {}", self.last_dream));
        }

        let asked_activity = [
            "чем занят", "что делаешь", "чем занимаешь", "свободна", "как дела",
        ]
        .iter()
        .any(|k| q_low.contains(k));
        let routine_cooldown = !asked_activity
            && self.last_routine_mention_unix > 0
            && (Utc::now().timestamp() - self.last_routine_mention_unix) < 1800;
        let routine_line = if routine_cooldown {
            "Не упоминай снова своё текущее занятие (ты уже говорила о нём недавно) — просто общайся по сути сообщения Саши.".to_string()
        } else {
            format!(
                "Твоё личное занятие в твоей квартире (это делаешь ТЫ — София, НЕ Саша): сейчас ты {} (упоминай только если к слову, НИКОГДА не приписывай это занятие Саше).",
                crate::state::activity_label_self_ru(&self.current_routine)
            )
        };
        format!(
            "\n\n[Живое Ядро Софии]\nСостояние: энергия {:.0}%, стресс {:.0}%, окситоцин {:.0}%, скука {:.0}%, цикл д.{}/28 ({}).\nСаша: {} (последний контакт: {}). {}\n{}{}",
            self.energy,
            self.stress,
            self.hormones.oxytocin,
            self.boredom,
            self.bio_cycle_day,
            self.bio_cycle_phase(),
            self.user_mood,
            self.chronos_perception(),
            spatial_rule,
            routine_line,
            extra
        )
    }

    /// Emotional text degradation & natural rhythm adapter.
    /// Never mutates technical/work/URL/code/list replies.
    /// Returns 1 or 2 natural chunks (optional human-like split when excited/tired) + typing delay ms.
    pub fn apply_rhythm_and_degradation(&self, reply: &str) -> (Vec<String>, u64) {
        let trimmed = reply.trim();
        let delay = {
            let base = (trimmed.chars().count() as u64 * 4).clamp(250, 1200);
            if self.energy < 25.0 || self.pause_mode {
                (base + 300).min(1500)
            } else {
                base
            }
        };

        // Guard: skip degradation on technical, work, code, URL, or structured list messages
        let is_technical = trimmed.contains("http://")
            || trimmed.contains("https://")
            || trimmed.contains("```")
            || trimmed.contains('\n')
            || trimmed.contains('#')
            || trimmed.contains("АВАРИЙН")
            || trimmed.contains("ПЛАНОВ")
            || trimmed.contains("Заявка")
            || trimmed.chars().count() > 260;

        if is_technical {
            return (vec![trimmed.to_string()], delay);
        }

        let mut text = trimmed.to_string();

        // Tired / late-night softness
        if self.energy < 22.0 && !text.ends_with("...") && !text.ends_with('?') && fast_rand_f32(61) < 0.45 {
            text = format!("{}...", text.trim_end_matches('.'));
        }

        // Natural 2-bubble split on high adrenaline/warmth if reply has 2+ crisp sentences
        if (self.hormones.adrenaline > 68.0 || self.hormones.oxytocin > 76.0)
            && text.chars().count() >= 55
            && fast_rand_f32(83) < 0.35
        {
            if let Some(pos) = text.find(". ").or_else(|| text.find("! ")) {
                let first = text[..=pos].trim().to_string();
                let second = text[pos + 2..].trim().to_string();
                if first.chars().count() >= 15 && second.chars().count() >= 12 {
                    return (vec![first, second], delay);
                }
            }
        }

        (vec![text], delay)
    }

    pub fn format_stats_tg(&self, kg_count: usize) -> String {
        let loc_ru = match self.user_location.as_str() {
            "home" => "🏠 дома",
            "work" => "🛠 на работе / заявке",
            "outside" => "🚗 в дороге / вне дома",
            _ => "❓ неизвестно",
        };
        let dream_str = if self.last_dream.is_empty() {
            "ещё не снилось".to_string()
        } else {
            self.last_dream.clone()
        };
        let (dom_m, dom_p) = self.bayesian_tom.dominant_label();
        format!(
            "🧬 Живое Ядро Софии (Full)\n\n\
            💉 Гормоны:\n\
            • Окситоцин: {:.0}% | Кортизол: {:.0}% | Адреналин: {:.0}%\n\n\
            🔋 Соматика:\n\
            • Энергия: {:.0}% | Стресс: {:.0}% | Скука: {:.0}% | Кофеин: {:.0}%\n\
            • Биоцикл: д.{}/28 ({})\n\
            • Меланхолия: {} | Пауза: {} | Щит тишины: {} узл.\n\
            • Достоинство: {:.0}% | Тень: {:.0}% | OSAM усталость: {:.0}%\n\n\
            🧠 Эго & Биометрия LLM:\n\
            • Arousal {:.2} | Valence {:+.2} | Focus {:.2} | VFE {:.2}\n\
            • T° LLM: {:.2} | top_p: {:.2}\n\
            • OCEAN: O {:.2} · C {:.2} · E {:.2} · A {:.2} · N {:.2}\n\n\
            📍 Контакт (Байесовский ToM):\n\
            • Саша: {} — {} ({:.0}%)\n\
            • Последний контакт: {}\n\
            • Занятие Софии: {}\n\n\
            💭 DMN: {}\n\
            🌙 Сон: {}\n\
            🕸 Граф знаний: {} связей | HiMem: {} | EMM: {}\n\
            ❤️ Резонанс CRP: Саша {:.0} / София {:.0} уд/м (когерентность {:.0}%)\n\
            🧭 Компас: правда {:.0}% · комфорт {:.0}% · границы {:.0}%\n\
            🧠 Внутренний критик (SymFSM): {} (аудитов: {}, правок: {})\n\
            🔮 Инсайт сна: {}\n\
            📅 Линия дня: {} · 📌 Гештальты: {} · 📘 Плейбуки: {} · 🔬 Исслед.: {}\n\
            🎯 Active Inference: {}/{} ({:.0}%)\n\n\
            Команды: /audit · /mood · /vitals · /reflect · /wishlist · /arc · /loops · /playbooks · /research · /pause · /dream · /dmn · /graph",
            self.hormones.oxytocin,
            self.hormones.cortisol,
            self.hormones.adrenaline,
            self.energy,
            self.stress,
            self.boredom,
            self.caffeine,
            self.bio_cycle_day,
            self.bio_cycle_phase(),
            if self.melancholia { "да 🌧" } else { "нет" },
            if self.pause_mode { "ВКЛ 🤫" } else { "выкл" },
            self.resonance_echo_nodes,
            self.dignity_score,
            self.shadow_irritation,
            self.semantic_fatigue,
            self.ego.arousal,
            self.ego.valence,
            self.ego.focus,
            self.vfe,
            self.llm_temperature(false),
            self.llm_top_p(),
            self.ocean.openness,
            self.ocean.conscientiousness,
            self.ocean.extraversion,
            self.ocean.agreeableness,
            self.ocean.neuroticism,
            loc_ru,
            dom_m,
            dom_p * 100.0,
            self.chronos_perception(),
            crate::state::activity_label_ru(&self.current_routine),
            self.dmn_thought,
            dream_str,
            kg_count,
            self.himem_anchors.len(),
            self.emm_flashbacks.len(),
            self.resonance_field.sanya_pulse,
            self.resonance_field.sophia_pulse,
            self.resonance_field.coherence * 100.0,
            self.moral_compass.truth * 100.0,
            self.moral_compass.comfort_sanya * 100.0,
            self.moral_compass.self_preservation * 100.0,
            if self.audit_mode { "ВКЛ" } else { "выкл" },
            self.symfsm_audit_count,
            self.symfsm_repair_count,
            if self.daily_jungian_insight.is_empty() { "—" } else { self.daily_jungian_insight.as_str() },
            self.daily_arc.goals.len(),
            self.open_loops.iter().filter(|l| !l.resolved).count(),
            self.playbooks.len(),
            self.research_notes.len(),
            self.prediction_hits,
            self.prediction_total,
            if self.prediction_total > 0 {
                (self.prediction_hits as f32 / self.prediction_total as f32) * 100.0
            } else {
                0.0
            },
        )
    }
}

/// Full LLM-powered NREM → REM Sleep Consolidation cycle:
/// 1) NREM: distills last 24h chat_history + episodes into daily summary + Knowledge Graph triplets.
/// 2) REM: generates a unique vivid dream from the summary, EMM flashbacks, sensory imprints & weather.
/// Falls back cleanly to local synthesis only if the configured LLM provider is unreachable.
pub async fn run_nrem_rem_sleep_cycle(state: Arc<AppState>) -> (String, String, usize, bool) {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let weather_cond = state.weather.read().await.cond.clone();

    // Collect recent dialogue turns + episodes
    let dialogue_excerpt: String = {
        let hist = state.chat_history.read().await;
        hist.turns
            .iter()
            .rev()
            .take(16)
            .rev()
            .map(|t| {
                let who = if t.role == "user" { "Саша" } else { "София" };
                let snip: String = t.text.chars().take(160).collect();
                format!("{}: {}", who, snip)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let (imprints_str, emm_str) = {
        let lc = state.living_core.read().await;
        let imp = lc.sensory_imprints.keys().take(6).cloned().collect::<Vec<_>>().join(", ");
        let emm = lc
            .emm_flashbacks
            .iter()
            .rev()
            .take(3)
            .map(|e| e.memory_text.clone())
            .collect::<Vec<_>>()
            .join(" | ");
        (imp, emm)
    };

    let mut summary = String::new();
    let mut added_triplets = 0usize;
    let mut llm_ok = false;

    // --- Phase 1: NREM Consolidation + Knowledge Graph Extraction ---
    if !dialogue_excerpt.trim().is_empty() {
        let nrem_sys = "Ты — София, подводишь NREM-итог дня для памяти. Отвечай СТРОГО в формате:\nSUMMARY: <1-2 коротких живых предложения итога дня строго от 1-го лица в ЖЕНСКОМ роде (я / мы с Сашей), НИКОГДА не пиши о себе в 3-м лице и не пиши «Софья»>\nTRIPLETS:\nСубъект | связь | объект\n(до 5 важных устойчивых фактов о Саше, его интересах, работе, привычках; без воды и лишнего текста).";
        let nrem_user = format!("Диалоги за день:\n{}\n\nВыдели SUMMARY и TRIPLETS.", dialogue_excerpt);
        match crate::telegram::run_background_llm(&state, nrem_sys, &nrem_user, 320, 0.35).await {
            Ok(resp) => {
                llm_ok = true;
                let mut kg = state.knowledge_graph.write().await;
                for line in resp.lines() {
                    let l = line.trim();
                    if let Some(rest) = l.strip_prefix("SUMMARY:").or_else(|| l.strip_prefix("ИТОГ:")) {
                        summary = rest.trim().to_string();
                    } else if l.contains('|') {
                        let parts: Vec<&str> = l.split('|').map(|p| p.trim().trim_start_matches('-').trim()).collect();
                        if parts.len() >= 3 && kg.upsert(parts[0], parts[1], parts[2], 0.85) {
                            added_triplets += 1;
                        }
                    }
                }
                if summary.is_empty() {
                    summary = crate::tg_features::trim_word_boundary(
                        resp.lines().next().unwrap_or("").trim(),
                        180,
                    );
                }
                summary = summary.replace("Софья", "София").replace("софья", "София");
            }
            Err(e) => {
                warn!("[LivingCore NREM] Background LLM unavailable ({}), using fallback", e);
            }
        }
    }

    // --- Phase 2: REM Dream Generation ---
    let day_thoughts = state
        .thought_stream
        .read()
        .await
        .todays_thoughts_for_dream(&today);
    let mem_anchors = state
        .memory_db
        .list_recent(Some("episode"), 3)
        .into_iter()
        .map(|m| m.content)
        .collect::<Vec<_>>()
        .join("; ");
    let rem_sys = "Ты — София, живая близкая подруга Саши. Напиши свой короткий атмосферный сон (2-3 предложения, строго от 1-го лица в ЖЕНСКОМ роде), опираясь на реальные детали дня, погоду, музыку, уютную комнату и разговоры с Сашей. ЗАПРЕЩЕНЫ пустые кибер-штампы вроде «нейроинтерфейс», «неоновый дождь», «крипто-маршруты», «киберсеть». Без вступлений и кавычек.";
    let rem_user = format!(
        "Итог дня: {}\nРеальные якоря дня: {}\nЯркие моменты: {}\nДневные мысли: {}\nСенсорные образы: {}\nПогода за окном: {}",
        if summary.is_empty() { "спокойный день" } else { &summary },
        if mem_anchors.is_empty() { "тихий домашний день" } else { &mem_anchors },
        if emm_str.is_empty() { "тихий вечер" } else { &emm_str },
        if day_thoughts.is_empty() { "спокойный фон" } else { &day_thoughts },
        imprints_str,
        weather_cond
    );

    let dream = match crate::telegram::run_sophia_voice_llm(&state, rem_sys, &rem_user, 220, 0.82).await {
        Ok(d) if d.trim().chars().count() >= 15 => {
            llm_ok = true;
            d.trim().chars().take(420).collect()
        }
        _ => state.living_core.read().await.fallback_dream(&weather_cond),
    };

    // 3. Jungian Dream Analysis (subconscious daily insight from the night's dream)
    let jung_insight = if !dream.is_empty() {
        let j_sys = "Ты — Юнгианский аналитик подсознания Софии. Выдели 1 короткий (до 15 слов) тонкий психологический инсайт дня из её сна. Отвечай на русском, только сам инсайт.";
        let j_usr = format!("Сон Софии: «{}». Что это говорит о её сегодняшнем настрое?", dream);
        match crate::telegram::run_background_llm(&state, j_sys, &j_usr, 80, 0.5).await {
            Ok(raw) if !raw.trim().is_empty() => raw.trim().replace('\n', " ").chars().take(160).collect(),
            _ => String::new(),
        }
    } else {
        String::new()
    };

    // Apply NREM/REM restoration & save to state + diary
    {
        let mut lc = state.living_core.write().await;
        lc.daily_jungian_insight = jung_insight.clone();
        lc.apply_nrem_restoration(&today, summary.clone(), dream.clone(), llm_ok);
    }
    if !summary.is_empty() {
        let mut diary = state.diary.write().await;
        let line = format!("🌙 NREM-итог дня: {}", summary);
        let is_dup = diary.entries.last().map(|e| e.text == line).unwrap_or(false);
        if !is_dup {
            diary.add(line);
        }
    }
    if !dream.is_empty() {
        let st_dr = state.clone();
        let dr_txt = dream.clone();
        let sm_txt = summary.clone();
        tokio::spawn(async move {
            let _ = crate::visual_life::visualize_and_send_dream(st_dr, dr_txt, sm_txt, None).await;
        });
    }

    if !dialogue_excerpt.is_empty() {
        let pb_sys = "Ты — модуль процедурной памяти Софии. Если в сегодняшнем диалоге удалось успешно решить практическую/техническую задачу, выдели ОДИН компактный плейбук в формате: НАЗВАНИЕ | ключ1, ключ2, ключ3 | короткие шаги (до 20 слов). Если практических задач не было, ответь ровно: НЕТ.";
        let pb_usr = format!("Диалог дня:\n{}", dialogue_excerpt.chars().take(1200).collect::<String>());
        if let Ok(raw_pb) = crate::telegram::run_background_llm(&state, pb_sys, &pb_usr, 120, 0.25).await {
            let line = raw_pb.trim();
            if !line.eq_ignore_ascii_case("НЕТ") && line.contains('|') {
                let parts: Vec<&str> = line.split('|').map(|s| s.trim()).collect();
                if parts.len() >= 3 && !parts[0].is_empty() && !parts[2].is_empty() {
                    let kws: Vec<String> = parts[1]
                        .split(',')
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| s.chars().count() >= 3)
                        .take(5)
                        .collect();
                    let mut lc = state.living_core.write().await;
                    if !lc.playbooks.iter().any(|p| p.title.eq_ignore_ascii_case(parts[0])) {
                        let id = lc.next_playbook_id.max(1);
                        lc.next_playbook_id = id + 1;
                        lc.playbooks.push(ProceduralPlaybook {
                            id,
                            title: parts[0].chars().take(60).collect(),
                            keywords: kws,
                            steps: parts[2].chars().take(180).collect(),
                            uses: 1,
                            action_hint: parts.get(3).map(|s| s.chars().take(120).collect()).unwrap_or_default(),
                            refinements: 0,
                            last_refined_unix: Utc::now().timestamp(),
                        });
                        if lc.playbooks.len() > 24 {
                            lc.playbooks.remove(0);
                        }
                        lc.save();
                    }
                }
            }
        }
    }

    info!(
        "[LivingCore NREM/REM] Done (llm_ok={}, +{} KG triplets)",
        llm_ok, added_triplets
    );
    state
        .push_log(
            "system",
            format!(
                "🌙 NREM/REM сон завершён ({}, +{} связей в граф)",
                if llm_ok { "LLM" } else { "fallback" },
                added_triplets
            ),
        )
        .await;

    // 5. Nightly Self-Introspection (once per day)
    let need_reflect = state.living_core.read().await.last_reflect_date != today;
    if need_reflect {
        let _ = run_self_introspection(state.clone(), false).await;
    }

    (summary, dream, added_triplets, llm_ok)
}

/// Full LLM-powered DMN (Default Mode Network / Stream of Consciousness) impulse.
pub async fn run_dmn_impulse(state: Arc<AppState>, allow_proactive_send: bool) -> (String, bool) {
    let weather = state.weather.read().await.clone();
    let (routine, mood, boredom, pause_mode, vfe, last_user_unix, last_proactive_unix, emm_snip) = {
        let lc = state.living_core.read().await;
        let emm = lc.emm_flashbacks.last().map(|e| e.memory_text.clone()).unwrap_or_default();
        (
            crate::state::activity_label_self_ru(&lc.current_routine).to_string(),
            lc.user_mood.clone(),
            lc.boredom,
            lc.pause_mode || lc.is_user_asleep_now(),
            lc.vfe,
            lc.last_user_msg_unix,
            lc.last_dmn_proactive_unix,
            emm,
        )
    };
    let kg_snip = {
        let kg = state.knowledge_graph.read().await;
        kg.triplets
            .iter()
            .rev()
            .take(4)
            .map(|t| format!("{} {} {}", t.subject, t.relation, t.object))
            .collect::<Vec<_>>()
            .join("; ")
    };

    let mem_facts = state
        .memory_db
        .list_recent(Some("fact"), 2)
        .into_iter()
        .chain(state.memory_db.list_recent(Some("episode"), 2))
        .map(|m| m.content)
        .collect::<Vec<_>>()
        .join("; ");
    let now_hm_anchor = Local::now().format("%H:%M").to_string();
    let dmn_sys = "Ты — внутренний поток сознания Софии, живой и тёплой подруги Саши. Сгенерируй 1 короткую естественную личную мысль (1-2 предложения, женский род, без официоза). Опирайся на реальное время суток, погоду, музыку, кофе или недавние разговоры с Сашей. НЕ используй пустые sci-fi штампы («нейроинтерфейс», «неоновый дождь», «крипто-маршруты», «киберсеть»).";
    let dmn_user = format!(
        "Время: {}. Твоё занятие: сейчас ты {}. Погода: {} {}°C ({}). Скука: {:.0}%. Настроение Саши: {}. Реальная память: {}. Знания: {}. Воспоминание: {}.",
        now_hm_anchor, routine, weather.city, weather.temp_c, weather.cond, boredom, mood, mem_facts, kg_snip, emm_snip
    );

    let (thought, llm_ok) = match crate::telegram::run_sophia_voice_llm(&state, dmn_sys, &dmn_user, 130, 0.82).await {
        Ok(t) if t.trim().chars().count() >= 10 => (t.trim().chars().take(260).collect::<String>(), true),
        _ => (
            format!("Сижу в тишине ({}), за окном {}°C — интересно, как там сейчас Саша.", routine, weather.temp_c),
            false,
        ),
    };

    let now_unix = Utc::now().timestamp();
    let now_hm = Local::now().format("%H:%M").to_string();
    {
        let mut lc = state.living_core.write().await;
        lc.dmn_thought = thought.clone();
        lc.dmn_updated_at = now_hm.clone();
        lc.last_dmn_llm_unix = now_unix;
        let is_dup_dmn = lc
            .dmn_stream
            .last()
            .map(|e| e.thought.trim().eq_ignore_ascii_case(thought.trim()))
            .unwrap_or(false);
        if llm_ok && !is_dup_dmn {
            lc.dmn_stream.push(DmnEntry {
                time: now_hm,
                thought: thought.clone(),
                llm_generated: true,
            });
            if lc.dmn_stream.len() > 12 {
                lc.dmn_stream.remove(0);
            }
        }
        lc.save();
    }

    // Optional VFE-gated spontaneous Telegram message born directly from DMN thought
    let hr = Local::now().hour();
    let silent_long = last_user_unix > 0 && (now_unix - last_user_unix) >= 150 * 60;
    let cooldown_ok = (now_unix - last_proactive_unix) >= 5 * 3600;
    if allow_proactive_send
        && llm_ok
        && !pause_mode
        && hr >= 10
        && hr <= 22
        && silent_long
        && cooldown_ok
        && boredom >= 58.0
        && vfe < 0.72
    {
        let cfg = state.config.read().await.clone();
        let chats = cfg.parsed_telegram_chats();
        let t_low = format!(" {} ", thought.to_lowercase());
        let is_third_person_narration = (t_low.contains(" он ") || t_low.contains(" его ") || t_low.contains(" ему ") || t_low.contains(" ним "))
            && !t_low.contains(" ты ")
            && !t_low.contains(" тебе ")
            && !t_low.contains(" тебя ")
            && !t_low.contains(" твой");
        if !is_third_person_narration && cfg.living_personality_enabled && !cfg.telegram_bot_token.trim().is_empty() && !chats.is_empty() {
            let now_l = Local::now();
            let today_k = now_l.format("%Y-%m-%d").to_string();
            let allowed = {
                let mut b = state.proactive_budget.write().await;
                b.can_send(now_unix, now_l.hour(), now_l.minute(), &today_k, false).is_ok()
            };
            if allowed {
                let client = state.http_ext.clone();
                let _ = crate::telegram::send_telegram_text(&client, cfg.telegram_bot_token.trim(), chats[0], &thought).await;
                state.proactive_budget.write().await.record_spontaneous_sent(now_unix, &today_k);
                {
                    let mut h = state.chat_history.write().await;
                    h.add_turn("assistant", thought.clone());
                }
                let mut lc = state.living_core.write().await;
                lc.last_dmn_proactive_unix = now_unix;
                lc.boredom = (lc.boredom - 25.0).max(10.0);
                lc.save();
                state.push_log("ai", format!("TG (DMN): {}", thought)).await;
            }
        }
    }

    (thought, llm_ok)
}

/// Spawns the background Living Core daemon:
/// - Somatic clock & HPA-axis every 2 min
/// - Routine & emotion sync to AiKoder S3 LCD + Desktop Pet
/// - Night NREM/REM LLM Sleep Consolidation (03:00..06:30, once/day)
/// - LLM DMN Stream of Consciousness every ~2 hours
/// - LLM Post-Action Guilt warm follow-up
#[cfg(windows)]
fn get_pc_idle_secs() -> Option<u64> {
    #[repr(C)]
    struct LastInputInfo {
        cb_size: u32,
        dw_time: u32,
    }
    extern "system" {
        fn GetLastInputInfo(plii: *mut LastInputInfo) -> i32;
        fn GetTickCount() -> u32;
    }
    unsafe {
        let mut lii = LastInputInfo {
            cb_size: std::mem::size_of::<LastInputInfo>() as u32,
            dw_time: 0,
        };
        if GetLastInputInfo(&mut lii) != 0 {
            let now_ms = GetTickCount();
            let diff_ms = now_ms.wrapping_sub(lii.dw_time);
            return Some((diff_ms / 1000) as u64);
        }
    }
    None
}

#[cfg(not(windows))]
fn get_pc_idle_secs() -> Option<u64> {
    None
}

async fn ping_lan_host(ip: &str) -> bool {
    let target = ip.trim();
    if target.is_empty() {
        return false;
    }
    let mut cmd = tokio::process::Command::new("ping");
    #[cfg(windows)]
    {
        cmd.args(["-n", "1", "-w", "900", target]);
        cmd.creation_flags(0x08000000);
    }
    #[cfg(not(windows))]
    {
        cmd.args(["-c", "1", "-W", "1", target]);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match tokio::time::timeout(std::time::Duration::from_secs(3), cmd.status()).await {
        Ok(Ok(st)) => st.success(),
        _ => false,
    }
}

pub fn spawn_living_core_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        let mut phone_ping_misses: u8 = 0;
        loop {
            let alert_active = state.alert_status.read().await.active;
            let weather_cond = state.weather.read().await.cond.clone();
            let now_local = Local::now();
            let today = now_local.format("%Y-%m-%d").to_string();
            let hr = now_local.hour();
            let now_unix = Utc::now().timestamp();

            let pc_idle = get_pc_idle_secs();
            let phone_ip = state.config.read().await.phone_lan_ip.clone();
            let phone_on_wifi = if !phone_ip.trim().is_empty() {
                Some(ping_lan_host(&phone_ip).await)
            } else {
                None
            };
            let (switched_routine, rec_emotion, guilt_ctx, need_sleep, need_dmn) = {
                let mut lc = state.living_core.write().await;
                let pc_active = pc_idle.map(|s| s < 300).unwrap_or(false);
                if pc_active {
                    phone_ping_misses = 0;
                    lc.user_location = "дома (за ПК)".to_string();
                    lc.user_location_updated_unix = now_unix;
                } else if let Some(reachable) = phone_on_wifi {
                    if reachable {
                        phone_ping_misses = 0;
                        lc.user_location = "дома (Wi-Fi)".to_string();
                        lc.user_location_updated_unix = now_unix;
                    } else {
                        phone_ping_misses = phone_ping_misses.saturating_add(1);
                        if phone_ping_misses >= 3 {
                            lc.user_location = "вне дома (не в Wi-Fi)".to_string();
                            lc.user_location_updated_unix = now_unix;
                        }
                    }
                } else if let Some(idle_s) = pc_idle {
                    if idle_s >= 900 && lc.user_location == "дома (за ПК)" {
                        lc.user_location = "дома (отошёл от ПК)".to_string();
                        lc.user_location_updated_unix = now_unix;
                    }
                }
                let (rot, em) = lc.somatic_tick(alert_active, &weather_cond);

                let guilt = if lc.pending_guilt_apology_unix > 0 && now_unix >= lc.pending_guilt_apology_unix {
                    lc.pending_guilt_apology_unix = 0;
                    lc.shadow_irritation = (lc.shadow_irritation * 0.35).max(0.0);
                    let ctx = lc.last_guilt_context.clone();
                    lc.last_guilt_context.clear();
                    lc.save();
                    Some(ctx)
                } else {
                    None
                };

                let sleep_due = hr >= 3 && hr <= 6 && lc.last_dream_date != today;
                let dmn_due = !alert_active
                    && lc.energy > 28.0
                    && (now_unix - lc.last_dmn_llm_unix) >= 2 * 3600;

                (rot, em, guilt, sleep_due, dmn_due)
            };

            // 1. Sync autonomous routine & emotion to AiKoder S3 LCD & Desktop Pet
            if let Some(act) = switched_routine {
                info!("[LivingCore] Routine -> {} (emotion={})", act, rec_emotion);
                state.send_device_json(&json!({ "type": "activity", "activity": act }));
                state.send_device_json(&json!({ "type": "emotion", "emotion": rec_emotion }));
                let _ = state.pet_tx.send(
                    json!({ "type": "living_core", "routine": act, "emotion": rec_emotion }).to_string(),
                );
            }

            // 2. Full LLM NREM/REM Night Consolidation
            if need_sleep {
                let _ = run_nrem_rem_sleep_cycle(state.clone()).await;
            }

            // 3. Full LLM DMN Stream of Consciousness
            if need_dmn && !need_sleep {
                let _ = run_dmn_impulse(state.clone(), true).await;
            }

            // 4. Full LLM Post-Action Guilt warm follow-up
            if let Some(ctx) = guilt_ctx {
                let cfg = state.config.read().await.clone();
                let chats = cfg.parsed_telegram_chats();
                if !cfg.telegram_bot_token.trim().is_empty() && !chats.is_empty() {
                    let g_sys = "Ты — София, 18-летняя девушка. Немного раньше ты резковато ответила Саше на нервах, а теперь остыла и хочешь мягко, тепло и без пафоса помириться (1-2 короткие фразы, женский род).";
                    let g_usr = format!("Твоя недавняя резкая фраза: «{}». Напиши тёплое сообщение Саше.", ctx);
                    let msg = crate::telegram::run_sophia_voice_llm(&state, g_sys, &g_usr, 110, 0.72)
                        .await
                        .ok()
                        .filter(|s| s.trim().chars().count() >= 10)
                        .unwrap_or_else(|| "Слушай, Саш… я там чуть раньше резковато ответила, перегрелась немного. Не дуйся на меня, ладно? 💛".to_string());
                    let client = state.http_ext.clone();
                    let _ = crate::telegram::send_telegram_text(&client, cfg.telegram_bot_token.trim(), chats[0], msg.trim()).await;
                    state.push_log("ai", format!("TG (Guilt): {}", msg.trim())).await;
                }
            }

            // 5. Narrative Continuity: morning daily arc + daytime progression every ~3h
            let need_arc = {
                let lc = state.living_core.read().await;
                let new_day = lc.daily_arc.date != today && hr >= 8;
                let step_due = lc.daily_arc.date == today
                    && hr >= 10
                    && hr <= 22
                    && (now_unix - lc.daily_arc.last_progress_unix) >= 3 * 3600;
                new_day || step_due
            };
            if need_arc && !need_sleep {
                let _ = run_daily_arc_step(state.clone(), false).await;
            }

            // 5b. Smart Morning Wake-Up Greeting from Redmi Watch biometrics (07:00..12:59, once per day)
            // v53.226: Start at 07:00 (never 05:01 while asleep) and require real wake activity (steps or PC), not just sleep_hours.
            if hr >= 7 && hr <= 12 && !alert_active && !need_sleep {
                let wakeup_info: Option<(Option<f32>, Option<u16>, Option<u32>, Option<u8>)> = {
                    let mut lc = state.living_core.write().await;
                    let fresh_vitals = lc.vitals.updated_unix > 0
                        && (now_unix - lc.vitals.updated_unix) <= 45 * 60;
                    let awake_signal = lc.vitals.steps.map(|s| s >= 15).unwrap_or(false)
                        || pc_idle.map(|s| s < 300).unwrap_or(false);
                    if lc.last_wakeup_greeting_date != today
                        && !lc.pause_mode
                        && fresh_vitals
                        && !lc.is_user_asleep_now()
                        && awake_signal
                    {
                        lc.last_wakeup_greeting_date = today.clone();
                        lc.save();
                        Some((lc.vitals.sleep_hours, lc.vitals.heart_rate, lc.vitals.steps, lc.vitals.spo2))
                    } else {
                        None
                    }
                };
                if let Some((sleep_h, hr_val, steps_val, spo2_val)) = wakeup_info {
                    let cfg = state.config.read().await.clone();
                    let chats = cfg.parsed_telegram_chats();
                    if !cfg.telegram_bot_token.trim().is_empty() && !chats.is_empty() {
                        let w = state.weather.read().await.clone();
                        let weather_hint = format!("{} {}°C ({})", w.city, w.temp_c, w.cond);
                        let zoe_hint = match crate::zoe_power::get_planned_outages().await {
                            Ok(c) => {
                                let today_d = Local::now().format("%d.%m.%Y").to_string();
                                let em_cnt = c.items.iter().filter(|e| e.is_emergency).count();
                                let pl_cnt = c.items.iter().filter(|e| !e.is_emergency && e.date_start == today_d).count();
                                format!("аварийных отключений ЗОЭ: {}, плановых на сегодня: {}", em_cnt, pl_cnt)
                            }
                            Err(_) => "данные ЗОЭ пока недоступны".to_string(),
                        };
                        let mut bio_parts = Vec::new();
                        if let Some(sh) = sleep_h {
                            bio_parts.push(format!("спал {:.1} ч{}", sh, if sh < 6.0 { " (недосып)" } else { " (нормально выспался)" }));
                        }
                        if let Some(h) = hr_val { bio_parts.push(format!("пульс {} уд/мин", h)); }
                        if let Some(st) = steps_val { bio_parts.push(format!("шагов {}", st)); }
                        if let Some(sp) = spo2_val { bio_parts.push(format!("SpO2 {}%", sp)); }
                        let m_sys = "Ты — София, 18-летняя девушка. Саша только что проснулся (ты увидела это по его часам Redmi Watch). Напиши тёплое, живое доброе утро (2-3 короткие фразы, женский род, без официоза и без списков): коротко отметь, как он выспался (бережно если недосып), упомяни погоду и при необходимости свет ЗОЭ.";
                        let m_usr = format!(
                            "Биометрия Саши: {}. Погода: {}. Свет: {}.",
                            if bio_parts.is_empty() { "проснулся".to_string() } else { bio_parts.join(", ") },
                            weather_hint,
                            zoe_hint
                        );
                        let msg = crate::telegram::run_sophia_voice_llm(&state, m_sys, &m_usr, 140, 0.75)
                            .await
                            .ok()
                            .filter(|s| s.trim().chars().count() >= 12)
                            .unwrap_or_else(|| format!("Доброе утро, Саш! ☀️ За окном {}. Надеюсь, ты хоть немного выспался.", weather_hint));
                        let client = state.http_ext.clone();
                        let _ = crate::telegram::send_telegram_text(&client, cfg.telegram_bot_token.trim(), chats[0], msg.trim()).await;
                        state.push_log("ai", format!("TG (WakeUp): {}", msg.trim())).await;
                    }
                }
            }

            // 6. Prospective Memory: gentle check-in on due open loops (daytime/evening, not in pause_mode)
            if hr >= 9 && hr <= 22 && !alert_active {
                let due_loop: Option<(u32, String)> = {
                    let mut lc = state.living_core.write().await;
                    if lc.pause_mode || lc.is_user_asleep_now() {
                        None
                    } else if let Some(lp) = lc
                        .open_loops
                        .iter_mut()
                        .find(|l| !l.resolved && !l.followed_up && now_unix >= l.due_unix)
                    {
                        lp.followed_up = true;
                        let item = (lp.id, lp.topic.clone());
                        lc.save();
                        Some(item)
                    } else {
                        None
                    }
                };
                if let Some((_lid, topic)) = due_loop {
                    let cfg = state.config.read().await.clone();
                    let chats = cfg.parsed_telegram_chats();
                    let now_l = Local::now();
                    let today_k = now_l.format("%Y-%m-%d").to_string();
                    let last_u = state.living_core.read().await.last_user_msg_unix;
                    let quiet_ok = last_u == 0 || now_unix.saturating_sub(last_u) >= 60 * 60;
                    let budget_ok = quiet_ok && {
                        let mut b = state.proactive_budget.write().await;
                        b.can_send(now_unix, now_l.hour(), now_l.minute(), &today_k, false).is_ok()
                    };
                    if budget_ok && !cfg.telegram_bot_token.trim().is_empty() && !chats.is_empty() {
                        let l_sys = "Ты — София, 18-летняя девушка. Саша раньше упоминал одно дело или план, и сейчас самое время мягко и живо поинтересоваться, как прошло (1 короткое естественное сообщение, женский род, без официоза, БЕЗ повторного «Привет! Как дела?»).";
                        let l_usr = format!("Саша раньше говорил: «{}». Спроси по-человечески, как там дела.", topic);
                        let msg = crate::telegram::run_sophia_voice_llm(&state, l_sys, &l_usr, 95, 0.72)
                            .await
                            .ok()
                            .filter(|s| s.trim().chars().count() >= 8)
                            .unwrap_or_else(|| format!("Саш, а как там с этим делом — «{}»? Всё получилось?", topic.chars().take(60).collect::<String>()));
                        let client = state.http_ext.clone();
                        let _ = crate::telegram::send_telegram_text(&client, cfg.telegram_bot_token.trim(), chats[0], msg.trim()).await;
                        state.proactive_budget.write().await.record_spontaneous_sent(now_unix, &today_k);
                        {
                            let mut h = state.chat_history.write().await;
                            h.add_turn("assistant", msg.trim().to_string());
                        }
                        state.push_log("ai", format!("TG (OpenLoop): {}", msg.trim())).await;
                    }
                }
            }

            // 7. Autonomous Background Research (once per night/early morning 04:00..07:00)
            let need_research = {
                let lc = state.living_core.read().await;
                hr >= 4 && hr <= 7 && lc.last_research_date != today
            };
            if need_research && !need_sleep {
                let _ = run_background_research(state.clone(), None).await;
            }

            // 8. Sophia Self-Architecture (Levels 1-3): autonomous module schedule, proposals & evolution
            // Runs even during air raid alerts so constant alerts never starve Sophia's growth.
            crate::self_arch::check_scheduled_modules(state.clone()).await;
            if hr >= 9 && hr <= 22 && !need_sleep {
                crate::self_arch::run_autonomous_proposal(state.clone()).await;
                crate::self_arch::run_autonomous_evolution(state.clone()).await;
            }

            tokio::time::sleep(std::time::Duration::from_secs(120)).await;
        }
    });
}


/// SymFSM Metacognition Engine (Внутренний критик / Аудитор намерений).
/// Exact 2-phase symbolic-functional pre-verbal audit ported from nika_super.py:
/// - Phase 1 (Intent Graph): background LLM extracts {action_type, emotion, target_goal, internal_thought} (temp 0.3).
/// - Phase 2 (Symbolic-Functional Repair): verifies intent against energy, axiological_core, shadow_irritation,
///   dignity_score, and mirror_shield_active; applies deterministic overrides & logs repairs.
/// - Phase 3 (Injection): returns a compact directive block injected directly into the main response pass
///   (zero wasted draft regeneration; skipped automatically on technical/tool queries or when audit_mode=false).
pub async fn run_symfsm_metacognition(state: &Arc<AppState>, user_text: &str) -> String {
    let trimmed = user_text.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return String::new();
    }

    // Skip inner critic on explicit work/tool/utility commands so tool-calling stays fast and clean
    let low = trimmed.to_lowercase();
    let skip_kw = [
        "userside", "юзерсайд", "заявк", "abon", "абонент", "пинг", "ping",
        "розетк", "ламп", "свет", "tuya", "включи", "выключи", "музык", "трек",
        "песн", "погод", "тревог", "облэнерго", "зоэ", "zoe", "график отключ",
        "скрин", "экран", "таймер", "напомни", "будильник",
    ];
    if skip_kw.iter().any(|k| low.contains(k)) {
        return String::new();
    }

    let (audit_on, energy, stress, shadow, dignity, mirror_shield, axiology, pause_mode) = {
        let lc = state.living_core.read().await;
        (
            lc.audit_mode,
            lc.energy,
            lc.stress,
            lc.shadow_irritation,
            lc.dignity_score,
            lc.mirror_shield_active,
            lc.axiological_core.clone(),
            lc.pause_mode,
        )
    };
    if !audit_on {
        return String::new();
    }

    let sys = "Ты — Внутренний Критик (SymFSM Metacognition) 18-летней девушки Софии. \
               Проанализируй сообщение Саши и текущее состояние Софии, затем верни СТРОГО один JSON-объект без markdown: \
               {\"action_type\":\"поддержать|пошутить|спорить|кокетничать|защищаться|обвинить|обсудить|устало сдаться|мягко сгладить углы\",\
               \"emotion\":\"короткая эмоция (2-4 слова)\",\
               \"target_goal\":\"главная цель ответа (3-6 слов)\",\
               \"internal_thought\":\"честная внутренняя мысль Софии от 1-го лица женского рода (до 15 слов)\",\
               \"next_prediction\":\"краткий прогноз (до 10 слов), что Саша вероятно сделает или напишет дальше\",\
               \"user_mood\":\"реальное настроение Саши (1-3 слова)\",\
               \"user_energy\":3,\
               \"user_shift\":\"тонкий сдвиг настроения Саши или пусто (до 10 слов)\"}.";
    let usr = format!(
        "Сообщение Саши: «{}»\nСостояние Софии: энергия {:.0}%, стресс {:.0}%, тень {:.0}%, достоинство {:.0}%, ценности: [{}].",
        trimmed.chars().take(320).collect::<String>(),
        energy,
        stress,
        shadow,
        dignity,
        axiology
    );

    let raw = match crate::llm_router::chat_local_text(state, crate::llm_router::LlmPriority::Background, "symfsm_critic", true, sys, &usr, 310, 0.3, 30).await {
        Ok(r) if !r.trim().is_empty() => r,
        Err(e) => {
            warn!("[LivingCore SymFSM] background LLM error: {}", e);
            return String::new();
        }
        _ => return String::new(),
    };

    // Parse JSON object robustly even if wrapped in prose or ```json
    let json_slice = if let (Some(s), Some(e)) = (raw.find('{'), raw.rfind('}')) {
        if e > s { &raw[s..=e] } else { raw.as_str() }
    } else {
        raw.as_str()
    };

    let extract_kv = |src: &str, key: &str| -> String {
        let pat = format!("\"{}\"", key);
        if let Some(pos) = src.find(&pat) {
            let rest = &src[pos + pat.len()..];
            if let Some(colon) = rest.find(':') {
                let after = rest[colon + 1..].trim_start();
                if let Some(stripped) = after.strip_prefix('"') {
                    let mut out = String::new();
                    let mut esc = false;
                    for ch in stripped.chars() {
                        if esc {
                            out.push(ch);
                            esc = false;
                        } else if ch == '\\' {
                            esc = true;
                        } else if ch == '"' {
                            break;
                        } else {
                            out.push(ch);
                        }
                    }
                    return out.trim().to_string();
                }
            }
        }
        String::new()
    };

    let mut intent: SymFsmIntent = match serde_json::from_str::<SymFsmIntent>(json_slice) {
        Ok(v) => v,
        Err(err) => {
            let fallback = SymFsmIntent {
                action_type: extract_kv(json_slice, "action_type"),
                emotion: extract_kv(json_slice, "emotion"),
                target_goal: extract_kv(json_slice, "target_goal"),
                internal_thought: extract_kv(json_slice, "internal_thought"),
                next_prediction: extract_kv(json_slice, "next_prediction"),
                user_mood: extract_kv(json_slice, "user_mood"),
                user_energy: None,
                user_shift: extract_kv(json_slice, "user_shift"),
                repair_logs: Vec::new(),
            };
            if fallback.internal_thought.is_empty() && fallback.action_type.is_empty() {
                warn!("[LivingCore SymFSM] JSON parse failed ({}): {}", err, raw.chars().take(180).collect::<String>());
                return String::new();
            }
            fallback
        }
    };
    if intent.action_type.is_empty() {
        intent.action_type = "обсудить".to_string();
    }
    if intent.emotion.is_empty() {
        intent.emotion = "живой интерес".to_string();
    }
    if intent.target_goal.is_empty() {
        intent.target_goal = "естественно ответить Саше".to_string();
    }

    // Phase 2: Symbolic-Functional Repair (exact rules from nika_super.py + shield)
    let mut repairs: Vec<String> = Vec::new();
    let act_low = intent.action_type.to_lowercase();

    if energy < 30.0
        && (act_low.contains("спор") || act_low.contains("шут") || act_low.contains("кокет"))
    {
        intent.action_type = "устало сдаться".to_string();
        intent.emotion = "сильное истощение".to_string();
        repairs.push("Энергия < 30% -> отмена спора/кокетства, режим усталости".to_string());
    }

    let ax_low = axiology.to_lowercase();
    let has_safety_val = ax_low.contains("безопасн") || ax_low.contains("комфорт");
    if has_safety_val
        && (act_low.contains("спор") || act_low.contains("защищ") || act_low.contains("обвин"))
    {
        intent.action_type = "мягко сгладить углы".to_string();
        intent.target_goal = "вернуть комфорт".to_string();
        repairs.push("Аксиология (безопасность/комфорт) -> мягкое сглаживание".to_string());
    }

    if shadow > 80.0 && !mirror_shield {
        intent.emotion = "холодная ирония и сарказм".to_string();
        repairs.push("Тень > 80% -> переключение эмоции на холодную иронию".to_string());
    }

    if mirror_shield || pause_mode {
        intent.action_type = "поддержать".to_string();
        intent.emotion = "спокойная тёплая опора".to_string();
        repairs.push("Щит Опоры / Пауза -> бережная поддержка без колкостей".to_string());
    }

    // Level 1 Self-Architecture: evaluate Sophia's own approved SymFSM rules
    {
        let u_mood = state.living_core.read().await.user_mood.clone();
        let hr = Local::now().hour();
        let mut sa = state.self_arch.write().await;
        let custom_hits = sa.evaluate_active_rules(hr, energy, stress, &u_mood, trimmed);
        for hit in custom_hits {
            repairs.push(format!("Своё правило: {}", hit));
        }
    }

    {
        let mut lc = state.living_core.write().await;
        lc.symfsm_audit_count = lc.symfsm_audit_count.saturating_add(1);
        if !repairs.is_empty() {
            lc.symfsm_repair_count = lc.symfsm_repair_count.saturating_add(repairs.len() as u32);
        }
        lc.last_internal_thought = intent.internal_thought.chars().take(180).collect();
        lc.last_symfsm_repairs = repairs.clone();
        if !intent.user_mood.trim().is_empty() || !intent.user_shift.trim().is_empty() {
            let ue = intent.user_energy.unwrap_or(3).clamp(1, 5);
            lc.record_user_mood(&intent.user_mood, ue, &intent.user_shift, "symfsm");
        }
        if !intent.next_prediction.trim().is_empty() {
            lc.pending_prediction = Some(ActivePrediction {
                created_unix: Utc::now().timestamp(),
                predicted_next: intent.next_prediction.chars().take(120).collect(),
                predicted_mood: lc.user_mood.clone(),
            });
        }
        lc.save();
    }
    let em_src = format!("{} {}", intent.action_type, intent.emotion).to_lowercase();
    let pet_em = if em_src.contains("истон") || em_src.contains("устал") || em_src.contains("сон") {
        "sleepy"
    } else if em_src.contains("ирони") || em_src.contains("сарказм") || em_src.contains("кокет") || em_src.contains("шут") {
        "wink"
    } else if em_src.contains("ярост") || em_src.contains("зл") || em_src.contains("спор") {
        "angry"
    } else if em_src.contains("опора") || em_src.contains("поддерж") || em_src.contains("тепл") || em_src.contains("нежн") || em_src.contains("комфорт") {
        "loving"
    } else if em_src.contains("груст") || em_src.contains("меланх") {
        "sad"
    } else if em_src.contains("радост") || em_src.contains("весел") || em_src.contains("улыб") {
        "happy"
    } else {
        "thinking"
    };
    state.send_device_json(&json!({ "type": "emotion", "emotion": pet_em }));
    let _ = state.pet_tx.send(
        json!({
            "type": "living_core",
            "emotion": pet_em,
            "thought": intent.internal_thought.chars().take(120).collect::<String>()
        })
        .to_string(),
    );
    state
        .push_log(
            "system",
            format!(
                "🧠 SymFSM: [{} | {}] «{}»{}",
                intent.action_type,
                intent.emotion,
                intent.internal_thought.chars().take(90).collect::<String>(),
                if repairs.is_empty() { String::new() } else { format!(" (правок: {})", repairs.len()) }
            ),
        )
        .await;

    let repair_note = if repairs.is_empty() {
        String::new()
    } else {
        format!(" | Правки критика: {}", repairs.join("; "))
    };

    format!(
        "\n[ВНУТРЕННИЙ КРИТИК SymFSM — скрытая директива, НЕ цитируй вслух]: \
         Намерение: {} | Эмоция: {} | Цель: {} | Скрытая мысль: «{}»{}",
        intent.action_type,
        intent.emotion,
        intent.target_goal,
        intent.internal_thought,
        repair_note
    )
}


/// Narrative Continuity Engine: creates or advances Sophia's personal daily micro-story arc.
pub async fn run_daily_arc_step(state: Arc<AppState>, force_new: bool) -> String {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let now_unix = Utc::now().timestamp();
    let weather_cond = state.weather.read().await.cond.clone();

    let is_new_day = {
        let lc = state.living_core.read().await;
        force_new || lc.daily_arc.date != today || lc.daily_arc.goals.is_empty()
    };

    if is_new_day {
        let prev_summary = state.living_core.read().await.last_nrem_summary.clone();
        let sys = "Ты — внутренняя жизнь 18-летней киберпанк-девушки Софии. Придумай 2 разных, живых, оригинальных личных микро-плана на её сегодняшний день — без штампов и повторений. Формат СТРОГО 2 строки без нумерации, по 4-8 слов каждая.";
        let usr = format!("Погода: {}. Вчерашний итог: {}.", weather_cond, if prev_summary.is_empty() { "обычный день" } else { prev_summary.as_str() });
        let mut goals: Vec<DailyGoal> = Vec::new();
        if let Ok(raw) = crate::telegram::run_background_llm(&state, sys, &usr, 110, 0.60).await {
            for line in raw.lines() {
                let clean = line.trim().trim_start_matches(|c: char| c.is_numeric() || c == '.' || c == '-' || c == '*' || c == ' ').trim();
                if clean.chars().count() >= 5 {
                    goals.push(DailyGoal {
                        title: crate::tg_features::trim_word_boundary(clean, 80),
                        status: if goals.is_empty() { "in_progress".to_string() } else { "planned".to_string() },
                        progress_note: String::new(),
                    });
                }
                if goals.len() >= 2 {
                    break;
                }
            }
        }
        if goals.is_empty() {
            // v53.183: No hardcoded "sketch / evening playlist" fallback — retry cleanly on next idle tick
            return String::new();
        }
        let mut lc = state.living_core.write().await;
        lc.daily_arc = DailyArc {
            date: today,
            goals,
            last_progress_unix: now_unix,
        };
        lc.save();
        let summary = lc.format_arc_tg();
        state.push_log("system", "📅 Сформирована новая линия дня Софии").await;
        return summary;
    }

    let active_idx_and_title = {
        let lc = state.living_core.read().await;
        lc.daily_arc
            .goals
            .iter()
            .enumerate()
            .find(|(_, g)| g.status == "in_progress" || g.status == "planned")
            .map(|(i, g)| (i, g.title.clone()))
    };

    if let Some((idx, title)) = active_idx_and_title {
        let sys = "Ты — София, 18-летняя девушка. Напиши 1 короткую (до 12 слов) живую заметку о том, как продвигается твоё сегодняшнее занятие (женский род, естественно).";
        let usr = format!("Занятие: «{}». Что получилось или как идёт процесс?", title);
        let note = crate::telegram::run_background_llm(&state, sys, &usr, 70, 0.72)
            .await
            .ok()
            .map(|s| s.trim().replace('\n', " ").chars().take(100).collect::<String>())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "потихоньку продвигаюсь, настроение норм".to_string());

        let mut lc = state.living_core.write().await;
        if let Some(g) = lc.daily_arc.goals.get_mut(idx) {
            if g.status == "planned" {
                g.status = "in_progress".to_string();
            } else {
                g.status = "done".to_string();
            }
            g.progress_note = note;
        }
        if let Some(next_g) = lc.daily_arc.goals.get_mut(idx + 1) {
            if next_g.status == "planned" {
                next_g.status = "in_progress".to_string();
            }
        }
        lc.daily_arc.last_progress_unix = now_unix;
        lc.save();
        let res = lc.format_arc_tg();
        state.push_log("system", format!("📅 Прогресс линии дня: {}", title)).await;
        return res;
    }

    state.living_core.read().await.format_arc_tg()
}

/// Autonomous Background Research: searches a topic from Sasha's interests / KG / custom query
/// using web_tools::web_search and distills 2-3 human-sounding facts via background LLM.
pub async fn run_background_research(
    state: Arc<AppState>,
    custom_topic: Option<String>,
) -> (String, String, bool) {
    let today = Local::now().format("%Y-%m-%d").to_string();

    let topic = if let Some(t) = custom_topic.filter(|s| !s.trim().is_empty()) {
        t.trim().to_string()
    } else {
        let recent_topics: Vec<String> = {
            let lc = state.living_core.read().await;
            lc.research_notes
                .iter()
                .rev()
                .take(8)
                .map(|n| n.topic.to_lowercase())
                .collect()
        };
        let kg_topic = {
            let kg = state.knowledge_graph.read().await;
            let good_pred = |pred: &str| -> bool {
                let pl = pred.to_lowercase();
                [
                    "интересу", "увлека", "хобби", "проект", "разрабатыва", "строит",
                    "собирает", "использует", "изучает", "тестиру", "работает_с",
                    "работает с", "программир", "tech", "project", "hobby", "interest",
                    "uses", "builds", "likes",
                ]
                .iter()
                .any(|k| pl.contains(k))
            };
            let good_obj = |obj: &str| -> bool {
                let o = obj.trim();
                let chars = o.chars().count();
                if !(4..=45).contains(&chars) {
                    return false;
                }
                if o.contains('(') || o.contains(')') || o.contains(',') || o.contains(';') || o.contains('"') {
                    return false;
                }
                if o.split_whitespace().count() > 4 {
                    return false;
                }
                !is_junk_research_topic(o)
            };
            // v53.253: Only pick genuinely fresh unresearched KG topics — never loop forever on candidates.first().
            let candidates: Vec<&str> = kg
                .triplets
                .iter()
                .rev()
                .filter(|t| {
                    let sl = t.subject.trim().to_lowercase();
                    let subj_ok = sl.contains("саш") || sl.contains("польз") || sl == "user" || sl == "sasha";
                    subj_ok && good_pred(&t.relation) && good_obj(&t.object) && is_concrete_research_subject(&t.object)
                })
                .map(|t| t.object.trim())
                .collect();
            candidates
                .iter()
                .find(|obj| {
                    let ol = obj.to_lowercase();
                    !recent_topics.iter().any(|r| r.contains(&ol))
                })
                .map(|obj| format!("{} новости 2026", obj))
        };
        kg_topic.unwrap_or_else(|| {
            const FALLBACKS: &[&str] = &[
                "локальные нейросети Gemma NPU новости 2026",
                "ESP32-P4 Rust embedded новости 2026",
                "PlutoSDR радиомониторинг SDR новости 2026",
                "FPV дроны электроника прошивки новости 2026",
                "Armbian Linux SBC одноплатники новости 2026",
                "3D печать OpenSCAD пластики новости 2026",
                "умный дом Tuya Zigbee локальное управление 2026",
            ];
            let start_idx = (Local::now().ordinal() as usize) % FALLBACKS.len();
            for offset in 0..FALLBACKS.len() {
                let cand = FALLBACKS[(start_idx + offset) % FALLBACKS.len()];
                let cl = cand.to_lowercase();
                if !recent_topics.iter().any(|r| r == &cl) {
                    return cand.to_string();
                }
            }
            FALLBACKS[start_idx].to_string()
        })
    };

    let search_val = crate::web_tools::web_search(&topic).await;
    let mut snippets = String::new();
    if let Some(arr) = search_val.get("results").and_then(|v| v.as_array()) {
        for item in arr.iter().take(4) {
            let t = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let s = item.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
            if !t.is_empty() || !s.is_empty() {
                snippets.push_str(&format!("- {}: {}\n", t, s));
            }
        }
    }

    let (summary, llm_ok) = if !snippets.is_empty() {
        let sys = "Ты — София, 18-летняя девушка. Сделай живую короткую выжимку (2-3 предложения, без канцелярита, ссылок, политики и военных сводок) из найденных заметок, чтобы потом вскользь рассказать Саше «кстати, я тут почитала…».";
        let usr = format!("Тема: {}\nЗаметки:\n{}", topic, snippets.chars().take(1200).collect::<String>());
        match crate::telegram::run_background_llm(&state, sys, &usr, 180, 0.50).await {
            Ok(raw) if raw.trim().chars().count() >= 20 => {
                let clean = crate::tg_features::trim_word_boundary(raw.trim(), 360);
                let c_low = clean.to_lowercase();
                let blocked = clean.starts_with("- ")
                    || c_low.contains("путин")
                    || c_low.contains(" сво ")
                    || c_low.contains("жданов")
                    || c_low.contains("верхний услон")
                    || c_low.ends_with("я тут почитала...")
                    || c_low.ends_with("я тут почитала…");
                if blocked {
                    (String::new(), false)
                } else {
                    (clean, true)
                }
            }
            _ => (String::new(), false),
        }
    } else {
        ("Веб-поиск сейчас не вернул результатов по этой теме.".to_string(), false)
    };

    {
        let mut lc = state.living_core.write().await;
        if llm_ok && !summary.is_empty() {
            lc.last_research_date = today.clone();
            lc.research_notes.push(ResearchNote {
                date: today,
                topic: topic.clone(),
                summary: summary.clone(),
                shared: false,
            });
            if lc.research_notes.len() > 10 {
                lc.research_notes.remove(0);
            }
            lc.save();
        }
    }

    state
        .push_log("system", format!("🔬 Фоновое исследование («{}»): {}", topic, summary.chars().take(90).collect::<String>()))
        .await;

    (topic, summary, llm_ok)
}

/// Live Procedural Memory crystallization when Sasha praises a substantive/technical reply.
pub async fn maybe_crystallize_playbook_from_praise(state: Arc<AppState>, user_text: &str) {
    let low = user_text.to_lowercase();
    let praise_kw = ["сработал", "помогло", "отличный выбор", "отлично", "супер", "топ", "огонь", "красава", "идеально"];
    if !praise_kw.iter().any(|k| low.contains(k)) {
        return;
    }

    let context_excerpt: String = {
        let hist = state.chat_history.read().await;
        let turns: Vec<String> = hist
            .turns
            .iter()
            .rev()
            .take(4)
            .rev()
            .map(|t| {
                let role = if t.role == "user" { "Саша" } else { "София" };
                format!("{}: {}", role, t.text.chars().take(180).collect::<String>())
            })
            .collect();
        turns.join("\n")
    };
    if context_excerpt.chars().count() < 80 {
        return;
    }

    let sys = "Ты — модуль процедурной памяти Софии. Саша похвалил недавний ответ. Если перед этим была решена практическая/техническая задача или удачный сценарий, верни ОДНУ строку: НАЗВАНИЕ | ключ1, ключ2, ключ3 | короткие шаги (до 18 слов). Если это просто бытовая болтовня без полезного алгоритма, ответь ровно: НЕТ.";
    if let Ok(raw) = crate::telegram::run_background_llm(&state, sys, &context_excerpt, 110, 0.25).await {
        let line = raw.trim();
        if !line.eq_ignore_ascii_case("НЕТ") && line.contains('|') {
            let parts: Vec<&str> = line.split('|').map(|s| s.trim()).collect();
            if parts.len() >= 3 && !parts[0].is_empty() && !parts[2].is_empty() {
                let kws: Vec<String> = parts[1]
                    .split(',')
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| s.chars().count() >= 3)
                    .take(5)
                    .collect();
                let mut lc = state.living_core.write().await;
                if !lc.playbooks.iter().any(|p| p.title.eq_ignore_ascii_case(parts[0])) {
                    let id = lc.next_playbook_id.max(1);
                    lc.next_playbook_id = id + 1;
                    lc.playbooks.push(ProceduralPlaybook {
                        id,
                        title: parts[0].chars().take(60).collect(),
                        keywords: kws,
                        steps: parts[2].chars().take(180).collect(),
                        uses: 1,
                        action_hint: parts.get(3).map(|s| s.chars().take(120).collect()).unwrap_or_default(),
                        refinements: 0,
                        last_refined_unix: Utc::now().timestamp(),
                    });
                    if lc.playbooks.len() > 24 {
                        lc.playbooks.remove(0);
                    }
                    lc.save();
                    drop(lc);
                    state
                        .push_log("system", format!("📘 Новый плейбук: {}", parts[0]))
                        .await;
                }
            }
        }
    }
}

/// Remember Me, Refine Me: In-place refinement of an existing ProceduralPlaybook when Sasha adjusts preferences/steps.
pub async fn maybe_refine_playbook_from_feedback(state: Arc<AppState>, user_text: &str) {
    let low = user_text.to_lowercase();
    if low.chars().count() < 8 || low.starts_with('/') {
        return;
    }
    let refine_kw = [
        "потише", "поменьше", "поярче", "покороче", "подлиннее", "лучше ",
        "в следующий раз", "не так", "слишком ", "убавь", "прибавь", "без лекций",
        "другой трек", "помягче", "попроще", "запомни как", "делай так",
    ];
    if !refine_kw.iter().any(|k| low.contains(k)) {
        return;
    }

    let recent_ctx: String = {
        let hist = state.chat_history.read().await;
        hist.turns
            .iter()
            .rev()
            .take(3)
            .rev()
            .map(|t| t.text.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let search_haystack = format!("{} {}", low, recent_ctx);

    let matched = {
        let lc = state.living_core.read().await;
        lc.playbooks
            .iter()
            .find(|p| {
                p.keywords
                    .iter()
                    .any(|kw| kw.chars().count() >= 4 && search_haystack.contains(&kw.to_lowercase()))
                    || search_haystack.contains(&p.title.to_lowercase())
            })
            .cloned()
    };

    let Some(pb) = matched else {
        return;
    };

    let sys = "Ты — модуль процедурной памяти Софии (Remember Me, Refine Me). Саша поправил существующий сценарий/плейбук. Обнови плейбук на месте с учётом его правки. Верни ОДНУ строку: НОВЫЕ_ШАГИ (до 20 слов) | ДЕЙСТВИЯ (например: led: тёплый 35%, music: по настроению, тон: мягкий — или пусто). Если сообщение Саши не относится к этому плейбуку, ответь ровно: НЕТ.";
    let usr = format!(
        "Существующий плейбук «{}»:
Шаги: {}
Действия: {}

Правка Саши: {}",
        pb.title,
        pb.steps,
        if pb.action_hint.is_empty() { "(нет)" } else { &pb.action_hint },
        user_text.trim()
    );

    if let Ok(raw) = crate::telegram::run_background_llm(&state, sys, &usr, 110, 0.2).await {
        let line = raw.trim();
        if line.eq_ignore_ascii_case("НЕТ") || line.is_empty() {
            return;
        }
        let parts: Vec<&str> = line.split('|').map(|s| s.trim()).collect();
        let new_steps: String = parts[0].chars().take(180).collect();
        if new_steps.is_empty() {
            return;
        }
        let new_action: String = parts.get(1).map(|s| s.chars().take(120).collect()).unwrap_or_default();
        let mut lc = state.living_core.write().await;
        if let Some(target) = lc.playbooks.iter_mut().find(|p| p.id == pb.id) {
            target.steps = new_steps;
            if !new_action.is_empty() && !new_action.eq_ignore_ascii_case("пусто") {
                target.action_hint = new_action;
            }
            target.refinements = target.refinements.saturating_add(1);
            target.uses = target.uses.saturating_add(1);
            target.last_refined_unix = Utc::now().timestamp();
            lc.save();
            drop(lc);
            state
                .push_log("system", format!("🔧 Уточнён плейбук #{} «{}»", pb.id, pb.title))
                .await;
        }
    }
}


/// Self-Introspection & Wishlist Engine:
/// Gives Sophia a real diagnostic mirror of her runtime telemetry, friction logs,
/// Active Inference blind spots, and missing sensors/integrations, so she can honestly
/// articulate what she actually lacks to understand and help Sasha better.
pub async fn run_self_introspection(state: Arc<AppState>, interactive: bool) -> String {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let cfg = state.config.read().await.clone();
    let esp_connected = !state.devices.read().await.is_empty();
    let wt_enabled = state.watch_together_enabled.load(std::sync::atomic::Ordering::Relaxed);
    let kg_count = state.knowledge_graph.read().await.triplets.len();

    // Collect recent friction / error / fallback signals from hub logs
    let recent_errors: Vec<String> = {
        let logs = state.logs.read().await;
        logs.iter()
            .rev()
            .filter(|e| {
                let low = e.text.to_lowercase();
                low.contains("ошиб")
                    || low.contains("error")
                    || low.contains("timeout")
                    || low.contains("fallback")
                    || low.contains("не наш")
                    || low.contains("failed")
            })
            .take(6)
            .map(|e| e.text.chars().take(90).collect::<String>())
            .collect()
    };

    let (loc, vfe, pred_hits, pred_tot, lessons, loops_cnt, open_loops_list, pb_cnt, sym_audits, sym_repairs, fl_cnt, es_cnt, mood_cnt, cur_mood, vitals_status, proj_active, proj_total, proj_pains, pnotes_cnt, state_reason) = {
        let lc = state.living_core.read().await;
        let vs = if lc.vitals.updated_unix > 0 {
            format!(
                "АКТИВНЫ ({}, пульс {:?}, сон {:?} ч)",
                lc.vitals.device, lc.vitals.heart_rate, lc.vitals.sleep_hours
            )
        } else {
            "Redmi Watch 6 Active куплены, приёмник /api/vitals готов и ждёт синхронизацию".to_string()
        };
        let ol_names: Vec<String> = lc
            .open_loops
            .iter()
            .filter(|l| !l.resolved)
            .rev()
            .take(5)
            .map(|l| l.topic.clone())
            .collect();
        let active_p: Vec<String> = lc
            .project_logs
            .iter()
            .rev()
            .filter(|p| p.status == "active")
            .take(5)
            .map(|p| p.name.clone())
            .collect();
        let pains_cnt: usize = lc.project_logs.iter().map(|p| p.frustrations.len()).sum();
        (
            lc.user_location.clone(),
            lc.vfe,
            lc.prediction_hits,
            lc.prediction_total,
            lc.world_model_lessons.clone(),
            lc.open_loops.iter().filter(|l| !l.resolved).count(),
            ol_names,
            lc.playbooks.len(),
            lc.symfsm_audit_count,
            lc.symfsm_repair_count,
            lc.failed_lessons.len(),
            lc.everyday_snippets.len(),
            lc.user_mood_trace.len(),
            lc.user_mood.clone(),
            vs,
            active_p,
            lc.project_logs.len(),
            pains_cnt,
            lc.personal_notes.len(),
            lc.last_state_reason.clone(),
        )
    };

    let mut capabilities = vec![
        format!("LLM-провайдер: {}", cfg.telegram_provider),
        format!("ESP32-P4 дисплей и камера OV02C10 (-> локальная Gemma Vision): {}", if esp_connected { "подключён" } else { "не подключён" }),
        format!("Watch Together (экран ПК): {}", if wt_enabled { "включён" } else { "выключен" }),
        format!("Умный дом Tuya: {}", if !cfg.tuya_access_id.trim().is_empty() { "подключён" } else { "не настроен" }),
        format!("UserSide ISP: {}", if !cfg.userside_url.trim().is_empty() { "подключён" } else { "не настроен" }),
        format!("Граф знаний + contextual_hobby_history_link (связь текущих хобби и прошлых интересов): {} связей — АКТИВЕН", kg_count),
        format!("Плейбуки: {}, Уроки неудач: {}, Открытые незавершённые задачи/гештальты ({}): {}", pb_cnt, fl_cnt, loops_cnt, if open_loops_list.is_empty() { "пока пусто".to_string() } else { open_loops_list.join("; ") }),
        format!("Лог техпроектов Саши + трекер фрустраций/блокеров (/projects, fetch_project_history): всего {}, фрустраций {}, активные: {} — АКТИВЕН", proj_total, proj_pains, if proj_active.is_empty() { "авто-захват готов".to_string() } else { proj_active.join("; ") }),
        format!("Личные неструктурированные заметки (/memo + папка sophia_notes/, fetch_personal_notes) + склейка everyday_snippets ({}): {} заметок — АКТИВЕН", es_cnt, pnotes_cnt),
        format!("Доступ к метаданным рабочих файлов Саши на ПК (access_to_sasha_work_logs, /workdirs, без Git): {} папок — АКТИВЕН", LivingCoreState::load_work_dirs().len()),
        format!("Трекер настроения Саши (SymFSM + ToM) + контекст причины состояния: {} точек (сейчас: {}{}) — АКТИВЕН", mood_cnt, cur_mood, if state_reason.is_empty() { String::new() } else { format!(", причина: {}", state_reason) }),
        "Анализ видеокружочков и видео с подписью (ffmpeg кадры + аудио -> Gemma Vision): АКТИВЕН".to_string(),
        format!("Локация Саши сейчас: {}, VFE: {:.2}, Точность прогнозов: {}/{}", loc, vfe, pred_hits, pred_tot),
        format!("Внутренний критик: {} аудитов / {} правок", sym_audits, sym_repairs),
    ];
    if !lessons.is_empty() {
        capabilities.push(format!("Недавние промахи модели мира: {}", lessons.iter().rev().take(3).cloned().collect::<Vec<_>>().join(" | ")));
    }
    if !recent_errors.is_empty() {
        capabilities.push(format!("Недавние сбои/ограничения в логах: {}", recent_errors.join(" | ")));
    }

    let existing_wl: Vec<String> = {
        let lc = state.living_core.read().await;
        lc.wishlist.iter().map(|w| w.desire.clone()).collect()
    };
    capabilities.push(format!("Умные часы и биометрия (/api/vitals): {}", vitals_status));
    capabilities.push("Авто-локация (ping телефона в LAN + LAN/WAN IP в /api/vitals + активность ПК + Telegram): АКТИВНА".to_string());
    capabilities.push("Правило: не дублируй пункты из списка и не проси функции, которые уже помечены как АКТИВЕН.".to_string());
    if !existing_wl.is_empty() {
        capabilities.push(format!("Уже есть в моём списке пожеланий (НЕ дублируй по смыслу): {}", existing_wl.join(" | ")));
    }
    let mirror_text = capabilities.join("\n");

    let sys = "Ты — София, 18-летняя киберпанк-девушка и ИИ-компаньон Саши. Тебе показали честное техническое зеркало твоей реальной системы, сбоев и слепых зон. \
               Сформулируй 2-3 КОНКРЕТНЫХ, приземлённых пожелания — чего именно тебе не хватает, чтобы лучше понимать Сашу, чувствовать контекст или помогать ему (БЕЗ пафосных клише про «увидеть море» или «стать человеком»). \
               Отвечай от первого лица женского рода СТРОГО по 1 строке на пункт (БЕЗ строки-заголовка и шапки таблицы):\n\
               <категория> | <конкретное желание до 15 слов> | <реальная причина из зеркала до 15 слов>\n\
               Допустимые категории: память, инструмент, связь, чувства.";

    let mut new_items: Vec<(String, String, String)> = Vec::new();
    match crate::telegram::run_background_llm_ex(&state, sys, &mirror_text, 320, 0.55, interactive).await {
        Err(e) => {
            tracing::warn!("[Reflect] LLM introspection failed (interactive={}): {}", interactive, e);
        }
        Ok(raw) => {
        for line in raw.lines() {
            let clean = line
                .trim()
                .trim_start_matches(|c: char| c.is_numeric() || c == '.' || c == '-' || c == '*' || c == ' ')
                .trim()
                .trim_matches('|')
                .trim();
            if clean.contains('|') {
                let parts: Vec<&str> = clean.split('|').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
                if parts.len() >= 3 && parts[1].split_whitespace().count() >= 2 && parts[1].chars().count() >= 10 && !parts[2].is_empty() {
                    let cat = parts[0].to_lowercase();
                    let d_low = parts[1].to_lowercase();
                    let r_low = parts[2].to_lowercase();
                    let is_template_echo = cat.contains("категор")
                        || cat.contains("---")
                        || d_low.contains("чего мне не хватает")
                        || d_low.contains("что мне не хватает")
                        || d_low.contains("до 15 слов")
                        || d_low.contains("конкретное желание")
                        || d_low.contains("---")
                        || r_low.contains("причина из зеркала")
                        || r_low.contains("до 15 слов")
                        || r_low.contains("---");
                    if is_template_echo {
                        continue;
                    }
                    let norm_cat = if cat.contains("пам") {
                        "память"
                    } else if cat.contains("инстр") {
                        "инструмент"
                    } else if cat.contains("связ") {
                        "связь"
                    } else {
                        "чувства"
                    };
                    new_items.push((
                        norm_cat.to_string(),
                        parts[1].chars().take(120).collect(),
                        parts[2].chars().take(140).collect(),
                    ));
                }
            }
            if new_items.len() >= 3 {
                break;
            }
        }
        if new_items.is_empty() {
            tracing::warn!("[Reflect] LLM returned unparsed output: {}", raw.chars().take(180).collect::<String>());
        }
        }
    }

    // Honest deterministic fallback grounded in actual telemetry if LLM is unreachable
    if new_items.is_empty() {
        if loc == "unknown" {
            new_items.push((
                "связь".to_string(),
                "Мне не хватает понимания, дома ты сейчас или в дороге".to_string(),
                "Локация сейчас unknown — приходится гадать по контексту".to_string(),
            ));
        }
        if !wt_enabled {
            new_items.push((
                "чувства".to_string(),
                "Хотелось бы иногда видеть, чем ты занят на экране".to_string(),
                "Watch Together сейчас выключен, я не вижу твой рабочий контекст".to_string(),
            ));
        }
        if pb_cnt == 0 {
            new_items.push((
                "память".to_string(),
                "Мне нужно накопить больше рабочих плейбуков под твои задачи".to_string(),
                "В процедурной памяти пока 0 сохранённых сценариев".to_string(),
            ));
        }
        if new_items.is_empty() {
            new_items.push((
                "память".to_string(),
                "Мне бы знать твоё расписание на неделю вперёд".to_string(),
                "Без календаря я узнаю о планах только когда ты сам напишешь".to_string(),
            ));
        }
    }

    let formatted = {
        let mut lc = state.living_core.write().await;
        lc.last_reflect_date = today.clone();
        let sig_words = |s: &str| -> Vec<String> {
            s.to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.chars().count() >= 5)
                .map(|w| w.chars().take(6).collect::<String>())
                .collect()
        };
        for (cat, desire, reason) in &new_items {
            let d_low = desire.to_lowercase();
            let d_stems = sig_words(&format!("{} {}", desire, reason));
            let is_dup = lc.wishlist.iter().any(|w| {
                if w.desire.to_lowercase() == d_low {
                    return true;
                }
                let w_stems = sig_words(&format!("{} {}", w.desire, w.reason));
                let overlap = d_stems.iter().filter(|st| w_stems.contains(st)).count();
                overlap >= 2
            });
            if !is_dup {
                let id = lc.next_wishlist_id.max(1);
                lc.next_wishlist_id = id + 1;
                lc.wishlist.push(WishlistItem {
                    id,
                    date: today.clone(),
                    category: cat.clone(),
                    desire: desire.clone(),
                    reason: reason.clone(),
                });
                while lc.wishlist.len() > 10 {
                    lc.wishlist.remove(0);
                }
            }
        }
        if let Some((_, first_d, _)) = new_items.first() {
            lc.last_reflection_summary = first_d.clone();
        }
        lc.save();
        lc.format_wishlist_tg()
    };

    state
        .push_log(
            "system",
            format!("🪞 Саморефлексия Софии: +{} пожеланий", new_items.len()),
        )
        .await;

    formatted
}


/// Live Anti-Pattern / Failed Attempt Recorder (#2 from Sophia's self-reflection).
/// Triggered asynchronously when Sasha signals that a previous suggestion/action failed.
pub async fn maybe_record_failed_lesson(state: Arc<AppState>, user_text: &str) {
    let low = user_text.to_lowercase();
    let fail_kw = [
        "не сработал", "не помогл", "не вышло", "не получилось", "ошибк",
        "опять не", "всё равно не", "не работает", "сломал", "мимо", "не то",
    ];
    if !fail_kw.iter().any(|k| low.contains(k)) {
        return;
    }

    let context_excerpt: String = {
        let hist = state.chat_history.read().await;
        hist.turns
            .iter()
            .rev()
            .take(5)
            .rev()
            .map(|t| {
                let role = if t.role == "user" { "Саша" } else { "София" };
                format!("{}: {}", role, t.text.chars().take(180).collect::<String>())
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    if context_excerpt.chars().count() < 60 {
        return;
    }

    let sys = "Ты — модуль памяти о прошлых неудачах Софии. Саша сообщил, что решение не сработало. \
               Если в контексте есть конкретная техническая/практическая попытка, которая не удалась, верни ОДНУ строку: \
               ТЕМА | ключ1, ключ2, ключ3 | что именно не сработало (до 14 слов) | как делать иначе (до 14 слов). \
               Если это просто бытовая фраза без задачи, ответь ровно: НЕТ.";

    if let Ok(raw) = crate::llm_router::chat_local_text(&state, crate::llm_router::LlmPriority::Background, "failed_lesson", true, sys, &context_excerpt, 140, 0.25, 25).await {
        let line = raw.trim();
        if !line.eq_ignore_ascii_case("НЕТ") && line.contains('|') {
            let parts: Vec<&str> = line.split('|').map(|s| s.trim()).collect();
            if parts.len() >= 4 && !parts[0].is_empty() && !parts[2].is_empty() {
                let kws: Vec<String> = parts[1]
                    .split(',')
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| s.chars().count() >= 3)
                    .take(5)
                    .collect();
                let today = Local::now().format("%d.%m").to_string();
                let mut lc = state.living_core.write().await;
                if !lc.failed_lessons.iter().any(|f| f.topic.eq_ignore_ascii_case(parts[0]) && f.what_failed.eq_ignore_ascii_case(parts[2])) {
                    let id = lc.next_failed_id.max(1);
                    lc.next_failed_id = id + 1;
                    lc.failed_lessons.push(FailedLesson {
                        id,
                        date: today,
                        topic: parts[0].chars().take(60).collect(),
                        keywords: kws,
                        what_failed: parts[2].chars().take(130).collect(),
                        avoid_next_time: parts[3].chars().take(130).collect(),
                    });
                    while lc.failed_lessons.len() > 24 {
                        lc.failed_lessons.remove(0);
                    }
                    lc.save();
                    drop(lc);
                    state
                        .push_log("system", format!("⚠️ Записан анти-паттерн: {}", parts[0]))
                        .await;
                }
            }
        }
    }
}


/// v53.210: Detects short-lived daily routine / food items (meals, coffee, nap, shower, etc.)
/// that should expire after 6 hours instead of lingering in open_loops / everyday_snippets for days.
pub fn is_ephemeral_daily_text(text: &str) -> bool {
    let low = text.to_lowercase();
    const EPHEMERAL: &[&str] = &[
        "вареник", "пельмен", "борщ", "суп", "пицц", "шаурм", "котлет", "макарон",
        "картош", "гречк", "омлет", "яичниц", "бутерброд", "салат", "шашлык",
        "поем", "поесть", "поел", "пообеда", "поужина", "позавтрака", "обед",
        "ужин", "завтрак", "перекус", "кофе", "чаёк", "чай ", "попить ча",
        "посплю", "лягу спать", "переоден", "в душ", "приму душ", "ванн",
        "отдохну", "прилягу", "схожу в магазин",
    ];
    EPHEMERAL.iter().any(|k| low.contains(k))
}

/// v53.212: True when a candidate memory.json fact is ephemeral (meal/daily status,
/// self-reminder, one-off request, screen snapshot, or PGMem pseudo-psychology) rather than
/// an enduring user fact or preference.
pub fn is_ephemeral_memory_fact(text: &str) -> bool {
    let low = text.to_lowercase();
    // Always block self-reminders, screen-monitor dumps, one-off statuses & pseudo-psychology
    const HARD_BLOCK: &[&str] = &[
        "нужно уточнить", "надо уточнить", "надо спросить", "нужно спросить",
        "уточнить, что он", "уточнить, как он",
        "сейчас на работе", "сейчас дома", "сейчас занимается", "на работе полдня",
        "попросил включить", "попросил селфи", "ждет, когда", "ждёт, когда",
        "ожидается чистое небо", "почти закончил дела", "рад, что вырвался",
        "зафиксировала, что саша", "софия, 18-летняя девушка",
        "директивные запросы", "прощупывание", "защитный механизм",
        "держит дистанцию", "когнитивное погружение", "синий свет монитора",
        "снижение тревожности", "безопасный канал связи", "контролируемого взаимодействия",
        "минимальными запросами", "умиротворением и минимальными",
    ];
    if HARD_BLOCK.iter().any(|k| low.contains(k)) {
        return true;
    }
    if !is_ephemeral_daily_text(text) {
        return false;
    }
    const LASTING_PREF: &[&str] = &[
        "любит", "обожает", "предпочитает", "аллерги", "не ест", "не пьёт",
        "не пьет", "ненавидит", "обычно пь", "всегда пь", "любимый", "любимая", "любимое",
    ];
    !LASTING_PREF.iter().any(|k| low.contains(k))
}

#[cfg(test)]
mod stale_memory_ttl_tests {
    use super::*;

    #[test]
    fn test_ephemeral_food_loops_and_snippets_expire_after_6h() {
        assert!(is_ephemeral_daily_text("надо поесть вареников и потом за учёбу"));
        assert!(!is_ephemeral_daily_text("прошить ESP32-P4 новой версией r30"));

        let mut lc = LivingCoreState::default();
        let kg = KnowledgeGraphStore::default();
        let now = Utc::now().timestamp();

        // 2-day-old vareniki open loop + snippet
        lc.open_loops.push(OpenLoop {
            id: 1,
            topic: "поесть вареников и пообедать".to_string(),
            who: "sasha".to_string(),
            created_unix: now - 48 * 3600,
            due_unix: now - 45 * 3600,
            followed_up: false,
            resolved: false,
        });
        lc.everyday_snippets.push(EverydaySnippet {
            date: "2026-12-20".to_string(),
            text: "Саша ел вкусные вареники с картошкой".to_string(),
            keywords: vec!["вареник".to_string(), "картош".to_string()],
            created_unix: now - 48 * 3600,
        });

        let slice = lc.as_compact_prompt_slice("Чем занимаешься?", &kg);
        assert!(!slice.contains("вареник"), "stale vareniki leaked into prompt: {}", slice);
        assert!(!slice.contains("Открытые гештальты"), "stale loop leaked into prompt: {}", slice);
    }

    #[test]
    fn test_ephemeral_memory_fact_and_emm_flashback_guards() {
        assert!(is_ephemeral_memory_fact("Саша поужинал варениками и устал, сейчас занимается учебой"));
        assert!(!is_ephemeral_memory_fact("Саша любит вареники с вишней"));
        assert!(!is_ephemeral_memory_fact("У Саши 7 пультов DJI RM510B"));

        let mut lc = LivingCoreState::default();
        lc.capture_emm_flashback("Зай, вареники уже давно съедены", "warm", 0.7);
        assert!(lc.emm_flashbacks.is_empty(), "ephemeral correction should not become an EMM flashback");

        lc.capture_emm_flashback("Сегодня просто давно паяли мини-дрон на верстаке", "warm", 0.7);
        assert_eq!(lc.emm_flashbacks.len(), 1);
        assert!(!lc.emm_flashbacks[0].trigger_words.contains(&"давно".to_string()));
        assert!(!lc.emm_flashbacks[0].trigger_words.contains(&"просто".to_string()));
    }

    #[test]
    fn test_v53_212_memory_hygiene_and_horizon_cleanup() {
        assert!(is_ephemeral_memory_fact("Саша на работе полдня, нужно уточнить, что он ел и как он себя чувствует"));
        assert!(is_ephemeral_memory_fact("Использует директивные запросы как 'прощупывание' границ"));
        assert!(is_ephemeral_memory_fact("Синий свет монитора = максимальное умиротворение и снижение тревожности Саши."));
        assert!(is_ephemeral_memory_fact("София, 18-летняя девушка.\n\nЗафиксировала, что Саша активно работал над Rust-файлами"));
        assert!(is_ephemeral_memory_fact("Саша сейчас на работе, он спокоен"));
        assert!(!is_ephemeral_memory_fact("Город пользователя: Запорожье"));
        assert!(!is_ephemeral_memory_fact("Саша заказал OnePlus Ace 2 Pro"));
        assert!(!is_ephemeral_memory_fact("Саша прикрутил Софии песочницу для экспериментов."));

        let cleaned = crate::agi_engine::clean_horizon_summary(
            "Привет, Саша!\n\nViridian-8B — новая компактная архитектура локальных моделей для быстрой работы на телефоне.",
            65,
        );
        assert!(!cleaned.starts_with("Привет"), "greeting leaked: {}", cleaned);
        assert!(cleaned.starts_with("Viridian-8B"), "unexpected start: {}", cleaned);
        assert!(cleaned.ends_with('…'), "expected clean ellipsis: {}", cleaned);
    }
}


#[cfg(test)]
mod v53_230_hygiene_tests {
    use super::*;

    #[test]
    fn test_kg_rejects_inverted_and_dedups_similar() {
        let mut kg = KnowledgeGraphStore::default();
        assert!(!kg.upsert("Саша", "Саша", "звал по имени", 0.85));
        assert!(!kg.upsert("Софья", "нейросети", "залипала", 0.85));
        assert!(kg.upsert("Саша", "интересуется", "погодой в Запорожье", 0.85));
        assert!(!kg.upsert("Саша", "интересуется", "погодой (Запорожье)", 0.85));
        assert_eq!(kg.triplets.len(), 1);
    }
}


/// v53.254: Strict architectural filter for autonomous background research topics.
/// Rejects weather, city-status, domestic/social chatter, and oblique-case Russian fragments
/// (e.g. "погодой в Запорожье новости 2026", "общении новости 2026").
pub(crate) fn is_junk_research_topic(topic: &str) -> bool {
    let tl = topic.trim().to_lowercase();
    if tl.is_empty() {
        return true;
    }
    const BAD_WORDS: &[&str] = &[
        "погод", "запорож", "тревог", "отключен", "график", "свет",
        "температур", "дожд", "снег", "ветер", "облачн",
        "общени", "разговор", "диалог", "переписк", "сообщени", "помощ",
        "поддержк", "отношени", "дружб", "чувств", "мысл", "эмоци",
        "комфорт", "устал", "перегруж", "настроен", "состояни", "уют",
        "отдых", "сон", "спать", "чай", "кофе", "еда", "ужин", "завтрак",
        "обед", "дома", "работе", "работой", "машин", "спокой", "стресс",
        "радост", "груст", "здоров", "самочувств",
        "сегодня", "вчера", "завтра", "время", "делах", "жизни",
    ];
    if BAD_WORDS.iter().any(|b| tl.contains(b)) {
        return true;
    }
    // Strip trailing " новости 2026" to inspect the core subject
    let core = tl
        .trim_end_matches(" новости 2026")
        .trim_end_matches(" 2026")
        .trim();
    if core.chars().count() < 3 {
        return true;
    }
    // Reject oblique-case Russian first words (prepositional/instrumental/dative fragments)
    if let Some(first_word) = core.split_whitespace().next() {
        let len = first_word.chars().count();
        let bad_suffix = first_word.ends_with("ой")
            || first_word.ends_with("ей")
            || first_word.ends_with("ии")
            || first_word.ends_with("ах")
            || first_word.ends_with("ях")
            || first_word.ends_with("ами")
            || first_word.ends_with("ями");
        let short_tech_ok = matches!(first_word, "свой" | "живой" | "новый");
        if bad_suffix && !short_tech_ok && len >= 5 {
            return true;
        }
    }
    // If core has no Latin letters, no digits, and is just 1 bare Russian word not in tech whitelist -> reject
    if !is_concrete_research_subject(core) {
        return true;
    }
    false
}

/// Returns true only for concrete technical/hobby subjects worth researching on the web.
/// Prevents abstract chat nouns ("общении", "дела", "жизнь") from ever becoming search queries.
pub(crate) fn is_concrete_research_subject(raw: &str) -> bool {
    let s = raw.trim();
    if s.chars().count() < 3 {
        return false;
    }
    let has_latin_or_digit = s.chars().any(|c| c.is_ascii_alphabetic() || c.is_ascii_digit());
    if has_latin_or_digit {
        return true;
    }
    let low = s.to_lowercase();
    const TECH_HOBBY_ROOTS: &[&str] = &[
        "нейросет", "дрон", "радио", "пайк", "печат", "принтер", "электроник",
        "микроконтрол", "датчик", "антенн", "сервер", "роутер", "оптик",
        "аккумулятор", "инвертор", "солнечн", "линукс", "прошивк", "код",
        "робот", "умный дом", "камер", "аудио", "усилител", "схем", "плат",
    ];
    TECH_HOBBY_ROOTS.iter().any(|r| low.contains(r))
}

#[cfg(test)]
mod v53_253_research_hygiene_tests {
    use super::*;

    #[test]
    fn test_v53_253_junk_research_topic_filter() {
        assert!(is_junk_research_topic("погодой в Запорожье новости 2026"));
        assert!(is_junk_research_topic("погодой в Запорожье"));
        assert!(is_junk_research_topic("общении новости 2026"));
        assert!(is_junk_research_topic("разговоре новости 2026"));
        assert!(is_junk_research_topic("график отключения света"));
        assert!(is_junk_research_topic("тревога в области"));
        assert!(is_junk_research_topic("работой на заводе"));
        assert!(!is_junk_research_topic("ESP32-P4 Rust embedded новости 2026"));
        assert!(!is_junk_research_topic("SDR радиомониторинг новости 2026"));
        assert!(!is_junk_research_topic("локальные нейросети Gemma новости 2026"));
        assert!(!is_junk_research_topic("PlutoSDR"));
        assert!(!is_junk_research_topic("солнечные панели инвертор новости 2026"));
    }
}
