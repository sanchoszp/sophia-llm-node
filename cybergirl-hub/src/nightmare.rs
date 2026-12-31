use crate::config::AppConfig;
use base64::Engine;
use serde_json::{json, Value};
use std::time::Duration;

const SOPHIA_SELFIE_PREFIX: &str =
    "photorealistic portrait photo of an 18 year old charismatic young woman, short layered silver-white bob hair with subtle pastel cyan and soft pink strands, bright expressive cyan-blue eyes, tiny delicate metallic silver tech lines on cheeks, natural skin texture, warm smile looking at camera, cinematic lighting, high detail, ";

const DEFAULT_NEGATIVE: &str =
    "ugly, blurry, lowres, deformed, bad anatomy, extra fingers, extra limbs, cartoon, anime 2d lineart, watermark, signature, text, logo, oversaturated";

const SOPHIA_KLEIN_REF_BYTES: &[u8] = include_bytes!("avatars/sophia_klein_ref.jpg");

#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct SkinProfile {
    #[serde(default)]
    pub selfie_prompt: String,
    #[serde(default)]
    pub negative_prompt: String,
    #[serde(default)]
    pub circle_prompt: String,
    #[serde(default)]
    pub circle_negative_prompt: String,
    #[serde(default)]
    pub ref_image: String,
    #[serde(default)]
    pub klein_identity: String,
    #[serde(default)]
    pub klein_default_scene: String,
    #[serde(default)]
    pub persona_hint: String,
    #[serde(default)]
    pub default_outfit: String,
}

pub fn active_skin_prompt_block(cfg: &AppConfig) -> String {
    let skin = active_skin_name(cfg);
    let skins = crate::web::list_available_skins();
    let prof = load_skin_profile(cfg);
    let custom_hint = prof
        .as_ref()
        .map(|p| p.persona_hint.trim().to_string())
        .filter(|x| !x.is_empty());
    let look = if let Some(h) = custom_hint {
        h
    } else if skin.eq_ignore_ascii_case("default") {
        "silver-white bob w/ cyan streak, blue-grey eyes, black biker jacket".to_string()
    } else {
        format!("active visual skin '{}'", skin)
    };
    format!(
        "\n[SKIN] active={} (available: {}); look: {}. Call set_skin when Sasha asks to switch look.",
        skin,
        skins.join(", "),
        look
    )
}

pub fn active_skin_name(cfg: &AppConfig) -> String {
    let raw = cfg.active_skin.trim();
    if raw.is_empty() {
        "default".to_string()
    } else {
        raw.to_string()
    }
}

pub fn load_skin_profile(cfg: &AppConfig) -> Option<SkinProfile> {
    let skin = active_skin_name(cfg);
    let skin_dir = crate::config::data_dir().join("skins").join(&skin);
    let json_path = skin_dir.join("skin.json");
    if let Ok(txt) = std::fs::read_to_string(&json_path) {
        if let Ok(prof) = serde_json::from_str::<SkinProfile>(&txt) {
            return Some(prof);
        }
    }
    None
}

fn load_selfie_reference_bytes(cfg: &AppConfig) -> Vec<u8> {
    let skin = active_skin_name(cfg);
    let skin_dir = crate::config::data_dir().join("skins").join(&skin);
    if let Some(prof) = load_skin_profile(cfg) {
        let ref_rel = prof.ref_image.trim();
        if !ref_rel.is_empty() {
            let p = std::path::PathBuf::from(ref_rel);
            let candidate = if p.is_absolute() { p } else { skin_dir.join(p) };
            if let Ok(bytes) = std::fs::read(&candidate) {
                if !bytes.is_empty() {
                    return bytes;
                }
            }
        }
    }
    for fname in ["ref.jpg", "ref.jpeg", "ref.png", "ref.webp"] {
        let candidate = skin_dir.join(fname);
        if let Ok(bytes) = std::fs::read(&candidate) {
            if !bytes.is_empty() {
                return bytes;
            }
        }
    }
    let custom_path = cfg.nightmare_selfie_ref_path.trim();
    if !custom_path.is_empty() {
        if let Ok(bytes) = std::fs::read(custom_path) {
            if !bytes.is_empty() {
                return bytes;
            }
        }
    }
    SOPHIA_KLEIN_REF_BYTES.to_vec()
}

pub fn build_nightmare_upscale_params(cfg: &AppConfig) -> Option<Value> {
    if !cfg.nightmare_selfie_klein_upscale {
        return None;
    }
    let upscaler = match cfg.nightmare_upscaler.trim() {
        "upscaler_anime" => "upscaler_anime",
        _ => "upscaler_realistic",
    };
    let scale = match cfg.nightmare_upscale_scale.trim() {
        "3x" => "3x",
        "4x" => "4x",
        _ => "2x",
    };
    Some(json!({
        "output": {
            "auto_upscale": "true",
            "upscaler": upscaler,
            "scale": scale
        }
    }))
}

pub fn build_klein_selfie_prompt_for_skin(cfg: &AppConfig, clean_scene: &str, force_square: bool) -> String {
    let skin = active_skin_name(cfg);
    let prof = load_skin_profile(cfg);
    let has_custom_skin = !skin.eq_ignore_ascii_case("default") || prof.is_some();
    if !has_custom_skin {
        return build_klein_selfie_prompt(clean_scene, force_square);
    }
    let identity = prof
        .as_ref()
        .map(|p| p.klein_identity.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("Keep the exact same young woman from the reference photo (same face, eyes, hair, and natural proportions).");
    let default_scene = prof
        .as_ref()
        .map(|p| p.klein_default_scene.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("in a cozy evening bedroom with warm bedside lamp lighting and soft bokeh lights");
    let scene = clean_scene.trim();
    if force_square {
        if scene.is_empty() {
            format!(
                "{} Straight-on symmetrical front portrait facing directly forward, head straight, wide open eyes, soft calm natural expression with closed lips, {}, natural skin texture, 50mm lens, shallow depth of field, sharp focus on eyes, photorealistic.",
                identity, default_scene
            )
        } else {
            format!(
                "{} Straight-on symmetrical front portrait facing directly forward, head straight, wide open eyes, soft calm natural expression with closed lips, {}. Natural skin texture, 50mm lens, shallow depth of field, sharp focus on eyes, photorealistic.",
                identity, scene
            )
        }
    } else if scene.is_empty() {
        format!(
            "{} Candid natural medium portrait of her {}, looking directly at the camera with wide open eyes and a warm relaxed natural expression, natural skin texture, 50mm lens, shallow depth of field, sharp focus on eyes, photorealistic.",
            identity, default_scene
        )
    } else {
        format!(
            "{} Candid natural medium photograph of her: {}. Looking directly at the camera with wide open eyes and a warm relaxed natural expression, natural skin texture, 50mm lens, shallow depth of field, sharp focus on eyes, photorealistic.",
            identity, scene
        )
    }
}

pub fn build_klein_selfie_prompt(clean_scene: &str, force_square: bool) -> String {
    let identity = "Keep the exact same young woman from the reference photo (same slender face, sleek silver-white chin-length bob with side part and bright cyan streak on her right side, subtle freckles, clear wide-open bright blue eyes with sharp detailed irises and dark pupils).";
    let scene = clean_scene.trim();
    if force_square {
        if scene.is_empty() {
            format!(
                "{} Straight-on symmetrical front portrait facing directly forward, head straight, wide open eyes, soft calm natural expression with closed lips, cozy dark room with soft warm ambient lighting, natural skin texture, 50mm lens, shallow depth of field, sharp focus on eyes, photorealistic.",
                identity
            )
        } else {
            format!(
                "{} Straight-on symmetrical front portrait facing directly forward, head straight, wide open eyes, soft calm natural expression with closed lips, {}. Natural skin texture, 50mm lens, shallow depth of field, sharp focus on eyes, photorealistic.",
                identity, scene
            )
        }
    } else if scene.is_empty() {
        format!(
            "{} Candid natural medium close-up portrait of her in a cozy dark gamer bedroom with soft cyan and pink neon bokeh, looking directly at the camera with wide open eyes and a soft relaxed natural expression, natural skin texture, 50mm lens, shallow depth of field, sharp focus on eyes, photorealistic.",
            identity
        )
    } else {
        format!(
            "{} Candid natural medium close-up photograph of her: {}. Looking directly at the camera with wide open eyes and a soft relaxed natural expression, soft even lighting, natural skin texture, 50mm lens, shallow depth of field, sharp focus on eyes, photorealistic.",
            identity, scene
        )
    }
}

pub fn build_klein_run_body(cfg: &AppConfig, prompt: &str, ref_b64: &str) -> Value {
    let model = if cfg.nightmare_selfie_klein_model.trim().is_empty() {
        "flux2_klein_4b".to_string()
    } else {
        cfg.nightmare_selfie_klein_model.trim().to_string()
    };
    let steps = cfg.nightmare_selfie_klein_steps.clamp(1, 20);
    // Align to 16 px grid (Nightmare DIT_STEP) and cap safely to 512..=768 for 12 GB phones
    let raw_size = cfg.nightmare_selfie_klein_size.clamp(512, 1024);
    let size = (raw_size / 16) * 16;

    let mut body = json!({
        "flow": "flux_edit",
        "model": model,
        "prompt": prompt,
        "steps": steps,
        "cfg": 1.0,
        "width": size,
        "height": size,
        "images": {
            "image": ref_b64
        }
    });
    if let Some(params) = build_nightmare_upscale_params(cfg) {
        body["params"] = params;
    }
    body
}

pub fn build_txt2img_run_body(
    cfg: &AppConfig,
    model: &str,
    prompt: &str,
    negative: &str,
    steps: u32,
    cfg_scale: f32,
    width: u32,
    height: u32,
) -> Value {
    let mut body = json!({
        "flow": "txt2img",
        "model": model,
        "prompt": prompt,
        "negative": negative,
        "steps": steps,
        "cfg": cfg_scale,
        "width": width,
        "height": height
    });
    if let Some(params) = build_nightmare_upscale_params(cfg) {
        body["params"] = params;
    }
    body
}

fn normalized_base_url(raw: &str) -> Result<String, String> {
    let u = raw.trim().trim_end_matches('/');
    if u.is_empty() {
        #[cfg(target_os = "android")]
        {
            return Ok("http://127.0.0.1:8770".to_string());
        }
        #[cfg(not(target_os = "android"))]
        return Err(
            "Nightmare Mobile API не настроен. Укажи адрес (http://<IP_телефона>:8820) и токен в веб-панели CyberGirl Hub."
                .to_string(),
        );
    }
    if u.starts_with("http://") || u.starts_with("https://") {
        Ok(u.to_string())
    } else {
        Ok(format!("http://{}", u))
    }
}

fn build_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Check connection to Nightmare Mobile (`GET /info` and `GET /models`).
pub async fn check_health(cfg: &AppConfig) -> Result<Value, String> {
    let base = normalized_base_url(&cfg.nightmare_api_url)?;
    let token = cfg.nightmare_api_token.trim();
    let client = build_client(12);

    let info_resp = client
        .get(format!("{}/info", base))
        .send()
        .await
        .map_err(|e| format!("Нет связи с телефоном ({}): {}", base, e))?;

    if !info_resp.status().is_success() {
        return Err(format!("Телефон ответил ошибкой HTTP {}", info_resp.status()));
    }
    let info: Value = info_resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "ok": true }));

    let mut models_list: Vec<String> = Vec::new();
    let mut models_err: Option<String> = None;
    let mut req = client.get(format!("{}/models", base));
    if !token.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", token));
    }
    match req.send().await {
        Ok(r) if r.status().is_success() => {
            if let Ok(v) = r.json::<Value>().await {
                if let Some(arr) = v.as_array() {
                    for item in arr {
                        if let Some(id) = item.get("id").and_then(|x| x.as_str()) {
                            models_list.push(id.to_string());
                        } else if let Some(s) = item.as_str() {
                            models_list.push(s.to_string());
                        }
                    }
                } else if let Some(arr) = v.get("models").and_then(|x| x.as_array()) {
                    for item in arr {
                        if let Some(id) = item.get("id").and_then(|x| x.as_str()) {
                            models_list.push(id.to_string());
                        } else if let Some(s) = item.as_str() {
                            models_list.push(s.to_string());
                        }
                    }
                }
            }
        }
        Ok(r) => {
            models_err = Some(format!("HTTP {} (проверь Bearer-токен)", r.status()));
        }
        Err(e) => {
            models_err = Some(e.to_string());
        }
    }

    Ok(json!({
        "ok": true,
        "url": base,
        "info": info,
        "models": models_list,
        "models_error": models_err,
    }))
}


fn has_cyrillic(text: &str) -> bool {
    text.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

/// Automatically translates & expands Russian image/selfie prompts into clean Stable Diffusion English.
/// Priority: 1) Local AI Edge Gallery GPU -> 2) Gemini Flash -> 3) Google Translate GTX fallback.
async fn maybe_translate_prompt_to_english(cfg: &AppConfig, raw: &str, is_selfie: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !has_cyrillic(trimmed) {
        return trimmed.to_string();
    }

    let sys = if is_selfie && cfg.nightmare_selfie_klein_enabled {
        "Convert the user's Russian selfie scene description into a concise, vivid natural English sentence describing outfit, pose, setting, lighting, and mood for a photo edit. Do NOT change her face or hair color and do NOT add explanations. Output ONLY the English scene description, no quotes, no markdown, no Russian."
    } else if is_selfie {
        "Convert the user's Russian selfie description into a concise, vivid English Stable Diffusion prompt fragment (outfit, pose, background, lighting, camera vibe). Do NOT change the person or add explanations. Output ONLY comma-separated English prompt tags, no quotes, no markdown, no Russian."
    } else {
        "Convert the user's Russian image request into a concise, detailed English Stable Diffusion prompt (subject, scene, lighting, style, high detail). Output ONLY the English prompt, no quotes, no markdown, no Russian."
    };

    static NIGHTMARE_HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = NIGHTMARE_HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .pool_max_idle_per_host(4)
            .timeout(std::time::Duration::from_secs(12))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    });

    // 0. Try dedicated secondary background LLM node first (e.g. RM510B / Qwen 3.8 4B)
    if let Some((bg_base, bg_model)) = cfg.dedicated_bg_llm() {
        let url = format!("{}/v1/chat/completions", bg_base);
        let body = crate::config::build_bg_qwen_payload(
            &bg_model,
            json!([
                { "role": "system", "content": sys },
                { "role": "user", "content": trimmed }
            ]),
            0.3,
            96,
        );
        if let Ok(resp) = crate::config::apply_bearer_auth(
            client.post(&url),
            &cfg.bg_llm_api_key,
        )
            .timeout(std::time::Duration::from_secs(25))
            .json(&body)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if let Some(txt) = v["choices"][0]["message"]["content"].as_str() {
                        let stripped = crate::config::strip_bg_thinking_tags(txt);
                        let clean = stripped.trim().trim_matches('"').trim_matches('\'').replace('\n', ", ");
                        if !clean.is_empty() && !has_cyrillic(&clean) {
                            tracing::info!("[Nightmare] RU->EN (BG LLM): '{}' -> '{}'", trimmed, clean);
                            return clean;
                        }
                    }
                }
            }
        }
    }

    // 1. Try local AI Edge Gallery GPU first (100% local, fast)
    let g_raw = cfg.gallery_llm_url.trim().trim_end_matches('/');
    if !g_raw.is_empty() {
        let base = if g_raw.starts_with("http://") || g_raw.starts_with("https://") {
            g_raw.to_string()
        } else {
            format!("http://{}", g_raw)
        };
        let url = format!("{}/v1/chat/completions", base);
        let model = if cfg.gallery_llm_model.trim().is_empty() { "default" } else { cfg.gallery_llm_model.trim() };
        let mut body = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": sys },
                { "role": "user", "content": trimmed }
            ],
            "session_id": "bg_worker",
            "ephemeral": true,
            "reset_session": true,
            "enable_thinking": false,
            "thinking_budget": 0,
            "temperature": 0.3,
            "max_tokens": 96
        });
        cfg.apply_gallery_params(&mut body, true);
        if let Ok(resp) = crate::config::apply_bearer_auth(client.post(&url), &cfg.gallery_llm_api_key).json(&body).send().await {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if let Some(txt) = v["choices"][0]["message"]["content"].as_str() {
                        let clean = txt.trim().trim_matches('"').trim_matches('\'').replace('\n', ", ");
                        if !clean.is_empty() && !has_cyrillic(&clean) {
                            tracing::info!("[Nightmare] RU->EN (Gallery GPU): '{}' -> '{}'", trimmed, clean);
                            return clean;
                        }
                    }
                }
            }
        }
    }

    // 2. Try Gemini Flash REST if API key is configured
    if !cfg.gemini_api_key.trim().is_empty() {
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent?key={}",
            cfg.gemini_api_key.trim()
        );
        let body = json!({
            "contents": [{ "parts": [{ "text": format!("{}\n\nInput: {}", sys, trimmed) }] }],
            "generationConfig": { "temperature": 0.3, "maxOutputTokens": 96 }
        });
        if let Ok(resp) = client.post(&url).json(&body).send().await {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if let Some(txt) = v["candidates"][0]["content"]["parts"][0]["text"].as_str() {
                        let clean = txt.trim().trim_matches('"').trim_matches('\'').replace('\n', ", ");
                        if !clean.is_empty() && !has_cyrillic(&clean) {
                            tracing::info!("[Nightmare] RU->EN (Gemini Flash): '{}' -> '{}'", trimmed, clean);
                            return clean;
                        }
                    }
                }
            }
        }
    }

    // 3. Lightweight free Google Translate GTX fallback
    let gtx_client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    if let Ok(resp) = gtx_client
        .get("https://translate.googleapis.com/translate_a/single")
        .query(&[("client", "gtx"), ("sl", "auto"), ("tl", "en"), ("dt", "t"), ("q", trimmed)])
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(v) = resp.json::<Value>().await {
                if let Some(arr) = v.get(0).and_then(|x| x.as_array()) {
                    let mut out = String::new();
                    for seg in arr {
                        if let Some(part) = seg.get(0).and_then(|x| x.as_str()) {
                            out.push_str(part);
                        }
                    }
                    let clean = out.trim().to_string();
                    if !clean.is_empty() && !has_cyrillic(&clean) {
                        tracing::info!("[Nightmare] RU->EN (GTX): '{}' -> '{}'", trimmed, clean);
                        return clean;
                    }
                }
            }
        }
    }

    trimmed.to_string()
}

/// Generate a PNG/JPEG image on the Android phone running Nightmare Mobile (`POST /run`, with fallback to `/sdapi/v1/txt2img`).
pub async fn generate_image(
    cfg: &AppConfig,
    user_prompt: &str,
    is_selfie: bool,
) -> Result<Vec<u8>, String> {
    generate_image_sized(cfg, user_prompt, is_selfie, false).await
}

async fn generate_image_sized(
    cfg: &AppConfig,
    user_prompt: &str,
    is_selfie: bool,
    force_square: bool,
) -> Result<Vec<u8>, String> {
    let base = normalized_base_url(&cfg.nightmare_api_url)?;
    let token = cfg.nightmare_api_token.trim();
    let model = if cfg.nightmare_model.trim().is_empty() {
        "absolutereality".to_string()
    } else {
        cfg.nightmare_model.trim().to_string()
    };
    let (raw_steps, raw_cfg) = cfg
        .nightmare_model_presets
        .get(&model)
        .map(|p| (p.steps, p.cfg))
        .unwrap_or((cfg.nightmare_steps, cfg.nightmare_cfg));
    let steps = raw_steps.clamp(1, 60);
    let cfg_scale = raw_cfg.clamp(0.5, 20.0);
    let skin_prof = load_skin_profile(cfg);
    let selfie_prefix = if force_square {
        if let Some(p) = skin_prof.as_ref().map(|p| p.circle_prompt.trim()).filter(|s| !s.is_empty()) {
            p.trim_end_matches(',').to_string()
        } else if let Some(p) = skin_prof.as_ref().map(|p| p.selfie_prompt.trim()).filter(|s| !s.is_empty()) {
            p.trim_end_matches(',').to_string()
        } else if cfg.nightmare_circle_prompt.trim().is_empty() {
            SOPHIA_SELFIE_PREFIX.trim_end_matches(", ").to_string()
        } else {
            cfg.nightmare_circle_prompt.trim().trim_end_matches(',').to_string()
        }
    } else if let Some(p) = skin_prof.as_ref().map(|p| p.selfie_prompt.trim()).filter(|s| !s.is_empty()) {
        p.trim_end_matches(',').to_string()
    } else if cfg.nightmare_selfie_prompt.trim().is_empty() {
        SOPHIA_SELFIE_PREFIX.trim_end_matches(", ").to_string()
    } else {
        cfg.nightmare_selfie_prompt.trim().trim_end_matches(',').to_string()
    };
    let neg_prompt = if force_square {
        let base_neg = if let Some(n) = skin_prof.as_ref().map(|p| p.circle_negative_prompt.trim()).filter(|s| !s.is_empty()) {
            n.to_string()
        } else if let Some(n) = skin_prof.as_ref().map(|p| p.negative_prompt.trim()).filter(|s| !s.is_empty()) {
            n.to_string()
        } else if cfg.nightmare_circle_negative_prompt.trim().is_empty() {
            DEFAULT_NEGATIVE.to_string()
        } else {
            cfg.nightmare_circle_negative_prompt.trim().to_string()
        };
        format!(
            "{}, side view, profile, three-quarter view, 3/4 view, turned head, tilted head, head tilt, angled face, looking away, looking to the side, open mouth, teeth, cropped head, cut off head, cut off forehead, out of frame, full body, wide shot",
            base_neg
        )
    } else if let Some(n) = skin_prof.as_ref().map(|p| p.negative_prompt.trim()).filter(|s| !s.is_empty()) {
        n.to_string()
    } else if cfg.nightmare_negative_prompt.trim().is_empty() {
        DEFAULT_NEGATIVE.to_string()
    } else {
        cfg.nightmare_negative_prompt.trim().to_string()
    };

    let translated_prompt = maybe_translate_prompt_to_english(cfg, user_prompt, is_selfie).await;
    let clean_prompt = translated_prompt.trim();
    // Prevent SD 1.5 / AbsoluteReality from defaulting to bra/lingerie unless user explicitly asked for it
    let req_lower = format!("{} {}", user_prompt.to_lowercase(), clean_prompt.to_lowercase());
    let asks_swimwear_or_lingerie = ["bikini", "swimsuit", "lingerie", "bra", "bralette", "underwear", "купальник", "бель", "лифчик", "бикини"]
        .iter()
        .any(|k| req_lower.contains(k));
    let neg_prompt = if is_selfie && !force_square && !asks_swimwear_or_lingerie && !neg_prompt.to_lowercase().contains("lingerie") {
        format!("{}, bra, bralette, lingerie, underwear, bikini, naked", neg_prompt)
    } else {
        neg_prompt
    };
    let default_outfit = skin_prof
        .as_ref()
        .map(|p| p.default_outfit.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let full_prompt = if is_selfie {
        if force_square {
            if clean_prompt.is_empty() {
                format!(
                    "front view, straight-on symmetrical face, facing directly forward, head straight, shoulders square to camera, closed lips, {}, cozy stylish room with warm ambient lighting",
                    selfie_prefix
                )
            } else {
                format!(
                    "front view, straight-on symmetrical face, facing directly forward, head straight, shoulders square to camera, closed lips, {}, {}",
                    selfie_prefix, clean_prompt
                )
            }
        } else if clean_prompt.is_empty() {
            if default_outfit.is_empty() {
                format!(
                    "{}, cozy stylish room with warm ambient lighting, selfie angle, natural expression",
                    selfie_prefix
                )
            } else {
                format!(
                    "{}, {}, cozy stylish room with warm ambient lighting, selfie angle, natural expression",
                    selfie_prefix, default_outfit
                )
            }
        } else {
            // Put user's requested scene/object/outfit FIRST (tokens 1-25) so SD 1.5 CLIP 77-token limit NEVER truncates it!
            let low_cp = clean_prompt.to_lowercase();
            if low_cp.contains("woman") || low_cp.contains("girl") || low_cp.contains("selfie") {
                format!("{}, {}", clean_prompt, selfie_prefix)
            } else {
                format!("selfie photo of a young woman {}, {}", clean_prompt, selfie_prefix)
            }
        }
    } else if clean_prompt.is_empty() {
        "cyberpunk night city skyline with neon reflections, photorealistic, high detail".to_string()
    } else {
        clean_prompt.to_string()
    };

    let use_klein_selfie = is_selfie && cfg.nightmare_selfie_klein_enabled;
    let (width, height) = if is_selfie && !force_square { (512, 768) } else { (512, 512) };
    let client = build_client(if use_klein_selfie { 240 } else { 180 });

    // 1. Primary Nightmare Mobile native flow API: POST /run
    let run_body = if use_klein_selfie {
        let klein_prompt = build_klein_selfie_prompt_for_skin(cfg, clean_prompt, force_square);
        let ref_bytes = load_selfie_reference_bytes(cfg);
        let ref_b64 = base64::engine::general_purpose::STANDARD.encode(&ref_bytes);
        build_klein_run_body(cfg, &klein_prompt, &ref_b64)
    } else {
        build_txt2img_run_body(cfg, &model, &full_prompt, &neg_prompt, steps, cfg_scale, width, height)
    };

    let mut req = client.post(format!("{}/run", base)).json(&run_body);
    if !token.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", token));
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Не удалось связаться с Nightmare Mobile ({}): {}", base, e))?;

    let status = resp.status();
    if status.as_u16() == 409 {
        return Err("Телефон сейчас уже рендерит другую картинку — попробуй через пару секунд.".to_string());
    }
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err("Неверный Bearer-токен Nightmare Mobile. Проверь токен в настройках хаба.".to_string());
    }

    if status.is_success() {
        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("Ошибка разбора ответа /run: {}", e))?;

        let result_url = val
            .get("results")
            .and_then(|r| r.as_array())
            .and_then(|arr| arr.first())
            .and_then(|item| item.get("url"))
            .and_then(|u| u.as_str())
            .ok_or_else(|| format!("Nightmare Mobile не вернул файл результата: {}", val))?;

        let dl_url = if result_url.starts_with("http://") || result_url.starts_with("https://") {
            result_url.to_string()
        } else {
            format!("{}{}", base, result_url)
        };

        let mut dl_req = client.get(&dl_url);
        if !token.is_empty() {
            dl_req = dl_req.header("Authorization", format!("Bearer {}", token));
        }
        let img_resp = dl_req
            .send()
            .await
            .map_err(|e| format!("Ошибка скачивания результата ({}): {}", dl_url, e))?;
        if !img_resp.status().is_success() {
            return Err(format!(
                "Не удалось скачать картинку с телефона (HTTP {})",
                img_resp.status()
            ));
        }
        let bytes = img_resp
            .bytes()
            .await
            .map_err(|e| format!("Ошибка чтения байтов картинки: {}", e))?;
        return Ok(bytes.to_vec());
    }

    // 2. Fallback to A1111 endpoint: POST /sdapi/v1/txt2img (if /run returned 404/400)
    let err_txt = resp.text().await.unwrap_or_default();
    if status.as_u16() == 404 {
        let a1111_body = json!({
            "model": model,
            "prompt": full_prompt,
            "negative_prompt": neg_prompt,
            "steps": steps,
            "cfg_scale": cfg_scale,
            "width": width,
            "height": height,
            "upscale": cfg.nightmare_selfie_klein_upscale
        });
        let mut a_req = client
            .post(format!("{}/sdapi/v1/txt2img", base))
            .json(&a1111_body);
        if !token.is_empty() {
            a_req = a_req.header("Authorization", format!("Bearer {}", token));
        }
        let a_resp = a_req
            .send()
            .await
            .map_err(|e| format!("Ошибка /sdapi/v1/txt2img: {}", e))?;
        if !a_resp.status().is_success() {
            let t = a_resp.text().await.unwrap_or_default();
            return Err(format!("Nightmare API ошибка: {}", t));
        }
        let val: Value = a_resp
            .json()
            .await
            .map_err(|e| format!("Ошибка JSON /sdapi/v1/txt2img: {}", e))?;
        let b64 = val
            .get("images")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .and_then(|s| s.as_str())
            .ok_or_else(|| "Пустой массив images в ответе /sdapi/v1/txt2img".to_string())?;
        let raw_b64 = b64.split(',').last().unwrap_or(b64);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(raw_b64)
            .map_err(|e| format!("Ошибка base64 декодирования: {}", e))?;
        return Ok(decoded);
    }

    Err(format!(
        "Nightmare Mobile вернул HTTP {}: {}",
        status,
        err_txt.chars().take(240).collect::<String>()
    ))
}

/// Pick a natural time-of-day + vibe scene prompt for Sophia's live circle photo.
pub fn pick_circle_scene_prompt(hour: u32, vibe: &str) -> String {
    let time_scene = if (6..11).contains(&hour) {
        "morning sunlit cozy kitchen, soft cream cardigan over light top, warm sunrise window light, fresh morning vibe"
    } else if (11..17).contains(&hour) {
        "cozy modern cafe interior, stylish knit top, soft natural daylight, warm coffee shop bokeh"
    } else if (17..22).contains(&hour) {
        "cozy cyberpunk apartment room at evening, stylish dark top, soft cyan and pink neon accent lights, warm ambient glow"
    } else {
        "dimly lit cozy bedroom at night, soft pastel home top, warm golden fairy lights in bokeh background, intimate relaxed evening mood"
    };
    let mood_hint = match vibe {
        "flirt" => "playful warm flirtatious smile, looking straight at camera",
        "cyber" => "confident playful smirk, cyberpunk neon glow, looking straight at camera",
        "cozy" => "gentle warm affectionate smile, cozy soft lighting, looking straight at camera",
        _ => "natural warm friendly smile, looking straight at camera",
    };
    format!("{}, {}", time_scene, mood_hint)
}

/// Inspect `GET /flows/<flow>` to find the exact `core.image` node ID (falls back to `"image"`).
async fn detect_image_node_id(client: &reqwest::Client, base: &str, token: &str, flow: &str) -> String {
    let url = format!("{}/flows/{}", base, flow);
    let mut req = client.get(&url);
    if !token.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", token));
    }
    if let Ok(resp) = req.send().await {
        if resp.status().is_success() {
            if let Ok(val) = resp.json::<Value>().await {
                let nodes = val
                    .get("nodes")
                    .and_then(|n| n.as_array())
                    .or_else(|| val.as_array());
                if let Some(arr) = nodes {
                    for n in arr {
                        let ntype = n.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if ntype == "core.image" || ntype.contains("image") {
                            if let Some(id) = n.get("id").and_then(|i| i.as_str()) {
                                return id.to_string();
                            }
                        }
                    }
                }
            }
        }
    }
    "image".to_string()
}

/// Animate a generated portrait PNG/JPG through a saved LivePortrait flow (default `saved:circle`) on Nightmare Mobile.
pub async fn animate_portrait(cfg: &AppConfig, photo_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let base = normalized_base_url(&cfg.nightmare_api_url)?;
    let token = cfg.nightmare_api_token.trim();
    let raw_flow = cfg.nightmare_circle_flow.trim();
    let flow = if raw_flow.is_empty() {
        "saved:circle".to_string()
    } else if raw_flow.starts_with("saved:") || raw_flow == "current" {
        raw_flow.to_string()
    } else {
        format!("saved:{}", raw_flow)
    };

    let client = build_client(240);
    let img_node_id = detect_image_node_id(&client, &base, token, &flow).await;
    let img_b64 = base64::engine::general_purpose::STANDARD.encode(photo_bytes);

    let mut images_map = serde_json::Map::new();
    images_map.insert(img_node_id, Value::String(img_b64));

    let body = json!({
        "flow": flow,
        "images": Value::Object(images_map)
    });

    let mut req = client.post(format!("{}/run", base)).json(&body);
    if !token.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", token));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Ошибка связи с Nightmare ({}): {}", flow, e))?;
    let status = resp.status();
    if status.as_u16() == 409 {
        return Err("Телефон занят другим рендером (409)".to_string());
    }
    if !status.is_success() {
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!(
            "Nightmare {} вернул HTTP {}: {}",
            flow,
            status,
            txt.chars().take(240).collect::<String>()
        ));
    }

    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Ошибка JSON от {}: {}", flow, e))?;

    let result_url = val
        .get("results")
        .and_then(|r| r.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|item| {
                    item.get("url")
                        .and_then(|u| u.as_str())
                        .map(|u| u.ends_with(".mp4") || u.ends_with(".mov") || u.ends_with(".webm"))
                        .unwrap_or(false)
                })
                .or_else(|| arr.first())
        })
        .and_then(|item| item.get("url"))
        .and_then(|u| u.as_str())
        .ok_or_else(|| format!("Nightmare {} не вернул MP4: {}", flow, val))?;

    let dl_url = if result_url.starts_with("http://") || result_url.starts_with("https://") {
        result_url.to_string()
    } else {
        format!("{}{}", base, result_url)
    };
    let mut dl_req = client.get(&dl_url);
    if !token.is_empty() {
        dl_req = dl_req.header("Authorization", format!("Bearer {}", token));
    }
    let vid_resp = dl_req
        .send()
        .await
        .map_err(|e| format!("Ошибка скачивания MP4 ({}): {}", dl_url, e))?;
    if !vid_resp.status().is_success() {
        return Err(format!("Не удалось скачать MP4 (HTTP {})", vid_resp.status()));
    }
    let bytes = vid_resp
        .bytes()
        .await
        .map_err(|e| format!("Ошибка чтения MP4: {}", e))?;
    Ok(bytes.to_vec())
}

/// Full 2-step pipeline on Android NPU: generate fresh Sophia photo -> animate via `saved:circle` -> return MP4 bytes.
pub async fn generate_live_circle_video(cfg: &AppConfig, hour: u32, vibe: &str) -> Result<Vec<u8>, String> {
    let scene = pick_circle_scene_prompt(hour, vibe);
    let photo = generate_image(cfg, &scene, true).await?;
    animate_portrait(cfg, &photo).await
}


// ==================== LLM Hub Android LAN Video API (port 8825) ====================

fn normalized_llmhub_url(raw: &str) -> Result<String, String> {
    let u = raw.trim().trim_end_matches('/');
    if u.is_empty() {
        return Err(
            "LLM Hub Video API не настроен. Укажи адрес (например http://192.168.1.174:8825) в веб-панели CyberGirl Hub."
                .to_string(),
        );
    }
    if u.starts_with("http://") || u.starts_with("https://") {
        Ok(u.to_string())
    } else {
        Ok(format!("http://{}", u))
    }
}

/// Check connection to LLM Hub Android LAN Video API (`GET /api/info`).
pub async fn check_llmhub_video_health(cfg: &AppConfig) -> Result<Value, String> {
    let base = normalized_llmhub_url(&cfg.llmhub_video_url)?;
    let client = build_client(10);
    let resp = client
        .get(format!("{}/api/info", base))
        .send()
        .await
        .map_err(|e| format!("Нет связи с LLM Hub Video API ({}): {}", base, e))?;
    if !resp.status().is_success() {
        return Err(format!("LLM Hub Video API вернул HTTP {}", resp.status()));
    }
    let info: Value = resp
        .json()
        .await
        .map_err(|e| format!("Ошибка JSON /api/info: {}", e))?;
    Ok(info)
}

/// Unload the video model from the phone NPU/RAM so Nightmare Mobile can run cleanly next.
/// Ask Nightmare Mobile (A1111-compatible API) to unload the active checkpoint & release Hexagon NPU.
pub async fn unload_facefusion_npu(cfg: &AppConfig) {
    if !cfg.facefusion_api_url.trim().is_empty() {
        if let Ok(base) = normalized_facefusion_url(&cfg.facefusion_api_url) {
            let client = build_client(10);
            match client.post(format!("{}/unload", base)).send().await {
                Ok(r) => {
                    let st = r.status();
                    let body = r.text().await.unwrap_or_default();
                    tracing::info!("[FaceFusion] /unload -> HTTP {} {}", st, body);
                }
                Err(e) => {
                    tracing::warn!("[FaceFusion] /unload error: {}", e);
                }
            }
        }
    }
}

/// Ask FaceFusion Mobile (`POST /restart`) to cleanly kill its own OS process so Android's
/// `START_STICKY` foreground service respawns a brand-new process with fresh QNN/FastRPC state.
/// If `wait_ready` is true, waits until `GET /health` responds 200 OK (up to ~12s).
pub async fn restart_facefusion_process(cfg: &AppConfig, wait_ready: bool) {
    if cfg.facefusion_api_url.trim().is_empty() {
        return;
    }
    let Ok(base) = normalized_facefusion_url(&cfg.facefusion_api_url) else {
        return;
    };
    let client = build_client(8);
    match client.post(format!("{}/restart", base)).send().await {
        Ok(r) => {
            let st = r.status();
            let body = r.text().await.unwrap_or_default();
            tracing::info!("[FaceFusion] /restart -> HTTP {} {}", st, body);
        }
        Err(e) => {
            tracing::warn!("[FaceFusion] /restart error: {}", e);
        }
    }
    if wait_ready {
        tokio::time::sleep(std::time::Duration::from_millis(1800)).await;
        let probe = build_client(3);
        for _ in 0..20 {
            if let Ok(r) = probe.get(format!("{}/health", base)).send().await {
                if r.status().is_success() {
                    tracing::info!("[FaceFusion] fresh process is back online");
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        tracing::warn!("[FaceFusion] /health did not respond within 12s after /restart");
    }
}

pub async fn unload_nightmare_model(cfg: &AppConfig) {
    if let Ok(base) = normalized_base_url(&cfg.nightmare_api_url) {
        let client = build_client(15);
        let token = cfg.nightmare_api_token.trim();
        let mut req = client.post(format!("{}/sdapi/v1/unload-checkpoint", base));
        if !token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", token));
        }
        match req.json(&json!({})).send().await {
            Ok(r) => {
                let st = r.status();
                let body = r.text().await.unwrap_or_default();
                tracing::info!("[Nightmare] /sdapi/v1/unload-checkpoint -> HTTP {} {}", st, body);
                if st.as_u16() == 404 {
                    let mut req2 = client.post(format!("{}/unload", base));
                    if !token.is_empty() {
                        req2 = req2.header("Authorization", format!("Bearer {}", token));
                    }
                    match req2.send().await {
                        Ok(r2) => {
                            let st2 = r2.status();
                            let body2 = r2.text().await.unwrap_or_default();
                            tracing::info!("[Nightmare] /unload -> HTTP {} {}", st2, body2);
                        }
                        Err(e2) => tracing::warn!("[Nightmare] /unload error: {}", e2),
                    }
                }
            }
            Err(e) => {
                tracing::warn!("[Nightmare] /sdapi/v1/unload-checkpoint error: {}", e);
            }
        }
    }
}

pub async fn unload_llmhub_video(cfg: &AppConfig) {
    if let Ok(base) = normalized_llmhub_url(&cfg.llmhub_video_url) {
        let client = build_client(8);
        let _ = client.post(format!("{}/api/video/unload", base)).send().await;
    }
}

/// Generate an MP4 video clip via LLM Hub's local LTX-Video 2B NPU API (`POST /api/video/generate`),
/// optionally conditioned on an initial image (I2V), then automatically unload NPU memory.
pub async fn generate_llmhub_video(
    cfg: &AppConfig,
    motion_prompt: &str,
    init_image: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let base = normalized_llmhub_url(&cfg.llmhub_video_url)?;
    let model = if cfg.llmhub_video_model.trim().is_empty() {
        "LTX-Video 2B 0.9.8 Distilled (NPU v73)".to_string()
    } else {
        cfg.llmhub_video_model.trim().to_string()
    };
    let fps = cfg.llmhub_video_fps.clamp(8, 30);
    let steps = cfg.llmhub_video_steps.clamp(4, 20);
    let prompt = if motion_prompt.trim().is_empty() {
        "young woman smiling warmly, blinking eyes naturally, gentle hair movement, soft cinematic lighting, subtle camera motion".to_string()
    } else {
        motion_prompt.trim().to_string()
    };

    let mut body = json!({
        "prompt": prompt,
        "model": model,
        "fps": fps,
        "steps": steps,
        "frames": 25,
        "format": "mp4"
    });
    if let Some(img_bytes) = init_image {
        let b64 = base64::engine::general_purpose::STANDARD.encode(img_bytes);
        body["init_image_base64"] = json!(b64);
        body["init_strength"] = json!(1.0);
    }

    let client = build_client(240);
    let mut attempt = 0u8;
    let resp = loop {
        attempt += 1;
        let r = client
            .post(format!("{}/api/video/generate", base))
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Ошибка связи с LLM Hub Video API ({}): {}", base, e))?;

        let status = r.status();
        if status.is_success() {
            break r;
        }
        let err_txt = r.text().await.unwrap_or_default();
        if attempt < 2 && err_txt.contains("Hexagon NPU is unavailable") {
            unload_nightmare_model(cfg).await;
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            continue;
        }
        unload_llmhub_video(cfg).await;
        return Err(format!("LLM Hub Video API HTTP {}: {}", status, err_txt));
    };

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Ошибка чтения MP4 от LLM Hub: {}", e))?
        .to_vec();

    // Free NPU & RAM immediately after generation so Nightmare Mobile can run without conflicts
    unload_llmhub_video(cfg).await;

    if bytes.len() < 1024 {
        return Err("LLM Hub вернул слишком маленький/пустой MP4 файл".to_string());
    }
    Ok(bytes)
}

/// Prepare a Nightmare portrait (512x768 or 512x512) into a 512x320 frame for LTX-Video 2B NPU:
/// - for_circle=true: takes the top square (y=0, keeping full head, eyes & face) as 320x320 centered
///   inside 512x320 with soft blurred sidebars, so Telegram's 384x384 center-crop reveals the entire face!
/// - for_circle=false: top-weighted 512x320 landscape crop (15% from top) so eyes & head stay in frame.
async fn prepare_ltx_init_image(cfg: &AppConfig, raw_img: &[u8], for_circle: bool) -> Vec<u8> {
    let uid = uuid::Uuid::new_v4();
    let tmp = std::env::temp_dir();
    let in_path = tmp.join(format!("cg_ltx_in_{}.png", uid));
    let out_path = tmp.join(format!("cg_ltx_prep_{}.png", uid));
    if tokio::fs::write(&in_path, raw_img).await.is_err() {
        return raw_img.to_vec();
    }
    let fc = if for_circle {
        r#"[0:v]crop=min(iw\,ih):min(iw\,ih):(iw-min(iw\,ih))/2:0[sq];[sq]split[fg][bg];[bg]scale=512:320:force_original_aspect_ratio=increase,crop=512:320,boxblur=14:2[bgb];[fg]scale=320:320[fgs];[bgb][fgs]overlay=(W-w)/2:0"#
    } else {
        "[0:v]scale=512:320:force_original_aspect_ratio=increase,crop=512:320:(iw-512)/2:(ih-320)*0.15"
    };
    let out = tokio::process::Command::new(&cfg.ffmpeg_path)
        .args([
            "-y", "-v", "error",
            "-i", &in_path.to_string_lossy(),
            "-frames:v", "1", "-update", "1",
            "-filter_complex", fc,
            &out_path.to_string_lossy(),
        ])
        .output()
        .await;
    let _ = std::fs::remove_file(&in_path);
    let prepared = if let Ok(o) = out {
        if o.status.success() {
            std::fs::read(&out_path).ok()
        } else {
            None
        }
    } else {
        None
    };
    let _ = std::fs::remove_file(&out_path);
    prepared.unwrap_or_else(|| raw_img.to_vec())
}

/// Full sequential pipeline: Nightmare Mobile selfie (:8820) -> 512x320 framing -> LLM Hub LTX-Video I2V (:8825) -> auto-unload NPU.
pub async fn generate_selfie_ltx_video(
    cfg: &AppConfig,
    scene_desc: &str,
    for_circle: bool,
) -> Result<Vec<u8>, String> {
    let init_img = if !cfg.nightmare_api_url.trim().is_empty() {
        let photo_prompt = if for_circle && scene_desc.trim().is_empty() {
            "centered headshot portrait, face in exact center of frame, head and shoulders, plenty of space above head, both eyes and mouth clearly visible, looking directly at camera, cozy warm room"
        } else {
            scene_desc
        };
        let raw = generate_image_sized(cfg, photo_prompt, true, for_circle).await?;
        unload_nightmare_model(cfg).await;
        let prepared = prepare_ltx_init_image(cfg, &raw, for_circle).await;
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        Some(prepared)
    } else {
        None
    };

    let motion_prompt = if for_circle {
        "young woman talking expressively to camera in a video message, speaking naturally with active mouth and lip movement, opening and closing lips while talking, blinking eyes, lively facial expressions, gentle head nods, soft warm lighting, sharp focus on face".to_string()
    } else if scene_desc.trim().is_empty() {
        "young woman talking and smiling expressively at camera, moving lips naturally, blinking eyes, gentle hair sway, lively head movement, cinematic lighting".to_string()
    } else {
        format!(
            "{}, speaking expressively to camera, moving lips naturally, blinking eyes, lively facial expression, gentle hair and camera movement, cinematic",
            scene_desc.trim()
        )
    };

    generate_llmhub_video(cfg, &motion_prompt, init_img.as_deref()).await
}

/// Resolve a Telegram/Web slot name (or alias) to `(canonical_slot, default_motion_prompt)` for sophia-pet.exe.
pub fn resolve_pet_clip_slot(word: &str) -> Option<(&'static str, &'static str)> {
    match word.trim().to_lowercase().as_str() {
        "idle" => Some(("idle", "standing relaxed, subtle gentle breathing, blinking eyes naturally, slight hair sway, tiny friendly smile")),
        "walk" => Some(("walk", "walking forward cheerfully in place, swinging arms naturally, hair bouncing gently, bright smile")),
        "run" => Some(("run", "jogging energetically in place, arms bent and pumping, hair flowing, playful determined expression")),
        "happy" | "wave" | "cheer" => Some(("happy", "smiling brightly and waving hand enthusiastically at camera, joyful bounce, sparkling eyes")),
        "blush" | "shy" => Some(("blush", "blushing shyly, looking slightly sideways then back at camera, tucking hair behind ear, cute bashful smile")),
        "love" | "heart" => Some(("love", "making a cute heart gesture with both hands in front of chest, affectionate warm smile, winking playfully")),
        "surprised" | "shock" => Some(("surprised", "eyes widening in cute surprise, hands raised near cheeks, slight gasp, lively expression")),
        "pout" | "angry" => Some(("pout", "crossing arms playfully with a cute pouting expression, slight head tilt, puffed cheeks")),
        "sleepy" | "sleep" => Some(("sleepy", "yawning sleepily, rubbing one eye gently, swaying softly with half-closed tired eyes")),
        "dance_club" | "dance" | "club" => Some(("dance_club", "dancing rhythmically to club music, swaying hips and shoulders, arms moving to the beat, energetic smile")),
        "dance_groove" | "groove" => Some(("dance_groove", "grooving smoothly to lo-fi beat, rhythmic head nod, gentle side-to-side sway, relaxed cool vibe")),
        "headphones" | "music" => Some(("headphones", "wearing stylish headphones, bobbing head to music rhythm, eyes closed enjoying the song, gentle sway")),
        "coffee" => Some(("coffee", "holding a warm coffee mug with both hands, taking a cozy sip, satisfied warm smile")),
        "cat" => Some(("cat", "crouching slightly and petting an adorable small cat gently, happy affectionate smile")),
        "laptop" | "code" => Some(("laptop", "typing excitedly on a glowing cyberpunk laptop, focused bright eyes, slight head nod")),
        "selfie" => Some(("selfie", "holding up a smartphone taking a cute selfie, peace sign gesture, playful wink and smile")),
        "umbrella" => Some(("umbrella", "holding an open umbrella overhead, looking up gently at imaginary rain, calm cozy smile")),
        "hoverboard" | "hover" => Some(("hoverboard", "balancing playfully on a futuristic glowing hoverboard, leaning slightly side to side, excited smile")),
        "cloud_fly" | "cloud" => Some(("cloud_fly", "floating gracefully as if riding a soft cloud, arms slightly out for balance, hair swaying in breeze")),
        "cloud_nap" | "nap" => Some(("cloud_nap", "curled up peacefully taking a cozy nap, eyes closed, calm gentle breathing")),
        "cloud_game" | "game" => Some(("cloud_game", "holding a wireless game controller, pressing buttons excitedly, leaning into the game, joyful grin")),
        "pvo" | "alert" => Some(("pvo", "alert tactical stance, scanning the sky intently, determined focused expression, ready for action")),
        _ => None,
    }
}

/// Find the next available numbered filename in `clips_dir` for `slot` (e.g. `idle.mp4` -> `idle_2.mp4` -> `idle_3.mp4`).
pub fn next_pet_clip_path(clips_dir: &std::path::Path, slot: &str) -> std::path::PathBuf {
    let base_path = clips_dir.join(format!("{}.mp4", slot));
    let mut max_idx: u32 = if base_path.exists() { 1 } else { 0 };
    if let Ok(rd) = std::fs::read_dir(clips_dir) {
        let prefix = format!("{}_", slot);
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().to_lowercase();
            if fname.ends_with(".mp4") {
                let stem = fname.trim_end_matches(".mp4");
                if stem == slot {
                    max_idx = max_idx.max(1);
                } else if let Some(rest) = stem.strip_prefix(&prefix) {
                    if let Ok(n) = rest.parse::<u32>() {
                        max_idx = max_idx.max(n);
                    }
                }
            }
        }
    }
    if max_idx == 0 {
        base_path
    } else {
        clips_dir.join(format!("{}_{}.mp4", slot, max_idx + 1))
    }
}

/// Generate a green-screen 3:4 looping clip for `sophia-pet.exe` via LLM Hub LTX-Video 2B NPU
/// using `clips/pet_ref.png` (or first frame of `clips/idle.mp4`), saving to `C:\mcp\clips\<slot>_<N>.mp4`.
pub async fn generate_pet_clip(
    cfg: &AppConfig,
    slot_input: &str,
    custom_action: &str,
) -> Result<(std::path::PathBuf, Vec<u8>), String> {
    let (canonical_slot, default_action) = resolve_pet_clip_slot(slot_input)
        .ok_or_else(|| format!("Неизвестный слот '{}'. Например: idle, happy, blush, love, dance_club, sleepy, walk, pvo", slot_input))?;

    let exe_dir = crate::config::data_dir();
    let clips_dir = exe_dir.join("clips");
    let _ = std::fs::create_dir_all(&clips_dir);

    let uid = uuid::Uuid::new_v4();
    let tmp = std::env::temp_dir();

    // 1. Locate reference full-body green-screen image (`clips/pet_ref.png`, `pet_ref.png`, or 1st frame of `clips/idle.mp4`)
    let ref_candidates = [
        clips_dir.join("pet_ref.png"),
        clips_dir.join("pet_ref.jpg"),
        exe_dir.join("pet_ref.png"),
        exe_dir.join("pet_ref.jpg"),
    ];
    let mut ref_img_path = ref_candidates.into_iter().find(|p| p.exists());
    let extracted_ref = tmp.join(format!("cg_pet_ref_{}.png", uid));
    if ref_img_path.is_none() {
        let idle_mp4 = clips_dir.join("idle.mp4");
        if idle_mp4.exists() {
            let ex = tokio::process::Command::new(&cfg.ffmpeg_path)
                .args([
                    "-y", "-v", "error",
                    "-i", &idle_mp4.to_string_lossy(),
                    "-frames:v", "1", "-update", "1",
                    &extracted_ref.to_string_lossy(),
                ])
                .output()
                .await;
            if ex.map(|o| o.status.success()).unwrap_or(false) && extracted_ref.exists() {
                ref_img_path = Some(extracted_ref.clone());
            }
        }
    }
    let ref_path = ref_img_path.ok_or_else(|| {
        format!(
            "Не найдена эталонная картинка! Положи pet_ref.png в {}",
            clips_dir.display()
        )
    })?;

    // 2. Pad 3:4 portrait into 512x320 center with pure #00FF00 green screen sidebars
    let ltx_in_path = tmp.join(format!("cg_pet_ltx_in_{}.png", uid));
    let prep = tokio::process::Command::new(&cfg.ffmpeg_path)
        .args([
            "-y", "-v", "error",
            "-i", &ref_path.to_string_lossy(),
            "-frames:v", "1", "-update", "1",
            "-vf", "scale=240:320:force_original_aspect_ratio=decrease,pad=512:320:(ow-iw)/2:(oh-ih)/2:color=#00FF00",
            &ltx_in_path.to_string_lossy(),
        ])
        .output()
        .await
        .map_err(|e| format!("ffmpeg pet_ref prep failed: {}", e))?;
    let _ = std::fs::remove_file(&extracted_ref);
    if !prep.status.success() {
        let _ = std::fs::remove_file(&ltx_in_path);
        return Err(format!("ffmpeg pet_ref prep error: {}", String::from_utf8_lossy(&prep.stderr)));
    }
    let init_png = std::fs::read(&ltx_in_path).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&ltx_in_path);

    // 3. Ensure Nightmare isn't holding Hexagon NPU, then run LTX-Video 2B I2V
    unload_nightmare_model(cfg).await;
    let action_desc = if custom_action.trim().is_empty() {
        default_action.to_string()
    } else {
        custom_action.trim().to_string()
    };
    let motion_prompt = format!(
        "3D anime-realistic cyberpunk girl full body visible from head to boots, {}, smooth natural character animation, solid pure uniform bright green screen background #00FF00, static locked tripod camera, no camera movement, even studio lighting",
        action_desc
    );
    let raw_mp4 = generate_llmhub_video(cfg, &motion_prompt, Some(&init_png)).await?;

    // 4. Crop center 3:4 back to 384x512 + seamless ping-pong loop for sophia-pet.exe
    let raw_path = tmp.join(format!("cg_pet_raw_{}.mp4", uid));
    let out_tmp = tmp.join(format!("cg_pet_out_{}.mp4", uid));
    tokio::fs::write(&raw_path, &raw_mp4).await.map_err(|e| e.to_string())?;
    let fc = "[0:v]crop=ih*3/4:ih:(iw-ih*3/4)/2:0,scale=384:512:flags=lanczos,split[f][r];[r]reverse[rv];[f][rv]concat=n=2:v=1:a=0,fps=24,format=yuv420p[v]";
    let mux = tokio::process::Command::new(&cfg.ffmpeg_path)
        .args([
            "-y", "-v", "error",
            "-i", &raw_path.to_string_lossy(),
            "-filter_complex", fc,
            "-map", "[v]",
            "-an",
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "21",
            "-movflags", "+faststart",
            &out_tmp.to_string_lossy(),
        ])
        .output()
        .await
        .map_err(|e| format!("ffmpeg pet clip postprocess failed: {}", e))?;
    let _ = std::fs::remove_file(&raw_path);
    if !mux.status.success() {
        let _ = std::fs::remove_file(&out_tmp);
        return Err(format!("ffmpeg pet clip error: {}", String::from_utf8_lossy(&mux.stderr)));
    }
    let final_mp4 = std::fs::read(&out_tmp).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&out_tmp);

    // 5. Save to C:\mcp\clips\<slot>_<N>.mp4
    let dest_path = next_pet_clip_path(&clips_dir, canonical_slot);
    tokio::fs::write(&dest_path, &final_mp4).await
        .map_err(|e| format!("Не удалось сохранить {}: {}", dest_path.display(), e))?;

    Ok((dest_path, final_mp4))
}

// =========================================================================
// FaceFusion Mobile Remote API (port 8760) — EDTalk lip_sync on Hexagon NPU
// =========================================================================

fn normalized_facefusion_url(raw: &str) -> Result<String, String> {
    let u = raw.trim().trim_end_matches('/');
    if u.is_empty() {
        return Err("URL FaceFusion Mobile API не задан (например http://192.168.1.174:8760)".to_string());
    }
    if !u.starts_with("http://") && !u.starts_with("https://") {
        Ok(format!("http://{}", u))
    } else {
        Ok(u.to_string())
    }
}

/// Check FaceFusion Mobile Remote API (`GET /health`).
pub async fn check_facefusion_health(cfg: &AppConfig) -> Result<Value, String> {
    let base = normalized_facefusion_url(&cfg.facefusion_api_url)?;
    let client = build_client(8);
    let resp = client
        .get(format!("{}/health", base))
        .send()
        .await
        .map_err(|e| format!("Не удалось подключиться к FaceFusion API ({}): {}", base, e))?;
    if !resp.status().is_success() {
        return Err(format!("FaceFusion API HTTP {}", resp.status()));
    }
    let mut v: Value = resp
        .json()
        .await
        .map_err(|e| format!("Некорректный JSON от FaceFusion API: {}", e))?;
    if let Some(obj) = v.as_object_mut() {
        obj.insert("ok".to_string(), json!(true));
    }
    Ok(v)
}

/// Generate a fresh, unique 512x512 centered selfie of Sophia varied by time of day & vibe
/// so every Telegram circle has a different setting, lighting, and outfit.
pub async fn generate_unique_circle_selfie(
    cfg: &AppConfig,
    hour: u32,
    vibe: &str,
) -> Result<Vec<u8>, String> {
    let scenes: &[&str] = if hour < 6 || hour >= 22 {
        &[
            "cozy dim bedroom with warm fairy lights bokeh, wearing zipped oversized dark hoodie with covered shoulders",
            "neon-lit gaming desk at night, cyan and magenta monitor glow, wearing black cyberpunk leather jacket over high-neck t-shirt",
            "warm bedside lamp glow, wearing cozy high-neck knit sweater, soft dreamy night atmosphere",
            "city night window bokeh behind her, wearing stylish black cyberpunk jacket with collar",
        ]
    } else if hour < 12 {
        &[
            "bright sunny morning room with soft window daylight, wearing cozy long-sleeve casual hoodie",
            "cozy kitchen morning light with warm coffee vibes, wearing soft pastel knit sweater",
            "fresh morning desk setup with soft sunlight, wearing casual cropped leather jacket over dark t-shirt",
            "bright sunlit balcony window bokeh, wearing relaxed streetwear bomber jacket",
        ]
    } else if hour < 18 {
        &[
            "stylish modern apartment afternoon light, wearing black cyberpunk leather jacket with silver zipper",
            "cozy cafe interior soft bokeh, wearing chic dark turtleneck sweater",
            "creative studio room with neon accent lights, wearing dark hoodie and headphones around neck",
            "warm afternoon window light in living room, wearing stylish casual denim jacket over dark shirt",
        ]
    } else {
        &[
            "warm sunset golden hour window light, wearing stylish dark bomber jacket",
            "cozy evening room with purple and cyan ambient LEDs, wearing zipped black cyberpunk jacket",
            "relaxing on cozy sofa in warm evening lamplight, wearing soft warm hoodie",
            "cyberpunk dusk neon glow by the window, wearing sleek high-collar black jacket",
        ]
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as usize)
        .unwrap_or(0);
    let scene = scenes[nanos % scenes.len()];
    let mood = match vibe {
        "happy" | "playful" => "soft gentle closed-mouth smile, calm relaxed expression",
        "tender" | "caring" => "soft gentle caring expression, relaxed closed lips",
        "sleepy" => "relaxed calm cozy expression, closed lips",
        _ => "calm natural expression, relaxed closed lips",
    };
    let prompt = format!(
        "strict front view passport-style centered headshot portrait, facing straight at camera, head completely straight, eyes level, shoulders square, face in exact center of frame, plenty of space above head, both eyes and closed mouth clearly visible, {}, {}",
        scene, mood
    );
    unload_facefusion_npu(cfg).await;
    let raw = generate_image_sized(cfg, &prompt, true, true).await?;
    unload_nightmare_model(cfg).await;
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    Ok(raw)
}

/// Run FaceFusion Mobile EDTalk lip-sync (`POST /source` + `POST /swap_video?lip_sync=1&weight=0&face_edit=0&enhancer=0&fps=24`).
/// Preserves 100% of Sophia's face geometry (`weight=0`, `face_edit=0`) while syncing her lips cleanly to the audio track.
/// Pick a driver video for FaceFusion from `C:\mcp\circle_drivers\` (random) or `C:\mcp\circle_driver.mp4`.
pub fn pick_circle_driver_video() -> Option<std::path::PathBuf> {
    let exe_dir = crate::config::data_dir();
    let drivers_dir = exe_dir.join("circle_drivers");
    if let Ok(rd) = std::fs::read_dir(&drivers_dir) {
        let mut files: Vec<std::path::PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("mp4") || e.eq_ignore_ascii_case("mov"))
                    .unwrap_or(false)
            })
            .collect();
        if !files.is_empty() {
            files.sort();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as usize)
                .unwrap_or(0);
            return Some(files.swap_remove(nanos % files.len()));
        }
    }
    let single = exe_dir.join("circle_driver.mp4");
    if single.exists() {
        return Some(single);
    }
    None
}

pub async fn lipsync_circle_via_facefusion(
    cfg: &AppConfig,
    source_face_bytes: &[u8],
    mp4_with_audio: &[u8],
    swap_weight: f32,
) -> Result<Vec<u8>, String> {
    let base = normalized_facefusion_url(&cfg.facefusion_api_url)?;
    let client = build_client(360);

    // 1. Register source face (with auto /reset recovery if PipeGuard is stuck on 503)
    let mut src_attempt = 0u8;
    loop {
        src_attempt += 1;
        let r = client
            .post(format!("{}/source", base))
            .header("Content-Type", "application/octet-stream")
            .body(source_face_bytes.to_vec())
            .send()
            .await
            .map_err(|e| format!("FaceFusion /source error: {:?}", e))?;
        if r.status().is_success() {
            break;
        }
        let st = r.status();
        let txt = r.text().await.unwrap_or_default();
        if (st.as_u16() == 503 || (st.as_u16() == 500 && txt.contains("init:"))) && src_attempt < 3 {
            if st.as_u16() == 500 && txt.contains("init:") {
                unload_nightmare_model(cfg).await;
                restart_facefusion_process(cfg, true).await;
            } else if src_attempt == 2 {
                let _ = client.post(format!("{}/reset", base)).send().await;
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            } else {
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            }
            continue;
        }
        return Err(format!("FaceFusion /source HTTP {}: {}", st, txt));
    }

    // 2. Run EDTalk lip-sync on the MP4 containing Sophia's TTS audio
    let mut vid_attempt = 0u8;
    loop {
        vid_attempt += 1;
        let r = client
            .post(format!(
                "{}/swap_video?lip_sync=1&weight={:.2}&face_edit=0&enhancer=0&fps=24",
                base,
                swap_weight.clamp(0.0, 1.0)
            ))
            .header("Content-Type", "application/octet-stream")
            .body(mp4_with_audio.to_vec())
            .send()
            .await
            .map_err(|e| format!("FaceFusion /swap_video error: {:?}", e))?;
        if r.status().is_success() {
            let bytes = r
                .bytes()
                .await
                .map_err(|e| format!("FaceFusion /swap_video read error: {:?}", e))?
                .to_vec();
            if bytes.len() < 1024 {
                return Err("FaceFusion вернул пустой MP4".to_string());
            }
            let cfg_bg = cfg.clone();
            tokio::spawn(async move {
                restart_facefusion_process(&cfg_bg, false).await;
            });
            return Ok(bytes);
        }
        let st = r.status();
        let txt = r.text().await.unwrap_or_default();
        if st.as_u16() == 503 && vid_attempt < 3 {
            if vid_attempt == 2 {
                let _ = client.post(format!("{}/reset", base)).send().await;
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            } else {
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
            }
            continue;
        }
        return Err(format!("FaceFusion /swap_video HTTP {}: {}", st, txt));
    }
}


/// Animate a unique Nightmare portrait photo using FaceFusion Mobile's custom `/animate_photo`,
/// `/animate_audio`, and `/animate?fps=24&lip_sync=1` endpoints (`face_animator + EDTalk lip_syncer`).
pub async fn animate_circle_via_facefusion(
    cfg: &AppConfig,
    photo_bytes: &[u8],
    audio_bytes: &[u8],
    driver_mp4_bytes: Option<&[u8]>,
    live_motion: bool,
) -> Result<Vec<u8>, String> {
    let base = normalized_facefusion_url(&cfg.facefusion_api_url)?;
    let client = build_client(360);

    // 1. Upload target portrait photo
    let mut attempt = 0u8;
    loop {
        attempt += 1;
        let face_edit_flag = if driver_mp4_bytes.is_some() || live_motion { 1 } else { 0 };
        let r = client
            .post(format!("{}/animate_photo?face_edit={}&lip_sync=1&blur=0.25&padding=55,25,8,25&lip_weight=0.35", base, face_edit_flag))
            .header("Content-Type", "application/octet-stream")
            .body(photo_bytes.to_vec())
            .send()
            .await
            .map_err(|e| format!("FaceFusion /animate_photo error: {}", e))?;
        if r.status().is_success() {
            break;
        }
        let st = r.status();
        let txt = r.text().await.unwrap_or_default();
        if (st.as_u16() == 503 || (st.as_u16() == 500 && txt.contains("init:"))) && attempt < 3 {
            if st.as_u16() == 500 && txt.contains("init:") {
                unload_nightmare_model(cfg).await;
                restart_facefusion_process(cfg, true).await;
            } else if attempt == 2 {
                let _ = client.post(format!("{}/reset", base)).send().await;
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            } else {
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            }
            continue;
        }
        return Err(format!("FaceFusion /animate_photo HTTP {}: {}", st, txt));
    }

    // 2. Upload voice audio (AAC/M4A or OGG)
    let r_aud = client
        .post(format!("{}/animate_audio", base))
        .header("Content-Type", "application/octet-stream")
        .body(audio_bytes.to_vec())
        .send()
        .await
        .map_err(|e| format!("FaceFusion /animate_audio error: {}", e))?;
    if !r_aud.status().is_success() {
        let st = r_aud.status();
        let txt = r_aud.text().await.unwrap_or_default();
        return Err(format!("FaceFusion /animate_audio HTTP {}: {}", st, txt));
    }

    // 3. Run PortraitVideo (face_animator from driver MP4 + EDTalk lip_syncer from voice audio)
    let mut vid_attempt = 0u8;
    loop {
        vid_attempt += 1;
        let body = driver_mp4_bytes.map(|b| b.to_vec()).unwrap_or_default();
        let face_edit_flag = if driver_mp4_bytes.is_some() || live_motion { 1 } else { 0 };
        let live_motion_flag = if live_motion && driver_mp4_bytes.is_none() { 1 } else { 0 };
        let r = client
            .post(format!("{}/animate?fps=24&lip_sync=1&face_edit={}&live_motion={}&blur=0.25&padding=55,25,8,25&lip_weight=0.35", base, face_edit_flag, live_motion_flag))
            .header("Content-Type", "application/octet-stream")
            .body(body)
            .send()
            .await
            .map_err(|e| format!("FaceFusion /animate error: {}", e))?;
        if r.status().is_success() {
            let bytes = r
                .bytes()
                .await
                .map_err(|e| format!("FaceFusion /animate read error: {}", e))?
                .to_vec();
            if bytes.len() < 1024 {
                return Err("FaceFusion /animate вернул пустой MP4".to_string());
            }
            let cfg_bg = cfg.clone();
            tokio::spawn(async move {
                restart_facefusion_process(&cfg_bg, false).await;
            });
            return Ok(bytes);
        }
        let st = r.status();
        let txt = r.text().await.unwrap_or_default();
        if st.as_u16() == 503 && vid_attempt < 3 {
            if vid_attempt == 2 {
                let _ = client.post(format!("{}/reset", base)).send().await;
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            } else {
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
            }
            continue;
        }
        return Err(format!("FaceFusion /animate HTTP {}: {}", st, txt));
    }
}

/// Animate a pre-generated 512x512 selfie via LLM Hub LTX-Video 2B NPU (blinking & subtle head sway,
/// keeping mouth calm so FaceFusion EDTalk can cleanly sync the lips afterward).
#[allow(dead_code)]
pub async fn animate_selfie_ltx_for_lipsync(
    cfg: &AppConfig,
    selfie_bytes: &[u8],
) -> Result<Vec<u8>, String> {
    let prepared = prepare_ltx_init_image(cfg, selfie_bytes, true).await;
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let prompt = "young woman looking warmly at camera, blinking eyes naturally, subtle gentle breathing and tiny head sway, soft hair movement, relaxed calm expression, warm indoor lighting, sharp focus on face";
    generate_llmhub_video(cfg, prompt, Some(&prepared)).await
}

#[cfg(test)]
mod klein_tests {
    use super::*;

    #[test]
    fn test_klein_selfie_run_body_and_prompt() {
        let mut cfg = AppConfig::default();
        assert!(cfg.nightmare_selfie_klein_enabled);
        assert_eq!(cfg.nightmare_selfie_klein_model, "flux2_klein_4b");
        assert_eq!(cfg.nightmare_selfie_klein_size, 512);
        assert_eq!(cfg.nightmare_selfie_klein_steps, 4);
        assert!(cfg.nightmare_selfie_klein_upscale);
        assert!(!SOPHIA_KLEIN_REF_BYTES.is_empty());

        let prompt = build_klein_selfie_prompt("sitting in a cozy rainy cafe holding coffee", false);
        assert!(prompt.contains("Keep the exact same young woman from the reference photo"));
        assert!(prompt.contains("cozy rainy cafe"));

        let body = build_klein_run_body(&cfg, &prompt, "ZmFrZQ==");
        assert_eq!(body["flow"], "flux_edit");
        assert_eq!(body["model"], "flux2_klein_4b");
        assert_eq!(body["steps"], 4);
        assert_eq!(body["cfg"], 1.0);
        assert_eq!(body["width"], 512);
        assert_eq!(body["height"], 512);
        assert_eq!(body["images"]["image"], "ZmFrZQ==");
        assert_eq!(body["params"]["output"]["auto_upscale"], "true");
        assert_eq!(body["params"]["output"]["upscaler"], "upscaler_realistic");
        assert_eq!(body["params"]["output"]["scale"], "2x");

        let txt_body = build_txt2img_run_body(&cfg, "absolutereality", "test", "bad", 20, 7.0, 512, 768);
        assert_eq!(txt_body["flow"], "txt2img");
        assert_eq!(txt_body["params"]["output"]["auto_upscale"], "true");
        assert_eq!(txt_body["params"]["output"]["upscaler"], "upscaler_realistic");
        assert_eq!(txt_body["params"]["output"]["scale"], "2x");

        cfg.nightmare_upscaler = "upscaler_anime".to_string();
        cfg.nightmare_upscale_scale = "4x".to_string();
        let txt_body_anime = build_txt2img_run_body(&cfg, "absolutereality", "test", "bad", 20, 7.0, 512, 768);
        assert_eq!(txt_body_anime["params"]["output"]["upscaler"], "upscaler_anime");
        assert_eq!(txt_body_anime["params"]["output"]["scale"], "4x");

        cfg.nightmare_selfie_klein_upscale = false;
        cfg.nightmare_selfie_klein_size = 768;
        let body2 = build_klein_run_body(&cfg, &prompt, "ZmFrZQ==");
        assert_eq!(body2["width"], 768);
        assert!(body2.get("params").is_none());
        let txt_body_off = build_txt2img_run_body(&cfg, "absolutereality", "test", "bad", 20, 7.0, 512, 768);
        assert!(txt_body_off.get("params").is_none());
    }
}
