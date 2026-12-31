//! Secrets review renderer: produces `secrets-review.md`, every
//! redaction finding grouped by the file it is in, each file with one line
//! on how to supply the real value at deploy time.
//!
//! The file holds paths, finding names and placeholder forms only, never a
//! byte of a secret: every cell is a path, an enum-owned label or a
//! finding's own text, and nothing is read from file content.

use std::collections::{BTreeMap, BTreeSet};

use inspectah_core::redaction::{
    CredentialStore, URL_CREDENTIAL_MASK, URL_USERINFO_PLACEHOLDER, redaction_token,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::AdvisoryType;
use inspectah_core::types::machine_state::{ProvisioningNotice, ProvisioningStep};
use inspectah_core::types::redaction::{
    DetectionMethod, InPlaceBasis, RedactionFinding, RedactionKind, SecretInPlace,
};

use inspectah_core::types::nonrpm::{FileType, PayloadRedaction, UncheckedPayload};

use super::configtree::{
    Destination, KARGS_PATH, owed_kernel_arguments, staged_quadlets, staged_writes,
    unmanaged_file_withheld,
};
use super::crontabs::{CrontabPlan, crontab_user};
use super::findings::{
    FindingCounts, InPlaceCounts, LIST_IS_PARTIAL, NOTHING_FOUND, Outcome, files, listed,
};
use super::machine_state::class_rows;
use super::md_literal::{md_code, md_code_cell};
use super::mount_rename::MountDecision;
use super::unmanaged::UnmanagedDestination;
use crate::redaction::engine::VERSIONLOCK_OUTPUT_PATH;
use crate::redaction::in_place::row_path;

/// The published page on moving a secret out of a file and the image,
/// `docs/how-to/move-secrets-out.md`.
const MOVE_SECRETS_OUT_URL: &str =
    "https://marrusl.github.io/inspectah/how-to/move-secrets-out.html";
/// The path kernel command line findings carry.
const CMDLINE_PATH: &str = "/proc/cmdline";
/// The account database whose hashes the shadow pass replaces.
const SHADOW_PATH: &str = "/etc/shadow";
/// The mount table whose options the storage pass replaces.
const FSTAB_PATH: &str = "/etc/fstab";
/// The directory dnf reads `.repo` files from.
const YUM_REPOS_DIR: &str = "/etc/yum.repos.d/";
/// The prefix redaction gives a running container's environment.
const CONTAINER_PREFIX: &str = "container:";
/// The pattern name of a password hash in an account database.
const SHADOW_HASH_PATTERN: &str = "shadow_hash";
/// The pattern name of a registry login in a language package manifest.
const MANIFEST_AUTH_PATTERN: &str = "manifest_registry_auth";
/// The pattern name of a collector's note on what may be a secret.
const HINT_PATTERN: &str = "inspector_hint";

/// How to supply the real value of one file's redactions at deploy time:
/// the one line under each file heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SupplyAdvice {
    /// A machine-state file the export leaves out, with the step that
    /// replaces it on a deployed machine.
    MachineStateOwed(ProvisioningStep),
    /// A machine-state file the export leaves out that is recreated
    /// without operator action.
    MachineStateAutomatic,
    /// A machine-state file the export leaves out that the image does not
    /// need ([`ProvisioningNotice::None`]).
    MachineStateNotNeeded,
    /// A machine-state file an operator override carries.
    MachineStateCarried,
    /// Every finding left the whole file out.
    NotInImage,
    /// Every finding is flagged for review. `carried` when the export
    /// stages the file; otherwise where it goes is not known here, and the
    /// line does not say that nothing was replaced: in a mixed fleet,
    /// another host's version can have had a value replaced.
    ReviewOnly { carried: bool },
    /// The kernel command line; `owed` when the kargs file leaves out
    /// an operator argument because redaction replaced its value, which
    /// the provisioning steps then name.
    KernelArgument { owed: bool },
    /// Password hashes in the account database.
    AccountPassword,
    /// Password hashes there that `--preserve` kept, some or all.
    AccountPasswordKept,
    /// Values removed from the snapshot, which the image never held.
    ValueRemoved,
    /// A running container's environment.
    ContainerEnvironment,
    /// Credentials in mount options.
    MountOption,
    /// A package registry credential in a language package manifest.
    PackageRegistry,
    /// A credential in a `.repo` file's URL.
    RepoCredential,
    /// A personal crontab the image carries.
    CarriedCrontab,
    /// A file the image carries under `/usr`, read-only when deployed.
    CarriedInUsr,
    /// A file the image carries anywhere else, `/etc` in practice.
    Carried,
    /// An unmanaged file the export ships under `unmanaged/` with
    /// placeholders in place; `var_srv` when it is under `/srv`, which the
    /// Containerfile leaves to the `/var` strategy instead of copying.
    UnmanagedRedacted { var_srv: bool },
    /// An unmanaged file the export ships under `unmanaged/` as the scan
    /// read it, with nothing replaced in that copy.
    UnmanagedAsRead { var_srv: bool },
    /// An included unmanaged file the export leaves out because redaction
    /// could not check it.
    UnmanagedWithheld(UncheckedPayload),
    /// A file the image carries as a scan without redaction read it.
    CarriedAsRead,
    /// A file of a fleet that redaction ran on in part: the copy the export
    /// ships can be from either kind of host. `unmanaged` when that copy is
    /// under `unmanaged/`.
    EitherCopy { unmanaged: bool },
    /// The kernel command line of such a scan.
    KernelArgumentAsRead,
    /// Password hashes such a scan kept.
    AccountPasswordAsRead,
    /// A file not matched to anything the export stages. The image may
    /// still carry it another way, so the line says what is not known
    /// instead of asserting it is absent.
    Unmatched,
}

impl SupplyAdvice {
    /// The line for the file at `key`, plain text a person would write.
    fn line(self, key: &str) -> String {
        match self {
            Self::MachineStateOwed(step) => format!(
                "Left out of the image as this host's own state (see Provisioning steps in \
                 the audit report). At provisioning: {}.",
                step.command()
            ),
            Self::MachineStateAutomatic => "Left out of the image as this host's own state, and \
                 recreated on a deployed machine without operator action: nothing to supply."
                .into(),
            Self::MachineStateNotNeeded => "Left out of the image as this host's own state, and \
                 not needed in the image: nothing to supply."
                .into(),
            Self::MachineStateCarried => {
                "Carried in the image by an operator override although it \
                 is this host's own state, with placeholders in place: every machine built from \
                 the image gets this file, so put the real values in place on each machine at \
                 deploy time."
                    .into()
            }
            Self::NotInImage => "Not in the image, so nothing to do there. If a deployed machine \
                 needs this file, provision it at deploy time."
                .into(),
            Self::ReviewOnly { carried: true } => "Nothing was replaced, and the image carries \
                 this file. Check the flagged lines, and move any real secret out of the image \
                 into a deploy-time step."
                .into(),
            Self::ReviewOnly { carried: false } => "Check the flagged lines: \
                 if one holds a real secret and the image carries this file, move the value out \
                 of the image into a deploy-time step."
                .into(),
            Self::KernelArgument { owed: true } => format!(
                "A kernel argument whose value was redacted is left out of the image's kernel \
                 arguments file {}: pass each with its real value at install time, for example \
                 with `bootc install to-disk --karg`. Provisioning steps in the audit report \
                 names each one.",
                md_code(KARGS_PATH)
            ),
            Self::KernelArgument { owed: false } => "Not in the image: pass the real kernel \
                 argument at install time, for example with `bootc install to-disk --karg`."
                .into(),
            Self::AccountPassword => "The password hashes here were replaced: set each account's \
                 password at provisioning, for example with kickstart `user --password` or \
                 cloud-init."
                .into(),
            Self::AccountPasswordKept => "The hashes marked as kept are the host's real ones, \
                 because a scan ran with `--preserve`: share this export only with people you \
                 would give them to. For an account whose hash was replaced, set the password at \
                 provisioning."
                .into(),
            Self::ValueRemoved => "Not in the image. inspectah removed these values from the \
                 snapshot instead of replacing them: read them on the host, and set any that a \
                 deployed machine needs there at deploy time."
                .into(),
            Self::ContainerEnvironment => "A running container's environment, not a file: give \
                 the container the value at deploy time with `podman secret` or an environment \
                 file written at provisioning."
                .into(),
            Self::MountOption => "Keep mount credentials out of the image and supply them at \
                 deploy time. For SMB/CIFS, provision a mode-0600 file referenced by \
                 `credentials=`; for other filesystems, use the mount helper's supported \
                 credential mechanism."
                .into(),
            Self::PackageRegistry => "A registry credential for the build: give it to the build \
                 as a secret (`podman build --secret`) or a credential helper, never in the \
                 manifest."
                .into(),
            Self::RepoCredential => "A repository credential: give it to the build as a secret \
                 (`podman build --secret`), and write it at provisioning if deployed machines use \
                 this repo."
                .into(),
            Self::CarriedCrontab => format!(
                "Carried in the image with placeholders in place. A job with a placeholder \
                 still runs on schedule, so first put the real value in on each machine with \
                 {}, or remove the job. An image upgrade keeps that change.",
                md_code(&format!(
                    "crontab -u {} -e",
                    crontab_user(key).unwrap_or(key)
                ))
            ),
            Self::CarriedInUsr => "Carried in the image under `/usr`, which is read-only on a \
                 deployed machine: configure the program to read a file under `/etc` provisioned \
                 on each deployed machine, or a mounted secret supplied at deploy time."
                .into(),
            Self::Carried => "Carried in the image with placeholders in place: write the real \
                 values on each machine at deploy time, with a drop-in where the program reads \
                 one, a mounted secret, or a provisioning step. `/etc` keeps that local change \
                 across upgrades."
                .into(),
            Self::UnmanagedRedacted { var_srv: false } => format!(
                "Shipped in this export as {}, with placeholders in place, and the \
                 Containerfile copies it into the image, where it is read-only on a deployed \
                 machine: configure the program to read the real value from a file under `/etc` \
                 provisioned on each deployed machine, or from a mounted secret supplied at \
                 deploy time.",
                md_code(&shipped_copy(key))
            ),
            Self::UnmanagedRedacted { var_srv: true } => format!(
                "Shipped in this export as {}, with placeholders in place, for your `/var` \
                 strategy (the Containerfile does not copy it): put the real values in place \
                 when you restore it on each machine.",
                md_code(&shipped_copy(key))
            ),
            Self::UnmanagedAsRead { var_srv } => format!(
                "One copy in this export is {}, as the scan read it, with nothing replaced in \
                 it{}. Check it, and supply any real value at deploy time with a mounted \
                 secret or a provisioning step.",
                md_code(&shipped_copy(key)),
                if var_srv {
                    ", for your `/var` strategy"
                } else {
                    ", and the Containerfile copies it into the image"
                }
            ),
            Self::UnmanagedWithheld(reason) => format!(
                "Left out of this export and the image: inspectah could not check it for \
                 credentials, because {}. Check the file on the host; if a deployed machine \
                 needs it, supply it yourself, with any real value from a mounted secret or a \
                 provisioning step.",
                reason.describe()
            ),
            Self::CarriedAsRead => {
                "The image carries this file. If a value listed here is still in \
                 it, have each machine get that value at deploy time, from a drop-in, a mounted \
                 secret or a provisioning step, and take it out of this export."
                    .into()
            }
            Self::EitherCopy { unmanaged } => format!(
                "Redaction did not run on every host, so a copy of this file in this export{} can \
                 hold real values or placeholders. Check it, and have each machine get any real \
                 value at deploy time, from a drop-in, a mounted secret or a provisioning step.",
                if unmanaged {
                    format!(", such as {},", md_code(&shipped_copy(key)))
                } else {
                    String::new()
                }
            ),
            Self::KernelArgumentAsRead => format!(
                "A kernel argument, not a file. The image's kernel arguments file {} can hold it \
                 with its value. If it is still there, take it out, and pass it at install time, \
                 for example with `bootc install to-disk --karg`.",
                md_code(KARGS_PATH)
            ),
            Self::AccountPasswordAsRead => {
                "The host's real password hashes, as found at scan time. Set \
                 each account's password at provisioning, for example with kickstart `user \
                 --password` or cloud-init, and leave any hash that is still here out of the image."
                    .into()
            }
            Self::Unmatched => "Not matched to a file inspectah stages for the image, so check \
                 whether the image carries it another way. Wherever a deployed machine needs the \
                 value, supply it at deploy time with a mounted secret or a provisioning step."
                .into(),
        }
    }
}

impl SupplyAdvice {
    /// This advice in a fleet of raw and redacted hosts, where a finding
    /// does not say which host's copy ships: a line that says whether that
    /// copy has placeholders becomes one that is true of both. A file with
    /// no copy known in the export keeps its line, which claims neither. A
    /// carried crontab stays: hosts whose texts differ carry none.
    fn for_either_copy(self) -> Self {
        match self {
            Self::MachineStateCarried | Self::ReviewOnly { carried: true } | Self::Carried => {
                Self::EitherCopy { unmanaged: false }
            }
            Self::UnmanagedRedacted { .. } | Self::UnmanagedAsRead { .. } => {
                Self::EitherCopy { unmanaged: true }
            }
            other => other,
        }
    }
}

/// Where the export ships the unmanaged file at `key`.
fn shipped_copy(key: &str) -> String {
    format!("unmanaged/{}", key.trim_start_matches('/'))
}

/// What the image knows about where findings land: the destinations it
/// carries, the machine-state rows and the unmanaged payloads it ships,
/// each keyed by normalized path.
struct Carriage {
    carried: std::collections::BTreeSet<String>,
    machine_state: BTreeMap<String, SupplyAdvice>,
    /// Each regular unmanaged file the export ships under `unmanaged/`,
    /// with where it lands and what redaction did to the shipped copy.
    unmanaged: BTreeMap<String, (UnmanagedDestination, PayloadRedaction)>,
    /// Each included unmanaged file the export leaves out because
    /// redaction could not check it, with why.
    unmanaged_withheld: BTreeMap<String, UncheckedPayload>,
    /// The kargs file leaves out a kernel argument redaction replaced.
    owed_kargs: bool,
    /// A fleet with a raw host, listed secrets or not, and a value replaced
    /// on another. With none replaced, no copy has a placeholder.
    mixed_fleet: bool,
}

impl Carriage {
    fn of(snap: &InspectionSnapshot) -> Self {
        let staged = staged_writes(snap);
        let mut carried: std::collections::BTreeSet<String> = staged
            .writes
            .keys()
            .map(|d| d.as_str().to_owned())
            .collect();
        // A mount unit the stager renamed for a base link into `/var` is
        // carried under its new name, and its row is keyed by its own path.
        carried.extend(
            staged
                .mount_renames
                .iter()
                .filter(|(_, decision)| match decision {
                    MountDecision::Renamed(rename) => {
                        staged.writes.contains_key(&rename.destination)
                    }
                    MountDecision::NameTaken(_) | MountDecision::Kept(_) => false,
                })
                .map(|(host, _)| host.as_str().to_owned()),
        );
        // Quadlets are staged under `quadlet/` and copied to
        // `/etc/containers/systemd/` by the containers section. Only the
        // units the stager writes there are carried, by the row's own
        // path: one under a base link is kept under `base-links/` and
        // copied by nothing.
        carried.extend(
            staged_quadlets(snap)
                .values()
                .filter_map(|q| Destination::new(&q.path).ok())
                .map(|d| d.as_str().to_owned()),
        );
        carried.extend(CrontabPlan::of(snap).carried_host_paths());
        let base = super::machine_state::base_release(snap);
        let machine_state = class_rows(snap)
            .into_iter()
            .filter_map(|row| {
                let key = Destination::new(row.path).ok()?.as_str().to_owned();
                let advice = if row.included {
                    SupplyAdvice::MachineStateCarried
                } else {
                    match row.member.notice(base) {
                        ProvisioningNotice::Owed { step } => SupplyAdvice::MachineStateOwed(step),
                        ProvisioningNotice::Automatic { .. } => SupplyAdvice::MachineStateAutomatic,
                        ProvisioningNotice::None => SupplyAdvice::MachineStateNotNeeded,
                    }
                };
                Some((key, advice))
            })
            .collect();
        let regular_included = || {
            snap.unmanaged_files
                .iter()
                .flat_map(|s| &s.items)
                .filter(|f| f.disposition.is_included() && f.file_type != FileType::Symlink)
        };
        let unmanaged_withheld = regular_included()
            .filter_map(|f| {
                let reason = f.payload_redaction.withheld()?;
                Some((Destination::new(&f.path).ok()?.as_str().to_owned(), reason))
            })
            .collect();
        // A payload under a directory the base holds as a link is shipped
        // under `base-links/` and copied by nothing, so it is matched as
        // nothing the export stages.
        let unmanaged = regular_included()
            .filter(|f| {
                unmanaged_file_withheld(f).is_none()
                    && super::unmanaged::unmanaged_base_link(snap, f).is_none()
            })
            .filter_map(|f| {
                let key = Destination::new(&f.path).ok()?.as_str().to_owned();
                Some((
                    key,
                    (UnmanagedDestination::of(&f.path), f.payload_redaction),
                ))
            })
            .collect();
        Self {
            carried,
            machine_state,
            unmanaged,
            unmanaged_withheld,
            owed_kargs: !owed_kernel_arguments(snap).is_empty(),
            mixed_fleet: snap.aggregate_meta.is_some()
                && snap.is_unredacted()
                && FindingCounts::of(snap).replaced > 0,
        }
    }

    /// The line for the file at `key` that `advice` stands for.
    fn line(&self, advice: SupplyAdvice, key: &str) -> String {
        if self.mixed_fleet {
            advice.for_either_copy().line(key)
        } else {
            advice.line(key)
        }
    }

    /// Whether the export stages the file at `key`.
    fn is_carried(&self, key: &str) -> bool {
        self.carried.contains(key)
            || self
                .unmanaged
                .get(key)
                .is_some_and(|(dest, _)| *dest == UnmanagedDestination::Image)
    }

    /// The advice for the file at `key` holding `findings`, by the first
    /// rule that applies. A machine-state file takes its class line, so a
    /// file in both lists is described once, the way the class describes it.
    fn advice(&self, key: &str, findings: &[&RedactionFinding]) -> SupplyAdvice {
        if let Some(advice) = self.machine_state.get(key) {
            return *advice;
        }
        if let Some(reason) = self.unmanaged_withheld.get(key) {
            return SupplyAdvice::UnmanagedWithheld(*reason);
        }
        if findings.iter().all(|f| f.kind == RedactionKind::Excluded) {
            return SupplyAdvice::NotInImage;
        }
        if findings.iter().all(|f| f.kind == RedactionKind::Flagged) {
            return SupplyAdvice::ReviewOnly {
                carried: self.is_carried(key),
            };
        }
        if findings.iter().all(|f| f.kind == RedactionKind::Removed) {
            return SupplyAdvice::ValueRemoved;
        }
        if key.starts_with(CONTAINER_PREFIX) {
            return SupplyAdvice::ContainerEnvironment;
        }
        match key {
            CMDLINE_PATH => {
                return SupplyAdvice::KernelArgument {
                    owed: self.owed_kargs,
                };
            }
            SHADOW_PATH if findings.iter().any(|f| f.kind == RedactionKind::Kept) => {
                return SupplyAdvice::AccountPasswordKept;
            }
            SHADOW_PATH => return SupplyAdvice::AccountPassword,
            FSTAB_PATH => return SupplyAdvice::MountOption,
            _ => {}
        }
        if findings.iter().any(|f| f.source == "manifest_auth") {
            return SupplyAdvice::PackageRegistry;
        }
        if is_repo_file(key) {
            return SupplyAdvice::RepoCredential;
        }
        if let Some((dest, redaction)) = self.unmanaged.get(key) {
            let var_srv = *dest == UnmanagedDestination::VarSrv;
            return if *redaction == PayloadRedaction::Redacted {
                SupplyAdvice::UnmanagedRedacted { var_srv }
            } else {
                SupplyAdvice::UnmanagedAsRead { var_srv }
            };
        }
        if self.is_carried(key) {
            if crontab_user(key).is_some() {
                return SupplyAdvice::CarriedCrontab;
            }
            if key.starts_with("/usr/") {
                return SupplyAdvice::CarriedInUsr;
            }
            return SupplyAdvice::Carried;
        }
        SupplyAdvice::Unmatched
    }

    /// [`Self::advice`] for the file at `key`, whose secrets a scan without
    /// redaction left in place: no line may say that a value was replaced.
    fn advice_in_place(&self, key: &str, rows: &[&SecretInPlace]) -> SupplyAdvice {
        let has = |pattern: &str| rows.iter().any(|row| row.pattern == pattern);
        match self.machine_state.get(key) {
            Some(SupplyAdvice::MachineStateCarried) => return SupplyAdvice::CarriedAsRead,
            Some(left_out) => return *left_out,
            None => {}
        }
        if let Some((dest, _)) = self.unmanaged.get(key) {
            return SupplyAdvice::UnmanagedAsRead {
                var_srv: *dest == UnmanagedDestination::VarSrv,
            };
        }
        if key == SHADOW_PATH || has(SHADOW_HASH_PATTERN) {
            return SupplyAdvice::AccountPasswordAsRead;
        }
        if rows
            .iter()
            .all(|r| matches!(r.basis, InPlaceBasis::Suspected { .. }))
        {
            return SupplyAdvice::ReviewOnly {
                carried: self.is_carried(key),
            };
        }
        if key.starts_with(CONTAINER_PREFIX) {
            SupplyAdvice::ContainerEnvironment
        } else if key == CMDLINE_PATH {
            SupplyAdvice::KernelArgumentAsRead
        } else if key == FSTAB_PATH {
            SupplyAdvice::MountOption
        } else if has(MANIFEST_AUTH_PATTERN) {
            SupplyAdvice::PackageRegistry
        } else if is_repo_file(key) {
            SupplyAdvice::RepoCredential
        } else if self.is_carried(key) {
            SupplyAdvice::CarriedAsRead
        } else {
            SupplyAdvice::Unmatched
        }
    }
}

/// Whether dnf reads the file at `key` as a repository.
fn is_repo_file(key: &str) -> bool {
    key.strip_prefix(YUM_REPOS_DIR)
        .is_some_and(|name| !name.contains('/') && name.ends_with(".repo"))
}

/// The key a finding is grouped under: its destination in the image, so
/// `etc/x` and `/etc/x` are one file. A label with no path is kept as
/// written: a kind and a name (`container:web`), or
/// [`VERSIONLOCK_OUTPUT_PATH`].
pub(crate) fn group_key(path: &str) -> String {
    let is_label = path == VERSIONLOCK_OUTPUT_PATH
        || path
            .split_once(':')
            .is_some_and(|(prefix, _)| !prefix.is_empty() && !prefix.contains('/'));
    if is_label {
        return path.to_owned();
    }
    Destination::new(path)
        .map(|d| d.as_str().to_owned())
        .unwrap_or_else(|_| path.to_owned())
}

/// The files in a systemd credential store whose content the scan could not
/// capture: each path with any value in it masked, and how to supply the
/// file, with the files that pair stands for. Two names can mask to one.
fn unread_credentials(
    snap: &InspectionSnapshot,
) -> BTreeMap<(String, &'static str), BTreeSet<String>> {
    let mut unread: BTreeMap<_, BTreeSet<String>> = BTreeMap::new();
    for file in snap.config.iter().flat_map(|config| &config.files) {
        let not_captured = file
            .disposition
            .advisory()
            .is_some_and(|a| a.advisory_type == AdvisoryType::ContentNotCaptured);
        // The store is read off the path before a mask can change it.
        if not_captured && let Some((store, _)) = CredentialStore::holding(&file.path) {
            unread
                .entry((row_path(file.path.clone()), store.supply()))
                .or_default()
                .insert(group_key(&file.path));
        }
    }
    unread
}

/// Render the secrets review markdown from a snapshot.
pub fn render_secrets_review(snap: &InspectionSnapshot) -> String {
    let mut lines = Vec::new();
    lines.push("# Secrets Review".into());
    lines.push(String::new());
    lines.extend(super::sensitivity::banner_markdown(snap));
    let skipped_note = super::sensitivity::redaction_skipped_note(snap);
    if let Some(note) = skipped_note {
        lines.push(note.into());
        lines.push(String::new());
    }

    let mut by_file: BTreeMap<String, Vec<&RedactionFinding>> = BTreeMap::new();
    for finding in listed(snap) {
        by_file
            .entry(group_key(&finding.path))
            .or_default()
            .push(finding);
    }
    for findings in by_file.values_mut() {
        // Stable, so findings on one line keep the order redaction
        // recorded them in; a finding with no line comes last.
        findings.sort_by_key(|f| f.line.unwrap_or(i32::MAX));
    }

    if skipped_note.is_none() {
        let note = if by_file.is_empty() {
            NOTHING_FOUND
        } else {
            LIST_IS_PARTIAL
        };
        lines.push(note.into());
        lines.push(String::new());
    }
    let unread = unread_credentials(snap);
    if by_file.is_empty()
        && skipped_note.is_none()
        && unread.is_empty()
        && !snap.preserved_subscription
    {
        return lines.join("\n");
    }

    if !(by_file.is_empty() && snap.secrets_in_place.is_empty() && unread.is_empty()) {
        lines.push(format!(
            "How to keep a secret out of the image and give it to each machine, step by step: \
             <{MOVE_SECRETS_OUT_URL}>"
        ));
        lines.push(String::new());
    }

    let counts = FindingCounts::of(snap);
    if let Some(summary) = counts.summary() {
        lines.push(format!("> {summary}, in {}", files(by_file.len())));
        lines.push(String::new());
    }

    if !by_file.is_empty() {
        let mut intro = "Each file below lists what was found and where, and says how to supply \
                         the real value at deploy time."
            .to_string();
        if counts.replaced > 0 {
            intro.push_str(&format!(
                " Secret values were replaced with tokens of the form `REDACTED_<KIND>_<N>`, such \
                 as `REDACTED_PASSWORD_1`. A placeholder marks where redacted material was, so \
                 search the export for one to find that place; the same token in two files, \
                 containers or fleet variants does not prove the credentials match, and one \
                 credential can appear under different tokens. A credential in a URL's user \
                 information may read `[REDACTED]`, `{URL_USERINFO_PLACEHOLDER}` or `<REDACTED>` \
                 instead."
            ));
        }
        lines.push(intro);
        lines.push(String::new());
        if counts.to_check > 0 {
            lines.push("Files with something for you to check come first.".into());
            lines.push(String::new());
        }
    }

    // The files that need a decision, then the rest, each by path.
    let (to_check, settled): (Vec<_>, Vec<_>) = by_file
        .iter()
        .partition(|(_, findings)| findings.iter().any(|f| Outcome::of(f) == Outcome::ToCheck));
    let carriage = Carriage::of(snap);
    for (key, findings) in to_check.into_iter().chain(settled) {
        lines.push(format!("## {}", md_code(key)));
        lines.push(String::new());
        lines.push(format!(
            "**At deploy time:** {}",
            carriage.line(carriage.advice(key, findings), key)
        ));
        lines.push(String::new());
        lines.push("| Line | Finding | Handling | Replaced with | Detection |".into());
        lines.push("|------|---------|----------|---------------|-----------|".into());
        for f in findings {
            let line_str = f.line.map(|l| l.to_string()).unwrap_or_else(|| "--".into());
            let finding = if f.pattern.is_empty() {
                "--".to_string()
            } else {
                md_code_cell(&f.pattern)
            };
            lines.push(format!(
                "| {line_str} | {finding} | {} | {} | {} |",
                handling_cell(f),
                replaced_with(f),
                detection_cell(f)
            ));
        }
        lines.push(String::new());
    }

    if let Some(counts) = InPlaceCounts::of(snap) {
        lines.extend(in_place_section(snap, counts, &carriage));
    }

    if !unread.is_empty() {
        lines.push("## Credential files to supply".into());
        lines.push(String::new());
        lines.push(
            if snap.aggregate_meta.is_some() {
                "inspectah could not read these files on at least one host. It copied no content \
                 from that host and did not look for a value there. Another host's copy can be in \
                 this export. The audit report says why a file was not read. Do not add these \
                 files to the image."
            } else {
                "inspectah could not read these files, so it copied none of their content and did \
                 not look for a value in it. The audit report says why. Do not add them to the \
                 image."
            }
            .into(),
        );
        lines.push(String::new());
        for ((path, supply), named) in unread {
            let count = match named.len() {
                1 => String::new(),
                n => format!(" ({})", files(n)),
            };
            lines.push(format!("- {}{count}: {supply}.", md_code(&path)));
        }
        lines.push(String::new());
    }

    // Subscription material
    if snap.preserved_subscription {
        lines.push("## Subscription Material".into());
        lines.push(String::new());
        lines.push(
            "RHEL subscription material was preserved in `subscription/` for build-time mounting."
                .into(),
        );
        lines.push(String::new());
        lines.push(
            "**Sensitive:** `subscription/entitlement/` holds the source host's entitlement \
             certificate and its private key, and `inspection-snapshot.json` holds the same \
             material. Anyone with this tarball can use that subscription: share it only with \
             people you would give the key to."
                .into(),
        );
        lines.push(String::new());
        lines.push(
            "**Action:** Mount these directories at build time (do NOT copy into the image):"
                .into(),
        );
        lines.push(String::new());
        lines.push("```bash".into());
        lines.push("podman build \\".into());
        lines.push(
            "  -v \"$(pwd)/subscription/entitlement:/run/secrets/etc-pki-entitlement:z\" \\".into(),
        );
        lines.push("  -v \"$(pwd)/subscription/rhsm:/run/secrets/rhsm:z\" \\".into());
        lines.push("  -v \"$(pwd)/subscription/redhat.repo:/run/secrets/redhat.repo:z\" \\".into());
        lines.push("  -f Containerfile .".into());
        lines.push("```".into());
        lines.push(String::new());
        lines.push("Or use the build helper:".into());
        lines.push(String::new());
        lines.push("```bash".into());
        lines.push("inspectah build <tarball> -t <name:tag>".into());
        lines.push("```".into());
        lines.push(String::new());
        if let Some(ref sub) = snap.subscription
            && !sub.entitlement_certs.is_empty()
        {
            lines.push(format!(
                "**Certificates:** {} entitlement certificate(s)",
                sub.entitlement_certs.len()
            ));
            if let Some(expiry) = sub.earliest_expiry {
                lines.push(format!(
                    "**Earliest expiry:** {}",
                    expiry
                        .format(&time::format_description::well_known::Rfc3339)
                        .unwrap_or_else(|_| "unknown".into())
                ));
            }
            lines.push(String::new());
        }
    }

    lines.join("\n")
}

/// The secrets a scan with `--no-redaction` left in place, by file, the
/// files with the most rows first. In a fleet they follow what redaction
/// did on the other hosts, under a heading of their own.
fn in_place_section(
    snap: &InspectionSnapshot,
    counts: InPlaceCounts,
    carriage: &Carriage,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut paragraph = |text: String| lines.extend([text, String::new()]);
    let is_fleet = snap.aggregate_meta.is_some();
    if is_fleet {
        paragraph("## Left in place on at least one host scanned with `--no-redaction`".into());
    }
    paragraph(format!("> {}", counts.summary()));
    if is_fleet {
        paragraph(
            "The image carries one host's version of a file, so it may not hold every value \
             listed for that file."
                .into(),
        );
    }
    if !snap.secrets_in_place.is_empty() {
        paragraph(
            "Only known patterns are listed: a secret in another form is not. One finding can \
             stand for several secrets of the same kind on one line, or in the whole file where \
             the line is `--`. The list was made when the host was scanned, and a line number is \
             the one in the file as scanned. A later edit, in refine too, can move a line or take \
             a value out of the file. Edit a file from the bottom up. Change each real secret \
             where it is used as well: git history and older images keep the old value."
                .into(),
        );
        paragraph(
            "A value can be in more than one place, so an edit that takes it out of one can leave \
             another. `inspection-snapshot.json` can hold it, and keeps the host's version of a \
             file edited in refine. The `Containerfile`, the reports and the other files beside \
             them can repeat it. This export can keep more than one copy of a file, in \
             `config/`, `drop-ins/`, `quadlet/`, `compose/`, `env-files/`, `flatpak/`, \
             `language-packages/`, `selinux/`, `base-links/` and `unmanaged/`, and for a fleet \
             in `aggregate/variants/` and `aggregate/unmanaged/`. A link's target can be in \
             `unmanaged-links.tar` and `unmanaged-links.txt`. A mount unit moved under `/var` \
             has a new name to match, and a personal crontab is in \
             `config/usr/share/inspectah/crontabs/`. Search the whole export for each value you \
             take out before you commit or share any of it."
                .into(),
        );
    }
    paragraph(format!(
        "Every scan leaves out files that are a private key, a keytab or a key store, SSH host \
         keys and the machine ID, with one exception: `--preserve subscription` keeps the RHEL \
         entitlement keys, in `inspection-snapshot.json` and under `subscription/`. A scan leaves \
         out the hashes in `/etc/shadow` and users' SSH keys unless `--preserve` keeps them{}.",
        if snap.preserved_ssh_keys {
            ", and SSH keys it kept are in this export but not in this list"
        } else {
            ""
        }
    ));

    let mut by_file: BTreeMap<&str, Vec<&SecretInPlace>> = BTreeMap::new();
    for row in &snap.secrets_in_place {
        by_file.entry(&row.path).or_default().push(row);
    }
    let mut by_file: Vec<_> = by_file.into_iter().collect();
    by_file.sort_by_key(|(_, rows)| std::cmp::Reverse(rows.len()));
    for (key, mut rows) in by_file {
        rows.sort_by_key(|row| row.line.unwrap_or(i32::MAX));
        let level = if is_fleet { "###" } else { "##" };
        lines.extend([
            format!("{level} {}", md_code(key)),
            String::new(),
            format!(
                "**To move it out:** {}",
                carriage.line(carriage.advice_in_place(key, &rows), key)
            ),
            String::new(),
            "| Line | Finding | Why it is listed |".into(),
            "|------|---------|------------------|".into(),
        ]);
        lines.extend(rows.into_iter().map(in_place_row));
        lines.push(String::new());
    }
    lines
}

/// One table row: the line, the kind, and why it is listed.
fn in_place_row(row: &SecretInPlace) -> String {
    let line = row.line.map_or_else(|| "--".into(), |l| l.to_string());
    let (finding, why) = match &row.basis {
        InPlaceBasis::Matched => (md_code_cell(&row.pattern), "known pattern".into()),
        InPlaceBasis::Suspected { reason } => (
            if row.pattern == HINT_PATTERN {
                "possible credential".into()
            } else {
                md_code_cell(&row.pattern)
            },
            md_code_cell(reason),
        ),
        InPlaceBasis::NotChecked { why } => ("not checked".into(), why.describe().into()),
    };
    format!("| {line} | {finding} | {why} |")
}

/// What happened to the finding: replaced in place, the whole file left
/// out (with the remediation the finding names), or flagged, with why.
fn handling_cell(f: &RedactionFinding) -> String {
    // A flagged finding's remediation is the reason it was recorded with,
    // which the collectors build without text from the file.
    let because = |what: &str| {
        if f.remediation.is_empty() {
            what.to_string()
        } else {
            format!("{what}: {}", md_code_cell(&f.remediation))
        }
    };
    match Outcome::of(f) {
        Outcome::Replaced => "redacted inline".into(),
        Outcome::Removed => "value removed".into(),
        Outcome::Kept => "kept because of `--preserve`".into(),
        Outcome::LeftOut => format!(
            "file excluded: {}",
            md_code_cell(remediation_label(&f.remediation))
        ),
        Outcome::ToCheck => because("for you to check"),
        Outcome::AlreadyReplaced => because("already replaced"),
    }
}

/// What a token's number reads in [`replaced_with`]: the number is per run.
const TOKEN_NUMBER_HOLE: &str = "<N>";

/// What stands in the export where the secret was, by the pass that
/// recorded the finding. Only the form: the token's number is per run.
fn replaced_with(f: &RedactionFinding) -> String {
    match Outcome::of(f) {
        Outcome::Removed | Outcome::Kept => return "nothing".into(),
        Outcome::LeftOut => return "whole file left out".into(),
        Outcome::ToCheck => return "not confirmed".into(),
        Outcome::AlreadyReplaced => return "see the other rows".into(),
        Outcome::Replaced => {}
    }
    match f.source.as_str() {
        "pattern" if !f.pattern.is_empty() => {
            md_code_cell(&redaction_token(&f.pattern, TOKEN_NUMBER_HOLE))
        }
        "shadow" => format!("`{}`", redaction_token("shadowhash", TOKEN_NUMBER_HOLE)),
        "mount_options" => format!("`{}`", redaction_token("mount_password", TOKEN_NUMBER_HOLE)),
        "proxy_credential" | "url_user_name" => format!("`{URL_CREDENTIAL_MASK}`"),
        "repo_url_credential" | "manifest_auth" => {
            format!("`{URL_USERINFO_PLACEHOLDER}` in the URL")
        }
        "compose_env" => "`<REDACTED>`".into(),
        _ => "a `REDACTED` placeholder".into(),
    }
}

/// How the finding was detected, with its confidence where the method
/// alone does not settle it: a heuristic, or a finding flagged for review.
fn detection_cell(f: &RedactionFinding) -> String {
    let method = match f.detection_method {
        DetectionMethod::Pattern => "pattern",
        DetectionMethod::Heuristic => "heuristic",
        DetectionMethod::PathBased => "path-based",
    };
    let show_confidence =
        f.detection_method == DetectionMethod::Heuristic || f.kind == RedactionKind::Flagged;
    match f.confidence {
        Some(c) if show_confidence => {
            format!("{method} ({})", format!("{c:?}").to_lowercase())
        }
        None if f.detection_method == DetectionMethod::Heuristic => format!("{method} (unknown)"),
        _ => method.into(),
    }
}

fn remediation_label(rem: &str) -> &str {
    match rem {
        "regenerate" => "Regenerate on target",
        "provision" => "Provision from secret store",
        "value-removed" => "Value removed inline",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::defaults::reasons::DefaultReason;

    #[test]
    fn test_secrets_review_renders() {
        let snap = InspectionSnapshot::new();
        let md = render_secrets_review(&snap);
        assert!(md.contains("# Secrets Review"));
    }

    #[test]
    fn test_secrets_review_no_redactions() {
        let snap = InspectionSnapshot::new();
        let md = render_secrets_review(&snap);
        assert_eq!(md, format!("# Secrets Review\n\n{NOTHING_FOUND}\n"));
    }

    #[test]
    fn test_secrets_review_with_findings() {
        let mut snap = InspectionSnapshot::new();
        snap.redactions = vec![RedactionFinding {
            path: "/etc/shadow".into(),
            source: "file".into(),
            kind: RedactionKind::Excluded,
            pattern: "shadow_hash".into(),
            remediation: "regenerate".into(),
            detection_method: DetectionMethod::Pattern,
            line: None,
            replacement: None,
            confidence: None,
            finding_kind: None,
        }];
        let md = render_secrets_review(&snap);
        assert!(md.contains("# Secrets Review"));
        assert!(md.contains("## `/etc/shadow`"), "{md}");
        assert!(
            md.contains("| -- | `shadow_hash` | file excluded: `Regenerate on target` | whole file left out | pattern |"),
            "{md}"
        );
        assert!(md.contains(&SupplyAdvice::NotInImage.line("")), "{md}");
    }

    /// The Line column is the line the secret is on, also when the key
    /// is indented or follows other text on its line.
    #[test]
    fn test_secrets_review_line_is_the_secret_line() {
        use crate::redaction::{RedactOptions, redact};
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/app/app.conf".to_string(),
                content: "[db]\n  password = hunter2\n# note\nAKIAABCDEFGHIJKLMNOP\n".to_string(),
                ..Default::default()
            }],
        });
        redact(&mut snap, &RedactOptions::default());
        let md = render_secrets_review(&snap);
        assert!(md.contains("## `/etc/app/app.conf`"), "{md}");
        assert!(md.contains("| 2 | `password` |"), "{md}");
        assert!(md.contains("| 4 | `awskey` |"), "{md}");
    }

    /// The Inline Redactions note names the token form redaction writes,
    /// `REDACTED_<KIND>_<N>`, so a reader can search the export for it.
    #[test]
    fn test_secrets_review_names_the_token_form() {
        use crate::redaction::{RedactOptions, redact};
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/app/app.conf".to_string(),
                content: "password = hunter2\n".to_string(),
                ..Default::default()
            }],
        });
        redact(&mut snap, &RedactOptions::default());
        let content = &snap.config.as_ref().unwrap().files[0].content;
        assert!(content.contains("REDACTED_PASSWORD_1"), "{content}");
        let md = render_secrets_review(&snap);
        assert!(!md.contains("[REDACTED-*]"), "{md}");
        assert!(md.contains("`REDACTED_<KIND>_<N>`"), "{md}");
        assert!(md.contains("`REDACTED_PASSWORD_1`"), "{md}");
        // A token locates redacted material; it is not an identity: two
        // hosts or containers number their secrets separately.
        assert!(!md.contains("same token everywhere"), "{md}");
        assert!(md.contains("does not prove the credentials match"), "{md}");
    }

    #[test]
    fn test_secrets_review_subscription_only() {
        use inspectah_core::types::subscription::SubscriptionSection;
        let mut snap = InspectionSnapshot::new();
        snap.preserved_subscription = true;
        snap.subscription = Some(SubscriptionSection::default());
        snap.redactions = vec![]; // No redactions, only subscription
        let md = render_secrets_review(&snap);
        assert!(
            md.contains("# Secrets Review"),
            "must have secrets review header"
        );
        assert!(
            md.contains(NOTHING_FOUND) && !md.contains("0 "),
            "an empty list says what it covers, not a zero: {md}"
        );
        assert!(
            md.contains("## Subscription Material"),
            "must have subscription section"
        );
        assert!(
            md.contains("inspectah build"),
            "must reference inspectah build helper"
        );
        assert!(
            md.contains(r#"-v "$(pwd)/subscription/rhsm:/run/secrets/rhsm:z""#),
            "mount sources must be absolute: {md}"
        );
        assert!(!md.contains("-v ./"), "{md}");
        // A refine export carries `subscription/` too, and an export may
        // travel further than the scan: the review says what it holds.
        assert!(
            md.contains("certificate and its private key"),
            "the entitlement key must be named as sensitive: {md}"
        );
    }

    fn finding(path: &str, source: &str, kind: RedactionKind) -> RedactionFinding {
        RedactionFinding {
            path: path.into(),
            source: source.into(),
            kind,
            pattern: "password".into(),
            remediation: String::new(),
            line: Some(1),
            replacement: None,
            detection_method: DetectionMethod::Pattern,
            confidence: None,
            finding_kind: None,
        }
    }

    /// Each kind of file gets its own line, by the first rule that
    /// applies: excluded, flagged-only, then by what the path is and
    /// whether the image carries it.
    #[test]
    fn test_supply_advice_by_kind_of_file() {
        use RedactionKind::{Excluded, Flagged, Inline};
        let snap = InspectionSnapshot::new();
        let carriage = Carriage::of(&snap);
        let cases: &[(&str, &str, &[RedactionKind], SupplyAdvice)] = &[
            (
                "/etc/a.conf",
                "pattern",
                &[Excluded],
                SupplyAdvice::NotInImage,
            ),
            (
                "/etc/a.conf",
                "pattern",
                &[Flagged, Flagged],
                SupplyAdvice::ReviewOnly { carried: false },
            ),
            (
                "container:web",
                "pattern",
                &[Inline],
                SupplyAdvice::ContainerEnvironment,
            ),
            (
                "/proc/cmdline",
                "pattern",
                &[Inline],
                SupplyAdvice::KernelArgument { owed: false },
            ),
            (
                "/etc/shadow",
                "shadow",
                &[Inline, Flagged],
                SupplyAdvice::AccountPassword,
            ),
            (
                "/etc/fstab",
                "mount_options",
                &[Inline],
                SupplyAdvice::MountOption,
            ),
            (
                "/opt/app/package.json",
                "manifest_auth",
                &[Inline],
                SupplyAdvice::PackageRegistry,
            ),
            (
                "/etc/yum.repos.d/corp.repo",
                "repo_url_credential",
                &[Inline],
                SupplyAdvice::RepoCredential,
            ),
            (
                "/etc/app/env",
                "pattern",
                &[Inline],
                SupplyAdvice::Unmatched,
            ),
        ];
        for (path, source, kinds, want) in cases {
            let findings: Vec<RedactionFinding> = kinds
                .iter()
                .map(|k| finding(path, source, k.clone()))
                .collect();
            let refs: Vec<&RedactionFinding> = findings.iter().collect();
            assert_eq!(carriage.advice(&group_key(path), &refs), *want, "{path}");
        }
    }

    /// The line of a file whose secrets a scan left in place says what the
    /// image does with the real value, and none says it was replaced.
    #[test]
    fn test_supply_advice_for_what_a_scan_left_in_place() {
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/app/app.conf".into(),
                content: "password = left-0-pw\n".into(),
                ..Default::default()
            }],
        });
        let carriage = Carriage::of(&snap);
        for (path, pattern, want, says) in [
            (
                "etc/app/app.conf",
                "password",
                SupplyAdvice::CarriedAsRead,
                "If a value listed here is still in it, have each machine get that value",
            ),
            (
                "/etc/app/not-carried.conf",
                "password",
                SupplyAdvice::Unmatched,
                "Not matched to a file inspectah stages",
            ),
            (
                "/proc/cmdline",
                "password",
                SupplyAdvice::KernelArgumentAsRead,
                "If it is still there, take it out, and pass it at install time",
            ),
            (
                "/etc/shadow",
                "shadow_hash",
                SupplyAdvice::AccountPasswordAsRead,
                "The host's real password hashes, as found at scan time.",
            ),
            (
                "/etc/passwd",
                "shadow_hash",
                SupplyAdvice::AccountPasswordAsRead,
                "Set each account's password at provisioning",
            ),
            (
                "container:web",
                "password",
                SupplyAdvice::ContainerEnvironment,
                "`podman secret`",
            ),
            (
                "/etc/fstab",
                "mount_password",
                SupplyAdvice::MountOption,
                "`credentials=`",
            ),
            (
                "/opt/app/package.json",
                "manifest_registry_auth",
                SupplyAdvice::PackageRegistry,
                "never in the manifest",
            ),
            (
                "/etc/yum.repos.d/corp.repo",
                "url_credential",
                SupplyAdvice::RepoCredential,
                "A repository credential",
            ),
        ] {
            let row = |basis| SecretInPlace {
                path: path.into(),
                line: None,
                pattern: pattern.into(),
                basis,
                detection_method: DetectionMethod::Pattern,
                confidence: None,
            };
            let key = group_key(path);
            let advice = carriage.advice_in_place(&key, &[&row(InPlaceBasis::Matched)]);
            assert_eq!(advice, want, "{path}");
            let line = advice.line(&key);
            assert!(line.contains(says), "{path}: {line}");
            assert!(
                !line.contains("placeholder") && !line.contains("replaced"),
                "{line}"
            );
        }
    }

    /// A file the config tree stages is carried; one under `/usr` is
    /// read-only on a deployed machine and says so.
    #[test]
    fn test_supply_advice_for_carried_files() {
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/app/app.conf".to_string(),
                content: "password = REDACTED_PASSWORD_1\n".to_string(),
                ..Default::default()
            }],
        });
        let carriage = Carriage::of(&snap);
        let f = finding("etc/app/app.conf", "pattern", RedactionKind::Inline);
        assert_eq!(
            carriage.advice(&group_key(&f.path), &[&f]),
            SupplyAdvice::Carried
        );
        let mut usr = Carriage::of(&InspectionSnapshot::new());
        usr.carried.insert("/usr/lib/app/app.conf".into());
        let f = finding("/usr/lib/app/app.conf", "pattern", RedactionKind::Inline);
        assert_eq!(usr.advice(&f.path, &[&f]), SupplyAdvice::CarriedInUsr);
    }

    /// A file with only flagged findings says that the image carries it
    /// only when the export stages it: refine can exclude it, and then it
    /// does not ship.
    #[test]
    fn test_supply_advice_for_a_flagged_file_follows_its_route() {
        use inspectah_core::types::Disposition;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        let with_file = |disposition: Disposition| {
            let mut snap = InspectionSnapshot::new();
            snap.config = Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: "/etc/app/app.conf".to_string(),
                    content: "key = maybe\n".to_string(),
                    disposition,
                    ..Default::default()
                }],
            });
            Carriage::of(&snap)
        };
        let f = finding(
            "/etc/app/app.conf",
            "inspector_hint",
            RedactionKind::Flagged,
        );
        let included = with_file(Disposition::included()).advice(&f.path, &[&f]);
        assert_eq!(included, SupplyAdvice::ReviewOnly { carried: true });
        assert!(included.line("").contains("the image carries this file. "));
        let excluded = with_file(Disposition::excluded()).advice(&f.path, &[&f]);
        assert_eq!(excluded, SupplyAdvice::ReviewOnly { carried: false });
        assert!(
            !excluded.line("").contains("the image carries this file. "),
            "{}",
            excluded.line("")
        );
        assert!(
            !excluded.line("").contains("ships"),
            "{}",
            excluded.line("")
        );
    }

    /// A machine-state file the image does not need reads the way the
    /// provisioning table describes it, not as recreated.
    #[test]
    fn test_supply_advice_for_a_machine_state_file_not_needed() {
        use inspectah_core::types::Disposition;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        use inspectah_core::types::machine_state::CarriableMember;
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/grub.d/00_tuned".to_string(),
                content: "password = REDACTED_PASSWORD_1\n".to_string(),
                disposition: Disposition::decided(
                    false,
                    Some(DefaultReason::MachineState {
                        member: CarriableMember::GrubTuned,
                    }),
                ),
                ..Default::default()
            }],
        });
        let f = finding("/etc/grub.d/00_tuned", "pattern", RedactionKind::Inline);
        let advice = Carriage::of(&snap).advice(&f.path, &[&f]);
        assert_eq!(advice, SupplyAdvice::MachineStateNotNeeded);
        let table = super::super::machine_state::notice_text(ProvisioningNotice::None);
        assert!(
            advice.line("").contains(&table),
            "{} / {table}",
            advice.line("")
        );
        assert!(
            !advice.line("").contains("recreated"),
            "{}",
            advice.line("")
        );
    }

    /// Mount credential advice names `credentials=` for SMB/CIFS only:
    /// other filesystems take their own helper's mechanism.
    #[test]
    fn test_mount_option_advice_is_scoped_to_cifs() {
        let line = SupplyAdvice::MountOption.line("");
        assert!(
            line.contains("For SMB/CIFS, provision a mode-0600 file referenced by `credentials=`"),
            "{line}"
        );
        assert!(
            line.contains(
                "for other filesystems, use the mount helper's supported credential mechanism"
            ),
            "{line}"
        );
    }

    /// A finding recorded with a relative path and one with an absolute
    /// path are one file; a label with no path is kept as written.
    #[test]
    fn test_group_key_normalizes_paths_and_keeps_labels() {
        assert_eq!(group_key("etc/app.conf"), "/etc/app.conf");
        assert_eq!(group_key("/etc//app.conf"), "/etc/app.conf");
        assert_eq!(group_key("container:web"), "container:web");
        assert_eq!(group_key("quadlet:app.container"), "quadlet:app.container");
        assert_eq!(group_key("/etc/a:b"), "/etc/a:b");
        assert_eq!(group_key("dnf versionlock list"), "dnf versionlock list");
        // `--scan-path /` finds a file with no directory.
        for path in [".env", "/.env", "./.env"] {
            assert_eq!(group_key(path), "/.env", "{path}");
        }
    }

    /// The placeholder column names the form each pass writes, and a
    /// finding that replaced nothing says so.
    #[test]
    fn test_replaced_with_names_each_pass_form() {
        let cases: &[(&str, RedactionKind, &str)] = &[
            ("pattern", RedactionKind::Inline, "`REDACTED_PASSWORD_<N>`"),
            ("shadow", RedactionKind::Inline, "`REDACTED_SHADOWHASH_<N>`"),
            ("proxy_credential", RedactionKind::Inline, "`[REDACTED]`"),
            (
                "repo_url_credential",
                RedactionKind::Inline,
                "`REDACTED` in the URL",
            ),
            ("compose_env", RedactionKind::Inline, "`<REDACTED>`"),
            ("pattern", RedactionKind::Flagged, "not confirmed"),
            ("pattern", RedactionKind::Excluded, "whole file left out"),
            ("pattern", RedactionKind::Removed, "nothing"),
            ("shadow", RedactionKind::Kept, "nothing"),
        ];
        for (source, kind, want) in cases {
            let f = finding("/etc/x", source, kind.clone());
            assert_eq!(replaced_with(&f), *want, "{source} {kind:?}");
        }
    }

    /// An unmanaged file the export ships: the line names the shipped
    /// copy, says whether placeholders are in it, and never calls it
    /// unmatched. A `/srv` one is left to the `/var` strategy; an excluded
    /// one is not shipped; one the bundle withheld unchecked says it is
    /// left out and why, and names no shipped copy.
    #[test]
    fn test_supply_advice_for_unmanaged_payloads() {
        use inspectah_core::types::Disposition;
        use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};
        let item = |path: &str, redaction: PayloadRedaction, included: bool| UnmanagedFile {
            path: path.into(),
            file_type: FileType::DataFile,
            disposition: if included {
                Disposition::included()
            } else {
                Disposition::excluded()
            },
            payload_redaction: redaction,
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![
                item("/opt/app/.env", PayloadRedaction::Redacted, true),
                item("/srv/app/.env", PayloadRedaction::Redacted, true),
                item("/opt/app/plain.conf", PayloadRedaction::Unchanged, true),
                item("/opt/app/off.env", PayloadRedaction::Redacted, false),
                item(
                    "/opt/app/huge.log",
                    PayloadRedaction::Withheld(UncheckedPayload::TooLarge),
                    true,
                ),
                item(
                    "/opt/app/latin1.env",
                    PayloadRedaction::Withheld(UncheckedPayload::NotUtf8),
                    true,
                ),
            ],
            ..Default::default()
        });
        let carriage = Carriage::of(&snap);
        let advice = |path: &str, kind: RedactionKind| {
            let f = finding(path, "pattern", kind);
            carriage.advice(&group_key(path), &[&f])
        };
        let image = advice("opt/app/.env", RedactionKind::Inline);
        assert_eq!(image, SupplyAdvice::UnmanagedRedacted { var_srv: false });
        let line = image.line("/opt/app/.env");
        assert!(line.contains("`unmanaged/opt/app/.env`"), "{line}");
        assert!(line.contains("with placeholders in place"), "{line}");
        assert!(line.contains("copies it into the image"), "{line}");
        let srv = advice("/srv/app/.env", RedactionKind::Inline);
        assert_eq!(srv, SupplyAdvice::UnmanagedRedacted { var_srv: true });
        assert!(
            srv.line("/srv/app/.env")
                .contains("`unmanaged/srv/app/.env`")
        );
        assert!(srv.line("/srv/app/.env").contains("does not copy it"));
        assert_eq!(
            advice("/opt/app/plain.conf", RedactionKind::Inline),
            SupplyAdvice::UnmanagedAsRead { var_srv: false }
        );
        assert_eq!(
            advice("/opt/app/off.env", RedactionKind::Inline),
            SupplyAdvice::Unmatched
        );
        for (path, reason) in [
            ("/opt/app/huge.log", UncheckedPayload::TooLarge),
            ("/opt/app/latin1.env", UncheckedPayload::NotUtf8),
        ] {
            let withheld = advice(path, RedactionKind::Excluded);
            assert_eq!(withheld, SupplyAdvice::UnmanagedWithheld(reason));
            let line = withheld.line(path);
            assert!(line.contains("Left out of this export"), "{line}");
            assert!(line.contains(reason.describe()), "{line}");
            assert!(!line.contains("unmanaged/"), "{line}");
        }
    }
}
