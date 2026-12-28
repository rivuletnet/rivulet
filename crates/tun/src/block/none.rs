//! Nothing here keeps rules for a service that does not run.
use crate::{BlockRules, Error};
use std::io;

/// Never made: this system has nothing that keeps rules for a service that
/// does not run.
#[derive(Debug)]
pub enum Block {}

impl Block {
    /// Not on this system.
    pub fn set(&self, _: &BlockRules) -> Result<(), Error> {
        match *self {}
    }

    /// Not on this system.
    pub fn clear(&self) -> io::Result<()> {
        match *self {}
    }

    /// Not on this system.
    pub fn present(&self) -> io::Result<bool> {
        match *self {}
    }
}

pub(crate) fn own_interface() -> Option<u32> {
    None
}
