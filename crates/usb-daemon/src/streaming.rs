use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use shared_ipc::rt::{MmcssGuard, qpc_now_ns};
use shared_ipc::{
    MAX_BUFFER_SIZE, NUM_IN_CHANNELS, NamedEvent, SharedMemoryRegion,
};
use windows::Win32::Devices::Usb::{
    USBD_ISO_PACKET_DESCRIPTOR, USBD_PIPE_TYPE, WINUSB_PIPE_INFORMATION, WinUsb_AbortPipe,
    WinUsb_GetOverlappedResult, WinUsb_ReadIsochPipeAsap, WinUsb_RegisterIsochBuffer,
    WinUsb_UnregisterIsochBuffer, WinUsb_WriteIsochPipeAsap,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::IO::OVERLAPPED;
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, ResetEvent,
    SetWaitableTimer, TIMER_ALL_ACCESS, WaitForSingleObject,
};

use crate::dsp::DspEngine;
use crate::error::DaemonError;
use crate::uac2;
use crate::winusb_dev::{AssociatedInterface, WinUsbDevice};

/// `UsbdPipeTypeIsochronous` = 1 in Windows USB SDK.
const PIPE_TYPE_ISOCHRONOUS: USBD_PIPE_TYPE = USBD_PIPE_TYPE(1);
const NUM_ISOCH_SLOTS: usize = 2;
const ISOCH_PACKETS_PER_TRANSFER: usize = 8;

/// Discovered Isochronous endpoint info.
struct IsochEndpoint {
    iface: AssociatedInterface,
    pipe: WINUSB_PIPE_INFORMATION,
    bytes_per_sample: usize,
}

/// Pre-allocated, registered WinUSB isochronous transfer slot.
struct IsochSlot {
    iface_handle: windows::Win32::Devices::Usb::WINUSB_INTERFACE_HANDLE,
    pipe_id: u8,
    isoch_handle: *mut c_void,
    buffer: Vec<u8>,
    packets: Vec<USBD_ISO_PACKET_DESCRIPTOR>,
    overlapped: Box<OVERLAPPED>,
    event: HANDLE,
}

impl IsochSlot {
    fn new(
        iface_handle: windows::Win32::Devices::Usb::WINUSB_INTERFACE_HANDLE,
        pipe_id: u8,
        buffer_bytes: usize,
        num_packets: usize,
    ) -> Result<Self, DaemonError> {
        let mut buffer = vec![0u8; buffer_bytes];
        let mut isoch_handle: *mut c_void = null_mut();

        unsafe {
            WinUsb_RegisterIsochBuffer(
                iface_handle,
                pipe_id,
                &mut buffer,
                &mut isoch_handle,
            )?;
        }

        let event = unsafe { CreateEventW(None, true, false, None)? };
        let mut overlapped = Box::new(OVERLAPPED::default());
        overlapped.hEvent = event;

        Ok(Self {
            iface_handle,
            pipe_id,
            isoch_handle,
            buffer,
            packets: vec![USBD_ISO_PACKET_DESCRIPTOR::default(); num_packets],
            overlapped,
            event,
        })
    }

    #[inline]
    fn reset_event(&mut self) {
        unsafe {
            let _ = ResetEvent(self.event);
        }
        self.overlapped.Internal = 0;
        self.overlapped.InternalHigh = 0;
        self.overlapped.Anonymous.Anonymous.Offset = 0;
        self.overlapped.Anonymous.Anonymous.OffsetHigh = 0;
    }

    fn queue_read(&mut self, continue_stream: bool) -> Result<(), DaemonError> {
        self.reset_event();
        let len = self.buffer.len() as u32;
        let res = unsafe {
            WinUsb_ReadIsochPipeAsap(
                self.isoch_handle,
                0,
                len,
                continue_stream,
                &mut self.packets,
                Some(self.overlapped.as_ref()),
            )
        };
        check_async_result(res)
    }

    fn queue_write(&mut self, len_bytes: usize, continue_stream: bool) -> Result<(), DaemonError> {
        self.reset_event();
        let res = unsafe {
            WinUsb_WriteIsochPipeAsap(
                self.isoch_handle,
                0,
                len_bytes as u32,
                continue_stream,
                Some(self.overlapped.as_ref()),
            )
        };
        check_async_result(res)
    }

    #[inline]
    fn wait_complete(&mut self) -> Result<u32, DaemonError> {
        unsafe {
            if WaitForSingleObject(self.event, 100) != WAIT_OBJECT_0 {
                return Err(DaemonError::Win32(windows::core::Error::from_win32()));
            }
            let mut transferred = 0u32;
            WinUsb_GetOverlappedResult(
                self.iface_handle,
                self.overlapped.as_ref(),
                &mut transferred,
                false,
            )?;
            Ok(transferred)
        }
    }
}

impl Drop for IsochSlot {
    fn drop(&mut self) {
        unsafe {
            let _ = WinUsb_AbortPipe(self.iface_handle, self.pipe_id);
            let _ = WaitForSingleObject(self.event, 100);
            let _ = WinUsb_UnregisterIsochBuffer(self.isoch_handle);
            let _ = CloseHandle(self.event);
        }
    }
}

#[inline]
fn check_async_result(res: windows::core::Result<()>) -> Result<(), DaemonError> {
    match res {
        Ok(()) => Ok(()),
        Err(e) => {
            let code = unsafe { GetLastError() };
            if code == ERROR_IO_PENDING {
                Ok(())
            } else {
                Err(DaemonError::Win32(e))
            }
        }
    }
}

/// Scans associated interfaces (0..=3) for Isochronous IN and OUT pipes.
fn discover_isoch_endpoints(
    dev: &WinUsbDevice,
) -> Result<(IsochEndpoint, IsochEndpoint), DaemonError> {
    let mut in_ep: Option<IsochEndpoint> = None;
    let mut out_ep: Option<IsochEndpoint> = None;

    for assoc_idx in 0..4u8 {
        let Ok(iface) = dev.get_associated_interface(assoc_idx) else {
            continue;
        };
        // Alt setting 1 is standard active UAC2 streaming setting.
        if iface.set_alternate_setting(1).is_err() {
            continue;
        }
        let Ok(desc) = iface.query_interface_settings(1) else {
            continue;
        };
        for pipe_idx in 0..desc.bNumEndpoints {
            let Ok(pipe) = iface.query_pipe(1, pipe_idx) else {
                continue;
            };
            if pipe.PipeType != PIPE_TYPE_ISOCHRONOUS {
                continue;
            }
            let is_in = (pipe.PipeId & 0x80) != 0;
            // Infer 3-byte (24-bit packed) vs 4-byte (24-in-32) from MaximumPacketSize.
            let bytes_per_sample = if pipe.MaximumPacketSize >= 16 * 12 { 4 } else { 3 };
            if is_in && in_ep.is_none() {
                in_ep = Some(IsochEndpoint {
                    iface,
                    pipe,
                    bytes_per_sample,
                });
                break;
            } else if !is_in && out_ep.is_none() {
                out_ep = Some(IsochEndpoint {
                    iface,
                    pipe,
                    bytes_per_sample,
                });
                break;
            }
        }
    }

    let in_ep = in_ep.ok_or(DaemonError::PipeNotFound("Isochronous IN"))?;
    let out_ep = out_ep.ok_or(DaemonError::PipeNotFound("Isochronous OUT"))?;
    Ok((in_ep, out_ep))
}

/// Runs the hardware-clocked WinUSB Isochronous IN/OUT loop with MMCSS `"Pro Audio"` priority.
/// Zero heap allocations, zero locks, zero blocking I/O inside the loop.
pub fn run_usb_isoch_loop(
    dev: &WinUsbDevice,
    shm: &SharedMemoryRegion,
    evt: &NamedEvent,
    running: &AtomicBool,
) -> Result<(), DaemonError> {
    let region = shm.region();
    let sample_rate = region.header.sample_rate.load(Ordering::Acquire);
    let _ = uac2::set_sample_rate(dev, uac2::UNIT_CLOCK_SOURCE, sample_rate);

    let (in_ep, out_ep) = discover_isoch_endpoints(dev)?;

    let in_packet_bytes = in_ep.pipe.MaximumPacketSize as usize;
    let out_packet_bytes = out_ep.pipe.MaximumPacketSize as usize;
    let in_xfer_bytes = in_packet_bytes * ISOCH_PACKETS_PER_TRANSFER;
    let out_xfer_bytes = out_packet_bytes * ISOCH_PACKETS_PER_TRANSFER;

    let mut in_slots = Vec::with_capacity(NUM_ISOCH_SLOTS);
    let mut out_slots = Vec::with_capacity(NUM_ISOCH_SLOTS);
    for _ in 0..NUM_ISOCH_SLOTS {
        in_slots.push(IsochSlot::new(
            in_ep.iface.handle(),
            in_ep.pipe.PipeId,
            in_xfer_bytes,
            ISOCH_PACKETS_PER_TRANSFER,
        )?);
        out_slots.push(IsochSlot::new(
            out_ep.iface.handle(),
            out_ep.pipe.PipeId,
            out_xfer_bytes,
            ISOCH_PACKETS_PER_TRANSFER,
        )?);
    }

    // Pre-allocate frame staging buffers and DSP engine before entering real-time loop.
    let mut in_frames = [[0i32; NUM_IN_CHANNELS]; MAX_BUFFER_SIZE * 2];
    let mut out_frames = [[0i32; NUM_IN_CHANNELS]; MAX_BUFFER_SIZE];
    let out_frame_bytes = out_ep.bytes_per_sample * NUM_IN_CHANNELS;
    let out_slot_frames = (out_xfer_bytes / out_frame_bytes).clamp(1, MAX_BUFFER_SIZE);
    let mut dsp = DspEngine::new();

    let _mmcss = MmcssGuard::enter_pro_audio()?;

    // Prime all Isoch IN & OUT slots.
    for (i, slot) in in_slots.iter_mut().enumerate() {
        slot.queue_read(i > 0)?;
    }
    for (i, slot) in out_slots.iter_mut().enumerate() {
        slot.buffer.fill(0);
        slot.queue_write(out_xfer_bytes, i > 0)?;
    }

    region.header.daemon_ready.store(true, Ordering::Release);

    let mut slot_idx = 0usize;
    let mut pending_in_frames = 0usize;
    let mut active_sr = sample_rate;

    // --- HOT PATH: ZERO ALLOCATIONS, ZERO LOCKS, ZERO PRINTLN ---
    while running.load(Ordering::Relaxed) {
        let cur_sr = region.header.sample_rate.load(Ordering::Relaxed);
        if cur_sr != active_sr {
            let _ = uac2::set_sample_rate(dev, uac2::UNIT_CLOCK_SOURCE, cur_sr);
            active_sr = cur_sr;
        }
        let block_frames = (region.header.buffer_size.load(Ordering::Relaxed) as usize)
            .clamp(64, MAX_BUFFER_SIZE);

        let in_slot = &mut in_slots[slot_idx];
        match in_slot.wait_complete() {
            Ok(_) => {
                for pkt in &in_slot.packets {
                    if pkt.Status == 0 && pkt.Length > 0 {
                        let start = pkt.Offset as usize;
                        let end = start.saturating_add(pkt.Length as usize).min(in_slot.buffer.len());
                        if start < end && pending_in_frames < in_frames.len() {
                            let decoded = decode_usb_to_i32_frames(
                                &in_slot.buffer[start..end],
                                in_ep.bytes_per_sample,
                                &mut in_frames[pending_in_frames..],
                            );
                            pending_in_frames += decoded;
                        }
                    }
                }
            }
            Err(_) => {
                region.header.xrun_in_count.fetch_add(1, Ordering::Relaxed);
            }
        }

        // Re-queue Isoch IN immediately to keep USB pipeline full.
        let _ = in_slot.queue_read(true);

        // Keep Isoch OUT pipeline full on every USB tick.
        let active = region.header.stream_active.load(Ordering::Acquire);
        let out_slot = &mut out_slots[slot_idx];
        let _ = out_slot.wait_complete();
        if active {
            let popped = region.out_ring.pop_interleaved(&mut out_frames[..out_slot_frames]);
            if popped < out_slot_frames {
                for f in &mut out_frames[popped..out_slot_frames] {
                    *f = [0; NUM_IN_CHANNELS];
                }
                region.header.xrun_out_count.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            for f in &mut out_frames[..out_slot_frames] {
                *f = [0; NUM_IN_CHANNELS];
            }
        }
        let encoded_bytes = encode_i32_frames_to_usb(
            &out_frames[..out_slot_frames],
            out_ep.bytes_per_sample,
            &mut out_slot.buffer,
        );
        let _ = out_slot.queue_write(encoded_bytes.max(out_packet_bytes), true);

        // When at least `block_frames` have arrived from hardware, commit a block to IPC.
        while pending_in_frames >= block_frames {
            if active {
                let pushed = region.in_ring.push_interleaved(&in_frames[..block_frames]);
                if pushed < block_frames {
                    region.header.xrun_in_count.fetch_add(1, Ordering::Relaxed);
                }
            }

            // Run zero-alloc DSP metering & triggered oscilloscope BEFORE shifting `in_frames`.
            dsp.process_and_publish(
                &in_frames[..block_frames],
                &out_frames[..out_slot_frames.min(block_frames)],
                active_sr,
                &region.header,
            );

            // Shift any remainder frames down in `in_frames` (zero-alloc).
            let rem = pending_in_frames - block_frames;
            if rem > 0 {
                in_frames.copy_within(block_frames..pending_in_frames, 0);
            }
            pending_in_frames = rem;

            // Publish sequence + QPC timestamp and wake ASIO callback thread.
            region.header.sequence_number.fetch_add(1, Ordering::Release);
            region.header.timestamp_ns.store(qpc_now_ns(), Ordering::Release);
            let _ = evt.signal();
        }

        slot_idx = (slot_idx + 1) % NUM_ISOCH_SLOTS;
    }

    region.header.daemon_ready.store(false, Ordering::Release);
    Ok(())
}

/// Runs a hardware-free dry-run or loopback clock loop for testing IPC + `44vsl_asio.dll`
/// without a physical AudioBox 44VSL attached.
pub fn run_dry_run_loop(
    shm: &SharedMemoryRegion,
    evt: &NamedEvent,
    loopback: bool,
    running: &AtomicBool,
) -> Result<(), DaemonError> {
    let region = shm.region();
    let _mmcss = MmcssGuard::enter_pro_audio()?;

    let mut frames = [[0i32; NUM_IN_CHANNELS]; MAX_BUFFER_SIZE];
    let mut out_frames = [[0i32; NUM_IN_CHANNELS]; MAX_BUFFER_SIZE];
    let mut dsp = DspEngine::new();
    region.header.daemon_ready.store(true, Ordering::Release);

    let timer = unsafe {
        CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )?
    };
    struct TimerGuard(HANDLE);
    impl Drop for TimerGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _timer_guard = TimerGuard(timer);

    let mut next_tick_ns = qpc_now_ns();

    // --- HOT PATH: ZERO ALLOCATIONS, ZERO LOCKS, ZERO PRINTLN ---
    while running.load(Ordering::Relaxed) {
        let sample_rate = region.header.sample_rate.load(Ordering::Relaxed).max(44_100) as u64;
        let block_frames = (region.header.buffer_size.load(Ordering::Relaxed) as usize)
            .clamp(64, MAX_BUFFER_SIZE);

        let period_ns = (block_frames as u64) * 1_000_000_000u64 / sample_rate;
        next_tick_ns += period_ns;

        let now = qpc_now_ns();
        if now > next_tick_ns + period_ns * 2 {
            // Prevent burst storm after sleep/stall.
            next_tick_ns = now;
        } else if next_tick_ns > now {
            let wait_100ns = -(((next_tick_ns - now) / 100).max(1) as i64);
            unsafe {
                if SetWaitableTimer(timer, &wait_100ns, 0, None, None, false).is_ok() {
                    let _ = WaitForSingleObject(timer, 100);
                }
            }
        }

        if !running.load(Ordering::Relaxed) {
            break;
        }

        if region.header.stream_active.load(Ordering::Acquire) {
            if loopback {
                let popped = region.out_ring.pop_interleaved(&mut out_frames[..block_frames]);
                if popped < block_frames {
                    for f in &mut out_frames[popped..block_frames] {
                        *f = [0; NUM_IN_CHANNELS];
                    }
                    region.header.xrun_out_count.fetch_add(1, Ordering::Relaxed);
                }
                frames[..block_frames].copy_from_slice(&out_frames[..block_frames]);
            } else {
                // Drain out_ring and supply silence on in_ring.
                let popped = region.out_ring.pop_interleaved(&mut out_frames[..block_frames]);
                if popped < block_frames {
                    for f in &mut out_frames[popped..block_frames] {
                        *f = [0; NUM_IN_CHANNELS];
                    }
                }
                for f in &mut frames[..block_frames] {
                    *f = [0; NUM_IN_CHANNELS];
                }
            }

            let pushed = region.in_ring.push_interleaved(&frames[..block_frames]);
            if pushed < block_frames {
                region.header.xrun_in_count.fetch_add(1, Ordering::Relaxed);
            }

            dsp.process_and_publish(
                &frames[..block_frames],
                &out_frames[..block_frames],
                sample_rate as u32,
                &region.header,
            );
        }

        region.header.sequence_number.fetch_add(1, Ordering::Release);
        region.header.timestamp_ns.store(qpc_now_ns(), Ordering::Release);
        let _ = evt.signal();
    }

    region.header.daemon_ready.store(false, Ordering::Release);
    Ok(())
}

/// Decodes raw USB UAC2 PCM bytes (24-bit packed or 32-bit `ASIOSTInt32LSB`) into `i32` frames.
#[inline]
fn decode_usb_to_i32_frames(
    raw: &[u8],
    bytes_per_sample: usize,
    dst: &mut [[i32; NUM_IN_CHANNELS]],
) -> usize {
    let frame_bytes = bytes_per_sample * NUM_IN_CHANNELS;
    if frame_bytes == 0 {
        return 0;
    }
    let count = (raw.len() / frame_bytes).min(dst.len());
    for (i, frame) in dst[..count].iter_mut().enumerate() {
        let base = i * frame_bytes;
        for ch in 0..NUM_IN_CHANNELS {
            let off = base + ch * bytes_per_sample;
            frame[ch] = if bytes_per_sample == 4 {
                i32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
            } else {
                // 24-bit signed little-endian shifted to MSB of i32 (ASIOSTInt32LSB).
                i32::from_le_bytes([0, raw[off], raw[off + 1], raw[off + 2]])
            };
        }
    }
    count
}

/// Encodes `ASIOSTInt32LSB` `i32` frames into raw USB UAC2 PCM bytes.
#[inline]
fn encode_i32_frames_to_usb(
    src: &[[i32; NUM_IN_CHANNELS]],
    bytes_per_sample: usize,
    dst: &mut [u8],
) -> usize {
    let frame_bytes = bytes_per_sample * NUM_IN_CHANNELS;
    if frame_bytes == 0 {
        return 0;
    }
    let count = src.len().min(dst.len() / frame_bytes);
    for (i, frame) in src[..count].iter().enumerate() {
        let base = i * frame_bytes;
        for ch in 0..NUM_IN_CHANNELS {
            let off = base + ch * bytes_per_sample;
            let bytes = frame[ch].to_le_bytes();
            if bytes_per_sample == 4 {
                dst[off..off + 4].copy_from_slice(&bytes);
            } else {
                dst[off] = bytes[1];
                dst[off + 1] = bytes[2];
                dst[off + 2] = bytes[3];
            }
        }
    }
    count * frame_bytes
}
