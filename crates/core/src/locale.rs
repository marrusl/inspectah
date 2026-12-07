//! The system locale: the settings `/etc/locale.conf` holds, on the host
//! and in the base image, and which of the two the image ends up with.
//!
//! The kernel and boot section owns `/etc/locale.conf`. The config section
//! never stages it; the kernel and boot section writes the host's settings
//! itself when they differ from the base's. [`locale_outcome`] decides
//! what the image gets, once, and the Containerfile, the audit report and
//! refine all read it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::snapshot::InspectionSnapshot;

/// The locale file systemd reads at boot, on the host and in the image.
pub const LOCALE_CONF_PATH: &str = "/etc/locale.conf";

/// A variable `/etc/locale.conf` can set, as `locale.conf(5)` lists them,
/// in the order the file is written: `LANG` first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LocaleVariable {
    Lang,
    Language,
    LcCtype,
    LcNumeric,
    LcTime,
    LcCollate,
    LcMonetary,
    LcMessages,
    LcPaper,
    LcName,
    LcAddress,
    LcTelephone,
    LcMeasurement,
    LcIdentification,
}

impl LocaleVariable {
    /// Every variable, in declaration order.
    pub const ALL: [Self; 14] = [
        Self::Lang,
        Self::Language,
        Self::LcCtype,
        Self::LcNumeric,
        Self::LcTime,
        Self::LcCollate,
        Self::LcMonetary,
        Self::LcMessages,
        Self::LcPaper,
        Self::LcName,
        Self::LcAddress,
        Self::LcTelephone,
        Self::LcMeasurement,
        Self::LcIdentification,
    ];

    /// The variable's name as the file spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Lang => "LANG",
            Self::Language => "LANGUAGE",
            Self::LcCtype => "LC_CTYPE",
            Self::LcNumeric => "LC_NUMERIC",
            Self::LcTime => "LC_TIME",
            Self::LcCollate => "LC_COLLATE",
            Self::LcMonetary => "LC_MONETARY",
            Self::LcMessages => "LC_MESSAGES",
            Self::LcPaper => "LC_PAPER",
            Self::LcName => "LC_NAME",
            Self::LcAddress => "LC_ADDRESS",
            Self::LcTelephone => "LC_TELEPHONE",
            Self::LcMeasurement => "LC_MEASUREMENT",
            Self::LcIdentification => "LC_IDENTIFICATION",
        }
    }

    /// The variable `name` spells, if `locale.conf(5)` lists it.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.name() == name)
    }
}

/// The settings one `/etc/locale.conf` holds, each variable once. Empty
/// when the file is absent or sets none of the variables; an empty
/// assignment such as `LANG=` sets nothing.
///
/// On the wire, a map from each variable's name to its value. It goes
/// through string keys because not every serializer takes an enum as a
/// map key (insta's does not), and a name `locale.conf(5)` does not list
/// is refused at load.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    into = "BTreeMap<String, String>",
    try_from = "BTreeMap<String, String>"
)]
pub struct LocaleSettings(BTreeMap<LocaleVariable, String>);

impl From<LocaleSettings> for BTreeMap<String, String> {
    fn from(settings: LocaleSettings) -> Self {
        settings
            .0
            .into_iter()
            .map(|(variable, value)| (variable.name().to_string(), value))
            .collect()
    }
}

impl TryFrom<BTreeMap<String, String>> for LocaleSettings {
    type Error = String;

    fn try_from(names: BTreeMap<String, String>) -> Result<Self, Self::Error> {
        names
            .into_iter()
            .map(|(name, value)| {
                LocaleVariable::from_name(&name)
                    .map(|variable| (variable, value))
                    .ok_or_else(|| format!("{name} is not a locale.conf variable"))
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

impl LocaleSettings {
    /// The settings in `content`, read as systemd reads the file: one
    /// `NAME=value` per line, `#` and `;` lines skipped, a value in
    /// matching single or double quotes unquoted, the last line for a
    /// name winning, and an empty value setting nothing. A name
    /// `locale.conf(5)` does not list is ignored, as systemd ignores it.
    ///
    /// Backslash escapes and line continuations are not read: a value
    /// that holds a backslash keeps it, and is then not a plain locale
    /// name ([`is_plain_locale_value`]), so it is refused rather than
    /// written or taken for the base's. `localectl` never writes either.
    pub fn parse(content: &str) -> Self {
        let mut settings = BTreeMap::new();
        for line in content.lines().map(str::trim) {
            if line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            let Some(variable) = LocaleVariable::from_name(name.trim()) else {
                continue;
            };
            settings.insert(variable, unquote(value.trim()).to_string());
        }
        settings.retain(|_, value| !value.is_empty());
        Self(settings)
    }

    /// Whether the file sets no variable.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each setting, `LANG` first.
    pub fn iter(&self) -> impl Iterator<Item = (LocaleVariable, &str)> {
        self.0.iter().map(|(v, value)| (*v, value.as_str()))
    }

    /// The value of `variable`, if the file sets it.
    pub fn get(&self, variable: LocaleVariable) -> Option<&str> {
        self.0.get(&variable).map(String::as_str)
    }

    /// Each setting as the file writes it: `NAME=value`.
    pub fn assignments(&self) -> impl Iterator<Item = String> + '_ {
        self.iter()
            .map(|(v, value)| format!("{}={value}", v.name()))
    }
}

impl FromIterator<(LocaleVariable, String)> for LocaleSettings {
    fn from_iter<I: IntoIterator<Item = (LocaleVariable, String)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

/// `value` without one pair of matching surrounding quotes.
fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|v| v.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

/// Punctuation a plain locale value may hold besides ASCII letters and
/// digits: `en_GB.UTF-8`, `sr_RS@latin`, a `LANGUAGE` list such as
/// `en_GB:en`. Each is literal in a double-quoted shell word.
const LOCALE_VALUE_PUNCTUATION: &[char] = &['_', '.', '@', ':', '+', '-'];

/// Whether `value` is a plain locale name, which the Containerfile can
/// write as it is. A backslash is never plain: it is a systemd escape or
/// line continuation [`LocaleSettings::parse`] does not read.
pub fn is_plain_locale_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || LOCALE_VALUE_PUNCTUATION.contains(&c))
}

/// What the image's `/etc/locale.conf` gets from the host. The one
/// decision the Containerfile writes from and the audit report and refine
/// report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocaleOutcome {
    /// The host sets a locale the base does not hold. `written` are the
    /// settings the Containerfile writes, replacing the base's file;
    /// `refused` are those whose value is not a plain locale name, which
    /// it names in a FIXME and does not write. At least one of the two
    /// holds a setting. When every setting is refused nothing is written,
    /// and the image keeps the base's file.
    Write {
        written: LocaleSettings,
        refused: LocaleSettings,
    },
    /// The host's file was read and sets nothing, and the base's sets
    /// `base`: the Containerfile empties the image's file, so the image
    /// runs at the default locale as the host does.
    Clear { base: LocaleSettings },
}

/// What the image's `/etc/locale.conf` gets from the host, or `None` when
/// it keeps the base's file: the host's could not be read, neither sets
/// anything, or the host's settings equal the base's and are all plain
/// locale names. A host setting that is not a plain name never counts as
/// equal to the base's, since the base may spell it otherwise. A snapshot
/// with no baseline writes the host's settings, since nothing says the
/// base already has them and writing them again changes nothing, and
/// clears nothing, since nothing says the base sets a locale.
pub fn locale_outcome(snap: &InspectionSnapshot) -> Option<LocaleOutcome> {
    let host = snap.kernel_boot.as_ref()?.locale.as_ref()?;
    let base = snap.baseline.as_ref().map(|b| &b.locale);
    if host.is_empty() {
        return base
            .filter(|base| !base.is_empty())
            .map(|base| LocaleOutcome::Clear { base: base.clone() });
    }
    let split = |plain: bool| -> LocaleSettings {
        host.iter()
            .filter(|(_, value)| is_plain_locale_value(value) == plain)
            .map(|(variable, value)| (variable, value.to_string()))
            .collect()
    };
    let (written, refused) = (split(true), split(false));
    if refused.is_empty() && base == Some(host) {
        return None;
    }
    Some(LocaleOutcome::Write { written, refused })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_reads_every_variable_and_ignores_the_rest() {
        let cases: [(&str, &[(LocaleVariable, &str)]); 9] = [
            (
                "LANG=en_US.UTF-8\n",
                &[(LocaleVariable::Lang, "en_US.UTF-8")],
            ),
            ("# comment\n", &[]),
            ("", &[]),
            (
                "LANG=\"en_GB.UTF-8\"\nLC_TIME='C.UTF-8'\n; note\nFOO=bar\n",
                &[
                    (LocaleVariable::Lang, "en_GB.UTF-8"),
                    (LocaleVariable::LcTime, "C.UTF-8"),
                ],
            ),
            (
                "LC_MESSAGES=C\nLANG=de_DE.UTF-8\nLANG=fr_FR.UTF-8\n",
                &[
                    (LocaleVariable::Lang, "fr_FR.UTF-8"),
                    (LocaleVariable::LcMessages, "C"),
                ],
            ),
            (
                "  LANGUAGE = en_GB:en \n",
                &[(LocaleVariable::Language, "en_GB:en")],
            ),
            // An empty value sets nothing, the last line for a name
            // deciding, as systemd reads it.
            ("LANG=\nLC_TIME=\"\"\n", &[]),
            (
                "LANG=en_GB.UTF-8\nLANG=\nLC_TIME=C.UTF-8\n",
                &[(LocaleVariable::LcTime, "C.UTF-8")],
            ),
            // A backslash is kept, escape or continuation, so the value
            // is not plain and is refused.
            (
                "LANG=en_GB\\.UTF-8\nLC_TIME=C.\\\nUTF-8\n",
                &[
                    (LocaleVariable::Lang, "en_GB\\.UTF-8"),
                    (LocaleVariable::LcTime, "C.\\"),
                ],
            ),
        ];
        for (content, expected) in cases {
            let parsed = LocaleSettings::parse(content);
            let got: Vec<(LocaleVariable, &str)> = parsed.iter().collect();
            assert_eq!(got, expected, "{content:?}");
        }
    }

    /// A snapshot whose host locale is `host` (`None`: unreadable) on a
    /// base whose is `base` (`None`: no baseline).
    fn snapshot(host: Option<&str>, base: Option<&str>) -> InspectionSnapshot {
        use crate::baseline::{BaseAccounts, BaselineData};
        use crate::types::kernelboot::KernelBootSection;
        InspectionSnapshot {
            kernel_boot: Some(KernelBootSection {
                locale: host.map(LocaleSettings::parse),
                ..Default::default()
            }),
            baseline: base.map(|base| BaselineData {
                image_digest: String::new(),
                packages: Default::default(),
                extracted_at: String::new(),
                release: Default::default(),
                accounts: BaseAccounts::default(),
                paths: Default::default(),
                installs_weak_deps: true,
                selinux: Default::default(),
                locale: LocaleSettings::parse(base),
            }),
            ..Default::default()
        }
    }

    /// A name, the host's file (`None`: unreadable), the base's (`None`:
    /// no baseline), and the outcome.
    type Case = (
        &'static str,
        Option<&'static str>,
        Option<&'static str>,
        Option<LocaleOutcome>,
    );

    #[test]
    fn the_outcome_writes_refuses_clears_or_keeps_the_base() {
        let p = LocaleSettings::parse;
        let write = |written: &str, refused: &str| {
            Some(LocaleOutcome::Write {
                written: p(written),
                refused: p(refused),
            })
        };
        let cases: [Case; 10] = [
            (
                "differs",
                Some("LANG=en_GB.UTF-8"),
                Some("LANG=C.UTF-8"),
                write("LANG=en_GB.UTF-8", ""),
            ),
            (
                "matches",
                Some("LANG=C.UTF-8"),
                Some("LANG='C.UTF-8'"),
                None,
            ),
            (
                "no baseline",
                Some("LANG=C.UTF-8"),
                None,
                write("LANG=C.UTF-8", ""),
            ),
            ("unreadable", None, Some("LANG=C.UTF-8"), None),
            (
                "empty on a base that sets one",
                Some(""),
                Some("LANG=de_DE.UTF-8"),
                Some(LocaleOutcome::Clear {
                    base: p("LANG=de_DE.UTF-8"),
                }),
            ),
            (
                "empty assignment",
                Some("LANG="),
                Some("LANG=de_DE.UTF-8"),
                Some(LocaleOutcome::Clear {
                    base: p("LANG=de_DE.UTF-8"),
                }),
            ),
            ("empty on an empty base", Some(""), Some(""), None),
            ("empty, no baseline", Some(""), None, None),
            (
                "partly refused",
                Some("LANG=en_GB.UTF-8\nLC_TIME=$(x)"),
                Some(""),
                write("LANG=en_GB.UTF-8", "LC_TIME=$(x)"),
            ),
            (
                "a refused value equal to the base's is not a match",
                Some("LANG=en_GB\\.UTF-8"),
                Some("LANG=en_GB\\.UTF-8"),
                write("", "LANG=en_GB\\.UTF-8"),
            ),
        ];
        for (case, host, base, expected) in cases {
            assert_eq!(locale_outcome(&snapshot(host, base)), expected, "{case}");
        }
    }

    #[test]
    fn every_variable_round_trips_through_its_name() {
        for variable in LocaleVariable::ALL {
            assert_eq!(LocaleVariable::from_name(variable.name()), Some(variable));
            assert_eq!(
                serde_json::to_value(variable).unwrap(),
                serde_json::Value::String(variable.name().into())
            );
        }
    }

    #[test]
    fn assignments_write_lang_first() {
        let settings = LocaleSettings::parse("LC_TIME=C.UTF-8\nLANG=en_GB.UTF-8\n");
        let lines: Vec<String> = settings.assignments().collect();
        assert_eq!(lines, ["LANG=en_GB.UTF-8", "LC_TIME=C.UTF-8"]);
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(json, r#"{"LANG":"en_GB.UTF-8","LC_TIME":"C.UTF-8"}"#);
        assert_eq!(
            serde_json::from_str::<LocaleSettings>(&json).unwrap(),
            settings
        );
        let unknown = serde_json::from_str::<LocaleSettings>(r#"{"LC_ALL":"C"}"#);
        assert!(unknown.is_err(), "{unknown:?}");
    }
}
