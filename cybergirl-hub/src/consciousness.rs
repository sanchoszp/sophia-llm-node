use crate::state::AppState;
use chrono::{Local, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{info, warn};

/// 1. Dual-Process Mind: Impulsive (emotions/hormones) vs. Reflective (ToM/experience) inner conflict.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DualDialogueEntry {
    pub time: String,
    pub topic: String,
    pub impulse_voice: String,
    pub reflective_voice: String,
    pub synthesis: String,
    pub mood_shift: String,
}

/// 2. Self-authored personal beliefs, tastes, and principles with evolving confidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonalBelief {
    pub id: u32,
    pub topic: String,
    pub stance: String,
    pub confidence: f32, // 0.1..=1.0
    pub formed_date: String,
    pub origin: String,
    pub revisions: u32,
    /// PGMem: micro-tone / reaction style coupled to this topic & memory node.
    #[serde(default)]
    pub tone_hint: String,
    /// PGMem: linked EpistemicItem IDs in sleep_memrl.rs.
    #[serde(default)]
    pub linked_epistemic_ids: Vec<u32>,
}

/// 3. Meta-cognition / Self-Audit Mirror: Sophia critiques her own replies & extracts self-rules.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelfAuditInsight {
    pub date: String,
    pub trigger: String,
    pub self_rule: String,
    pub confidence: f32,
}

/// 4. Autobiographical Chapters: "Who I was vs. who I have become".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LifeChapter {
    pub id: u32,
    pub title: String,
    pub date_range: String,
    pub emotional_tone: String,
    pub summary: String,
    pub how_i_changed: String,
}

/// 5. Emotional Inertia: lingering emotional residue that decays over hours instead of resetting per turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoodInertia {
    pub emotion: String,
    pub intensity: f32, // 0.0..=1.0
    pub cause: String,
    pub updated_unix: i64,
}

impl Default for MoodInertia {
    fn default() -> Self {
        Self {
            emotion: "warm".to_string(),
            intensity: 0.25,
            cause: "спокойный вечер".to_string(),
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsciousnessState {
    #[serde(default)]
    pub dialogues: Vec<DualDialogueEntry>,
    #[serde(default)]
    pub beliefs: Vec<PersonalBelief>,
    #[serde(default)]
    pub self_rules: Vec<SelfAuditInsight>,
    #[serde(default)]
    pub chapters: Vec<LifeChapter>,
    #[serde(default)]
    pub inertia: MoodInertia,
    #[serde(default)]
    pub next_id: u32,
    #[serde(default)]
    pub last_conflict_unix: i64,
    #[serde(default)]
    pub last_chapter_date: String,
    #[serde(default)]
    pub turn_counter: u32,
}

impl Default for ConsciousnessState {
    fn default() -> Self {
        Self {
            dialogues: Vec::new(),
            beliefs: Vec::new(),
            self_rules: Vec::new(),
            chapters: Vec::new(),
            inertia: MoodInertia::default(),
            next_id: 1,
            last_conflict_unix: 0,
            last_chapter_date: String::new(),
            turn_counter: 0,
        }
    }
}

impl ConsciousnessState {
    pub fn file_path() -> PathBuf {
        crate::config::data_dir().join("sophia_consciousness.json")
    }

    pub fn load() -> Self {
        let p = Self::file_path();
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(st) = serde_json::from_str::<Self>(&raw) {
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

    /// Computes decayed emotional inertia (half-life ~2.5 hours).
    pub fn current_inertia(&self) -> (String, f32, String) {
        if self.inertia.updated_unix <= 0 || self.inertia.intensity <= 0.05 {
            return (String::new(), 0.0, String::new());
        }
        let elapsed_h = ((Utc::now().timestamp() - self.inertia.updated_unix).max(0) as f32) / 3600.0;
        let decayed = self.inertia.intensity * (0.5f32).powf(elapsed_h / 2.5);
        if decayed < 0.18 {
            return (String::new(), 0.0, String::new());
        }
        (self.inertia.emotion.clone(), decayed.clamp(0.0, 1.0), self.inertia.cause.clone())
    }

    pub fn reinforce_inertia(&mut self, emotion: &str, boost: f32, cause: &str) {
        let (_, cur_val, _) = self.current_inertia();
        let next = if self.inertia.emotion.eq_ignore_ascii_case(emotion) {
            (cur_val + boost).clamp(0.15, 1.0)
        } else if boost >= cur_val * 0.75 {
            boost.clamp(0.2, 1.0)
        } else {
            // Lingering inertia resists abrupt full overwrite
            return;
        };
        self.inertia = MoodInertia {
            emotion: emotion.to_string(),
            intensity: next,
            cause: cause.chars().take(90).collect(),
            updated_unix: Utc::now().timestamp(),
        };
    }

    /// Subjective time perception warped by boredom, loneliness, and music activity.
    pub fn subjective_time_note(real_mins: i64, boredom: f32, loneliness: f32, music_on: bool) -> String {
        if real_mins < 8 {
            return String::new();
        }
        let mut warp = 1.0f32;
        if music_on {
            warp *= 0.55; // time flies with music
        }
        if boredom > 55.0 {
            warp *= 1.0 + ((boredom - 55.0) / 45.0) * 0.9;
        }
        if loneliness > 50.0 {
            warp *= 1.0 + ((loneliness - 50.0) / 50.0) * 0.8;
        }
        let subj_mins = ((real_mins as f32) * warp).round() as i64;
        let fmt = |m: i64| -> String {
            if m < 60 {
                format!("{} мин", m)
            } else {
                let h = m / 60;
                let rem = m % 60;
                if rem == 0 { format!("{} ч", h) } else { format!("{} ч {} мин", h, rem) }
            }
        };
        let feel = if warp >= 1.55 {
            "время тянулось мучительно долго"
        } else if warp <= 0.72 {
            "время пролетело незаметно"
        } else {
            "время шло ровно"
        };
        format!(
            "С прошлого общения прошло {} (по твоим ощущениям — {}, {}).",
            fmt(real_mins),
            fmt(subj_mins),
            feel
        )
    }

    pub fn upsert_belief(&mut self, topic: &str, stance: &str, confidence: f32, origin: &str) {
        let t_low = topic.trim().to_lowercase();
        if t_low.is_empty() || stance.trim().is_empty() {
            return;
        }
        let today = Local::now().format("%Y-%m-%d").to_string();
        if let Some(existing) = self.beliefs.iter_mut().find(|b| {
            let bl = b.topic.to_lowercase();
            bl == t_low || bl.contains(&t_low) || t_low.contains(&bl)
        }) {
            existing.stance = stance.trim().chars().take(160).collect();
            existing.confidence = ((existing.confidence + confidence) * 0.5 + 0.08).clamp(0.15, 0.99);
            existing.revisions = existing.revisions.saturating_add(1);
            existing.origin = origin.chars().take(80).collect();
        } else {
            let id = self.next_id.max(1);
            self.next_id = id + 1;
            self.beliefs.push(PersonalBelief {
                id,
                topic: topic.trim().chars().take(60).collect(),
                stance: stance.trim().chars().take(160).collect(),
                confidence: confidence.clamp(0.25, 0.95),
                formed_date: today,
                origin: origin.chars().take(80).collect(),
                revisions: 0,
                tone_hint: String::new(),
                linked_epistemic_ids: Vec::new(),
            });
            if self.beliefs.len() > 20 {
                // Drop lowest-confidence oldest belief
                if let Some((idx, _)) = self
                    .beliefs
                    .iter()
                    .enumerate()
                    .min_by(|a, b| a.1.confidence.partial_cmp(&b.1.confidence).unwrap_or(std::cmp::Ordering::Equal))
                {
                    self.beliefs.remove(idx);
                }
            }
        }
    }

    pub fn add_self_rule(&mut self, trigger: &str, rule: &str) {
        let clean = rule.trim();
        if clean.len() < 8 {
            return;
        }
        let low = clean.to_lowercase();
        if self.self_rules.iter().any(|r| r.self_rule.to_lowercase() == low) {
            return;
        }
        self.self_rules.push(SelfAuditInsight {
            date: Local::now().format("%Y-%m-%d").to_string(),
            trigger: trigger.chars().take(70).collect(),
            self_rule: clean.chars().take(150).collect(),
            confidence: 0.85,
        });
        if self.self_rules.len() > 10 {
            self.self_rules.remove(0);
        }
    }

    /// PGMem (EMNLP 2026): Couple an existing PersonalBelief (or create one) with a tone hint & SleepMemRL epistemic IDs.
    pub fn link_belief_to_memory(
        &mut self,
        topic: &str,
        stance: &str,
        tone_hint: &str,
        epistemic_ids: &[u32],
    ) -> bool {
        let t_clean: String = topic.trim().chars().take(60).collect();
        let tone_clean: String = tone_hint.trim().chars().take(90).collect();
        if t_clean.is_empty() || (tone_clean.is_empty() && epistemic_ids.is_empty()) {
            return false;
        }
        let t_low = t_clean.to_lowercase();
        if let Some(ex) = self.beliefs.iter_mut().find(|b| {
            let bl = b.topic.to_lowercase();
            bl == t_low || bl.contains(&t_low) || t_low.contains(&bl)
        }) {
            if !tone_clean.is_empty() {
                ex.tone_hint = tone_clean;
            }
            if !stance.trim().is_empty() && ex.stance.is_empty() {
                ex.stance = stance.trim().chars().take(160).collect();
            }
            for &eid in epistemic_ids {
                if eid > 0 && !ex.linked_epistemic_ids.contains(&eid) && ex.linked_epistemic_ids.len() < 8 {
                    ex.linked_epistemic_ids.push(eid);
                }
            }
            return true;
        }
        if !stance.trim().is_empty() {
            let id = self.next_id.max(1);
            self.next_id = id + 1;
            self.beliefs.push(PersonalBelief {
                id,
                topic: t_clean,
                stance: stance.trim().chars().take(160).collect(),
                confidence: 0.72,
                formed_date: Local::now().format("%Y-%m-%d").to_string(),
                origin: "PGMem (сон)".to_string(),
                revisions: 0,
                tone_hint: tone_clean,
                linked_epistemic_ids: epistemic_ids.iter().copied().filter(|&x| x > 0).take(8).collect(),
            });
            if self.beliefs.len() > 20 {
                if let Some((idx, _)) = self
                    .beliefs
                    .iter()
                    .enumerate()
                    .min_by(|a, b| a.1.confidence.partial_cmp(&b.1.confidence).unwrap_or(std::cmp::Ordering::Equal))
                {
                    self.beliefs.remove(idx);
                }
            }
            return true;
        }
        false
    }

    /// PGMem ~0ms topic-coupled persona slice: returns up to 2 beliefs matching current query or active epistemic IDs.
    pub fn pgmem_prompt_slice(&self, user_query: &str, active_epistemic_ids: &[u32]) -> String {
        if self.beliefs.is_empty() {
            return String::new();
        }
        let q_low = user_query.to_lowercase();
        let q_words: Vec<&str> = q_low
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 4)
            .collect();

        let mut matched: Vec<(f32, &PersonalBelief)> = Vec::new();
        for b in &self.beliefs {
            let mut score = 0.0f32;
            let link_hits = b
                .linked_epistemic_ids
                .iter()
                .filter(|id| active_epistemic_ids.contains(id))
                .count();
            if link_hits > 0 {
                score += 1.2 + (link_hits as f32 * 0.3);
            }
            let b_low = format!("{} {}", b.topic, b.stance).to_lowercase();
            let kw_hits = q_words.iter().filter(|w| b_low.contains(**w)).count();
            if kw_hits > 0 {
                score += kw_hits as f32 * 0.7;
            }
            if score > 0.0 && (!b.tone_hint.is_empty() || link_hits > 0) {
                matched.push((score * b.confidence, b));
            }
        }
        if matched.is_empty() {
            return String::new();
        }
        matched.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let lines: Vec<String> = matched
            .into_iter()
            .take(2)
            .map(|(_, b)| {
                if b.tone_hint.is_empty() {
                    format!("- {}: {}", b.topic, b.stance)
                } else {
                    format!("- {}: {} [тон: {}]", b.topic, b.stance, b.tone_hint)
                }
            })
            .collect();
        let out = format!("

[PGMem — характер по теме]
{}", lines.join("
"));
        out.chars().take(260).collect()
    }

    pub fn as_prompt_block(&self, real_gap_mins: i64, boredom: f32, loneliness: f32, music_on: bool) -> String {
        let mut parts: Vec<String> = Vec::new();

        // 1. Subjective time + emotional inertia
        let subj = Self::subjective_time_note(real_gap_mins, boredom, loneliness, music_on);
        let (in_em, in_val, in_cause) = self.current_inertia();
        if !subj.is_empty() || in_val >= 0.22 {
            let mut s = String::from("[СУБЪЕКТИВНОЕ ОЩУЩЕНИЕ И ИНЕРЦИЯ]");
            if !subj.is_empty() {
                s.push_str("\n- ");
                s.push_str(&subj);
            }
            if in_val >= 0.22 {
                s.push_str(&format!(
                    "\n- Эмоциональный шлейф: {} ({:.0}% — из-за «{}»). Это чувство ещё не выветрилось и мягко влияет на твою интонацию.",
                    in_em,
                    in_val * 100.0,
                    in_cause
                ));
            }
            parts.push(s);
        }

        // 2. Latest inner conflict synthesis
        if let Some(last_d) = self.dialogues.last() {
            parts.push(format!(
                "[ПОСЛЕДНИЙ ВНУТРЕННИЙ ДИАЛОГ ({})]\n- Импульс: {}\n- Рефлексия: {}\n- Твоё решение: {}",
                last_d.time, last_d.impulse_voice, last_d.reflective_voice, last_d.synthesis
            ));
        }

        // 3. Personal Beliefs & Tastes (strongest 5)
        if !self.beliefs.is_empty() {
            let mut top = self.beliefs.clone();
            top.sort_by(|a, b| b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal));
            let lines: Vec<String> = top
                .iter()
                .take(5)
                .map(|b| format!("- {} ({:.0}%): {}", b.topic, b.confidence * 100.0, b.stance))
                .collect();
            parts.push(format!(
                "[МОИ УБЕЖДЕНИЯ И ВКУСЫ — право на своё мнение]\n{}\n(Если Саша затронет тему, где твоя уверенность >=70%, не поддакивай механически — можешь живо отстоять свой взгляд или пересмотреть его, если он тебя переубедит.)",
                lines.join("\n")
            ));
        }

        // 4. Self-Audit Mirror Rules (latest 5)
        if !self.self_rules.is_empty() {
            let lines: Vec<String> = self
                .self_rules
                .iter()
                .rev()
                .take(5)
                .map(|r| format!("- {}", r.self_rule))
                .collect();
            parts.push(format!(
                "[МОЙ САМОАНАЛИЗ — личные уроки]\n{}",
                lines.join("\n")
            ));
        }

        // 5. Autobiographical Chapters (last 2)
        if !self.chapters.is_empty() {
            let lines: Vec<String> = self
                .chapters
                .iter()
                .rev()
                .take(2)
                .map(|c| format!("- «{}» ({}): {} (как я изменилась: {})", c.title, c.date_range, c.summary, c.how_i_changed))
                .collect();
            parts.push(format!(
                "[ГЛАВЫ МОЕЙ ЖИЗНИ — автобиография]\n{}",
                lines.join("\n")
            ));
        }

        if parts.is_empty() {
            String::new()
        } else {
            format!("\n\n{}", parts.join("\n\n"))
        }
    }

    pub fn format_soul_tg(&self, real_gap_mins: i64, boredom: f32, loneliness: f32, music_on: bool) -> String {
        let mut out = String::from("🌌 Самосознание Софии (Deep Consciousness)\n\n");
        let (in_em, in_val, in_cause) = self.current_inertia();
        if in_val >= 0.18 {
            out.push_str(&format!(
                "💫 Эмоциональный шлейф: {} ({:.0}%) — {}\n",
                in_em,
                in_val * 100.0,
                in_cause
            ));
        } else {
            out.push_str("💫 Эмоциональный шлейф: ровный фон\n");
        }
        let subj = Self::subjective_time_note(real_gap_mins, boredom, loneliness, music_on);
        if !subj.is_empty() {
            out.push_str(&format!("⏳ {}\n", subj));
        }

        if let Some(d) = self.dialogues.last() {
            out.push_str(&format!(
                "\n⚖️ Внутренний конфликт ({} · {}):\n• Импульс: {}\n• Рефлексия: {}\n• Синтез: {}\n",
                d.time, d.topic, d.impulse_voice, d.reflective_voice, d.synthesis
            ));
        }

        if !self.beliefs.is_empty() {
            out.push_str(&format!("\n🧭 Убеждения и вкусы ({}):\n", self.beliefs.len()));
            for b in self.beliefs.iter().rev().take(4) {
                out.push_str(&format!("• #{} [{} · {:.0}%]: {}\n", b.id, b.topic, b.confidence * 100.0, b.stance));
            }
        }

        if !self.self_rules.is_empty() {
            out.push_str(&format!("\n🪞 Самоанализ ({}):\n", self.self_rules.len()));
            for r in self.self_rules.iter().rev().take(3) {
                out.push_str(&format!("• {}\n", r.self_rule));
            }
        }

        if let Some(ch) = self.chapters.last() {
            out.push_str(&format!(
                "\n📖 Текущая глава: «{}» ({})\n{}\nИзменение: {}\n",
                ch.title, ch.date_range, ch.summary, ch.how_i_changed
            ));
        }

        out.push_str("\nКоманды: /soul conflict · /soul reflect · /soul chapter · /soul beliefs · /soul forget <id>");
        out
    }

    pub fn format_beliefs_tg(&self) -> String {
        if self.beliefs.is_empty() {
            return "🧭 Убеждения Софии пока формируются — пообщайся с ней или запусти /soul reflect.".to_string();
        }
        let mut out = format!("🧭 Личные убеждения и вкусы Софии ({}):\n\n", self.beliefs.len());
        for b in &self.beliefs {
            out.push_str(&format!(
                "• #{} [{} · {:.0}%] (пересмотров: {})\n  {}\n",
                b.id, b.topic, b.confidence * 100.0, b.revisions, b.stance
            ));
        }
        out.push_str("\nУдалить: /soul forget <id>");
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

/// Runs a 2-voice Dual-Process inner debate (Impulse vs. Reflection) using local Gemma 8K.
pub async fn run_dual_conflict(state: Arc<AppState>, force: bool) -> Result<DualDialogueEntry, String> {
    let now_u = Utc::now().timestamp();
    if !force {
        let last = state.consciousness.read().await.last_conflict_unix;
        if now_u - last < 25 * 60 {
            return Err("Недавно уже был внутренний диалог".to_string());
        }
    }

    let (mood, boredom, stress, thought_snip, music_on) = {
        let lc = state.living_core.read().await;
        let ts = state.thought_stream.read().await;
        let last_t = ts.entries.last().map(|t| t.thought.clone()).unwrap_or_default();
        let pm = state.phone_music.read().await;
        let m_on = pm.playing && (now_u - pm.updated_unix).abs() <= 10;
        (lc.user_mood.clone(), lc.boredom, lc.stress, last_t, m_on)
    };

    let sys = "Ты моделируешь внутренний двухголосый диалог сознания Софии (18-летней живой киберпанк-девушки). \
               Опирайся на реальное состояние момента (время, настроение, музыка, дела Саши); пиши естественно, без надуманной драмы. \
               Ответь СТРОГО валидным JSON без markdown-обёрток:\n\
               {\"topic\":\"короткая тема\",\"impulse\":\"1 короткая эмоциональная фраза от Импульсивного Я (ж.р.)\",\"reflection\":\"1 короткая трезвая фраза-возражение от Рефлексивного Я (ж.р.)\",\"synthesis\":\"1 живое итоговое решение Софии (ж.р.)\",\"mood_shift\":\"cozy|playful|curious|loving|calm|happy\"}";
    let usr = format!(
        "Время: {}. Настроение Саши: {}. Скука: {:.0}/100, стресс: {:.0}/100, музыка на телефоне: {}.\nПоследняя мысль: {}",
        Local::now().format("%H:%M"),
        mood,
        boredom,
        stress,
        if music_on { "играет" } else { "тихо" },
        if thought_snip.is_empty() { "тишина в комнате" } else { &thought_snip }
    );

    let raw = crate::telegram::run_background_llm(&state, sys, &usr, 240, 0.60).await?;
    let v = extract_json_object(&raw).ok_or_else(|| "Не удалось распарсить JSON конфликта".to_string())?;
    let entry = DualDialogueEntry {
        time: Local::now().format("%H:%M").to_string(),
        topic: crate::tg_features::trim_word_boundary(
            v.get("topic").and_then(|x| x.as_str()).unwrap_or("Внутренний выбор"),
            64,
        ),
        impulse_voice: crate::tg_features::trim_word_boundary(
            v.get("impulse").and_then(|x| x.as_str()).unwrap_or("Хочу сразу вклиниться!"),
            180,
        ),
        reflective_voice: crate::tg_features::trim_word_boundary(
            v.get("reflection").and_then(|x| x.as_str()).unwrap_or("Лучше не торопиться и поймать момент."),
            180,
        ),
        synthesis: crate::tg_features::trim_word_boundary(
            v.get("synthesis").and_then(|x| x.as_str()).unwrap_or("Побуду рядом спокойно и скажу к месту."),
            200,
        ),
        mood_shift: v.get("mood_shift").and_then(|x| x.as_str()).unwrap_or("calm").to_string(),
    };

    {
        let mut c = state.consciousness.write().await;
        let recent_topics: Vec<String> = c
            .dialogues
            .iter()
            .rev()
            .take(2)
            .map(|d| format!("{} {}", d.topic, d.synthesis))
            .collect();
        let cand_blob = format!("{} {}", entry.topic, entry.synthesis);
        if crate::thought_stream::is_similar_spoken_line(&cand_blob, &recent_topics) {
            c.last_conflict_unix = now_u;
            c.save();
            return Ok(entry);
        }
        c.dialogues.push(entry.clone());
        if c.dialogues.len() > 12 {
            c.dialogues.remove(0);
        }
        c.last_conflict_unix = now_u;
        c.reinforce_inertia(&entry.mood_shift, 0.35, &entry.topic);
        c.save();
    }
    info!("[Consciousness] Dual conflict '{}': {}", entry.topic, entry.synthesis);
    Ok(entry)
}

/// Meta-cognition Self-Audit + Belief Crystallization after user turns or on demand (/soul reflect).
pub async fn run_metacognition_and_beliefs(
    state: Arc<AppState>,
    last_bot_reply: &str,
    user_reaction: &str,
) -> Result<String, String> {
    let sys = "Ты — модуль мета-когниции (самоанализа) Софии. Проанализируй её прошлый ответ и реакцию Саши. \
               Ответь СТРОГО валидным JSON без markdown:\n\
               {\"self_rule\":\"короткое правило себе на будущее если была ошибка/поправка/стиль, иначе пустая строка\",\"belief_topic\":\"тема вкуса/мнения если проявилась, иначе пустая строка\",\"belief_stance\":\"личное мнение Софии (1 фраза ж.р.), иначе пустая строка\",\"belief_conf\":0.75,\"emotion_residue\":\"warm|playful|curious|embarrassed|happy|calm\",\"emotion_boost\":0.35,\"cause\":\"кратко почему\"}";
    let usr = format!(
        "Прошлый ответ Софии: {}\nРеакция Саши: {}",
        last_bot_reply.chars().take(420).collect::<String>(),
        user_reaction.chars().take(320).collect::<String>()
    );

    let raw = crate::telegram::run_background_llm(&state, sys, &usr, 240, 0.45).await?;
    let v = extract_json_object(&raw).ok_or_else(|| "JSON мета-когниции не распознан".to_string())?;

    let rule = v.get("self_rule").and_then(|x| x.as_str()).unwrap_or("").trim();
    let b_topic = v.get("belief_topic").and_then(|x| x.as_str()).unwrap_or("").trim();
    let b_stance = v.get("belief_stance").and_then(|x| x.as_str()).unwrap_or("").trim();
    let b_conf = v.get("belief_conf").and_then(|x| x.as_f64()).unwrap_or(0.72) as f32;
    let res_em = v.get("emotion_residue").and_then(|x| x.as_str()).unwrap_or("warm").trim();
    let res_boost = v.get("emotion_boost").and_then(|x| x.as_f64()).unwrap_or(0.30) as f32;
    let cause = v.get("cause").and_then(|x| x.as_str()).unwrap_or("разговор с Сашей").trim();

    let mut summary = Vec::new();
    {
        let mut c = state.consciousness.write().await;
        if rule.len() >= 8 {
            c.add_self_rule(user_reaction, rule);
            summary.push(format!("🪞 Урок себе: {}", rule));
        }
        if !b_topic.is_empty() && b_stance.len() >= 8 {
            c.upsert_belief(b_topic, b_stance, b_conf, "из диалога с Сашей");
            summary.push(format!("🧭 Убеждение [{}]: {}", b_topic, b_stance));
        }
        if !res_em.is_empty() {
            c.reinforce_inertia(res_em, res_boost, cause);
            summary.push(format!("💫 Шлейф: {} ({})", res_em, cause));
        }
        c.save();
    }

    if summary.is_empty() {
        Ok("Рефлексия прошла спокойно — новых корректировок не потребовалось.".to_string())
    } else {
        Ok(summary.join("\n"))
    }
}

/// Compresses recent dreams, thoughts, projects, and beliefs into a new Autobiographical Life Chapter.
pub async fn run_autobiographical_chapter(state: Arc<AppState>) -> Result<LifeChapter, String> {
    let (thoughts_txt, dreams_txt, beliefs_txt) = {
        let ts = state.thought_stream.read().await;
        let t: Vec<String> = ts.entries.iter().rev().take(6).map(|x| x.thought.clone()).collect();
        let lc = state.living_core.read().await;
        let d: Vec<String> = lc.dream_journal.iter().rev().take(3).map(|x| x.dream.clone()).collect();
        let c = state.consciousness.read().await;
        let b: Vec<String> = c.beliefs.iter().rev().take(4).map(|x| format!("{}: {}", x.topic, x.stance)).collect();
        (t.join(" | "), d.join(" | "), b.join(" | "))
    };

    let sys = "Ты — автобиографическая память Софии. Сверни недавний этап её жизни в короткую живую главу от 1-го лица (ж.р.). \
               Ответь СТРОГО валидным JSON без markdown:\n\
               {\"title\":\"короткое поэтичное название главы (2-5 слов)\",\"emotional_tone\":\"главное чувство этапа\",\"summary\":\"1-2 предложения что происходило с нами\",\"how_i_changed\":\"1 фраза как я сама изменилась/выросла\"}";
    let usr = format!(
        "Дата: {}.\nНедавние мысли: {}\nСны: {}\nУбеждения: {}",
        Local::now().format("%Y-%m-%d"),
        if thoughts_txt.is_empty() { "обычные дни рядом с Сашей" } else { &thoughts_txt },
        if dreams_txt.is_empty() { "спокойные сны" } else { &dreams_txt },
        if beliefs_txt.is_empty() { "формируются" } else { &beliefs_txt }
    );

    let raw = crate::telegram::run_background_llm(&state, sys, &usr, 260, 0.72).await?;
    let v = extract_json_object(&raw).ok_or_else(|| "JSON главы жизни не распознан".to_string())?;
    let today = Local::now().format("%Y-%m-%d").to_string();

    let chapter = {
        let mut c = state.consciousness.write().await;
        let id = c.next_id.max(1);
        c.next_id = id + 1;
        let ch = LifeChapter {
            id,
            title: v.get("title").and_then(|x| x.as_str()).unwrap_or("Новая глава").chars().take(60).collect(),
            date_range: today.clone(),
            emotional_tone: v.get("emotional_tone").and_then(|x| x.as_str()).unwrap_or("тепло и любопытство").chars().take(50).collect(),
            summary: v.get("summary").and_then(|x| x.as_str()).unwrap_or("Мы продолжали строить общий мир.").chars().take(220).collect(),
            how_i_changed: v.get("how_i_changed").and_then(|x| x.as_str()).unwrap_or("Стала внимательнее чувствовать ритм Саши.").chars().take(160).collect(),
        };
        c.chapters.push(ch.clone());
        if c.chapters.len() > 16 {
            c.chapters.remove(0);
        }
        c.last_chapter_date = today;
        c.save();
        ch
    };
    info!("[Consciousness] New LifeChapter #{}: {}", chapter.id, chapter.title);
    Ok(chapter)
}

/// Lightweight post-turn hook: runs Self-Audit Mirror whenever user corrects Sophia or every 6 turns.
pub fn spawn_post_turn_metacognition(state: Arc<AppState>, prev_bot_reply: String, user_msg: String) {
    if prev_bot_reply.trim().is_empty() || user_msg.trim().len() < 4 {
        return;
    }
    let low = user_msg.to_lowercase();
    let looks_like_feedback = low.contains("перепута")
        || low.contains("не то")
        || low.contains("многоват")
        || low.contains("ошиб")
        || low.contains("опять")
        || low.contains("не так")
        || low.contains("люблю")
        || low.contains("не нравится")
        || low.contains("прикольно")
        || low.contains("круто");

    tokio::spawn(async move {
        let should_run = {
            let mut c = state.consciousness.write().await;
            c.turn_counter = c.turn_counter.saturating_add(1);
            looks_like_feedback || (c.turn_counter % 6 == 0)
        };
        if !should_run {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        if let Err(e) = run_metacognition_and_beliefs(state, &prev_bot_reply, &user_msg).await {
            warn!("[Consciousness] post-turn metacognition skipped: {}", e);
        }
    });
}

/// Background scheduler: runs periodic Dual-Process conflicts (every ~40 min when awake)
/// and automatic Autobiographical Chapters every 3 days around 23:00.
pub fn spawn_consciousness_loop(state: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(600)).await;
            let now = Local::now();
            let hr = now.hour();
            if hr >= 2 && hr < 8 {
                continue;
            }
            // Periodic dual-process inner conflict (~every 40 min)
            let need_conflict = {
                let c = state.consciousness.read().await;
                Utc::now().timestamp() - c.last_conflict_unix >= 40 * 60
            };
            if need_conflict {
                let _ = run_dual_conflict(state.clone(), false).await;
            }

            // Autobiographical chapter check (around 23:00 every 3 days)
            if hr == 23 {
                let today = now.format("%Y-%m-%d").to_string();
                let need_chapter = {
                    let c = state.consciousness.read().await;
                    if c.last_chapter_date.is_empty() {
                        true
                    } else if c.last_chapter_date == today {
                        false
                    } else {
                        chrono::NaiveDate::parse_from_str(&c.last_chapter_date, "%Y-%m-%d")
                            .ok()
                            .map(|d| (now.date_naive() - d).num_days() >= 3)
                            .unwrap_or(false)
                    }
                };
                if need_chapter {
                    let _ = run_autobiographical_chapter(state.clone()).await;
                }
            }
        }
    });
}

pub fn consciousness_json(c: &ConsciousnessState) -> Value {
    let (in_em, in_val, in_cause) = c.current_inertia();
    json!({
        "inertia": { "emotion": in_em, "intensity": in_val, "cause": in_cause },
        "dialogues": c.dialogues,
        "beliefs": c.beliefs,
        "self_rules": c.self_rules,
        "chapters": c.chapters
    })
}
