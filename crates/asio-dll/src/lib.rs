mod asio_types;
mod driver;
mod registry;

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::core::{GUID, HRESULT};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, E_NOINTERFACE, E_POINTER, HMODULE, S_FALSE, S_OK,
};
use windows::Win32::System::Com::IClassFactory;
use windows::core::Interface;

use crate::driver::ClassFactoryObject;
use crate::registry::{CLSID_44VSL_ASIO, SELFREG_E_CLASS};

const DLL_PROCESS_ATTACH: u32 = 1;

pub(crate) static MODULE_HANDLE: AtomicUsize = AtomicUsize::new(0);

#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst_dll: HMODULE,
    fdw_reason: u32,
    _lpv_reserved: *mut c_void,
) -> i32 {
    if fdw_reason == DLL_PROCESS_ATTACH {
        MODULE_HANDLE.store(hinst_dll.0 as usize, Ordering::Release);
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if ppv.is_null() || rclsid.is_null() || riid.is_null() {
            return E_POINTER;
        }
        *ppv = null_mut();
        if *rclsid != CLSID_44VSL_ASIO {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let iid = *riid;
        if iid != IClassFactory::IID
            && iid != GUID::from_u128(0x00000000_0000_0000_C000_000000000046)
        {
            return E_NOINTERFACE;
        }
        let factory = ClassFactoryObject::new_raw();
        *ppv = factory as *mut c_void;
        S_OK
    }))
    .unwrap_or(windows::Win32::Foundation::E_FAIL)
}

#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[no_mangle]
pub unsafe extern "system" fn DllRegisterServer() -> HRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let hmodule = HMODULE(MODULE_HANDLE.load(Ordering::Acquire) as *mut c_void);
        registry::register_server(hmodule)
    }))
    .unwrap_or(SELFREG_E_CLASS)
}

#[no_mangle]
pub unsafe extern "system" fn DllUnregisterServer() -> HRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(registry::unregister_server))
        .unwrap_or(SELFREG_E_CLASS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asio_types::{ASIO_TRUE, ASIOChannelInfo, ASE_NO_CLOCK, ASE_OK, ASIOST_INT32_LSB, IASIOVtbl};
    use crate::driver::AsioDriverObject;

    #[test]
    fn iasio_vtable_size_and_basic_queries() {
        assert_eq!(
            std::mem::size_of::<IASIOVtbl>(),
            24 * std::mem::size_of::<*const c_void>()
        );

        unsafe {
            let drv = AsioDriverObject::new_raw() as *mut c_void;
            let vtbl = &*(*(drv as *const *const IASIOVtbl));

            let mut name = [0i8; 32];
            (vtbl.getDriverName)(drv, name.as_mut_ptr());
            let cstr = std::ffi::CStr::from_ptr(name.as_ptr());
            assert_eq!(cstr.to_str().unwrap(), "AudioBox 44VSL Custom");

            let mut ins = 0i32;
            let mut outs = 0i32;
            assert_eq!((vtbl.getChannels)(drv, &mut ins, &mut outs), ASE_OK);
            assert_eq!((ins, outs), (4, 4));

            assert_eq!((vtbl.canSampleRate)(drv, 48_000.0), ASE_OK);
            assert_eq!((vtbl.canSampleRate)(drv, 192_000.0), ASE_NO_CLOCK);

            let mut info = ASIOChannelInfo {
                channel: 0,
                isInput: ASIO_TRUE,
                isActive: 0,
                channelGroup: 0,
                type_: 0,
                name: [0; 32],
            };
            assert_eq!((vtbl.getChannelInfo)(drv, &mut info), ASE_OK);
            assert_eq!(info.type_, ASIOST_INT32_LSB);

            assert_eq!((vtbl.Release)(drv), 0);
        }
    }
}
