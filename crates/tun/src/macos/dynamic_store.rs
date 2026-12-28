//! Read-only helpers for configd's network state.
use crate::Error;
use core_foundation::{
    base::{CFType, TCFType},
    dictionary::CFDictionary,
    string::CFString,
};
use std::{ffi::CStr, io, ptr};
use system_configuration_sys::dynamic_store::SCDynamicStoreCopyValue;

#[link(name = "SystemConfiguration", kind = "framework")]
unsafe extern "C" {
    fn SCError() -> i32;
    fn SCErrorString(status: i32) -> *const std::ffi::c_char;
}

pub(super) type Dict = CFDictionary<CFString, CFType>;

pub(super) fn sc_error(step: &'static str) -> Error {
    // SAFETY: retrieves the last status and its static C string.
    let (status, message) = unsafe {
        let status = SCError();
        let message = SCErrorString(status);
        let message = if message.is_null() {
            format!("SystemConfiguration status {status}")
        } else {
            CStr::from_ptr(message).to_string_lossy().into_owned()
        };
        (status, message)
    };
    let kind = if status == 1003 {
        io::ErrorKind::PermissionDenied
    } else {
        io::ErrorKind::Other
    };
    Error::sys(step, io::Error::new(kind, message))
}

pub(super) fn dictionary(path: &str, step: &'static str) -> Result<Option<Dict>, Error> {
    let path = CFString::new(path);
    // SAFETY: null selects the default session and path is a valid string.
    let value = unsafe { SCDynamicStoreCopyValue(ptr::null(), path.as_concrete_TypeRef()) };
    if value.is_null() {
        // SAFETY: reads the last status on this thread. NoKey is normal while offline.
        return match unsafe { SCError() } {
            0 | 1004 => Ok(None),
            _ => Err(sc_error(step)),
        };
    }
    // SAFETY: the Copy function returned an owned CF object.
    let value = unsafe { CFType::wrap_under_create_rule(value) };
    value
        .downcast_into::<CFDictionary>()
        .map(typed_dictionary)
        .map(Some)
        .ok_or_else(|| Error::sys(step, io::Error::other("expected a dictionary")))
}

pub(super) fn typed_dictionary(dict: CFDictionary) -> Dict {
    // SAFETY: callers checked the CF type of a system or property list dictionary.
    unsafe { Dict::wrap_under_get_rule(dict.as_concrete_TypeRef()) }
}

pub(super) fn string(dict: &Dict, key: &str) -> Option<String> {
    dict.find(CFString::new(key))?
        .downcast::<CFString>()
        .map(|s| s.to_string())
}

pub(super) fn primary_services(step: &'static str) -> Result<Vec<(String, Option<String>)>, Error> {
    let mut services = Vec::new();
    for family in ["IPv4", "IPv6"] {
        if let Some(value) = dictionary(&format!("State:/Network/Global/{family}"), step)?
            && let Some(id) = string(&value, "PrimaryService")
            && !services.iter().any(|(seen, _)| *seen == id)
        {
            services.push((id, string(&value, "PrimaryInterface")));
        }
    }
    Ok(services)
}
