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
