//! `since`: what changed on this machine, and what could have changed one
//! command. The binary is a thin wrapper; the parts are here so the tests can
//! reach them.

pub mod cli;
pub mod ctx;
pub mod links;
pub mod merge;
pub mod model;
pub mod output;
pub mod redact;
pub mod snapshot;
pub mod sources;
pub mod trace;
pub mod when;
pub mod win;

/// xorshift, for tests that throw random bytes at the parsers.
#[cfg(test)]
pub(crate) fn rng(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}
