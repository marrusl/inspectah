//! Whether an `nsswitch.conf` lets the image find the accounts its base
//! keeps in `/usr/lib/passwd` and `/usr/lib/group`.
//!
//! Only the `altfiles` source reads those files, and a file from a
//! package-mode host can lack it. [`altfiles_gap`] is the one judgement:
//! the Containerfile's edit, the scan warning and the row's advisories in
//! refine all follow it.

use crate::types::advisory::{CarryAdvisory, NssDatabase};
use crate::types::config::{AUTHSELECT_CONF_PATH, ConfigFileEntry};

/// The name service switch configuration.
pub const NSSWITCH_CONF: &str = "/etc/nsswitch.conf";

/// The source that reads `/usr/lib/passwd` and `/usr/lib/group`.
pub const ALTFILES: &str = "altfiles";

/// What an `nsswitch.conf` lacks for the image to find its base's
/// accounts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AltfilesGap {
    /// The databases whose lines all lack [`ALTFILES`].
    pub without_altfiles: Vec<NssDatabase>,
    /// The databases with no line.
    pub missing: Vec<NssDatabase>,
}

/// What `content` lacks, read as authselect writes it with `features`
/// selected. A plain `nsswitch.conf` has no template operators, so its
/// `features` are empty.
///
/// Not judged: which of two lines for one database glibc reads, and an
/// action such as `[NOTFOUND=return]` that ends the lookup before
/// [`ALTFILES`]. A line must start with the database's name. A condition
/// that is not one feature, or `not` and one feature, counts as unknown:
/// its line stays, and its text is not taken for the source.
pub fn altfiles_gap(content: &str, features: &[&str]) -> AltfilesGap {
    let mut gap = AltfilesGap::default();
    for database in [NssDatabase::Passwd, NssDatabase::Group] {
        let mut lines = content
            .lines()
            .filter_map(|line| line.strip_prefix(database.name())?.strip_prefix(':'))
            .filter_map(|sources| written_sources(sources, features))
            .peekable();
        if lines.peek().is_none() {
            gap.missing.push(database);
        } else if !lines.any(|sources| sources.split_whitespace().any(|s| s == ALTFILES)) {
            gap.without_altfiles.push(database);
        }
    }
    gap
}

/// The [`NSSWITCH_CONF`] the image gets from `files`. `None` when no
/// included row carries it, and when an included authselect selection
/// writes it again in the image.
pub fn plain_nsswitch(files: &[ConfigFileEntry]) -> Option<&ConfigFileEntry> {
    let carried = |path: &str| {
        files
            .iter()
            .find(|f| f.path == path && f.disposition.is_included() && f.content_captured())
    };
    carried(NSSWITCH_CONF).filter(|_| carried(AUTHSELECT_CONF_PATH).is_none())
}

/// What is missing from the image's [`plain_nsswitch`]: one advisory for
/// the lines without [`ALTFILES`], then one per missing line.
pub fn nsswitch_advisories(files: &[ConfigFileEntry]) -> Vec<CarryAdvisory> {
    let Some(entry) = plain_nsswitch(files) else {
        return Vec::new();
    };
    let gap = altfiles_gap(&entry.content, &[]);
    let lacking =
        (!gap.without_altfiles.is_empty()).then_some(CarryAdvisory::NsswitchWithoutAltfiles {
            databases: gap.without_altfiles,
        });
    let missing = gap
        .missing
        .into_iter()
        .map(|database| CarryAdvisory::NsswitchLineMissing { database });
    lacking.into_iter().chain(missing).collect()
}

/// The sources authselect writes for one template line, comment left out,
/// or `None` when an `include if` or `exclude if` drops the line
/// (authselect-profiles(5)).
fn written_sources(line: &str, features: &[&str]) -> Option<String> {
    let mut text = line.split('#').next().unwrap_or_default().to_owned();
    while let Some((before, rest)) = text.split_once('{') {
        let Some((operator, after)) = rest.split_once('}') else {
            break;
        };
        let mut chosen = "";
        if let Some(condition) = operator.strip_prefix("include if ") {
            if holds(condition, features) == Some(false) {
                return None;
            }
        } else if let Some(condition) = operator.strip_prefix("exclude if ") {
            if holds(condition, features) == Some(true) {
                return None;
            }
        } else if let Some((condition, text)) = operator
            .strip_prefix("if ")
            .and_then(|choice| choice.split_once(':'))
        {
            let (yes, no) = text.split_once('|').unwrap_or((text, ""));
            chosen = match holds(condition, features) {
                Some(true) => yes,
                Some(false) => no,
                None => "",
            };
        }
        text = format!("{before}{chosen}{after}");
    }
    Some(text)
}

/// Whether `"feature"` or `not "feature"` holds; `None` for a longer
/// expression.
fn holds(condition: &str, features: &[&str]) -> Option<bool> {
    let condition = condition.trim();
    let (negated, quoted) = match condition.strip_prefix("not ") {
        Some(rest) => (true, rest.trim()),
        None => (false, condition),
    };
    let feature = quoted.strip_prefix('"')?.strip_suffix('"')?;
    (!feature.contains('"')).then(|| features.contains(&feature) != negated)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line lacks `altfiles` when the sources authselect writes for the
    /// selected features do not name it.
    #[test]
    fn a_line_is_judged_as_authselect_writes_it() {
        let features = ["with-altfiles", "with-custom"];
        for (sources, selected, lacks) in [
            ("files altfiles systemd", &[][..], Some(false)),
            ("files systemd # altfiles", &[], Some(true)),
            (
                r#"files {if "with-altfiles":altfiles }systemd"#,
                &[],
                Some(true),
            ),
            (
                r#"files {if "with-altfiles":altfiles }systemd"#,
                &features,
                Some(false),
            ),
            (r#"{if not "with-x":files altfiles|sss}"#, &[], Some(false)),
            (r#"{if "with-x":files altfiles|sss files}"#, &[], Some(true)),
            (
                r#"files {if "with-altfiles" and "b":altfiles }systemd"#,
                &features,
                Some(true),
            ),
            (r#"files {exclude if "with-custom"}"#, &[], Some(true)),
            (r#"files {exclude if "with-custom"}"#, &features, None),
            (r#"files {include if "with-custom"}"#, &[], None),
            (r#"files {include if "with-custom"}"#, &features, Some(true)),
        ] {
            let content = format!("passwd: {sources}\ngroup: altfiles\n");
            let passwd = vec![NssDatabase::Passwd];
            let want = match lacks {
                Some(true) => AltfilesGap {
                    without_altfiles: passwd,
                    ..Default::default()
                },
                Some(false) => AltfilesGap::default(),
                None => AltfilesGap {
                    missing: passwd,
                    ..Default::default()
                },
            };
            assert_eq!(altfiles_gap(&content, selected), want, "{sources}");
        }
    }
}
