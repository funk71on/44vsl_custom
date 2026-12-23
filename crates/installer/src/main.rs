#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use windows::core::{PCWSTR, w};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH, HFONT};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    GetMessageW, GetSystemMetrics, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_YESNO,
    MessageBoxW, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL,
    SendMessageW, ShowWindow, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_SETFONT, WNDCLASSW,
    WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX, WS_SYSMENU, WS_VISIBLE,
};

const BIN_DAEMON: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "\\44vsl_daemon.exe"));
const BIN_UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "\\44vsl_ui.exe"));
const BIN_ASIO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "\\44vsl_asio.dll"));

const INSTALL_DIR: &str = r"C:\Program Files\AudioBox 44VSL Custom";
const DRIVER_NAME: &str = "AudioBox 44VSL Custom";
const CLSID_STR: &str = "{4456534C-4153-494F-8000-0000194F0102}";
const UNINSTALL_KEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\AudioBox44VSLCustom";

const ID_BTN_INSTALL: usize = 2001;
const ID_BTN_UNINSTALL: usize = 2002;
const ID_BTN_CLOSE: usize = 2003;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let is_uninstall_mode = args.iter().any(|a| a == "--uninstall");

    if !is_elevated() {
        relaunch_as_admin(is_uninstall_mode);
        return;
    }

    if is_uninstall_mode {
        match do_uninstall() {
            Ok(()) => msg_info(
                "AudioBox 44VSL Custom",
                "Driver dan Control Panel berhasil di-uninstall.",
            ),
            Err(e) => msg_err("Uninstall Gagal", &e),
        }
        return;
    }

    run_setup_window();
}

fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

fn relaunch_as_admin(uninstall: bool) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe_w = to_wide(&exe.to_string_lossy());
    let params_w = if uninstall {
        Some(to_wide("--uninstall"))
    } else {
        None
    };
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(exe_w.as_ptr()),
            params_w.as_ref().map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn run_setup_window() {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AudioBox44VSL_SetupWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut _),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let w = 460;
        let h = 230;
        let x = (GetSystemMetrics(SM_CXSCREEN) - w) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - h) / 2;

        let hwnd = CreateWindowExW(
            Default::default(),
            cls,
            w!("AudioBox 44VSL Custom — Installer"),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
            x,
            y,
            w,
            h,
            None,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);

        let mut msg = Default::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let title_lbl = CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("PreSonus AudioBox 44VSL Custom Driver\r\nUser-Mode WinUSB + ASIO + Control Panel\r\n\r\nFolder instalasi: C:\\Program Files\\AudioBox 44VSL Custom"),
                WS_CHILD | WS_VISIBLE,
                24,
                20,
                400,
                84,
                hwnd,
                None,
                hinst,
                None,
            )
            .unwrap_or_default();

            let btn_install = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                w!("Install / Repair"),
                WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
                24,
                128,
                145,
                38,
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::HMENU(ID_BTN_INSTALL as *mut _),
                hinst,
                None,
            )
            .unwrap_or_default();

            let btn_uninstall = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                w!("Uninstall"),
                WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                182,
                128,
                120,
                38,
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::HMENU(ID_BTN_UNINSTALL as *mut _),
                hinst,
                None,
            )
            .unwrap_or_default();

            let btn_close = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                w!("Close"),
                WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                316,
                128,
                105,
                38,
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::HMENU(ID_BTN_CLOSE as *mut _),
                hinst,
                None,
            )
            .unwrap_or_default();

            let font = windows::Win32::Graphics::Gdi::GetStockObject(
                windows::Win32::Graphics::Gdi::DEFAULT_GUI_FONT,
            );
            for ctrl in [title_lbl, btn_install, btn_uninstall, btn_close] {
                let _ = SendMessageW(ctrl, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
                let _ = HFONT(font.0);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            if id == ID_BTN_INSTALL {
                match do_install() {
                    Ok(()) => {
                        let launch = MessageBoxW(
                            hwnd,
                            w!("Instalasi selesai!\n\nDriver ASIO 'AudioBox 44VSL Custom' sudah terdaftar untuk semua DAW 64-bit, dan shortcut sudah dibuat di Desktop & Start Menu.\n\nBuka Control Panel sekarang?"),
                            w!("AudioBox 44VSL Custom — Sukses"),
                            MB_YESNO | MB_ICONINFORMATION,
                        );
                        if launch == IDYES {
                            let ui_exe = Path::new(INSTALL_DIR).join("44vsl_ui.exe");
                            let _ = std::process::Command::new(ui_exe).spawn();
                        }
                        PostQuitMessage(0);
                    }
                    Err(e) => msg_err("Instalasi Gagal", &e),
                }
            } else if id == ID_BTN_UNINSTALL {
                match do_uninstall() {
                    Ok(()) => {
                        msg_info(
                            "AudioBox 44VSL Custom",
                            "Driver, registry ASIO, dan shortcut berhasil dihapus.",
                        );
                        PostQuitMessage(0);
                    }
                    Err(e) => msg_err("Uninstall Gagal", &e),
                }
            } else if id == ID_BTN_CLOSE {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn stop_running_processes() {
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/IM", "44vsl_ui.exe", "/IM", "44vsl_daemon.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    std::thread::sleep(std::time::Duration::from_millis(250));
}

const WINUSB_INF_CONTENT: &str = r#"; PreSonus AudioBox 44VSL Custom - WinUSB Binding INF
[Version]
Signature   = "$Windows NT$"
Class       = USBDevice
ClassGUID   = {88BAE032-5A81-49f0-BC3D-A4FF138216D6}
Provider    = %ManufacturerName%
DriverVer   = 12/24/2026,1.0.0.0

[Manufacturer]
%ManufacturerName% = Standard,NTamd64

[Standard.NTamd64]
%DeviceName% = USB_Install, USB\VID_194F&PID_0102

[USB_Install]
Include = winusb.inf
Needs   = WINUSB.NT

[USB_Install.Services]
Include = winusb.inf
Needs   = WINUSB.NT.Services

[USB_Install.HW]
AddReg = Dev_AddReg

[Dev_AddReg]
HKR,,DeviceInterfaceGUIDs,0x10000,"{4456534C-4153-494F-8000-0000194F0102}"

[Strings]
ManufacturerName = "44vsl Custom"
DeviceName       = "PreSonus AudioBox 44VSL (WinUSB)"
"#;

fn do_install() -> Result<(), String> {
    if BIN_DAEMON.is_empty() || BIN_UI.is_empty() || BIN_ASIO.is_empty() {
        return Err("Embedded release binaries are empty. Build workspace in --release first.".into());
    }

    stop_running_processes();

    let dir = PathBuf::from(INSTALL_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Gagal membuat folder: {e}"))?;

    let daemon_dst = dir.join("44vsl_daemon.exe");
    let ui_dst = dir.join("44vsl_ui.exe");
    let asio_dst = dir.join("44vsl_asio.dll");
    let unins_dst = dir.join("unins000.exe");

    std::fs::write(&daemon_dst, BIN_DAEMON).map_err(|e| format!("Gagal menulis 44vsl_daemon.exe: {e}"))?;
    std::fs::write(&ui_dst, BIN_UI).map_err(|e| format!("Gagal menulis 44vsl_ui.exe: {e}"))?;
    std::fs::write(&asio_dst, BIN_ASIO).map_err(|e| format!("Gagal menulis 44vsl_asio.dll: {e}"))?;
    if let Ok(self_exe) = std::env::current_exe() {
        let _ = std::fs::copy(self_exe, &unins_dst);
    }

    // Install WinUSB INF binding for VID_194F&PID_0102
    let drv_dir = dir.join("driver");
    let _ = std::fs::create_dir_all(&drv_dir);
    let inf_path = drv_dir.join("44vsl_winusb.inf");
    if std::fs::write(&inf_path, WINUSB_INF_CONTENT).is_ok() {
        let _ = std::process::Command::new("pnputil")
            .args(["/add-driver", &inf_path.to_string_lossy(), "/install"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    // Register COM + ASIO
    let asio_path_str = asio_dst.to_string_lossy().to_string();
    set_reg_sz(HKEY_CLASSES_ROOT, &format!("CLSID\\{CLSID_STR}"), None, DRIVER_NAME)?;
    set_reg_sz(
        HKEY_CLASSES_ROOT,
        &format!("CLSID\\{CLSID_STR}\\InprocServer32"),
        None,
        &asio_path_str,
    )?;
    set_reg_sz(
        HKEY_CLASSES_ROOT,
        &format!("CLSID\\{CLSID_STR}\\InprocServer32"),
        Some("ThreadingModel"),
        "Both",
    )?;
    set_reg_sz(
        HKEY_LOCAL_MACHINE,
        &format!("SOFTWARE\\ASIO\\{DRIVER_NAME}"),
        Some("CLSID"),
        CLSID_STR,
    )?;
    set_reg_sz(
        HKEY_LOCAL_MACHINE,
        &format!("SOFTWARE\\ASIO\\{DRIVER_NAME}"),
        Some("Description"),
        DRIVER_NAME,
    )?;

    // Register Windows Add/Remove Programs (Apps & Features)
    let unins_cmd = format!("\"{}\" --uninstall", unins_dst.to_string_lossy());
    set_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, Some("DisplayName"), DRIVER_NAME)?;
    set_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, Some("Publisher"), "AudioBox 44VSL Custom")?;
    set_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, Some("DisplayVersion"), "0.1.0")?;
    set_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, Some("UninstallString"), &unins_cmd)?;
    set_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, Some("InstallLocation"), INSTALL_DIR)?;

    // Create Desktop & Start Menu shortcuts
    let ui_str = ui_dst.to_string_lossy();
    let ps = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $d = [Environment]::GetFolderPath('Desktop'); \
         $s = [Environment]::GetFolderPath('CommonPrograms'); \
         foreach ($p in @(\"$d\\AudioBox 44VSL Control Panel.lnk\", \"$s\\AudioBox 44VSL Control Panel.lnk\")) {{ \
           $sc = $ws.CreateShortcut($p); \
           $sc.TargetPath = '{ui_str}'; \
           $sc.WorkingDirectory = '{INSTALL_DIR}'; \
           $sc.Save() \
         }}"
    );
    let _ = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps])
        .creation_flags(CREATE_NO_WINDOW)
        .status();

    Ok(())
}

fn do_uninstall() -> Result<(), String> {
    stop_running_processes();

    let inf_path = PathBuf::from(INSTALL_DIR)
        .join("driver")
        .join("44vsl_winusb.inf");
    if inf_path.exists() {
        let _ = std::process::Command::new("pnputil")
            .args(["/delete-driver", &inf_path.to_string_lossy(), "/uninstall", "/force"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    unsafe {
        let _ = RegDeleteTreeW(HKEY_CLASSES_ROOT, PCWSTR(to_wide(&format!("CLSID\\{CLSID_STR}")).as_ptr()));
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(to_wide(&format!("SOFTWARE\\ASIO\\{DRIVER_NAME}")).as_ptr()));
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(to_wide(UNINSTALL_KEY).as_ptr()));
    }

    let ps = "\
        $d = [Environment]::GetFolderPath('Desktop'); \
        $s = [Environment]::GetFolderPath('CommonPrograms'); \
        Remove-Item -Force -ErrorAction SilentlyContinue \"$d\\AudioBox 44VSL Control Panel.lnk\", \"$s\\AudioBox 44VSL Control Panel.lnk\"";
    let _ = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", ps])
        .creation_flags(CREATE_NO_WINDOW)
        .status();

    let dir = PathBuf::from(INSTALL_DIR);
    if dir.exists() {
        for f in ["44vsl_daemon.exe", "44vsl_ui.exe", "44vsl_asio.dll"] {
            let _ = std::fs::remove_file(dir.join(f));
        }
        // If running from unins000.exe inside INSTALL_DIR, schedule folder cleanup after exit.
        let _ = std::process::Command::new("cmd")
            .args(["/C", "timeout /T 2 /NOBREAK > NUL & rmdir /S /Q \"C:\\Program Files\\AudioBox 44VSL Custom\""])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }

    Ok(())
}

fn set_reg_sz(root: HKEY, subkey: &str, name: Option<&str>, val: &str) -> Result<(), String> {
    let subkey_w = to_wide(subkey);
    let mut hkey = HKEY::default();
    let res = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if res != ERROR_SUCCESS {
        return Err(format!("RegCreateKeyExW failed for {subkey}: {res:?}"));
    }
    let name_w = name.map(to_wide);
    let val_w = to_wide(val);
    let bytes = unsafe { std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2) };
    let set_res = unsafe {
        RegSetValueExW(
            hkey,
            name_w.as_ref().map_or(w!(""), |v| PCWSTR(v.as_ptr())),
            0,
            REG_SZ,
            Some(bytes),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if set_res != ERROR_SUCCESS {
        return Err(format!("RegSetValueExW failed for {subkey}: {set_res:?}"));
    }
    Ok(())
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn msg_info(title: &str, text: &str) {
    let t = to_wide(title);
    let m = to_wide(text);
    unsafe {
        MessageBoxW(None, PCWSTR(m.as_ptr()), PCWSTR(t.as_ptr()), MB_OK | MB_ICONINFORMATION);
    }
}

fn msg_err(title: &str, text: &str) {
    let t = to_wide(title);
    let m = to_wide(text);
    unsafe {
        MessageBoxW(None, PCWSTR(m.as_ptr()), PCWSTR(t.as_ptr()), MB_OK | MB_ICONERROR);
    }
}
