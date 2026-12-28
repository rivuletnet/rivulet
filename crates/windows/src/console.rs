//! The console and the standard streams.
use crate::system::succeeded;
use std::{
    fs::File,
    io,
    os::windows::io::AsRawHandle,
    sync::{Mutex, PoisonError},
};
use windows_sys::Win32::System::Console::{
    CONSOLE_SCREEN_BUFFER_INFO, ENABLE_ECHO_INPUT, GetConsoleMode, GetConsoleScreenBufferInfo,
    STD_ERROR_HANDLE, SetConsoleMode, SetStdHandle,
};

/// Keeps the console from showing what is typed until dropped.
#[derive(Debug)]
pub struct EchoOff {
    saved: u32,
}
impl EchoOff {
    /// Fails when the standard input is not a console.
    pub fn new() -> io::Result<Self> {
        let mut saved = 0;
        let input = io::stdin().as_raw_handle();
        // SAFETY: the standard input's handle and a place for the mode.
        succeeded(unsafe { GetConsoleMode(input, &mut saved) })?;
        // SAFETY: as above.
        succeeded(unsafe { SetConsoleMode(input, saved & !ENABLE_ECHO_INPUT) })?;
        Ok(Self { saved })
    }
}
impl Drop for EchoOff {
    fn drop(&mut self) {
        // SAFETY: the standard input's handle.
        unsafe { SetConsoleMode(io::stdin().as_raw_handle(), self.saved) };
    }
}

/// The columns the console window of the standard output shows.
#[must_use]
pub fn columns() -> Option<usize> {
    let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
    // SAFETY: the standard output's handle and a place for the answer.
    succeeded(unsafe { GetConsoleScreenBufferInfo(io::stdout().as_raw_handle(), &mut info) })
        .ok()?;
    usize::try_from(info.srWindow.Right - info.srWindow.Left + 1).ok()
}

/// Sends what this process writes to its standard error to `file`.
pub fn replace_stderr(file: File) -> io::Result<()> {
    static CURRENT: Mutex<Option<File>> = Mutex::new(None);
    // The standard library asks for the handle at every write, under this
    // lock: nobody uses the file replaced here after it is closed.
    let _writers = io::stderr().lock();
    let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: an open file, which stays open while it is the standard error.
    succeeded(unsafe { SetStdHandle(STD_ERROR_HANDLE, file.as_raw_handle()) })?;
    *current = Some(file);
    Ok(())
}
