use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, ResetEvent, SetEvent, SYNCHRONIZATION_ACCESS_RIGHTS,
    WaitForSingleObject,
};

use crate::IpcError;
use crate::layout::EVENT_BUFFER_SWITCH_NAME;
use crate::shm::to_wide_null;

/// Outcome of waiting on a [`NamedEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Signaled,
    Timeout,
}

/// RAII wrapper around a Windows Named Event for hardware-clocked wakeup
/// from `usb-daemon` to `asio-dll`.
pub struct NamedEvent {
    handle: HANDLE,
}

unsafe impl Send for NamedEvent {}
unsafe impl Sync for NamedEvent {}

impl NamedEvent {
    /// Creates (or opens) the default auto-reset buffer-switch event.
    /// Typically called by `44vsl_daemon.exe`.
    pub fn create_buffer_switch() -> Result<Self, IpcError> {
        Self::create_auto_reset(EVENT_BUFFER_SWITCH_NAME)
    }

    /// Creates (or opens) an auto-reset named event.
    pub fn create_auto_reset(name: &str) -> Result<Self, IpcError> {
        let wide = to_wide_null(name);
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR(wide.as_ptr())) }
            .map_err(IpcError::Win32)?;
        Ok(Self { handle })
    }

    /// Opens the default buffer-switch event.
    /// Typically called by `44vsl_asio.dll`.
    pub fn open_buffer_switch() -> Result<Self, IpcError> {
        Self::open(EVENT_BUFFER_SWITCH_NAME)
    }

    /// Opens an existing named event with synchronize + modify rights.
    pub fn open(name: &str) -> Result<Self, IpcError> {
        let wide = to_wide_null(name);
        let access = SYNCHRONIZATION_ACCESS_RIGHTS(EVENT_MODIFY_STATE.0 | 0x0010_0000); // SYNCHRONIZE | EVENT_MODIFY_STATE
        let handle = unsafe { OpenEventW(access, false, PCWSTR(wide.as_ptr())) }
            .map_err(IpcError::Win32)?;
        Ok(Self { handle })
    }

    /// Signals the event (`SetEvent`). Zero-allocation, safe on real-time threads.
    #[inline]
    pub fn signal(&self) -> Result<(), IpcError> {
        unsafe { SetEvent(self.handle) }.map_err(IpcError::Win32)
    }

    /// Resets the event (`ResetEvent`).
    #[inline]
    pub fn reset(&self) -> Result<(), IpcError> {
        unsafe { ResetEvent(self.handle) }.map_err(IpcError::Win32)
    }

    /// Waits for the event up to `timeout_ms` milliseconds (use `windows::Win32::System::Threading::INFINITE` for infinite).
    #[inline]
    pub fn wait(&self, timeout_ms: u32) -> Result<WaitOutcome, IpcError> {
        let res: WAIT_EVENT = unsafe { WaitForSingleObject(self.handle, timeout_ms) };
        if res == WAIT_OBJECT_0 {
            Ok(WaitOutcome::Signaled)
        } else if res == WAIT_TIMEOUT {
            Ok(WaitOutcome::Timeout)
        } else {
            Err(IpcError::Win32(windows::core::Error::from_win32()))
        }
    }
}

impl Drop for NamedEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}
