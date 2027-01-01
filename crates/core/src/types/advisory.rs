//! The two advisory sets. An advisory is a message to the operator, not a
//! disposition, and a type cannot be in both sets:
//!
//! - [`ReportAdvisory`]: a finding with nothing to carry, stored in the
//!   snapshot inside `Disposition::Informational`.
//! - [`CarryAdvisory`]: a warning about a row that has a decision,
//!   computed from facts the row already holds and never stored.
//!
//! Both are wire keys plus typed fields; each surface reads the label and
//! the sentence from the catalog. Moving a type from one set to the other
//! is a code change made on purpose.

use serde::{Deserialize, Serialize};

use super::account_name::AccountName;
use super::ownership::{AccountRef, AccountSource, Mode};
use super::units::UnitAction;

/// A finding with nothing to carry. Stored in the snapshot, inside
/// `Disposition::Informational`. `rationale` is stored English text, as
/// today.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportAdvisory {
    pub advisory_type: ReportAdvisoryType,
    pub rationale: String,
}

impl ReportAdvisory {
    /// An advisory of `advisory_type` with `rationale`.
    pub fn new(advisory_type: ReportAdvisoryType, rationale: impl Into<String>) -> Self {
        Self {
            advisory_type,
            rationale: rationale.into(),
        }
    }
}

/// The kinds of report advisory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportAdvisoryType {
    CrossTreeSymlink,
    Modernization,
    /// The collector found the file but could not capture its content:
    /// it was over the size cap, unreadable, or not text. The entry keeps
    /// no content, so it must never be materialized; an empty copy would
    /// replace the file on the image with nothing.
    ContentNotCaptured,
    /// A link under `/etc/systemd/user/<unit>.wants/` or `.requires/` to
    /// an administrator's user unit in `/etc/systemd/user`: what
    /// `systemctl --global enable` leaves. The link is recorded, never
    /// copied; the Containerfile runs the command again when the unit file
    /// is carried ([`crate::types::config::UserUnitEnablement`]).
    UserUnitEnablement,
}

/// A warning about a row that has a decision. Computed, not stored: each
/// is derived from facts the row holds, so it cannot disagree with them.
/// Host counts are numbers of hosts; host lists are host names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "key", rename_all = "snake_case", deny_unknown_fields)]
pub enum CarryAdvisory {
    /// The file replaces a vendor unit of the same name.
    FullShadow,
    /// The unit's /etc files add links its package's unit does not make,
    /// and the image enables it.
    AddsLinks,
    /// A unit it enables through `Also=` is not enabled.
    AlsoMemberOff,
    /// The plan refuses this command (§ 10.3 of the units spec).
    TargetNeedsUnit { action: UnitAction },
    /// The image enables this instance, and inspectah does not know what it
    /// reads.
    InstanceReadsUnknown,
    /// A configuration path the instance reads was staged from a scan
    /// with no redaction, or holds a value redaction flagged and kept.
    InstanceConfigUnchecked { path: String },
    /// Enabling may start the instance before its data under /var exists.
    InstanceDataUnderVar { paths: Vec<String> },
    /// Redaction flagged a value in the row's text and could not resolve it.
    UnresolvedRedactionHint,
    /// The winning variant is tied with `tied_count` others.
    TiedWinner {
        winner_hosts_list: Vec<String>,
        winner_hosts: u32,
        total: u32,
        tied_count: u32,
    },
    /// The winning variant is held by fewer than half the hosts.
    MinorityWinner { winner_hosts: u32, total: u32 },
    /// `winner_hosts` of `total` hosts have the carried payload.
    PayloadDiffers { winner_hosts: u32, total: u32 },
    /// `hosts` hosts have the item, but their copy could not be read.
    ContentNotRead { hosts: u32 },
    /// The hosts that hold the winning variant disagree on owner or group.
    OwnershipDiffers { values: Vec<OwnerHosts> },
    /// A host outside the winning owner and group had a narrower mode.
    NarrowerModeElsewhere { values: Vec<ModeHosts> },
    /// These hosts recorded no ownership for the path.
    OwnershipUnknownOnHosts { hosts: Vec<String> },
    /// The account has different ids on different hosts; `pinned` is the
    /// one the image creates it with.
    AccountIdVaries {
        name: AccountName,
        pinned: u32,
        ids: Vec<IdHosts>,
    },
    /// The account is local on some hosts and from a directory on others.
    AccountSourceDiffers {
        name: AccountName,
        sources: Vec<SourceHosts>,
    },
    /// No id was left to pin the account to.
    AccountNotPinned {
        name: AccountName,
        ids: Vec<IdHosts>,
    },
    /// The carried `/etc/nsswitch.conf` has a line for each of `databases`
    /// with no `altfiles` source ([`crate::nsswitch`]).
    NsswitchWithoutAltfiles { databases: Vec<NssDatabase> },
    /// The carried `/etc/nsswitch.conf` has no line for `database`.
    NsswitchLineMissing { database: NssDatabase },
}

/// A name service database whose accounts the bases keep under `/usr/lib`,
/// in a file with the database's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NssDatabase {
    Passwd,
    Group,
}

impl NssDatabase {
    /// The name its line in `nsswitch.conf` starts with.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Passwd => "passwd",
            Self::Group => "group",
        }
    }
}

/// An owner and group, and the hosts that recorded them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerHosts {
    pub owner: AccountRef,
    pub group: AccountRef,
    pub hosts: Vec<String>,
}

/// A mode, and the hosts that recorded it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeHosts {
    pub mode: Mode,
    pub hosts: Vec<String>,
}

/// An account id, and the hosts that hold it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdHosts {
    pub id: u32,
    pub hosts: Vec<String>,
}

/// An account source, and the hosts where it came from there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceHosts {
    pub source: AccountSource,
    pub hosts: Vec<String>,
}
