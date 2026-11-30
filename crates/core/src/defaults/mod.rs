//! Defaults the scan decides and refine only displays.
//!
//! The scan records host facts and, where a fact should not reach the
//! image as it stands, the default that narrows it. Refine applies only
//! the operator's edits on top and never recomputes a default here. The
//! machine-state class's table is in [`crate::machine_state`].
//!
//! - [`leaves`]: which added packages a scan records as explicit, read by
//!   the `installed_with` rule on one host and in a fleet.
//! - [`ownership`]: the ownership default.
//! - [`tables`]: the unit name lists the rules read.
//! - [`rules`]: one rule per row of the single-host defaults table, each a
//!   function from a row's facts to a [`rules::Candidate`], and
//!   [`rules::resolve`], which gives a row one disposition. Pipeline's
//!   `decide_host` fills the facts and applies the result.
//! - [`reasons`]: why a default is what it is ([`reasons::DefaultReason`])
//!   and why a row is locked ([`reasons::LockReason`]), as typed data whose
//!   sentences live in the catalog, never in the snapshot.

pub mod leaves;
pub mod ownership;
pub mod reasons;
pub mod rules;
pub mod tables;

pub use ownership::ownership_clamp;
