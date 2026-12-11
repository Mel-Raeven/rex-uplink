//! Client for the Rex server's control API and terminal data streams.

pub mod control;
pub mod data;
pub mod socket;
pub mod types;

pub use control::{Control, RexError};
pub use data::TermData;
pub use types::*;
