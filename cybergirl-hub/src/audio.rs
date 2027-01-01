use std::f32::consts::PI;

pub const SAMPLE_RATE_OUT: usize = 24_000;
#[allow(dead_code)]
pub const FRAME_SAMPLES_40MS: usize = SAMPLE_RATE_OUT * 40 / 1000; // 960 samples = 1920 bytes

/// Generate urgent air-raid alert siren chime (24kHz mono s16le PCM bytes)
pub fn synth_alert_siren() -> Vec<u8> {
    let duration_sec = 2.4f32;
    let total = (SAMPLE_RATE_OUT as f32 * duration_sec) as usize;
    let mut out = Vec::with_capacity(total * 2);

    for i in 0..total {
        let t = i as f32 / SAMPLE_RATE_OUT as f32;
        // 3 urgent rising/falling pulses (0.8s each)
        let cycle = t % 0.8;
        let env = if cycle < 0.05 {
            cycle / 0.05
        } else if cycle > 0.68 {
            ((0.8 - cycle) / 0.12).max(0.0)
        } else {
            1.0
        };
        let sweep = 0.5 - 0.5 * (2.0 * PI * cycle / 0.8).cos();
        let freq = 520.0 + 420.0 * sweep;
        let sample = (2.0 * PI * freq * t).sin() * 0.55 + (2.0 * PI * freq * 2.0 * t).sin() * 0.15;
        let val = (sample * env * 22000.0).clamp(-32767.0, 32767.0) as i16;
        out.extend_from_slice(&val.to_le_bytes());
    }
    out
}

/// Generate warm ascending all-clear chime (24kHz mono s16le PCM bytes)
pub fn synth_all_clear_chime() -> Vec<u8> {
    // C5 -> E5 -> G5 -> C6
    let notes: &[(f32, f32)] = &[(523.25, 0.22), (659.25, 0.22), (783.99, 0.24), (1046.50, 0.50)];
    synth_notes(notes, 18000.0)
}

/// Generate cyberpunk timer completion chime (24kHz mono s16le PCM bytes)
pub fn synth_timer_chime() -> Vec<u8> {
    let notes: &[(f32, f32)] = &[
        (880.0, 0.14),
        (0.0, 0.06),
        (1174.66, 0.14),
        (0.0, 0.06),
        (1318.51, 0.35),
    ];
    synth_notes(notes, 17000.0)
}

fn synth_notes(notes: &[(f32, f32)], amp: f32) -> Vec<u8> {
    let mut out = Vec::new();
    for &(freq, dur) in notes {
        let count = (SAMPLE_RATE_OUT as f32 * dur) as usize;
        for i in 0..count {
            let t = i as f32 / SAMPLE_RATE_OUT as f32;
            let env = if i < 240 {
                i as f32 / 240.0
            } else {
                (-3.5 * t / dur).exp()
            };
            let s = if freq > 0.0 {
                ((2.0 * PI * freq * t).sin() * 0.8 + (2.0 * PI * freq * 2.0 * t).sin() * 0.2) * env * amp
            } else {
                0.0
            };
            let val = s.clamp(-32767.0, 32767.0) as i16;
            out.extend_from_slice(&val.to_le_bytes());
        }
    }
    out
}

const AMBIENT_SAMPLE_RATE: usize = 24000;

/// Mix a very subtle, natural procedural room ambience directly into 24kHz mono s16le PCM
/// so Sophia's voice notes never sound like sterile digital silence.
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

    let (mut b0, mut b1, mut b2) = (0.0_f32, 0.0_f32, 0.0_f32);
    let mut lp_state = 0.0_f32;
    let mut hp_prev_in = 0.0_f32;
    let mut hp_prev_out = 0.0_f32;
    let mut drop_env = 0.0_f32;

    let (lp_alpha, base_gain) = if is_rain {
        (0.24_f32, 0.015_f32)
    } else if is_lofi || is_night {
        (0.08_f32, 0.011_f32)
    } else {
        (0.12_f32, 0.008_f32)
    };

    let fade_samples = (AMBIENT_SAMPLE_RATE / 6).min(total_samples / 4).max(1) as f32;
    let mut out = Vec::with_capacity(pcm24k.len());

    for (i, chunk) in pcm24k.chunks_exact(2).enumerate() {
        let voice = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0;

        let (w, rbits) = next_white();
        b0 = 0.99765 * b0 + w * 0.0990460;
        b1 = 0.96300 * b1 + w * 0.2965164;
        b2 = 0.57000 * b2 + w * 1.0526913;
        let pink = (b0 + b1 + b2 + w * 0.1848) * 0.18;

        lp_state += lp_alpha * (pink - lp_state);
        let hp = 0.976 * (hp_prev_out + lp_state - hp_prev_in);
        hp_prev_in = lp_state;
        hp_prev_out = hp;

        let mut amb = hp * base_gain;

        if is_rain {
            if (rbits & 0x3FFF) == 0 {
                drop_env = 0.018;
            }
            drop_env *= 0.9965;
            amb += hp * drop_env;
        } else if is_lofi {
            let t = i as f32 / AMBIENT_SAMPLE_RATE as f32;
            amb *= 0.85 + 0.15 * (t * 0.7).sin();
            if (rbits & 0xFFFF) == 0 {
                amb += 0.009 * w;
            }
        }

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

/// Build a standard 24kHz mono 16-bit WAV header + PCM payload in memory.
pub fn build_wav_24k_pub(pcm24k: &[u8]) -> Vec<u8> {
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
    wav.extend_from_slice(&(AMBIENT_SAMPLE_RATE as u32).to_le_bytes());
    wav.extend_from_slice(&((AMBIENT_SAMPLE_RATE * 2) as u32).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm24k);
    wav
}
