//! Native pure-Rust offline Kiwix `.zim` reader & RAG engine (v2.8.0).
//!
//! Reads `.zim` archives (openZIM v5/v6, uncompressed / Zstd / XZ clusters) directly from
//! `$CYBERGIRL_DATA_DIR/wiki/*.zim` (e.g. `/sdcard/SophiaHub/wiki/wikipedia_ru_all_nopic.zim`)
//! using O(log N) binary search over the on-disk URL/Title pointer tables with minimal RAM usage.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const ZIM_MAGIC: u32 = 72_173_914; // 0x044D495A ("ZIM\x04")
const MAX_CLUSTER_READ_BYTES: usize = 32 * 1024 * 1024;
const MAX_REDIRECT_HOPS: usize = 6;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZimArchiveInfo {
    pub file_name: String,
    pub path: String,
    pub size_mb: f64,
    pub major_version: u16,
    pub minor_version: u16,
    pub article_count: u32,
    pub cluster_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiHit {
    pub archive: String,
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone)]
struct ZimHeader {
    major_version: u16,
    minor_version: u16,
    article_count: u32,
    cluster_count: u32,
    url_ptr_pos: u64,
    title_ptr_pos: u64,
    cluster_ptr_pos: u64,
    mime_list_pos: u64,
}

#[derive(Debug, Clone)]
enum DirEntry {
    Article {
        mime_type: u16,
        namespace: u8,
        cluster_num: u32,
        blob_num: u32,
        url: String,
        title: String,
    },
    Redirect {
        namespace: u8,
        redirect_idx: u32,
        url: String,
        title: String,
    },
    Other {
        namespace: u8,
        url: String,
        title: String,
    },
}

impl DirEntry {
    fn namespace(&self) -> u8 {
        match self {
            DirEntry::Article { namespace, .. }
            | DirEntry::Redirect { namespace, .. }
            | DirEntry::Other { namespace, .. } => *namespace,
        }
    }

    fn url(&self) -> &str {
        match self {
            DirEntry::Article { url, .. }
            | DirEntry::Redirect { url, .. }
            | DirEntry::Other { url, .. } => url,
        }
    }

    fn title(&self) -> &str {
        match self {
            DirEntry::Article { title, url, .. }
            | DirEntry::Redirect { title, url, .. }
            | DirEntry::Other { title, url, .. } => {
                if title.is_empty() {
                    url
                } else {
                    title
                }
            }
        }
    }
}

pub fn wiki_dir() -> PathBuf {
    let dir = crate::config::data_dir().join("wiki");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn discover_zim_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![wiki_dir()];
    let dl_wiki = PathBuf::from("/sdcard/Download/wiki");
    if dl_wiki.is_dir() && !dirs.contains(&dl_wiki) {
        dirs.push(dl_wiki);
    }
    for d in dirs {
        if let Ok(rd) = fs::read_dir(&d) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file() {
                    if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                        if ext.eq_ignore_ascii_case("zim") {
                            out.push(p);
                        }
                    }
                }
            }
        }
    }
    out.sort();
    out
}

pub fn status_json() -> Value {
    let files = discover_zim_files();
    let mut archives = Vec::new();
    let mut total_articles: u64 = 0;
    for p in &files {
        if let Ok(mut f) = File::open(p) {
            if let Ok(hdr) = read_header(&mut f) {
                let size_mb = fs::metadata(p).map(|m| m.len() as f64 / (1024.0 * 1024.0)).unwrap_or(0.0);
                total_articles += hdr.article_count as u64;
                archives.push(ZimArchiveInfo {
                    file_name: p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                    path: p.to_string_lossy().to_string(),
                    size_mb: (size_mb * 10.0).round() / 10.0,
                    major_version: hdr.major_version,
                    minor_version: hdr.minor_version,
                    article_count: hdr.article_count,
                    cluster_count: hdr.cluster_count,
                });
            }
        }
    }
    json!({
        "ok": true,
        "wiki_dir": wiki_dir().to_string_lossy().to_string(),
        "archive_count": archives.len(),
        "total_articles": total_articles,
        "archives": archives,
    })
}

fn read_u16_le<R: Read>(r: &mut R) -> Result<u16, String> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b).map_err(|e| format!("read u16: {}", e))?;
    Ok(u16::from_le_bytes(b))
}

fn read_u32_le<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).map_err(|e| format!("read u32: {}", e))?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64_le<R: Read>(r: &mut R) -> Result<u64, String> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|e| format!("read u64: {}", e))?;
    Ok(u64::from_le_bytes(b))
}

fn read_cstr<R: Read>(r: &mut R, max_len: usize) -> Result<String, String> {
    let mut buf = Vec::with_capacity(64);
    let mut byte = [0u8; 1];
    while buf.len() < max_len {
        r.read_exact(&mut byte).map_err(|e| format!("read cstr: {}", e))?;
        if byte[0] == 0 {
            break;
        }
        buf.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&buf).to_string())
}

fn read_header(f: &mut File) -> Result<ZimHeader, String> {
    f.seek(SeekFrom::Start(0)).map_err(|e| format!("seek header: {}", e))?;
    let mut raw = [0u8; 80];
    f.read_exact(&mut raw).map_err(|e| format!("read header: {}", e))?;
    let magic = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    if magic != ZIM_MAGIC {
        return Err(format!("invalid ZIM magic: 0x{:08x}", magic));
    }
    Ok(ZimHeader {
        major_version: u16::from_le_bytes(raw[4..6].try_into().unwrap()),
        minor_version: u16::from_le_bytes(raw[6..8].try_into().unwrap()),
        article_count: u32::from_le_bytes(raw[24..28].try_into().unwrap()),
        cluster_count: u32::from_le_bytes(raw[28..32].try_into().unwrap()),
        url_ptr_pos: u64::from_le_bytes(raw[32..40].try_into().unwrap()),
        title_ptr_pos: u64::from_le_bytes(raw[40..48].try_into().unwrap()),
        cluster_ptr_pos: u64::from_le_bytes(raw[48..56].try_into().unwrap()),
        mime_list_pos: u64::from_le_bytes(raw[56..64].try_into().unwrap()),
    })
}

fn read_mime_list(f: &mut File, hdr: &ZimHeader) -> Vec<String> {
    let mut mimes = Vec::new();
    if f.seek(SeekFrom::Start(hdr.mime_list_pos)).is_err() {
        return mimes;
    }
    for _ in 0..512 {
        match read_cstr(f, 256) {
            Ok(s) if !s.is_empty() => mimes.push(s),
            _ => break,
        }
    }
    mimes
}

fn read_url_ptr(f: &mut File, hdr: &ZimHeader, idx: u32) -> Result<u64, String> {
    if idx >= hdr.article_count {
        return Err("url_ptr index out of range".to_string());
    }
    let pos = hdr.url_ptr_pos + (idx as u64) * 8;
    f.seek(SeekFrom::Start(pos)).map_err(|e| format!("seek url_ptr: {}", e))?;
    read_u64_le(f)
}

fn read_title_idx(f: &mut File, hdr: &ZimHeader, idx: u32) -> Result<u32, String> {
    if idx >= hdr.article_count || hdr.title_ptr_pos == 0 {
        return Err("title_ptr index out of range".to_string());
    }
    let pos = hdr.title_ptr_pos + (idx as u64) * 4;
    f.seek(SeekFrom::Start(pos)).map_err(|e| format!("seek title_ptr: {}", e))?;
    read_u32_le(f)
}

fn read_entry_by_url_idx(f: &mut File, hdr: &ZimHeader, idx: u32) -> Result<DirEntry, String> {
    let offset = read_url_ptr(f, hdr, idx)?;
    f.seek(SeekFrom::Start(offset)).map_err(|e| format!("seek dirent: {}", e))?;
    let mime_type = read_u16_le(f)?;
    let mut meta = [0u8; 2];
    f.read_exact(&mut meta).map_err(|e| format!("read dirent meta: {}", e))?;
    let _param_len = meta[0];
    let namespace = meta[1];
    let _revision = read_u32_le(f)?;

    if mime_type == 0xffff {
        let redirect_idx = read_u32_le(f)?;
        let url = read_cstr(f, 512)?;
        let title = read_cstr(f, 512)?;
        Ok(DirEntry::Redirect {
            namespace,
            redirect_idx,
            url,
            title,
        })
    } else if mime_type == 0xfffe || mime_type == 0xfffd {
        let url = read_cstr(f, 512)?;
        let title = read_cstr(f, 512)?;
        Ok(DirEntry::Other { namespace, url, title })
    } else {
        let cluster_num = read_u32_le(f)?;
        let blob_num = read_u32_le(f)?;
        let url = read_cstr(f, 512)?;
        let title = read_cstr(f, 512)?;
        Ok(DirEntry::Article {
            mime_type,
            namespace,
            cluster_num,
            blob_num,
            url,
            title,
        })
    }
}

fn read_blob(f: &mut File, hdr: &ZimHeader, cluster_num: u32, blob_num: u32) -> Result<Vec<u8>, String> {
    if cluster_num >= hdr.cluster_count {
        return Err("cluster_num out of range".to_string());
    }
    let cptr_pos = hdr.cluster_ptr_pos + (cluster_num as u64) * 8;
    f.seek(SeekFrom::Start(cptr_pos)).map_err(|e| format!("seek cluster ptr: {}", e))?;
    let cluster_off = read_u64_le(f)?;
    let next_cluster_off = if cluster_num + 1 < hdr.cluster_count {
        read_u64_le(f).ok()
    } else {
        None
    };

    f.seek(SeekFrom::Start(cluster_off)).map_err(|e| format!("seek cluster: {}", e))?;
    let mut info = [0u8; 1];
    f.read_exact(&mut info).map_err(|e| format!("read cluster info: {}", e))?;
    let compression = info[0] & 0x0f;
    let extended = (info[0] & 0x10) != 0;

    match compression {
        0 | 1 => extract_blob_from_reader(f, extended, blob_num),
        5 => {
            let compressed_len = next_cluster_off
                .and_then(|n| n.checked_sub(cluster_off + 1))
                .map(|n| (n as usize).min(MAX_CLUSTER_READ_BYTES));
            let mut dec = if let Some(clen) = compressed_len {
                let mut raw = vec![0u8; clen];
                f.read_exact(&mut raw).map_err(|e| format!("read zstd cluster: {}", e))?;
                let dec = ruzstd::StreamingDecoder::new(Cursor::new(raw))
                    .map_err(|e| format!("zstd init: {}", e))?;
                return extract_blob_from_reader(&mut { dec }, extended, blob_num);
            } else {
                ruzstd::StreamingDecoder::new(f)
                    .map_err(|e| format!("zstd init stream: {}", e))?
            };
            extract_blob_from_reader(&mut dec, extended, blob_num)
        }
        4 => {
            let clen = next_cluster_off
                .and_then(|n| n.checked_sub(cluster_off + 1))
                .map(|n| (n as usize).min(MAX_CLUSTER_READ_BYTES))
                .unwrap_or(4 * 1024 * 1024);
            let mut raw = vec![0u8; clen];
            let n = f.read(&mut raw).map_err(|e| format!("read xz cluster: {}", e))?;
            raw.truncate(n);
            let mut decompressed = Vec::new();
            lzma_rs::xz_decompress(&mut Cursor::new(&raw), &mut decompressed)
                .map_err(|e| format!("xz decompress: {}", e))?;
            extract_blob_from_reader(&mut Cursor::new(decompressed), extended, blob_num)
        }
        other => Err(format!("unsupported ZIM cluster compression {}", other)),
    }
}

fn extract_blob_from_reader<R: Read>(r: &mut R, extended: bool, blob_num: u32) -> Result<Vec<u8>, String> {
    let off_size: u64 = if extended { 8 } else { 4 };
    let first_off = if extended { read_u64_le(r)? } else { read_u32_le(r)? as u64 };
    if first_off < off_size * 2 || first_off > (MAX_CLUSTER_READ_BYTES as u64) {
        return Err("invalid ZIM cluster offset table".to_string());
    }
    let num_offsets = (first_off / off_size) as usize;
    let bidx = blob_num as usize;
    if bidx + 1 >= num_offsets {
        return Err(format!("blob_num {} >= {}", blob_num, num_offsets.saturating_sub(1)));
    }
    let mut offsets = Vec::with_capacity(num_offsets);
    offsets.push(first_off);
    for _ in 1..num_offsets {
        let o = if extended { read_u64_le(r)? } else { read_u32_le(r)? as u64 };
        offsets.push(o);
    }
    let start = offsets[bidx];
    let end = offsets[bidx + 1];
    if end < start || (end - start) > (8 * 1024 * 1024) {
        return Err("invalid ZIM blob range".to_string());
    }
    // We already consumed `first_off` bytes of the cluster.
    let mut skip = start.saturating_sub(first_off) as usize;
    let mut discard = [0u8; 4096];
    while skip > 0 {
        let step = skip.min(discard.len());
        r.read_exact(&mut discard[..step]).map_err(|e| format!("skip blob: {}", e))?;
        skip -= step;
    }
    let len = (end - start) as usize;
    let mut out = vec![0u8; len];
    r.read_exact(&mut out).map_err(|e| format!("read blob: {}", e))?;
    Ok(out)
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn title_case_words(s: &str) -> String {
    s.split_whitespace()
        .map(capitalize_first)
        .collect::<Vec<_>>()
        .join("_")
}

fn url_candidates(query: &str) -> Vec<String> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let title_under = title_case_words(q);
    let cap_space = capitalize_first(q);
    let cap_under = cap_space.replace(' ', "_");
    let underscore = q.replace(' ', "_");
    let low_under = q.to_lowercase().replace(' ', "_");

    // Russian/Ukrainian Wikipedia biographies use "Фамилия,_Имя" (e.g. "Шевченко,_Тарас_Григорьевич")
    let words: Vec<&str> = q.split_whitespace().collect();
    let mut reversed = String::new();
    if words.len() == 2 {
        reversed = format!("{},_{}", capitalize_first(words[1]), capitalize_first(words[0]));
    } else if words.len() == 3 {
        reversed = format!("{},_{}_{}", capitalize_first(words[2]), capitalize_first(words[0]), capitalize_first(words[1]));
    }

    for c in [title_under, reversed, cap_under, underscore, cap_space, q.to_string(), low_under] {
        if !c.is_empty() && !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

fn binary_search_url(f: &mut File, hdr: &ZimHeader, target_ns: u8, target_url: &str) -> Option<u32> {
    if hdr.article_count == 0 {
        return None;
    }
    let mut lo: u32 = 0;
    let mut hi: u32 = hdr.article_count;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let ent = read_entry_by_url_idx(f, hdr, mid).ok()?;
        let ord = (ent.namespace(), ent.url()).cmp(&(target_ns, target_url));
        match ord {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return Some(mid),
        }
    }
    // Check prefix match at insertion point `lo`
    if lo < hdr.article_count {
        if let Ok(ent) = read_entry_by_url_idx(f, hdr, lo) {
            if ent.namespace() == target_ns && ent.url().starts_with(target_url) {
                return Some(lo);
            }
        }
    }
    None
}

fn binary_search_title(f: &mut File, hdr: &ZimHeader, target_ns: u8, target_title: &str) -> Option<u32> {
    if hdr.article_count == 0 || hdr.title_ptr_pos == 0 {
        return None;
    }
    let mut lo: u32 = 0;
    let mut hi: u32 = hdr.article_count;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let url_idx = read_title_idx(f, hdr, mid).ok()?;
        let ent = read_entry_by_url_idx(f, hdr, url_idx).ok()?;
        let ord = (ent.namespace(), ent.title()).cmp(&(target_ns, target_title));
        match ord {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return Some(url_idx),
        }
    }
    if lo < hdr.article_count {
        if let Ok(url_idx) = read_title_idx(f, hdr, lo) {
            if let Ok(ent) = read_entry_by_url_idx(f, hdr, url_idx) {
                if ent.namespace() == target_ns && ent.title().starts_with(target_title) {
                    return Some(url_idx);
                }
            }
        }
    }
    None
}

fn resolve_article(f: &mut File, hdr: &ZimHeader, start_idx: u32) -> Option<(u16, u32, u32, String, String)> {
    let mut idx = start_idx;
    for _ in 0..MAX_REDIRECT_HOPS {
        match read_entry_by_url_idx(f, hdr, idx).ok()? {
            DirEntry::Article {
                mime_type,
                cluster_num,
                blob_num,
                url,
                title,
                ..
            } => {
                let disp = if title.is_empty() { url.replace('_', " ") } else { title };
                return Some((mime_type, cluster_num, blob_num, url, disp));
            }
            DirEntry::Redirect { redirect_idx, .. } => {
                idx = redirect_idx;
            }
            DirEntry::Other { .. } => return None,
        }
    }
    None
}

pub fn html_to_plain_text(html: &str, max_chars: usize) -> String {
    let mut s = html.to_string();
    // Strip <script>, <style>, <noscript>, <svg> blocks
    for tag in ["script", "style", "noscript", "svg"] {
        let open = format!("<{}", tag);
        let close = format!("</{}>", tag);
        loop {
            let low = s.to_lowercase();
            let Some(i) = low.find(&open) else { break };
            let end = low[i..].find(&close).map(|j| i + j + close.len()).unwrap_or(s.len());
            s.replace_range(i..end, " ");
        }
    }
    // Strip tags, preserving paragraph breaks
    let mut out = String::with_capacity(s.len().min(max_chars * 2));
    let mut in_tag = false;
    let mut tag_buf = String::new();
    for ch in s.chars() {
        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if ch == '>' && in_tag {
            in_tag = false;
            let t = tag_buf.trim().to_lowercase();
            if t.starts_with("/p")
                || t.starts_with("br")
                || t.starts_with("/h")
                || t.starts_with("/li")
                || t.starts_with("/tr")
                || t.starts_with("/div")
            {
                out.push('\n');
            } else {
                out.push(' ');
            }
            continue;
        }
        if in_tag {
            if tag_buf.len() < 16 {
                tag_buf.push(ch);
            }
        } else {
            out.push(ch);
        }
    }

    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&#160;", " ")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
        .replace("&laquo;", "«")
        .replace("&raquo;", "»");

    // Normalize whitespace & drop empty lines
    let mut cleaned = String::with_capacity(decoded.len().min(max_chars + 64));
    let mut prev_nl = false;
    for line in decoded.lines() {
        let l: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if l.is_empty() {
            if !prev_nl && !cleaned.is_empty() {
                cleaned.push('\n');
                prev_nl = true;
            }
            continue;
        }
        if !cleaned.is_empty() && !cleaned.ends_with('\n') {
            cleaned.push('\n');
        }
        cleaned.push_str(&l);
        prev_nl = false;
        if cleaned.chars().count() >= max_chars {
            break;
        }
    }
    if cleaned.chars().count() > max_chars {
        let mut trunc: String = cleaned.chars().take(max_chars).collect();
        trunc.push('…');
        trunc
    } else {
        cleaned
    }
}

pub fn search_zim_file(path: &Path, query: &str, max_hits: usize, max_chars: usize) -> Vec<WikiHit> {
    let mut hits = Vec::new();
    let Ok(mut f) = File::open(path) else { return hits };
    let Ok(hdr) = read_header(&mut f) else { return hits };
    let mimes = read_mime_list(&mut f, &hdr);
    let archive_name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();

    let namespaces: [u8; 2] = if hdr.major_version >= 6 { [b'C', b'A'] } else { [b'A', b'C'] };
    let candidates = url_candidates(query);
    let mut seen_urls = Vec::new();

    'outer: for cand in &candidates {
        for &ns in &namespaces {
            let found_idx = binary_search_url(&mut f, &hdr, ns, cand)
                .or_else(|| binary_search_title(&mut f, &hdr, ns, &cand.replace('_', " ")));
            if let Some(base_idx) = found_idx {
                let scan_end = (base_idx + (max_hits as u32) + 2).min(hdr.article_count);
                for idx in base_idx..scan_end {
                    if hits.len() >= max_hits {
                        break 'outer;
                    }
                    let Ok(ent) = read_entry_by_url_idx(&mut f, &hdr, idx) else { continue };
                    if ent.namespace() != ns {
                        break;
                    }
                    let low_cand = cand.to_lowercase();
                    let matches_prefix = ent.url().to_lowercase().starts_with(&low_cand)
                        || ent.title().to_lowercase().starts_with(&low_cand.replace('_', " "));
                    if idx > base_idx && !matches_prefix {
                        break;
                    }
                    let Some((mime_idx, cnum, bnum, url, title)) = resolve_article(&mut f, &hdr, idx) else {
                        continue;
                    };
                    if seen_urls.contains(&url) {
                        continue;
                    }
                    let mime = mimes.get(mime_idx as usize).map(|s| s.as_str()).unwrap_or("text/html");
                    if !mime.starts_with("text/") {
                        continue;
                    }
                    if let Ok(raw) = read_blob(&mut f, &hdr, cnum, bnum) {
                        let text = String::from_utf8_lossy(&raw);
                        let snippet = html_to_plain_text(&text, max_chars);
                        if !snippet.trim().is_empty() {
                            seen_urls.push(url.clone());
                            hits.push(WikiHit {
                                archive: archive_name.clone(),
                                title,
                                url,
                                snippet,
                            });
                        }
                    }
                }
            }
        }
    }
    hits
}

pub fn search_all(query: &str, max_hits: usize, max_chars: usize) -> Vec<WikiHit> {
    let mut results = Vec::new();
    for p in discover_zim_files() {
        if results.len() >= max_hits {
            break;
        }
        let rem = max_hits - results.len();
        results.extend(search_zim_file(&p, query, rem, max_chars));
    }
    results
}

/// Extract a likely encyclopedia topic from a natural Russian/Ukrainian/English question
/// and return a compact RAG context block if a local `.zim` article matches.
pub fn extract_wiki_topic(user_text: &str) -> Option<String> {
    let raw = user_text.trim();
    if raw.chars().count() < 4 || raw.chars().count() > 140 {
        return None;
    }
    let low = raw.to_lowercase();
    let prefixes = [
        "что такое ",
        "кто такой ",
        "кто такая ",
        "кто такие ",
        "що таке ",
        "хто такий ",
        "хто така ",
        "расскажи про ",
        "расскажи о ",
        "розкажи про ",
        "объясни что такое ",
        "поясни що таке ",
        "википедия ",
        "wiki ",
        "what is ",
        "who is ",
    ];
    for p in prefixes {
        if low.starts_with(p) {
            let prefix_chars = p.chars().count();
            let rest: String = raw.chars().skip(prefix_chars).collect();
            let clean = rest
                .trim()
                .trim_end_matches(|c: char| matches!(c, '?' | '!' | '.' | ',' | ';' | ':'))
                .trim();
            if clean.chars().count() >= 2 && clean.split_whitespace().count() <= 5 {
                return Some(clean.to_string());
            }
        }
    }
    None
}

pub fn auto_rag_block(user_text: &str) -> String {
    let Some(topic) = extract_wiki_topic(user_text) else {
        return String::new();
    };
    let hits = search_all(&topic, 1, 1400);
    let Some(hit) = hits.first() else {
        tracing::info!("[OfflineWiki] no local .zim hit for topic '{}'", topic);
        return String::new();
    };
    tracing::info!("[OfflineWiki] injected '{}' from {} ({} chars)", hit.title, hit.archive, hit.snippet.chars().count());
    format!(
        "\n\n[Офлайн-Википедия ({}) — «{}»]:\n{}\nИспользуй этот проверенный фрагмент из локальной энциклопедии как опору для точного ответа.",
        hit.archive, hit.title, hit.snippet
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid openZIM v6 archive with 2 articles (one HTML, one redirect)
    /// inside an uncompressed cluster and verify binary search + redirect + HTML stripping.
    fn build_test_zim(path: &Path) {
        let mut buf: Vec<u8> = vec![0u8; 80];
        let mime_list_pos = buf.len() as u64;
        buf.extend_from_slice(b"text/html\0\0");

        let html = "<html><head><style>body{color:red}</style></head><body><h1>Транзистор</h1><p>Полупроводниковый прибор для усиления сигналов.</p></body></html>";
        let blob_bytes = html.as_bytes();

        // Cluster: 1 byte info (0 = uncompressed, non-extended u32 offsets), 2 offsets (start=8, end=8+len), blob
        let mut cluster = Vec::new();
        cluster.push(0u8);
        let off0: u32 = 8;
        let off1: u32 = off0 + blob_bytes.len() as u32;
        cluster.extend_from_slice(&off0.to_le_bytes());
        cluster.extend_from_slice(&off1.to_le_bytes());
        cluster.extend_from_slice(blob_bytes);

        // Two directory entries sorted by (namespace='C', url):
        // idx 0: "ТРАНЗИСТОР" -> redirect to idx 1
        // idx 1: "Транзистор" -> article cluster 0, blob 0
        let entry0_pos = buf.len() as u64;
        buf.extend_from_slice(&0xffffu16.to_le_bytes()); // redirect
        buf.push(0); // paramLen
        buf.push(b'C'); // namespace
        buf.extend_from_slice(&0u32.to_le_bytes()); // rev
        buf.extend_from_slice(&1u32.to_le_bytes()); // redirect_idx = 1
        buf.extend_from_slice("ТРАНЗИСТОР\0ТРАНЗИСТОР\0".as_bytes());

        let entry1_pos = buf.len() as u64;
        buf.extend_from_slice(&0u16.to_le_bytes()); // mime 0 = text/html
        buf.push(0); // paramLen
        buf.push(b'C'); // namespace
        buf.extend_from_slice(&0u32.to_le_bytes()); // rev
        buf.extend_from_slice(&0u32.to_le_bytes()); // cluster 0
        buf.extend_from_slice(&0u32.to_le_bytes()); // blob 0
        buf.extend_from_slice("Транзистор\0Транзистор\0".as_bytes());

        let url_ptr_pos = buf.len() as u64;
        buf.extend_from_slice(&entry0_pos.to_le_bytes());
        buf.extend_from_slice(&entry1_pos.to_le_bytes());

        let title_ptr_pos = buf.len() as u64;
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());

        let cluster_pos = buf.len() as u64;
        buf.extend_from_slice(&cluster);

        let cluster_ptr_pos = buf.len() as u64;
        buf.extend_from_slice(&cluster_pos.to_le_bytes());

        // Fill 80-byte header
        buf[0..4].copy_from_slice(&ZIM_MAGIC.to_le_bytes());
        buf[4..6].copy_from_slice(&6u16.to_le_bytes());
        buf[6..8].copy_from_slice(&1u16.to_le_bytes());
        buf[24..28].copy_from_slice(&2u32.to_le_bytes());
        buf[28..32].copy_from_slice(&1u32.to_le_bytes());
        buf[32..40].copy_from_slice(&url_ptr_pos.to_le_bytes());
        buf[40..48].copy_from_slice(&title_ptr_pos.to_le_bytes());
        buf[48..56].copy_from_slice(&cluster_ptr_pos.to_le_bytes());
        buf[56..64].copy_from_slice(&mime_list_pos.to_le_bytes());

        fs::write(path, &buf).unwrap();
    }

    #[test]
    fn test_zim_search_and_redirect() {
        let tmp = std::env::temp_dir().join(format!("test_sophia_wiki_{}.zim", uuid::Uuid::new_v4()));
        build_test_zim(&tmp);

        let hits = search_zim_file(&tmp, "транзистор", 3, 500);
        let _ = fs::remove_file(&tmp);

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Транзистор");
        assert!(hits[0].snippet.contains("Полупроводниковый прибор"));
        assert!(!hits[0].snippet.contains("color:red"));
    }

    #[test]
    fn test_extract_wiki_topic() {
        assert_eq!(extract_wiki_topic("Что такое фотодиод?").as_deref(), Some("фотодиод"));
        assert_eq!(extract_wiki_topic("Хто такий Нікола Тесла?").as_deref(), Some("Нікола Тесла"));
        let cands = url_candidates("Тарас Шевченко");
        assert!(cands.contains(&"Тарас_Шевченко".to_string()));
        assert!(cands.contains(&"Шевченко,_Тарас".to_string()));
        assert!(extract_wiki_topic("Привет, как дела?").is_none());
    }
}
