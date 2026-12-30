//! OpenDisc domain core.
//!
//! Scoring, accounts, and authorization live here. HTTP adapters call this crate.
//! Persistence is embedded SQLite.

mod db;

pub use db::{Database, Error};

/// Handle the `/v1` adapter calls. Scoring and auth are not implemented yet.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Core;

impl Core {
    /// Create a domain core handle.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(test)]
mod tests {
    use super::Core;

    #[test]
    fn core_default_matches_new() {
        assert_eq!(Core::new(), Core);
    }
}
