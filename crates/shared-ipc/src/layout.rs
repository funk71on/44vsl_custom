use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64};

use crate::ring_buffer::SpscRingBuffer;

/// PreSonus USB Vendor ID.
pub const VENDOR_ID: u16 = 0x194F;
/// PreSonus AudioBox 44VSL USB Product ID.
pub const PRODUCT_ID: u16 = 0x0102;

/// Number of hardware audio input channels (44VSL: 4-in).
pub const NUM_IN_CHANNELS: usize = 4;
/// Number of hardware audio output channels (44VSL: 4-out).
pub const NUM_OUT_CHANNELS: usize = 4;

/// Supported sample rates in Hz.
pub const SUPPORTED_SAMPLE_RATES: [u32; 4] = [44_100, 48_000, 88_200, 96_000];
/// Supported ASIO buffer sizes in frames (powers of two).
pub const SUPPORTED_BUFFER_SIZES: [u32; 5] = [64, 128, 256, 512, 1024];

pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;
pub const DEFAULT_BUFFER_SIZE: u32 = 256;
pub const MAX_BUFFER_SIZE: usize = 1024;

/// Ring buffer capacity in frames. Must be a power of two >= 2 * MAX_BUFFER_SIZE.
pub const RING_CAPACITY_FRAMES: usize = 8192;

/// Magic number ("44VS") used to validate shared memory initialization.
pub const SHM_MAGIC: u32 = 0x3434_5653;
/// IPC ABI version. Bump whenever `SharedAudioRegion` layout changes.
pub const SHM_VERSION: u32 = 4;

/// Number of samples in the triggered oscilloscope snapshot buffer.
pub const SCOPE_LEN: usize = 512;

/// Windows Local namespace object names (no SeCreateGlobalPrivilege required).
pub const SHM_NAME: &str = "Local\\PreSonus44VSL_AudioSHM_v1";
pub const EVENT_BUFFER_SWITCH_NAME: &str = "Local\\PreSonus44VSL_BufferSwitchEvent_v1";

/// 64-byte cache-line padding wrapper to prevent false sharing across processes.
#[repr(C, align(64))]
pub struct CachePadded<T> {
    pub value: T,
}

impl<T> CachePadded<T> {
    pub const fn new(value: T) -> Self {
        Self { value }
    }
}

/// Shared atomic control and telemetry header mapped at offset 0 of Shared Memory.
#[repr(C)]
pub struct SharedHeader {
    pub magic: u32,
    pub version: u32,
    pub sample_rate: AtomicU32,
    pub buffer_size: AtomicU32,
    pub stream_active: AtomicBool,
    pub daemon_ready: AtomicBool,
    pub _pad0: [u8; 6],
    pub sequence_number: AtomicU64,
    pub timestamp_ns: AtomicU64,
    pub xrun_in_count: AtomicU64,
    pub xrun_out_count: AtomicU64,
    /// Input channel gains in 1/256 dB steps (Q8 fixed-point, matching UAC2).
    pub gain_in_q8: [AtomicI32; NUM_IN_CHANNELS],
    /// Output channel gains in 1/256 dB steps (Q8 fixed-point, matching UAC2).
    pub gain_out_q8: [AtomicI32; NUM_OUT_CHANNELS],
    pub mute_in: [AtomicBool; NUM_IN_CHANNELS],
    pub mute_out: [AtomicBool; NUM_OUT_CHANNELS],
    /// Front-panel Main Out level in 1/256 dB steps (-80.0 to 0.0 dB).
    pub main_gain_q8: AtomicI32,
    /// Front-panel Phones level in 1/256 dB steps.
    pub phones_gain_q8: AtomicI32,
    /// Front-panel Mixer blend (-100 = 100% Inputs, 0 = 50/50, +100 = 100% VSL).
    pub mixer_blend: AtomicI32,
    /// +48V Phantom Power state.
    pub phantom_48v: AtomicBool,
    pub _pad1: [u8; 3],
    /// Live DSP meter readouts (f32::to_bits stored in AtomicU32, in dBFS [-144.0..]).
    pub in_peak_db_bits: [AtomicU32; NUM_IN_CHANNELS],
    pub in_peak_hold_db_bits: [AtomicU32; NUM_IN_CHANNELS],
    pub in_rms_db_bits: [AtomicU32; NUM_IN_CHANNELS],
    pub in_clip_latched: [AtomicBool; NUM_IN_CHANNELS],
    pub out_peak_db_bits: [AtomicU32; NUM_OUT_CHANNELS],
    pub out_peak_hold_db_bits: [AtomicU32; NUM_OUT_CHANNELS],
    pub out_rms_db_bits: [AtomicU32; NUM_OUT_CHANNELS],
    pub out_clip_latched: [AtomicBool; NUM_OUT_CHANNELS],
    /// Triggered oscilloscope configuration & snapshot (`f32::to_bits`).
    pub scope_channel: AtomicU32,
    pub scope_auto_trigger: AtomicBool,
    pub _pad2: [u8; 3],
    pub scope_trigger_level_bits: AtomicU32,
    pub scope_samples_bits: [AtomicU32; SCOPE_LEN],
    /// MIDI IN / OUT monitoring telemetry (updated by low-priority USB-MIDI thread).
    pub midi_in_count: AtomicU64,
    pub midi_out_count: AtomicU64,
    /// Packed `[status, data1, data2, valid_flag]` in little-endian u32.
    pub midi_in_last_msg: AtomicU32,
    pub midi_out_last_msg: AtomicU32,
    pub midi_in_activity_ns: AtomicU64,
    pub midi_out_activity_ns: AtomicU64,
}

impl SharedHeader {
    /// Initializes header fields to safe defaults.
    ///
    /// # Safety
    /// Must only be called once by the process that newly created the shared memory mapping
    /// before signaling readiness to any peer process.
    pub fn init_defaults(&self) {
        use std::sync::atomic::Ordering::Relaxed;

        self.sample_rate.store(DEFAULT_SAMPLE_RATE, Relaxed);
        self.buffer_size.store(DEFAULT_BUFFER_SIZE, Relaxed);
        self.stream_active.store(false, Relaxed);
        self.daemon_ready.store(false, Relaxed);
        self.sequence_number.store(0, Relaxed);
        self.timestamp_ns.store(0, Relaxed);
        self.xrun_in_count.store(0, Relaxed);
        self.xrun_out_count.store(0, Relaxed);

        for g in &self.gain_in_q8 {
            g.store(0, Relaxed);
        }
        for g in &self.gain_out_q8 {
            g.store(0, Relaxed);
        }
        for m in &self.mute_in {
            m.store(false, Relaxed);
        }
        for m in &self.mute_out {
            m.store(false, Relaxed);
        }
        self.main_gain_q8.store(0, Relaxed);
        self.phones_gain_q8.store(0, Relaxed);
        self.mixer_blend.store(0, Relaxed);
        self.phantom_48v.store(false, Relaxed);

        let neg_inf_bits = (-144.0_f32).to_bits();
        for i in 0..NUM_IN_CHANNELS {
            self.in_peak_db_bits[i].store(neg_inf_bits, Relaxed);
            self.in_peak_hold_db_bits[i].store(neg_inf_bits, Relaxed);
            self.in_rms_db_bits[i].store(neg_inf_bits, Relaxed);
            self.in_clip_latched[i].store(false, Relaxed);
        }
        for i in 0..NUM_OUT_CHANNELS {
            self.out_peak_db_bits[i].store(neg_inf_bits, Relaxed);
            self.out_peak_hold_db_bits[i].store(neg_inf_bits, Relaxed);
            self.out_rms_db_bits[i].store(neg_inf_bits, Relaxed);
            self.out_clip_latched[i].store(false, Relaxed);
        }
        self.scope_channel.store(0, Relaxed);
        self.scope_auto_trigger.store(true, Relaxed);
        self.scope_trigger_level_bits.store(0.0_f32.to_bits(), Relaxed);
        for s in &self.scope_samples_bits {
            s.store(0.0_f32.to_bits(), Relaxed);
        }
        self.midi_in_count.store(0, Relaxed);
        self.midi_out_count.store(0, Relaxed);
        self.midi_in_last_msg.store(0, Relaxed);
        self.midi_out_last_msg.store(0, Relaxed);
        self.midi_in_activity_ns.store(0, Relaxed);
        self.midi_out_activity_ns.store(0, Relaxed);
    }
}

/// Complete shared memory layout shared between `44vsl_daemon.exe` and `44vsl_asio.dll`.
#[repr(C)]
pub struct SharedAudioRegion {
    pub header: SharedHeader,
    /// Audio captured from USB Isoch IN (`usb-daemon` produces, `asio-dll` consumes).
    pub in_ring: SpscRingBuffer,
    /// Audio sent to USB Isoch OUT (`asio-dll` produces, `usb-daemon` consumes).
    pub out_ring: SpscRingBuffer,
}
