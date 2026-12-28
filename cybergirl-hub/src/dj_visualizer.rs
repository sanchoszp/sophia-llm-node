#![allow(dead_code, unused_imports)]
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::state::AppState;

const FFT_SIZE: usize = 1024;
const BAND_COUNT: usize = 12;

/// Spawn background WASAPI loopback audio-reactive DJ visualizer thread.
pub fn spawn_dj_visualizer(state: Arc<AppState>) {
    #[cfg(target_os = "windows")]
    {
        std::thread::Builder::new()
            .name("dj-wasapi".to_string())
            .spawn(move || {
                wasapi_loop(state);
            })
            .ok();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = state;
    }
}

/// Pure-Rust in-place radix-2 Cooley-Tukey FFT (FFT_SIZE = 1024).
fn fft_1024(re: &mut [f32; FFT_SIZE], im: &mut [f32; FFT_SIZE]) {
    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..FFT_SIZE {
        let mut bit = FFT_SIZE >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    // Butterfly stages
    let mut len = 2usize;
    while len <= FFT_SIZE {
        let half = len >> 1;
        let ang = -2.0 * std::f32::consts::PI / (len as f32);
        let wlen_r = ang.cos();
        let wlen_i = ang.sin();
        let mut i = 0usize;
        while i < FFT_SIZE {
            let mut wr = 1.0f32;
            let mut wi = 0.0f32;
            for k in 0..half {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + half] * wr - im[i + k + half] * wi;
                let v_i = re[i + k + half] * wi + im[i + k + half] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + half] = u_r - v_r;
                im[i + k + half] = u_i - v_i;
                let next_wr = wr * wlen_r - wi * wlen_i;
                wi = wr * wlen_i + wi * wlen_r;
                wr = next_wr;
            }
            i += len;
        }
        len <<= 1;
    }
}

struct SpectrumAnalyzer {
    ring: [f32; FFT_SIZE],
    write_pos: usize,
    hann: [f32; FFT_SIZE],
    smooth_bands: [f32; BAND_COUNT],
    bass_avg: f32,
    auto_peak: f32,
}

impl SpectrumAnalyzer {
    fn new() -> Self {
        let mut hann = [0.0f32; FFT_SIZE];
        for i in 0..FFT_SIZE {
            let x = (2.0 * std::f32::consts::PI * (i as f32)) / ((FFT_SIZE - 1) as f32);
            hann[i] = 0.5 * (1.0 - x.cos());
        }
        Self {
            ring: [0.0; FFT_SIZE],
            write_pos: 0,
            hann,
            smooth_bands: [0.0; BAND_COUNT],
            bass_avg: 0.02,
            auto_peak: 0.15,
        }
    }

    fn push_sample(&mut self, s: f32) {
        self.ring[self.write_pos] = s;
        self.write_pos = (self.write_pos + 1) & (FFT_SIZE - 1);
    }

    /// Compute 12 log-spaced bands (0..255), beat (0..255), and overall energy (0..255).
    fn compute(&mut self, sample_rate: u32, sensitivity: f32) -> (u8, u8, [u8; BAND_COUNT]) {
        let mut re = [0.0f32; FFT_SIZE];
        let mut im = [0.0f32; FFT_SIZE];
        let mut sum_sq = 0.0f32;

        for i in 0..FFT_SIZE {
            let idx = (self.write_pos + i) & (FFT_SIZE - 1);
            let s = self.ring[idx];
            sum_sq += s * s;
            re[i] = s * self.hann[i];
        }
        let rms = (sum_sq / (FFT_SIZE as f32)).sqrt();
        if rms < 0.0012 {
            // Very quiet / silent
            for b in &mut self.smooth_bands {
                *b *= 0.65;
            }
            self.bass_avg = self.bass_avg * 0.92 + 0.001;
            return (0, 0, [0; BAND_COUNT]);
        }

        fft_1024(&mut re, &mut im);

        let sr = (sample_rate.max(8000)) as f32;
        let bin_hz = sr / (FFT_SIZE as f32);
        // 12 log-spaced frequency edges from 40 Hz to 14 kHz
        const EDGES: [f32; BAND_COUNT + 1] = [
            40.0, 75.0, 125.0, 210.0, 350.0, 580.0, 950.0,
            1550.0, 2500.0, 4100.0, 6700.0, 10200.0, 14500.0,
        ];

        let mut raw = [0.0f32; BAND_COUNT];
        let mut frame_max = 0.001f32;
        for b in 0..BAND_COUNT {
            let mut k0 = (EDGES[b] / bin_hz).floor() as usize;
            let mut k1 = (EDGES[b + 1] / bin_hz).ceil() as usize;
            if k0 < 1 { k0 = 1; }
            if k1 <= k0 { k1 = k0 + 1; }
            if k1 > FFT_SIZE / 2 { k1 = FFT_SIZE / 2; }

            let mut acc = 0.0f32;
            for k in k0..k1 {
                let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() / (FFT_SIZE as f32);
                acc += mag * mag;
            }
            let band_rms = (acc / ((k1 - k0) as f32)).sqrt();
            // Slight high-frequency perceptual tilt so treble bars dance nicely too
            let tilt = 1.0 + (b as f32) * 0.24;
            let v = band_rms * tilt * sensitivity;
            raw[b] = v;
            if v > frame_max {
                frame_max = v;
            }
        }

        // Gentle automatic gain control so quiet YouTube & loud Spotify both look lively
        if frame_max > self.auto_peak {
            self.auto_peak = self.auto_peak * 0.70 + frame_max * 0.30;
        } else {
            self.auto_peak = (self.auto_peak * 0.992).max(0.035);
        }
        let norm_div = self.auto_peak.max(0.035);

        let mut out_bands = [0u8; BAND_COUNT];
        for b in 0..BAND_COUNT {
            // Compress slightly with sqrt for punchy visual response
            let norm = (raw[b] / norm_div).clamp(0.0, 1.35).powf(0.75).clamp(0.0, 1.0);
            let prev = self.smooth_bands[b];
            let sm = if norm > prev {
                prev * 0.30 + norm * 0.70
            } else {
                prev * 0.68 + norm * 0.32
            };
            self.smooth_bands[b] = sm;
            out_bands[b] = (sm * 255.0).round().clamp(0.0, 255.0) as u8;
        }

        // Beat detection on sub-bass + kick bands (40..210 Hz)
        let bass_now = (raw[0] * 0.45 + raw[1] * 0.40 + raw[2] * 0.15) / norm_div;
        let beat_ratio = if self.bass_avg > 0.005 {
            bass_now / self.bass_avg
        } else {
            0.0
        };
        self.bass_avg = self.bass_avg * 0.90 + bass_now * 0.10;
        let beat_f = if beat_ratio > 1.22 && bass_now > 0.22 {
            ((beat_ratio - 1.15) * 1.45).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let beat_u8 = (beat_f * 255.0).round() as u8;
        let energy_u8 = ((rms * 6.0 * sensitivity).clamp(0.0, 1.0) * 255.0).round() as u8;

        (beat_u8, energy_u8.max(1), out_bands)
    }
}

#[cfg(target_os = "windows")]
mod win_wasapi {
    use std::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Guid {
        pub data1: u32,
        pub data2: u16,
        pub data3: u16,
        pub data4: [u8; 8],
    }

    pub const CLSID_MMDEVICE_ENUMERATOR: Guid = Guid {
        data1: 0xbcde0395,
        data2: 0xe52f,
        data3: 0x467c,
        data4: [0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e],
    };
    pub const IID_IMMDEVICE_ENUMERATOR: Guid = Guid {
        data1: 0xa95664d2,
        data2: 0x9614,
        data3: 0x4f35,
        data4: [0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6],
    };
    pub const IID_IAUDIO_CLIENT: Guid = Guid {
        data1: 0x1cb9ad4c,
        data2: 0xdbfa,
        data3: 0x4c32,
        data4: [0xb1, 0x78, 0xc2, 0xf5, 0x68, 0xa7, 0x03, 0xb2],
    };
    pub const IID_IAUDIO_CAPTURE_CLIENT: Guid = Guid {
        data1: 0xc8adbd64,
        data2: 0xe71e,
        data3: 0x48a0,
        data4: [0xa4, 0xde, 0x18, 0x5c, 0x39, 0x5c, 0xd3, 0x17],
    };

    pub const COINIT_MULTITHREADED: u32 = 0x0;
    pub const CLSCTX_ALL: u32 = 23;
    pub const E_RENDER: u32 = 0;
    pub const E_CONSOLE: u32 = 0;
    pub const AUDCLNT_SHAREMODE_SHARED: u32 = 0;
    pub const AUDCLNT_STREAMFLAGS_LOOPBACK: u32 = 0x0002_0000;
    pub const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x2;

    #[repr(C, packed)]
    pub struct WaveFormatEx {
        pub format_tag: u16,
        pub channels: u16,
        pub samples_per_sec: u32,
        pub avg_bytes_per_sec: u32,
        pub block_align: u16,
        pub bits_per_sample: u16,
        pub cb_size: u16,
    }

    #[repr(C, packed)]
    pub struct WaveFormatExtensible {
        pub format: WaveFormatEx,
        pub valid_bits_per_sample: u16,
        pub channel_mask: u32,
        pub sub_format: Guid,
    }

    #[repr(C)]
    pub struct IMMDeviceEnumerator {
        pub vtbl: *const IMMDeviceEnumeratorVtbl,
    }
    #[repr(C)]
    pub struct IMMDeviceEnumeratorVtbl {
        pub query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
        pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        pub release: unsafe extern "system" fn(*mut c_void) -> u32,
        pub enum_audio_endpoints: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32,
        pub get_default_audio_endpoint:
            unsafe extern "system" fn(*mut IMMDeviceEnumerator, u32, u32, *mut *mut IMMDevice) -> i32,
    }

    #[repr(C)]
    pub struct IMMDevice {
        pub vtbl: *const IMMDeviceVtbl,
    }
    #[repr(C)]
    pub struct IMMDeviceVtbl {
        pub query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
        pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        pub release: unsafe extern "system" fn(*mut c_void) -> u32,
        pub activate: unsafe extern "system" fn(
            *mut IMMDevice,
            *const Guid,
            u32,
            *mut c_void,
            *mut *mut c_void,
        ) -> i32,
    }

    #[repr(C)]
    pub struct IAudioClient {
        pub vtbl: *const IAudioClientVtbl,
    }
    #[repr(C)]
    pub struct IAudioClientVtbl {
        pub query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
        pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        pub release: unsafe extern "system" fn(*mut c_void) -> u32,
        pub initialize: unsafe extern "system" fn(
            *mut IAudioClient,
            u32,
            u32,
            i64,
            i64,
            *const WaveFormatEx,
            *const Guid,
        ) -> i32,
        pub get_buffer_size: unsafe extern "system" fn(*mut IAudioClient, *mut u32) -> i32,
        pub get_stream_latency: unsafe extern "system" fn(*mut IAudioClient, *mut i64) -> i32,
        pub get_current_padding: unsafe extern "system" fn(*mut IAudioClient, *mut u32) -> i32,
        pub is_format_supported:
            unsafe extern "system" fn(*mut IAudioClient, u32, *const WaveFormatEx, *mut *mut WaveFormatEx) -> i32,
        pub get_mix_format: unsafe extern "system" fn(*mut IAudioClient, *mut *mut WaveFormatEx) -> i32,
        pub get_device_period: unsafe extern "system" fn(*mut IAudioClient, *mut i64, *mut i64) -> i32,
        pub start: unsafe extern "system" fn(*mut IAudioClient) -> i32,
        pub stop: unsafe extern "system" fn(*mut IAudioClient) -> i32,
        pub reset: unsafe extern "system" fn(*mut IAudioClient) -> i32,
        pub set_event_handle: unsafe extern "system" fn(*mut IAudioClient, *mut c_void) -> i32,
        pub get_service: unsafe extern "system" fn(*mut IAudioClient, *const Guid, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    pub struct IAudioCaptureClient {
        pub vtbl: *const IAudioCaptureClientVtbl,
    }
    #[repr(C)]
    pub struct IAudioCaptureClientVtbl {
        pub query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
        pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        pub release: unsafe extern "system" fn(*mut c_void) -> u32,
        pub get_buffer: unsafe extern "system" fn(
            *mut IAudioCaptureClient,
            *mut *mut u8,
            *mut u32,
            *mut u32,
            *mut u64,
            *mut u64,
        ) -> i32,
        pub release_buffer: unsafe extern "system" fn(*mut IAudioCaptureClient, u32) -> i32,
        pub get_next_packet_size: unsafe extern "system" fn(*mut IAudioCaptureClient, *mut u32) -> i32,
    }

    #[link(name = "ole32")]
    extern "system" {
        pub fn CoInitializeEx(pv_reserved: *mut c_void, dw_coinit: u32) -> i32;
        pub fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        pub fn CoTaskMemFree(pv: *mut c_void);
    }

    pub struct LoopbackCapture {
        enumerator: *mut IMMDeviceEnumerator,
        device: *mut IMMDevice,
        client: *mut IAudioClient,
        capture: *mut IAudioCaptureClient,
        pub sample_rate: u32,
        pub channels: usize,
        pub is_float: bool,
        pub bits_per_sample: u16,
    }

    impl LoopbackCapture {
        pub fn open() -> Result<Self, String> {
            unsafe {
                let mut enumerator: *mut c_void = ptr::null_mut();
                let hr = CoCreateInstance(
                    &CLSID_MMDEVICE_ENUMERATOR,
                    ptr::null_mut(),
                    CLSCTX_ALL,
                    &IID_IMMDEVICE_ENUMERATOR,
                    &mut enumerator,
                );
                if hr < 0 || enumerator.is_null() {
                    return Err(format!("CoCreateInstance failed: 0x{:08x}", hr as u32));
                }
                let enumerator = enumerator as *mut IMMDeviceEnumerator;

                let mut device: *mut IMMDevice = ptr::null_mut();
                let hr = ((*(*enumerator).vtbl).get_default_audio_endpoint)(
                    enumerator,
                    E_RENDER,
                    E_CONSOLE,
                    &mut device,
                );
                if hr < 0 || device.is_null() {
                    ((*(*enumerator).vtbl).release)(enumerator as *mut c_void);
                    return Err(format!("GetDefaultAudioEndpoint failed: 0x{:08x}", hr as u32));
                }

                let mut client_void: *mut c_void = ptr::null_mut();
                let hr = ((*(*device).vtbl).activate)(
                    device,
                    &IID_IAUDIO_CLIENT,
                    CLSCTX_ALL,
                    ptr::null_mut(),
                    &mut client_void,
                );
                if hr < 0 || client_void.is_null() {
                    ((*(*device).vtbl).release)(device as *mut c_void);
                    ((*(*enumerator).vtbl).release)(enumerator as *mut c_void);
                    return Err(format!("IMMDevice::Activate failed: 0x{:08x}", hr as u32));
                }
                let client = client_void as *mut IAudioClient;

                let mut mix_fmt: *mut WaveFormatEx = ptr::null_mut();
                let hr = ((*(*client).vtbl).get_mix_format)(client, &mut mix_fmt);
                if hr < 0 || mix_fmt.is_null() {
                    ((*(*client).vtbl).release)(client as *mut c_void);
                    ((*(*device).vtbl).release)(device as *mut c_void);
                    ((*(*enumerator).vtbl).release)(enumerator as *mut c_void);
                    return Err(format!("GetMixFormat failed: 0x{:08x}", hr as u32));
                }

                let fmt_tag = ptr::addr_of!((*mix_fmt).format_tag).read_unaligned();
                let channels = ptr::addr_of!((*mix_fmt).channels).read_unaligned() as usize;
                let sample_rate = ptr::addr_of!((*mix_fmt).samples_per_sec).read_unaligned();
                let bits_per_sample = ptr::addr_of!((*mix_fmt).bits_per_sample).read_unaligned();
                let is_float = if fmt_tag == 3 {
                    true
                } else if fmt_tag == 0xFFFE {
                    let ext = mix_fmt as *const WaveFormatExtensible;
                    let sub_d1 = ptr::addr_of!((*ext).sub_format.data1).read_unaligned();
                    sub_d1 == 0x0000_0003
                } else {
                    false
                };

                // 50ms shared-mode loopback buffer (500_000 * 100ns)
                let hr = ((*(*client).vtbl).initialize)(
                    client,
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    500_000,
                    0,
                    mix_fmt,
                    ptr::null(),
                );
                CoTaskMemFree(mix_fmt as *mut c_void);
                if hr < 0 {
                    ((*(*client).vtbl).release)(client as *mut c_void);
                    ((*(*device).vtbl).release)(device as *mut c_void);
                    ((*(*enumerator).vtbl).release)(enumerator as *mut c_void);
                    return Err(format!("IAudioClient::Initialize failed: 0x{:08x}", hr as u32));
                }

                let mut cap_void: *mut c_void = ptr::null_mut();
                let hr = ((*(*client).vtbl).get_service)(
                    client,
                    &IID_IAUDIO_CAPTURE_CLIENT,
                    &mut cap_void,
                );
                if hr < 0 || cap_void.is_null() {
                    ((*(*client).vtbl).release)(client as *mut c_void);
                    ((*(*device).vtbl).release)(device as *mut c_void);
                    ((*(*enumerator).vtbl).release)(enumerator as *mut c_void);
                    return Err(format!("GetService(IAudioCaptureClient) failed: 0x{:08x}", hr as u32));
                }
                let capture = cap_void as *mut IAudioCaptureClient;

                let hr = ((*(*client).vtbl).start)(client);
                if hr < 0 {
                    ((*(*capture).vtbl).release)(capture as *mut c_void);
                    ((*(*client).vtbl).release)(client as *mut c_void);
                    ((*(*device).vtbl).release)(device as *mut c_void);
                    ((*(*enumerator).vtbl).release)(enumerator as *mut c_void);
                    return Err(format!("IAudioClient::Start failed: 0x{:08x}", hr as u32));
                }

                Ok(Self {
                    enumerator,
                    device,
                    client,
                    capture,
                    sample_rate,
                    channels: channels.max(1),
                    is_float,
                    bits_per_sample,
                })
            }
        }

        /// Drain available packets into callback (mono f32 samples). Returns Err on device invalidation.
        pub fn drain<F: FnMut(f32)>(&mut self, mut on_sample: F) -> Result<usize, i32> {
            unsafe {
                let mut total_frames = 0usize;
                loop {
                    let mut pkt_len: u32 = 0;
                    let hr = ((*(*self.capture).vtbl).get_next_packet_size)(self.capture, &mut pkt_len);
                    if hr < 0 {
                        return Err(hr);
                    }
                    if pkt_len == 0 {
                        break;
                    }
                    let mut data: *mut u8 = ptr::null_mut();
                    let mut num_frames: u32 = 0;
                    let mut flags: u32 = 0;
                    let hr = ((*(*self.capture).vtbl).get_buffer)(
                        self.capture,
                        &mut data,
                        &mut num_frames,
                        &mut flags,
                        ptr::null_mut(),
                        ptr::null_mut(),
                    );
                    if hr < 0 {
                        return Err(hr);
                    }
                    let nf = num_frames as usize;
                    if (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 || data.is_null() {
                        for _ in 0..nf {
                            on_sample(0.0);
                        }
                    } else if self.is_float && self.bits_per_sample == 32 {
                        let ch = self.channels;
                        let inv_ch = 1.0 / (ch as f32);
                        for f in 0..nf {
                            let mut sum = 0.0f32;
                            for c in 0..ch {
                                let off = (f * ch + c) * 4;
                                let v = ptr::read_unaligned(data.add(off) as *const f32);
                                sum += v;
                            }
                            on_sample(sum * inv_ch);
                        }
                    } else if self.bits_per_sample == 16 {
                        let ch = self.channels;
                        let inv_ch = 1.0 / (ch as f32 * 32768.0);
                        for f in 0..nf {
                            let mut sum = 0.0f32;
                            for c in 0..ch {
                                let off = (f * ch + c) * 2;
                                let v = ptr::read_unaligned(data.add(off) as *const i16) as f32;
                                sum += v;
                            }
                            on_sample(sum * inv_ch);
                        }
                    }
                    let _ = ((*(*self.capture).vtbl).release_buffer)(self.capture, num_frames);
                    total_frames += nf;
                }
                Ok(total_frames)
            }
        }
    }

    impl Drop for LoopbackCapture {
        fn drop(&mut self) {
            unsafe {
                let _ = ((*(*self.client).vtbl).stop)(self.client);
                ((*(*self.capture).vtbl).release)(self.capture as *mut c_void);
                ((*(*self.client).vtbl).release)(self.client as *mut c_void);
                ((*(*self.device).vtbl).release)(self.device as *mut c_void);
                ((*(*self.enumerator).vtbl).release)(self.enumerator as *mut c_void);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn wasapi_loop(state: Arc<AppState>) {
    unsafe {
        let _ = win_wasapi::CoInitializeEx(std::ptr::null_mut(), win_wasapi::COINIT_MULTITHREADED);
    }

    let mut analyzer = SpectrumAnalyzer::new();
    let mut was_active = false;
    let mut last_sound = Instant::now();

    loop {
        match win_wasapi::LoopbackCapture::open() {
            Ok(mut cap) => {
                info!(
                    "DJ WASAPI Loopback active ({} Hz, {} ch, {}bit {})",
                    cap.sample_rate,
                    cap.channels,
                    cap.bits_per_sample,
                    if cap.is_float { "float" } else { "pcm" }
                );
                loop {
                    std::thread::sleep(Duration::from_millis(36)); // ~27 FPS

                    let enabled = state.dj_enabled.load(Ordering::Relaxed);
                    match cap.drain(|s| analyzer.push_sample(s)) {
                        Ok(frames) => {
                            if frames == 0 {
                                // Windows stops sending loopback packets when audio stream is completely silent
                                for _ in 0..256 {
                                    analyzer.push_sample(0.0);
                                }
                            }
                        }
                        Err(hr) => {
                            warn!("DJ WASAPI device changed/lost (0x{:08x}), re-opening...", hr as u32);
                            break;
                        }
                    }

                    if !enabled || state.is_voice_speaking_now() {
                        if was_active {
                            was_active = false;
                            let mut pkt = vec![0u8; 15];
                            pkt[0] = 0x04;
                            let _ = state.device_audio_tx.send(pkt);
                        }
                        continue;
                    }

                    let sens = f32::from_bits(state.dj_sensitivity.load(Ordering::Relaxed)).clamp(0.3, 3.0);
                    let (beat, energy, bands) = analyzer.compute(cap.sample_rate, sens);

                    if energy > 0 {
                        last_sound = Instant::now();
                        was_active = true;
                        if state.device_audio_tx.receiver_count() > 0 {
                            let mut pkt = Vec::with_capacity(15);
                            pkt.push(0x04);
                            pkt.push(beat);
                            pkt.push(energy);
                            pkt.extend_from_slice(&bands);
                            let _ = state.device_audio_tx.send(pkt);
                        }
                    } else if was_active && last_sound.elapsed() > Duration::from_millis(900) {
                        was_active = false;
                        if state.device_audio_tx.receiver_count() > 0 {
                            let mut pkt = vec![0u8; 15];
                            pkt[0] = 0x04;
                            let _ = state.device_audio_tx.send(pkt);
                        }
                    }
                }
            }
            Err(e) => {
                warn!("DJ WASAPI open failed ({}), retrying in 3s...", e);
            }
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}
