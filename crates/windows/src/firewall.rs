//! Rules of the Windows firewall, which turns connections from other computers
//! away unless one lets them in. It asks the user about a program that listens,
//! but never about a service.
use std::{io, os::windows::process::CommandExt, path::Path, process::Command};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Lets other computers connect to `port` of `program`, on every kind of
/// network. The rule stays until [`remove`]; only administrators may add one.
pub fn allow_tcp(name: &str, program: &Path, port: u16) -> io::Result<()> {
    netsh(&[
        "add",
        "rule",
        &format!("name={name}"),
        "dir=in",
        "action=allow",
        "protocol=TCP",
        &format!("localport={port}"),
        &format!("program={}", program.display()),
    ])
}

/// Removes the rules called `name`. Succeeds when there are none.
pub fn remove(name: &str) -> io::Result<()> {
    let name = format!("name={name}");
    netsh(&["delete", "rule", &name]).or_else(|e| {
        // It fails without one, too, and tells the reason only in words.
        if netsh(&["show", "rule", &name]).is_err() {
            Ok(())
        } else {
            Err(e)
        }
    })
}

/// The tool of the system for this. The interface behind it is COM's.
fn netsh(args: &[&str]) -> io::Result<()> {
    let output = Command::new(crate::system::system_dir()?.join("netsh.exe"))
        .args(["advfirewall", "firewall"])
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stdout);
    Err(io::Error::other(format!("netsh: {}", said.trim())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_is_added_and_removed() {
        if !crate::user::is_elevated() {
            return;
        }
        let name = format!("Rivulet test {}", std::process::id());
        let there = || netsh(&["show", "rule", &format!("name={name}")]).is_ok();
        remove(&name).unwrap();
        allow_tcp(&name, &std::env::current_exe().unwrap(), 27843).unwrap();
        assert!(there());
        remove(&name).unwrap();
        assert!(!there());
        remove(&name).unwrap();
    }
}
