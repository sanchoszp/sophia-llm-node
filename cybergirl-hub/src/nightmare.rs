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

/// Returns true if Nightmare Mobile API is explicitly configured OR we are running on Android (built-in :8770 SD NPU).
pub fn is_configured(cfg: &AppConfig) -> bool {
    !cfg.nightmare_api_url.trim().is_empty() || cfg!(target_os = "android")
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

    // 2. Cloud Gemini removed in v2.9.0 (100% local Gemma + GTX fallback)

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
    let selfie_prefix = if let Some(p) = skin_prof.as_ref().map(|p| p.selfie_prompt.trim()).filter(|s| !s.is_empty()) {
        p.trim_end_matches(',').to_string()
    } else if cfg.nightmare_selfie_prompt.trim().is_empty() {
        SOPHIA_SELFIE_PREFIX.trim_end_matches(", ").to_string()
    } else {
        cfg.nightmare_selfie_prompt.trim().trim_end_matches(',').to_string()
    };
    let neg_prompt = if let Some(n) = skin_prof.as_ref().map(|p| p.negative_prompt.trim()).filter(|s| !s.is_empty()) {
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
    let init_img = if is_configured(cfg) {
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
