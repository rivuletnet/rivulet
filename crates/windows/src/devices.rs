//! The network adapters Windows has devices for, and what drives them.
use crate::{net::wide_string, system::succeeded};
use std::{io, ptr};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        DIGCF_PRESENT, GUID_DEVCLASS_NET, HDEVINFO, SP_DEVINFO_DATA, SPDRP_SERVICE,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceRegistryPropertyW,
    },
    Foundation::{ERROR_INVALID_DATA, ERROR_NO_MORE_ITEMS, INVALID_HANDLE_VALUE},
};

/// A list of devices.
struct Devices(HDEVINFO);
impl Drop for Devices {
    fn drop(&mut self) {
        // SAFETY: a list this value owns, freed once.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

/// Whether any adapter there is, connected and enabled or not, runs on this driver.
pub fn drives_an_adapter(driver: &str) -> io::Result<bool> {
    // SAFETY: a device class, no enumerator and no window.
    let devices = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVCLASS_NET,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT,
        )
    };
    if devices == INVALID_HANDLE_VALUE as HDEVINFO {
        return Err(io::Error::last_os_error());
    }
    let devices = Devices(devices);
    for index in 0.. {
        let mut device = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..SP_DEVINFO_DATA::default()
        };
        // SAFETY: an open list and a structure that states its size.
        if let Err(e) = succeeded(unsafe { SetupDiEnumDeviceInfo(devices.0, index, &mut device) }) {
            return if e.raw_os_error() == Some(ERROR_NO_MORE_ITEMS as i32) {
                Ok(false)
            } else {
                Err(e)
            };
        }
        // Names of drivers have at most 256 characters; the last unit stays zero.
        let mut name = [0u16; 258];
        // SAFETY: a device of the list and a writable buffer of the size given.
        let read = succeeded(unsafe {
            SetupDiGetDeviceRegistryPropertyW(
                devices.0,
                &device,
                SPDRP_SERVICE,
                ptr::null_mut(),
                name.as_mut_ptr().cast(),
                (size_of_val(&name) - size_of::<u16>()) as u32,
                ptr::null_mut(),
            )
        });
        match read {
            // SAFETY: a buffer that ends in zero.
            Ok(()) if unsafe { wide_string(name.as_ptr()) }.eq_ignore_ascii_case(driver) => {
                return Ok(true);
            }
            Ok(()) => {}
            // The device has no driver.
            Err(e) if e.raw_os_error() == Some(ERROR_INVALID_DATA as i32) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::drives_an_adapter;

    #[test]
    fn a_driver_nothing_has_drives_nothing() {
        assert!(!drives_an_adapter("rivulet-no-such-driver").unwrap());
    }

    #[test]
    fn finds_the_driver_of_an_adapter() {
        // Server images can lack the VPN miniports. Ask Windows independently
        // for a driver of a present network device, even when disconnected.
        let output = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(r#"(Get-CimInstance Win32_PnPEntity -Filter "PNPClass = 'Net' AND Present = TRUE").Service"#)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let services = String::from_utf8_lossy(&output.stdout);
        let driver = services
            .lines()
            .find(|s| s.is_ascii() && s.bytes().any(|b| b.is_ascii_alphabetic()))
            .expect("a network adapter with a driver service");
        assert!(
            drives_an_adapter(&driver.to_ascii_lowercase()).unwrap(),
            "{driver}"
        );
        assert!(
            drives_an_adapter(&driver.to_ascii_uppercase()).unwrap(),
            "{driver}"
        );
    }
}
