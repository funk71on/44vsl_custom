use std::fmt;

#[derive(Debug)]
pub enum DaemonError {
    Win32(windows::core::Error),
    Ipc(shared_ipc::IpcError),
    DeviceNotFound { vid: u16, pid: u16 },
    InvalidTransferLength { expected: usize, actual: u32 },
    UnsupportedSampleRate(u32),
    PipeNotFound(&'static str),
}

impl fmt::Display for DaemonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DaemonError::Win32(e) => write!(f, "Win32/WinUSB error: {e}"),
            DaemonError::Ipc(e) => write!(f, "IPC error: {e}"),
            DaemonError::DeviceNotFound { vid, pid } => write!(
                f,
                "PreSonus AudioBox 44VSL (VID_{vid:04X}&PID_{pid:04X}) not found or not bound to WinUSB"
            ),
            DaemonError::InvalidTransferLength { expected, actual } => write!(
                f,
                "Control transfer length mismatch: expected {expected} bytes, got {actual}"
            ),
            DaemonError::UnsupportedSampleRate(sr) => {
                write!(f, "Unsupported sample rate: {sr} Hz")
            }
            DaemonError::PipeNotFound(desc) => write!(f, "USB pipe not found: {desc}"),
        }
    }
}

impl std::error::Error for DaemonError {}

impl From<windows::core::Error> for DaemonError {
    fn from(e: windows::core::Error) -> Self {
        DaemonError::Win32(e)
    }
}

impl From<shared_ipc::IpcError> for DaemonError {
    fn from(e: shared_ipc::IpcError) -> Self {
        DaemonError::Ipc(e)
    }
}
