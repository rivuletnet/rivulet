use rustix::termios::{self, LocalModes, OptionalActions, Termios};
use std::io;

/// Keeps the terminal from showing what is typed until dropped.
pub(super) struct EchoOff(Termios);

impl EchoOff {
    pub fn new() -> io::Result<Self> {
        let stdin = io::stdin();
        let saved = termios::tcgetattr(&stdin)?;
        let mut quiet = saved.clone();
        quiet.local_modes.remove(LocalModes::ECHO);
        quiet.local_modes.insert(LocalModes::ECHONL);
        termios::tcsetattr(&stdin, OptionalActions::Flush, &quiet)?;
        Ok(Self(saved))
    }
}
impl Drop for EchoOff {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(io::stdin(), OptionalActions::Flush, &self.0);
    }
}
