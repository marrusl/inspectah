//! Whether a carried `/etc/nsswitch.conf` lets the image find the accounts
//! its base keeps in `/usr/lib/passwd` and `/usr/lib/group`.
//!
//! Only the `altfiles` source reads those files. A host that has left
//! authselect can carry a file without it. The scan warning and the row's
//! advisories in refine both come from [`nsswitch_advisories`].

use crate::types::advisory::{CarryAdvisory, NssDatabase};
use crate::types::config::{AUTHSELECT_CONF_PATH, ConfigFileEntry};

/// The name service switch configuration.
pub const NSSWITCH_CONF: &str = "/etc/nsswitch.conf";

/// The source that reads `/usr/lib/passwd` and `/usr/lib/group`.
const ALTFILES: &str = "altfiles";

/// What is missing from the [`NSSWITCH_CONF`] the image gets from `files`:
/// one advisory for the lines without [`ALTFILES`], then one per missing
/// line. Empty when no included row carries the file, and when an included
/// authselect selection writes it again in the image.
///
/// Not judged: which of two lines for one database glibc reads, and an
/// action such as `[NOTFOUND=return]` that ends the lookup before
/// [`ALTFILES`].
pub fn nsswitch_advisories(files: &[ConfigFileEntry]) -> Vec<CarryAdvisory> {
    let carried = |path: &str| {
        files
            .iter()
            .find(|f| f.path == path && f.disposition.is_included() && f.content_captured())
    };
    let Some(entry) = carried(NSSWITCH_CONF) else {
        return Vec::new();
    };
    if carried(AUTHSELECT_CONF_PATH).is_some() {
        return Vec::new();
    }
    let mut databases = Vec::new();
    let mut missing = Vec::new();
    for database in [NssDatabase::Passwd, NssDatabase::Group] {
        let mut lines = source_lists(&entry.content, database).peekable();
        if lines.peek().is_none() {
            missing.push(CarryAdvisory::NsswitchLineMissing { database });
        } else if !lines.any(|sources| sources.split_whitespace().any(|s| s == ALTFILES)) {
            databases.push(database);
        }
    }
    let lacking =
        (!databases.is_empty()).then_some(CarryAdvisory::NsswitchWithoutAltfiles { databases });
    lacking.into_iter().chain(missing).collect()
}

/// The sources on each of `database`'s lines, comments left out.
fn source_lists(content: &str, database: NssDatabase) -> impl Iterator<Item = &str> {
    let wanted = match database {
        NssDatabase::Passwd => "passwd",
        NssDatabase::Group => "group",
    };
    content
        .lines()
        .filter_map(|line| line.split('#').next()?.split_once(':'))
        .filter(move |(name, _)| name.trim() == wanted)
        .map(|(_, sources)| sources)
}
