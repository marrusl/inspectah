//! The system timezone: the zone the host's `/etc/localtime` names, and
//! whether the image gets it.
//!
//! The scan records the zone `timedatectl` reports as
//! `kernel_boot.timezone`. No other section carries `/etc/localtime`: the
//! file is a `%ghost` link the config walk skips. [`timezone_outcome`]
//! decides what the image gets, once, and the Containerfile, the audit
//! report and refine all read it.

use crate::snapshot::InspectionSnapshot;

/// The link systemd reads the system timezone from, on the host and in
/// the image.
pub const LOCALTIME_PATH: &str = "/etc/localtime";

/// What `timedatectl set-timezone` points [`LOCALTIME_PATH`] at, before
/// the zone name: a link relative to `/etc`, so it resolves the same in
/// a build container as on the booted system.
pub const ZONEINFO_LINK_PREFIX: &str = "../usr/share/zoneinfo/";

/// The zone names the base image already runs at. bootc base images ship
/// UTC, so a host on UTC needs nothing written.
const BASE_DEFAULT_ZONES: [&str; 2] = ["UTC", "Etc/UTC"];

/// Punctuation a plain zone name may hold besides ASCII letters and
/// digits: `America/Port-au-Prince`, `America/Argentina/Buenos_Aires`,
/// `Etc/GMT+5`. Each is literal in an unquoted shell word.
const ZONE_NAME_PUNCTUATION: &[char] = &['/', '_', '-', '+'];

/// Whether `zone` is a plain tz database name, which the Containerfile
/// can write unquoted into a link target: letters, digits and
/// [`ZONE_NAME_PUNCTUATION`], in `/`-separated parts none of which is
/// empty, `.` or `..`, so the link cannot leave the zoneinfo tree.
pub fn is_plain_zone_name(zone: &str) -> bool {
    zone.chars()
        .all(|c| c.is_ascii_alphanumeric() || ZONE_NAME_PUNCTUATION.contains(&c))
        && zone
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// What the image's `/etc/localtime` gets from the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimezoneOutcome {
    /// The Containerfile links `/etc/localtime` to this zone.
    Link(String),
    /// The host's zone is not a plain zone name ([`is_plain_zone_name`]),
    /// so the Containerfile names it in a FIXME and the image keeps the
    /// base's zone.
    Refused(String),
}

impl TimezoneOutcome {
    /// The zone the host runs at.
    pub fn zone(&self) -> &str {
        match self {
            Self::Link(zone) | Self::Refused(zone) => zone,
        }
    }
}

/// What the image's `/etc/localtime` gets from the host, or `None` when
/// it keeps the base's zone: the scan recorded no zone, or the host runs
/// at the base's default, UTC.
pub fn timezone_outcome(snap: &InspectionSnapshot) -> Option<TimezoneOutcome> {
    let zone = snap.kernel_boot.as_ref()?.timezone.as_deref()?;
    if BASE_DEFAULT_ZONES.contains(&zone) {
        return None;
    }
    Some(if is_plain_zone_name(zone) {
        TimezoneOutcome::Link(zone.to_string())
    } else {
        TimezoneOutcome::Refused(zone.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::kernelboot::KernelBootSection;

    fn snap_with(timezone: Option<&str>) -> InspectionSnapshot {
        InspectionSnapshot {
            kernel_boot: Some(KernelBootSection {
                timezone: timezone.map(str::to_string),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn timezone_outcome_by_zone() {
        let link = |z: &str| Some(TimezoneOutcome::Link(z.to_string()));
        let refused = |z: &str| Some(TimezoneOutcome::Refused(z.to_string()));
        let cases: [(Option<&str>, Option<TimezoneOutcome>); 9] = [
            (None, None),
            (Some("UTC"), None),
            (Some("Etc/UTC"), None),
            (Some("America/New_York"), link("America/New_York")),
            (
                Some("America/Argentina/Buenos_Aires"),
                link("America/Argentina/Buenos_Aires"),
            ),
            (Some("Etc/GMT+5"), link("Etc/GMT+5")),
            (Some("../../etc/shadow"), refused("../../etc/shadow")),
            (Some("America/New York"), refused("America/New York")),
            (
                Some("/usr/share/zoneinfo/UTC"),
                refused("/usr/share/zoneinfo/UTC"),
            ),
        ];
        for (zone, expected) in cases {
            assert_eq!(timezone_outcome(&snap_with(zone)), expected, "{zone:?}");
        }
    }

    #[test]
    fn no_kernel_boot_section_keeps_the_base_zone() {
        assert_eq!(timezone_outcome(&InspectionSnapshot::default()), None);
    }

    #[test]
    fn plain_zone_names() {
        for (zone, plain) in [
            ("Europe/London", true),
            ("America/Port-au-Prince", true),
            ("", false),
            ("Europe//London", false),
            ("Europe/London/", false),
            ("Europe/./London", false),
            ("Europe/$(id)", false),
            ("Europe/London;id", false),
        ] {
            assert_eq!(is_plain_zone_name(zone), plain, "{zone:?}");
        }
    }
}
