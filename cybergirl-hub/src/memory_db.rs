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
        // Safe idempotent v2.10.0 MemMe-style semantic vector + expiry/supersede columns
        let _ = c.execute("ALTER TABLE memories ADD COLUMN embedding BLOB", []);
        let _ = c.execute("ALTER TABLE memories ADD COLUMN valid_until INTEGER NOT NULL DEFAULT 0", []);
        let _ = c.execute("ALTER TABLE memories ADD COLUMN superseded_by INTEGER NOT NULL DEFAULT 0", []);
        // Safe idempotent v2.11.0 quantized int8 + 64-bit SimHash binary vector index columns
        let _ = c.execute("ALTER TABLE memories ADD COLUMN vec_i8 BLOB", []);
        let _ = c.execute("ALTER TABLE memories ADD COLUMN vec_bits INTEGER NOT NULL DEFAULT 0", []);
        let _ = c.execute("ALTER TABLE memories ADD COLUMN vec_dim INTEGER NOT NULL DEFAULT 0", []);
        let _ = c.execute("CREATE INDEX IF NOT EXISTS idx_memories_vec_dim ON memories(vec_dim, archived)", []);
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

        let emb_text = format!("{} {} {}", clean_entity, clean_content, clean_tags);
        let emb_vec = compute_best_vec(&emb_text, false);
        let emb_blob = pack_vec_le(&emb_vec);
        let vec_i8 = quantize_i8(&emb_vec);
        let vec_bits = simhash64(&emb_vec);
        let vec_dim = emb_vec.len() as i64;

        // 1. Exact entity match within same kind -> update in place with fresh embedding
        if !clean_entity.is_empty() {
            if let Ok(existing_id) = c.query_row(
                "SELECT id FROM memories WHERE kind = ?1 AND lower(entity) = ?2 AND archived = 0 AND superseded_by = 0 LIMIT 1",
                params![kind, clean_entity],
                |r| r.get::<_, i64>(0),
            ) {
                let _ = c.execute(
                    "UPDATE memories SET content = ?1, tags = ?2, importance = max(importance, ?3), updated_at = ?4, source = ?5, embedding = ?6, vec_i8 = ?7, vec_bits = ?8, vec_dim = ?9 WHERE id = ?10",
                    params![clean_content, clean_tags, importance, now, source, emb_blob, vec_i8, vec_bits, vec_dim, existing_id],
                );
                return existing_id;
            }
        }

        // 2. Semantic trigram dedup against recent 80 entries of the same kind
        let new_tri = char_trigrams(&clean_content);
        if let Ok(mut stmt) = c.prepare(
            "SELECT id, content FROM memories WHERE kind = ?1 AND archived = 0 AND superseded_by = 0 ORDER BY updated_at DESC LIMIT 80",
        ) {
            if let Ok(rows) = stmt.query_map(params![kind], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            }) {
                for row in rows.flatten() {
                    let sim = trigram_cosine(&new_tri, &char_trigrams(&row.1));
                    if sim >= 0.72 {
                        let _ = c.execute(
                            "UPDATE memories SET content = ?1, updated_at = ?2, importance = max(importance, ?3), embedding = ?4, vec_i8 = ?5, vec_bits = ?6, vec_dim = ?7 WHERE id = ?8",
                            params![clean_content, now, importance, emb_blob, vec_i8, vec_bits, vec_dim, row.0],
                        );
                        return row.0;
                    }
                }
            }
        }

        // 3. Insert new row with semantic embedding
        let _ = c.execute(
            "INSERT INTO memories(kind, entity, content, tags, importance, q_value, created_at, updated_at, source, embedding, vec_i8, vec_bits, vec_dim)
             VALUES (?1, ?2, ?3, ?4, ?5, 0.5, ?6, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![kind, clean_entity, clean_content, clean_tags, importance.clamp(0.1, 1.0), now, source, emb_blob, vec_i8, vec_bits, vec_dim],
        );
        c.last_insert_rowid()
    }

    /// Sets an expiry timestamp (Unix secs) on a memory row so stale temporary facts auto-expire.
    pub fn set_valid_until(&self, id: i64, valid_until_unix: i64) {
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "UPDATE memories SET valid_until = ?1 WHERE id = ?2",
            params![valid_until_unix, id],
        );
    }

    /// Re-indexes all active memories with the currently active embedder (384d ONNX neural or 128d built-in)
    /// into int8 quantized blobs + 64-bit SimHash signatures.
    pub fn reindex_all_embeddings(&self) -> Value {
        let rows: Vec<(i64, String, String, String)> = {
            let Ok(c) = self.conn.lock() else { return json!({"ok": false}); };
            let mut out = Vec::new();
            if let Ok(mut stmt) = c.prepare("SELECT id, entity, content, tags FROM memories WHERE archived = 0") {
                if let Ok(iter) = stmt.query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                }) {
                    for row in iter.flatten() {
                        out.push(row);
                    }
                }
            }
            out
        };
        let mut updated = 0usize;
        let dim = crate::embedder_onnx::active_dim() as i64;
        if let Ok(c) = self.conn.lock() {
            for (id, entity, content, tags) in rows {
                let text = format!("{} {} {}", entity, content, tags);
                let vec = compute_best_vec(&text, false);
                let blob = pack_vec_le(&vec);
                let vi8 = quantize_i8(&vec);
                let bits = simhash64(&vec);
                let d = vec.len() as i64;
                if c.execute(
                    "UPDATE memories SET embedding = ?1, vec_i8 = ?2, vec_bits = ?3, vec_dim = ?4 WHERE id = ?5",
                    params![blob, vi8, bits, d, id],
                )
                .is_ok()
                {
                    updated += 1;
                }
            }
        }
        json!({
            "ok": true,
            "reindexed": updated,
            "dim": dim,
            "embedder": crate::embedder_onnx::status_json(),
        })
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

        let q_vec = compute_best_vec(query, true);
        let q_i8 = quantize_i8(&q_vec);
        let q_bits = simhash64(&q_vec);
        let q_dim = q_vec.len() as i64;
        let mut cand_emb: HashMap<i64, Option<Vec<u8>>> = HashMap::new();
        let mut cand_i8: HashMap<i64, Option<Vec<u8>>> = HashMap::new();

        // Phase B0 (v2.11.0): Fast 64-bit SimHash binary prefilter across up to 2,000 active rows
        if !query.trim().is_empty() {
            let bits_sql = if kind_filter.is_some() {
                "SELECT id, vec_bits FROM memories WHERE archived = 0 AND superseded_by = 0 AND (valid_until = 0 OR valid_until > ?2) AND vec_dim = ?3 AND kind = ?1 LIMIT 2000"
            } else {
                "SELECT id, vec_bits FROM memories WHERE archived = 0 AND superseded_by = 0 AND (valid_until = 0 OR valid_until > ?1) AND vec_dim = ?2 LIMIT 2000"
            };
            let mut coarse: Vec<(i64, u32)> = Vec::new();
            if let Ok(mut stmt) = c.prepare(bits_sql) {
                let bits_map = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(i64, i64)> {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                };
                let rows_res = if let Some(kf) = kind_filter {
                    stmt.query_map(params![kf, now, q_dim], bits_map)
                } else {
                    stmt.query_map(params![now, q_dim], bits_map)
                };
                if let Ok(rows) = rows_res {
                    for (id, bits) in rows.flatten() {
                        let dist = ((bits ^ q_bits) as u64).count_ones();
                        coarse.push((id, dist));
                    }
                }
            }
            if !coarse.is_empty() {
                coarse.sort_by_key(|x| x.1);
                coarse.truncate(64);
                for (cid, _) in coarse {
                    if let Ok((rec, emb, vi8)) = c.query_row(
                        "SELECT id, kind, entity, content, tags, importance, q_value, created_at, updated_at, access_count, source, embedding, vec_i8 FROM memories WHERE id = ?1",
                        params![cid],
                        |r| {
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
                                r.get::<_, Option<Vec<u8>>>(11).unwrap_or(None),
                                r.get::<_, Option<Vec<u8>>>(12).unwrap_or(None),
                            ))
                        },
                    ) {
                        cand_emb.entry(rec.id).or_insert(emb);
                        cand_i8.entry(rec.id).or_insert(vi8);
                        candidates.entry(rec.id).or_insert((rec, 0.0));
                    }
                }
            }
        }

        // Phase A: FTS5 matches (fast index lookup, skipping superseded & expired rows)
        if !fts_q.is_empty() {
            let sql = if kind_filter.is_some() {
                "SELECT m.id, m.kind, m.entity, m.content, m.tags, m.importance, m.q_value, m.created_at, m.updated_at, m.access_count, m.source, bm25(memories_fts), m.embedding
                 FROM memories_fts f
                 JOIN memories m ON m.id = f.rowid
                 WHERE memories_fts MATCH ?1 AND m.archived = 0 AND m.superseded_by = 0 AND (m.valid_until = 0 OR m.valid_until > ?3) AND m.kind = ?2
                 ORDER BY bm25(memories_fts) ASC
                 LIMIT 40"
            } else {
                "SELECT m.id, m.kind, m.entity, m.content, m.tags, m.importance, m.q_value, m.created_at, m.updated_at, m.access_count, m.source, bm25(memories_fts), m.embedding
                 FROM memories_fts f
                 JOIN memories m ON m.id = f.rowid
                 WHERE memories_fts MATCH ?1 AND m.archived = 0 AND m.superseded_by = 0 AND (m.valid_until = 0 OR m.valid_until > ?2)
                 ORDER BY bm25(memories_fts) ASC
                 LIMIT 40"
            };
            if let Ok(mut stmt) = c.prepare(sql) {
                let mapper = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(MemoryRecord, f64, Option<Vec<u8>>)> {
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
                        r.get::<_, Option<Vec<u8>>>(12).unwrap_or(None),
                    ))
                };
                let rows_res = if let Some(kf) = kind_filter {
                    stmt.query_map(params![fts_q, kf, now], mapper)
                } else {
                    stmt.query_map(params![fts_q, now], mapper)
                };
                if let Ok(rows) = rows_res {
                    for (rec, bm25, emb) in rows.flatten() {
                        let fts_norm = ((-bm25 as f32).max(0.0) / 10.0).min(1.0);
                        cand_emb.insert(rec.id, emb);
                        candidates.insert(rec.id, (rec, fts_norm.max(0.25)));
                    }
                }
            }
        }

        // Phase B: Top recent/important rows for semantic vector & fuzzy associative recall
        let recent_sql = if kind_filter.is_some() {
            "SELECT id, kind, entity, content, tags, importance, q_value, created_at, updated_at, access_count, source, embedding
             FROM memories WHERE archived = 0 AND superseded_by = 0 AND (valid_until = 0 OR valid_until > ?2) AND kind = ?1
             ORDER BY importance DESC, updated_at DESC LIMIT 120"
        } else {
            "SELECT id, kind, entity, content, tags, importance, q_value, created_at, updated_at, access_count, source, embedding
             FROM memories WHERE archived = 0 AND superseded_by = 0 AND (valid_until = 0 OR valid_until > ?1)
             ORDER BY importance DESC, updated_at DESC LIMIT 160"
        };
        if let Ok(mut stmt) = c.prepare(recent_sql) {
            let mapper = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(MemoryRecord, Option<Vec<u8>>)> {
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
                    r.get::<_, Option<Vec<u8>>>(11).unwrap_or(None),
                ))
            };
            let rows_res = if let Some(kf) = kind_filter {
                stmt.query_map(params![kf, now], mapper)
            } else {
                stmt.query_map(params![now], mapper)
            };
            if let Ok(rows) = rows_res {
                for (rec, emb) in rows.flatten() {
                    cand_emb.entry(rec.id).or_insert(emb);
                    candidates.entry(rec.id).or_insert((rec, 0.0));
                }
            }
        }

        // Phase C: Hybrid RRF-inspired scoring (FTS5 + Dense Semantic Vector + Trigram + Importance + Recency)
        let mut scored: Vec<MemoryRecord> = candidates
            .into_values()
            .map(|(mut rec, fts_norm)| {
                let text_for_tri = format!("{} {} {}", rec.entity, rec.content, rec.tags);
                let tri_sim = if q_tri.is_empty() {
                    0.0
                } else {
                    trigram_cosine(&q_tri, &char_trigrams(&text_for_tri))
                };
                let vec_sim = if query.trim().is_empty() {
                    0.0
                } else if let Some(Some(vi8)) = cand_i8.get(&rec.id) {
                    if vi8.len() == q_i8.len() {
                        dot_i8_sim(&q_i8, vi8).max(0.0)
                    } else {
                        vec_cosine(&q_vec, &compute_best_vec(&text_for_tri, false)).max(0.0)
                    }
                } else {
                    let doc_vec = cand_emb
                        .get(&rec.id)
                        .and_then(|o| o.as_deref())
                        .and_then(unpack_vec_le)
                        .filter(|v| v.len() == q_vec.len())
                        .unwrap_or_else(|| compute_best_vec(&text_for_tri, false));
                    vec_cosine(&q_vec, &doc_vec).max(0.0)
                };
                let age_days = ((now - rec.updated_at).max(0) as f32) / 86400.0;
                let recency = 1.0 / (1.0 + age_days / 14.0);
                rec.score = 0.34 * fts_norm
                    + 0.32 * vec_sim
                    + 0.20 * tri_sim
                    + 0.08 * rec.importance
                    + 0.06 * recency;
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

const SEM_DIM: usize = 128;

/// 24 Russian/Ukrainian/English semantic concept clusters so associative queries
/// (e.g. "резервное питание и свет" <-> "аккумулятор LiFePO4 и инвертор") match with zero exact word overlap.
const CONCEPT_CLUSTERS: &[&[&str]] = &[
    &["свет", "блекаут", "отключен", "питан", "резервн", "инвертор", "lifepo", "акб", "аккумулятор", "батаре", "солнеч", "генератор", "зарядк", "электрич", "график", "зоэ", "дтэк"],
    &["интернет", "сеть", "оптик", "роутер", "megalan", "мегалан", "nodeny", "userside", "юзерсайд", "абонент", "кабел", "ону", "onu", "пинг", "вайфай", "wifi", "сервер"],
    &["дрон", "fpv", "фпв", "шахед", "бпла", "каб", "молн", "тревог", "пво", "ппо", "небо", "сирен", "отбой", "ракет", "баллист", "sdr", "plutosdr", "антенн", "частот"],
    &["3d", "принтер", "печат", "openscad", "stl", "petg", "pla", "корпус", "пластик", "модел", "сопло", "стол"],
    &["esp32", "прошивк", "плат", "пайк", "пая", "камер", "ov02c10", "lvgl", "экран", "диспле", "датчик", "микроконтрол", "железк"],
    &["устал", "сон", "спат", "выгорел", "болит", "голов", "спин", "здоров", "отдохн", "давлен", "простуд", "таблетк"],
    &["кофе", "капучин", "латте", "чай", "еда", "ужин", "завтрак", "обед", "кухн", "готов", "пицц", "вкусн"],
    &["музык", "трек", "плейлист", "песн", "наушник", "синтвейв", "лоу-фай", "звук", "колонк", "радио"],
    &["код", "rust", "раст", "kotlin", "котлин", "android", "андроид", "github", "гитхаб", "баг", "компил", "скрипт", "python", "apk"],
    &["телефон", "samsung", "самсунг", "s25", "oneplus", "процессор", "snapdragon", "npu", "gpu", "gemma", "гемма", "нейросет", "модел"],
    &["погод", "дожд", "снег", "мороз", "ветер", "тепло", "холод", "жар", "туман", "солнц"],
    &["машин", "авто", "дорог", "поездк", "рул", "бензин", "гараж", "колес", "запорож"],
    &["колледж", "учеб", "экзамен", "курсов", "диплом", "горн", "электромех", "автоматиз", "конспект"],
    &["дом", "квартир", "комнат", "уют", "ламп", "tuya", "туя", "умный дом", "розетк", "подсветк"],
    &["настроен", "весел", "смех", "груст", "бесит", "рад", "любл", "обним", "скуча", "тепл"],
    &["фильм", "кино", "сериал", "игр", "youtube", "ютуб", "видео", "стрим", "книг"],
    &["работ", "заявк", "клиент", "коллег", "начальник", "смен", "дежур", "офис", "задач"],
    &["деньг", "бюджет", "куп", "цен", "магазин", "заказ", "доставк", "посылк", "нов почт"],
    &["утр", "вечер", "ноч", "завтра", "выходн", "план", "напомн", "встреч"],
    &["кот", "собак", "питом", "животн"],
    &["фото", "селфи", "картинк", "скин", "милен", "софи", "внешност"],
    &["голос", "микрофон", "озвучк", "tts", "stt", "supertonic", "gigaam", "ударен"],
    &["память", "sqlite", "бэкап", "архив", "синхрон", "дневник", "сны"],
    &["безопасн", "парол", "токен", "ключ", "vpn", "прокси", "ssh"],
];

fn fnv1a_32(s: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    h
}

pub fn compute_semantic_vec(text: &str) -> Vec<f32> {
    let low = text.to_lowercase();
    let mut vec = vec![0.0_f32; SEM_DIM];

    // 0..24: Curated semantic concept clusters (high weight for true associative recall)
    for (ci, kws) in CONCEPT_CLUSTERS.iter().enumerate() {
        let mut hits = 0.0_f32;
        for kw in *kws {
            if low.contains(kw) {
                hits += 1.0;
            }
        }
        if hits > 0.0 {
            vec[ci] = (1.0 + hits.ln()) * 2.2;
        }
    }

    // 24..128: Hashed Russian-stemmed tokens + character 3-grams for open vocabulary
    let bucket_count = SEM_DIM - 24;
    for raw in low.split(|c: char| !c.is_alphanumeric()) {
        if raw.chars().count() < 3 {
            continue;
        }
        let stem = ru_stem_prefix(raw);
        let h = fnv1a_32(&stem);
        let idx = 24 + (h as usize % bucket_count);
        let sign = if (h & 1) == 0 { 1.0 } else { -1.0 };
        vec[idx] += sign * 1.0;
    }
    for tri in char_trigrams(&low) {
        let h = fnv1a_32(&tri);
        let idx = 24 + (h as usize % bucket_count);
        let sign = if (h & 2) == 0 { 1.0 } else { -1.0 };
        vec[idx] += sign * 0.25;
    }

    let norm = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-6 {
        for x in &mut vec {
            *x /= norm;
        }
    }
    vec
}

fn pack_vec_le(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

fn unpack_vec_le(bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.len() != SEM_DIM * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(SEM_DIM);
    for ch in bytes.chunks_exact(4) {
        out.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
    }
    Some(out)
}

fn vec_cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum::<f32>()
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
    let sc_schema = json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": {
                "entity": { "type": "string" },
                "content": { "type": "string" },
                "importance": { "type": "number" }
            },
            "required": ["entity", "content", "importance"],
            "additionalProperties": false
        }
    });
    let raw = crate::llm_router::chat_local_json_schema(
        state,
        prio,
        "sleep_consolidation",
        "Ты — модуль ночной консолидации памяти Софии. Отвечай строго валидным JSON-массивом без пояснений.",
        &prompt,
        280,
        0.15,
        60,
        sc_schema,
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


pub fn compute_best_vec(text: &str, is_query: bool) -> Vec<f32> {
    if let Some(v) = crate::embedder_onnx::embed_text(text, is_query) {
        if !v.is_empty() {
            return v;
        }
    }
    compute_semantic_vec(text)
}

/// Scalar int8 quantization of an L2-normalized vector (4x smaller than f32).
pub fn quantize_i8(v: &[f32]) -> Vec<u8> {
    v.iter()
        .map(|&x| (x.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8)
        .collect()
}

/// Fast cosine similarity on L2-normalized int8-quantized vectors.
pub fn dot_i8_sim(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot: i32 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += (x as i8 as i32) * (y as i8 as i32);
    }
    (dot as f32) / (127.0 * 127.0)
}

/// 64-bit locality-sensitive SimHash signature for sub-millisecond Hamming prefiltering.
pub fn simhash64(v: &[f32]) -> i64 {
    let mut bits: u64 = 0;
    for b in 0..64u64 {
        let mut acc = 0.0_f32;
        let mut h = 0x9e3779b97f4a7c15u64 ^ (b.wrapping_mul(0xbf58476d1ce4e5b9));
        for &val in v {
            h = h.wrapping_mul(0x94d049bb133111eb) ^ (h >> 31);
            if (h & 1) == 0 {
                acc += val;
            } else {
                acc -= val;
            }
        }
        if acc >= 0.0 {
            bits |= 1u64 << b;
        }
    }
    bits as i64
}


// ==================== v2.13.0 Behavioral Rhythm & Style Profiler (#51) ====================

const RHYTHM_META_KEY: &str = "sasha_rhythm_v1";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SashaRhythmProfile {
    pub total_turns: u64,
    pub ema_user_words: f32,
    #[serde(default)]
    pub recent_words: Vec<u16>,
    #[serde(default)]
    pub hour_hist: [u32; 24],
    /// 0 = ночь (0..5), 1 = утро (6..11), 2 = день (12..17), 3 = вечер (18..23)
    #[serde(default)]
    pub proactive_sent_by_period: [u32; 4],
    #[serde(default)]
    pub proactive_replied_by_period: [u32; 4],
    #[serde(default)]
    pub last_proactive_unix: i64,
    #[serde(default)]
    pub last_proactive_period: u8,
    #[serde(default)]
    pub last_proactive_counted: bool,
    #[serde(default)]
    pub last_acoustic_note: String,
    #[serde(default)]
    pub last_acoustic_unix: i64,
}

impl SashaRhythmProfile {
    pub fn period_of_hour(hour: u8) -> usize {
        match hour % 24 {
            0..=5 => 0,
            6..=11 => 1,
            12..=17 => 2,
            _ => 3,
        }
    }

    fn period_label_ru(period: usize) -> &'static str {
        match period {
            0 => "ночью",
            1 => "утром",
            2 => "днём",
            _ => "вечером",
        }
    }

    pub fn record_user_turn_at(&mut self, user_text: &str, local_hour: u8, now_unix: i64) {
        let words = user_text.split_whitespace().count().min(500) as u16;
        if words == 0 {
            return;
        }
        self.total_turns = self.total_turns.saturating_add(1);
        if self.total_turns == 1 || self.ema_user_words <= 0.0 {
            self.ema_user_words = words as f32;
        } else {
            self.ema_user_words = 0.85 * self.ema_user_words + 0.15 * (words as f32);
        }
        self.recent_words.push(words);
        if self.recent_words.len() > 5 {
            let drop_n = self.recent_words.len() - 5;
            self.recent_words.drain(0..drop_n);
        }
        let h = (local_hour as usize) % 24;
        self.hour_hist[h] = self.hour_hist[h].saturating_add(1);

        if self.last_proactive_unix > 0
            && !self.last_proactive_counted
            && now_unix >= self.last_proactive_unix
            && (now_unix - self.last_proactive_unix) <= 1800
        {
            let p = (self.last_proactive_period as usize).min(3);
            self.proactive_replied_by_period[p] =
                self.proactive_replied_by_period[p].saturating_add(1);
            self.last_proactive_counted = true;
        }
    }

    pub fn record_proactive_sent_at(&mut self, local_hour: u8, now_unix: i64) {
        let p = Self::period_of_hour(local_hour);
        self.proactive_sent_by_period[p] = self.proactive_sent_by_period[p].saturating_add(1);
        self.last_proactive_unix = now_unix;
        self.last_proactive_period = p as u8;
        self.last_proactive_counted = false;
    }

    pub fn record_acoustic_at(&mut self, tone_tag: &str, now_unix: i64) {
        let t = tone_tag.trim();
        if !t.is_empty() {
            self.last_acoustic_note = t.chars().take(48).collect();
            self.last_acoustic_unix = now_unix;
        }
    }

    pub fn peak_3h_window(&self) -> Option<(usize, usize, u32)> {
        let mut best_h = 0usize;
        let mut best_sum = 0u32;
        for h in 0..24 {
            let s = self.hour_hist[h]
                + self.hour_hist[(h + 1) % 24]
                + self.hour_hist[(h + 2) % 24];
            if s > best_sum {
                best_sum = s;
                best_h = h;
            }
        }
        if best_sum >= 3 {
            Some((best_h, (best_h + 3) % 24, best_sum))
        } else {
            None
        }
    }

    pub fn prompt_line_at(&self, current_hour: u8, now_unix: i64) -> Option<String> {
        if self.total_turns < 3 {
            return None;
        }
        let mut parts: Vec<String> = Vec::with_capacity(4);

        let tail_start = self.recent_words.len().saturating_sub(3);
        let tail = &self.recent_words[tail_start..];
        let recent_avg = if tail.is_empty() {
            self.ema_user_words
        } else {
            tail.iter().map(|&w| w as f32).sum::<f32>() / (tail.len() as f32)
        };
        if tail.len() >= 3 && recent_avg <= 4.5 {
            parts.push("сейчас отвечает коротко — не грузи длинными простынями".to_string());
        } else if tail.len() >= 3 && recent_avg >= 18.0 {
            parts.push("сейчас пишет развёрнуто — в настроении поболтать".to_string());
        } else {
            let avg_w = self.ema_user_words.round().max(1.0) as u32;
            parts.push(format!("обычно пишет по ~{} сл.", avg_w));
        }

        if self.total_turns >= 10 {
            if let Some((h0, h1, _)) = self.peak_3h_window() {
                parts.push(format!("пик активности {:02}:00–{:02}:00", h0, h1));
            }
        }

        let p = Self::period_of_hour(current_hour);
        let sent = self.proactive_sent_by_period[p];
        if sent >= 4 {
            let rate = (self.proactive_replied_by_period[p] as f32) / (sent as f32);
            if rate <= 0.25 {
                parts.push(format!(
                    "{} редко откликается на инициативу — не навязывайся",
                    Self::period_label_ru(p)
                ));
            } else if rate >= 0.65 {
                parts.push(format!(
                    "{} охотно откликается на инициативу",
                    Self::period_label_ru(p)
                ));
            }
        }

        if !self.last_acoustic_note.is_empty()
            && now_unix >= self.last_acoustic_unix
            && (now_unix - self.last_acoustic_unix) <= 1200
        {
            parts.push(format!("по голосу: {}", self.last_acoustic_note));
        }

        Some(format!("Ритм и стиль Саши: {}", parts.join("; ")))
    }

    pub fn status_json_at(&self, current_hour: u8, now_unix: i64) -> Value {
        let peak = self
            .peak_3h_window()
            .map(|(h0, h1, c)| json!({"from_hour": h0, "to_hour": h1, "turns": c}));
        let hit_rates: Vec<Value> = (0..4)
            .map(|p| {
                let sent = self.proactive_sent_by_period[p];
                let replied = self.proactive_replied_by_period[p];
                let rate = if sent > 0 {
                    ((replied as f32 / sent as f32) * 100.0).round() as u32
                } else {
                    0
                };
                json!({
                    "period": Self::period_label_ru(p),
                    "sent": sent,
                    "replied": replied,
                    "hit_rate_pct": rate
                })
            })
            .collect();
        json!({
            "total_turns": self.total_turns,
            "ema_user_words": (self.ema_user_words * 10.0).round() / 10.0,
            "recent_words": self.recent_words,
            "peak_3h_window": peak,
            "proactive_by_period": hit_rates,
            "last_acoustic_note": self.last_acoustic_note,
            "prompt_line": self.prompt_line_at(current_hour, now_unix)
        })
    }
}

impl MemoryDb {
    pub fn load_rhythm_profile(&self) -> SashaRhythmProfile {
        self.get_meta(RHYTHM_META_KEY)
            .and_then(|raw| serde_json::from_str::<SashaRhythmProfile>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save_rhythm_profile(&self, profile: &SashaRhythmProfile) {
        if let Ok(raw) = serde_json::to_string(profile) {
            self.set_meta(RHYTHM_META_KEY, &raw);
        }
    }

    pub fn record_user_rhythm_turn(&self, user_text: &str) {
        use chrono::Timelike;
        let now_local = chrono::Local::now();
        let hour = now_local.hour() as u8;
        let now_unix = Utc::now().timestamp();
        let mut prof = self.load_rhythm_profile();
        prof.record_user_turn_at(user_text, hour, now_unix);
        self.save_rhythm_profile(&prof);
    }

    pub fn record_proactive_sent(&self) {
        use chrono::Timelike;
        let now_local = chrono::Local::now();
        let hour = now_local.hour() as u8;
        let now_unix = Utc::now().timestamp();
        let mut prof = self.load_rhythm_profile();
        prof.record_proactive_sent_at(hour, now_unix);
        self.save_rhythm_profile(&prof);
    }

    pub fn record_voice_acoustic(&self, tone_tag: &str) {
        let now_unix = Utc::now().timestamp();
        let mut prof = self.load_rhythm_profile();
        prof.record_acoustic_at(tone_tag, now_unix);
        self.save_rhythm_profile(&prof);
    }

    pub fn rhythm_prompt_line(&self) -> Option<String> {
        use chrono::Timelike;
        let hour = chrono::Local::now().hour() as u8;
        let now_unix = Utc::now().timestamp();
        self.load_rhythm_profile().prompt_line_at(hour, now_unix)
    }

    pub fn rhythm_status_json(&self) -> Value {
        use chrono::Timelike;
        let hour = chrono::Local::now().hour() as u8;
        let now_unix = Utc::now().timestamp();
        self.load_rhythm_profile().status_json_at(hour, now_unix)
    }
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

    #[test]
    fn semantic_vector_recalls_zero_word_overlap_and_filters_expired() {
        let db = MemoryDb {
            conn: Mutex::new(Connection::open_in_memory().expect("in-memory sqlite")),
            path: PathBuf::from(":memory:"),
        };
        db.init_schema();
        db.upsert_memory("fact", "power", "Саша купил аккумулятор LiFePO4 и гибридный инвертор", "diy", 0.9, "test");
        db.upsert_memory("fact", "coffee", "Саша любит крепкий капучино утром", "warm", 0.9, "test");
        let exp_id = db.upsert_memory("fact", "temp", "Временное отключение света сегодня в 14:00", "temp", 0.95, "test");
        db.set_valid_until(exp_id, 1); // expired in the past

        // Zero overlapping words with "аккумулятор LiFePO4 и гибридный инвертор"!
        let hits = db.search_hybrid("как там дела с резервным питанием и блекаутом?", 3, Some("fact"));
        assert!(!hits.is_empty());
        assert!(hits[0].content.contains("LiFePO4"), "expected semantic match first, got: {:?}", hits[0].content);
        assert!(hits.iter().all(|h| h.id != exp_id), "expired fact must be filtered out");
    }

    #[test]
    fn quantized_int8_and_simhash64_preserve_vector_order() {
        let db = MemoryDb {
            conn: Mutex::new(Connection::open_in_memory().unwrap()),
            path: PathBuf::from(":memory:"),
        };
        db.init_schema();
        db.upsert_memory("fact", "drone", "Собираю квадрокоптер на полетнике SpeedyBee и ELRS", "fpv", 0.9, "test");
        db.upsert_memory("fact", "coffee", "Люблю крепкий эспрессо утром без сахара", "food", 0.9, "test");
        let re = db.reindex_all_embeddings();
        assert_eq!(re["ok"], true);
        assert_eq!(re["reindexed"], 2);
        let hits = db.search_hybrid("дрон и радиоуправление", 2, Some("fact"));
        assert!(!hits.is_empty());
        assert_eq!(hits[0].entity, "drone");

        let v1 = compute_semantic_vec("дрон fpv elrs");
        let v2 = compute_semantic_vec("квадрокоптер fpv");
        let v3 = compute_semantic_vec("эспрессо кофе завтрак");
        let s12 = dot_i8_sim(&quantize_i8(&v1), &quantize_i8(&v2));
        let s13 = dot_i8_sim(&quantize_i8(&v1), &quantize_i8(&v3));
        assert!(s12 > s13, "expected s12 ({}) > s13 ({})", s12, s13);
    }

    #[test]
    fn rhythm_profiler_detects_terse_streak_and_peak_hours() {
        let mut prof = SashaRhythmProfile::default();
        assert!(prof.prompt_line_at(21, 1000).is_none()); // < 3 turns

        for i in 0..8 {
            prof.record_user_turn_at("обычное сообщение средней длины для теста ритма", 21, 1000 + i * 60);
        }
        for i in 0..3 {
            prof.record_user_turn_at("ок да", 22, 2000 + i * 60);
        }
        let line = prof.prompt_line_at(22, 2300).expect("prompt line after 11 turns");
        assert!(line.contains("отвечает коротко"), "got: {}", line);
        assert!(line.contains("пик активности"), "got: {}", line);
    }

    #[test]
    fn rhythm_profiler_tracks_proactive_hit_rate_once_within_30m() {
        let mut prof = SashaRhythmProfile::default();
        // 4 evening proactive messages, Sasha replies to 3 of them within 10 min
        for i in 0..4 {
            let t0 = 10_000 + i * 5000;
            prof.record_proactive_sent_at(20, t0);
            if i < 3 {
                prof.record_user_turn_at("привет, всё нормально", 20, t0 + 300);
                // Second reply in same window must NOT double-count!
                prof.record_user_turn_at("ещё одно сообщение", 20, t0 + 400);
            }
        }
        assert_eq!(prof.proactive_sent_by_period[3], 4);
        assert_eq!(prof.proactive_replied_by_period[3], 3);
        let line = prof.prompt_line_at(20, 30_000).unwrap();
        assert!(line.contains("вечером охотно откликается"), "got: {}", line);
    }

    #[test]
    fn rhythm_profiler_persists_roundtrip_and_voice_acoustic() {
        let db = MemoryDb {
            conn: Mutex::new(Connection::open_in_memory().unwrap()),
            path: PathBuf::from(":memory:"),
        };
        db.init_schema();
        db.record_user_rhythm_turn("первое сообщение");
        db.record_user_rhythm_turn("второе сообщение");
        db.record_user_rhythm_turn("третье сообщение");
        db.record_voice_acoustic("тихий/уставший голос");

        let line = db.rhythm_prompt_line().expect("rhythm prompt line");
        assert!(line.contains("тихий/уставший голос"), "got: {}", line);
        let st = db.rhythm_status_json();
        assert_eq!(st["total_turns"], 3);
    }
}
