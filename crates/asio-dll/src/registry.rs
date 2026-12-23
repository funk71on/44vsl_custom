use windows::core::{GUID, HRESULT, PCWSTR, w};
use windows::Win32::Foundation::{ERROR_SUCCESS, HMODULE, S_OK};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
};

pub const SELFREG_E_CLASS: HRESULT = HRESULT(0x8004_0201_u32 as i32);

/// Unique COM CLSID for `AudioBox 44VSL Custom` (`{4456534C-4153-494F-8000-0000194F0102}`).
pub const CLSID_44VSL_ASIO: GUID = GUID::from_u128(0x4456534C_4153_494F_8000_0000194F0102);
pub const CLSID_STR: &str = "{4456534C-4153-494F-8000-0000194F0102}";
pub const DRIVER_NAME: &str = "AudioBox 44VSL Custom";

pub fn register_server(hmodule: HMODULE) -> HRESULT {
    let Some(dll_path) = get_module_path(hmodule) else {
        return SELFREG_E_CLASS;
    };

    let clsid_subkey = format!("CLSID\\{CLSID_STR}");
    let inproc_subkey = format!("CLSID\\{CLSID_STR}\\InprocServer32");
    let asio_subkey = format!("SOFTWARE\\ASIO\\{DRIVER_NAME}");

    if !set_reg_sz(HKEY_CLASSES_ROOT, &clsid_subkey, None, DRIVER_NAME) {
        return SELFREG_E_CLASS;
    }
    if !set_reg_sz(HKEY_CLASSES_ROOT, &inproc_subkey, None, &dll_path) {
        return SELFREG_E_CLASS;
    }
    if !set_reg_sz(
        HKEY_CLASSES_ROOT,
        &inproc_subkey,
        Some("ThreadingModel"),
        "Both",
    ) {
        return SELFREG_E_CLASS;
    }
    if !set_reg_sz(HKEY_LOCAL_MACHINE, &asio_subkey, Some("CLSID"), CLSID_STR) {
        return SELFREG_E_CLASS;
    }
    if !set_reg_sz(
        HKEY_LOCAL_MACHINE,
        &asio_subkey,
        Some("Description"),
        DRIVER_NAME,
    ) {
        return SELFREG_E_CLASS;
    }

    S_OK
}

pub fn unregister_server() -> HRESULT {
    let clsid_subkey = to_wide_null(&format!("CLSID\\{CLSID_STR}"));
    let asio_subkey = to_wide_null(&format!("SOFTWARE\\ASIO\\{DRIVER_NAME}"));

    unsafe {
        let _ = RegDeleteTreeW(HKEY_CLASSES_ROOT, PCWSTR(clsid_subkey.as_ptr()));
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(asio_subkey.as_ptr()));
    }
    S_OK
}

fn get_module_path(hmodule: HMODULE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(hmodule, &mut buf) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn set_reg_sz(root: HKEY, subkey: &str, value_name: Option<&str>, data: &str) -> bool {
    let subkey_w = to_wide_null(subkey);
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
        return false;
    }

    let val_w = value_name.map(to_wide_null);
    let data_w = to_wide_null(data);
    let bytes = unsafe {
        std::slice::from_raw_parts(data_w.as_ptr() as *const u8, data_w.len() * 2)
    };

    let set_res = unsafe {
        RegSetValueExW(
            hkey,
            val_w.as_ref().map_or(w!(""), |v| PCWSTR(v.as_ptr())),
            0,
            REG_SZ,
            Some(bytes),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    set_res == ERROR_SUCCESS
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
