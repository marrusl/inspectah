//! Defaults the scan decides and refine only displays.
//!
//! The scan records host facts and, where a fact should not reach the
//! image as it stands, the default that narrows it. Refine applies only
//! the operator's edits on top and never recomputes a default here. The
//! machine-state class's table is in [`crate::machine_state`].
//!
//! - [`ownership`]: the ownership default.
//! - [`reasons`]: why a default is what it is ([`reasons::DefaultReason`])
//!   and why a row is locked ([`reasons::LockReason`]), as typed data whose
//!   sentences live in the catalog, never in the snapshot.

pub mod ownership;
pub mod reasons;

pub use ownership::ownership_clamp;
