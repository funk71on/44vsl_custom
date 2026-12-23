use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::layout::{CachePadded, NUM_IN_CHANNELS, RING_CAPACITY_FRAMES};

const RING_MASK: usize = RING_CAPACITY_FRAMES - 1;

// Compile-time guard: RING_CAPACITY_FRAMES must be a power of two.
const _: () = assert!(RING_CAPACITY_FRAMES.is_power_of_two());

/// Lock-free, wait-free Single-Producer Single-Consumer (SPSC) ring buffer for 4-channel
/// `ASIOSTInt32LSB` audio frames (`[i32; 4]`), designed to live directly in shared memory.
#[repr(C)]
pub struct SpscRingBuffer {
    write_idx: CachePadded<AtomicU64>,
    read_idx: CachePadded<AtomicU64>,
    frames: [UnsafeCell<[i32; NUM_IN_CHANNELS]>; RING_CAPACITY_FRAMES],
}

// Safety: SPSC invariant — only the single producer writes `frames[write_idx & MASK]`
// before releasing `write_idx`, and only the single consumer reads `frames[read_idx & MASK]`
// after acquiring `write_idx`.
unsafe impl Sync for SpscRingBuffer {}

impl SpscRingBuffer {
    /// Resets read and write indices to zero.
    ///
    /// Caller must ensure no concurrent producer or consumer is active (e.g., during init or stream stop).
    pub fn reset(&self) {
        self.write_idx.value.store(0, Ordering::Release);
        self.read_idx.value.store(0, Ordering::Release);
    }

    /// Returns the number of frames currently available to read.
    #[inline]
    pub fn available_read(&self) -> usize {
        let w = self.write_idx.value.load(Ordering::Acquire);
        let r = self.read_idx.value.load(Ordering::Relaxed);
        w.saturating_sub(r) as usize
    }

    /// Returns the number of free frames currently available to write.
    #[inline]
    pub fn available_write(&self) -> usize {
        let w = self.write_idx.value.load(Ordering::Relaxed);
        let r = self.read_idx.value.load(Ordering::Acquire);
        RING_CAPACITY_FRAMES.saturating_sub(w.saturating_sub(r) as usize)
    }

    /// Pushes up to `src.len()` interleaved frames into the ring buffer.
    /// Returns the number of frames actually written.
    #[inline]
    pub fn push_interleaved(&self, src: &[[i32; NUM_IN_CHANNELS]]) -> usize {
        let w = self.write_idx.value.load(Ordering::Relaxed);
        let r = self.read_idx.value.load(Ordering::Acquire);
        let free = RING_CAPACITY_FRAMES.saturating_sub(w.saturating_sub(r) as usize);
        let count = src.len().min(free);
        if count == 0 {
            return 0;
        }

        let start = (w as usize) & RING_MASK;
        let first = count.min(RING_CAPACITY_FRAMES - start);
        let second = count - first;

        // Safety: `count <= free`, so these slots are not currently readable by the consumer.
        unsafe {
            let base = self.frames.as_ptr() as *mut [i32; NUM_IN_CHANNELS];
            std::ptr::copy_nonoverlapping(src.as_ptr(), base.add(start), first);
            if second > 0 {
                std::ptr::copy_nonoverlapping(src.as_ptr().add(first), base, second);
            }
        }

        self.write_idx.value.store(w + count as u64, Ordering::Release);
        count
    }

    /// Pops up to `dst.len()` interleaved frames from the ring buffer.
    /// Returns the number of frames actually read.
    #[inline]
    pub fn pop_interleaved(&self, dst: &mut [[i32; NUM_IN_CHANNELS]]) -> usize {
        let r = self.read_idx.value.load(Ordering::Relaxed);
        let w = self.write_idx.value.load(Ordering::Acquire);
        let avail = w.saturating_sub(r) as usize;
        let count = dst.len().min(avail);
        if count == 0 {
            return 0;
        }

        let start = (r as usize) & RING_MASK;
        let first = count.min(RING_CAPACITY_FRAMES - start);
        let second = count - first;

        // Safety: `count <= avail`, so these slots have been published by the producer.
        unsafe {
            let base = self.frames.as_ptr() as *const [i32; NUM_IN_CHANNELS];
            std::ptr::copy_nonoverlapping(base.add(start), dst.as_mut_ptr(), first);
            if second > 0 {
                std::ptr::copy_nonoverlapping(base, dst.as_mut_ptr().add(first), second);
            }
        }

        self.read_idx.value.store(r + count as u64, Ordering::Release);
        count
    }

    /// Pushes up to `frame_count` frames from 4 planar channel slices (e.g., ASIO output buffers).
    /// Returns the number of frames actually written.
    #[inline]
    pub fn push_planar(&self, channels: [&[i32]; NUM_IN_CHANNELS], frame_count: usize) -> usize {
        let w = self.write_idx.value.load(Ordering::Relaxed);
        let r = self.read_idx.value.load(Ordering::Acquire);
        let free = RING_CAPACITY_FRAMES.saturating_sub(w.saturating_sub(r) as usize);
        let count = frame_count
            .min(free)
            .min(channels[0].len())
            .min(channels[1].len())
            .min(channels[2].len())
            .min(channels[3].len());
        if count == 0 {
            return 0;
        }

        for i in 0..count {
            let slot = ((w as usize) + i) & RING_MASK;
            let frame = [
                channels[0][i],
                channels[1][i],
                channels[2][i],
                channels[3][i],
            ];
            unsafe {
                *self.frames[slot].get() = frame;
            }
        }

        self.write_idx.value.store(w + count as u64, Ordering::Release);
        count
    }

    /// Pops up to `frame_count` frames into 4 planar channel slices (e.g., ASIO input buffers).
    /// Returns the number of frames actually read.
    #[inline]
    pub fn pop_planar(&self, channels: [&mut [i32]; NUM_IN_CHANNELS], frame_count: usize) -> usize {
        let r = self.read_idx.value.load(Ordering::Relaxed);
        let w = self.write_idx.value.load(Ordering::Acquire);
        let avail = w.saturating_sub(r) as usize;
        let count = frame_count
            .min(avail)
            .min(channels[0].len())
            .min(channels[1].len())
            .min(channels[2].len())
            .min(channels[3].len());
        if count == 0 {
            return 0;
        }

        for i in 0..count {
            let slot = ((r as usize) + i) & RING_MASK;
            let frame = unsafe { *self.frames[slot].get() };
            channels[0][i] = frame[0];
            channels[1][i] = frame[1];
            channels[2][i] = frame[2];
            channels[3][i] = frame[3];
        }

        self.read_idx.value.store(r + count as u64, Ordering::Release);
        count
    }
}
