use std::mem::size_of;

use windows::core::{GUID, PCWSTR, w};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, DIREG_DEV, DICS_FLAG_GLOBAL,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceInterfaceDetailW,
    SetupDiOpenDevRegKey,
};
use windows::Win32::Devices::Usb::{
    USB_INTERFACE_DESCRIPTOR, WINUSB_INTERFACE_HANDLE, WINUSB_PIPE_INFORMATION,
    WINUSB_SETUP_PACKET, WinUsb_ControlTransfer, WinUsb_Free, WinUsb_GetAssociatedInterface,
    WinUsb_Initialize, WinUsb_QueryInterfaceSettings, WinUsb_QueryPipe,
    WinUsb_SetCurrentAlternateSetting,
};
use windows::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::Win32::System::Com::CLSIDFromString;
use windows::Win32::System::Registry::{HKEY, KEY_READ, REG_VALUE_TYPE, RegCloseKey, RegQueryValueExW};

use crate::error::DaemonError;

/// Standard USB Device Interface GUID ({A5DCBF10-6530-11D2-901F-00C04FB951ED}).
const GUID_DEVINTERFACE_USB_DEVICE: GUID =
    GUID::from_u128(0xA5DCBF10_6530_11D2_901F_00C04FB951ED);

/// RAII wrapper around a WinUSB device handle (`HANDLE` + `WINUSB_INTERFACE_HANDLE`).
pub struct WinUsbDevice {
    device_handle: HANDLE,
    winusb_handle: WINUSB_INTERFACE_HANDLE,
    pub device_path: String,
}

unsafe impl Send for WinUsbDevice {}
unsafe impl Sync for WinUsbDevice {}

impl WinUsbDevice {
    /// Discovers and opens the PreSonus AudioBox 44VSL (`VID_194F&PID_0102`) bound to WinUSB.
    pub fn open_44vsl(vid: u16, pid: u16) -> Result<Self, DaemonError> {
        let vid_pid_pattern = format!("VID_{vid:04X}&PID_{pid:04X}");

        // 1. Check device-specific WinUSB interface GUIDs from registry (Zadig).
        if let Some(guid) = find_winusb_interface_guid(&vid_pid_pattern) {
            if let Ok(dev) = open_by_interface_guid(&guid, &vid_pid_pattern) {
                return Ok(dev);
            }
        }

        // 2. Fallback to standard USB device interface GUID.
        if let Ok(dev) = open_by_interface_guid(&GUID_DEVINTERFACE_USB_DEVICE, &vid_pid_pattern) {
            return Ok(dev);
        }

        Err(DaemonError::DeviceNotFound { vid, pid })
    }

    /// Returns the primary `WINUSB_INTERFACE_HANDLE` (Audio Control interface 0).
    #[inline]
    pub fn handle(&self) -> WINUSB_INTERFACE_HANDLE {
        self.winusb_handle
    }

    /// Acquires an associated interface handle (e.g., AudioStreaming OUT = 0, IN = 1).
    pub fn get_associated_interface(
        &self,
        associated_index: u8,
    ) -> Result<AssociatedInterface, DaemonError> {
        let mut assoc = WINUSB_INTERFACE_HANDLE::default();
        unsafe {
            WinUsb_GetAssociatedInterface(self.winusb_handle, associated_index, &mut assoc)?;
        }
        Ok(AssociatedInterface { handle: assoc })
    }

    /// Performs a synchronous UAC2 / USB control transfer on endpoint 0.
    pub fn control_transfer(
        &self,
        setup: WINUSB_SETUP_PACKET,
        buffer: Option<&mut [u8]>,
    ) -> Result<u32, DaemonError> {
        let mut transferred: u32 = 0;
        unsafe {
            WinUsb_ControlTransfer(
                self.winusb_handle,
                setup,
                buffer,
                Some(&mut transferred),
                None,
            )?;
        }
        Ok(transferred)
    }
}

impl Drop for WinUsbDevice {
    fn drop(&mut self) {
        unsafe {
            let _ = WinUsb_Free(self.winusb_handle);
            let _ = CloseHandle(self.device_handle);
        }
    }
}

/// RAII wrapper for an associated WinUSB interface handle.
pub struct AssociatedInterface {
    handle: WINUSB_INTERFACE_HANDLE,
}

unsafe impl Send for AssociatedInterface {}

impl AssociatedInterface {
    #[inline]
    pub fn handle(&self) -> WINUSB_INTERFACE_HANDLE {
        self.handle
    }

    pub fn set_alternate_setting(&self, alt_setting: u8) -> Result<(), DaemonError> {
        unsafe { WinUsb_SetCurrentAlternateSetting(self.handle, alt_setting)? };
        Ok(())
    }

    pub fn query_interface_settings(
        &self,
        alt_setting: u8,
    ) -> Result<USB_INTERFACE_DESCRIPTOR, DaemonError> {
        let mut desc = USB_INTERFACE_DESCRIPTOR::default();
        unsafe { WinUsb_QueryInterfaceSettings(self.handle, alt_setting, &mut desc)? };
        Ok(desc)
    }

    pub fn query_pipe(
        &self,
        alt_setting: u8,
        pipe_index: u8,
    ) -> Result<WINUSB_PIPE_INFORMATION, DaemonError> {
        let mut pipe = WINUSB_PIPE_INFORMATION::default();
        unsafe { WinUsb_QueryPipe(self.handle, alt_setting, pipe_index, &mut pipe)? };
        Ok(pipe)
    }
}

impl Drop for AssociatedInterface {
    fn drop(&mut self) {
        unsafe {
            let _ = WinUsb_Free(self.handle);
        }
    }
}

/// Searches present USB devices for `vid_pid_pattern` and reads its `DeviceInterfaceGUIDs`.
fn find_winusb_interface_guid(vid_pid_pattern: &str) -> Option<GUID> {
    let dev_info = unsafe {
        SetupDiGetClassDevsW(
            None,
            w!("USB"),
            None,
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        )
    }
    .ok()?;

    let _guard = DevInfoGuard(dev_info);
    let mut index = 0u32;
    let mut dev_data = SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };

    while unsafe { SetupDiEnumDeviceInfo(dev_info, index, &mut dev_data) }.is_ok() {
        index += 1;

        let mut id_buf = [0u16; 512];
        if unsafe { SetupDiGetDeviceInstanceIdW(dev_info, &dev_data, Some(&mut id_buf), None) }
            .is_ok()
        {
            let instance_id = utf16_z_to_string(&id_buf);
            if instance_id
                .to_ascii_uppercase()
                .contains(vid_pid_pattern)
            {
                let hkey: HKEY = unsafe {
                    SetupDiOpenDevRegKey(
                        dev_info,
                        &dev_data,
                        DICS_FLAG_GLOBAL.0,
                        0,
                        DIREG_DEV,
                        KEY_READ.0,
                    )
                }
                .ok()?;

                let mut reg_type = REG_VALUE_TYPE::default();
                let mut guid_buf = [0u8; 512];
                let mut guid_len = guid_buf.len() as u32;
                let status = unsafe {
                    RegQueryValueExW(
                        hkey,
                        w!("DeviceInterfaceGUIDs"),
                        None,
                        Some(&mut reg_type),
                        Some(guid_buf.as_mut_ptr()),
                        Some(&mut guid_len),
                    )
                };
                unsafe {
                    let _ = RegCloseKey(hkey);
                }

                if status.is_ok() && guid_len >= 2 {
                    let u16_slice = unsafe {
                        std::slice::from_raw_parts(
                            guid_buf.as_ptr() as *const u16,
                            (guid_len as usize) / 2,
                        )
                    };
                    let guid_str = utf16_z_to_string(u16_slice);
                    let wide: Vec<u16> = guid_str.encode_utf16().chain(std::iter::once(0)).collect();
                    if let Ok(guid) = unsafe { CLSIDFromString(PCWSTR(wide.as_ptr())) } {
                        return Some(guid);
                    }
                }
            }
        }
    }

    None
}

fn open_by_interface_guid(guid: &GUID, vid_pid_pattern: &str) -> Result<WinUsbDevice, DaemonError> {
    let dev_info = unsafe {
        SetupDiGetClassDevsW(
            Some(guid),
            None,
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    }?;
    let _guard = DevInfoGuard(dev_info);

    let mut index = 0u32;
    loop {
        let mut iface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInterfaces(dev_info, None, guid, index, &mut iface_data) }
            .is_err()
        {
            break;
        }
        index += 1;

        let mut required_size = 0u32;
        let _ = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &iface_data,
                None,
                0,
                Some(&mut required_size),
                None,
            )
        };
        if required_size == 0 {
            continue;
        }

        let mut buffer = vec![0u8; required_size as usize];
        let detail_ptr = buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        unsafe {
            (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        }

        if unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &iface_data,
                Some(detail_ptr),
                required_size,
                None,
                None,
            )
        }
        .is_err()
        {
            continue;
        }

        let path_ptr = unsafe { (*detail_ptr).DevicePath.as_ptr() };
        let path_wide = unsafe {
            let mut len = 0usize;
            while *path_ptr.add(len) != 0 {
                len += 1;
            }
            std::slice::from_raw_parts(path_ptr, len + 1)
        };
        let path_str = utf16_z_to_string(path_wide);

        if !path_str.to_ascii_uppercase().contains(vid_pid_pattern) {
            continue;
        }

        let device_handle = unsafe {
            CreateFileW(
                PCWSTR(path_wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                None,
            )
        };

        let Ok(device_handle) = device_handle else {
            continue;
        };
        if device_handle == INVALID_HANDLE_VALUE {
            continue;
        }

        let mut winusb_handle = WINUSB_INTERFACE_HANDLE::default();
        let init_res = unsafe { WinUsb_Initialize(device_handle, &mut winusb_handle) };
        if let Err(e) = init_res {
            unsafe {
                let _ = CloseHandle(device_handle);
            }
            return Err(DaemonError::Win32(e));
        }

        return Ok(WinUsbDevice {
            device_handle,
            winusb_handle,
            device_path: path_str,
        });
    }

    Err(DaemonError::DeviceNotFound {
        vid: shared_ipc::VENDOR_ID,
        pid: shared_ipc::PRODUCT_ID,
    })
}

struct DevInfoGuard(windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO);

impl Drop for DevInfoGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 .0 != 0 {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

fn utf16_z_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}
