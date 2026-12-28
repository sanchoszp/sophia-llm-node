use crate::lipsync_assets::{
    CANVAS_SIZE, CIRCLE_SCENES, EYE_BLINK, EYE_GLANCE, EYE_H, EYE_HAPPY, EYE_SURPRISED, EYE_W,
    EYE_X, EYE_Y, MOUTH_H, MOUTH_W, MOUTH_X, MOUTH_Y, VISEME_A, VISEME_E, VISEME_O, VISEME_S,
};
use chrono::Timelike;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use tokio::io::AsyncWriteExt;

const OUT_SIZE: usize = 384;
const FPS: usize = 20;
const SAMPLE_RATE: usize = 24000;
const SAMPLES_PER_FRAME: usize = SAMPLE_RATE / FPS; // 1200 samples = 50ms

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Viseme {
    Closed,
    S, // slightly parted / fricative / consonant (С, Ш, Т, Н, Ф)
    A, // wide open vowel (А, Я)
    O, // rounded vowel (О, У)
    E, // smiling open vowel (И, Е, Э)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EyeMood {
    Neutral,
    Happy,     // warm smiling squint
    Surprised, // raised brows + sparkling eyes
    Glance,    // playful/thoughtful side-glance
}

#[derive(Clone, Copy, Debug)]
struct FrameAnalysis {
    viseme: Viseme,
    energy: f32, // 0.0..1.0 normalized voice intensity
}

static SCENE_RGB_CACHE: OnceLock<Vec<(&'static str, Vec<u8>)>> = OnceLock::new();
static BUILTIN_SCENE_IDX: AtomicUsize = AtomicUsize::new(0);
static CUSTOM_CIRCLE_IDX: AtomicUsize = AtomicUsize::new(0);

async fn decode_jpg_to_rgb432(ffmpeg_path: &str, jpg: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = tokio::process::Command::new(ffmpeg_path)
        .args([
            "-v", "error",
            "-f", "image2pipe", "-vcodec", "mjpeg", "-i", "pipe:0",
            "-vf", "scale=432:432",
            "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg scene decode spawn: {}", e))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(jpg)
            .await
            .map_err(|e| format!("ffmpeg scene write: {}", e))?;
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("ffmpeg scene wait: {}", e))?;

    let expected = CANVAS_SIZE * CANVAS_SIZE * 3;
    if !out.status.success() || out.stdout.len() < expected {
        return Err(format!(
            "ffmpeg scene decode failed (len={}, stderr={})",
            out.stdout.len(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(out.stdout[..expected].to_vec())
}

/// Decode all 5 embedded 432x432 Sophia scenes once via ffmpeg and rotate through them on each circle.
async fn get_next_scene_rgb(ffmpeg_path: &str) -> Result<(&'static str, &'static [u8]), String> {
    if SCENE_RGB_CACHE.get().is_none() {
        let mut decoded = Vec::with_capacity(CIRCLE_SCENES.len());
        for &(name, jpg) in CIRCLE_SCENES {
            let rgb = decode_jpg_to_rgb432(ffmpeg_path, jpg).await?;
            decoded.push((name, rgb));
        }
        let _ = SCENE_RGB_CACHE.set(decoded);
    }
    let scenes = SCENE_RGB_CACHE
        .get()
        .ok_or_else(|| "SCENE_RGB_CACHE init failed".to_string())?;
    let idx = BUILTIN_SCENE_IDX.fetch_add(1, Ordering::Relaxed) % scenes.len();
    Ok((scenes[idx].0, scenes[idx].1.as_slice()))
}

/// Scan `<exe_dir>/circles` (or `C:\mcp\circles`) for custom user talking-head MP4/MOV/WEBM videos.
fn find_custom_circle_videos() -> Vec<PathBuf> {
    let mut dirs = vec![crate::config::data_dir().join("circles")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.join("circles"));
        }
    }
    let fallback = PathBuf::from(r"C:\mcp\circles");
    if !dirs.iter().any(|d| d == &fallback) {
        dirs.push(fallback);
    }

    let mut videos = Vec::new();
    for dir in dirs {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() {
                    if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                        let e = ext.to_ascii_lowercase();
                        if matches!(e.as_str(), "mp4" | "mov" | "webm" | "mkv") {
                            videos.push(p);
                        }
                    }
                }
            }
        }
        if !videos.is_empty() {
            break;
        }
    }
    videos.sort();
    videos
}

/// Render a 384x384 Telegram video note from a custom user video clip in `circles/` + Sophia's voice WAV.
async fn render_custom_video_circle_mp4(
    ffmpeg_path: &str,
    video_path: &PathBuf,
    wav_path: &PathBuf,
    mp4_path: &PathBuf,
) -> Result<Vec<u8>, String> {
    let out = tokio::process::Command::new(ffmpeg_path)
        .args([
            "-y", "-v", "error",
            "-stream_loop", "-1",
            "-i", &video_path.to_string_lossy(),
            "-i", &wav_path.to_string_lossy(),
            "-vf", "scale=384:384:force_original_aspect_ratio=increase,crop=384:384,fps=24",
            "-map", "0:v:0",
            "-map", "1:a:0",
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "24", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-b:a", "80k", "-ar", "44100", "-ac", "1",
            "-shortest", "-movflags", "+faststart",
            &mp4_path.to_string_lossy(),
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
        .await
        .map_err(|e| format!("ffmpeg custom circle spawn: {}", e))?;

    if !out.status.success() {
        return Err(format!(
            "ffmpeg custom circle encode failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    std::fs::read(mp4_path).map_err(|e| e.to_string())
}

/// Detect dominant eye/brow emotion from Sophia's reply text and current vibe.
fn detect_reply_eye_mood(reply_text: &str, vibe: &str) -> EyeMood {
    let low = reply_text.to_lowercase();
    let happy_cues = [
        "хах", "ахах", "хех", "хихи", "улыб", "клас", "супер", "круто", "мил", "обожа",
        "любл", "целу", "обнима", "солныш", "рада", "кайф", "😂", "😄", "😊", "❤️", "😘", "🥰", "😉", "✨",
    ];
    let surprised_cues = [
        "ого", "вау", "офиг", "серьёз", "серьез", "ничего себе", "да ладно", "правда?",
        "неужели", "шо?", "чего?!", "😮", "😲", "🤯", "👀",
    ];
    let glance_cues = [
        "хм", "дума", "наверн", "кстати", "интересн", "может быть", "секрет", "нуу", "🤔", "😏",
    ];

    if happy_cues.iter().any(|c| low.contains(c)) {
        EyeMood::Happy
    } else if surprised_cues.iter().any(|c| low.contains(c)) || low.contains("?!") || low.contains("!?") {
        EyeMood::Surprised
    } else if glance_cues.iter().any(|c| low.contains(c)) {
        EyeMood::Glance
    } else if vibe == "flirt" {
        EyeMood::Happy
    } else {
        EyeMood::Neutral
    }
}

/// Mix a very subtle, natural procedural room ambience directly into 24kHz mono s16le PCM
/// (used for BOTH `/voice` and `/circle` so Sophia never sounds like she's in sterile digital silence).
pub fn mix_room_ambient_pcm24k(
    pcm24k: &[u8],
    weather_cond: &str,
    vibe: &str,
    hour: u32,
) -> Vec<u8> {
    let total_samples = pcm24k.len() / 2;
    if total_samples < 100 {
        return pcm24k.to_vec();
    }

    let is_rain = weather_cond.contains("rain")
        || weather_cond.contains("storm")
        || weather_cond.contains("drizzle");
    let is_night = hour >= 22 || hour < 6;
    let is_lofi = vibe == "cyber" || vibe == "cozy";

    // Deterministic fast xorshift64 PRNG seeded by audio length
    let mut rng: u64 = (total_samples as u64)
        .wrapping_mul(6364136223846793005)
        .wrapping_add(0x9E3779B97F4A7C15);
    let mut next_white = || -> (f32, u64) {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let u = (rng >> 40) as f32 / ((1u64 << 24) as f32);
        (u * 2.0 - 1.0, rng)
    };

    // Paul Kellet pink-noise filter state + warm 1-pole low-pass + high-pass DC blocker
    let (mut b0, mut b1, mut b2) = (0.0_f32, 0.0_f32, 0.0_f32);
    let mut lp_state = 0.0_f32;
    let mut hp_prev_in = 0.0_f32;
    let mut hp_prev_out = 0.0_f32;
    let mut drop_env = 0.0_f32;

    // Gentle level (-26..-30 dB under speech): audible enough to feel like a real room, never distracting
    let (lp_alpha, base_gain) = if is_rain {
        (0.24_f32, 0.015_f32) // soft window rain patter (~1.1 kHz cutoff)
    } else if is_lofi || is_night {
        (0.08_f32, 0.011_f32) // warm cozy night room tone + subtle distant city hum
    } else {
        (0.12_f32, 0.008_f32) // clean soft daytime room air
    };

    let fade_samples = (SAMPLE_RATE / 6).min(total_samples / 4).max(1) as f32; // ~166ms fade-in/out
    let mut out = Vec::with_capacity(pcm24k.len());

    for (i, chunk) in pcm24k.chunks_exact(2).enumerate() {
        let voice = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0;

        let (w, rbits) = next_white();
        b0 = 0.99765 * b0 + w * 0.0990460;
        b1 = 0.96300 * b1 + w * 0.2965164;
        b2 = 0.57000 * b2 + w * 1.0526913;
        let pink = (b0 + b1 + b2 + w * 0.1848) * 0.18;

        // Low-pass for warmth
        lp_state += lp_alpha * (pink - lp_state);
        // Gentle high-pass (~90 Hz) to keep bass clean on phone speakers
        let hp = 0.976 * (hp_prev_out + lp_state - hp_prev_in);
        hp_prev_in = lp_state;
        hp_prev_out = hp;

        let mut amb = hp * base_gain;

        if is_rain {
            // Subtle raindrop texture swells
            if (rbits & 0x3FFF) == 0 {
                drop_env = 0.018;
            }
            drop_env *= 0.9965;
            amb += hp * drop_env;
        } else if is_lofi {
            // Very gentle warm vinyl/room breath modulation
            let t = i as f32 / SAMPLE_RATE as f32;
            amb *= 0.85 + 0.15 * (t * 0.7).sin();
            if (rbits & 0xFFFF) == 0 {
                amb += 0.009 * w; // micro vinyl dust crackle
            }
        }

        // Smooth fade-in and fade-out at clip boundaries
        let env = if (i as f32) < fade_samples {
            i as f32 / fade_samples
        } else if (total_samples - 1 - i) as f32 <= fade_samples {
            (total_samples - 1 - i) as f32 / fade_samples
        } else {
            1.0
        };

        let mixed = (voice + amb * env).clamp(-0.995, 0.995);
        let s16 = (mixed * 32767.0) as i16;
        out.extend_from_slice(&s16.to_le_bytes());
    }

    out
}

/// Fast Goertzel DFT magnitude at a target frequency (Hz) on a slice of f32 samples.
fn goertzel_power(samples: &[f32], target_hz: f32) -> f32 {
    let n = samples.len();
    if n == 0 {
        return 0.0;
    }
    let omega = 2.0 * std::f32::consts::PI * target_hz / (SAMPLE_RATE as f32);
    let coeff = 2.0 * omega.cos();
    let mut q0;
    let mut q1 = 0.0_f32;
    let mut q2 = 0.0_f32;
    for (i, &x) in samples.iter().enumerate() {
        let w = 0.5 * (1.0 - (2.0 * std::f32::consts::PI * (i as f32) / (n as f32)).cos());
        q0 = coeff * q1 - q2 + x * w;
        q2 = q1;
        q1 = q0;
    }
    let power = q1 * q1 + q2 * q2 - q1 * q2 * coeff;
    (power.max(0.0)).sqrt() / (n as f32)
}

/// Analyze 24kHz mono s16le PCM into 20 FPS phoneme visemes (Closed / S / A / O / E) + normalized voice energy.
fn analyze_phonemes_24k(pcm24k: &[u8]) -> Vec<FrameAnalysis> {
    let total_samples = pcm24k.len() / 2;
    let num_frames = (total_samples / SAMPLES_PER_FRAME).max(1);

    let mut samples = Vec::with_capacity(total_samples);
    for chunk in pcm24k.chunks_exact(2) {
        let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0;
        samples.push(s);
    }

    let mut frame_rms = Vec::with_capacity(num_frames);
    for f in 0..num_frames {
        let start = f * SAMPLES_PER_FRAME;
        let end = (start + SAMPLES_PER_FRAME).min(samples.len());
        let slice = &samples[start..end];
        let mut sum_sq = 0.0_f32;
        for &s in slice {
            sum_sq += s * s;
        }
        let rms = (sum_sq / (slice.len().max(1) as f32)).sqrt();
        frame_rms.push(rms);
    }

    let mut sorted_rms = frame_rms.clone();
    sorted_rms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p90 = sorted_rms[(sorted_rms.len() * 9 / 10).min(sorted_rms.len() - 1)].max(0.025);
    let silence_thresh = (p90 * 0.14).max(0.008);

    let mut raw: Vec<FrameAnalysis> = Vec::with_capacity(num_frames);
    for f in 0..num_frames {
        let start = f * SAMPLES_PER_FRAME;
        let end = (start + SAMPLES_PER_FRAME).min(samples.len());
        let slice = &samples[start..end];
        let rms = frame_rms[f];
        let energy = (rms / p90).clamp(0.0, 1.0);

        if rms < silence_thresh || slice.len() < 256 {
            raw.push(FrameAnalysis {
                viseme: Viseme::Closed,
                energy: 0.0,
            });
            continue;
        }

        let mut zc = 0usize;
        for i in 1..slice.len() {
            if (slice[i - 1] >= 0.0) != (slice[i] >= 0.0) {
                zc += 1;
            }
        }
        let zcr = zc as f32 / slice.len() as f32;

        let mid = slice.len() / 2;
        let win_start = mid.saturating_sub(160);
        let win_end = (win_start + 320).min(slice.len());
        let win = &slice[win_start..win_end];

        let e_low = goertzel_power(win, 300.0) + goertzel_power(win, 440.0);
        let e_f1_open = goertzel_power(win, 650.0) + goertzel_power(win, 880.0);
        let e_f2_mid = goertzel_power(win, 1350.0);
        let e_f2_high = goertzel_power(win, 2050.0) + goertzel_power(win, 2650.0);
        let e_fric = goertzel_power(win, 4200.0) + goertzel_power(win, 6200.0);

        let vowel_sum = (e_low + e_f1_open + e_f2_mid + e_f2_high).max(1e-6);

        let viseme = if zcr > 0.21 || (e_fric / vowel_sum) > 0.38 || energy < 0.24 {
            Viseme::S
        } else if e_f2_high > e_low * 0.78 && e_f2_high > e_f1_open * 0.55 {
            Viseme::E
        } else if e_low > e_f1_open * 1.48 && e_low > e_f2_high * 1.55 {
            Viseme::O
        } else if (e_f1_open + e_f2_mid * 0.65) >= e_low * 0.62 && energy >= 0.34 {
            Viseme::A
        } else {
            Viseme::S
        };

        raw.push(FrameAnalysis { viseme, energy });
    }

    let mut smoothed = raw.clone();
    for i in 1..raw.len().saturating_sub(1) {
        if raw[i - 1].viseme == raw[i + 1].viseme && raw[i].viseme != raw[i - 1].viseme {
            smoothed[i].viseme = raw[i - 1].viseme;
        }
    }
    for i in 1..smoothed.len() {
        smoothed[i].energy = smoothed[i - 1].energy * 0.45 + smoothed[i].energy * 0.55;
    }

    smoothed
}

fn viseme_patch(v: Viseme) -> Option<&'static [u8]> {
    match v {
        Viseme::Closed => None,
        Viseme::A => Some(VISEME_A),
        Viseme::O => Some(VISEME_O),
        Viseme::E => Some(VISEME_E),
        Viseme::S => Some(VISEME_S),
    }
}

/// Alpha-blend an RGBA patch onto a 432x432 RGB24 canvas at (dst_x, dst_y) with optional global opacity multiplier.
fn blend_rgba_patch(
    canvas: &mut [u8],
    patch: &[u8],
    dst_x: usize,
    dst_y: usize,
    pw: usize,
    ph: usize,
    opacity: f32,
) {
    if opacity <= 0.01 {
        return;
    }
    let op = opacity.clamp(0.0, 1.0);
    for py in 0..ph {
        let cy = dst_y + py;
        if cy >= CANVAS_SIZE {
            break;
        }
        let row_dst = cy * CANVAS_SIZE * 3;
        let row_src = py * pw * 4;
        for px in 0..pw {
            let cx = dst_x + px;
            if cx >= CANVAS_SIZE {
                break;
            }
            let si = row_src + px * 4;
            let a_raw = patch[si + 3];
            if a_raw == 0 {
                continue;
            }
            let a = (a_raw as f32 / 255.0) * op;
            let inv = 1.0 - a;
            let di = row_dst + cx * 3;
            canvas[di] = (patch[si] as f32 * a + canvas[di] as f32 * inv) as u8;
            canvas[di + 1] = (patch[si + 1] as f32 * a + canvas[di + 1] as f32 * inv) as u8;
            canvas[di + 2] = (patch[si + 2] as f32 * a + canvas[di + 2] as f32 * inv) as u8;
        }
    }
}

/// Fast integer bilinear zoom-crop from 432x432 RGB24 canvas -> 384x384 RGB24 output.
/// Gives ultra-smooth breathing zoom + sub-pixel camera sway with zero jitter!
fn sample_breathing_crop(canvas: &[u8], out_rgb: &mut [u8], cx: f32, cy: f32, win_size: f32) {
    let half = win_size * 0.5;
    let x0 = (cx - half).clamp(0.0, (CANVAS_SIZE as f32) - win_size - 1.0);
    let y0 = (cy - half).clamp(0.0, (CANVAS_SIZE as f32) - win_size - 1.0);
    let step = win_size / (OUT_SIZE as f32);

    // Precompute x source indices & fractional weights (0..256) once per frame
    let mut sx_idx = [0usize; OUT_SIZE];
    let mut sx_frac = [0u32; OUT_SIZE];
    for x in 0..OUT_SIZE {
        let fx = x0 + x as f32 * step;
        let ix = (fx as usize).min(CANVAS_SIZE - 2);
        let frac = ((fx - ix as f32) * 256.0) as u32;
        sx_idx[x] = ix;
        sx_frac[x] = frac.min(256);
    }

    for y in 0..OUT_SIZE {
        let fy = y0 + y as f32 * step;
        let iy = (fy as usize).min(CANVAS_SIZE - 2);
        let wy = (((fy - iy as f32) * 256.0) as u32).min(256);
        let inv_wy = 256 - wy;

        let row0 = iy * CANVAS_SIZE * 3;
        let row1 = (iy + 1) * CANVAS_SIZE * 3;
        let dst_row = y * OUT_SIZE * 3;

        for x in 0..OUT_SIZE {
            let ix = sx_idx[x];
            let wx = sx_frac[x];
            let inv_wx = 256 - wx;

            let i00 = row0 + ix * 3;
            let i10 = i00 + 3;
            let i01 = row1 + ix * 3;
            let i11 = i01 + 3;

            let w00 = inv_wx * inv_wy;
            let w10 = wx * inv_wy;
            let w01 = inv_wx * wy;
            let w11 = wx * wy;

            let di = dst_row + x * 3;
            for c in 0..3 {
                let v = (canvas[i00 + c] as u32 * w00
                    + canvas[i10 + c] as u32 * w10
                    + canvas[i01 + c] as u32 * w01
                    + canvas[i11 + c] as u32 * w11)
                    >> 16;
                out_rgb[di + c] = v as u8;
            }
        }
    }
}

#[inline]
fn add_rgb_clamped(buf: &mut [u8], idx: usize, dr: f32, dg: f32, db: f32) {
    buf[idx] = (buf[idx] as f32 + dr).clamp(0.0, 255.0) as u8;
    buf[idx + 1] = (buf[idx + 1] as f32 + dg).clamp(0.0, 255.0) as u8;
    buf[idx + 2] = (buf[idx + 2] as f32 + db).clamp(0.0, 255.0) as u8;
}

/// Apply time-of-day room lighting color grade (stronger in background/edges, gentler on Sophia's face)
/// so morning/daytime circles look naturally bright & fresh while evening/night stay cozy cyberpunk neon.
fn apply_time_of_day_lighting(out_rgb: &mut [u8], hour: u32) {
    // (r_mul, g_mul, b_mul, r_add, g_add, b_add) for outer room
    let (rm, gm, bm, ra, ga, ba) = if (6..11).contains(&hour) {
        // Morning: crisp warm sunrise lift
        (1.09_f32, 1.07, 1.03, 14.0_f32, 10.0, 4.0)
    } else if (11..17).contains(&hour) {
        // Daytime: brighter clean daylight balance
        (1.11, 1.12, 1.13, 16.0, 18.0, 20.0)
    } else if (17..22).contains(&hour) {
        // Evening: warm golden/magenta sunset glow
        (1.07, 1.00, 1.02, 10.0, 3.0, 6.0)
    } else {
        // Night (22..06): keep native deep cyberpunk neon
        return;
    };

    for y in 0..OUT_SIZE {
        let dy = (y as f32 - 185.0) / 145.0;
        let row = y * OUT_SIZE * 3;
        for x in 0..OUT_SIZE {
            let dx = (x as f32 - 192.0) / 135.0;
            // Subtle on face (0.38 strength), full on room background (1.0 strength)
            let dist = (dx * dx + dy * dy).sqrt().clamp(0.0, 1.3);
            let strength = 0.35 + 0.65 * (dist / 1.3).min(1.0);

            let idx = row + x * 3;
            let r = out_rgb[idx] as f32;
            let g = out_rgb[idx + 1] as f32;
            let b = out_rgb[idx + 2] as f32;

            let nr = r * (1.0 + (rm - 1.0) * strength) + ra * strength;
            let ng = g * (1.0 + (gm - 1.0) * strength) + ga * strength;
            let nb = b * (1.0 + (bm - 1.0) * strength) + ba * strength;

            out_rgb[idx] = nr.clamp(0.0, 255.0) as u8;
            out_rgb[idx + 1] = ng.clamp(0.0, 255.0) as u8;
            out_rgb[idx + 2] = nb.clamp(0.0, 255.0) as u8;
        }
    }
}

/// Draw soft glowing bokeh/rain/snow ambient particles on the 384x384 output frame
/// (keeps central face area clean while making the cyberpunk room feel alive!).
fn apply_living_environment(
    out_rgb: &mut [u8],
    t: f32,
    voice_energy: f32,
    weather_cond: &str,
    vibe: &str,
    scene_name: &str,
) {
    let is_rain = weather_cond.contains("rain")
        || weather_cond.contains("storm")
        || weather_cond.contains("drizzle")
        || vibe == "cyber";
    let is_snow = weather_cond.contains("snow");

    // 1. Subtle breathing ambient rim-glow matched to the active scene
    let is_neon_scene = scene_name == "cyber_room" || scene_name == "neon_balcony";
    let (lr, lg, lb, rr, rg, rb) = if is_neon_scene {
        (6.0_f32, 22.0_f32, 28.0_f32, 26.0_f32, 6.0_f32, 24.0_f32)
    } else if scene_name == "fairy_bedroom" {
        (18.0, 10.0, 22.0, 22.0, 15.0, 8.0)
    } else {
        // Warm golden-hour / cozy cafe glow
        (20.0, 14.0, 6.0, 18.0, 12.0, 6.0)
    };
    let left_pulse = 0.55 + 0.45 * (t * 1.7).sin() + voice_energy * 0.35;
    let right_pulse = 0.55 + 0.45 * (t * 1.3 + 1.4).cos() + voice_energy * 0.35;
    for y in 0..OUT_SIZE {
        let y_fade = 1.0 - ((y as f32 - OUT_SIZE as f32 * 0.5) / (OUT_SIZE as f32 * 0.65)).powi(2);
        if y_fade <= 0.0 {
            continue;
        }
        for x in 0..44 {
            let xf = (1.0 - x as f32 / 44.0).powi(2) * y_fade * left_pulse;
            let idx = (y * OUT_SIZE + x) * 3;
            add_rgb_clamped(out_rgb, idx, lr * xf, lg * xf, lb * xf);
        }
        for x in (OUT_SIZE - 44)..OUT_SIZE {
            let xf = ((x - (OUT_SIZE - 44)) as f32 / 44.0).powi(2) * y_fade * right_pulse;
            let idx = (y * OUT_SIZE + x) * 3;
            add_rgb_clamped(out_rgb, idx, rr * xf, rg * xf, rb * xf);
        }
    }

    // 2. Ambient particles (rain streaks / snow / floating warm cyberpunk fairy bokeh)
    if is_rain {
        for i in 0..16 {
            let speed = 175.0 + (i % 5) as f32 * 35.0;
            let base_x = ((i * 73 + 19) % OUT_SIZE) as f32;
            let base_y = ((i * 137) as f32 + t * speed) % (OUT_SIZE as f32 + 30.0) - 15.0;
            let len = 10 + (i % 4) * 3;
            let cyan = i % 2 == 0;
            for s in 0..len {
                let px = (base_x - s as f32 * 0.25) as i32;
                let py = (base_y + s as f32) as i32;
                if px < 0 || py < 0 || px >= OUT_SIZE as i32 || py >= OUT_SIZE as i32 {
                    continue;
                }
                let dx = px as f32 - 192.0;
                let dy = py as f32 - 185.0;
                if dx * dx + dy * dy < 118.0 * 118.0 {
                    continue;
                }
                let fade = (1.0 - s as f32 / len as f32) * 0.55;
                let idx = (py as usize * OUT_SIZE + px as usize) * 3;
                if cyan {
                    add_rgb_clamped(out_rgb, idx, 20.0 * fade, 95.0 * fade, 120.0 * fade);
                } else {
                    add_rgb_clamped(out_rgb, idx, 110.0 * fade, 35.0 * fade, 115.0 * fade);
                }
            }
        }
    } else if is_snow {
        for i in 0..18 {
            let fi = i as f32;
            let px = (((i * 89 + 11) as f32 + (t * (0.9 + fi * 0.07) + fi).sin() * 18.0)
                .rem_euclid(OUT_SIZE as f32)) as i32;
            let py = (((i * 113) as f32 + t * (28.0 + (i % 4) as f32 * 10.0))
                .rem_euclid(OUT_SIZE as f32)) as i32;
            let dx = px as f32 - 192.0;
            let dy = py as f32 - 185.0;
            if dx * dx + dy * dy < 115.0 * 115.0 {
                continue;
            }
            for oy in -2..=2 {
                for ox in -2..=2 {
                    let r2 = (ox * ox + oy * oy) as f32;
                    if r2 > 4.5 {
                        continue;
                    }
                    let x = px + ox;
                    let y = py + oy;
                    if x >= 0 && y >= 0 && x < OUT_SIZE as i32 && y < OUT_SIZE as i32 {
                        let falloff = (1.0 - r2 / 5.0) * 0.75;
                        let idx = (y as usize * OUT_SIZE + x as usize) * 3;
                        add_rgb_clamped(out_rgb, idx, 120.0 * falloff, 130.0 * falloff, 145.0 * falloff);
                    }
                }
            }
        }
    } else {
        for i in 0..14 {
            let fi = i as f32;
            let px = (((i * 97 + 23) as f32 + (t * 0.6 + fi * 1.3).sin() * 14.0)
                .rem_euclid(OUT_SIZE as f32)) as i32;
            let py = (((i * 131) as f32 - t * (14.0 + (i % 3) as f32 * 5.0))
                .rem_euclid(OUT_SIZE as f32)) as i32;
            let dx = px as f32 - 192.0;
            let dy = py as f32 - 185.0;
            if dx * dx + dy * dy < 118.0 * 118.0 {
                continue;
            }
            let twinkle = 0.45 + 0.55 * (t * (2.0 + (i % 4) as f32 * 0.5) + fi).sin();
            let rad = if i % 3 == 0 { 4 } else { 3 };
            let r_max = (rad * rad) as f32 + 0.5;
            for oy in -rad..=rad {
                for ox in -rad..=rad {
                    let r2 = (ox * ox + oy * oy) as f32;
                    if r2 > r_max {
                        continue;
                    }
                    let x = px + ox;
                    let y = py + oy;
                    if x >= 0 && y >= 0 && x < OUT_SIZE as i32 && y < OUT_SIZE as i32 {
                        let falloff = (1.0 - r2 / r_max).powi(2) * twinkle * 0.65;
                        let idx = (y as usize * OUT_SIZE + x as usize) * 3;
                        match i % 3 {
                            0 => add_rgb_clamped(out_rgb, idx, 125.0 * falloff, 95.0 * falloff, 40.0 * falloff),
                            1 => add_rgb_clamped(out_rgb, idx, 25.0 * falloff, 115.0 * falloff, 130.0 * falloff),
                            _ => add_rgb_clamped(out_rgb, idx, 125.0 * falloff, 40.0 * falloff, 115.0 * falloff),
                        }
                    }
                }
            }
        }
    }
}

/// Build a standard 24kHz mono 16-bit WAV header + PCM payload in memory.
pub fn build_wav_24k_pub(pcm24k: &[u8]) -> Vec<u8> { build_wav_24k(pcm24k) }

fn build_wav_24k(pcm24k: &[u8]) -> Vec<u8> {
    let data_len = pcm24k.len() as u32;
    let riff_len = 36 + data_len;
    let mut wav = Vec::with_capacity(44 + pcm24k.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE as u32).to_le_bytes());
    wav.extend_from_slice(&((SAMPLE_RATE * 2) as u32).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm24k);
    wav
}

/// Render a full 20 FPS 384x384 Telegram circular video note (MP4 H.264 + AAC) with:
/// - Real spectral phoneme anime lip-sync (Closed / S / A / O / E) + smooth crossfades between visemes
/// - Dynamic eye/brow emotion expressions (Happy squint / Surprised / Side-glance) driven by reply text + pauses
/// - Natural asynchronous blinking (works smoothly even while speaking!)
/// - Smooth bilinear breathing zoom + organic camera sway + voice-emphasis nod
/// - Time-of-day room lighting (morning / day / evening / night) + live weather/cyberpunk atmosphere
/// - Subtle room micro-ambience mixed into audio (rain / cozy room / lo-fi)
pub async fn render_phoneme_circle_mp4(
    ffmpeg_path: &str,
    pcm24k_raw: &[u8],
    reply_text: &str,
    weather_cond: &str,
    vibe: &str,
) -> Result<Vec<u8>, String> {
    let hour = chrono::Local::now().hour();

    // Mix subtle procedural room ambience into the audio track
    let pcm24k_ambient = mix_room_ambient_pcm24k(pcm24k_raw, weather_cond, vibe, hour);

    let uid = uuid::Uuid::new_v4();
    let tmp_dir = std::env::temp_dir();
    let wav_path = tmp_dir.join(format!("cg_ls_{}.wav", uid));
    let mp4_path = tmp_dir.join(format!("cg_ls_{}.mp4", uid));

    std::fs::write(&wav_path, build_wav_24k(&pcm24k_ambient)).map_err(|e| e.to_string())?;

    // 1. If user placed custom talking-head MP4/MOV/WEBM clips in `circles/`, rotate through them!
    let custom_videos = find_custom_circle_videos();
    if !custom_videos.is_empty() {
        let idx = CUSTOM_CIRCLE_IDX.fetch_add(1, Ordering::Relaxed) % custom_videos.len();
        let chosen = &custom_videos[idx];
        eprintln!("[lipsync] custom circle video ({}/{}): {}", idx + 1, custom_videos.len(), chosen.display());
        match render_custom_video_circle_mp4(ffmpeg_path, chosen, &wav_path, &mp4_path).await {
            Ok(mp4) => {
                let _ = std::fs::remove_file(&wav_path);
                let _ = std::fs::remove_file(&mp4_path);
                return Ok(mp4);
            }
            Err(e) => {
                eprintln!("[lipsync] custom circle failed ({}), falling back to built-in scenes", e);
                let _ = std::fs::remove_file(&mp4_path);
            }
        }
    }

    // 2. Otherwise rotate across all 5 built-in 432x432 lip-sync scenes (cyber_room, cozy_cafe, neon_balcony, sunset_street, fairy_bedroom)
    let (scene_name, base_rgb) = get_next_scene_rgb(ffmpeg_path).await?;
    eprintln!("[lipsync] built-in circle scene: {}", scene_name);

    // Analyze phonemes on clean voice BEFORE adding subtle room ambience so silence detection stays razor-sharp!
    let frames = analyze_phonemes_24k(pcm24k_raw);
    let num_frames = frames.len().max(1);
    let eye_mood = detect_reply_eye_mood(reply_text, vibe);

    let mut child = tokio::process::Command::new(ffmpeg_path)
        .args([
            "-y", "-v", "error",
            "-f", "rawvideo", "-pix_fmt", "rgb24",
            "-s", "384x384", "-r", "20", "-i", "pipe:0",
            "-i", &wav_path.to_string_lossy(),
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "25", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-b:a", "80k", "-ar", "44100", "-ac", "1",
            "-shortest", "-movflags", "+faststart",
            &mp4_path.to_string_lossy(),
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg lipsync spawn: {}", e))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "ffmpeg lipsync stdin missing".to_string())?;

    // Crisp, calm natural blink schedule (2-frame = 100ms at 100% opacity, every 3.4..4.8s — zero ghosting!)
    let mut is_blinking = vec![false; num_frames];
    let mut seed = (pcm24k_raw.len() as u64)
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let mut next_blink = 28 + ((seed >> 32) as usize % 24);
    while next_blink + 2 < num_frames {
        is_blinking[next_blink] = true;
        is_blinking[next_blink + 1] = true;
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        next_blink += 68 + ((seed >> 32) as usize % 30);
    }

    // Calm, steady eye expression timeline (100% opacity swaps, NEVER tied to syllable RMS!)
    let mut eye_state = vec![EyeMood::Neutral; num_frames];
    match eye_mood {
        EyeMood::Happy => {
            // Warm smiling eye-squint cleanly held during the final 0.8s closing smile (never flickering!)
            let start_smile = num_frames.saturating_sub(16);
            for f in start_smile..num_frames {
                eye_state[f] = EyeMood::Happy;
            }
        }
        EyeMood::Surprised => {
            // Crisp raised-eyebrow surprised look for the first 1.8s of the reply
            let end_surp = num_frames.min(36);
            for f in 0..end_surp {
                eye_state[f] = EyeMood::Surprised;
            }
        }
        EyeMood::Glance => {
            // Calm thoughtful side-glance for ~1.1s near the start
            let end_gl = num_frames.min(26);
            for f in 4.min(num_frames)..end_gl {
                eye_state[f] = EyeMood::Glance;
            }
        }
        EyeMood::Neutral => {}
    }

    // Add at most 1 brief, crisp side-glance during a clear speech pause (>= 0.35s) if eyes are Neutral
    let mut pause_run = 0usize;
    let mut glance_used = false;
    for f in 0..num_frames {
        if !glance_used && frames[f].viseme == Viseme::Closed && eye_state[f] == EyeMood::Neutral {
            pause_run += 1;
            if pause_run == 7 && f + 14 < num_frames {
                for k in 0..12 {
                    if eye_state[f + k] == EyeMood::Neutral {
                        eye_state[f + k] = EyeMood::Glance;
                    }
                }
                glance_used = true;
            }
        } else {
            pause_run = 0;
        }
    }

    let mut canvas = vec![0u8; CANVAS_SIZE * CANVAS_SIZE * 3];
    let mut out_frame = vec![0u8; OUT_SIZE * OUT_SIZE * 3];

    for (f, fa) in frames.iter().enumerate() {
        let t = f as f32 / FPS as f32;
        canvas.copy_from_slice(base_rgb);

        // 1. Crisp 100%-opacity anime mouth viseme (zero double-mouth blur!)
        if let Some(p_curr) = viseme_patch(fa.viseme) {
            blend_rgba_patch(&mut canvas, p_curr, MOUTH_X, MOUTH_Y, MOUTH_W, MOUTH_H, 1.0);
        }

        // 2. Crisp 100%-opacity eye expression or 2-frame blink (zero ghosted/blurry eyes!)
        let em = eye_state[f];
        if is_blinking[f] && em != EyeMood::Happy {
            blend_rgba_patch(&mut canvas, EYE_BLINK, EYE_X, EYE_Y, EYE_W, EYE_H, 1.0);
        } else {
            match em {
                EyeMood::Neutral => {}
                EyeMood::Happy => blend_rgba_patch(&mut canvas, EYE_HAPPY, EYE_X, EYE_Y, EYE_W, EYE_H, 1.0),
                EyeMood::Surprised => blend_rgba_patch(&mut canvas, EYE_SURPRISED, EYE_X, EYE_Y, EYE_W, EYE_H, 1.0),
                EyeMood::Glance => blend_rgba_patch(&mut canvas, EYE_GLANCE, EYE_X, EYE_Y, EYE_W, EYE_H, 1.0),
            }
        }

        // 3. Smooth bilinear breathing zoom (win_size oscillates 384..394px) + organic sway & speech emphasis nod
        let breath = 0.5 + 0.5 * (t * 1.15).sin();
        let win_size = 394.0 - 9.0 * breath - fa.energy * 3.0; // subtle natural zoom-in on inhale & emphasis
        let cx = (CANVAS_SIZE as f32 * 0.5) + 6.5 * (t * 0.90).sin() + 2.0 * (t * 2.05).sin();
        let cy = (CANVAS_SIZE as f32 * 0.5) + 4.5 * (t * 1.10).cos() - fa.energy * 3.2;
        sample_breathing_crop(&canvas, &mut out_frame, cx, cy, win_size);

        // 4. Time-of-day room lighting (cyber_room only so hand-lit scenes keep their palette) + live atmosphere
        if scene_name == "cyber_room" {
            apply_time_of_day_lighting(&mut out_frame, hour);
        }
        apply_living_environment(&mut out_frame, t, fa.energy, weather_cond, vibe, scene_name);

        if let Err(e) = stdin.write_all(&out_frame).await {
            let _ = std::fs::remove_file(&wav_path);
            let _ = std::fs::remove_file(&mp4_path);
            return Err(format!("ffmpeg lipsync frame write: {}", e));
        }
    }
    drop(stdin);

    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("ffmpeg lipsync wait: {}", e))?;
    let _ = std::fs::remove_file(&wav_path);

    if !out.status.success() {
        let _ = std::fs::remove_file(&mp4_path);
        return Err(format!(
            "ffmpeg lipsync encode failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let mp4 = std::fs::read(&mp4_path).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&mp4_path);
    Ok(mp4)
}
