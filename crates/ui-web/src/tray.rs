use std::mem::size_of;

use windows::core::{PCWSTR, w};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW, HICON, ICONINFO,
    MF_SEPARATOR, MF_STRING, MSG, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TrackPopupMenu, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK,
    WM_LBUTTONUP, WM_RBUTTONUP, WM_USER, WNDCLASSW,
};

const WM_TRAYICON: u32 = WM_USER + 1;
const ID_TRAY_OPEN: usize = 1001;
const ID_TRAY_EXIT: usize = 1002;

pub fn open_control_panel_url(url: &str) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", url])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

/// Runs the Windows System Tray message loop on the calling thread.
/// Left-click opens the web UI; right-click shows Open / Exit menu.
pub fn run_tray_loop(url: &'static str) {
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("PreSonus44VSL_TrayClass");

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            Default::default(),
            class_name,
            w!("AudioBox 44VSL Tray"),
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            Some(url.as_ptr() as *const _),
        )
        .unwrap_or_default();

        let hicon = create_44vsl_tray_icon();

        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: hicon,
            ..Default::default()
        };

        let tip: Vec<u16> = "AudioBox 44VSL Custom — Control Panel"
            .encode_utf16()
            .collect();
        let len = tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..len].copy_from_slice(&tip[..len]);

        let _ = Shell_NotifyIconW(NIM_ADD, &nid);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }

        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        if !hicon.is_invalid() {
            let _ = DestroyIcon(hicon);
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
        WM_TRAYICON => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                open_control_panel_url("http://127.0.0.1:4400");
            } else if event == WM_RBUTTONUP {
                show_context_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            if cmd == ID_TRAY_OPEN {
                open_control_panel_url("http://127.0.0.1:4400");
            } else if cmd == ID_TRAY_EXIT {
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

unsafe fn show_context_menu(hwnd: HWND) {
    let Ok(hmenu) = CreatePopupMenu() else {
        return;
    };
    let _ = AppendMenuW(
        hmenu,
        MF_STRING,
        ID_TRAY_OPEN,
        w!("Open AudioBox 44VSL Control Panel"),
    );
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(hmenu, MF_STRING, ID_TRAY_EXIT, w!("Exit"));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        hmenu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(hmenu);
}

/// Generates a crisp 32x32 BGRA studio-meter tray icon in memory (no external .ico file needed).
unsafe fn create_44vsl_tray_icon() -> HICON {
    const W: i32 = 32;
    const H: i32 = 32;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: W,
            biHeight: -H, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let hdc = CreateCompatibleDC(None);
    let hbm_color = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        .unwrap_or_default();

    if !bits_ptr.is_null() {
        let pixels = std::slice::from_raw_parts_mut(bits_ptr as *mut u32, (W * H) as usize);
        for y in 0..H {
            for x in 0..W {
                // Rounded dark slate badge (#141922) with cyan border (#38BDF8) and 4 meter bars
                let edge = x == 0 || y == 0 || x == W - 1 || y == H - 1;
                let corner = (x < 3 && y < 3)
                    || (x >= W - 3 && y < 3)
                    || (x < 3 && y >= H - 3)
                    || (x >= W - 3 && y >= H - 3);

                let color = if corner {
                    0x0000_0000
                } else if edge {
                    0xFF38_BDF8 // cyan border (ARGB)
                } else {
                    // 4 vertical audio level bars
                    let bar0 = (5..=8).contains(&x) && (12..=25).contains(&y);
                    let bar1 = (11..=14).contains(&x) && (7..=25).contains(&y);
                    let bar2 = (17..=20).contains(&x) && (10..=25).contains(&y);
                    let bar3 = (23..=26).contains(&x) && (15..=25).contains(&y);

                    if bar0 || bar1 || bar2 || bar3 {
                        if y < 10 {
                            0xFFF5_9E0B // amber peak
                        } else {
                            0xFF10_B981 // emerald green
                        }
                    } else {
                        0xFF14_1922 // dark studio slate
                    }
                };
                pixels[(y * W + x) as usize] = color;
            }
        }
    }

    let hbm_mask = CreateBitmap(W, H, 1, 1, None);
    let icon_info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon = CreateIconIndirect(&icon_info).unwrap_or_default();

    let _ = DeleteObject(hbm_mask);
    let _ = DeleteObject(hbm_color);
    let _ = DeleteDC(hdc);
    hicon
}
