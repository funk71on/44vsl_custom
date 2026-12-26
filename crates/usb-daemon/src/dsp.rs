use std::sync::atomic::{AtomicU32, Ordering};

use shared_ipc::{NUM_IN_CHANNELS, NUM_OUT_CHANNELS, SCOPE_LEN, SharedHeader};

/// Exact full-scale divisor for 32-bit signed PCM (`2^31 = |i32::MIN|`).
pub const FULL_SCALE_DIVISOR: f32 = 2_147_483_648.0;
/// Silence floor in dBFS (`VSL_DB_NEG_INF`).
pub const DB_FLOOR: f32 = -144.0;
/// Linear amplitude floor (`-140 dBFS`); values below map cleanly to `DB_FLOOR`.
pub const LINEAR_FLOOR: f32 = 1e-7;
/// AES17 RMS offset (`10 * log10(2)` dB) so a full-scale sine wave reads 0.0 dB.
pub const AES17_OFFSET_DB: f32 = 3.010_3;
/// Standard VU / RMS exponential integration time constant (300 ms).
pub const TAU_RMS_SEC: f64 = 0.300;
/// Peak-hold duration before decay (1500 ms).
pub const PEAK_HOLD_SEC: f32 = 1.500;
/// Constant peak-hold decay rate (20 dB/s).
pub const PEAK_DECAY_DB_PER_SEC: f32 = 20.0;

/// Normalizes a raw `ASIOSTInt32LSB` sample to `[-1.0, 1.0)` using exact `2^31`.
#[inline]
pub fn normalize_i32(sample: i32) -> f32 {
    (sample as f32) / FULL_SCALE_DIVISOR
}

/// Converts linear amplitude to dBFS with `-144.0 dB` floor and `NaN` guard.
#[inline]
pub fn linear_to_dbfs(amp: f32) -> f32 {
    if !amp.is_finite() || amp < LINEAR_FLOOR {
        return DB_FLOOR;
    }
    (20.0 * amp.log10()).max(DB_FLOOR)
}

/// Converts mean-square energy to RMS dBFS (optionally applying AES17 `+3.01 dB`).
#[inline]
pub fn ms_to_dbfs(ms: f64, aes17: bool) -> f32 {
    if !ms.is_finite() || ms <= 1e-14 {
        return DB_FLOOR;
    }
    let raw = (10.0 * ms.log10()) as f32;
    let db = if aes17 { raw + AES17_OFFSET_DB } else { raw };
    if db.is_finite() { db.max(DB_FLOOR) } else { DB_FLOOR }
}

/// Zero-allocation per-channel DSP meter (Sample Peak, 1500 ms Peak Hold + 20 dB/s decay,
/// 300 ms sliding exponential RMS, and latched Clip flag).
#[derive(Clone, Copy)]
pub struct ChannelMeter {
    ms_energy: f64,
    peak_hold_db: f32,
    peak_hold_elapsed_sec: f32,
    cached_sr: u32,
    cached_alpha: f64,
    pub clip_latched: bool,
}

impl ChannelMeter {
    pub const fn new() -> Self {
        Self {
            ms_energy: 0.0,
            peak_hold_db: DB_FLOOR,
            peak_hold_elapsed_sec: 0.0,
            cached_sr: 0,
            cached_alpha: 0.0,
            clip_latched: false,
        }
    }

    /// Processes a contiguous block of normalized `f32` samples for one channel.
    /// Returns `(sample_peak_db, peak_hold_db, raw_rms_db)`.
    #[inline]
    pub fn process_f32_block(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
    ) -> (f32, f32, f32) {
        if samples.is_empty() || sample_rate == 0 {
            return (DB_FLOOR, self.peak_hold_db, ms_to_dbfs(self.ms_energy, false));
        }

        let sr = sample_rate.max(1);
        if self.cached_sr != sr {
            self.cached_sr = sr;
            self.cached_alpha = 1.0 - (-1.0 / (TAU_RMS_SEC * (sr as f64))).exp();
        }
        let alpha = self.cached_alpha;
        let one_minus_alpha = 1.0 - alpha;

        let mut max_abs: f32 = 0.0;
        let mut ms = self.ms_energy;

        for &s in samples {
            let x = if s.is_finite() { s } else { 0.0 };
            let abs_x = x.abs();
            if abs_x > max_abs {
                max_abs = abs_x;
            }
            if abs_x >= 1.0 {
                self.clip_latched = true;
            }
            let xf = x as f64;
            ms = one_minus_alpha * ms + alpha * (xf * xf);
        }

        self.ms_energy = if ms.is_finite() { ms } else { 0.0 };
        let peak_db = linear_to_dbfs(max_abs);
        let dt_sec = (samples.len() as f32) / (sr as f32);

        if peak_db >= self.peak_hold_db {
            self.peak_hold_db = peak_db;
            self.peak_hold_elapsed_sec = 0.0;
        } else {
            self.peak_hold_elapsed_sec += dt_sec;
            if self.peak_hold_elapsed_sec > PEAK_HOLD_SEC {
                let excess_dt = (self.peak_hold_elapsed_sec - PEAK_HOLD_SEC).min(dt_sec);
                self.peak_hold_db =
                    (self.peak_hold_db - PEAK_DECAY_DB_PER_SEC * excess_dt)
                        .max(peak_db)
                        .max(DB_FLOOR);
            }
        }

        let rms_db = ms_to_dbfs(self.ms_energy, false);
        (peak_db, self.peak_hold_db, rms_db)
    }

    #[inline]
    pub fn reset_clip(&mut self) {
        self.clip_latched = false;
    }
}

const SCOPE_HISTORY_LEN: usize = SCOPE_LEN * 2;

/// Zero-allocation circular history buffer with rising-edge zero-crossing trigger.
pub struct ScopeCapture {
    history: [f32; SCOPE_HISTORY_LEN],
    write_pos: usize,
}

impl ScopeCapture {
    pub const fn new() -> Self {
        Self {
            history: [0.0; SCOPE_HISTORY_LEN],
            write_pos: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, sample: f32) {
        self.history[self.write_pos] = if sample.is_finite() { sample } else { 0.0 };
        self.write_pos = (self.write_pos + 1) % SCOPE_HISTORY_LEN;
    }

    /// Scans the oldest `SCOPE_LEN` samples in the `2 * SCOPE_LEN` ring for a rising-edge
    /// crossing `prev < trigger_level && curr >= trigger_level`, guaranteeing `SCOPE_LEN`
    /// post-trigger samples.
    pub fn publish_triggered(
        &self,
        trigger_level: f32,
        auto_mode: bool,
        dst: &[AtomicU32; SCOPE_LEN],
    ) {
        let lvl = if trigger_level.is_finite() {
            trigger_level.clamp(-1.0, 1.0)
        } else {
            0.0
        };

        // Oldest sample in the circular buffer is at `write_pos`.
        let oldest = self.write_pos;
        let mut trigger_offset: Option<usize> = None;

        let mut prev = self.history[oldest];
        for i in 1..SCOPE_LEN {
            let curr = self.history[(oldest + i) % SCOPE_HISTORY_LEN];
            if prev < lvl && curr >= lvl {
                trigger_offset = Some(i);
                break;
            }
            prev = curr;
        }

        let start_offset = match trigger_offset {
            Some(off) => off,
            None if auto_mode => SCOPE_LEN, // Latest SCOPE_LEN samples
            None => return,                 // Normal mode: hold last triggered trace
        };

        for i in 0..SCOPE_LEN {
            let s = self.history[(oldest + start_offset + i) % SCOPE_HISTORY_LEN];
            dst[i].store(s.to_bits(), Ordering::Relaxed);
        }
    }
}

/// Complete real-time DSP metering + oscilloscope engine for `usb-daemon`.
/// Pre-allocated once before entering the audio loop.
pub struct DspEngine {
    in_meters: [ChannelMeter; NUM_IN_CHANNELS],
    out_meters: [ChannelMeter; NUM_OUT_CHANNELS],
    scope: ScopeCapture,
    scratch: [f32; shared_ipc::MAX_BUFFER_SIZE],
    scope_samples_since_pub: u32,
}

impl DspEngine {
    pub const fn new() -> Self {
        Self {
            in_meters: [ChannelMeter::new(); NUM_IN_CHANNELS],
            out_meters: [ChannelMeter::new(); NUM_OUT_CHANNELS],
            scope: ScopeCapture::new(),
            scratch: [0.0; shared_ipc::MAX_BUFFER_SIZE],
            scope_samples_since_pub: 0,
        }
    }

    /// Processes one audio block of `in_frames` and `out_frames`, publishing
    /// Peak, Peak Hold, 300 ms RMS, Clip, and Triggered Oscilloscope to `SharedHeader`.
    pub fn process_and_publish(
        &mut self,
        in_frames: &[[i32; NUM_IN_CHANNELS]],
        out_frames: &[[i32; NUM_OUT_CHANNELS]],
        sample_rate: u32,
        header: &SharedHeader,
    ) {
        let count = in_frames.len().min(self.scratch.len());
        let scope_ch = header.scope_channel.load(Ordering::Relaxed) as usize;

        for ch in 0..NUM_IN_CHANNELS {
            for (i, frame) in in_frames[..count].iter().enumerate() {
                let norm = normalize_i32(frame[ch]);
                self.scratch[i] = norm;
                if scope_ch == ch {
                    self.scope.push(norm);
                }
            }
            // Sync clip reset if UI cleared `in_clip_latched`
            if !header.in_clip_latched[ch].load(Ordering::Relaxed) {
                self.in_meters[ch].reset_clip();
            }
            let (peak, hold, rms) =
                self.in_meters[ch].process_f32_block(&self.scratch[..count], sample_rate);
            header.in_peak_db_bits[ch].store(peak.to_bits(), Ordering::Relaxed);
            header.in_peak_hold_db_bits[ch].store(hold.to_bits(), Ordering::Relaxed);
            header.in_rms_db_bits[ch].store(rms.to_bits(), Ordering::Relaxed);
            if self.in_meters[ch].clip_latched {
                header.in_clip_latched[ch].store(true, Ordering::Relaxed);
            }
        }

        let out_count = out_frames.len().min(self.scratch.len());
        for ch in 0..NUM_OUT_CHANNELS {
            for (i, frame) in out_frames[..out_count].iter().enumerate() {
                let norm = normalize_i32(frame[ch]);
                self.scratch[i] = norm;
                if scope_ch == NUM_IN_CHANNELS + ch {
                    self.scope.push(norm);
                }
            }
            if !header.out_clip_latched[ch].load(Ordering::Relaxed) {
                self.out_meters[ch].reset_clip();
            }
            let (peak, hold, rms) =
                self.out_meters[ch].process_f32_block(&self.scratch[..out_count], sample_rate);
            header.out_peak_db_bits[ch].store(peak.to_bits(), Ordering::Relaxed);
            header.out_peak_hold_db_bits[ch].store(hold.to_bits(), Ordering::Relaxed);
            header.out_rms_db_bits[ch].store(rms.to_bits(), Ordering::Relaxed);
            if self.out_meters[ch].clip_latched {
                header.out_clip_latched[ch].store(true, Ordering::Relaxed);
            }
        }
        if scope_ch == NUM_IN_CHANNELS + NUM_OUT_CHANNELS {
            for frame in &out_frames[..out_count] {
                let sum = 0.5 * (normalize_i32(frame[0]) + normalize_i32(frame[1]));
                self.scope.push(sum);
            }
        }

        self.scope_samples_since_pub = self.scope_samples_since_pub.saturating_add(count as u32);
        let pub_interval = (sample_rate / 30).max(1);
        if self.scope_samples_since_pub >= pub_interval {
            self.scope_samples_since_pub = 0;
            let trig_lvl = f32::from_bits(header.scope_trigger_level_bits.load(Ordering::Relaxed));
            let auto_mode = header.scope_auto_trigger.load(Ordering::Relaxed);
            self.scope
                .publish_triggered(trig_lvl, auto_mode, &header.scope_samples_bits);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_scale_sine_peak_and_rms_accuracy() {
        let sr = 48_000u32;
        let freq = 1_000.0f64;
        let mut meter = ChannelMeter::new();

        // Feed 3.0 seconds of full-scale 1.0 sine wave so the 300ms RMS integrator settles (>10 tau).
        let total_samples = (sr * 3) as usize;
        let mut block = [0.0f32; 256];
        let mut peak_db = DB_FLOOR;
        let mut rms_db = DB_FLOOR;

        let mut idx = 0usize;
        while idx < total_samples {
            let len = block.len().min(total_samples - idx);
            for i in 0..len {
                let phase = 2.0 * std::f64::consts::PI * freq * ((idx + i) as f64) / (sr as f64);
                block[i] = phase.sin() as f32;
            }
            let (p, _h, r) = meter.process_f32_block(&block[..len], sr);
            peak_db = p;
            rms_db = r;
            idx += len;
        }

        // Sample Peak = 0.0 dBFS (±0.01 dB)
        assert!(
            (peak_db - 0.0).abs() <= 0.01,
            "Expected peak ~0.0 dBFS, got {peak_db}"
        );
        // Raw RMS = -3.01 dBFS (±0.05 dB)
        assert!(
            (rms_db - (-3.0103)).abs() <= 0.05,
            "Expected raw RMS ~-3.01 dBFS, got {rms_db}"
        );
        // AES17 RMS = 0.0 dBFS (±0.05 dB)
        let aes17_rms = rms_db + AES17_OFFSET_DB;
        assert!(
            (aes17_rms - 0.0).abs() <= 0.05,
            "Expected AES17 RMS ~0.0 dBFS, got {aes17_rms}"
        );
    }

    #[test]
    fn silence_maps_to_floor_without_nan() {
        let mut meter = ChannelMeter::new();
        let silence = [0.0f32; 512];
        let (peak, hold, rms) = meter.process_f32_block(&silence, 48_000);
        assert_eq!(peak, DB_FLOOR);
        assert_eq!(hold, DB_FLOOR);
        assert_eq!(rms, DB_FLOOR);
        assert!(!meter.clip_latched);
        assert!(peak.is_finite() && hold.is_finite() && rms.is_finite());

        // Also test exact i32 normalization divisor (i32::MIN -> -1.0 exact)
        assert_eq!(normalize_i32(i32::MIN), -1.0);
        assert_eq!(normalize_i32(0), 0.0);
    }

    #[test]
    fn clip_latches_at_full_scale_and_peak_hold_decays() {
        let mut meter = ChannelMeter::new();
        let hot = [0.5f32, -1.0f32, 0.25f32];
        let (peak, hold, _) = meter.process_f32_block(&hot, 48_000);
        assert!((peak - 0.0).abs() < 1e-4);
        assert!((hold - 0.0).abs() < 1e-4);
        assert!(meter.clip_latched);

        // Feed 1.5s of silence (hold should remain 0.0 dB), then 0.5s more (decay ~10 dB at 20 dB/s)
        let silence = [0.0f32; 4800]; // 0.1s at 48kHz
        for _ in 0..15 {
            meter.process_f32_block(&silence, 48_000);
        }
        let (_, hold_after_1500ms, _) = meter.process_f32_block(&[0.0f32; 1], 48_000);
        assert!((hold_after_1500ms - 0.0).abs() < 0.01);

        for _ in 0..5 {
            meter.process_f32_block(&silence, 48_000);
        }
        let (_, hold_after_2000ms, _) = meter.process_f32_block(&[0.0f32; 1], 48_000);
        assert!(
            (hold_after_2000ms - (-10.0)).abs() < 0.5,
            "Expected ~-10 dB after 0.5s decay, got {hold_after_2000ms}"
        );

        // Clip stays latched until explicitly reset
        assert!(meter.clip_latched);
        meter.reset_clip();
        assert!(!meter.clip_latched);
    }

    #[test]
    fn scope_rising_edge_trigger_locks_sine() {
        let mut scope = ScopeCapture::new();
        let sr = 48_000.0f32;
        for i in 0..1024 {
            let s = (2.0 * std::f32::consts::PI * 1000.0 * (i as f32) / sr).sin();
            scope.push(s);
        }
        let out: [AtomicU32; SCOPE_LEN] = std::array::from_fn(|_| AtomicU32::new(0));
        scope.publish_triggered(0.0, false, &out);

        let first = f32::from_bits(out[0].load(Ordering::Relaxed));
        let second = f32::from_bits(out[1].load(Ordering::Relaxed));
        assert!(first >= 0.0 && first < 0.2, "Expected rising edge near 0.0, got {first}");
        assert!(second > first, "Expected positive slope at trigger");
    }
}
