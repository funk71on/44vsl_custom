use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::NonNull;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};

use crate::IpcError;
use crate::layout::{SHM_MAGIC, SHM_NAME, SHM_VERSION, SharedAudioRegion};

/// RAII wrapper around a Windows Named File Mapping containing [`SharedAudioRegion`].
pub struct SharedMemoryRegion {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    ptr: NonNull<SharedAudioRegion>,
}

// Safety: `SharedAudioRegion` uses only atomics and SPSC-synchronized ring buffers.
unsafe impl Send for SharedMemoryRegion {}
unsafe impl Sync for SharedMemoryRegion {}

impl SharedMemoryRegion {
    /// Creates (or opens if already present) the default shared memory region.
    /// Typically called by `44vsl_daemon.exe` at startup.
    pub fn create_or_open() -> Result<Self, IpcError> {
        Self::create_or_open_named(SHM_NAME)
    }

    /// Creates (or opens) a named shared memory region.
    pub fn create_or_open_named(name: &str) -> Result<Self, IpcError> {
        let wide = to_wide_null(name);
        let size = size_of::<SharedAudioRegion>();
        let size_high = ((size as u64) >> 32) as u32;
        let size_low = (size as u64 & 0xFFFF_FFFF) as u32;

        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                size_high,
                size_low,
                PCWSTR(wide.as_ptr()),
            )
        }
        .map_err(IpcError::Win32)?;

        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;

        let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, size) };
        if view.Value.is_null() {
            let err = windows::core::Error::from_win32();
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(IpcError::Win32(err));
        }

        let mut ptr = NonNull::new(view.Value as *mut SharedAudioRegion)
            .ok_or(IpcError::NullMapping)?;

        if !already_exists {
            // Zero-initialize the entire region first, then set magic/version/defaults.
            unsafe {
                std::ptr::write_bytes(ptr.as_ptr() as *mut u8, 0, size);
                let region = ptr.as_mut();
                region.header.magic = SHM_MAGIC;
                region.header.version = SHM_VERSION;
                region.header.init_defaults();
                region.in_ring.reset();
                region.out_ring.reset();
            }
        } else {
            let region = unsafe { ptr.as_ref() };
            if region.header.magic != SHM_MAGIC || region.header.version != SHM_VERSION {
                unsafe {
                    let _ = UnmapViewOfFile(view);
                    let _ = CloseHandle(handle);
                }
                return Err(IpcError::IncompatibleLayout {
                    magic: region.header.magic,
                    version: region.header.version,
                });
            }
        }

        Ok(Self { handle, view, ptr })
    }

    /// Opens an existing shared memory region.
    /// Typically called by `44vsl_asio.dll` inside `ASIOInit` / `ASIOCreateBuffers`.
    pub fn open() -> Result<Self, IpcError> {
        Self::open_named(SHM_NAME)
    }

    /// Opens an existing named shared memory region.
    pub fn open_named(name: &str) -> Result<Self, IpcError> {
        let wide = to_wide_null(name);
        let size = size_of::<SharedAudioRegion>();

        let handle = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, PCWSTR(wide.as_ptr())) }
            .map_err(IpcError::Win32)?;

        let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, size) };
        if view.Value.is_null() {
            let err = windows::core::Error::from_win32();
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(IpcError::Win32(err));
        }

        let ptr = NonNull::new(view.Value as *mut SharedAudioRegion)
            .ok_or(IpcError::NullMapping)?;

        let region = unsafe { ptr.as_ref() };
        if region.header.magic != SHM_MAGIC || region.header.version != SHM_VERSION {
            unsafe {
                let _ = UnmapViewOfFile(view);
                let _ = CloseHandle(handle);
            }
            return Err(IpcError::IncompatibleLayout {
                magic: region.header.magic,
                version: region.header.version,
            });
        }

        Ok(Self { handle, view, ptr })
    }

    /// Returns a shared reference to the mapped [`SharedAudioRegion`].
    #[inline]
    pub fn region(&self) -> &SharedAudioRegion {
        // Safety: The mapping remains valid for the lifetime of `self`.
        unsafe { self.ptr.as_ref() }
    }

    /// Raw base pointer (useful for diagnostics).
    #[inline]
    pub fn as_ptr(&self) -> *const c_void {
        self.view.Value
    }
}

impl Drop for SharedMemoryRegion {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}

pub(crate) fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
