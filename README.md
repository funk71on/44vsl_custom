# PreSonus AudioBox 44VSL — Custom User-Mode USB & ASIO Driver (Rust / Windows 11 x64)

## Build
```powershell
cargo test --workspace
cargo build --workspace --release
```
Release artifacts:
- `target\release\44vsl_daemon.exe`
- `target\release\44vsl_asio.dll`
- `target\release\44vsl_ui.exe`

## Control Panel GUI (`44vsl_ui.exe`)
Cukup double-click langsung kedua file di `target\release\` (tanpa parameter CLI):
1. Jalankan `44vsl_daemon.exe` — otomatis mendeteksi AudioBox 44VSL via WinUSB, atau otomatis masuk mode loopback jika hardware belum terpasang.
2. Jalankan `44vsl_ui.exe` — otomatis membuka Control Panel di browser (`http://127.0.0.1:4400`).
   UI membaca/menulis atomics `shared-ipc` (`Local\PreSonus44VSL_AudioSHM_v1`) tanpa mengganggu thread audio real-time.

## Windows 11 Registration (64-bit DAWs)
Run PowerShell **as Administrator**:
```powershell
.\scripts\register_asio.ps1
```
To unregister:
```powershell
.\scripts\unregister_asio.ps1
```

## Verification Checklist (Reaper / Ableton Live)
1. **Dry-Run / Loopback IPC Verification (no hardware required):**
   - Start daemon in loopback mode:
     `.\target\release\44vsl_daemon.exe --loopback`
   - Open **Reaper** (`Options > Preferences > Audio > Device`) or **Ableton Live** (`Settings > Audio`).
   - Select **Audio System: ASIO**, **ASIO Driver: AudioBox 44VSL Custom**.
   - Verify 4 Input channels (`44VSL In 1..4`) and 4 Output channels (`44VSL Out 1..4`) appear.
   - Arm a track monitoring `44VSL In 1` and play audio to `44VSL Out 1` — verify zero-glitch loopback audio and stable buffer switching at `64`, `128`, `256`, `512`, `1024`.
2. **Hardware Mode (AudioBox 44VSL bound to WinUSB via Zadig `VID_194F&PID_0102`):**
   - Start daemon:
     `.\target\release\44vsl_daemon.exe`
   - Confirm `Opened WinUSB device` and `Entering MMCSS Pro Audio isochronous loop...`.
   - Select `AudioBox 44VSL Custom` in Reaper / Ableton Live and test playback + recording at `44100`, `48000`, `88200`, `96000` Hz.
