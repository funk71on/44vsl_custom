#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::ffi::{c_char, c_void};
use windows::core::{GUID, HRESULT};

pub type ASIOBool = i32;
pub const ASIO_FALSE: ASIOBool = 0;
pub const ASIO_TRUE: ASIOBool = 1;

pub type ASIOError = i32;
pub const ASE_OK: ASIOError = 0;
pub const ASE_SUCCESS: ASIOError = 0x3F48_47A0;
pub const ASE_NOT_PRESENT: ASIOError = -1000;
pub const ASE_HW_MALFUNCTION: ASIOError = -999;
pub const ASE_INVALID_PARAMETER: ASIOError = -998;
pub const ASE_INVALID_MODE: ASIOError = -997;
pub const ASE_SP_NOT_ADVANCING: ASIOError = -996;
pub const ASE_NO_CLOCK: ASIOError = -995;
pub const ASE_NO_MEMORY: ASIOError = -994;

pub type ASIOSampleType = i32;
pub const ASIOST_INT32_LSB: ASIOSampleType = 18;

// ASIOMessage selectors
pub const K_ASIO_SELECTOR_SUPPORTED: i32 = 1;
pub const K_ASIO_ENGINE_VERSION: i32 = 2;
pub const K_ASIO_RESET_REQUEST: i32 = 3;
pub const K_ASIO_BUFFER_SIZE_CHANGE: i32 = 4;
pub const K_ASIO_RESYNC_REQUEST: i32 = 5;
pub const K_ASIO_LATENCY_CHANGED: i32 = 6;
pub const K_ASIO_SUPPORTS_TIME_INFO: i32 = 7;
pub const K_ASIO_SUPPORTS_TIME_CODE: i32 = 8;

// ASIOTimeInfo flags
pub const K_SYSTEM_TIME_VALID: u32 = 1;
pub const K_SAMPLE_POSITION_VALID: u32 = 1 << 1;
pub const K_SAMPLE_RATE_VALID: u32 = 1 << 2;
pub const K_SPEED_VALID: u32 = 1 << 3;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ASIO64bit {
    pub hi: u32,
    pub lo: u32,
}

impl ASIO64bit {
    #[inline]
    pub const fn from_u64(v: u64) -> Self {
        Self {
            hi: (v >> 32) as u32,
            lo: (v & 0xFFFF_FFFF) as u32,
        }
    }
}

pub type ASIOSamples = ASIO64bit;
pub type ASIOTimeStamp = ASIO64bit;

#[repr(C)]
pub struct ASIOClockSource {
    pub index: i32,
    pub associatedChannel: i32,
    pub associatedGroup: i32,
    pub isCurrentSource: ASIOBool,
    pub name: [c_char; 32],
}

#[repr(C)]
pub struct ASIOChannelInfo {
    pub channel: i32,
    pub isInput: ASIOBool,
    pub isActive: ASIOBool,
    pub channelGroup: i32,
    pub type_: ASIOSampleType,
    pub name: [c_char; 32],
}

#[repr(C)]
pub struct ASIOBufferInfo {
    pub isInput: ASIOBool,
    pub channelNum: i32,
    pub buffers: [*mut c_void; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ASIOTimeInfo {
    pub speed: f64,
    pub systemTime: ASIOTimeStamp,
    pub samplePosition: ASIOSamples,
    pub sampleRate: f64,
    pub flags: u32,
    pub reserved: [u8; 12],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct ASIOTimeCode {
    pub speed: f64,
    pub timeCodeSamples: ASIOSamples,
    pub flags: u32,
    pub future: [u8; 64],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct ASIOTime {
    pub reserved: [i32; 4],
    pub timeInfo: ASIOTimeInfo,
    pub timeCode: ASIOTimeCode,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ASIOCallbacks {
    pub bufferSwitch: Option<unsafe extern "C" fn(doubleBufferIndex: i32, directProcess: ASIOBool)>,
    pub sampleRateDidChange: Option<unsafe extern "C" fn(sRate: f64)>,
    pub asioMessage: Option<
        unsafe extern "C" fn(
            selector: i32,
            value: i32,
            message: *mut c_void,
            opt: *mut f64,
        ) -> i32,
    >,
    pub bufferSwitchTimeInfo: Option<
        unsafe extern "C" fn(
            params: *mut ASIOTime,
            doubleBufferIndex: i32,
            directProcess: ASIOBool,
        ) -> *mut ASIOTime,
    >,
}

/// Manual C++ `IASIO` vtable matching Steinberg ASIO 2.3 ABI on Windows x64.
#[repr(C)]
pub struct IASIOVtbl {
    // IUnknown
    pub QueryInterface:
        unsafe extern "system" fn(this: *mut c_void, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT,
    pub AddRef: unsafe extern "system" fn(this: *mut c_void) -> u32,
    pub Release: unsafe extern "system" fn(this: *mut c_void) -> u32,

    // IASIO
    pub init: unsafe extern "system" fn(this: *mut c_void, sys_handle: *mut c_void) -> ASIOBool,
    pub getDriverName: unsafe extern "system" fn(this: *mut c_void, name: *mut c_char),
    pub getDriverVersion: unsafe extern "system" fn(this: *mut c_void) -> i32,
    pub getErrorMessage: unsafe extern "system" fn(this: *mut c_void, string: *mut c_char),
    pub start: unsafe extern "system" fn(this: *mut c_void) -> ASIOError,
    pub stop: unsafe extern "system" fn(this: *mut c_void) -> ASIOError,
    pub getChannels: unsafe extern "system" fn(
        this: *mut c_void,
        num_input_channels: *mut i32,
        num_output_channels: *mut i32,
    ) -> ASIOError,
    pub getLatencies: unsafe extern "system" fn(
        this: *mut c_void,
        input_latency: *mut i32,
        output_latency: *mut i32,
    ) -> ASIOError,
    pub getBufferSize: unsafe extern "system" fn(
        this: *mut c_void,
        min_size: *mut i32,
        max_size: *mut i32,
        preferred_size: *mut i32,
        granularity: *mut i32,
    ) -> ASIOError,
    pub canSampleRate: unsafe extern "system" fn(this: *mut c_void, sample_rate: f64) -> ASIOError,
    pub getSampleRate:
        unsafe extern "system" fn(this: *mut c_void, sample_rate: *mut f64) -> ASIOError,
    pub setSampleRate: unsafe extern "system" fn(this: *mut c_void, sample_rate: f64) -> ASIOError,
    pub getClockSources: unsafe extern "system" fn(
        this: *mut c_void,
        clocks: *mut ASIOClockSource,
        num_sources: *mut i32,
    ) -> ASIOError,
    pub setClockSource: unsafe extern "system" fn(this: *mut c_void, reference: i32) -> ASIOError,
    pub getSamplePosition: unsafe extern "system" fn(
        this: *mut c_void,
        s_pos: *mut ASIOSamples,
        t_stamp: *mut ASIOTimeStamp,
    ) -> ASIOError,
    pub getChannelInfo:
        unsafe extern "system" fn(this: *mut c_void, info: *mut ASIOChannelInfo) -> ASIOError,
    pub createBuffers: unsafe extern "system" fn(
        this: *mut c_void,
        buffer_infos: *mut ASIOBufferInfo,
        num_channels: i32,
        buffer_size: i32,
        callbacks: *const ASIOCallbacks,
    ) -> ASIOError,
    pub disposeBuffers: unsafe extern "system" fn(this: *mut c_void) -> ASIOError,
    pub controlPanel: unsafe extern "system" fn(this: *mut c_void) -> ASIOError,
    pub future: unsafe extern "system" fn(
        this: *mut c_void,
        selector: i32,
        opt: *mut c_void,
    ) -> ASIOError,
    pub outputReady: unsafe extern "system" fn(this: *mut c_void) -> ASIOError,
}

/// `IClassFactory` vtable for COM activation (`DllGetClassObject`).
#[repr(C)]
pub struct IClassFactoryVtbl {
    pub QueryInterface:
        unsafe extern "system" fn(this: *mut c_void, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT,
    pub AddRef: unsafe extern "system" fn(this: *mut c_void) -> u32,
    pub Release: unsafe extern "system" fn(this: *mut c_void) -> u32,
    pub CreateInstance: unsafe extern "system" fn(
        this: *mut c_void,
        p_unk_outer: *mut c_void,
        riid: *const GUID,
        ppv_object: *mut *mut c_void,
    ) -> HRESULT,
    pub LockServer: unsafe extern "system" fn(this: *mut c_void, f_lock: i32) -> HRESULT,
}
