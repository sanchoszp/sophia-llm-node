use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{info, warn};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: i64,
    pub kind: String, // "fact" | "episode" | "diary" | "principle"
    pub entity: String,
    pub content: String,
    pub tags: String,
    pub importance: f32,
    pub q_value: f32,
    pub created_at: i64,
    pub updated_at: i64,
    pub access_count: i64,
    pub source: String,
    #[serde(default)]
    pub score: f32,
}

pub struct MemoryDb {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl MemoryDb {
    pub fn open_default() -> Self {
        let dir = crate::config::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("sophia_memory.db");
        let conn = Connection::open(&path).unwrap_or_else(|e| {
            warn!("MemoryDb: failed to open {}: {} (falling back to in-memory)", path.display(), e);
            Connection::open_in_memory().expect("in-memory sqlite")
        });
        let db = Self {
            conn: Mutex::new(conn),
            path,
        };
        db.init_schema();
        db.migrate_legacy_json_once();
        db.seed_default_tastes_once();
        db
    }

    fn init_schema(&self) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS meta (
                 k TEXT PRIMARY KEY,
                 v TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS memories (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 kind TEXT NOT NULL,
                 entity TEXT NOT NULL DEFAULT '',
                 content TEXT NOT NULL,
                 tags TEXT NOT NULL DEFAULT '',
                 importance REAL NOT NULL DEFAULT 0.6,
                 q_value REAL NOT NULL DEFAULT 0.5,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL,
                 access_count INTEGER NOT NULL DEFAULT 0,
                 source TEXT NOT NULL DEFAULT 'auto',
                 archived INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_memories_kind ON memories(kind, archived, updated_at DESC);
             CREATE INDEX IF NOT EXISTS idx_memories_entity ON memories(kind, entity);
             CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
                 entity,
                 content,
                 tags,
                 content='memories',
                 content_rowid='id',
                 tokenize='unicode61'
             );
             CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
                 INSERT INTO memories_fts(rowid, entity, content, tags)
                 VALUES (new.id, new.entity, new.content, new.tags);
             END;
             CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
                 INSERT INTO memories_fts(memories_fts, rowid, entity, content, tags)
                 VALUES ('delete', old.id, old.entity, old.content, old.tags);
             END;
             CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE ON memories BEGIN
                 INSERT INTO memories_fts(memories_fts, rowid, entity, content, tags)
                 VALUES ('delete', old.id, old.entity, old.content, old.tags);
                 INSERT INTO memories_fts(rowid, entity, content, tags)
                 VALUES (new.id, new.entity, new.content, new.tags);
             END;",
        );
    }

    /// One-time idempotent import of legacy memory.json, episodes.json, diary.json, sleep_memrl.json.
    fn migrate_legacy_json_once(&self) {
        let already = {
            let Ok(c) = self.conn.lock() else { return };
            c.query_row("SELECT v FROM meta WHERE k = 'migrated_v1'", [], |r| r.get::<_, String>(0))
                .ok()
                .map(|v| v == "1")
                .unwrap_or(false)
        };
        if already {
            return;
        }

        let dir = crate::config::data_dir();
        let mut imported = 0usize;

        // 1. memory.json
        if let Ok(raw) = std::fs::read_to_string(dir.join("memory.json")) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(arr) = v.get("facts").and_then(|x| x.as_array()) {
                    for f in arr {
                        let archived = f.get("archived").and_then(|x| x.as_bool()).unwrap_or(false);
                        if archived {
                            continue;
                        }
                        let fact = f.get("fact").and_then(|x| x.as_str()).unwrap_or("").trim();
                        let entity = f.get("entity").and_then(|x| x.as_str()).unwrap_or("").trim();
                        if !fact.is_empty() {
                            self.upsert_memory("fact", entity, fact, "", 0.85, "legacy_memory_json");
                            imported += 1;
                        }
                    }
                }
            }
        }

        // 2. episodes.json
        if let Ok(raw) = std::fs::read_to_string(dir.join("episodes.json")) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(arr) = v.get("episodes").and_then(|x| x.as_array()) {
                    for ep in arr {
                        let summary = ep.get("summary").and_then(|x| x.as_str()).unwrap_or("").trim();
                        let mood = ep.get("mood").and_then(|x| x.as_str()).unwrap_or("").trim();
                        if !summary.is_empty() {
                            self.upsert_memory("episode", "", summary, mood, 0.65, "legacy_episodes_json");
                            imported += 1;
                        }
                    }
                }
            }
        }

        // 3. diary.json
        if let Ok(raw) = std::fs::read_to_string(dir.join("diary.json")) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(arr) = v.get("entries").and_then(|x| x.as_array()) {
                    for d in arr.iter().rev().take(30) {
                        let txt = d.get("text").and_then(|x| x.as_str()).unwrap_or("").trim();
                        if !txt.is_empty() {
                            self.upsert_memory("diary", "", txt, "", 0.55, "legacy_diary_json");
                            imported += 1;
                        }
                    }
                }
            }
        }

        // 4. sleep_memrl.json (principles + epistemic facts)
        if let Ok(raw) = std::fs::read_to_string(dir.join("sleep_memrl.json")) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(arr) = v.get("principles").and_then(|x| x.as_array()) {
                    for p in arr {
                        let cond = p.get("condition").and_then(|x| x.as_str()).unwrap_or("").trim();
                        let rule = p.get("rule").and_then(|x| x.as_str()).unwrap_or("").trim();
                        if !rule.is_empty() {
                            let content = if cond.is_empty() {
                                rule.to_string()
                            } else {
                                format!("{} -> {}", cond, rule)
                            };
                            self.upsert_memory("principle", cond, &content, "", 0.8, "legacy_sleep_memrl");
                            imported += 1;
                        }
                    }
                }
            }
        }

        if let Ok(c) = self.conn.lock() {
            let _ = c.execute(
                "INSERT OR REPLACE INTO meta(k, v) VALUES ('migrated_v1', '1')",
                [],
            );
        }
        info!(
            path = %self.path.display(),
            imported = imported,
            "MemoryDb: SQLite FTS5 initialized & legacy JSON migrated"
        );
    }

    /// Upsert a memory record with entity-key + trigram deduplication.
    pub fn upsert_memory(
        &self,
        kind: &str,
        entity: &str,
        content: &str,
        tags: &str,
        importance: f32,
        source: &str,
    ) -> i64 {
        let clean_content = content.trim().replace('\n', " ");
        if clean_content.chars().count() < 4 {
            return -1;
        }
        let clean_entity = entity.trim().to_lowercase();
        let clean_tags = tags.trim().to_lowercase();
        let now = Utc::now().timestamp();

        let Ok(c) = self.conn.lock() else { return -1 };

        // 1. Exact entity match within same kind
        if !clean_entity.is_empty() {
            if let Ok(existing_id) = c.query_row(
                "SELECT id FROM memories WHERE kind = ?1 AND lower(entity) = ?2 AND archived = 0 LIMIT 1",
                params![kind, clean_entity],
                |r| r.get::<_, i64>(0),
            ) {
                let _ = c.execute(
                    "UPDATE memories SET content = ?1, tags = ?2, importance = max(importance, ?3), updated_at = ?4, source = ?5 WHERE id = ?6",
                    params![clean_content, clean_tags, importance, now, source, existing_id],
                );
                return existing_id;
            }
        }

        // 2. Semantic trigram dedup against recent 80 entries of the same kind
        let new_tri = char_trigrams(&clean_content);
        if let Ok(mut stmt) = c.prepare(
            "SELECT id, content FROM memories WHERE kind = ?1 AND archived = 0 ORDER BY updated_at DESC LIMIT 80",
        ) {
            if let Ok(rows) = stmt.query_map(params![kind], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            }) {
                for row in rows.flatten() {
                    let sim = trigram_cosine(&new_tri, &char_trigrams(&row.1));
                    if sim >= 0.72 {
                        let _ = c.execute(
                            "UPDATE memories SET content = ?1, updated_at = ?2, importance = max(importance, ?3) WHERE id = ?4",
                            params![clean_content, now, importance, row.0],
                        );
                        return row.0;
                    }
                }
            }
        }

        // 3. Insert new row
        let _ = c.execute(
            "INSERT INTO memories(kind, entity, content, tags, importance, q_value, created_at, updated_at, source)
             VALUES (?1, ?2, ?3, ?4, ?5, 0.5, ?6, ?6, ?7)",
            params![kind, clean_entity, clean_content, clean_tags, importance.clamp(0.1, 1.0), now, source],
        );
        c.last_insert_rowid()
    }

    /// Hybrid retrieval: FTS5 (Russian prefix-stemmed) + character 3-gram cosine + importance + recency.
    pub fn search_hybrid(
        &self,
        query: &str,
        limit: usize,
        kind_filter: Option<&str>,
    ) -> Vec<MemoryRecord> {
        let Ok(c) = self.conn.lock() else { return Vec::new() };
        let now = Utc::now().timestamp();
        let q_tri = char_trigrams(query);
        let fts_q = build_ru_fts_query(query);

        let mut candidates: HashMap<i64, (MemoryRecord, f32)> = HashMap::new();

        // Phase A: FTS5 matches (fast index lookup)
        if !fts_q.is_empty() {
            let sql = if kind_filter.is_some() {
                "SELECT m.id, m.kind, m.entity, m.content, m.tags, m.importance, m.q_value, m.created_at, m.updated_at, m.access_count, m.source, bm25(memories_fts)
                 FROM memories_fts f
                 JOIN memories m ON m.id = f.rowid
                 WHERE memories_fts MATCH ?1 AND m.archived = 0 AND m.kind = ?2
                 ORDER BY bm25(memories_fts) ASC
                 LIMIT 40"
            } else {
                "SELECT m.id, m.kind, m.entity, m.content, m.tags, m.importance, m.q_value, m.created_at, m.updated_at, m.access_count, m.source, bm25(memories_fts)
                 FROM memories_fts f
                 JOIN memories m ON m.id = f.rowid
                 WHERE memories_fts MATCH ?1 AND m.archived = 0
                 ORDER BY bm25(memories_fts) ASC
                 LIMIT 40"
            };
            if let Ok(mut stmt) = c.prepare(sql) {
                let mapper = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(MemoryRecord, f64)> {
                    Ok((
                        MemoryRecord {
                            id: r.get(0)?,
                            kind: r.get(1)?,
                            entity: r.get(2)?,
                            content: r.get(3)?,
                            tags: r.get(4)?,
                            importance: r.get(5)?,
                            q_value: r.get(6)?,
                            created_at: r.get(7)?,
                            updated_at: r.get(8)?,
                            access_count: r.get(9)?,
                            source: r.get(10)?,
                            score: 0.0,
                        },
                        r.get::<_, f64>(11).unwrap_or(0.0),
                    ))
                };
                let rows_res = if let Some(kf) = kind_filter {
                    stmt.query_map(params![fts_q, kf], mapper)
                } else {
                    stmt.query_map(params![fts_q], mapper)
                };
                if let Ok(rows) = rows_res {
                    for (rec, bm25) in rows.flatten() {
                        // In SQLite FTS5, more negative bm25 is a better match
                        let fts_norm = ((-bm25 as f32).max(0.0) / 10.0).min(1.0);
                        candidates.insert(rec.id, (rec, fts_norm.max(0.25)));
                    }
                }
            }
        }

        // Phase B: Top recent/important rows (so fuzzy Russian morphology or empty queries still work)
        let recent_sql = if kind_filter.is_some() {
            "SELECT id, kind, entity, content, tags, importance, q_value, created_at, updated_at, access_count, source
             FROM memories WHERE archived = 0 AND kind = ?1 ORDER BY importance DESC, updated_at DESC LIMIT 80"
        } else {
            "SELECT id, kind, entity, content, tags, importance, q_value, created_at, updated_at, access_count, source
             FROM memories WHERE archived = 0 ORDER BY importance DESC, updated_at DESC LIMIT 100"
        };
        if let Ok(mut stmt) = c.prepare(recent_sql) {
            let mapper = |r: &rusqlite::Row<'_>| -> rusqlite::Result<MemoryRecord> {
                Ok(MemoryRecord {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    entity: r.get(2)?,
                    content: r.get(3)?,
                    tags: r.get(4)?,
                    importance: r.get(5)?,
                    q_value: r.get(6)?,
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                    access_count: r.get(9)?,
                    source: r.get(10)?,
                    score: 0.0,
                })
            };
            let rows_res = if let Some(kf) = kind_filter {
                stmt.query_map(params![kf], mapper)
            } else {
                stmt.query_map([], mapper)
            };
            if let Ok(rows) = rows_res {
                for rec in rows.flatten() {
                    candidates.entry(rec.id).or_insert((rec, 0.0));
                }
            }
        }

        // Phase C: Hybrid scoring
        let mut scored: Vec<MemoryRecord> = candidates
            .into_values()
            .map(|(mut rec, fts_norm)| {
                let text_for_tri = format!("{} {} {}", rec.entity, rec.content, rec.tags);
                let tri_sim = if q_tri.is_empty() {
                    0.0
                } else {
                    trigram_cosine(&q_tri, &char_trigrams(&text_for_tri))
                };
                let age_days = ((now - rec.updated_at).max(0) as f32) / 86400.0;
                let recency = 1.0 / (1.0 + age_days / 14.0);
                rec.score = 0.45 * fts_norm + 0.35 * tri_sim + 0.12 * rec.importance + 0.08 * recency;
                rec
            })
            .collect();

        scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(limit);
        scored
    }

    /// Compact, deduplicated memory block tailored for local Gemma E4B context budget.
    pub fn as_prompt_block(&self, user_query: &str, max_chars: usize) -> String {
        let hits = self.search_hybrid(user_query, 10, None);
        if hits.is_empty() {
            return String::new();
        }
        let mut facts = Vec::new();
        let mut episodes = Vec::new();
        let mut principles = Vec::new();
        for rec in hits {
            match rec.kind.as_str() {
                "fact" => facts.push(rec.content),
                "episode" | "diary" => episodes.push(rec.content),
                "principle" => principles.push(rec.content),
                _ => facts.push(rec.content),
            }
        }

        let mut out = String::new();
        if !facts.is_empty() {
            out.push_str("Факты о Саше:\n");
            for f in facts.into_iter().take(5) {
                out.push_str("- ");
                out.push_str(&f);
                out.push('\n');
            }
        }
        if !episodes.is_empty() {
            out.push_str("Недавнее в памяти:\n");
            for e in episodes.into_iter().take(3) {
                out.push_str("- ");
                out.push_str(&e);
                out.push('\n');
            }
        }
        if !principles.is_empty() {
            out.push_str("Предпочтения общения:\n");
            for p in principles.into_iter().take(2) {
                out.push_str("- ");
                out.push_str(&p);
                out.push('\n');
            }
        }
        if out.chars().count() > max_chars {
            out = out.chars().take(max_chars).collect();
        }
        out.trim().to_string()
    }

    pub fn delete_by_id(&self, id: i64) -> bool {
        let Ok(c) = self.conn.lock() else { return false };
        c.execute("UPDATE memories SET archived = 1 WHERE id = ?1", params![id])
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    pub fn list_recent(&self, kind: Option<&str>, limit: usize) -> Vec<MemoryRecord> {
        let Ok(c) = self.conn.lock() else { return Vec::new() };
        let sql = if kind.is_some() {
            "SELECT id, kind, entity, content, tags, importance, q_value, created_at, updated_at, access_count, source
             FROM memories WHERE archived = 0 AND kind = ?1 ORDER BY updated_at DESC LIMIT ?2"
        } else {
            "SELECT id, kind, entity, content, tags, importance, q_value, created_at, updated_at, access_count, source
             FROM memories WHERE archived = 0 ORDER BY updated_at DESC LIMIT ?1"
        };
        let Ok(mut stmt) = c.prepare(sql) else { return Vec::new() };
        let mapper = |r: &rusqlite::Row<'_>| -> rusqlite::Result<MemoryRecord> {
            Ok(MemoryRecord {
                id: r.get(0)?,
                kind: r.get(1)?,
                entity: r.get(2)?,
                content: r.get(3)?,
                tags: r.get(4)?,
                importance: r.get(5)?,
                q_value: r.get(6)?,
                created_at: r.get(7)?,
                updated_at: r.get(8)?,
                access_count: r.get(9)?,
                source: r.get(10)?,
                score: 0.0,
            })
        };
        let res = if let Some(k) = kind {
            stmt.query_map(params![k, limit as i64], mapper)
        } else {
            stmt.query_map(params![limit as i64], mapper)
        };
        res.map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// Returns up to `limit` active raw `episode` rows ready for LLM sleep consolidation.
    pub fn list_unconsolidated_episodes(&self, limit: usize) -> Vec<MemoryRecord> {
        let Ok(c) = self.conn.lock() else { return Vec::new() };
        let Ok(mut stmt) = c.prepare(
            "SELECT id, kind, entity, content, tags, importance, q_value, access_count, created_at, updated_at, source
             FROM memories
             WHERE kind = 'episode' AND archived = 0
             ORDER BY updated_at ASC
             LIMIT ?1",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![limit as i64], |r| {
            Ok(MemoryRecord {
                id: r.get(0)?,
                kind: r.get(1)?,
                entity: r.get(2)?,
                content: r.get(3)?,
                tags: r.get(4)?,
                importance: r.get(5)?,
                q_value: r.get(6)?,
                access_count: r.get(7)?,
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
                source: r.get(10)?,
                score: 0.0,
            })
        }) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    /// Marks consolidated raw episodes as archived (keeping high-importance >= 0.85 milestones).
    pub fn mark_episodes_consolidated(&self, ids: &[i64]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let Ok(c) = self.conn.lock() else { return 0 };
        let mut count = 0usize;
        for &id in ids {
            count += c
                .execute(
                    "UPDATE memories SET archived = 1 WHERE id = ?1 AND kind = 'episode' AND importance < 0.85",
                    params![id],
                )
                .unwrap_or(0);
        }
        let _ = c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        count
    }

    /// Nightly / periodic maintenance: archives stale low-importance episode rows (>7 days,
    /// keeping the newest 150 episodes intact) and checkpoints/truncates the SQLite WAL file.
    pub fn compact_and_checkpoint(&self) -> (usize, usize) {
        let Ok(c) = self.conn.lock() else { return (0, 0) };
        let cutoff = Utc::now().timestamp() - 7 * 86400;
        let archived = c
            .execute(
                "UPDATE memories SET archived = 1
                 WHERE kind = 'episode' AND archived = 0 AND importance < 0.72 AND updated_at < ?1
                   AND id NOT IN (
                       SELECT id FROM memories WHERE kind = 'episode' AND archived = 0
                       ORDER BY updated_at DESC LIMIT 150
                   )",
                params![cutoff],
            )
            .unwrap_or(0);
        let _ = c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA optimize;");
        let active: usize = c
            .query_row("SELECT COUNT(*) FROM memories WHERE archived = 0", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as usize;
        if archived > 0 {
            info!("MemoryDb compaction: archived {} stale episodes ({} active remaining)", archived, active);
        }
        (archived, active)
    }

    pub fn stats_json(&self) -> Value {
        let Ok(c) = self.conn.lock() else {
            return json!({ "total": 0 });
        };
        let count = |kind: Option<&str>| -> i64 {
            match kind {
                Some(k) => c
                    .query_row(
                        "SELECT COUNT(*) FROM memories WHERE archived = 0 AND kind = ?1",
                        params![k],
                        |r| r.get(0),
                    )
                    .unwrap_or(0),
                None => c
                    .query_row("SELECT COUNT(*) FROM memories WHERE archived = 0", [], |r| r.get(0))
                    .unwrap_or(0),
            }
        };
        json!({
            "db_path": self.path.display().to_string(),
            "total": count(None),
            "facts": count(Some("fact")),
            "episodes": count(Some("episode")),
            "diary": count(Some("diary")),
            "principles": count(Some("principle")),
            "open_loops": count(Some("open_loop")),
            "lore": count(Some("lore")),
            "tastes": count(Some("taste")),
        })
    }

    pub fn set_meta(&self, key: &str, value: &str) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "INSERT INTO meta (k, v) VALUES (?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            params![key, value],
        );
    }

    pub fn get_meta(&self, key: &str) -> Option<String> {
        let Ok(c) = self.conn.lock() else { return None };
        c.query_row("SELECT v FROM meta WHERE k = ?1", params![key], |r| r.get::<_, String>(0))
            .ok()
    }

    /// Feature 1: Emotional Afterglow with TTL stored in SQLite meta table.
    pub fn set_emotional_afterglow(&self, text: &str, ttl_secs: i64) {
        let clean = text.trim();
        if clean.is_empty() || ttl_secs <= 0 {
            return;
        }
        let until = Utc::now().timestamp() + ttl_secs;
        let payload = json!({ "text": clean, "until": until }).to_string();
        self.set_meta("emotional_afterglow", &payload);
    }

    pub fn get_emotional_afterglow(&self) -> Option<String> {
        let raw = self.get_meta("emotional_afterglow")?;
        let v: Value = serde_json::from_str(&raw).ok()?;
        let until = v.get("until").and_then(|x| x.as_i64()).unwrap_or(0);
        if Utc::now().timestamp() >= until {
            return None;
        }
        let txt = v.get("text").and_then(|x| x.as_str()).unwrap_or("").trim();
        if txt.is_empty() {
            None
        } else {
            Some(txt.to_string())
        }
    }

    /// Feature 2: Organic Open Loops (unfinished topics Sophia naturally remembers & follows up on).
    pub fn add_open_loop(&self, topic: &str, source: &str) -> i64 {
        let clean: String = topic.trim().chars().take(160).collect();
        if clean.chars().count() < 12 {
            return 0;
        }
        let id = self.upsert_memory("open_loop", "", &clean, "pending", 0.78, source);
        // Keep active open loops bounded to 8 newest so the list stays fresh
        if let Ok(c) = self.conn.lock() {
            let _ = c.execute(
                "UPDATE memories SET archived = 1
                 WHERE kind = 'open_loop' AND archived = 0
                   AND id NOT IN (
                       SELECT id FROM memories WHERE kind = 'open_loop' AND archived = 0
                       ORDER BY updated_at DESC LIMIT 8
                   )",
                [],
            );
        }
        id
    }

    /// Returns at most 1 active open loop whose creation age is in [min_age_secs, max_age_secs]
    /// and which was not already nudged within `nudge_cooldown_secs`.
    pub fn get_active_open_loop(
        &self,
        min_age_secs: i64,
        max_age_secs: i64,
        nudge_cooldown_secs: i64,
    ) -> Option<MemoryRecord> {
        let Ok(c) = self.conn.lock() else { return None };
        let now = Utc::now().timestamp();
        let created_max = now - min_age_secs;
        let created_min = now - max_age_secs;
        let nudge_cutoff = now - nudge_cooldown_secs;
        c.query_row(
            "SELECT id, kind, entity, content, tags, importance, q_value, created_at, updated_at, access_count, source
             FROM memories
             WHERE kind = 'open_loop' AND archived = 0
               AND created_at <= ?1 AND created_at >= ?2
               AND (access_count = 0 OR updated_at <= ?3)
             ORDER BY created_at DESC
             LIMIT 1",
            params![created_max, created_min, nudge_cutoff],
            |r| {
                Ok(MemoryRecord {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    entity: r.get(2)?,
                    content: r.get(3)?,
                    tags: r.get(4)?,
                    importance: r.get(5)?,
                    q_value: r.get(6)?,
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                    access_count: r.get(9)?,
                    source: r.get(10)?,
                    score: 0.0,
                })
            },
        )
        .ok()
    }

    /// Marks an open loop as nudged in prompt; archives it automatically after 3 nudges.
    pub fn touch_open_loop_nudge(&self, id: i64) {
        let Ok(c) = self.conn.lock() else { return };
        let now = Utc::now().timestamp();
        let _ = c.execute(
            "UPDATE memories
             SET access_count = access_count + 1,
                 updated_at = ?1,
                 archived = CASE WHEN access_count + 1 >= 3 THEN 1 ELSE archived END
             WHERE id = ?2 AND kind = 'open_loop'",
            params![now, id],
        );
    }

    /// Closes active open loops that semantically overlap with Sasha's new message.
    pub fn close_matching_open_loops(&self, user_text: &str) -> usize {
        let clean = user_text.trim();
        if clean.chars().count() < 6 {
            return 0;
        }
        let active = self.list_recent(Some("open_loop"), 12);
        if active.is_empty() {
            return 0;
        }
        let q_tri = char_trigrams(clean);
        let low = clean.to_lowercase();
        let has_done_cue = [
            "сделал", "готово", "починил", "разобрался", "получилось", "закончил",
            "доделал", "купил", "сходил", "забрал", "прошло", "успел", "запустил",
        ]
        .iter()
        .any(|k| low.contains(k));
        let threshold = if has_done_cue { 0.18 } else { 0.30 };

        let mut closed = 0usize;
        for rec in active {
            let sim = trigram_cosine(&q_tri, &char_trigrams(&rec.content));
            if sim >= threshold && self.delete_by_id(rec.id) {
                closed += 1;
            }
        }
        closed
    }

    /// Feature 4: Seed authentic default personal tastes once (user-editable in Dashboard).
    pub fn seed_default_tastes_once(&self) {
        let has_any = {
            let Ok(c) = self.conn.lock() else { return };
            c.query_row(
                "SELECT COUNT(*) FROM memories WHERE kind = 'taste'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
                > 0
        };
        if has_any {
            return;
        }
        let defaults = [
            ("music", "Люблю атмосферный синтвейв, трип-хоп и ночной лоу-фай, а попсу с натужным пафосом не перевариваю."),
            ("coffee", "Обожаю крепкий чёрный кофе или флэт-уайт без сиропов — приторные кофейные десерты не моё."),
            ("tech", "Ценю простые и надёжные локальные железки без лишнего облачного мусора и подписок."),
            ("conversation", "Люблю живой честный разговор с юмором, а поддакивание и шаблонные комплименты терпеть не могу."),
        ];
        for (entity, text) in defaults {
            self.upsert_memory("taste", entity, text, "personality", 0.85, "seed_taste");
        }
    }
}

/// Lightweight Russian inflection stripper for FTS5 prefix matching.
fn ru_stem_prefix(word: &str) -> String {
    let w = word.to_lowercase();
    let chars: Vec<char> = w.chars().collect();
    if chars.len() < 5 {
        return w;
    }
    const SUFFIXES: &[&str] = &[
        "ами", "ями", "ого", "его", "ому", "ему", "ыми", "ими", "ать", "ять", "ить",
        "ах", "ях", "ов", "ев", "ей", "ий", "ый", "ой", "ая", "яя", "ое", "ее", "ые", "ие",
        "ом", "ем", "им", "ым", "ут", "ют", "ат", "ят", "ет", "ит", "ал", "ил", "ла", "ли", "ся",
        "а", "я", "у", "ю", "ы", "и", "е", "о",
    ];
    for suf in SUFFIXES {
        if w.ends_with(suf) {
            let stem_len = w.len() - suf.len();
            if w[..stem_len].chars().count() >= 4 {
                return w[..stem_len].to_string();
            }
        }
    }
    w
}

fn build_ru_fts_query(query: &str) -> String {
    let mut terms = Vec::new();
    for raw in query.split(|c: char| !c.is_alphanumeric()) {
        if raw.chars().count() < 3 {
            continue;
        }
        let stem = ru_stem_prefix(raw);
        if stem.chars().count() >= 3 {
            terms.push(format!("\"{}\"*", stem.replace('"', "")));
        }
        if terms.len() >= 8 {
            break;
        }
    }
    terms.join(" OR ")
}

fn char_trigrams(text: &str) -> HashSet<String> {
    let norm: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let chars: Vec<char> = norm.chars().collect();
    let mut set = HashSet::new();
    if chars.len() < 3 {
        if !norm.trim().is_empty() {
            set.insert(norm.trim().to_string());
        }
        return set;
    }
    for win in chars.windows(3) {
        let s: String = win.iter().collect();
        if !s.trim().is_empty() {
            set.insert(s);
        }
    }
    set
}

fn trigram_cosine(a: &HashSet<String>, b: &HashSet<String>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f32;
    if inter == 0.0 {
        return 0.0;
    }
    inter / ((a.len() as f32).sqrt() * (b.len() as f32).sqrt())
}

/// Real Nightly Sleep Memory Consolidation:
/// Distills raw daily `episode` rows into 2-4 durable `fact` rows via local Gemma E4B (`LlmRouter`),
/// archives the consumed raw episodes, and runs SQLite WAL checkpoint.
pub async fn run_sleep_consolidation(
    state: &std::sync::Arc<crate::state::AppState>,
    manual: bool,
) -> Result<(usize, usize), String> {
    let episodes = state.memory_db.list_unconsolidated_episodes(18);
    let min_needed = if manual { 2 } else { 5 };
    if episodes.len() < min_needed {
        return Ok((0, 0));
    }

    let lines: Vec<String> = episodes
        .iter()
        .enumerate()
        .map(|(i, e)| format!("{}. {}", i + 1, e.content))
        .collect();
    let prompt = format!(
        "Ниже сырые эпизоды из недавнего общения с Сашей.\n\
         Выдели 2-4 САМЫХ ВАЖНЫХ долговременных факта (проекты, привычки, техника, люди, предпочтения, планы).\n\
         Игнорируй приветствия, мелкую болтовню и сиюминутные фразы.\n\
         Верни СТРОГО JSON-массив: [{{\"entity\":\"короткий_ключ\",\"content\":\"чёткий факт по-русски\",\"importance\":0.85}}] или [] если ничего важного нет.\n\n\
         Эпизоды:\n{}",
        lines.join("\n")
    );

    let prio = if manual {
        crate::llm_router::LlmPriority::CriticalAlert
    } else {
        crate::llm_router::LlmPriority::Background
    };
    let raw = crate::llm_router::chat_local_text(
        state,
        prio,
        "sleep_consolidation",
        true,
        "Ты — модуль ночной консолидации памяти Софии. Отвечай строго валидным JSON-массивом без пояснений.",
        &prompt,
        280,
        0.15,
        60,
    )
    .await?;

    let cleaned = crate::config::strip_bg_thinking_tags(&raw);
    let cleaned = cleaned
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let slice = if let (Some(a), Some(b)) = (cleaned.find('['), cleaned.rfind(']')) {
        if b >= a { &cleaned[a..=b] } else { cleaned }
    } else {
        cleaned
    };

    let mut created = 0usize;
    if let Ok(arr) = serde_json::from_str::<Vec<Value>>(slice) {
        for item in arr.into_iter().take(5) {
            let content = item["content"].as_str().unwrap_or("").trim();
            if content.chars().count() < 8 {
                continue;
            }
            let entity = item["entity"].as_str().unwrap_or("").trim();
            let imp = item["importance"].as_f64().unwrap_or(0.85) as f32;
            let id = state.memory_db.upsert_memory(
                "fact",
                entity,
                content,
                "sleep_consolidated",
                imp.clamp(0.65, 0.98),
                "sleep_consolidation",
            );
            if id > 0 {
                created += 1;
            }
        }
    }

    let ids: Vec<i64> = episodes.iter().map(|e| e.id).collect();
    let archived = state.memory_db.mark_episodes_consolidated(&ids);
    let _ = state.memory_db.compact_and_checkpoint();
    info!(
        "MemoryDb sleep consolidation: archived {} raw episodes -> {} durable facts",
        archived, created
    );
    Ok((archived, created))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_search_finds_russian_morphology_and_deduplicates() {
        let db = MemoryDb {
            conn: Mutex::new(Connection::open_in_memory().expect("in-memory sqlite")),
            path: PathBuf::from(":memory:"),
        };
        db.init_schema();
        let id1 = db.upsert_memory("fact", "hardware", "Саша собирает умную колонку на ESP32-P4", "excited", 0.9, "test");
        let id2 = db.upsert_memory("fact", "hardware", "Саша собирает умную колонку на ESP32-P4", "excited", 0.9, "test");
        let id3 = db.upsert_memory("fact", "coffee", "Саша любит крепкий капучино утром", "warm", 0.8, "test");
        assert!(id1 > 0 && id3 > 0);
        assert_eq!(id1, id2, "duplicate fact should be merged, not duplicated");

        let stats = db.stats_json();
        assert_eq!(stats["total"].as_i64(), Some(2));

        // Morphology query ("колонке" -> matches "колонку" via Russian stem/trigram)
        let hits = db.search_hybrid("как там дела с колонке ESP32", 5, None);
        assert!(!hits.is_empty(), "hybrid search must match Russian inflected form");
        assert!(hits[0].content.contains("ESP32-P4"));
    }

    #[test]
    fn emotional_afterglow_respects_ttl() {
        let db = MemoryDb {
            conn: Mutex::new(Connection::open_in_memory().expect("in-memory sqlite")),
            path: PathBuf::from(":memory:"),
        };
        db.init_schema();
        assert!(db.get_emotional_afterglow().is_none());
        db.set_emotional_afterglow("отбой тревоги — выдохнула", 600);
        assert_eq!(
            db.get_emotional_afterglow().as_deref(),
            Some("отбой тревоги — выдохнула")
        );
        // Simulate expired entry
        db.set_meta("emotional_afterglow", r#"{"text":"старое","until":1}"#);
        assert!(db.get_emotional_afterglow().is_none());
    }

    #[test]
    fn open_loops_capture_nudge_and_autoclose() {
        let db = MemoryDb {
            conn: Mutex::new(Connection::open_in_memory().expect("in-memory sqlite")),
            path: PathBuf::from(":memory:"),
        };
        db.init_schema();
        let id = db.add_open_loop("Завтра попробую перепаять контроллер питания на плате", "test");
        assert!(id > 0);
        let loop_rec = db.get_active_open_loop(0, 72 * 3600, 3600).expect("should find open loop");
        assert_eq!(loop_rec.id, id);
        db.touch_open_loop_nudge(id);
        // Within cooldown, should not immediately re-nudge
        assert!(db.get_active_open_loop(0, 72 * 3600, 3600).is_none());

        // Sasha reports finishing -> auto-closes the open loop
        let closed = db.close_matching_open_loops("Всё, починил и перепаял контроллер питания на плате!");
        assert_eq!(closed, 1);
        assert!(db.list_recent(Some("open_loop"), 5).is_empty());
    }

    #[test]
    fn tastes_seed_once_and_lore_searches_cleanly() {
        let db = MemoryDb {
            conn: Mutex::new(Connection::open_in_memory().expect("in-memory sqlite")),
            path: PathBuf::from(":memory:"),
        };
        db.init_schema();
        db.seed_default_tastes_once();
        db.seed_default_tastes_once(); // idempotent
        assert_eq!(db.list_recent(Some("taste"), 10).len(), 4);

        let taste_hits = db.search_hybrid("какой кофе ты любишь", 2, Some("taste"));
        assert!(!taste_hits.is_empty());
        assert!(taste_hits[0].content.contains("кофе"));

        db.upsert_memory("lore", "joke", "Поржали про кота который лёг на кнопку питания роутера", "funny", 0.82, "test");
        let lore_hits = db.search_hybrid("помнишь кота и роутер", 2, Some("lore"));
        assert!(!lore_hits.is_empty());
        assert!(lore_hits[0].content.contains("роутера"));
    }
}
