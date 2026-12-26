use std::ffi::{c_char, c_void};
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;

use shared_ipc::rt::{MmcssGuard, qpc_now_ns};
use shared_ipc::{
    DEFAULT_BUFFER_SIZE, MAX_BUFFER_SIZE, NUM_IN_CHANNELS, NUM_OUT_CHANNELS, NamedEvent,
    SUPPORTED_BUFFER_SIZES, SUPPORTED_SAMPLE_RATES, SharedMemoryRegion, WaitOutcome,
};
use windows::core::{GUID, HRESULT};
use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_NOINTERFACE, E_POINTER, S_OK};
use windows::Win32::System::Com::IClassFactory;
use windows::core::Interface;

use crate::asio_types::*;
use crate::registry::{CLSID_44VSL_ASIO, DRIVER_NAME};

const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_C000_000000000046);

static ASIO_VTBL: IASIOVtbl = IASIOVtbl {
    QueryInterface: asio_query_interface,
    AddRef: asio_add_ref,
    Release: asio_release,
    init: asio_init,
    getDriverName: asio_get_driver_name,
    getDriverVersion: asio_get_driver_version,
    getErrorMessage: asio_get_error_message,
    start: asio_start,
    stop: asio_stop,
    getChannels: asio_get_channels,
    getLatencies: asio_get_latencies,
    getBufferSize: asio_get_buffer_size,
    canSampleRate: asio_can_sample_rate,
    getSampleRate: asio_get_sample_rate,
    setSampleRate: asio_set_sample_rate,
    getClockSources: asio_get_clock_sources,
    setClockSource: asio_set_clock_source,
    getSamplePosition: asio_get_sample_position,
    getChannelInfo: asio_get_channel_info,
    createBuffers: asio_create_buffers,
    disposeBuffers: asio_dispose_buffers,
    controlPanel: asio_control_panel,
    future: asio_future,
    outputReady: asio_output_ready,
};

static CLASS_FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    QueryInterface: cf_query_interface,
    AddRef: cf_add_ref,
    Release: cf_release,
    CreateInstance: cf_create_instance,
    LockServer: cf_lock_server,
};

/// Pre-allocated double-buffered planar audio pages (zero allocation in hot path).
struct PreallocatedBuffers {
    in_pages: [[[i32; MAX_BUFFER_SIZE]; NUM_IN_CHANNELS]; 2],
    out_pages: [[[i32; MAX_BUFFER_SIZE]; NUM_OUT_CHANNELS]; 2],
}

impl PreallocatedBuffers {
    fn new_boxed() -> Box<Self> {
        // Allocate directly zeroed on heap once during `createBuffers` (never in `start` or callback).
        Box::new(Self {
            in_pages: [[[0; MAX_BUFFER_SIZE]; NUM_IN_CHANNELS]; 2],
            out_pages: [[[0; MAX_BUFFER_SIZE]; NUM_OUT_CHANNELS]; 2],
        })
    }
}

#[repr(C)]
pub struct AsioDriverObject {
    vptr: *const IASIOVtbl,
    ref_count: AtomicU32,
    shm: Option<Arc<SharedMemoryRegion>>,
    evt: Option<Arc<NamedEvent>>,
    buffers: Option<Box<PreallocatedBuffers>>,
    callbacks: Option<ASIOCallbacks>,
    active_buffer_size: usize,
    active_in_mask: [bool; NUM_IN_CHANNELS],
    active_out_mask: [bool; NUM_OUT_CHANNELS],
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    last_error: [u8; 124],
    supports_time_info: bool,
}

impl AsioDriverObject {
    pub fn new_raw() -> *mut Self {
        let obj = Box::new(Self {
            vptr: &ASIO_VTBL,
            ref_count: AtomicU32::new(1),
            shm: None,
            evt: None,
            buffers: None,
            callbacks: None,
            active_buffer_size: DEFAULT_BUFFER_SIZE as usize,
            active_in_mask: [false; NUM_IN_CHANNELS],
            active_out_mask: [false; NUM_OUT_CHANNELS],
            running: Arc::new(AtomicBool::new(false)),
            worker: None,
            last_error: [0; 124],
            supports_time_info: false,
        });
        Box::into_raw(obj)
    }

    fn set_error(&mut self, msg: &str) {
        self.last_error.fill(0);
        let bytes = msg.as_bytes();
        let len = bytes.len().min(self.last_error.len() - 1);
        self.last_error[..len].copy_from_slice(&bytes[..len]);
    }
}

#[repr(C)]
pub struct ClassFactoryObject {
    vptr: *const IClassFactoryVtbl,
    ref_count: AtomicU32,
}

impl ClassFactoryObject {
    pub fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            vptr: &CLASS_FACTORY_VTBL,
            ref_count: AtomicU32::new(1),
        }))
    }
}

#[inline]
fn guard_asio<F: FnOnce() -> ASIOError>(f: F) -> ASIOError {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(ASE_HW_MALFUNCTION)
}

#[inline]
fn guard_hresult<F: FnOnce() -> HRESULT>(f: F) -> HRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or(windows::Win32::Foundation::E_FAIL)
}

// --- IClassFactory methods ---

unsafe extern "system" fn cf_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    guard_hresult(|| {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        let iid = *riid;
        if iid == IID_IUNKNOWN || iid == IClassFactory::IID {
            *ppv = this;
            cf_add_ref(this);
            S_OK
        } else {
            *ppv = null_mut();
            E_NOINTERFACE
        }
    })
}

unsafe extern "system" fn cf_add_ref(this: *mut c_void) -> u32 {
    let obj = &*(this as *const ClassFactoryObject);
    obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn cf_release(this: *mut c_void) -> u32 {
    let obj = &*(this as *const ClassFactoryObject);
    let prev = obj.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut ClassFactoryObject));
    }
    prev - 1
}

unsafe extern "system" fn cf_create_instance(
    _this: *mut c_void,
    p_unk_outer: *mut c_void,
    riid: *const GUID,
    ppv_object: *mut *mut c_void,
) -> HRESULT {
    guard_hresult(|| {
        if ppv_object.is_null() || riid.is_null() {
            return E_POINTER;
        }
        *ppv_object = null_mut();
        if !p_unk_outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }

        let iid = *riid;
        if iid == IID_IUNKNOWN || iid == CLSID_44VSL_ASIO {
            let drv = AsioDriverObject::new_raw();
            *ppv_object = drv as *mut c_void;
            S_OK
        } else {
            E_NOINTERFACE
        }
    })
}

unsafe extern "system" fn cf_lock_server(_this: *mut c_void, _f_lock: i32) -> HRESULT {
    S_OK
}

// --- IUnknown for AsioDriverObject ---

unsafe extern "system" fn asio_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    guard_hresult(|| {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        let iid = *riid;
        if iid == IID_IUNKNOWN || iid == CLSID_44VSL_ASIO {
            *ppv = this;
            asio_add_ref(this);
            S_OK
        } else {
            *ppv = null_mut();
            E_NOINTERFACE
        }
    })
}

unsafe extern "system" fn asio_add_ref(this: *mut c_void) -> u32 {
    let obj = &*(this as *const AsioDriverObject);
    obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn asio_release(this: *mut c_void) -> u32 {
    let obj = &mut *(this as *mut AsioDriverObject);
    let prev = obj.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let _ = asio_stop(this);
        let _ = asio_dispose_buffers(this);
        drop(Box::from_raw(this as *mut AsioDriverObject));
    }
    prev - 1
}

// --- IASIO methods ---

unsafe extern "system" fn asio_init(this: *mut c_void, _sys_handle: *mut c_void) -> ASIOBool {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let drv = &mut *(this as *mut AsioDriverObject);
        if SharedMemoryRegion::open().is_err() {
            // Auto-launch 44vsl_daemon.exe silently if located next to 44vsl_asio.dll
            try_launch_sibling_daemon();
            for _ in 0..10 {
                if SharedMemoryRegion::open().is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        match SharedMemoryRegion::open() {
            Ok(shm) => {
                drv.shm = Some(Arc::new(shm));
            }
            Err(e) => {
                drv.set_error(&format!("44vsl_daemon not running (SHM): {e}"));
                return ASIO_FALSE;
            }
        }
        match NamedEvent::open_buffer_switch() {
            Ok(evt) => {
                drv.evt = Some(Arc::new(evt));
            }
            Err(e) => {
                drv.set_error(&format!("44vsl_daemon event missing: {e}"));
                return ASIO_FALSE;
            }
        }
        ASIO_TRUE
    }));
    res.unwrap_or(ASIO_FALSE)
}

unsafe extern "system" fn asio_get_driver_name(_this: *mut c_void, name: *mut c_char) {
    if name.is_null() {
        return;
    }
    let bytes = DRIVER_NAME.as_bytes();
    let len = bytes.len().min(31);
    copy_nonoverlapping(bytes.as_ptr() as *const c_char, name, len);
    *name.add(len) = 0;
}

unsafe extern "system" fn asio_get_driver_version(_this: *mut c_void) -> i32 {
    1
}

unsafe extern "system" fn asio_get_error_message(this: *mut c_void, string: *mut c_char) {
    if string.is_null() {
        return;
    }
    let drv = &*(this as *const AsioDriverObject);
    copy_nonoverlapping(drv.last_error.as_ptr() as *const c_char, string, 124);
}

unsafe extern "system" fn asio_start(this: *mut c_void) -> ASIOError {
    guard_asio(|| {
        let drv = &mut *(this as *mut AsioDriverObject);
        if drv.worker.is_some() {
            if drv.running.load(Ordering::Acquire) {
                return ASE_OK;
            }
            if let Some(handle) = drv.worker.take() {
                let _ = handle.join();
            }
        }
        let (Some(shm), Some(evt), Some(buffers), Some(callbacks)) = (
            drv.shm.clone(),
            drv.evt.clone(),
            drv.buffers.as_mut(),
            drv.callbacks,
        ) else {
            drv.set_error("ASIOCreateBuffers must be called before ASIOStart");
            return ASE_INVALID_MODE;
        };

        let block_size = drv.active_buffer_size;
        let active_sr = shm.region().header.sample_rate.load(Ordering::Acquire);
        let supports_time_info = drv.supports_time_info;
        for page in &mut buffers.out_pages {
            for ch in page {
                ch.fill(0);
            }
        }
        let bufs_ptr = (&mut **buffers) as *mut PreallocatedBuffers as usize;

        // Pre-roll 1 silent block into out_ring so the first Isoch tick never underruns.
        let silent = [0i32; MAX_BUFFER_SIZE];
        let _ = shm.region().out_ring.push_planar(
            [
                &silent[..block_size],
                &silent[..block_size],
                &silent[..block_size],
                &silent[..block_size],
            ],
            block_size,
        );
        shm.region().header.stream_active.store(true, Ordering::Release);
        drv.running.store(true, Ordering::Release);
        let running = drv.running.clone();

        let shm_thread = shm.clone();
        let handle = std::thread::Builder::new()
            .name("44vsl-asio-rt".to_string())
            .spawn(move || {
                let _mmcss = MmcssGuard::enter_pro_audio().ok();
                let bufs = &mut *(bufs_ptr as *mut PreallocatedBuffers);
                let region = shm_thread.region();
                let mut db_idx = 0usize;
                let mut sample_pos: u64 = 0;

                // --- REAL-TIME CALLBACK LOOP: ZERO ALLOCATIONS, ZERO LOCKS ---
                while running.load(Ordering::Relaxed) {
                    // If UI changed sample rate or buffer size, ask DAW to reset cleanly
                    // from a helper thread so synchronous ASIOStop() cannot self-join deadlock.
                    let cur_sr = region.header.sample_rate.load(Ordering::Relaxed);
                    let cur_bs = region.header.buffer_size.load(Ordering::Relaxed) as usize;
                    if cur_sr != active_sr || cur_bs != block_size {
                        running.store(false, Ordering::Release);
                        if let Some(msg_cb) = callbacks.asioMessage {
                            std::thread::spawn(move || {
                                msg_cb(K_ASIO_RESET_REQUEST, 0, null_mut(), null_mut());
                            });
                        }
                        break;
                    }
                    match evt.wait(50) {
                        Ok(WaitOutcome::Signaled) => {
                            if !running.load(Ordering::Relaxed) {
                                break;
                            }
                            let [in0, in1, in2, in3] = &mut bufs.in_pages[db_idx];
                            // If events coalesced and > 2 blocks accumulated, drain excess to stay low-latency.
                            while region.in_ring.available_read() > block_size * 2 {
                                let _ = region.in_ring.pop_planar(
                                    [
                                        &mut in0[..block_size],
                                        &mut in1[..block_size],
                                        &mut in2[..block_size],
                                        &mut in3[..block_size],
                                    ],
                                    block_size,
                                );
                            }
                            let popped = region.in_ring.pop_planar(
                                [
                                    &mut in0[..block_size],
                                    &mut in1[..block_size],
                                    &mut in2[..block_size],
                                    &mut in3[..block_size],
                                ],
                                block_size,
                            );
                            if popped < block_size {
                                in0[popped..block_size].fill(0);
                                in1[popped..block_size].fill(0);
                                in2[popped..block_size].fill(0);
                                in3[popped..block_size].fill(0);
                            }

                            if supports_time_info {
                                if let Some(cb) = callbacks.bufferSwitchTimeInfo {
                                    let sr = region.header.sample_rate.load(Ordering::Relaxed) as f64;
                                    let mut time = ASIOTime {
                                        reserved: [0; 4],
                                        timeInfo: ASIOTimeInfo {
                                            speed: 1.0,
                                            systemTime: ASIO64bit::from_u64(qpc_now_ns()),
                                            samplePosition: ASIO64bit::from_u64(sample_pos),
                                            sampleRate: sr,
                                            flags: K_SYSTEM_TIME_VALID
                                                | K_SAMPLE_POSITION_VALID
                                                | K_SAMPLE_RATE_VALID
                                                | K_SPEED_VALID,
                                            reserved: [0; 12],
                                        },
                                        timeCode: ASIOTimeCode {
                                            speed: 1.0,
                                            timeCodeSamples: ASIO64bit::from_u64(sample_pos),
                                            flags: 0,
                                            future: [0; 64],
                                        },
                                    };
                                    cb(&mut time, db_idx as i32, ASIO_TRUE);
                                }
                            } else if let Some(cb) = callbacks.bufferSwitch {
                                cb(db_idx as i32, ASIO_TRUE);
                            }

                            let [out0, out1, out2, out3] = &bufs.out_pages[db_idx];
                            let _ = region.out_ring.push_planar(
                                [
                                    &out0[..block_size],
                                    &out1[..block_size],
                                    &out2[..block_size],
                                    &out3[..block_size],
                                ],
                                block_size,
                            );

                            sample_pos += block_size as u64;
                            db_idx ^= 1;
                        }
                        Ok(WaitOutcome::Timeout) => continue,
                        Err(_) => break,
                    }
                }
            });

        match handle {
            Ok(h) => {
                drv.worker = Some(h);
                ASE_OK
            }
            Err(_) => {
                shm.region().header.stream_active.store(false, Ordering::Release);
                drv.running.store(false, Ordering::Release);
                drv.set_error("Failed to spawn ASIO real-time thread");
                ASE_NO_MEMORY
            }
        }
    })
}

unsafe extern "system" fn asio_stop(this: *mut c_void) -> ASIOError {
    guard_asio(|| {
        let drv = &mut *(this as *mut AsioDriverObject);
        drv.running.store(false, Ordering::Release);
        if let Some(shm) = &drv.shm {
            shm.region().header.stream_active.store(false, Ordering::Release);
        }
        if let Some(evt) = &drv.evt {
            let _ = evt.signal();
        }
        if let Some(handle) = drv.worker.take() {
            let _ = handle.join();
        }
        ASE_OK
    })
}

unsafe extern "system" fn asio_get_channels(
    _this: *mut c_void,
    num_input_channels: *mut i32,
    num_output_channels: *mut i32,
) -> ASIOError {
    guard_asio(|| {
        if num_input_channels.is_null() || num_output_channels.is_null() {
            return ASE_INVALID_PARAMETER;
        }
        *num_input_channels = NUM_IN_CHANNELS as i32;
        *num_output_channels = NUM_OUT_CHANNELS as i32;
        ASE_OK
    })
}

unsafe extern "system" fn asio_get_latencies(
    this: *mut c_void,
    input_latency: *mut i32,
    output_latency: *mut i32,
) -> ASIOError {
    guard_asio(|| {
        if input_latency.is_null() || output_latency.is_null() {
            return ASE_INVALID_PARAMETER;
        }
        let drv = &*(this as *const AsioDriverObject);
        let bsize = drv.active_buffer_size as i32;
        *input_latency = bsize;
        *output_latency = bsize * 2;
        ASE_OK
    })
}

unsafe extern "system" fn asio_get_buffer_size(
    this: *mut c_void,
    min_size: *mut i32,
    max_size: *mut i32,
    preferred_size: *mut i32,
    granularity: *mut i32,
) -> ASIOError {
    guard_asio(|| {
        if min_size.is_null() || max_size.is_null() || preferred_size.is_null() || granularity.is_null() {
            return ASE_INVALID_PARAMETER;
        }
        let drv = &*(this as *const AsioDriverObject);
        let preferred = drv
            .shm
            .as_ref()
            .map(|s| s.region().header.buffer_size.load(Ordering::Relaxed) as i32)
            .unwrap_or(DEFAULT_BUFFER_SIZE as i32);

        *min_size = SUPPORTED_BUFFER_SIZES[0] as i32;
        *max_size = *SUPPORTED_BUFFER_SIZES.last().unwrap() as i32;
        *preferred_size = preferred;
        *granularity = -1; // Power-of-two buffer sizes
        ASE_OK
    })
}

unsafe extern "system" fn asio_can_sample_rate(_this: *mut c_void, sample_rate: f64) -> ASIOError {
    guard_asio(|| {
        let sr = sample_rate.round() as u32;
        if SUPPORTED_SAMPLE_RATES.contains(&sr) {
            ASE_OK
        } else {
            ASE_NO_CLOCK
        }
    })
}

unsafe extern "system" fn asio_get_sample_rate(
    this: *mut c_void,
    sample_rate: *mut f64,
) -> ASIOError {
    guard_asio(|| {
        if sample_rate.is_null() {
            return ASE_INVALID_PARAMETER;
        }
        let drv = &*(this as *const AsioDriverObject);
        let Some(shm) = &drv.shm else {
            return ASE_NOT_PRESENT;
        };
        *sample_rate = shm.region().header.sample_rate.load(Ordering::Acquire) as f64;
        ASE_OK
    })
}

unsafe extern "system" fn asio_set_sample_rate(this: *mut c_void, sample_rate: f64) -> ASIOError {
    guard_asio(|| {
        let sr = sample_rate.round() as u32;
        if !SUPPORTED_SAMPLE_RATES.contains(&sr) {
            return ASE_NO_CLOCK;
        }
        let drv = &*(this as *const AsioDriverObject);
        if let Some(shm) = &drv.shm {
            shm.region().header.sample_rate.store(sr, Ordering::Release);
            if let Some(cbs) = drv.callbacks {
                if let Some(cb) = cbs.sampleRateDidChange {
                    cb(sr as f64);
                }
            }
            ASE_OK
        } else {
            ASE_NOT_PRESENT
        }
    })
}

unsafe extern "system" fn asio_get_clock_sources(
    _this: *mut c_void,
    clocks: *mut ASIOClockSource,
    num_sources: *mut i32,
) -> ASIOError {
    guard_asio(|| {
        if num_sources.is_null() || clocks.is_null() {
            return ASE_INVALID_PARAMETER;
        }
        if *num_sources < 1 {
            *num_sources = 1;
            return ASE_OK;
        }
        let mut src = ASIOClockSource {
            index: 0,
            associatedChannel: -1,
            associatedGroup: -1,
            isCurrentSource: ASIO_TRUE,
            name: [0; 32],
        };
        let label = b"44VSL Internal USB Clock";
        let len = label.len().min(31);
        copy_nonoverlapping(label.as_ptr() as *const c_char, src.name.as_mut_ptr(), len);
        *clocks = src;
        *num_sources = 1;
        ASE_OK
    })
}

unsafe extern "system" fn asio_set_clock_source(_this: *mut c_void, reference: i32) -> ASIOError {
    if reference == 0 { ASE_OK } else { ASE_INVALID_PARAMETER }
}

unsafe extern "system" fn asio_get_sample_position(
    this: *mut c_void,
    s_pos: *mut ASIOSamples,
    t_stamp: *mut ASIOTimeStamp,
) -> ASIOError {
    guard_asio(|| {
        if s_pos.is_null() || t_stamp.is_null() {
            return ASE_INVALID_PARAMETER;
        }
        let drv = &*(this as *const AsioDriverObject);
        let Some(shm) = &drv.shm else {
            return ASE_NOT_PRESENT;
        };
        let seq = shm.region().header.sequence_number.load(Ordering::Acquire);
        let ts = shm.region().header.timestamp_ns.load(Ordering::Acquire);
        *s_pos = ASIO64bit::from_u64(seq * (drv.active_buffer_size as u64));
        *t_stamp = ASIO64bit::from_u64(ts);
        ASE_OK
    })
}

unsafe extern "system" fn asio_get_channel_info(
    this: *mut c_void,
    info: *mut ASIOChannelInfo,
) -> ASIOError {
    guard_asio(|| {
        if info.is_null() {
            return ASE_INVALID_PARAMETER;
        }
        let drv = &*(this as *const AsioDriverObject);
        let ch = &mut *info;
        let idx = ch.channel as usize;
        if ch.isInput == ASIO_TRUE {
            if idx >= NUM_IN_CHANNELS {
                return ASE_INVALID_PARAMETER;
            }
            ch.isActive = ASIOBool::from(drv.active_in_mask[idx]);
            let label = format!("44VSL In {}", idx + 1);
            copy_c_str(&label, &mut ch.name);
        } else {
            if idx >= NUM_OUT_CHANNELS {
                return ASE_INVALID_PARAMETER;
            }
            ch.isActive = ASIOBool::from(drv.active_out_mask[idx]);
            let label = format!("44VSL Out {}", idx + 1);
            copy_c_str(&label, &mut ch.name);
        }
        ch.channelGroup = 0;
        ch.type_ = ASIOST_INT32_LSB;
        ASE_OK
    })
}

unsafe extern "system" fn asio_create_buffers(
    this: *mut c_void,
    buffer_infos: *mut ASIOBufferInfo,
    num_channels: i32,
    buffer_size: i32,
    callbacks: *const ASIOCallbacks,
) -> ASIOError {
    guard_asio(|| {
        if buffer_infos.is_null() || callbacks.is_null() || num_channels <= 0 {
            return ASE_INVALID_PARAMETER;
        }
        let bsize = buffer_size as u32;
        if !SUPPORTED_BUFFER_SIZES.contains(&bsize) {
            return ASE_INVALID_PARAMETER;
        }

        let drv = &mut *(this as *mut AsioDriverObject);
        let _ = asio_dispose_buffers(this);

        let Some(shm) = &drv.shm else {
            return ASE_NOT_PRESENT;
        };
        shm.region().header.buffer_size.store(bsize, Ordering::Release);
        drv.active_buffer_size = bsize as usize;

        let infos = std::slice::from_raw_parts_mut(buffer_infos, num_channels as usize);
        for info in infos.iter() {
            let ch = info.channelNum as usize;
            if info.isInput == ASIO_TRUE {
                if ch >= NUM_IN_CHANNELS {
                    return ASE_INVALID_PARAMETER;
                }
            } else if ch >= NUM_OUT_CHANNELS {
                return ASE_INVALID_PARAMETER;
            }
        }

        let mut bufs = PreallocatedBuffers::new_boxed();
        drv.active_in_mask = [false; NUM_IN_CHANNELS];
        drv.active_out_mask = [false; NUM_OUT_CHANNELS];

        for info in infos {
            let ch = info.channelNum as usize;
            if info.isInput == ASIO_TRUE {
                drv.active_in_mask[ch] = true;
                info.buffers[0] = bufs.in_pages[0][ch].as_mut_ptr() as *mut c_void;
                info.buffers[1] = bufs.in_pages[1][ch].as_mut_ptr() as *mut c_void;
            } else {
                drv.active_out_mask[ch] = true;
                info.buffers[0] = bufs.out_pages[0][ch].as_mut_ptr() as *mut c_void;
                info.buffers[1] = bufs.out_pages[1][ch].as_mut_ptr() as *mut c_void;
            }
        }

        let cbs = *callbacks;
        drv.supports_time_info = if let Some(msg_cb) = cbs.asioMessage {
            msg_cb(K_ASIO_SELECTOR_SUPPORTED, K_ASIO_SUPPORTS_TIME_INFO, null_mut(), null_mut())
                == 1
                && cbs.bufferSwitchTimeInfo.is_some()
        } else {
            false
        };

        drv.callbacks = Some(cbs);
        drv.buffers = Some(bufs);
        ASE_OK
    })
}

unsafe extern "system" fn asio_dispose_buffers(this: *mut c_void) -> ASIOError {
    guard_asio(|| {
        let _ = asio_stop(this);
        let drv = &mut *(this as *mut AsioDriverObject);
        drv.buffers = None;
        drv.callbacks = None;
        drv.active_in_mask = [false; NUM_IN_CHANNELS];
        drv.active_out_mask = [false; NUM_OUT_CHANNELS];
        ASE_OK
    })
}

unsafe extern "system" fn asio_control_panel(_this: *mut c_void) -> ASIOError {
    guard_asio(|| {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "http://127.0.0.1:4400"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        ASE_OK
    })
}

fn try_launch_sibling_daemon() {
    use std::os::windows::process::CommandExt;
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut buf = [0u16; 1024];
    let hmod = crate::MODULE_HANDLE.load(Ordering::Acquire);
    if hmod == 0 {
        return;
    }
    let len = unsafe {
        GetModuleFileNameW(
            windows::Win32::Foundation::HMODULE(hmod as *mut c_void),
            &mut buf,
        )
    } as usize;
    if len == 0 || len >= buf.len() {
        return;
    }
    let dll_path = std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    if let Some(dir) = dll_path.parent() {
        let daemon = dir.join("44vsl_daemon.exe");
        if daemon.exists() {
            let _ = std::process::Command::new(daemon)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }
    }
}

unsafe extern "system" fn asio_future(
    _this: *mut c_void,
    _selector: i32,
    _opt: *mut c_void,
) -> ASIOError {
    ASE_INVALID_PARAMETER
}

unsafe extern "system" fn asio_output_ready(_this: *mut c_void) -> ASIOError {
    ASE_OK
}

fn copy_c_str(s: &str, dst: &mut [c_char; 32]) {
    dst.fill(0);
    let bytes = s.as_bytes();
    let len = bytes.len().min(31);
    for i in 0..len {
        dst[i] = bytes[i] as c_char;
    }
}
