use std::f32::consts::PI;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const SAMPLE_RATE: f32 = 16_000.0;
const EMBED_DIM: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerVoiceprint {
    pub samples_count: u32,
    pub centroid: Vec<f32>,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct SpeakerCheck {
    pub enrolled: bool,
    pub is_owner: bool,
    pub similarity: f32,
    pub threshold: f32,
}

#[derive(Debug, Clone)]
pub struct AcousticReport {
    pub tone_tag: Option<&'static str>,
    pub siren_detected: bool,
    pub rms_db: f32,
    pub pitch_hz: f32,
}

static ARMED_FOR_ENROLL: AtomicBool = AtomicBool::new(false);
static VOICEPRINT_CACHE: Mutex<Option<OwnerVoiceprint>> = Mutex::new(None);
static LAST_ACOUSTIC_NOTE: Mutex<String> = Mutex::new(String::new());

fn voiceprint_path() -> PathBuf {
    crate::config::data_dir().join("owner_voiceprint.json")
}

pub fn arm_next_utterance_enroll() {
    ARMED_FOR_ENROLL.store(true, Ordering::Relaxed);
}

pub fn is_enroll_armed() -> bool {
    ARMED_FOR_ENROLL.load(Ordering::Relaxed)
}

pub fn take_enroll_armed() -> bool {
    ARMED_FOR_ENROLL.swap(false, Ordering::Relaxed)
}

pub fn load_owner_voiceprint() -> Option<OwnerVoiceprint> {
    if let Ok(guard) = VOICEPRINT_CACHE.lock() {
        if let Some(vp) = guard.as_ref() {
            return Some(vp.clone());
        }
    }
    let raw = std::fs::read_to_string(voiceprint_path()).ok()?;
    let vp: OwnerVoiceprint = serde_json::from_str(&raw).ok()?;
    if vp.centroid.len() != EMBED_DIM {
        return None;
    }
    if let Ok(mut guard) = VOICEPRINT_CACHE.lock() {
        *guard = Some(vp.clone());
    }
    Some(vp)
}

fn save_owner_voiceprint(vp: &OwnerVoiceprint) -> Result<(), String> {
    let dir = crate::config::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let data = serde_json::to_string_pretty(vp).map_err(|e| e.to_string())?;
    std::fs::write(voiceprint_path(), data).map_err(|e| e.to_string())?;
    if let Ok(mut guard) = VOICEPRINT_CACHE.lock() {
        *guard = Some(vp.clone());
    }
    Ok(())
}

pub fn reset_owner_voiceprint() {
    let _ = std::fs::remove_file(voiceprint_path());
    if let Ok(mut guard) = VOICEPRINT_CACHE.lock() {
        *guard = None;
    }
    ARMED_FOR_ENROLL.store(false, Ordering::Relaxed);
}

pub fn status_json(enabled: bool, threshold: f32) -> Value {
    let vp = load_owner_voiceprint();
    let last_note = LAST_ACOUSTIC_NOTE
        .lock()
        .map(|s| s.clone())
        .unwrap_or_default();
    json!({
        "enabled": enabled,
        "threshold": threshold,
        "enrolled": vp.is_some(),
        "samples_count": vp.as_ref().map(|v| v.samples_count).unwrap_or(0),
        "armed_for_enroll": is_enroll_armed(),
        "last_acoustic": last_note,
    })
}

fn pcm16k_to_f32(pcm16k: &[u8]) -> Vec<f32> {
    let mut out = Vec::with_capacity(pcm16k.len() / 2);
    for ch in pcm16k.chunks_exact(2) {
        let s = i16::from_le_bytes([ch[0], ch[1]]) as f32 / 32768.0;
        out.push(s);
    }
    out
}

fn goertzel_mag(frame: &[f32], freq_hz: f32) -> f32 {
    let n = frame.len();
    if n == 0 {
        return 0.0;
    }
    let w = 2.0 * PI * freq_hz / SAMPLE_RATE;
    let coeff = 2.0 * w.cos();
    let mut s_prev = 0.0_f32;
    let mut s_prev2 = 0.0_f32;
    for &x in frame {
        let s = x + coeff * s_prev - s_prev2;
        s_prev2 = s_prev;
        s_prev = s;
    }
    let power = (s_prev2 * s_prev2 + s_prev * s_prev - coeff * s_prev * s_prev2).max(0.0);
    (power / (n as f32)).sqrt()
}

fn estimate_pitch_hz(frame: &[f32]) -> f32 {
    // Autocorrelation pitch estimation in [75 Hz .. 340 Hz]
    let min_lag = (SAMPLE_RATE / 340.0) as usize; // ~47
    let max_lag = (SAMPLE_RATE / 75.0) as usize;  // ~213
    if frame.len() <= max_lag + 16 {
        return 0.0;
    }
    let mut energy = 0.0_f32;
    for &x in frame {
        energy += x * x;
    }
    if energy < 1e-4 {
        return 0.0;
    }
    let mut best_lag = 0usize;
    let mut best_corr = 0.0_f32;
    for lag in min_lag..=max_lag {
        let mut corr = 0.0_f32;
        for i in 0..(frame.len() - lag) {
            corr += frame[i] * frame[i + lag];
        }
        let norm = corr / energy;
        if norm > best_corr {
            best_corr = norm;
            best_lag = lag;
        }
    }
    if best_corr >= 0.32 && best_lag > 0 {
        SAMPLE_RATE / best_lag as f32
    } else {
        0.0
    }
}

/// Extracts a 32-dim L2-normalized acoustic speaker embedding from 16kHz mono s16le PCM.
/// Uses 16 Mel-spaced spectral bands + 8 spectral-contrast deltas + pitch/formant/ZCR stats.
pub fn extract_voiceprint_pcm16k(pcm16k: &[u8]) -> Option<Vec<f32>> {
    let samples = pcm16k_to_f32(pcm16k);
    if samples.len() < 3200 {
        // Need at least 200ms of audio
        return None;
    }
    const MEL_BANDS: [f32; 16] = [
        110.0, 160.0, 220.0, 300.0, 400.0, 530.0, 700.0, 920.0,
        1200.0, 1550.0, 2000.0, 2600.0, 3300.0, 4200.0, 5300.0, 6600.0,
    ];
    let frame_len = 512usize; // 32ms
    let hop = 256usize;       // 16ms

    let mut band_sum = [0.0_f32; 16];
    let mut band_sq = [0.0_f32; 16];
    let mut voiced_frames = 0usize;
    let mut pitch_sum = 0.0_f32;
    let mut pitch_sq = 0.0_f32;
    let mut pitch_cnt = 0usize;
    let mut zcr_sum = 0.0_f32;

    let mut idx = 0usize;
    while idx + frame_len <= samples.len() {
        let frame = &samples[idx..idx + frame_len];
        let rms = (frame.iter().map(|x| x * x).sum::<f32>() / frame_len as f32).sqrt();
        if rms > 0.015 {
            voiced_frames += 1;
            let mut zc = 0usize;
            for w in frame.windows(2) {
                if (w[0] >= 0.0) != (w[1] >= 0.0) {
                    zc += 1;
                }
            }
            zcr_sum += zc as f32 / frame_len as f32;

            let f0 = estimate_pitch_hz(frame);
            if f0 > 0.0 {
                pitch_sum += f0;
                pitch_sq += f0 * f0;
                pitch_cnt += 1;
            }

            // Apply Hann window and measure 16 Mel bands
            let mut win_frame = [0.0_f32; 512];
            for i in 0..frame_len {
                let w = 0.5 * (1.0 - (2.0 * PI * i as f32 / (frame_len - 1) as f32).cos());
                win_frame[i] = frame[i] * w;
            }
            for (b, &freq) in MEL_BANDS.iter().enumerate() {
                let mag = (goertzel_mag(&win_frame, freq) + 1e-5).ln();
                band_sum[b] += mag;
                band_sq[b] += mag * mag;
            }
        }
        idx += hop;
    }

    if voiced_frames < 4 {
        return None;
    }

    let vf = voiced_frames as f32;
    let mut vec = vec![0.0_f32; EMBED_DIM];
    // 0..16: mean log-band profile (shifted to positive)
    let mut mean_bands = [0.0_f32; 16];
    let mut global_band_mean = 0.0_f32;
    for b in 0..16 {
        mean_bands[b] = band_sum[b] / vf;
        global_band_mean += mean_bands[b];
    }
    global_band_mean /= 16.0;
    for b in 0..16 {
        vec[b] = mean_bands[b] - global_band_mean; // Cepstral-like mean normalization (mic-gain invariant!)
    }
    // 16..24: band std-dev (formant dynamics) in pairs
    for k in 0..8 {
        let b = k * 2;
        let var1 = (band_sq[b] / vf - mean_bands[b] * mean_bands[b]).max(0.0).sqrt();
        let var2 = (band_sq[b + 1] / vf - mean_bands[b + 1] * mean_bands[b + 1]).max(0.0).sqrt();
        vec[16 + k] = (var1 + var2) * 0.5;
    }
    // 24..28: spectral tilt (low vs mid vs high)
    let low_e: f32 = mean_bands[0..4].iter().sum::<f32>() / 4.0;
    let mid_e: f32 = mean_bands[4..10].iter().sum::<f32>() / 6.0;
    let hi_e: f32 = mean_bands[10..16].iter().sum::<f32>() / 6.0;
    vec[24] = low_e - mid_e;
    vec[25] = mid_e - hi_e;
    vec[26] = low_e - hi_e;
    vec[27] = (zcr_sum / vf) * 6.0;

    // 28..32: pitch statistics (normalized F0 mean & spread)
    let pitch_mean = if pitch_cnt > 0 { pitch_sum / pitch_cnt as f32 } else { 150.0 };
    let pitch_std = if pitch_cnt > 1 {
        (pitch_sq / pitch_cnt as f32 - pitch_mean * pitch_mean).max(0.0).sqrt()
    } else {
        15.0
    };
    vec[28] = (pitch_mean - 160.0) / 80.0;
    vec[29] = pitch_std / 60.0;
    vec[30] = (pitch_cnt as f32 / vf).clamp(0.0, 1.0);
    vec[31] = (mean_bands[1] - mean_bands[5]) * 0.5;

    // L2 normalize
    let norm = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm < 1e-6 {
        return None;
    }
    for x in &mut vec {
        *x /= norm;
    }
    Some(vec)
}

pub fn cosine_sim(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum::<f32>().clamp(-1.0, 1.0)
}

/// Enrolls a 16kHz PCM utterance into the owner's persistent voiceprint centroid.
pub fn enroll_pcm16k(pcm16k: &[u8]) -> Result<OwnerVoiceprint, String> {
    let emb = extract_voiceprint_pcm16k(pcm16k)
        .ok_or_else(|| "Слишком короткая или тихая запись для отпечатка голоса".to_string())?;
    let now = chrono::Utc::now().timestamp();
    let updated = if let Some(mut existing) = load_owner_voiceprint() {
        let n = existing.samples_count.min(20) as f32;
        for i in 0..EMBED_DIM {
            existing.centroid[i] = (existing.centroid[i] * n + emb[i]) / (n + 1.0);
        }
        let norm = existing.centroid.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
        for x in &mut existing.centroid {
            *x /= norm;
        }
        existing.samples_count += 1;
        existing.updated_at = now;
        existing
    } else {
        OwnerVoiceprint {
            samples_count: 1,
            centroid: emb,
            updated_at: now,
        }
    };
    save_owner_voiceprint(&updated)?;
    Ok(updated)
}

pub fn verify_speaker_pcm16k(pcm16k: &[u8], threshold: f32) -> SpeakerCheck {
    let Some(vp) = load_owner_voiceprint() else {
        return SpeakerCheck {
            enrolled: false,
            is_owner: true,
            similarity: 1.0,
            threshold,
        };
    };
    let Some(emb) = extract_voiceprint_pcm16k(pcm16k) else {
        return SpeakerCheck {
            enrolled: true,
            is_owner: true, // Don't falsely reject very short commands like "стоп"
            similarity: threshold,
            threshold,
        };
    };
    let sim = cosine_sim(&vp.centroid, &emb);
    SpeakerCheck {
        enrolled: true,
        is_owner: sim >= threshold,
        similarity: sim,
        threshold,
    }
}

/// Zero-latency acoustic emotion & room context tagger on raw 16kHz PCM.
pub fn analyze_voice_acoustics_pcm16k(pcm16k: &[u8]) -> AcousticReport {
    let samples = pcm16k_to_f32(pcm16k);
    if samples.len() < 1600 {
        return AcousticReport {
            tone_tag: None,
            siren_detected: false,
            rms_db: -60.0,
            pitch_hz: 0.0,
        };
    }
    let rms = (samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32).sqrt();
    let rms_db = 20.0 * (rms + 1e-6).log10();

    // Check narrowband siren energy (600..1350 Hz) vs broadband speech
    let mut siren_frames = 0usize;
    let mut total_frames = 0usize;
    let mut burst_changes = 0usize;
    let mut prev_high = false;
    let mut pitch_sum = 0.0_f32;
    let mut pitch_cnt = 0usize;

    let frame_len = 512usize;
    let mut idx = 0usize;
    while idx + frame_len <= samples.len() {
        let frame = &samples[idx..idx + frame_len];
        total_frames += 1;
        let f_rms = (frame.iter().map(|x| x * x).sum::<f32>() / frame_len as f32).sqrt();
        let is_high = f_rms > rms * 1.35 && f_rms > 0.03;
        if is_high != prev_high {
            burst_changes += 1;
            prev_high = is_high;
        }
        if f_rms > 0.02 {
            let f0 = estimate_pitch_hz(frame);
            if f0 > 0.0 {
                pitch_sum += f0;
                pitch_cnt += 1;
            }
            let e_siren = goertzel_mag(frame, 800.0)
                .max(goertzel_mag(frame, 1000.0))
                .max(goertzel_mag(frame, 1200.0));
            let e_low = goertzel_mag(frame, 200.0) + 1e-5;
            let e_hi = goertzel_mag(frame, 3500.0) + 1e-5;
            if e_siren > e_low * 4.5 && e_siren > e_hi * 4.5 && f_rms > 0.05 {
                siren_frames += 1;
            }
        }
        idx += frame_len;
    }

    let dur_secs = (samples.len() as f32 / SAMPLE_RATE).max(0.2);
    let burst_rate_hz = (burst_changes as f32 * 0.5) / dur_secs;
    let pitch_hz = if pitch_cnt > 0 { pitch_sum / pitch_cnt as f32 } else { 0.0 };
    let siren_detected = total_frames > 6 && (siren_frames as f32 / total_frames as f32) > 0.55;

    let tone_tag = if siren_detected {
        Some("на фоне слышна сирена")
    } else if rms_db < -32.0 && rms > 0.005 {
        Some("тихий или уставший голос")
    } else if burst_rate_hz >= 3.2 && burst_rate_hz <= 7.5 && rms_db > -24.0 {
        Some("смеётся или говорит весело")
    } else if rms_db > -13.0 && pitch_hz > 175.0 {
        Some("энергичный или взволнованный голос")
    } else {
        None
    };

    if let Ok(mut guard) = LAST_ACOUSTIC_NOTE.lock() {
        *guard = tone_tag.unwrap_or("обычный тон").to_string();
    }

    AcousticReport {
        tone_tag,
        siren_detected,
        rms_db,
        pitch_hz,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_tone_pcm16k(freq_hz: f32, harmonic2: f32, amp: f32, dur_secs: f32) -> Vec<u8> {
        let n = (SAMPLE_RATE * dur_secs) as usize;
        let mut out = Vec::with_capacity(n * 2);
        for i in 0..n {
            let t = i as f32 / SAMPLE_RATE;
            let x = amp * (0.7 * (2.0 * PI * freq_hz * t).sin() + 0.3 * (2.0 * PI * harmonic2 * t).sin());
            let s16 = (x.clamp(-0.99, 0.99) * 32767.0) as i16;
            out.extend_from_slice(&s16.to_le_bytes());
        }
        out
    }

    #[test]
    fn voiceprint_distinguishes_different_spectral_profiles() {
        let male_a = synth_tone_pcm16k(125.0, 375.0, 0.25, 0.8);
        let male_a2 = synth_tone_pcm16k(128.0, 384.0, 0.18, 0.8);
        let female_b = synth_tone_pcm16k(260.0, 1560.0, 0.25, 0.8);

        let e1 = extract_voiceprint_pcm16k(&male_a).expect("emb1");
        let e2 = extract_voiceprint_pcm16k(&male_a2).expect("emb2");
        let e3 = extract_voiceprint_pcm16k(&female_b).expect("emb3");

        let same_sim = cosine_sim(&e1, &e2);
        let diff_sim = cosine_sim(&e1, &e3);
        assert!(
            same_sim > diff_sim + 0.15,
            "same speaker sim ({:.3}) should clearly exceed different speaker ({:.3})",
            same_sim,
            diff_sim
        );
    }

    #[test]
    fn acoustic_tagger_detects_siren_and_quiet_voice() {
        let siren = synth_tone_pcm16k(1000.0, 1000.0, 0.35, 0.8);
        let rep = analyze_voice_acoustics_pcm16k(&siren);
        assert!(rep.siren_detected, "should detect narrowband 1kHz siren");
        assert_eq!(rep.tone_tag, Some("на фоне слышна сирена"));

        let quiet = synth_tone_pcm16k(130.0, 260.0, 0.015, 0.8);
        let rep_q = analyze_voice_acoustics_pcm16k(&quiet);
        assert_eq!(rep_q.tone_tag, Some("тихий или уставший голос"));
    }
}
