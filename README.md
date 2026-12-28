# 44vsl Custom

> **User-Mode USB Audio Engine, ASIO 2.3 Driver & Studio Control Panel for the PreSonus AudioBox 44VSL**

[![Platform](https://img.shields.io/badge/platform-Windows%2011%20(x64)-0078D6?style=flat-square)](https://www.microsoft.com/windows)
[![Language](https://img.shields.io/badge/rust-2021-orange?style=flat-square)](https://www.rust-lang.org/)
[![ASIO](https://img.shields.io/badge/ASIO-2.3%20(64--bit)-3ddc84?style=flat-square)](#technical-specifications)
[![Security](https://img.shields.io/badge/Secure%20Boot%20%26%20HVCI-Enabled-10b981?style=flat-square)](#why-user-mode-winusb)

`44vsl Custom` is a lightweight, crash-isolated user-mode audio driver and control suite written in **Rust** over **WinUSB**. It delivers low-latency, glitch-free ASIO performance for the PreSonus AudioBox 44VSL **without a kernel-mode `.sys` driver**—keeping Windows 11 **Secure Boot** and **Memory Integrity (HVCI)** fully enabled.

> **Platform Status:** Currently built for **Windows 11 (x64)**. **macOS (CoreAudio HAL / DriverKit)** support is next in active development, with **Linux** to follow.

---

## Why User-Mode WinUSB?

Traditional Windows audio drivers require kernel-mode `.sys` binaries signed with expensive EV Code Signing certificates (or disabling Secure Boot / enabling Test Signing Mode). `44vsl Custom` binds the hardware (`VID_194F&PID_0102`) to Microsoft's inbox signed `winusb.sys` and runs the entire USB Isochronous engine in an isolated user-mode process at **MMCSS `"Pro Audio"`** real-time priority.

- **DAW Crash Isolation:** If your DAW crashes, the USB engine stays alive; if the UI closes, audio keeps streaming.
- **Zero Heap Allocation in Hot Paths:** No allocations, locks, or blocking I/O inside `bufferSwitch()` or the USB Isochronous loop.
- **No Kernel BSODs:** Zero kernel-mode code.

---

## Key Features

- **One-Click Windows Installer (`44vsl_setup.exe`):**
  - Installs `44vsl_daemon.exe`, `44vsl_ui.exe`, `44vsl_asio.dll`, and `unins000.exe` to `C:\Program Files\AudioBox 44VSL Custom\`.
  - Automatically installs the WinUSB `.inf` binding for `VID_194F&PID_0102`.
  - Registers the 64-bit COM ASIO driver (`HKLM\SOFTWARE\ASIO\AudioBox 44VSL Custom`).
  - Creates Desktop & Start Menu shortcuts and registers in **Windows Settings → Apps → Installed Apps**.
- **ASIO 2.3 COM Driver (`44vsl_asio.dll`):**
  - Manual `#[repr(C)]` `IASIO` vtable supporting `ASIOSTInt32LSB` (24-bit MSB-aligned in 32-bit LE).
  - Auto-launches `44vsl_daemon.exe` if the DAW is opened first, pre-rolls 1 silent block to prevent startup underruns, opens the Web Control Panel from the DAW's *Control Panel* button, and issues `kAsioResetRequest` when sample rate or buffer size changes.
- **Pro-Audio DSP Metering & Triggered Oscilloscope:**
  - Exact full-scale normalization (`2^31 = 2147483648.0`, `0.0 dBFS = 1.0`).
  - Sample Peak (`max(|x[n]|)`), `1500 ms` Peak Hold with constant `20 dB/s` decay, `300 ms` sliding exponential RMS with **AES17 (`+3.01 dB`)** toggle, and per-channel resettable **Clip Latch**.
  - **Triggered Oscilloscope** (rising-edge trigger, `AUTO` / `NORM` modes, adjustable trigger threshold, dynamic `ms/div` timebase) for `IN 1–4`, `MAIN OUT L/R`, `LINE OUT 3–4`, and `MAIN OUT (L+R)`.
- **Two-Way Hardware & MIDI Monitoring:**
  - Low-priority UAC2 `GET_CUR` / `SET_CUR` background sync (`1/256 dB` Q8) for front-panel knobs (`Mixer`, `Main`, `Phones`, `Gain`, `Mute`).
  - Live **MIDI IN / OUT** activity LEDs and decoded MIDI event monitor.
- **Windows System Tray & Secure NetBird Remote Control:**
  - Runs cleanly in the Windows 11 System Tray (`44vsl_ui.exe`).
  - Binds to `127.0.0.1:4400` by default, with an optional listener bound strictly to your **NetBird (`100.64.0.0/10`)** mesh IP and optional **PIN** authentication.

---

## System Architecture

```mermaid
flowchart LR
    HW["PreSonus AudioBox 44VSL<br/>(WinUSB VID_194F&PID_0102)"] <-->|"WinUSB Isoch + UAC2 + MIDI"| DAEMON["44vsl_daemon.exe<br/>(MMCSS Pro Audio + DSP)"]
    DAEMON <-->|"Lock-Free SPSC Ring Buffer<br/>& Atomics (shared-ipc)"| ASIO["44vsl_asio.dll<br/>(ASIO 2.3 COM x64)"]
    ASIO <-->|"bufferSwitch"| DAW["DAW<br/>(Reaper / Ableton / Studio One / Cubase)"]
    DAEMON <-->|"SharedHeader Atomics<br/>(Non-Blocking)"| UI["44vsl_ui.exe<br/>(System Tray + Web UI :4400)"]
    UI <-->|"Localhost / NetBird + PIN"| BROWSER["Browser (PC / Mobile)"]
```

---

## Technical Specifications

| Parameter | Specification |
| :--- | :--- |
| **Target Hardware** | PreSonus AudioBox 44VSL (`VID_194F`, `PID_0102`, USB 2.0 UAC2) |
| **Audio I/O** | 4 Inputs / 4 Outputs (`ASIOSTInt32LSB`, 24-bit MSB-aligned) |
| **Sample Rates** | `44100`, `48000`, `88200`, `96000` Hz |
| **ASIO Buffer Sizes** | `64`, `128`, `256`, `512`, `1024` frames |
| **Gain Encoding** | 16-bit signed Q8 (`1/256 dB` per step, `-144.0 dB` floor) |
| **Thread Priority** | Windows MMCSS `"Pro Audio"` (`AVRT_PRIORITY_CRITICAL`) |
| **IPC Transport** | Lock-free wait-free SPSC ring buffer over `Local\` Shared Memory + `NamedEvent` |

---

## Quick Start (End Users — Windows 11 x64)

### 1. Install
1. Connect your **PreSonus AudioBox 44VSL** via USB.
2. Double-click **`44vsl_setup.exe`** and accept the UAC Administrator prompt.
3. Click **Install / Repair**.

> **Fallback Note:** If strict Windows policy blocks the unsigned `.inf` WinUSB binding, open **[Zadig](https://zadig.akeo.ie/)**, select **Options → List All Devices → AudioBox 44 VSL (`VID_194F&PID_0102`)**, choose **WinUSB**, and click **Replace Driver** once.

### 2. Run & Use in Your DAW
1. Double-click **AudioBox 44VSL Control Panel** on your Desktop (or `44vsl_ui.exe`).
   - Automatically starts `44vsl_daemon.exe` silently in the background, places an icon in the **Windows System Tray**, and opens `http://127.0.0.1:4400`.
   - If hardware is unplugged, the daemon automatically enters **Loopback** mode for IPC testing.
2. In **Reaper**, **Ableton Live**, **Studio One**, **Cubase**, or **FL Studio**:
   - Open **Audio Settings / Preferences**.
   - Select Audio System: **ASIO**.
   - Select ASIO Driver: **`AudioBox 44VSL Custom`**.
3. To shut down cleanly, right-click the **44VSL** icon in the **System Tray → Exit**.

---

## Remote Control Over NetBird (Optional)

1. Connect your PC and mobile device to the same **NetBird** mesh network.
2. In the Control Panel under **Settings → Remote / NetBird**, choose **`Localhost + NetBird (100.x.x.x:4400)`**.
3. Set an optional **PIN** and click **Save Bind**.
4. Restart `44vsl_ui.exe` (**System Tray → Exit**, then reopen) and open `http://<PC-NetBird-IP>:4400` on your phone.
   - Settings are persisted in `%APPDATA%\AudioBox44VSL\ui_config.json`.

---

## Building from Source (Developers)

### Prerequisites
- **Rust Toolchain** (`x86_64-pc-windows-msvc`, Windows 11)

### Commands
```powershell
# 1. Run all unit tests (IPC, UAC2 Q8, ASIO vtable, DSP accuracy)
cargo test --workspace

# 2. Build release binaries (44vsl_daemon.exe, 44vsl_ui.exe, 44vsl_asio.dll)
cargo build --workspace --release

# 3. Build standalone GUI installer (44vsl_setup.exe)
cargo build -p installer --release
```

### Workspace Structure
```text
presonus_audiobox_44vsl_custom/
├── Cargo.toml                  # Workspace root & shared dependencies
├── crates/
│   ├── shared-ipc/             # Lock-free SPSC ring buffer, SharedHeader atomics, NamedEvent, MMCSS
│   ├── usb-daemon/             # WinUSB discovery, UAC2 control, Isoch loop, DSP engine & MIDI monitor
│   ├── asio-dll/               # IASIO COM vtable, IClassFactory, DLL registration
│   ├── ui-web/                 # Embedded Web Control Panel, System Tray, NetBird bind & PIN auth
│   └── installer/              # Standalone GUI installer & uninstaller (44vsl_setup.exe)
└── scripts/
    ├── register_asio.ps1       # Manual ASIO registration script (optional)
    └── unregister_asio.ps1     # Manual ASIO unregistration script (optional)
```

---

## Troubleshooting

- **Hardware not detected (`Loopback` active):** Verify `VID_194F&PID_0102` is bound to `WinUSB` in Device Manager / Zadig.
- **Driver not listed in DAW:** Ensure you are using a **64-bit** DAW and run `44vsl_setup.exe` → **Install / Repair** as Administrator.
- **Uninstall:** Go to **Windows Settings → Apps → Installed Apps → AudioBox 44VSL Custom → Uninstall**, or run `44vsl_setup.exe` and click **Uninstall**.

---

## Roadmap

- [x] **Windows 11 (x64)** — WinUSB + ASIO 2.3 + Web Control Panel + Standalone Installer
- [ ] **macOS (Next)** — CoreAudio HAL / DriverKit + Control Panel *(Up Next)*
- [ ] **Linux** — ALSA / PipeWire / JACK support *(Planned)*

---

## License

Dual-licensed under either of:

- **MIT License** ([LICENSE-MIT](LICENSE-MIT))
- **Apache License, Version 2.0** ([LICENSE-APACHE](LICENSE-APACHE))

at your option.
