mod dsp;
mod error;
mod streaming;
mod uac2;
mod winusb_dev;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use shared_ipc::rt::qpc_now_ns;
use shared_ipc::{
    NUM_IN_CHANNELS, NUM_OUT_CHANNELS, NamedEvent, PRODUCT_ID, SharedMemoryRegion, VENDOR_ID,
};
use windows::Win32::Devices::Usb::{USBD_PIPE_TYPE, WinUsb_ReadPipe};

static RUNNING: AtomicBool = AtomicBool::new(true);

/// Spawns a low-priority background thread that polls UAC2 `GET_CUR` every 120 ms
/// for hardware knob changes (Main, Phones, Mixer, Channel Gain/Mute) and syncs
/// bidirectionally with `SharedHeader` atomics. Never touches the MMCSS audio thread.
fn spawn_hardware_sync_thread(
    dev: Arc<winusb_dev::WinUsbDevice>,
    shm: Arc<SharedMemoryRegion>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("44vsl-uac2-sync".to_string())
        .spawn(move || {
            let h = &shm.region().header;

            let mut last_in_gain = [0i32; NUM_IN_CHANNELS];
            let mut last_out_gain = [0i32; NUM_OUT_CHANNELS];
            let mut last_in_mute = [false; NUM_IN_CHANNELS];
            let mut last_out_mute = [false; NUM_OUT_CHANNELS];
            let mut last_main = 0i32;
            let mut last_phones = 0i32;
            let mut last_mixer = 0i32;

            while RUNNING.load(Ordering::Relaxed) {
                // 1. Poll physical Main, Phones, Mixer knobs via GET_CUR
                if let Ok(hw_main) = uac2::get_cur_volume(&dev, uac2::UNIT_MAIN_OUT, 0) {
                    let hw = hw_main as i32;
                    let cur = h.main_gain_q8.load(Ordering::Acquire);
                    if hw != last_main {
                        h.main_gain_q8.store(hw, Ordering::Release);
                        last_main = hw;
                    } else if cur != last_main {
                        let _ = uac2::set_cur_volume(&dev, uac2::UNIT_MAIN_OUT, 0, cur as i16);
                        last_main = cur;
                    }
                }

                if let Ok(hw_phones) = uac2::get_cur_volume(&dev, uac2::UNIT_PHONES, 0) {
                    let hw = hw_phones as i32;
                    let cur = h.phones_gain_q8.load(Ordering::Acquire);
                    if hw != last_phones {
                        h.phones_gain_q8.store(hw, Ordering::Release);
                        last_phones = hw;
                    } else if cur != last_phones {
                        let _ = uac2::set_cur_volume(&dev, uac2::UNIT_PHONES, 0, cur as i16);
                        last_phones = cur;
                    }
                }

                if let Ok(hw_mixer) = uac2::get_cur_volume(&dev, uac2::UNIT_MIXER, 0) {
                    let hw = hw_mixer as i32;
                    let cur = h.mixer_blend.load(Ordering::Acquire);
                    if hw != last_mixer {
                        h.mixer_blend.store(hw, Ordering::Release);
                        last_mixer = hw;
                    } else if cur != last_mixer {
                        let _ = uac2::set_cur_volume(&dev, uac2::UNIT_MIXER, 0, cur as i16);
                        last_mixer = cur;
                    }
                }

                // 2. Poll Input channels (1-4)
                for ch in 0..NUM_IN_CHANNELS {
                    let usb_ch = (ch + 1) as u8;
                    if let Ok(hw_g) = uac2::get_cur_volume(&dev, uac2::UNIT_CAPTURE, usb_ch) {
                        let hw = hw_g as i32;
                        let cur = h.gain_in_q8[ch].load(Ordering::Acquire);
                        if hw != last_in_gain[ch] {
                            h.gain_in_q8[ch].store(hw, Ordering::Release);
                            last_in_gain[ch] = hw;
                        } else if cur != last_in_gain[ch] {
                            let _ = uac2::set_cur_volume(&dev, uac2::UNIT_CAPTURE, usb_ch, cur as i16);
                            last_in_gain[ch] = cur;
                        }
                    }
                    let cur_m = h.mute_in[ch].load(Ordering::Acquire);
                    if cur_m != last_in_mute[ch] {
                        let _ = uac2::set_cur_mute(&dev, uac2::UNIT_CAPTURE, usb_ch, cur_m);
                        last_in_mute[ch] = cur_m;
                    }
                }

                // 3. Poll Output channels (1-4)
                for ch in 0..NUM_OUT_CHANNELS {
                    let usb_ch = (ch + 1) as u8;
                    if let Ok(hw_g) = uac2::get_cur_volume(&dev, uac2::UNIT_PLAYBACK, usb_ch) {
                        let hw = hw_g as i32;
                        let cur = h.gain_out_q8[ch].load(Ordering::Acquire);
                        if hw != last_out_gain[ch] {
                            h.gain_out_q8[ch].store(hw, Ordering::Release);
                            last_out_gain[ch] = hw;
                        } else if cur != last_out_gain[ch] {
                            let _ = uac2::set_cur_volume(&dev, uac2::UNIT_PLAYBACK, usb_ch, cur as i16);
                            last_out_gain[ch] = cur;
                        }
                    }
                    let cur_m = h.mute_out[ch].load(Ordering::Acquire);
                    if cur_m != last_out_mute[ch] {
                        let _ = uac2::set_cur_mute(&dev, uac2::UNIT_PLAYBACK, usb_ch, cur_m);
                        last_out_mute[ch] = cur_m;
                    }
                }

                std::thread::sleep(Duration::from_millis(120));
            }
        })
        .expect("spawn 44vsl-uac2-sync thread")
}

/// Spawns a low-priority background thread that reads 4-byte USB-MIDI packets
/// from the Bulk/Interrupt IN pipe (if present) and updates MIDI monitor atomics.
fn spawn_midi_monitor_thread(
    dev: Arc<winusb_dev::WinUsbDevice>,
    shm: Arc<SharedMemoryRegion>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("44vsl-midi-mon".to_string())
        .spawn(move || {
            const PIPE_BULK: USBD_PIPE_TYPE = USBD_PIPE_TYPE(2);
            const PIPE_INT: USBD_PIPE_TYPE = USBD_PIPE_TYPE(3);

            // Scan associated interfaces for a USB-MIDI IN endpoint
            let mut midi_in = None;
            for assoc_idx in 0..6u8 {
                let Ok(iface) = dev.get_associated_interface(assoc_idx) else {
                    continue;
                };
                let Ok(desc) = iface.query_interface_settings(0) else {
                    continue;
                };
                for pipe_idx in 0..desc.bNumEndpoints {
                    let Ok(pipe) = iface.query_pipe(0, pipe_idx) else {
                        continue;
                    };
                    let is_in = (pipe.PipeId & 0x80) != 0;
                    if is_in && (pipe.PipeType == PIPE_BULK || pipe.PipeType == PIPE_INT) {
                        midi_in = Some((iface, pipe.PipeId));
                        break;
                    }
                }
                if midi_in.is_some() {
                    break;
                }
            }

            let Some((iface, pipe_id)) = midi_in else {
                return;
            };

            let h = &shm.region().header;
            let mut buf = [0u8; 64];
            while RUNNING.load(Ordering::Relaxed) {
                let mut transferred = 0u32;
                let res = unsafe {
                    WinUsb_ReadPipe(
                        iface.handle(),
                        pipe_id,
                        Some(&mut buf),
                        Some(&mut transferred),
                        None,
                    )
                };
                if res.is_ok() && transferred >= 4 {
                    for pkt in buf[..transferred as usize].chunks_exact(4) {
                        let cin = pkt[0] & 0x0F;
                        if cin != 0 {
                            let packed = u32::from_le_bytes([pkt[1], pkt[2], pkt[3], 1]);
                            h.midi_in_last_msg.store(packed, Ordering::Release);
                            h.midi_in_count.fetch_add(1, Ordering::Relaxed);
                            h.midi_in_activity_ns.store(qpc_now_ns(), Ordering::Release);
                        }
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        })
        .expect("spawn 44vsl-midi-mon thread")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let loopback = args.iter().any(|a| a == "--loopback");

    println!(
        "44vsl_daemon starting (PreSonus AudioBox 44VSL VID_{VENDOR_ID:04X}&PID_{PRODUCT_ID:04X})..."
    );

    let shm = match SharedMemoryRegion::create_or_open() {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("Failed to initialize SharedMemoryRegion: {e}");
            std::process::exit(1);
        }
    };

    let evt = match NamedEvent::create_buffer_switch() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Failed to create BufferSwitch NamedEvent: {e}");
            std::process::exit(1);
        }
    };

    if dry_run || loopback {
        let mode = if loopback { "LOOPBACK" } else { "DRY-RUN" };
        println!("Running in {mode} mode (hardware-free MMCSS Pro Audio clock).");
        if let Err(e) = streaming::run_dry_run_loop(&shm, &evt, loopback, &RUNNING) {
            eprintln!("{mode} loop exited with error: {e}");
            std::process::exit(1);
        }
        return;
    }

    match winusb_dev::WinUsbDevice::open_44vsl(VENDOR_ID, PRODUCT_ID) {
        Ok(dev) => {
            let dev = Arc::new(dev);
            println!("Opened WinUSB device: {}", dev.device_path);
            if let Ok(sr) = uac2::get_sample_rate(&dev, uac2::UNIT_CLOCK_SOURCE) {
                println!("Hardware sample rate: {sr} Hz");
                shm.region().header.sample_rate.store(sr, Ordering::Release);
            }

            let _sync_thread = spawn_hardware_sync_thread(dev.clone(), shm.clone());
            let _midi_thread = spawn_midi_monitor_thread(dev.clone(), shm.clone());

            println!("Entering MMCSS Pro Audio isochronous loop...");
            if let Err(e) = streaming::run_usb_isoch_loop(&dev, &shm, &evt, &RUNNING) {
                eprintln!("USB isochronous loop error: {e}");
                std::process::exit(1);
            }
        }
        Err(e) => {
            println!("Hardware not detected ({e}).");
            println!("Automatically starting in LOOPBACK mode (MMCSS Pro Audio clock)...");
            if let Err(err) = streaming::run_dry_run_loop(&shm, &evt, true, &RUNNING) {
                eprintln!("LOOPBACK loop exited with error: {err}");
                std::process::exit(1);
            }
        }
    }
}
