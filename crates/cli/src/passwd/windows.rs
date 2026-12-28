use std::io::{self, Write};

/// Keeps the console from showing what is typed until dropped.
pub(super) struct EchoOff {
    _console: rivulet_windows::console::EchoOff,
}

impl EchoOff {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            _console: rivulet_windows::console::EchoOff::new()?,
        })
    }
}
impl Drop for EchoOff {
    fn drop(&mut self) {
        // The line's end was not shown either.
        let _ = writeln!(io::stderr());
    }
}
