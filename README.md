# 44vsl Custom

**User-Mode USB Audio Engine, ASIO 2.3 Driver & Studio Control Panel for PreSonus AudioBox 44VSL**

> **Platform Support:** Currently built for **Windows 11 (x64)**. Support for **macOS** and **Linux** is coming soon.

`44vsl Custom` is a lightweight, crash-isolated user-mode audio driver written in **Rust** over **WinUSB**. It delivers low-latency ASIO performance without requiring a kernel-mode `.sys` driver—keeping **Secure Boot** and **Memory Integrity (HVCI)** enabled on Windows 11.

---

## Key Features

- **Plug & Play Windows Installer (`44vsl_setup.exe`):**
  - Automatically binds `VID_194F&PID_0102` to Microsoft's built-in `winusb.sys`, installs all binaries, registers the 64-bit ASIO driver, and creates Desktop & Start Menu shortcuts.
- **Zero Kernel-Mode `.sys`:** Runs completely in user space with no Test Signing Mode required.
- **Crash-Isolated Split-Process Architecture:**
  - `44vsl_daemon.exe` — WinUSB Isochronous IN/OUT engine, UAC2 control transfers (`1/256 dB` Q8), and real-time DSP engine running at **MMCSS `"Pro Audio"` (`AVRT_PRIORITY_CRITICAL`)** priority.
  - `44vsl_asio.dll` — 64-bit COM **ASIO 2.3** driver (`ASIOSTInt32LSB`, 4-in / 4-out, `44.1 / 48 / 88.2 / 96 kHz`, buffer sizes `64–1024`).
  - `44vsl_ui.exe` — Embedded Web Control Panel + **Windows System Tray** app communicating lock-free with `shared-ipc` atomics (zero impact on real-time audio threads).
- **Pro-Audio DSP Metering & Oscilloscope:**
  - Exact full-scale normalization (`2^31 = 2147483648.0`), Sample Peak, `1500 ms` Peak Hold with `20 dB/s` decay, `300 ms` sliding exponential RMS with **AES17 (`+3.01 dB`)** toggle, and per-channel resettable **Clip Latch**.
  - **Triggered Oscilloscope** (rising-edge trigger, `AUTO`/`NORM` modes, adjustable trigger level, dynamic `ms/div` timebase) for `IN 1–4`, `MAIN OUT L/R`, `LINE OUT 3–4`, and `MAIN OUT (L+R)`.
- **Two-Way Hardware & MIDI Monitoring:**
  - Bidirectional sync with front-panel hardware knobs (`Mixer`, `Main`, `Phones`, `Gain`, `Mute`) plus live **MIDI IN / OUT** activity LEDs and decoded event monitor.
- **Secure Remote Control via NetBird:**
  - Binds to `127.0.0.1:4400` by default, with an optional dedicated listener for your **NetBird (`100.64.0.0/10`)** mesh IP and **PIN** protection.

---

## System Architecture

```mermaid
flowchart LR
    HW["PreSonus AudioBox 44VSL<br/>(WinUSB VID_194F&PID_0102)"] <-->|"WinUSB Isoch + UAC2 + MIDI"| DAEMON["44vsl_daemon.exe<br/>(MMCSS Pro Audio + DSP)"]
    DAEMON <-->|"Lock-Free SPSC Ring Buffer<br/>& Atomics (shared-ipc)"| ASIO["44vsl_asio.dll<br/>(ASIO 2.3 COM x64)"]
    ASIO <-->|"bufferSwitch"| DAW["DAW<br/>(Reaper / Ableton / Studio One)"]
    DAEMON <-->|"SharedHeader Atomics<br/>(Non-Blocking)"| UI["44vsl_ui.exe<br/>(System Tray + Web UI :4400)"]
    UI <-->|"Localhost / NetBird + PIN"| BROWSER["Browser (PC / Mobile)"]
```

---

## Installation & Quick Start (Windows 11 x64)

### Step 1 — Plug & Install *(One-Time Setup)*
1. Connect your **PreSonus AudioBox 44VSL** via USB.
2. Double-click **`44vsl_setup.exe`** and click **Yes** on the Windows UAC Administrator prompt.
3. Click **Install / Repair**.
   The installer automatically:
   - Installs the WinUSB binding (`44vsl_winusb.inf`) for `VID_194F&PID_0102`.
   - Copies `44vsl_daemon.exe`, `44vsl_ui.exe`, `44vsl_asio.dll`, and `unins000.exe` to `C:\Program Files\AudioBox 44VSL Custom\`.
   - Registers `44vsl_asio.dll` in the Windows Registry for all 64-bit DAWs.
   - Creates **AudioBox 44VSL Control Panel** shortcuts on your **Desktop** and **Start Menu**.
   - Adds an uninstaller entry in **Windows Settings → Apps → Installed Apps**.

> **Note:** If Windows blocks unsigned INF installation due to strict local policy, you can bind `VID_194F&PID_0102` to **WinUSB** once using [Zadig](https://zadig.akeo.ie/) (*Options → List All Devices → AudioBox 44 VSL → WinUSB → Replace Driver*).

### Step 2 — Daily Usage *(Single Click)*
1. Double-click **AudioBox 44VSL Control Panel** on your Desktop (or `44vsl_ui.exe`).
   - `44vsl_ui.exe` automatically starts `44vsl_daemon.exe` silently in the background, places an icon in the **Windows System Tray**, and opens the Control Panel in your browser (`http://127.0.0.1:4400`).
   - If hardware is not connected, the daemon automatically runs in **Loopback** mode for IPC testing.
2. Open your DAW (**Reaper**, **Ableton Live**, **Studio One**, **Cubase**, or **FL Studio**):
   - Go to **Audio Preferences / Settings**.
   - Set Audio System to **ASIO**.
   - Select **`AudioBox 44VSL Custom`**.
3. To close both the UI and background engine cleanly, right-click the **44VSL** icon in the **System Tray → Exit**.

---

## Remote Control Over NetBird (Optional)

1. Ensure both your PC and mobile device are connected to the same **NetBird** mesh network.
2. In the Control Panel under **Settings → Remote / NetBird**, select **`Localhost + NetBird (100.x.x.x:4400)`**.
3. Enter an optional **PIN** for remote authentication and click **Save Bind**.
4. Restart `44vsl_ui.exe` (**System Tray → Exit**, then reopen), and navigate to `http://<PC-NetBird-IP>:4400` from your phone's browser.
   - Configuration is stored in `%APPDATA%\AudioBox44VSL\ui_config.json`.

---

## Building from Source (Developers)

### Prerequisites
- **Rust Toolchain** (MSVC x64, Windows 11)

### Build & Test Commands
```powershell
# 1. Run all unit tests (IPC, UAC2 Q8, ASIO vtable, DSP accuracy)
cargo test --workspace

# 2. Build release binaries (44vsl_daemon.exe, 44vsl_ui.exe, 44vsl_asio.dll)
cargo build --workspace --release

# 3. Build standalone GUI installer (44vsl_setup.exe)
cargo build -p installer --release
```

### Workspace Layout
```text
presonus_audiobox_44vsl_custom/
├── Cargo.toml                  # Workspace root
├── crates/
│   ├── shared-ipc/             # SPSC ring buffer, SharedHeader atomics, NamedEvent, MMCSS
│   ├── usb-daemon/             # WinUSB discovery, UAC2 control, Isoch loop, DSP & MIDI monitor
│   ├── asio-dll/               # IASIO COM vtable, IClassFactory, DLL registration
│   ├── ui-web/                 # Embedded HTTP Control Panel + System Tray + NetBird bind/PIN
│   └── installer/              # Standalone GUI installer & uninstaller (44vsl_setup.exe)
└── scripts/
    ├── register_asio.ps1       # Manual ASIO registration helper (optional)
    └── unregister_asio.ps1     # Manual ASIO unregistration helper (optional)
```

---

## Roadmap
- [x] **Windows 11 (x64)** — WinUSB + ASIO 2.3 + Web Control Panel + Standalone Installer
- [ ] **macOS** — CoreAudio / DriverKit support *(Coming Soon)*
- [ ] **Linux** — ALSA / PipeWire / JACK support *(Coming Soon)*

---

## Uninstall

- Open **Windows Settings → Apps → Installed Apps → AudioBox 44VSL Custom → Uninstall**, or
- Run `44vsl_setup.exe` and click **Uninstall**.
