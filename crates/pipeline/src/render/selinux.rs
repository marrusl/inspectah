//! SELinux rendering (SELinux mode and policy spec § 7).
//!
//! The scan reads the base image's SELinux store as well as the host's,
//! so the render decides everything once and writes plain lines: the
//! image's mode ([`mode_lines`]), its `sed` a `RUN` of its own, then one
//! policy `RUN` ([`policy_run`])
//! holding the host's modules, booleans, file contexts, port labels and
//! permissive domains that the base does not already hold. The module
//! files the `RUN` loads are staged by [`write_selinux_modules`]. The two cases a plain line
//! gets silently wrong (§ 7.2 Hazards) are decided here and written as a
//! comment instead of the line. [`fcontext_summaries`] gives the audit and
//! HTML reports the same decisions the Containerfile writes.

use super::advisory::{no_escape, reason_sentence};
use super::safety::shell_word;
use inspectah_core::baseline::{BaseModule, BasePath, BaseSelinux, PortLabelKey};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::AggregatePrevalence;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, FcontextSource, HostSelinuxMode, LocalModule, ModuleName,
    ModuleOrigin, SelinuxContext, SelinuxMode, SelinuxModuleConflict, SelinuxSection,
    is_boolean_name, is_module_name, module_is_redacted,
};
use std::path::Path;

/// The image's SELinux mode (SELinux mode and policy spec § 7.1). Decided
/// once from the snapshot and the base; read by the Containerfile and the
/// audit report.
///
/// `SELINUX=disabled` has no variant, so no render path can write it
/// (decision 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMode {
    /// No host's mode was read: the image keeps the base's `SELINUX=` and
    /// nothing is written (decision 23).
    KeepBase,
    /// Every host whose mode was read boots enforcing.
    Enforcing,
    /// A host boots permissive, and none boots disabled; or no host was
    /// read and the base is configured disabled.
    Permissive,
    /// A host boots disabled. The image boots permissive and the comment
    /// carries the relabel paragraph.
    PermissiveAfterDisabled,
}

impl ImageMode {
    /// The word `SELINUX=` takes for this mode; `None` for
    /// [`ImageMode::KeepBase`], which writes nothing.
    pub fn word(self) -> Option<&'static str> {
        match self {
            Self::KeepBase => None,
            Self::Enforcing => Some(SelinuxMode::Enforcing.word()),
            Self::Permissive | Self::PermissiveAfterDisabled => {
                Some(SelinuxMode::Permissive.word())
            }
        }
    }
}

/// The image's mode: permissive if any host whose mode was read boots
/// permissive or disabled, enforcing if every such host boots enforcing
/// (decisions 13 and 17). A host whose boot mode was not read does not
/// count; with none read the image keeps the base's mode, except on a base
/// configured disabled, which gets permissive (decisions 15 and 23).
pub fn image_mode(snap: &InspectionSnapshot) -> ImageMode {
    let booted: Vec<SelinuxMode> = snap
        .selinux
        .iter()
        .flat_map(|sel| sel.mode.hosts())
        .filter_map(|(_, host)| host.booted())
        .collect();
    if booted.contains(&SelinuxMode::Disabled) {
        ImageMode::PermissiveAfterDisabled
    } else if booted.contains(&SelinuxMode::Permissive) {
        ImageMode::Permissive
    } else if !booted.is_empty() {
        ImageMode::Enforcing
    } else if base_configured(snap) == BaseConfigured::Mode(SelinuxMode::Disabled) {
        ImageMode::Permissive
    } else {
        ImageMode::KeepBase
    }
}

/// What the base's `/etc/selinux/config` sets, as the mode lines read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseConfigured {
    /// A `SELINUX=` line naming this mode. With no baseline the base is
    /// taken to be enforcing (§ 7.1).
    Mode(SelinuxMode),
    /// A baseline whose config names no mode.
    NotSet,
}

/// The base's `SELINUX=`, or enforcing when the scan read no baseline.
pub fn base_configured(snap: &InspectionSnapshot) -> BaseConfigured {
    match &snap.baseline {
        None => BaseConfigured::Mode(SelinuxMode::Enforcing),
        Some(base) => base
            .selinux
            .configured
            .map_or(BaseConfigured::NotSet, BaseConfigured::Mode),
    }
}

/// Whether the base's own kargs.d sets a SELinux kernel argument
/// (`selinux=` or `enforcing=`). The image keeps those (decision 14), and
/// they decide the mode whatever `/etc/selinux/config` says, so no text
/// claims the image boots the mode its config sets.
pub fn base_kernel_args_decide(snap: &InspectionSnapshot) -> bool {
    snap.baseline
        .as_ref()
        .is_some_and(|base| !base.selinux.kernel_args.is_empty())
}

/// The mode lines of the Containerfile's SELinux section: the comments
/// and the `sed` that sets the image's mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModeLines {
    /// Comment lines, each one line of output.
    pub comments: Vec<String>,
    /// `sed -i 's/^SELINUX=.*/SELINUX=<word>/' /etc/selinux/config`, a
    /// `RUN` of its own ahead of the policy `RUN`, so that deleting its one
    /// line, as the permissive paragraph says, leaves a valid Containerfile;
    /// `None` when the image keeps the base's mode or the base already sets
    /// the word.
    pub sed: Option<String>,
}

/// The path the `sed` edits. The SELinux section claims it: no config row
/// is staged there ([`super::configtree`]'s `owned_elsewhere`).
pub(crate) const SELINUX_CONFIG: &str = "/etc/selinux/config";

/// § 7.3 "Permissive host". A fleet's first line says "a source host".
const PERMISSIVE_PARAGRAPH: [&str; 9] = [
    "# SELinux mode: the source host booted permissive, so this image does too.",
    "# Enforcing is the default on RHEL and Fedora. Permissive logs what SELinux",
    "# would deny and allows it, so an application that needs a denied access",
    "# keeps working. To return to enforcing, run the workload on this image and",
    "# list its denials with `ausearch -m AVC -ts boot` (audit package).",
    "# Fix each with a boolean, a file",
    "# context or a policy module, then delete the sed line below and rebuild.",
    "# That reaches only hosts that have not edited their own /etc/selinux/config",
    "# or set enforcing=0 themselves, so check getenforce after the reboot.",
];

/// The line of [`PERMISSIVE_PARAGRAPH`] that says how to return to
/// enforcing; [`Recovery`] decides what stands in its place.
const RECOVERY_LINE: usize = 6;

/// The end of the permissive paragraph with no `sed` line below it.
const NO_SED_TAIL: [&str; 2] = [
    "# context or a policy module, then set SELINUX=enforcing in",
    "# /etc/selinux/config and rebuild.",
];

/// The recovery instruction above a `sed` on a base not configured
/// enforcing, in place of [`RECOVERY_LINE`].
const EDIT_SED_RECOVERY: [&str; 2] = [
    "# context or a policy module, then change the sed line below to set",
    "# SELINUX=enforcing and rebuild.",
];

/// How the teaching paragraph says to return to enforcing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recovery {
    /// A `sed` on a base configured enforcing: deleting it leaves the
    /// image the base's enforcing mode.
    DeleteSed,
    /// A `sed` on a base configured otherwise (disabled; a base configured
    /// permissive gets no `sed` to permissive): deleting it would give the
    /// image the base's mode, so the instruction is to make it set
    /// enforcing.
    EditSed,
    /// No `sed`, the base already configured permissive: the instruction
    /// is to set enforcing in the config.
    EditConfig,
}

impl Recovery {
    /// The recovery for an image whose `sed` is written or not, on a base
    /// configured `base`.
    fn of(sed: bool, base: SelinuxMode) -> Self {
        match (sed, base) {
            (false, _) => Self::EditConfig,
            (true, SelinuxMode::Enforcing) => Self::DeleteSed,
            (true, _) => Self::EditSed,
        }
    }

    /// The paragraph's lines from [`RECOVERY_LINE`] on.
    fn tail(self) -> Vec<&'static str> {
        let after = &PERMISSIVE_PARAGRAPH[RECOVERY_LINE + 1..];
        match self {
            Self::DeleteSed => PERMISSIVE_PARAGRAPH[RECOVERY_LINE..].to_vec(),
            Self::EditSed => EDIT_SED_RECOVERY.iter().chain(after).copied().collect(),
            Self::EditConfig => NO_SED_TAIL.to_vec(),
        }
    }
}

/// § 7.3 "Disabled host": it replaces the permissive paragraph's first line.
const DISABLED_PARAGRAPH: [&str; 9] = [
    "# SELinux mode: the source host booted with SELinux disabled. This image",
    "# boots permissive instead. Never set it to disabled: bootc then stores the",
    "# image's own files without labels, and a host cannot relabel /usr.",
    "# Files written while SELinux was off have no label, or the wrong one",
    "# (default_t). Relabel data you bring from that host, under /var or restored",
    "# from backup, while this image runs permissive: restorecon -RF /var, or",
    "# only the restored paths. Touching /.autorelabel does not work here; the",
    "# root filesystem is read-only. The longer the host ran disabled, the more",
    "# there is to relabel, and returning to enforcing may not be practical.",
];

/// The permissive paragraph's first line on a base whose own kernel
/// arguments decide the mode ([`base_kernel_args_decide`]): the image's
/// config is what the `sed` sets, not the mode it boots.
const PERMISSIVE_OPENING_UNDER_BASE_ARGS: [&str; 2] = [
    "# SELinux mode: the source host booted permissive, so this image's config",
    "# sets permissive too. This base's kernel arguments, below, can override it.",
];

/// The disabled paragraph's first three lines on a base whose own kernel
/// arguments decide the mode: the relabel it asks for needs permissive,
/// so the reader checks the mode first.
const DISABLED_OPENING_UNDER_BASE_ARGS: [&str; 5] = [
    "# SELinux mode: the source host booted with SELinux disabled. This image's",
    "# config sets permissive instead. This base's kernel arguments, below, can",
    "# override it, so check getenforce before relabeling. Never set it to",
    "# disabled: bootc then stores the image's own files without labels, and a",
    "# host cannot relabel /usr.",
];

/// The lines of [`DISABLED_PARAGRAPH`] that [`DISABLED_OPENING_UNDER_BASE_ARGS`]
/// stands in for.
const DISABLED_OPENING_LINES: usize = 3;

/// How a paragraph's first line names the host; a fleet's names "a source
/// host" in its place.
const SINGLE_HOST_SUBJECT: &str = "the source host";
const FLEET_HOST_SUBJECT: &str = "a source host";

/// The comment when no host's mode was read and the base is configured
/// disabled (decisions 15 and 23).
const DISABLED_BASE_PARAGRAPH: [&str; 4] = [
    "# SELinux mode: the source host's mode was not read and this base is",
    "# configured disabled, so this image boots permissive. Never set it to",
    "# disabled: bootc then stores the image's own files without labels, and a",
    "# host cannot relabel /usr.",
];

/// [`DISABLED_BASE_PARAGRAPH`] on a base whose own kernel arguments decide
/// the mode.
const DISABLED_BASE_PARAGRAPH_UNDER_BASE_ARGS: [&str; 5] = [
    "# SELinux mode: the source host's mode was not read and this base is",
    "# configured disabled, so this image's config sets permissive. This base's",
    "# kernel arguments, below, can override it. Never set it to disabled: bootc",
    "# then stores the image's own files without labels, and a host cannot",
    "# relabel /usr.",
];

/// The mode lines for `mode` (§ 7.1, § 7.3, decisions 14, 16 and 24).
///
/// The `sed` is written when `mode` is not [`ImageMode::KeepBase`] and its
/// word differs from the base's `SELINUX=`; a base whose config names no
/// mode gets a comment in its place. A base whose own kargs.d sets SELinux
/// arguments, and a host whose policy type is not the base's, each get one
/// comment.
pub fn mode_lines(snap: &InspectionSnapshot, mode: ImageMode) -> ModeLines {
    let mut lines = ModeLines::default();
    let hosts: Vec<(Option<&str>, &HostSelinuxMode)> = snap
        .selinux
        .as_ref()
        .map(|sel| sel.mode.hosts())
        .unwrap_or_default();
    let fleet = hosts.iter().any(|(name, _)| name.is_some());
    let any_read = hosts.iter().any(|(_, host)| host.booted().is_some());
    let base = base_configured(snap);
    let base_args = base_kernel_args_decide(snap);

    if let Some(word) = mode.word() {
        match base {
            BaseConfigured::NotSet => {
                lines.comments.extend([
                    "# SELinux mode: this base's /etc/selinux/config sets no SELINUX= mode, so"
                        .to_string(),
                    format!(
                        "# the image's mode is not set here. The scanned hosts call for {word}."
                    ),
                ]);
            }
            BaseConfigured::Mode(configured) => {
                let sed = configured.word() != word;
                if sed {
                    lines.sed = Some(format!(
                        "sed -i 's/^SELINUX=.*/SELINUX={word}/' {SELINUX_CONFIG}"
                    ));
                }
                if !any_read {
                    let paragraph: &[&str] = if base_args {
                        &DISABLED_BASE_PARAGRAPH_UNDER_BASE_ARGS
                    } else {
                        &DISABLED_BASE_PARAGRAPH
                    };
                    lines
                        .comments
                        .extend(paragraph.iter().map(|line| line.to_string()));
                } else if mode == ImageMode::Enforcing {
                    if sed {
                        let subject = if fleet {
                            "every source host"
                        } else {
                            SINGLE_HOST_SUBJECT
                        };
                        lines.comments.push(format!(
                            "# SELinux mode: {subject} booted enforcing; this base is \
                             configured {}.",
                            configured.word()
                        ));
                    }
                } else {
                    lines.comments.extend(teaching_paragraph(
                        mode,
                        fleet,
                        Recovery::of(sed, configured),
                        base_args,
                    ));
                    lines
                        .comments
                        .extend(kernel_argument_sentence(&hosts, fleet));
                    lines.comments.extend(hosts_lines(&hosts));
                }
            }
        }
    }

    if let Some(base) = &snap.baseline {
        if !base.selinux.kernel_args.is_empty() {
            lines.comments.extend([
                format!(
                    "# This base's kargs.d sets {}. Kernel arguments decide the SELinux",
                    base.selinux.kernel_args.join(" ")
                ),
                "# mode on every host this image installs, whatever /etc/selinux/config says."
                    .into(),
            ]);
        }
        if let Some(fixme) = policy_type_fixme(&hosts, base.selinux.policy_type.as_deref()) {
            lines.comments.push(fixme);
        }
    }
    lines
}

/// The teaching paragraph for a non-enforcing image: the permissive one,
/// opened by the disabled one after a disabled host, ending with the way
/// back to enforcing `recovery` gives. With `base_args` the base's own
/// kernel arguments decide the mode, and the opening says the config is
/// set rather than that the image boots the mode.
fn teaching_paragraph(
    mode: ImageMode,
    fleet: bool,
    recovery: Recovery,
    base_args: bool,
) -> Vec<String> {
    let subject = if fleet {
        FLEET_HOST_SUBJECT
    } else {
        SINGLE_HOST_SUBJECT
    };
    let opening: Vec<&str> = match (mode, base_args) {
        (ImageMode::PermissiveAfterDisabled, false) => DISABLED_PARAGRAPH.to_vec(),
        (ImageMode::PermissiveAfterDisabled, true) => DISABLED_OPENING_UNDER_BASE_ARGS
            .iter()
            .chain(&DISABLED_PARAGRAPH[DISABLED_OPENING_LINES..])
            .copied()
            .collect(),
        (_, false) => PERMISSIVE_PARAGRAPH[..1].to_vec(),
        (_, true) => PERMISSIVE_OPENING_UNDER_BASE_ARGS.to_vec(),
    };
    let mut out: Vec<String> = opening
        .iter()
        .chain(&PERMISSIVE_PARAGRAPH[1..RECOVERY_LINE])
        .chain(&recovery.tail())
        .map(|line| line.to_string())
        .collect();
    out[0] = out[0].replacen(SINGLE_HOST_SUBJECT, subject, 1);
    out
}

/// The SELinux kernel arguments a host set, as its command line wrote
/// them: `selinux=` then `enforcing=`.
fn selinux_kernel_args(host: &HostSelinuxMode) -> impl Iterator<Item = String> {
    let arg = |name: &str, on: Option<bool>| on.map(|on| format!("{name}={}", u8::from(on)));
    arg("selinux", host.kernel_selinux)
        .into_iter()
        .chain(arg("enforcing", host.kernel_enforcing))
}

/// The sentence that says the image does not carry the `selinux=` and
/// `enforcing=` arguments the non-enforcing hosts booted with (decision
/// 16); `None` when they set none.
fn kernel_argument_sentence(
    hosts: &[(Option<&str>, &HostSelinuxMode)],
    fleet: bool,
) -> Option<String> {
    let mut args: Vec<String> = Vec::new();
    for (_, host) in hosts {
        if host
            .booted()
            .is_some_and(|mode| mode != SelinuxMode::Enforcing)
        {
            for arg in selinux_kernel_args(host) {
                if !args.contains(&arg) {
                    args.push(arg);
                }
            }
        }
    }
    if args.is_empty() {
        return None;
    }
    let pronoun = if args.len() == 1 { "it" } else { "them" };
    let args = args.join(" and ");
    Some(if fleet {
        format!(
            "# Hosts set {args} on their kernel command lines; this image does not carry {pronoun}."
        )
    } else {
        format!(
            "# The host set {args} on its kernel command line; this image does not carry {pronoun}."
        )
    })
}

/// A fleet's non-enforcing hosts, one line per mode, disabled first; empty
/// for a single host.
fn hosts_lines(hosts: &[(Option<&str>, &HostSelinuxMode)]) -> Vec<String> {
    [SelinuxMode::Disabled, SelinuxMode::Permissive]
        .into_iter()
        .filter_map(|mode| {
            let names: Vec<&str> = hosts
                .iter()
                .filter(|(_, host)| host.booted() == Some(mode))
                .filter_map(|(name, _)| *name)
                .collect();
            (!names.is_empty())
                .then(|| format!("# Hosts that booted {}: {}.", mode.word(), names.join(", ")))
        })
        .collect()
}

/// The hosts' policy types that are not the base's `base_type`, in name
/// order, each once; empty when the base's type is not known.
pub fn other_policy_types<'a>(
    hosts: &[(Option<&'a str>, &'a HostSelinuxMode)],
    base_type: Option<&str>,
) -> Vec<(Option<&'a str>, &'a str)> {
    let Some(base_type) = base_type else {
        return Vec::new();
    };
    hosts
        .iter()
        .filter_map(|(name, host)| {
            host.policy_type
                .as_deref()
                .filter(|t| *t != base_type)
                .map(|t| (*name, t))
        })
        .collect()
}

/// The one FIXME for hosts whose policy type is not the base's (decision
/// 24); `None` when every known type matches.
fn policy_type_fixme(
    hosts: &[(Option<&str>, &HostSelinuxMode)],
    base_type: Option<&str>,
) -> Option<String> {
    let others = other_policy_types(hosts, base_type);
    let base_type = base_type?;
    let mut types: Vec<&str> = others.iter().map(|(_, t)| *t).collect();
    types.sort_unstable();
    types.dedup();
    let named = match (types.as_slice(), others.iter().any(|(n, _)| n.is_some())) {
        ([], _) => return None,
        ([only], false) => format!("the source host's SELinux policy type is {only}"),
        ([only], true) => format!("a source host's SELinux policy type is {only}"),
        (many, _) => format!("source hosts' SELinux policy types are {}", many.join(", ")),
    };
    Some(format!(
        "# FIXME: {named} and this base's is {base_type}; its settings are still written \
         and fail the build where {base_type} lacks them."
    ))
}

/// Top-level directories that are symlinks into `/var` on both RHEL bootc
/// base images, aliased by the policy or not (measured; § 10.6 of the units
/// spec). A mount unit for a path under one must be renamed for the
/// resolved path. A fedora-bootc or centos-bootc base creates a different
/// set and is not covered.
pub const BASE_VAR_SYMLINKS: &[&str] = &["/home", "/mnt", "/root", "/srv"];

/// Top-level directories that are real directories of the image on both
/// RHEL bootc base images, not links into `/var` (measured; § 10.6 of the
/// units spec). `/usr/local` is one too, and is covered by the `/usr` line
/// of the mount advisory, so only `/opt` is listed here.
pub const BASE_IMAGE_DIRECTORIES: &[&str] = &["/opt"];

/// Mount points bootc and ostree own on the target (§ 10.6 of the units
/// spec), each matched as a whole path.
pub const BOOTC_OWNED_MOUNT_POINTS: &[&str] = &["/", "/boot", "/boot/efi", "/sysroot", "/var"];

/// The top level of the read-only image on the target.
pub const IMAGE_USR: &str = "/usr";

/// The package `semanage` comes from. The main install `RUN` names it when
/// the SELinux settings need `semanage` and the base lacks it (containerfile
/// simplification spec § 7.7): the RHEL 10 bootc base carries it, the RHEL 9
/// base does not.
pub const SEMANAGE_PACKAGE: &str = "policycoreutils-python-utils";

/// The one-line comment above the install `RUN` that names
/// [`SEMANAGE_PACKAGE`]. It says what the package is for and nothing about
/// the base, which may be unknown.
pub const SEMANAGE_PACKAGE_COMMENT: &str =
    "# policycoreutils-python-utils provides semanage, which the SELinux settings below need.";

/// Whether the policy `RUN` writes a command that needs `semanage`: an
/// equivalence, a label rule, a port label or a permissive domain. The
/// `setsebool` and the mode `sed` do not.
pub fn selinux_needs_semanage(snap: &InspectionSnapshot) -> bool {
    local_policy(snap).needs_semanage()
}

/// Whether the base image may lack the package `name`: true when the scan
/// read no baseline, or the baseline's packages do not include `name`.
pub fn base_lacks_package(snap: &InspectionSnapshot, name: &str) -> bool {
    snap.baseline
        .as_ref()
        .is_none_or(|base| !base.packages.values().any(|p| p.name == name))
}

/// The SELinux user `-s` is suppressed for (§ 5.1).
const DEFAULT_USER: &str = "system_u";
/// The MLS level `-r` is suppressed for (§ 5.1).
const DEFAULT_LEVEL: &str = "s0";
/// The `-t` argument an `Unlabel` rule carries, quoted here because `<` and
/// `>` would otherwise reach the shell as redirections.
const UNLABEL_TYPE_ARG: &str = "'<<none>>'";
/// The type an `Unlabel` rule names in a comment.
const UNLABEL_TYPE: &str = "<<none>>";

/// Bytes no operand may carry: the apostrophe, which single quotes cannot
/// make inert (containerfile-value-quoting skill, § 3.1 rule 4), and the
/// control characters.
///
/// `\n` and `\0` are the two § 3.1 rule 4 names and both are control
/// characters. The rest of C0 is inert to the shell but misrepresents the
/// artifact: a spec carrying CR or an ANSI escape renders a Containerfile
/// that displays, to a reviewer who was not the scanner, as something other
/// than its bytes. A real `file_contexts` expression never carries one.
fn is_unquotable(c: char) -> bool {
    c == '\'' || c.is_control()
}

/// Characters an equivalence operand may not carry: `semanage fcontext -e`
/// takes a literal path, not a regex (§ 3.1 rule 4).
const EQUIVALENCE_FORBIDDEN: &[char] = &['*', '?', '[', ']', '(', ')', '|', '\\'];

/// The caveat a sorted source puts before the label rules (§ 3.1 rule 3).
const SEMANAGE_LIST_NOTE: &str = "# NOTE: rule order comes from a sorted listing, not insertion order; if two expressions overlap, reorder so the intended winner is last.";

/// The opening of the one-line FIXME a file context rule the render
/// refuses gets; the cause follows ([`unrenderable_cause`]).
const FCONTEXT_FIXME: &str = "# FIXME: file context rule not carried: ";

// ---------------------------------------------------------------------------
// The policy `RUN` (SELinux mode and policy spec § 7.2)
// ---------------------------------------------------------------------------

/// The top-level directory a RHEL bootc base links into `/var`, and the
/// subject of the equivalence the render adds for it (§ 7.2 Hazards (1)).
const SRV: &str = "/srv";
const VAR_SRV: &str = "/var/srv";
/// `/srv`'s link text on a RHEL bootc base, as the base facts record it
/// (`find -printf %l`). The target is checked, not only that `/srv` is a
/// link: the same base links `/media` to `run/media`.
const SRV_LINK_TARGET: &str = "var/srv";

/// § 7.3 "Local policy": the approved spec's § 7.7 paragraph without the
/// script sentence, as § 7.5 writes it.
const LOCAL_POLICY_PARAGRAPH: [&str; 5] = [
    "# SELinux settings from the source host that this base does not already",
    "# have, in one RUN: every RUN that changes the policy stores a full copy of",
    "# it. bootc labels the image's files when it pulls the image, so nothing",
    "# here runs restorecon. Data you restore into /var keeps the labels it",
    "# arrived with; run restorecon -R on it.",
];

/// § 7.3's `/srv` sentence, written with the render's own equivalence.
const SRV_SENTENCE: [&str; 2] = [
    "# /srv is a link to /var/srv on this base; the equivalence makes /srv rules",
    "# apply there.",
];

/// § 7.2 "Base label rules", above the label rules.
const BASE_LABEL_COMMENT: [&str; 3] = [
    "# This base has local file contexts of its own. Where one of them and a rule",
    "# below match the same path, which wins was not planned; check with",
    "# matchpathcon.",
];

/// The Containerfile lines the SELinux settings take: the mode lines,
/// then the comments above the policy `RUN`, its `COPY`, and its commands
/// in § 7.2's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyRun {
    /// The mode's comments and its `sed`, written first. The `sed` changes
    /// no policy store, so it is a `RUN` of its own rather than part of the
    /// policy `RUN`.
    pub mode: ModeLines,
    /// Comment lines, each one line of output: the local policy
    /// paragraph, the `/srv` and permissive-domain sentences, then the
    /// hazards, the base-label comment and every FIXME.
    pub comments: Vec<String>,
    /// The `COPY` of the module files directly before the `RUN`.
    pub copy: Option<String>,
    /// The commands of the one `RUN`, joined with `&&`. Empty means no
    /// `RUN`.
    pub commands: Vec<String>,
    /// What the audit report lists about the settings left out.
    pub audit_rows: Vec<SelinuxRow>,
}

/// A host setting the policy `RUN` leaves out, or a fact about the base it
/// does not act on (§ 7.2 last paragraph).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelinuxRow {
    /// The base's `booleans.local` already sets this boolean to this value.
    BaseHoldsBoolean { name: String, value: bool },
    /// The base's `file_contexts.subs` or `subs_dist` already holds this
    /// equivalence.
    BaseHoldsEquivalence {
        subject: String,
        labeled_like: String,
    },
    /// The base's `ports.local` already holds this port label.
    BaseHoldsPort {
        protocol: String,
        port: String,
        label_type: String,
    },
    /// Hazard (1): the base maps `subject` to `base_target`, so the
    /// equivalence to `labeled_like` is not added.
    EquivalenceHazard {
        subject: String,
        labeled_like: String,
        base_target: String,
    },
    /// Hazard (2): the rule's spec is under `subject`, which the image
    /// labels like `labeled_like`, so the rule is not added.
    LabelRuleHazard {
        spec: String,
        subject: String,
        labeled_like: String,
    },
    /// The base has `count` local label rules of its own.
    BaseLabelRules { count: usize },
    /// The base already holds this module with the same CIL.
    BaseHoldsModule { name: String },
    /// The base holds a module of this name with other CIL, so it is not
    /// carried.
    ModuleBaseHoldsOther { name: String },
    /// The base turned a module of this name off, so it is not carried.
    ModuleBaseTurnedOff { name: String },
    /// Redaction changed the module's text, so it is not carried.
    ModuleRedacted { name: String },
    /// A fleet's hosts hold the module with different CIL: the hosts of
    /// each variant, in the conflict's order.
    ModuleConflict {
        name: String,
        hosts: Vec<Vec<String>>,
    },
    /// A carried module whose top-level `typepermissive` statements make
    /// `types` permissive. `hosts` names a fleet's hosts holding it.
    ModulePermissiveEffects {
        name: String,
        types: Vec<String>,
        hosts: Vec<String>,
    },
    /// A carried module with a `typepermissive` inside another statement,
    /// whose domain was not resolved.
    ModulePermissiveUnresolved { name: String, hosts: Vec<String> },
    /// A fleet's permissive domain, permissive in the image on every host,
    /// carried or held by the base: the hosts it ran permissive on. A single host has no row; its Containerfile
    /// comment says it.
    PermissiveDomain { domain: String, hosts: Vec<String> },
}

/// Where an export stages the module files the policy `RUN` loads, one
/// `<name>.cil` each.
pub const MODULES_EXPORT_DIR: &str = "selinux/modules";

/// Where the `COPY` puts the module files in the build.
const MODULES_BUILD_DIR: &str = "/tmp/selinux-modules";

/// What the policy `RUN` does with one of the host's local modules (§ 7.2
/// "Modules"; decisions 19, 20, 26, 27).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CarriedModule<'a> {
    /// Staged at `selinux/modules/<name>.cil` and loaded with
    /// `semodule -i`.
    Load(&'a LocalModule),
    /// A permissive domain, written `semanage permissive -a T`, which
    /// installs the same module: the type, and the module that holds it.
    Permissive {
        domain: &'a str,
        module: &'a LocalModule,
    },
    /// The base already holds the module with the same CIL: nothing is
    /// written, and the audit report says so. A permissive domain's module
    /// still names a fleet's hosts in the report.
    BaseHolds(&'a LocalModule),
    /// Not staged or loaded: one comment line naming it and why, and an
    /// audit row.
    NotCarried {
        name: &'a ModuleName,
        why: NotCarriedWhy<'a>,
    },
}

/// Why a module is not carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotCarriedWhy<'a> {
    /// The base's module of that name has other CIL, which `semodule -i`
    /// would replace without an error.
    BaseHoldsOther,
    /// The base turned its module of that name off, so `semodule -i` would
    /// install the host's turned off.
    BaseTurnedOff,
    /// A fleet's hosts hold different CIL under the name.
    FleetConflict(&'a SelinuxModuleConflict),
    /// Its text is not the host's policy ([`module_is_redacted`]), or a
    /// fleet conflict has a redacted variant: per-host token numbers make
    /// redacted copies of one module differ.
    Redacted,
}

/// Every module the snapshot names, its custom modules then its fleet
/// conflicts, each in the snapshot's order, with what the policy `RUN` does
/// with it.
///
/// The base inventory checks run first, on the name the image would
/// install, whether that is a permissive domain or not (decision 20):
/// only a module that passes them becomes a `semanage permissive -a` or a
/// `semodule -i`. A module laid out like a permissive domain whose type is
/// no CIL name is loaded with `semodule -i` under its own name.
pub fn carried_modules(snap: &InspectionSnapshot) -> Vec<CarriedModule<'_>> {
    let Some(sel) = snap.selinux.as_ref() else {
        return Vec::new();
    };
    let base = snap.baseline.as_ref().map(|b| &b.selinux.modules);
    let mut carried: Vec<CarriedModule<'_>> = sel
        .custom_modules
        .iter()
        .map(
            |module| match base.and_then(|base| base.get(module.name.as_str())) {
                Some(BaseModule::Local(digest)) if *digest == module.digest() => {
                    CarriedModule::BaseHolds(module)
                }
                Some(BaseModule::Local(_)) => not_carried(module, NotCarriedWhy::BaseHoldsOther),
                Some(BaseModule::Disabled) => not_carried(module, NotCarriedWhy::BaseTurnedOff),
                None if module_is_redacted(module) => not_carried(module, NotCarriedWhy::Redacted),
                None => match module.permissive_type() {
                    Some(domain) => CarriedModule::Permissive { domain, module },
                    None => CarriedModule::Load(module),
                },
            },
        )
        .collect();
    carried.extend(sel.module_conflicts.iter().map(|conflict| {
        let why = if conflict.variants.iter().any(|v| v.redacted) {
            NotCarriedWhy::Redacted
        } else {
            NotCarriedWhy::FleetConflict(conflict)
        };
        CarriedModule::NotCarried {
            name: &conflict.name,
            why,
        }
    }));
    carried
}

fn not_carried<'a>(module: &'a LocalModule, why: NotCarriedWhy<'a>) -> CarriedModule<'a> {
    CarriedModule::NotCarried {
        name: &module.name,
        why,
    }
}

/// Stage `selinux/modules/<name>.cil` under `out` for every module the
/// policy `RUN` loads, holding the snapshot's CIL as it is. Both exports
/// call this, so the files the `COPY` names are the same in each.
///
/// A [`ModuleName`] holds no `/` and never starts with `.`, so each file
/// stays in the directory.
///
/// Two names that differ only in a way the staging filesystem ignores
/// (letter case on a default macOS volume) are two modules on Linux and
/// one file on disk, so every file is created new, as the config stager
/// creates its files: a collision fails the export naming both modules
/// instead of writing one module's CIL under the other's name. Module
/// names are ASCII, so letter case is the only difference that can meet.
pub fn write_selinux_modules(snap: &InspectionSnapshot, out: &Path) -> std::io::Result<()> {
    let loaded: Vec<&LocalModule> = carried_modules(snap)
        .into_iter()
        .filter_map(|carried| match carried {
            CarriedModule::Load(module) => Some(module),
            _ => None,
        })
        .collect();
    if loaded.is_empty() {
        return Ok(());
    }
    let dir = out.join(MODULES_EXPORT_DIR);
    std::fs::create_dir_all(&dir)?;
    let mut staged: Vec<(std::path::PathBuf, &ModuleName)> = Vec::new();
    for module in loaded {
        let path = dir.join(format!("{}.cil", module.name));
        let named = |e: std::io::Error| {
            std::io::Error::new(e.kind(), format!("cannot stage {}: {e}", path.display()))
        };
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(module_collision(&path, &module.name, &staged));
            }
            Err(e) => return Err(named(e)),
        };
        std::io::Write::write_all(&mut file, module.cil.as_bytes()).map_err(named)?;
        staged.push((path, &module.name));
    }
    Ok(())
}

/// The error for staging module `name` at `path` when the file already
/// exists: the staged module it is an alias of, by device and inode, or a
/// file the export did not stage.
fn module_collision(
    path: &Path,
    name: &ModuleName,
    staged: &[(std::path::PathBuf, &ModuleName)],
) -> std::io::Error {
    use std::os::unix::fs::MetadataExt;
    let alias = std::fs::metadata(path).ok().and_then(|meta| {
        staged.iter().find(|(other, _)| {
            std::fs::metadata(other).is_ok_and(|m| m.dev() == meta.dev() && m.ino() == meta.ino())
        })
    });
    let message = match alias {
        Some((other, other_name)) => format!(
            "cannot stage SELinux module {name} at {}: the staging filesystem treats it as {}, \
             staged for module {other_name}; the two are different modules on the target, so \
             export to a case-sensitive filesystem",
            path.display(),
            other.display()
        ),
        None => format!(
            "cannot stage SELinux module {name}: {} already exists and the export did not \
             create it",
            path.display()
        ),
    };
    std::io::Error::new(std::io::ErrorKind::AlreadyExists, message)
}

/// The policy `RUN` for this snapshot and base (§ 7.2), after the mode
/// lines: modules, booleans, equivalences, label rules, port labels and
/// permissive domains, each part only when it has something to say, with
/// the comments § 7.3 puts above it and the module files' `COPY` directly
/// before it.
pub fn policy_run(snap: &InspectionSnapshot) -> PolicyRun {
    let mode = mode_lines(snap, image_mode(snap));
    let policy = local_policy(snap);

    let mut comments = Vec::new();
    if policy.carries_settings() {
        comments.extend(LOCAL_POLICY_PARAGRAPH.map(String::from));
    }
    if policy.srv_added {
        comments.extend(SRV_SENTENCE.map(String::from));
    }
    let subject = if is_fleet(snap) {
        FLEET_HOST_SUBJECT
    } else {
        SINGLE_HOST_SUBJECT
    };
    for domain in &policy.permissive {
        comments.push(format!(
            "# {domain} ran permissive on {subject}: SELinux logged its denials"
        ));
        comments.push("# instead of blocking them. Delete its line to enforce it.".into());
    }
    comments.extend(policy.module_sentences);
    comments.extend(policy.notes);

    let mut commands: Vec<String> = Vec::new();
    let copy = (!policy.modules.is_empty()).then(|| {
        let files: Vec<String> = policy
            .modules
            .iter()
            .map(|name| format!("{MODULES_BUILD_DIR}/{name}.cil"))
            .collect();
        commands.push(format!("semodule -i {}", files.join(" ")));
        commands.push(format!("rm -rf {MODULES_BUILD_DIR}"));
        format!("COPY {MODULES_EXPORT_DIR}/ {MODULES_BUILD_DIR}/")
    });
    if !policy.booleans.is_empty() {
        commands.push(format!("setsebool -P {}", policy.booleans.join(" ")));
    }
    commands.extend(policy.equivalences);
    commands.extend(policy.labels);
    commands.extend(policy.ports);
    commands.extend(
        policy
            .permissive
            .iter()
            .map(|domain| format!("semanage permissive -a {domain}")),
    );

    PolicyRun {
        mode,
        comments,
        copy,
        commands,
        audit_rows: policy.rows,
    }
}

/// Whether the snapshot is a fleet's: its hosts have names.
fn is_fleet(snap: &InspectionSnapshot) -> bool {
    snap.selinux
        .as_ref()
        .is_some_and(|sel| sel.mode.hosts().iter().any(|(name, _)| name.is_some()))
}

/// The host's local policy as the policy `RUN` writes it, parts 2 to 7.
#[derive(Debug, Default)]
struct LocalPolicy {
    /// The names of the modules `semodule -i` loads, in name order.
    modules: Vec<String>,
    /// § 7.3's sentences on the `typepermissive` statements of loaded
    /// modules.
    module_sentences: Vec<String>,
    /// `name=on|off`, for one `setsebool -P`.
    booleans: Vec<String>,
    /// `semanage fcontext -a -e` commands, the render's `/srv` one first.
    equivalences: Vec<String>,
    /// `semanage fcontext -a` label commands, in store order.
    labels: Vec<String>,
    /// `semanage port -a` commands, in store order.
    ports: Vec<String>,
    /// Permissive domains, one `semanage permissive -a` each.
    permissive: Vec<String>,
    /// Whether the render's own `/var/srv = /srv` is written.
    srv_added: bool,
    /// Comments in part order: module, boolean, equivalence, label and
    /// port FIXMEs and hazards.
    notes: Vec<String>,
    rows: Vec<SelinuxRow>,
    /// The report surfaces' rows ([`fcontext_summaries`]).
    summaries: Vec<FcontextSummary>,
}

impl LocalPolicy {
    fn needs_semanage(&self) -> bool {
        !(self.equivalences.is_empty()
            && self.labels.is_empty()
            && self.ports.is_empty()
            && self.permissive.is_empty())
    }

    /// Whether the `RUN` loads a module or sets a boolean, file context or
    /// port label: what the local policy paragraph is about.
    fn carries_settings(&self) -> bool {
        !(self.modules.is_empty()
            && self.booleans.is_empty()
            && self.equivalences.is_empty()
            && self.labels.is_empty()
            && self.ports.is_empty())
    }
}

fn local_policy(snap: &InspectionSnapshot) -> LocalPolicy {
    let mut out = LocalPolicy::default();
    let Some(sel) = snap.selinux.as_ref() else {
        return out;
    };
    let base = snap.baseline.as_ref().map(|b| &b.selinux);

    modules(snap, &mut out);
    disabled_module_notes(sel, &mut out.notes);
    booleans(sel, base, &mut out);
    fcontexts(snap, sel, base, &mut out);
    ports(sel, base, &mut out);
    out
}

/// Part 2 and part 7's modules ([`carried_modules`]): the names to load,
/// the permissive domains, and a comment line and audit row for each
/// module not carried; a carried module's `typepermissive` statements get
/// § 7.3's sentences.
fn modules(snap: &InspectionSnapshot, out: &mut LocalPolicy) {
    for carried in carried_modules(snap) {
        match carried {
            CarriedModule::Load(module) => {
                out.modules.push(module.name.to_string());
                permissive_effect_notes(module, out);
            }
            CarriedModule::Permissive { domain, module } => {
                out.permissive.push(domain.to_string());
                permissive_domain_row(domain, module, &mut out.rows);
            }
            CarriedModule::BaseHolds(module) => {
                out.rows.push(SelinuxRow::BaseHoldsModule {
                    name: module.name.to_string(),
                });
                // The image is permissive for the domain through the base's
                // copy, so no `semanage permissive -a`, but a fleet's report
                // still names the hosts it ran permissive on.
                if let Some(domain) = module.permissive_type() {
                    permissive_domain_row(domain, module, &mut out.rows);
                }
            }
            CarriedModule::NotCarried { name, why } => {
                let (line, row) = not_carried_note(name, why);
                out.notes.push(line);
                out.rows.push(row);
            }
        }
    }
    out.modules.sort();
}

/// The comment line and audit row for a module not carried.
fn not_carried_note(name: &ModuleName, why: NotCarriedWhy<'_>) -> (String, SelinuxRow) {
    let name_ = name.to_string();
    match why {
        NotCarriedWhy::BaseHoldsOther => (
            format!(
                "# Module {name} is not loaded: this base has its own {name}, which semodule -i \
                 would replace without an error."
            ),
            SelinuxRow::ModuleBaseHoldsOther { name: name_ },
        ),
        NotCarriedWhy::BaseTurnedOff => (
            format!(
                "# Module {name} is not loaded: this base turned its own {name} off, so \
                 semodule -i would install it turned off."
            ),
            SelinuxRow::ModuleBaseTurnedOff { name: name_ },
        ),
        NotCarriedWhy::Redacted => (
            format!(
                "# Module {name} is not loaded: redaction changed its text. semodule -c -E \
                 {name} on the host writes it."
            ),
            SelinuxRow::ModuleRedacted { name: name_ },
        ),
        NotCarriedWhy::FleetConflict(conflict) => {
            let groups: Vec<String> = conflict
                .variants
                .iter()
                .enumerate()
                .map(|(idx, variant)| {
                    let which = if idx == 0 { "one version" } else { "another" };
                    format!("{which} on {}", variant.hosts.join(", "))
                })
                .collect();
            (
                format!(
                    "# FIXME: module {name} differs across hosts, not carried: {}",
                    groups.join("; ")
                ),
                SelinuxRow::ModuleConflict {
                    name: name_,
                    hosts: conflict.variants.iter().map(|v| v.hosts.clone()).collect(),
                },
            )
        }
    }
}

/// § 7.3: a loaded module whose `typepermissive` statements make a domain
/// permissive says so, by type for a top-level statement and as not
/// resolved for a nested one. The module is carried as it is either way.
fn permissive_effect_notes(module: &LocalModule, out: &mut LocalPolicy) {
    let effects = module.permissive_effects();
    let name = module.name.as_str();
    let hosts = module_hosts(module);
    if !effects.types.is_empty() {
        out.module_sentences.push(format!(
            "# Module {name} also makes {} permissive.",
            effects.types.join(", ")
        ));
        out.rows.push(SelinuxRow::ModulePermissiveEffects {
            name: name.to_string(),
            types: effects.types.iter().map(|t| t.to_string()).collect(),
            hosts: hosts.clone(),
        });
    }
    if effects.unresolved {
        out.module_sentences.push(format!(
            "# Module {name} has typepermissive statements inside other statements;"
        ));
        out.module_sentences
            .push("# which domains they make permissive was not worked out, so read them.".into());
        out.rows.push(SelinuxRow::ModulePermissiveUnresolved {
            name: name.to_string(),
            hosts,
        });
    }
}

/// A fleet's [`SelinuxRow::PermissiveDomain`] for `domain`, held by
/// `module`; nothing for a single host.
fn permissive_domain_row(domain: &str, module: &LocalModule, rows: &mut Vec<SelinuxRow>) {
    let hosts = module_hosts(module);
    if !hosts.is_empty() {
        rows.push(SelinuxRow::PermissiveDomain {
            domain: domain.to_string(),
            hosts,
        });
    }
}

/// The fleet hosts that hold `module`; empty for a single host.
fn module_hosts(module: &LocalModule) -> Vec<String> {
    module
        .aggregate
        .as_ref()
        .map(|prevalence| prevalence.hosts.clone())
        .unwrap_or_default()
}

/// The modules turned off with `semodule -d` (decision 21: unchanged).
fn disabled_module_notes(sel: &SelinuxSection, notes: &mut Vec<String>) {
    // Modules turned off with `semodule -d`. Named, with the command
    // commented out rather than run: a module the target's policy does not
    // ship fails the build, disabling a base module changes confinement
    // for everything it covers, and a fleet aggregate does not record
    // which hosts disabled it. A custom one is not in the image at all
    // until it is carried, so it has to be installed first.
    let (disabled, refused): (Vec<_>, Vec<_>) = sel
        .disabled_modules
        .iter()
        .partition(|m| is_module_name(&m.name));
    if !disabled.is_empty() {
        let names: Vec<&str> = disabled.iter().map(|m| m.name.as_str()).collect();
        notes.push(format!(
            "# FIXME: {} SELinux policy module(s) disabled on the host with `semodule -d`, \
             not carried: {}",
            names.len(),
            names.join(", ")
        ));
    }
    if !refused.is_empty() {
        let names: Vec<String> = refused.iter().map(|m| format!("{:?}", m.name)).collect();
        notes.push(format!(
            "# FIXME: {} SELinux policy module(s) disabled on the host whose name libsemanage \
             does not accept, no command suggested: {}",
            names.len(),
            names.join(", ")
        ));
    }
    if !disabled.is_empty() {
        let local: Vec<&str> = disabled
            .iter()
            .filter(|m| m.origin == ModuleOrigin::Local)
            .map(|m| m.name.as_str())
            .collect();
        if !local.is_empty() {
            notes.push(format!(
                "# Custom, so install it first (`semodule -c -E <name>` on the host writes \
                 <name>.cil): {}",
                local.join(", ")
            ));
        }
        let flags: Vec<String> = disabled.iter().map(|m| format!("-d {}", m.name)).collect();
        notes.push(format!("# RUN semodule {}", flags.join(" ")));
    }
}

/// Part 3: one `setsebool -P` for every boolean the base does not already
/// set to the host's value. A name outside the policy's boolean grammar is
/// never a boolean the target defines and could be a shell glob, so it is
/// named instead. A boolean a fleet's hosts set differently is named with
/// the hosts on each side and not set: either value would let host order
/// choose.
fn booleans(sel: &SelinuxSection, base: Option<&BaseSelinux>, out: &mut LocalPolicy) {
    for b in &sel.boolean_overrides {
        if !is_boolean_name(&b.name) {
            out.notes.push(format!(
                "# FIXME: boolean name is not an SELinux boolean name, skipped: {:?}={}",
                b.name,
                b.value_word()
            ));
        } else if base.is_some_and(|base| base.booleans.get(&b.name) == Some(&b.value)) {
            out.rows.push(SelinuxRow::BaseHoldsBoolean {
                name: b.name.clone(),
                value: b.value,
            });
        } else {
            out.booleans.push(format!("{}={}", b.name, b.value_word()));
        }
    }
    for c in &sel.boolean_conflicts {
        out.notes.push(format!(
            "# FIXME: boolean {} is set differently across hosts, not carried: \
             on on {}; off on {}",
            c.name,
            c.on_hosts.join(", "),
            c.off_hosts.join(", ")
        ));
    }
}

/// Part 6: one `semanage port -a` per included port label the base does
/// not already hold.
fn ports(sel: &SelinuxSection, base: Option<&BaseSelinux>, out: &mut LocalPolicy) {
    for pl in sel
        .port_labels
        .iter()
        .filter(|pl| pl.disposition.is_included())
    {
        if !super::containerfile::port_label_renders(pl) {
            out.notes.push(format!(
                "# FIXME: port label is not one semanage port takes, skipped: {:?} {:?} {:?}",
                pl.label_type, pl.protocol, pl.port
            ));
            continue;
        }
        let key = PortLabelKey {
            protocol: pl.protocol.clone(),
            port: pl.port.clone(),
            label_type: pl.label_type.clone(),
        };
        if base.is_some_and(|base| base.port_labels.contains(&key)) {
            out.rows.push(SelinuxRow::BaseHoldsPort {
                protocol: key.protocol,
                port: key.port,
                label_type: key.label_type,
            });
        } else {
            out.ports.push(format!(
                "semanage port -a -t {} -p {} {}",
                pl.label_type, pl.protocol, pl.port
            ));
        }
    }
}

/// The equivalences the image has before the policy `RUN` adds any: the
/// base's `file_contexts.subs`, then its `subs_dist`, subject to target.
fn base_equivalences(base: Option<&BaseSelinux>) -> Vec<(&str, &str)> {
    let Some(base) = base else {
        return Vec::new();
    };
    base.fcontext_rules
        .iter()
        .filter_map(equivalence_pair)
        .chain(
            base.policy_equivalences
                .iter()
                .map(|(subject, target)| (subject.as_str(), target.as_str())),
        )
        .collect()
}

/// The first equivalence in `known` whose subject is `subject`.
fn target_of<'a>(known: &[(&'a str, &'a str)], subject: &str) -> Option<&'a str> {
    known
        .iter()
        .find(|(s, _)| *s == subject)
        .map(|(_, target)| *target)
}

/// Whether the base links `/srv` to `/var/srv`, the layout the render's
/// own equivalence is for.
fn base_links_srv(snap: &InspectionSnapshot) -> bool {
    let Some(base) = snap.baseline.as_ref() else {
        return false;
    };
    Destination::new(SRV)
        .ok()
        .and_then(|key| base.paths.get(&key))
        .is_some_and(|path| {
            matches!(path, BasePath::DirectoryLink { target }
                if target.trim_start_matches('/') == SRV_LINK_TARGET)
        })
}

/// § 7.2 hazard (1): the base already maps `subject` to `base_target`.
fn hazard_1_lines(subject: &str, labeled_like: &str, base_target: &str) -> [String; 3] {
    [
        format!(
            "# {subject} follows {base_target} in this base, so the {labeled_like} equivalence \
             is not added:"
        ),
        "# adding it would replace that mapping without an error. Decide which one".into(),
        format!("# {subject} should follow and add it with semanage fcontext -a -e."),
    ]
}

/// § 7.2 hazard (2): `spec` sits under `subject`, which the image labels
/// like `labeled_like`.
fn hazard_2_lines(spec: &str, type_: &str, subject: &str, labeled_like: &str) -> [String; 3] {
    [
        format!("# '{spec}' {type_} is not added: this image labels"),
        format!("# {subject} like {labeled_like}, so the rule would never apply. Write it for the"),
        format!("# same path under {labeled_like} instead."),
    ]
}

/// Whether `spec` starts with `subject` followed by its end or by any
/// character but a letter, digit, `_` or `-` (§ 7.2 hazard (2)): lookup
/// rewrites such a path before matching, so the rule never applies.
fn under_subject(spec: &str, subject: &str) -> bool {
    spec.strip_prefix(subject).is_some_and(|rest| {
        rest.chars()
            .next()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
    })
}

/// Why the summary row of a setting the base already holds is not applied.
const BASE_HOLDS: &str = "this base already has it";

/// Parts 4 and 5: the equivalences, the render's `/srv` one first, then the
/// host's in store order; then every label rule in store order
/// (decision 10). The hazards are decided here (decision 6).
fn fcontexts(
    snap: &InspectionSnapshot,
    sel: &SelinuxSection,
    base: Option<&BaseSelinux>,
    out: &mut LocalPolicy,
) {
    let base_known = base_equivalences(base);
    // Every equivalence the image holds once the `RUN` has run: hazard
    // (2)'s known subjects.
    let mut known = base_known.clone();
    let mut summaries: Vec<Option<FcontextSummary>> = vec![None; sel.fcontext_rules.len()];
    let mut synthesized: Option<FcontextSummary> = None;

    // The render's own `/var/srv = /srv`: needed when the base links `/srv`
    // there and a `/srv` rule is carried, unless the host maps `/var/srv`
    // itself with an equivalence the render can write. One it refuses
    // writes no line, so it cannot stand in for the mapping. One the base
    // already holds or maps elsewhere writes no line either, but then the
    // base maps `/var/srv`, and the synthesized one would be skipped too.
    let srv_rule = sel.fcontext_rules.iter().any(|rule| {
        ReplayRule::of(rule).is_some_and(|r| {
            is_included(rule) && is_renderable(rule) && begins_with_toplevel(r.spec, SRV)
        })
    });
    let host_maps_var_srv = sel
        .fcontext_rules
        .iter()
        .any(|rule| is_included(rule) && is_renderable(rule) && subject_of(rule) == Some(VAR_SRV));
    if base_links_srv(snap) && srv_rule && !host_maps_var_srv {
        let rule = FcontextRule::Equivalence {
            subject: VAR_SRV.into(),
            labeled_like: SRV.into(),
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        };
        let action = match target_of(&base_known, VAR_SRV) {
            None => {
                let command = equivalence_command(VAR_SRV, SRV);
                out.equivalences.push(command.clone());
                out.srv_added = true;
                known.push((VAR_SRV, SRV));
                BuildAction::Emits(command)
            }
            Some(SRV) => BuildAction::Skips(BASE_HOLDS.into()),
            Some(base_target) => {
                out.notes.extend(hazard_1_lines(VAR_SRV, SRV, base_target));
                out.rows.push(SelinuxRow::EquivalenceHazard {
                    subject: VAR_SRV.into(),
                    labeled_like: SRV.into(),
                    base_target: base_target.into(),
                });
                BuildAction::Skips(hazard_1_cause(VAR_SRV, base_target))
            }
        };
        synthesized = Some(FcontextSummary {
            rule,
            origin: Some(EquivalenceOrigin::Synthesized {
                reason: format!("{SRV} is a link to {VAR_SRV} on this base"),
            }),
            action,
        });
    }

    // The host's equivalences, in store order.
    for (idx, rule) in sel.fcontext_rules.iter().enumerate() {
        let Some((subject, labeled_like)) = equivalence_pair(rule) else {
            continue;
        };
        let action = if !is_included(rule) {
            BuildAction::Skips(exclusion_cause(rule))
        } else if !is_renderable(rule) {
            let cause = unrenderable_cause(rule);
            out.notes.push(format!("{FCONTEXT_FIXME}{cause}"));
            BuildAction::Skips(cause)
        } else {
            match target_of(&base_known, subject) {
                Some(target) if target == labeled_like => {
                    out.rows.push(SelinuxRow::BaseHoldsEquivalence {
                        subject: subject.into(),
                        labeled_like: labeled_like.into(),
                    });
                    BuildAction::Skips(BASE_HOLDS.into())
                }
                Some(base_target) => {
                    out.notes
                        .extend(hazard_1_lines(subject, labeled_like, base_target));
                    out.rows.push(SelinuxRow::EquivalenceHazard {
                        subject: subject.into(),
                        labeled_like: labeled_like.into(),
                        base_target: base_target.into(),
                    });
                    BuildAction::Skips(hazard_1_cause(subject, base_target))
                }
                None => {
                    let command = equivalence_command(subject, labeled_like);
                    out.equivalences.push(command.clone());
                    known.push((subject, labeled_like));
                    BuildAction::Emits(command)
                }
            }
        };
        summaries[idx] = Some(FcontextSummary {
            rule: rule.clone(),
            origin: Some(EquivalenceOrigin::Collected),
            action,
        });
    }

    // The label rules, all of the host's, in store order.
    let label_notes_at = out.notes.len();
    for (idx, rule) in sel.fcontext_rules.iter().enumerate() {
        if let FcontextRule::Unparsed { .. } = rule {
            let cause = unrenderable_cause(rule);
            out.notes.push(format!("{FCONTEXT_FIXME}{cause}"));
            summaries[idx] = Some(skipped(rule.clone(), cause));
            continue;
        }
        let Some(replay) = ReplayRule::of(rule) else {
            continue;
        };
        let action = if !is_included(rule) {
            BuildAction::Skips(exclusion_cause(rule))
        } else if !is_renderable(rule) {
            let cause = unrenderable_cause(rule);
            out.notes.push(format!("{FCONTEXT_FIXME}{cause}"));
            BuildAction::Skips(cause)
        } else if let Some((subject, labeled_like)) = known
            .iter()
            .find(|(subject, _)| under_subject(replay.spec, subject))
        {
            let type_ = replay.context.map_or(UNLABEL_TYPE, |c| c.type_.as_str());
            out.notes
                .extend(hazard_2_lines(replay.spec, type_, subject, labeled_like));
            out.rows.push(SelinuxRow::LabelRuleHazard {
                spec: replay.spec.into(),
                subject: (*subject).into(),
                labeled_like: (*labeled_like).into(),
            });
            BuildAction::Skips(format!(
                "this image labels {subject} like {labeled_like}, so the rule would never \
                 apply; write it for the same path under {labeled_like}"
            ))
        } else {
            let args = label_args(replay.file_type, replay.context);
            let command = format!("semanage fcontext -a {args} {}", shell_word(replay.spec));
            out.labels.push(command.clone());
            BuildAction::Emits(command)
        };
        summaries[idx] = Some(FcontextSummary {
            rule: rule.clone(),
            origin: None,
            action,
        });
    }

    let base_labels = base.map_or(0, |base| {
        base.fcontext_rules
            .iter()
            .filter(|rule| ReplayRule::of(rule).is_some())
            .count()
    });
    if base_labels > 0 {
        out.rows
            .push(SelinuxRow::BaseLabelRules { count: base_labels });
    }
    if !out.labels.is_empty() {
        let mut intro = Vec::new();
        if sel.fcontext_source == FcontextSource::SemanageList {
            intro.push(SEMANAGE_LIST_NOTE.to_string());
        }
        if base_labels > 0 {
            intro.extend(BASE_LABEL_COMMENT.map(String::from));
        }
        out.notes.splice(label_notes_at..label_notes_at, intro);
    }

    out.summaries = synthesized
        .into_iter()
        .chain(summaries.into_iter().flatten())
        .collect();
}

/// `semanage fcontext -a -e <labeled_like> <subject>`, each operand quoted
/// only when it needs it.
fn equivalence_command(subject: &str, labeled_like: &str) -> String {
    format!(
        "semanage fcontext -a -e {} {}",
        shell_word(labeled_like),
        shell_word(subject)
    )
}

/// The summary cause of hazard (1).
fn hazard_1_cause(subject: &str, base_target: &str) -> String {
    format!(
        "{subject} follows {base_target} in this base, and adding this equivalence would \
         replace that mapping without an error"
    )
}

// ---------------------------------------------------------------------------
// The report surfaces (§ 4)
// ---------------------------------------------------------------------------

/// Where an equivalence came from.
#[derive(Debug, Clone, PartialEq)]
pub enum EquivalenceOrigin {
    /// Collected from the host's `file_contexts.subs`.
    Collected,
    /// The render's own `/var/srv = /srv`.
    Synthesized { reason: String },
}

/// What the policy `RUN` does with one row, as the audit and HTML reports
/// show it.
///
/// Two variants rather than a command and a reason side by side: "no command
/// and no reason" and "a command and a reason" are both lies about the build,
/// and neither is expressible here.
#[derive(Debug, Clone, PartialEq)]
pub enum BuildAction {
    /// The command the `RUN` writes for this row.
    Emits(String),
    /// The `RUN` writes no command for this row, and why.
    Skips(String),
}

/// One row of the fcontext story the reports tell: a collected rule, or the
/// render's own equivalence, with what the build does about it.
///
/// Both report surfaces read this rather than walking `fcontext_rules`
/// themselves, because the gap that matters is between what the Containerfile
/// does and what a report says it does, and a second walk is a second place
/// for that gap to open.
#[derive(Debug, Clone, PartialEq)]
pub struct FcontextSummary {
    /// The rule this row speaks for. Owned because the render's own
    /// equivalence has no counterpart in the snapshot.
    pub rule: FcontextRule,
    /// Where an equivalence came from. `None` for a label, an unlabel, and an
    /// unparsed line.
    pub origin: Option<EquivalenceOrigin>,
    pub action: BuildAction,
}

/// Whether a rule carries a disposition, and so is one the § 4 count line
/// counts. An `Unparsed` line is display-only: nothing decided it and nothing
/// can include it.
pub fn is_decision_bearing(rule: &FcontextRule) -> bool {
    !matches!(rule, FcontextRule::Unparsed { .. })
}

/// How a row is named on the report surfaces: the identity an operator
/// recognises from their own policy, not the command it renders as.
pub fn summary_label(rule: &FcontextRule) -> String {
    match rule {
        FcontextRule::Label {
            spec,
            file_type,
            context,
            ..
        } => format!(
            "{spec}{} -> {}",
            file_type_suffix(*file_type),
            context.type_
        ),
        FcontextRule::Unlabel {
            spec, file_type, ..
        } => format!("{spec}{} -> <<none>>", file_type_suffix(*file_type)),
        FcontextRule::Equivalence {
            subject,
            labeled_like,
            ..
        } => format!("{subject} = {labeled_like}"),
        // The line is its own identity: nothing was parsed out of it to name
        // it by.
        FcontextRule::Unparsed { raw, .. } => raw.clone(),
    }
}

/// The `-f` scope a rule carries, or nothing for the default.
fn file_type_suffix(file_type: FcontextFileType) -> String {
    file_type
        .semanage_flag()
        .map(|flag| format!(" (-f {flag})"))
        .unwrap_or_default()
}

/// The parenthetical both report surfaces put after a row's name: where it
/// came from, when that is not already obvious, and what the build does
/// about it. One function, so the two surfaces word a row identically.
pub fn summary_disposition(row: &FcontextSummary) -> String {
    let mut clauses = Vec::new();
    if let Some(EquivalenceOrigin::Synthesized { reason }) = &row.origin {
        clauses.push(format!("synthesized by inspectah: {reason}"));
    }
    clauses.push(match &row.action {
        BuildAction::Emits(_) => "applied".to_string(),
        BuildAction::Skips(cause) => format!("not applied: {cause}"),
    });
    clauses.join("; ")
}

/// The command the `RUN` writes for a row, when it writes one.
pub fn summary_command(row: &FcontextSummary) -> Option<&str> {
    match &row.action {
        BuildAction::Emits(command) => Some(command),
        BuildAction::Skips(_) => None,
    }
}

/// Every fcontext row the reports show: the render's own equivalence
/// first, then the collected rules in collected order.
///
/// Excluded rules are rows here, not omissions (§ 4 lists "dispositions",
/// plural). Dropping them would make a contested key vanish from the report
/// entirely, which is the one thing the aggregate merge's exclusion exists to
/// prevent.
pub fn fcontext_summaries(snap: &InspectionSnapshot) -> Vec<FcontextSummary> {
    local_policy(snap).summaries
}

/// Why a rule nobody included is not in the export: the build outcome
/// with the rule's stored reason from the catalog (convergence spec § 10),
/// so the report gives the reason the default actually recorded.
///
/// On a fleet the host facts come first. `aggregate_count` is the only
/// thing that separates a key only some hosts carry from a key every host
/// carries and disagrees about, and an audit that prints "excluded" for
/// both erases the distinction the aggregate merge exists to surface.
/// `aggregate_hosts` names *which* hosts dissent and never *what* they
/// carry, so the line stops there.
fn exclusion_cause(rule: &FcontextRule) -> String {
    let excluded = match disposition_of(rule).and_then(|d| reason_sentence(d, &no_escape)) {
        Some(reason) => format!("excluded from the export: {reason}"),
        None => "excluded from the export.".to_string(),
    };
    let Some(prevalence) = aggregate_of(rule) else {
        return excluded;
    };
    let total = prevalence.total;
    let shown = prevalence.hosts.join(", ");

    let Some(key_count) = prevalence.aggregate_count else {
        return format!(
            "this rule is on {} of {total} hosts ({shown}); {excluded} Include it explicitly \
             to ship it.",
            prevalence.count
        );
    };

    let dissenting: Vec<&str> = prevalence
        .aggregate_hosts
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(String::as_str)
        .filter(|host| !prevalence.hosts.iter().any(|kept| kept == host))
        .collect();
    format!(
        "{key_count} of {total} hosts define this rule and disagree on its content; the \
         content shown is the one carried by {shown}; it differs on {}; {excluded} Include it \
         explicitly to ship the content shown.",
        dissenting.join(", ")
    )
}

/// A parsed rule's disposition; an unparsed rule has none.
fn disposition_of(rule: &FcontextRule) -> Option<&Disposition> {
    match rule {
        FcontextRule::Label { disposition, .. }
        | FcontextRule::Unlabel { disposition, .. }
        | FcontextRule::Equivalence { disposition, .. } => Some(disposition),
        FcontextRule::Unparsed { .. } => None,
    }
}

fn aggregate_of(rule: &FcontextRule) -> Option<&AggregatePrevalence> {
    match rule {
        FcontextRule::Label { aggregate, .. }
        | FcontextRule::Unlabel { aggregate, .. }
        | FcontextRule::Equivalence { aggregate, .. } => aggregate.as_ref(),
        FcontextRule::Unparsed { .. } => None,
    }
}

fn skipped(rule: FcontextRule, cause: String) -> FcontextSummary {
    FcontextSummary {
        rule,
        origin: None,
        action: BuildAction::Skips(cause),
    }
}

/// The two variants a label command is written for, carrying only the
/// fields it needs. Converting once here is what keeps
/// `FcontextRule::Equivalence` and `FcontextRule::Unparsed` out of
/// [`label_args`], whose `None` context means "write `<<none>>`".
struct ReplayRule<'a> {
    spec: &'a str,
    file_type: FcontextFileType,
    /// `None` for an `Unlabel`, which carries no context field.
    context: Option<&'a SelinuxContext>,
}

impl<'a> ReplayRule<'a> {
    fn of(rule: &'a FcontextRule) -> Option<Self> {
        match rule {
            FcontextRule::Label {
                spec,
                file_type,
                context,
                ..
            } => Some(ReplayRule {
                spec,
                file_type: *file_type,
                context: Some(context),
            }),
            FcontextRule::Unlabel {
                spec, file_type, ..
            } => Some(ReplayRule {
                spec,
                file_type: *file_type,
                context: None,
            }),
            _ => None,
        }
    }
}

/// The arguments of a label command before the spec, in canonical flag
/// order (`-f`, `-r`, `-s`, `-t`, the man page's letter order).
///
/// `context` is `None` for an `Unlabel`, which carries no context field and
/// writes the `<<none>>` literal instead. The two are parameters rather than
/// a `&FcontextRule` so that no other variant can reach this function and
/// pick up an unlabel by default.
fn label_args(file_type: FcontextFileType, context: Option<&SelinuxContext>) -> String {
    let mut args: Vec<String> = file_type
        .semanage_flag()
        .map(|f| format!("-f {f}"))
        .into_iter()
        .collect();
    match context {
        Some(ctx) => {
            if let Some(level) = ctx.level.as_deref()
                && level != DEFAULT_LEVEL
            {
                args.push(format!("-r {level}"));
            }
            if ctx.user != DEFAULT_USER {
                args.push(format!("-s {}", ctx.user));
            }
            args.push(format!("-t {}", ctx.type_));
        }
        None => args.push(format!("-t {UNLABEL_TYPE_ARG}")),
    }
    args.join(" ")
}

/// The cause of a rule no operand check passed: every failing operand with
/// its reason, then enough of the rule to locate it in the source host's
/// policy.
fn unrenderable_cause(rule: &FcontextRule) -> String {
    if let FcontextRule::Unparsed { raw, .. } = rule {
        // The line is its own identity.
        return format!("{raw:?} ({UNPARSED_LINE})");
    }
    let faults: Vec<String> = rule_faults(rule)
        .iter()
        .map(|f| format!("{:?} ({}: {})", f.value, f.field, f.reason))
        .collect();
    format!("{}; {}", faults.join(", "), rule_identity(rule))
}

/// How a rule is named once its own operands can no longer be trusted to
/// name it.
fn rule_identity(rule: &FcontextRule) -> String {
    match rule {
        FcontextRule::Label { spec, context, .. } => {
            format!("the rule labels {spec:?} as type {:?}", context.type_)
        }
        FcontextRule::Unlabel { spec, .. } => format!("the rule unlabels {spec:?}"),
        FcontextRule::Equivalence {
            subject,
            labeled_like,
            ..
        } => format!("the rule maps {subject:?} to {labeled_like:?}"),
        FcontextRule::Unparsed { raw, .. } => format!("the collected line was {raw:?}"),
    }
}

// ---------------------------------------------------------------------------
// Operand validation (§ 3.1 rule 4; SELinux mode and policy spec § 7.2
// Command safety)
// ---------------------------------------------------------------------------

const NOT_ABSOLUTE: &str = "it is not an absolute path";
const UNQUOTABLE_BYTE: &str = "it carries an apostrophe or a control character";
const HAS_WHITESPACE: &str = "it carries whitespace";
const REGEX_CHARACTER: &str = "it carries a regex character, and -e takes a literal path";
const NOT_BARE_TOKEN: &str = "it is not a bare token";
const UNPARSED_LINE: &str = "the collector could not place this line";

/// One operand that stops its rule from being rendered.
struct OperandFault<'a> {
    /// The field the operand came from, named as § 3.1 names it.
    field: &'static str,
    value: &'a str,
    reason: &'static str,
}

/// Why a label `spec` cannot be rendered, if it cannot. Whitespace is
/// refused although quoting would make it inert: no real file context
/// expression holds one, and `semanage fcontext -l` columns are split on
/// it.
fn spec_fault(spec: &str) -> Option<&'static str> {
    if !spec.starts_with('/') {
        // `semanage fcontext -a --help` answers with usage text and exits 0,
        // so a spec that is not a path would skip its rule silently.
        Some(NOT_ABSOLUTE)
    } else if spec.contains(is_unquotable) {
        Some(UNQUOTABLE_BYTE)
    } else if spec.contains(char::is_whitespace) {
        Some(HAS_WHITESPACE)
    } else {
        None
    }
}

/// Why an equivalence operand cannot be rendered, if it cannot. It is
/// additionally a literal absolute path prefix: `-e` takes a path, not a
/// regex.
fn equivalence_operand_fault(operand: &str) -> Option<&'static str> {
    if !operand.starts_with('/') {
        Some(NOT_ABSOLUTE)
    } else if operand.contains(is_unquotable) {
        Some(UNQUOTABLE_BYTE)
    } else if operand.contains(char::is_whitespace) {
        Some(HAS_WHITESPACE)
    } else if operand.contains(EQUIVALENCE_FORBIDDEN) {
        Some(REGEX_CHARACTER)
    } else {
        None
    }
}

/// `type_`, `user` and `level` are the only operands a label command
/// carries unquoted, so this check, and not any quoting, is what keeps them
/// inert. It is coupled to [`label_args`]: a field is checked exactly when
/// it is written.
pub(super) fn bare_token_fault(token: &str) -> Option<&'static str> {
    let ok = !token.is_empty()
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'));
    (!ok).then_some(NOT_BARE_TOKEN)
}

/// Every operand of a rule that cannot be rendered, in the order the command
/// would have carried them. Empty means the rule renders.
fn rule_faults(rule: &FcontextRule) -> Vec<OperandFault<'_>> {
    fn fault<'a>(
        field: &'static str,
        value: &'a str,
        reason: Option<&'static str>,
    ) -> Option<OperandFault<'a>> {
        reason.map(|reason| OperandFault {
            field,
            value,
            reason,
        })
    }

    let mut faults = Vec::new();
    match rule {
        FcontextRule::Label { spec, context, .. } => {
            faults.extend(fault("spec", spec, spec_fault(spec)));
            faults.extend(fault(
                "type",
                &context.type_,
                bare_token_fault(&context.type_),
            ));
            if context.user != DEFAULT_USER {
                faults.extend(fault(
                    "user",
                    &context.user,
                    bare_token_fault(&context.user),
                ));
            }
            if let Some(level) = context.level.as_deref()
                && level != DEFAULT_LEVEL
            {
                faults.extend(fault("level", level, bare_token_fault(level)));
            }
        }
        FcontextRule::Unlabel { spec, .. } => {
            faults.extend(fault("spec", spec, spec_fault(spec)));
        }
        FcontextRule::Equivalence {
            subject,
            labeled_like,
            ..
        } => {
            faults.extend(fault(
                "subject",
                subject,
                equivalence_operand_fault(subject),
            ));
            faults.extend(fault(
                "labeled_like",
                labeled_like,
                equivalence_operand_fault(labeled_like),
            ));
        }
        FcontextRule::Unparsed { raw, .. } => {
            faults.extend(fault("raw", raw, Some(UNPARSED_LINE)));
        }
    }
    faults
}

/// Whether every operand of a rule passed its check.
fn is_renderable(rule: &FcontextRule) -> bool {
    rule_faults(rule).is_empty()
}

// ---------------------------------------------------------------------------
// Rule plumbing
// ---------------------------------------------------------------------------

/// Whether the export carries this rule at all. An `Unparsed` line never is:
/// nothing decided it, so nothing can include it.
pub fn is_included(rule: &FcontextRule) -> bool {
    match rule {
        FcontextRule::Label { disposition, .. }
        | FcontextRule::Unlabel { disposition, .. }
        | FcontextRule::Equivalence { disposition, .. } => disposition.is_included(),
        FcontextRule::Unparsed { .. } => false,
    }
}

fn equivalence_pair(rule: &FcontextRule) -> Option<(&str, &str)> {
    match rule {
        FcontextRule::Equivalence {
            subject,
            labeled_like,
            ..
        } => Some((subject, labeled_like)),
        _ => None,
    }
}

fn subject_of(rule: &FcontextRule) -> Option<&str> {
    equivalence_pair(rule).map(|(subject, _)| subject)
}

/// A spec begins with a top level when it equals it, or continues with `/`
/// or `(` (§ 3.1).
fn begins_with_toplevel(spec: &str, toplevel: &str) -> bool {
    match spec.strip_prefix(toplevel) {
        Some("") => true,
        Some(rest) => rest.starts_with('/') || rest.starts_with('('),
        None => false,
    }
}
