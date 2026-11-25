//! Defaults the scan decides and refine only displays.
//!
//! The scan records host facts and, where a fact should not reach the
//! image as it stands, the default that narrows it. Refine applies only
//! the operator's edits on top and never recomputes a default here. The
//! machine-state class's table is in [`crate::machine_state`]; this module
//! holds the ownership default.

use crate::types::destination::Destination;
use crate::types::ownership::{ClampReason, Mode, ModeClamp};

/// The tree the world-writable clamp applies to, with its trailing slash.
const ETC_PREFIX: &str = "/etc/";

/// The `o+w` bit of a mode.
const OTHER_WRITE: u16 = 0o002;

/// The clamp a recorded file or directory at `path` gets by default: a
/// mode with `o+w` under `/etc`, sticky or not, loses that bit; every
/// other path and mode carries as the host had it (decision 13.2). The
/// host mode is recorded unchanged beside the clamp, so a notice can show
/// both.
pub fn ownership_clamp(path: &Destination, host: Mode) -> Option<ModeClamp> {
    let world_writable = host.bits() & OTHER_WRITE != 0;
    if !world_writable || !path.as_str().starts_with(ETC_PREFIX) {
        return None;
    }
    let mode = Mode::new(host.bits() & !OTHER_WRITE).expect("clearing a bit keeps a mode in range");
    Some(ModeClamp {
        mode,
        reason: ClampReason::WorldWritableUnderEtc,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_writable_under_etc_loses_other_write_only() {
        // (path, host mode, clamped mode or None)
        let cases: &[(&str, u16, Option<u16>)] = &[
            ("/etc/foo.conf", 0o666, Some(0o664)),
            ("/etc/drop", 0o777, Some(0o775)),
            ("/etc/spool", 0o1777, Some(0o1775)),
            ("/etc/setgid", 0o2777, Some(0o2775)),
            ("/etc/foo.conf", 0o664, None),
            ("/etc/foo.conf", 0o640, None),
            ("/opt/foo", 0o666, None),
            ("/usr/local/foo", 0o777, None),
            // A sibling tree whose name starts with `etc` is not `/etc`.
            ("/etcetera/foo", 0o666, None),
        ];
        for &(path, host, want) in cases {
            let dest = Destination::new(path).expect("a valid path");
            let got = ownership_clamp(&dest, Mode::new(host).expect("in range"));
            assert_eq!(
                got.map(|c| (c.mode.bits(), c.reason)),
                want.map(|m| (m, ClampReason::WorldWritableUnderEtc)),
                "{path} {host:04o}"
            );
        }
    }
}
