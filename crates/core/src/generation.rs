//! Version identifiers for immutable configuration snapshots.
/// A configuration version. Engines advance from the current generation on each apply.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Generation(pub u64);
impl Generation {
    /// Returns the successor, or None if the counter is exhausted.
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}
