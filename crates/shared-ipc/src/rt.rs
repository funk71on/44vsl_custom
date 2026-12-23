use std::sync::OnceLock;

use windows::core::w;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    AVRT_PRIORITY_CRITICAL, AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
    AvSetMmThreadPriority,
};

/// RAII guard that registers the current thread with Windows MMCSS (`"Pro Audio"`)
/// and elevates it to `AVRT_PRIORITY_CRITICAL`.
pub struct MmcssGuard {
    handle: HANDLE,
}

impl MmcssGuard {
    /// Registers the calling thread with MMCSS `"Pro Audio"` and sets critical priority.
    pub fn enter_pro_audio() -> Result<Self, windows::core::Error> {
        let mut task_index = 0u32;
        let handle = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index)? };
        if let Err(e) = unsafe { AvSetMmThreadPriority(handle, AVRT_PRIORITY_CRITICAL) } {
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(handle);
            }
            return Err(e);
        }
        Ok(Self { handle })
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(self.handle);
        }
    }
}

/// Returns a monotonic timestamp in nanoseconds using `QueryPerformanceCounter`.
/// Zero-allocation and safe on real-time audio threads.
#[inline]
pub fn qpc_now_ns() -> u64 {
    static FREQ: OnceLock<u64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        f.max(1) as u64
    });

    let mut count = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
    }
    ((count.max(0) as u128) * 1_000_000_000u128 / (freq as u128)) as u64
}
