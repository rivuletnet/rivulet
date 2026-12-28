//! `rivulet passwd`: hashes a password for the `control` section.
use crate::{Failure, print};
use std::io::{self, BufRead, IsTerminal, Write};

#[cfg_attr(unix, path = "passwd/unix.rs")]
#[cfg_attr(windows, path = "passwd/windows.rs")]
mod imp;

/// Reads a line without its line ending.
fn read_line(input: &mut impl BufRead) -> Result<String, Failure> {
    let mut line = String::new();
    input
        .read_line(&mut line)
        .map_err(|e| Failure::new(format!("cannot read the password: {e}")))?;
    let trimmed = line.strip_suffix('\n').unwrap_or(&line);
    Ok(trimmed.strip_suffix('\r').unwrap_or(trimmed).to_owned())
}

/// Prompts on standard error and reads a line with echo turned off.
fn prompt(message: &str) -> Result<String, Failure> {
    let stdin = io::stdin();
    let _ = write!(io::stderr(), "{message}");
    let _ = io::stderr().flush();
    let quiet =
        imp::EchoOff::new().map_err(|e| Failure::new(format!("cannot turn off echo: {e}")))?;
    let line = read_line(&mut stdin.lock());
    drop(quiet);
    line
}

/// Reads a secret someone was told: asked for on a terminal, a line of
/// standard input otherwise.
pub(crate) fn ask(message: &str) -> Result<String, Failure> {
    if io::stdin().is_terminal() {
        prompt(message)
    } else {
        read_line(&mut io::stdin().lock())
    }
}

/// Reads a password (twice on a terminal) and prints its hash.
pub(crate) fn run(json: bool) -> Result<(), Failure> {
    let password = if io::stdin().is_terminal() {
        let first = prompt("Password: ")?;
        if prompt("Repeat: ")? != first {
            return Err(Failure::new("the passwords do not match"));
        }
        first
    } else {
        read_line(&mut io::stdin().lock())?
    };
    if password.is_empty() {
        return Err(Failure::new("the password is empty"));
    }
    let hash = rivulet_control::hash_password(&password);
    if json {
        print(&format!(
            "{}\n",
            serde_json::json!({ "password_hash": hash })
        ))
    } else {
        print(&format!("{hash}\n"))
    }
}
