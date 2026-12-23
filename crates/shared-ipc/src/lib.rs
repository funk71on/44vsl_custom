pub mod event;
pub mod layout;
pub mod ring_buffer;
pub mod rt;
pub mod shm;

pub use event::{NamedEvent, WaitOutcome};
pub use layout::{
    CachePadded, DEFAULT_BUFFER_SIZE, DEFAULT_SAMPLE_RATE, EVENT_BUFFER_SWITCH_NAME,
    MAX_BUFFER_SIZE, NUM_IN_CHANNELS, NUM_OUT_CHANNELS, PRODUCT_ID, RING_CAPACITY_FRAMES,
    SCOPE_LEN, SHM_MAGIC, SHM_NAME, SHM_VERSION, SUPPORTED_BUFFER_SIZES, SUPPORTED_SAMPLE_RATES,
    SharedAudioRegion, SharedHeader, VENDOR_ID,
};
pub use ring_buffer::SpscRingBuffer;
pub use shm::SharedMemoryRegion;

/// Errors returned by `shared-ipc` operations.
#[derive(Debug)]
pub enum IpcError {
    Win32(windows::core::Error),
    NullMapping,
    IncompatibleLayout { magic: u32, version: u32 },
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IpcError::Win32(e) => write!(f, "Win32 IPC error: {e}"),
            IpcError::NullMapping => write!(f, "MapViewOfFile returned null pointer"),
            IpcError::IncompatibleLayout { magic, version } => write!(
                f,
                "Incompatible shared memory layout (magic=0x{magic:08X}, version={version})"
            ),
        }
    }
}

impl std::error::Error for IpcError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shm_create_open_and_ring_roundtrip() {
        let shm_name = "Local\\PreSonus44VSL_TestSHM_v1";
        let evt_name = "Local\\PreSonus44VSL_TestEvent_v1";

        let server = SharedMemoryRegion::create_or_open_named(shm_name).expect("create shm");
        let client = SharedMemoryRegion::open_named(shm_name).expect("open shm");

        assert_eq!(client.region().header.magic, SHM_MAGIC);
        assert_eq!(client.region().header.version, SHM_VERSION);

        // Interleaved roundtrip
        let input: [[i32; 4]; 4] = [
            [100, 200, 300, 400],
            [101, 201, 301, 401],
            [102, 202, 302, 402],
            [103, 203, 303, 403],
        ];
        assert_eq!(server.region().in_ring.push_interleaved(&input), 4);
        assert_eq!(client.region().in_ring.available_read(), 4);

        let mut output = [[0i32; 4]; 4];
        assert_eq!(client.region().in_ring.pop_interleaved(&mut output), 4);
        assert_eq!(input, output);
        assert_eq!(client.region().in_ring.available_read(), 0);

        // Planar roundtrip
        let ch0 = [1, 2, 3];
        let ch1 = [4, 5, 6];
        let ch2 = [7, 8, 9];
        let ch3 = [10, 11, 12];
        assert_eq!(
            client
                .region()
                .out_ring
                .push_planar([&ch0, &ch1, &ch2, &ch3], 3),
            3
        );
        let mut o0 = [0i32; 3];
        let mut o1 = [0i32; 3];
        let mut o2 = [0i32; 3];
        let mut o3 = [0i32; 3];
        assert_eq!(
            server
                .region()
                .out_ring
                .pop_planar([&mut o0, &mut o1, &mut o2, &mut o3], 3),
            3
        );
        assert_eq!(o0, ch0);
        assert_eq!(o1, ch1);
        assert_eq!(o2, ch2);
        assert_eq!(o3, ch3);

        // NamedEvent signal + wait
        let evt_srv = NamedEvent::create_auto_reset(evt_name).expect("create event");
        let evt_cli = NamedEvent::open(evt_name).expect("open event");
        assert_eq!(evt_cli.wait(0).expect("poll"), WaitOutcome::Timeout);
        evt_srv.signal().expect("signal");
        assert_eq!(evt_cli.wait(100).expect("wait"), WaitOutcome::Signaled);
        assert_eq!(evt_cli.wait(0).expect("auto-reset"), WaitOutcome::Timeout);
    }
}
