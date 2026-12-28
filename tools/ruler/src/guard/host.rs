//! Gate load generators on macOS before any setup or subprocess starts.

pub fn check(allow_macos_host: bool) -> Result<(), String> {
    if allow_macos_host {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        let vmm = std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "kern.hv_vmm_present"])
            .output()
            .ok()
            .filter(|output| output.status.success());
        macos_guest(vmm.as_ref().map(|output| output.stdout.as_slice()))
    }
    #[cfg(not(target_os = "macos"))]
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn macos_guest(vmm: Option<&[u8]>) -> Result<(), String> {
    let reason = match vmm
        .and_then(|value| std::str::from_utf8(value).ok())
        .map(str::trim)
    {
        Some("1") => return Ok(()),
        Some("0") => "this is a physical Mac",
        _ => "could not verify a macOS guest (kern.hv_vmm_present)",
    };
    Err(format!(
        "measurement refused: {reason}. Use a macOS test VM; \
         for an authorized host measurement pass --allow-macos-host"
    ))
}

#[cfg(test)]
#[test]
fn only_a_positive_hypervisor_signal_allows_measurement() {
    assert!(macos_guest(Some(b"1\n")).is_ok());
    assert!(
        macos_guest(Some(b"0\n"))
            .unwrap_err()
            .contains("physical Mac")
    );
    for value in [None, Some(b"unknown".as_slice()), Some(b"2"), Some(b"\xff")] {
        assert!(macos_guest(value).unwrap_err().contains("could not verify"));
    }
    assert!(check(true).is_ok());
}
