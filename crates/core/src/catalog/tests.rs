//! The catalog's coverage, placeholder and rendering tests (§ 3.5 and
//! § 12.1 of the aggregate contract convergence spec).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use super::{
    Entry, Sentence, catalog, format_list, label, placeholders, sentence, without_sentence,
};
use crate::aggregate::notices::{AccountNamespace, FleetNotice, ReasonCounts};
use crate::aggregate::validate::{InputRefusal, InputWarning};
use crate::baseline::{ScanRefusal, SourceDistro};
use crate::defaults::reasons::{
    DefaultReason, LockReason, NeedsReviewCause, OwnerHold, RepoOwnershipCause,
};
use crate::snapshot::SnapshotRefusalKind;
use crate::types::account_name::AccountName;
use crate::types::advisory::{
    CarryAdvisory, IdHosts, ModeHosts, NssDatabase, OwnerHosts, ReportAdvisoryType, SourceHosts,
};
use crate::types::aggregate::{
    ComparisonNote, FleetCounts, VariantDetail, VariantsWithoutPicker, VersionNote, VersionReview,
    WithheldCause,
};
use crate::types::config::ConfigWarning;
use crate::types::declined::{
    AlsoSwitch, DeclinedAction, DeclinedReason, DeclinedWarning, ExcludeFile, IncludeFile,
};
use crate::types::finding::InformationalRows;
use crate::types::machine_state::CarriableMember;
use crate::types::ownership::{AccountRef, AccountSource, Mode};
use crate::types::rpm::{
    CommandFailure, DnfHistoryWarning, DnfMetadataQuery, DnfMetadataWarning, HistoryReadFailure,
    QueryFailure,
};
use crate::types::task_outcome::{
    AtJobOutcome, CronFileOutcome, CrontabNotCarriedReason, LocalTimerOutcome,
};
use crate::types::unit_finding::{FindingReason, InstallTrouble, LinkCause, RenamedMountStep};
use crate::types::units::{UnitAction, UnitName, UnitState};
use crate::types::users::{AccountChange, AccountField, UserField};

/// The UI's copy of the catalog, held byte-equal to the core copy.
const UI_CATALOG: &str = include_str!("../../../web/ui/src/catalog/en.json");

/// The core copy, as embedded.
const CORE_CATALOG: &str = include_str!("en.json");

/// Serialized reasons and advisories with their expected sentences, and
/// lists with their expected text. The TypeScript lookup renders the
/// same file.
const RENDER_FIXTURE: &str =
    include_str!("../../../web/ui/src/__tests__/fixtures/contract/catalog-render.json");

/// Catalog keys that are wire names defined outside core, which core
/// cannot name. The test that owns each holds its key equal to its wire
/// name: `row_locked`, `locks_contradicted`, `warn_unacknowledged`,
/// `warn_rows_left_unchanged`, `batch_not_accepted`,
/// `bulk_include_not_accepted` and the `kernel_argument_*` keys are the
/// refusal keys of `crates/web/src/error.rs` (`REFUSAL_KEYS`);
/// `typed_value` is `inspectah_web::web_types::ValueOrigin::TypedValue`;
/// `image_holds_kept_ssh_keys` is
/// `inspectah_pipeline::export_warning::ExportMessage::ImageHoldsKeptSshKeys`;
/// `preserved_hashes_in_image`, `kept_ssh_keys_in_image` and
/// `image_user_without_login` are UI keys the users section renders from
/// the refine view's `credentials_in_image` and `image_users_without_login`;
/// `cron_user_provisioned` and `cron_user_provisioned_with_reboot_job` are
/// UI keys for a row of the view's `cron_files[].provisioned_users`, by its
/// `has_reboot_job`; `tmpfiles_owner_remedy` is the UI key for the remedy
/// of the views' `tmpfiles_missing_owners`, which the pipeline's
/// `the_catalog_remedy_is_the_reports` holds to the audit reports' text;
/// `rpm_needed_in_fleet` is the UI key for a fleet package row with a
/// `repoless_annotation` and no RPM, `rpm_upload_serves_fleet` for its
/// upload dialogs, `rpm_needed_repo_off` for one whose
/// repo's switch is off, and `rpm_needed_excluded_repos` for the fleet's
/// list of packages from excluded repos. The `selected_packages_*` keys are
/// the UI's, for the Export dialog's notice of included packages the image
/// will not have.
const KEYS_OUTSIDE_CORE: &[&str] = &[
    "row_locked",
    "locks_contradicted",
    "warn_unacknowledged",
    "warn_rows_left_unchanged",
    "batch_not_accepted",
    "bulk_include_not_accepted",
    "kernel_argument_control_character",
    "kernel_argument_unclosed_quote",
    "kernel_argument_names_differ",
    "kernel_argument_redaction_placeholder",
    "kernel_argument_not_written_as_typed",
    "kernel_argument_value_unwritable",
    "kernel_argument_discard_unwritable",
    "typed_value",
    "image_holds_kept_ssh_keys",
    "preserved_hashes_in_image",
    "kept_ssh_keys_in_image",
    "image_user_without_login",
    "cron_user_provisioned",
    "cron_user_provisioned_with_reboot_job",
    "tmpfiles_owner_remedy",
    "rpm_needed_in_fleet",
    "rpm_upload_serves_fleet",
    "rpm_needed_repo_off",
    "rpm_needed_excluded_repos",
    "selected_packages_not_installed",
    "selected_packages_repo_off",
    "selected_packages_need_rpm",
];

/// The typed fields of a key outside core that has any, with an example
/// value each: the kernel argument refusals' (kernel argument rows spec
/// § 6.4, `KernelArgumentRefusal` in `crates/refine/src/types.rs`).
const OUTSIDE_CORE_FIELDS: &[(&str, &[(&str, &str)])] = &[
    ("kernel_argument_names_differ", &[("name", "hugepages")]),
    (
        "kernel_argument_discard_unwritable",
        &[("name", "opt"), ("value", "opt=a\"b")],
    ),
    ("image_user_without_login", &[("name", "appuser")]),
    ("cron_user_provisioned", &[("name", "appuser")]),
    (
        "cron_user_provisioned_with_reboot_job",
        &[("name", "appuser")],
    ),
    ("rpm_needed_repo_off", &[("repo", "epel")]),
];

/// The whole serialized message, as JSON text, of each key outside core
/// whose owning type tags it with `key` or gives it a field that is not a
/// string, which [`OUTSIDE_CORE_FIELDS`] cannot write. Each is exactly
/// what the owning type serializes, so the render fixture's case for it
/// matches: `image_holds_kept_ssh_keys` is the serialized
/// `inspectah_pipeline::export_warning::ExportMessage`.
const OUTSIDE_CORE_MESSAGES: &[&str] = &[
    r#"{"key":"image_holds_kept_ssh_keys","users":2}"#,
    r#"{"key":"selected_packages_not_installed","count":2}"#,
];

/// The one triage reason the catalog renders, as a configuration file's
/// row sends it. It shares its key with the carry advisory of the same
/// name, so it is not in [`KEYS_OUTSIDE_CORE`]; the pipeline's
/// `unresolved_redaction_hint_is_a_catalog_key` ties it to its enum.
const TRIAGE_HINT_MESSAGE: &str = r#"{"kind":"unresolved_redaction_hint"}"#;

/// The message for each key outside core, as the catalog reads it: its
/// entry in [`OUTSIDE_CORE_MESSAGES`], or else a reason tagged `kind`
/// with its example fields from [`OUTSIDE_CORE_FIELDS`], or none. The
/// placeholder test holds each sentence to that field set, and the
/// render fixture must have a case for each.
fn outside_core_messages() -> Vec<Value> {
    let typed: Vec<Value> = OUTSIDE_CORE_MESSAGES
        .iter()
        .map(|text| serde_json::from_str(text).expect("an outside-core message parses"))
        .collect();
    for message in &typed {
        assert!(
            KEYS_OUTSIDE_CORE.iter().any(|k| message["key"] == *k),
            "{message} is not a key in KEYS_OUTSIDE_CORE"
        );
    }
    KEYS_OUTSIDE_CORE
        .iter()
        .map(|key| {
            if let Some(message) = typed.iter().find(|m| m["key"] == *key) {
                return message.clone();
            }
            let mut message = serde_json::json!({ "kind": key });
            let fields = OUTSIDE_CORE_FIELDS
                .iter()
                .find(|(k, _)| k == key)
                .map_or(&[][..], |(_, fields)| *fields);
            for (field, value) in fields {
                message[*field] = serde_json::json!(value);
            }
            message
        })
        .collect()
}

/// Every unit variant of a field enum. The inner exhaustive match fails to
/// compile when the enum gains a variant this list does not name.
macro_rules! every_unit_variant {
    ($enum:ident { $($variant:ident),* $(,)? }) => {{
        #[allow(dead_code)]
        fn exhaustive(value: $enum) {
            match value {
                $($enum::$variant => {})*
            }
        }
        vec![$($enum::$variant),*]
    }};
}

/// The Rust name of `value`'s variant, and the names of every variant.
/// The match is exhaustive, so a new variant fails to compile until it is
/// named here; the coverage test then fails until it has an example.
macro_rules! variant_names {
    ($value:expr, $enum:ident { $($variant:ident),* $(,)? }) => {{
        let names: &'static [&'static str] = &[$(stringify!($variant)),*];
        let name: &'static str = match $value {
            $($enum::$variant { .. } => stringify!($variant),)*
        };
        (name, names)
    }};
}

fn default_reason_variant(r: &DefaultReason) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        r,
        DefaultReason {
            MachineState,
            MachineStateVaries,
            RuntimeUpdater,
            RemovedPackageLeftover,
            LowConfidence,
            InstallerDefault,
            UnknownProvenance,
            NeedsReview,
            InstalledWith,
            NotNeeded,
            UnitOwnerHeld,
            NotOnEveryHost,
            PerHostContent,
            NotIncludedOnEveryHost,
            UnitNotInImage,
            StockTunedProfile,
            ValueDiffersAcrossHosts,
            EntryKindsDiffer,
            RepoOwnership,
            UnwritableKernelArgument,
        }
    )
}

fn lock_reason_variant(r: &LockReason) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        r,
        LockReason {
            IncompatibleService,
            InspectahOwnRepo,
            InstallerPlatform,
            MachineIdentity,
        }
    )
}

fn carry_advisory_variant(a: &CarryAdvisory) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        a,
        CarryAdvisory {
            FullShadow,
            AddsLinks,
            AlsoMemberOff,
            TargetNeedsUnit,
            InstanceReadsUnknown,
            InstanceConfigUnchecked,
            InstanceDataUnderVar,
            UnresolvedRedactionHint,
            TiedWinner,
            MinorityWinner,
            PayloadDiffers,
            ContentNotRead,
            OwnershipDiffers,
            NarrowerModeElsewhere,
            OwnershipUnknownOnHosts,
            AccountIdVaries,
            AccountSourceDiffers,
            AccountNotPinned,
            NsswitchWithoutAltfiles,
            NsswitchLineMissing,
        }
    )
}

fn every_report_advisory_type() -> Vec<ReportAdvisoryType> {
    every_unit_variant!(ReportAdvisoryType {
        CrossTreeSymlink,
        Modernization,
        ContentNotCaptured,
        UserUnitEnablement,
    })
}

fn every_member() -> Vec<CarriableMember> {
    every_unit_variant!(CarriableMember {
        Hostname,
        Syspurpose,
        NvmeHostId,
        IscsiInitiatorName,
        IpaDefaultConf,
        SaltMinionId,
        AuthselectSwitchable,
        GrubTuned,
    })
}

fn hosts(names: &[&str]) -> Vec<String> {
    names.iter().map(|h| (*h).to_string()).collect()
}

fn name(value: &str) -> AccountName {
    AccountName::parse(value).expect("a valid test account name")
}

/// Every `DefaultReason` variant, with every value of each field enum.
fn default_reason_examples() -> Vec<DefaultReason> {
    let mut out = Vec::new();
    for member in every_member() {
        out.push(DefaultReason::MachineState { member });
        out.push(DefaultReason::MachineStateVaries { member });
    }
    out.extend([
        DefaultReason::RuntimeUpdater,
        DefaultReason::RemovedPackageLeftover {
            package: "httpd".into(),
        },
        DefaultReason::LowConfidence,
        DefaultReason::InstallerDefault,
        DefaultReason::UnknownProvenance,
    ]);
    let causes = every_unit_variant!(NeedsReviewCause {
        LocalInstall,
        NoRepoSource,
        SourceRepoUnknown,
        DnfUnavailable,
        VersionDowngrade,
    });
    out.extend(
        causes
            .into_iter()
            .map(|cause| DefaultReason::NeedsReview { cause }),
    );
    out.push(DefaultReason::InstalledWith {
        parents: hosts(&["httpd", "php"]),
    });
    out.push(DefaultReason::InstalledWith { parents: vec![] });
    out.push(DefaultReason::NotNeeded);
    let holds = every_unit_variant!(OwnerHold {
        DisabledRepo,
        NoRepo,
        Unresolved,
        RepoExcluded,
        SourceRepoUnknown
    });
    out.extend(
        holds
            .into_iter()
            .map(|hold| DefaultReason::UnitOwnerHeld { hold }),
    );
    out.extend([
        DefaultReason::NotOnEveryHost,
        DefaultReason::PerHostContent,
        DefaultReason::NotIncludedOnEveryHost,
        DefaultReason::UnitNotInImage {
            package: Some("chrony".into()),
        },
        DefaultReason::UnitNotInImage { package: None },
        DefaultReason::StockTunedProfile,
        DefaultReason::ValueDiffersAcrossHosts,
        DefaultReason::EntryKindsDiffer,
    ]);
    let repo_causes = every_unit_variant!(RepoOwnershipCause {
        Unnamed,
        DefaultRepo,
        RejectedKey,
        BaseImageKey,
    });
    out.extend(
        repo_causes
            .into_iter()
            .map(|cause| DefaultReason::RepoOwnership { cause }),
    );
    out.push(DefaultReason::UnwritableKernelArgument);
    out
}

/// Every `LockReason` variant, with every carriable member.
fn lock_reason_examples() -> Vec<LockReason> {
    let mut out = vec![
        LockReason::IncompatibleService,
        LockReason::InspectahOwnRepo,
        LockReason::InstallerPlatform,
    ];
    out.extend(
        every_member()
            .into_iter()
            .map(|member| LockReason::MachineIdentity { member }),
    );
    out
}

/// Every `CarryAdvisory` variant, with every value of each field enum,
/// both `AccountRef` forms, and a count of 1 and of more than 1 on every
/// `plural_on` field.
fn input_warning_variant(w: &InputWarning) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        w,
        InputWarning {
            RedactionStateDiffers
        }
    )
}

fn config_warnings() -> Vec<ConfigWarning> {
    every_unit_variant!(ConfigWarning {
        DefaultCertificateLeftOut
    })
}

fn account_change_variant(c: &AccountChange) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        c,
        AccountChange {
            AccountDeclared,
            ShellCarried,
            HomeCarried,
            GroupsCarried,
            SubidsInImage,
            AdministratorsAtProvisioning,
            AdministratorsInImage,
            IdNotCarried,
            PasswordNotCarried,
            GroupPasswordNotCarried,
            AdministratorsNotCarried,
            MembershipRemovalNotCarried,
            MembershipNotCarried,
            ValueRefused,
            UserNotDeclared,
            PackageAccountNotCompared,
            AccountCreatorNotInImage,
            GshadowMembersNotCarried,
            SubidsNotCarried,
            FleetAccountsNotCompared,
        }
    )
}

/// Every `AccountChange` variant, with both namespaces and every field.
fn account_change_examples() -> Vec<AccountChange> {
    let mut out = Vec::new();
    for namespace in [AccountNamespace::User, AccountNamespace::Group] {
        out.push(AccountChange::AccountDeclared {
            namespace,
            name: name("appsvc"),
            id: 975,
        });
        out.push(AccountChange::IdNotCarried {
            namespace,
            name: name("adm"),
            host_id: 4,
            image_id: 3,
        });
        out.push(AccountChange::PackageAccountNotCompared {
            namespace,
            name: name("nginx"),
            id: 995,
            package: "nginx".into(),
        });
        out.push(AccountChange::AccountCreatorNotInImage {
            namespace,
            name: name("appsvc"),
            package: "appsvc-server".into(),
        });
    }
    out.extend([
        AccountChange::ShellCarried {
            name: name("root"),
            shell: "/bin/zsh".into(),
        },
        AccountChange::HomeCarried {
            name: name("ftp"),
            home: "/srv/ftp".into(),
        },
        AccountChange::GroupsCarried {
            name: name("apache"),
            groups: hosts(&["wheel", "adm"]),
        },
        AccountChange::SubidsInImage {
            name: name("alice"),
        },
        AccountChange::AdministratorsAtProvisioning {
            group: name("devs"),
            administrators: hosts(&["alice"]),
        },
        AccountChange::AdministratorsInImage {
            group: name("devs"),
            administrators: hosts(&["alice", "bob"]),
        },
        AccountChange::PasswordNotCarried { name: name("root") },
        AccountChange::GroupPasswordNotCarried {
            group: name("devs"),
        },
        AccountChange::AdministratorsNotCarried { group: name("adm") },
        AccountChange::MembershipRemovalNotCarried {
            name: name("adm"),
            group: "sys".into(),
        },
        AccountChange::MembershipNotCarried {
            name: name("apache"),
            group: "devs".into(),
        },
        AccountChange::UserNotDeclared { name: name("svc") },
        AccountChange::GshadowMembersNotCarried {
            group: name("wheel"),
        },
        AccountChange::SubidsNotCarried {
            name: "containers".into(),
        },
        AccountChange::FleetAccountsNotCompared,
    ]);
    for field in every_unit_variant!(AccountField {
        Shell,
        Home,
        Administrators,
        SubordinateIds
    }) {
        out.push(AccountChange::ValueRefused {
            name: name("root"),
            field,
        });
    }
    out
}

fn scan_refusal_variant(r: &ScanRefusal) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        r,
        ScanRefusal {
            SourceReleaseUnsupported,
            TargetMajorMismatch
        }
    )
}

/// Each distro the source refusal advises on, and the mismatch with and
/// without the target's release.
fn scan_refusal_examples() -> Vec<ScanRefusal> {
    let distros = every_unit_variant!(SourceDistro {
        Rhel,
        Centos,
        Fedora
    });
    let mut out: Vec<ScanRefusal> = distros
        .into_iter()
        .zip(["RHEL 8.10", "CentOS Stream 8", "Fedora Linux 40"])
        .map(|(distro, release)| ScanRefusal::SourceReleaseUnsupported {
            source_release: release.to_string(),
            distro,
        })
        .collect();
    for (image, target_release) in [
        (
            "registry.redhat.io/rhel10/rhel-bootc:latest",
            Some("RHEL 10".to_string()),
        ),
        ("quay.io/example/base:latest", None),
    ] {
        out.push(ScanRefusal::TargetMajorMismatch {
            target_image: image.to_string(),
            target_release,
            source_release: "RHEL 9.8".to_string(),
            source_major: "RHEL 9".to_string(),
        });
    }
    out
}

fn snapshot_refusal_variant(r: &SnapshotRefusalKind) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        r,
        SnapshotRefusalKind {
            SnapshotWithoutBaseline,
            SnapshotWithoutTarget,
            SnapshotWithoutSourceRelease
        }
    )
}

/// What a snapshot lacks for the load gate.
fn snapshot_refusal_examples() -> Vec<SnapshotRefusalKind> {
    every_unit_variant!(SnapshotRefusalKind {
        SnapshotWithoutBaseline,
        SnapshotWithoutTarget,
        SnapshotWithoutSourceRelease
    })
}

fn input_refusal_variant(r: &InputRefusal) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        r,
        InputRefusal {
            TargetImageNotScanned
        }
    )
}

/// One host and several, and one reference scanned against and several.
fn input_refusal_examples() -> Vec<InputRefusal> {
    vec![
        InputRefusal::TargetImageNotScanned {
            target_image: "quay.io/centos-bootc/centos-bootc:stream9".into(),
            scanned: vec!["registry.redhat.io/rhel9/rhel-bootc:9.6".into()],
        },
        InputRefusal::TargetImageNotScanned {
            target_image: "quay.io/centos-bootc/centos-bootc:stream9".into(),
            scanned: vec![
                "registry.redhat.io/rhel9/rhel-bootc:9.4".into(),
                "registry.redhat.io/rhel9/rhel-bootc:9.6".into(),
            ],
        },
    ]
}

fn input_warning_examples() -> Vec<InputWarning> {
    vec![InputWarning::RedactionStateDiffers {
        raw_hosts: hosts(&["db-1", "db-2"]),
        redacted_hosts: hosts(&["web-1"]),
    }]
}

fn dnf_metadata_warning_variant(w: &DnfMetadataWarning) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        w,
        DnfMetadataWarning {
            DnfMetadataRefreshFailed,
            DnfQueryFailed,
            DnfSourceReposUnknown,
            DnfUnavailable
        }
    )
}

/// Every warning with each failure it takes, and every query.
fn dnf_metadata_warning_examples() -> Vec<DnfMetadataWarning> {
    let timed_out = CommandFailure::TimedOut { seconds: 300 };
    let exited = CommandFailure::Exited { exit_code: 1 };
    let queries = every_unit_variant!(DnfMetadataQuery {
        GroupList,
        GroupInfo,
        EnabledRepos,
        AvailablePackages
    });
    let mut out = vec![
        DnfMetadataWarning::DnfMetadataRefreshFailed { failure: timed_out },
        DnfMetadataWarning::DnfMetadataRefreshFailed { failure: exited },
    ];
    out.extend(
        queries
            .into_iter()
            .zip(
                [
                    QueryFailure::Exited { exit_code: 1 },
                    QueryFailure::TimedOut { seconds: 30 },
                    QueryFailure::RefreshDidNotFinish,
                ]
                .into_iter()
                .cycle(),
            )
            .map(|(query, failure)| DnfMetadataWarning::DnfQueryFailed { query, failure }),
    );
    out.extend(
        [timed_out, exited].map(|failure| DnfMetadataWarning::DnfSourceReposUnknown { failure }),
    );
    out.push(DnfMetadataWarning::DnfUnavailable);
    out
}

fn dnf_history_warning_variant(w: &DnfHistoryWarning) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        w,
        DnfHistoryWarning {
            DnfHistoryIncomplete
        }
    )
}

/// The warning with each failure it takes, and the one-transaction form.
fn dnf_history_warning_examples() -> Vec<DnfHistoryWarning> {
    let mut out: Vec<DnfHistoryWarning> = [
        HistoryReadFailure::TimedOut { seconds: 30 },
        HistoryReadFailure::Exited { exit_code: 1 },
        HistoryReadFailure::Truncated,
    ]
    .into_iter()
    .map(|failure| DnfHistoryWarning::DnfHistoryIncomplete {
        read: 100,
        transactions: 250,
        failure,
    })
    .collect();
    out.push(DnfHistoryWarning::DnfHistoryIncomplete {
        read: 0,
        transactions: 1,
        failure: HistoryReadFailure::Exited { exit_code: 1 },
    });
    out
}

fn fleet_notice_variant(n: &FleetNotice) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        n,
        FleetNotice {
            AccountIdsDiffer,
            DirectoryAccountIdsDiffer,
            UserFieldDiffers,
            HostChangesNotCarried
        }
    )
}

/// Every `FleetNotice` variant: a local and a directory account, each
/// pinned and not, with and without directories, and both namespaces;
/// a user field notice for every field.
fn fleet_notice_examples() -> Vec<FleetNotice> {
    let ids = |list: &[(u32, &[&str])]| -> Vec<IdHosts> {
        list.iter()
            .map(|(id, on)| IdHosts {
                id: *id,
                hosts: hosts(on),
            })
            .collect()
    };
    let account = |namespace, pinned_id, directories: &[&str]| FleetNotice::AccountIdsDiffer {
        namespace,
        name: name("appsvc"),
        pinned_id,
        other_ids: ids(&[(2001, &["db-3"])]),
        directories: hosts(directories),
    };
    let directory =
        |namespace, pinned_id, directories: &[&str]| FleetNotice::DirectoryAccountIdsDiffer {
            namespace,
            name: name("ldapsvc"),
            pinned_id,
            other_ids: ids(&[(7002, &["db-3"])]),
            directories: hosts(directories),
        };
    let mut out = vec![
        account(AccountNamespace::User, Some(1001), &["/var/lib/appsvc"]),
        account(AccountNamespace::Group, Some(1001), &[]),
        account(AccountNamespace::User, None, &["/var/lib/appsvc"]),
        account(AccountNamespace::Group, None, &[]),
        directory(AccountNamespace::User, Some(7001), &["/var/lib/ldapsvc"]),
        directory(AccountNamespace::Group, Some(7001), &[]),
        directory(AccountNamespace::User, None, &["/var/lib/ldapsvc"]),
        directory(AccountNamespace::Group, None, &[]),
    ];
    for field in every_unit_variant!(UserField {
        Password,
        Shell,
        Home,
        Sudo,
        SshKeys
    }) {
        out.push(FleetNotice::UserFieldDiffers {
            name: name("alice"),
            field,
        });
    }
    out.push(FleetNotice::HostChangesNotCarried {
        counts_by_reason: ReasonCounts {
            per_host_content: 1,
            not_on_every_host: 2,
            not_included_on_every_host: 0,
            other_variant_selected: 3,
        },
        first_paths: hosts(&["/etc/a.conf", "/etc/b.conf", "/etc/c.conf"]),
    });
    out
}

fn fleet_counts_variant(c: &FleetCounts) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        c,
        FleetCounts {
            FleetHostCounts,
            FleetHostShares
        }
    )
}

fn cron_file_outcome_variant(o: &CronFileOutcome) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        o,
        CronFileOutcome {
            CronFileLeftOut,
            CronFileNotCollected,
            CrontabNotCarried,
            CrontabSwitchedOff,
            CronNotInstalled,
            CronServiceNotEnabled,
            CronFileCopied,
            CrontabCopied,
            CrontabUserNotLocal,
        }
    )
}

/// Every `CronFileOutcome` variant, with every reason and both values of
/// its flag.
fn cron_file_outcome_examples() -> Vec<CronFileOutcome> {
    let user = || "alice".to_string();
    let mut out: Vec<CronFileOutcome> = [true, false]
        .map(|package_owned| CronFileOutcome::CronFileLeftOut { package_owned })
        .into();
    out.extend(
        [
            CrontabNotCarriedReason::Unreadable,
            CrontabNotCarriedReason::NotAccepted,
            CrontabNotCarriedReason::NameRefused { user: user() },
            CrontabNotCarriedReason::HostsDiffer { user: user() },
        ]
        .map(|reason| CronFileOutcome::CrontabNotCarried { reason }),
    );
    out.extend([
        CronFileOutcome::CronFileNotCollected,
        CronFileOutcome::CrontabSwitchedOff,
        CronFileOutcome::CronNotInstalled,
        CronFileOutcome::CronServiceNotEnabled,
        CronFileOutcome::CronFileCopied,
        CronFileOutcome::CrontabCopied { user: user() },
        CronFileOutcome::CrontabUserNotLocal { user: user() },
    ]);
    out
}

fn local_timer_outcome_variant(o: &LocalTimerOutcome) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        o,
        LocalTimerOutcome {
            LocalTimerLeftOut,
            LocalTimerUnitExcluded,
            LocalTimerEnableDeclined,
            LocalTimerNotEnabledOnHost,
            LocalTimerEnabled,
        }
    )
}

/// Every `LocalTimerOutcome` variant, with both values of its flag.
fn local_timer_outcome_examples() -> Vec<LocalTimerOutcome> {
    vec![
        LocalTimerOutcome::LocalTimerLeftOut {
            replaces_packaged: true,
        },
        LocalTimerOutcome::LocalTimerLeftOut {
            replaces_packaged: false,
        },
        LocalTimerOutcome::LocalTimerUnitExcluded,
        LocalTimerOutcome::LocalTimerEnableDeclined,
        LocalTimerOutcome::LocalTimerNotEnabledOnHost,
        LocalTimerOutcome::LocalTimerEnabled,
    ]
}

fn at_job_outcome_variant(o: &AtJobOutcome) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        o,
        AtJobOutcome {
            AtJobNotCarried,
            AtJobCommandNotRecorded,
        }
    )
}

fn at_job_outcome_examples() -> Vec<AtJobOutcome> {
    vec![
        AtJobOutcome::AtJobNotCarried,
        AtJobOutcome::AtJobCommandNotRecorded,
    ]
}

fn declined_reason_variant(r: &DeclinedReason) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        r,
        DeclinedReason {
            TmpMountNeeded,
            UnitNeededByImage,
            UnitPackageExcluded,
            UnitPackageNotNeeded,
            UnitPackageNotInImage,
            UnitPackageAbsent,
            UnitFileNotInExport,
            UnitFileNotRecorded,
            OtherUnitFileInExport,
            MaskBlockedByFile,
            InstallFileNotInExport,
            InstallFileNotUsed,
            UnitFileVaries,
            InstanceDropInNotInExport,
            TimerDropInNotInExport,
            TimerUnitNotKnown,
            TimerUnitFileNotInExport,
            InstanceConfigNotInExport,
            InstanceConfigRedacted,
            InstanceConfigNotInScan,
            InstanceConfigPathNotFollowed,
            InstanceSettingNotUnderstood,
            InstanceDropInNotRead,
            AlsoEnables,
            AlsoDisables,
            AlsoPartlyMatched,
            AlsoNotMatched,
            AlsoSwitchTogether,
            AlsoRowDisagrees,
            AlsoInstanceNotChecked,
            AlsoNeededByImage,
            AlsoSetByFile,
            AlsoOnFleet,
            FlatpakUnitNameTaken,
            FlatpakUnitFileBlocked,
        }
    )
}

/// Every `DeclinedReason` variant, with every value of each field that has
/// display text.
fn declined_reason_examples() -> Vec<DeclinedReason> {
    let unit = || UnitName::try_from("app.service".to_owned()).expect("a unit name");
    let actions = every_unit_variant!(DeclinedAction {
        Enable,
        Disable,
        Mask,
        SetDefault
    });
    let switches = every_unit_variant!(AlsoSwitch { Enable, Disable });
    let includes = every_unit_variant!(IncludeFile {
        OnThisPage,
        UnderConfigurationFiles,
        RowHereSaysWhy,
        ConfigurationRowSaysWhy,
        CopyFile,
        CopySettings
    });
    let excludes = every_unit_variant!(ExcludeFile {
        OnThisPage,
        UnderConfigurationFiles
    });
    let mut out = vec![
        DeclinedReason::TmpMountNeeded,
        DeclinedReason::TimerUnitNotKnown,
        DeclinedReason::InstanceConfigRedacted {
            path: "/etc/app/app.conf".into(),
        },
        DeclinedReason::InstanceConfigNotInScan {
            path: "/etc/app/app.conf".into(),
        },
        DeclinedReason::InstanceConfigPathNotFollowed {
            path: "/etc/app/app.conf".into(),
        },
        DeclinedReason::InstanceSettingNotUnderstood {
            setting: "EnvironmentFile".into(),
            path: "/etc/app/app.conf".into(),
            line: 7,
        },
        DeclinedReason::InstanceDropInNotRead {
            path: "/etc/app/app.conf".into(),
        },
        DeclinedReason::AlsoEnables {
            members: vec![unit()],
        },
        DeclinedReason::AlsoDisables {
            members: vec![unit()],
        },
        DeclinedReason::AlsoInstanceNotChecked {
            members: vec![unit()],
        },
        DeclinedReason::FlatpakUnitFileBlocked {
            path: "/etc/app/app.conf".into(),
        },
    ];
    for &action in &actions {
        out.extend([
            DeclinedReason::UnitNeededByImage { action },
            DeclinedReason::UnitPackageExcluded {
                action,
                package: "httpd".into(),
            },
            DeclinedReason::UnitPackageNotNeeded {
                action,
                package: "httpd".into(),
            },
            DeclinedReason::UnitPackageAbsent {
                action,
                package: "httpd".into(),
            },
            DeclinedReason::UnitFileNotRecorded { action },
            DeclinedReason::UnitFileVaries {
                action,
                path: "/etc/app/app.conf".into(),
            },
            DeclinedReason::AlsoSetByFile {
                action,
                path: "/etc/app/app.conf".into(),
            },
        ]);
    }
    for &action in &actions {
        for &flag in &[true, false] {
            out.extend([DeclinedReason::UnitPackageNotInImage {
                action,
                package: "httpd".into(),
                install_line: flag,
            }]);
        }
    }
    for &action in &actions {
        for &include in &includes {
            out.extend([
                DeclinedReason::UnitFileNotInExport {
                    action,
                    path: "/etc/app/app.conf".into(),
                    include,
                },
                DeclinedReason::InstallFileNotInExport {
                    action,
                    path: "/etc/app/app.conf".into(),
                    include,
                },
                DeclinedReason::InstanceDropInNotInExport {
                    action,
                    path: "/etc/app/app.conf".into(),
                    include,
                },
            ]);
        }
    }
    for &action in &actions {
        for &exclude in &excludes {
            out.extend([
                DeclinedReason::OtherUnitFileInExport {
                    action,
                    path: "/etc/app/app.conf".into(),
                    exclude,
                },
                DeclinedReason::InstallFileNotUsed {
                    action,
                    path: "/etc/app/app.conf".into(),
                    exclude,
                },
            ]);
        }
    }
    for &exclude in &excludes {
        out.extend([DeclinedReason::MaskBlockedByFile {
            path: "/etc/app/app.conf".into(),
            exclude,
        }]);
    }
    for &include in &includes {
        out.extend([
            DeclinedReason::TimerDropInNotInExport {
                path: "/etc/app/app.conf".into(),
                include,
            },
            DeclinedReason::TimerUnitFileNotInExport {
                trigger: unit(),
                path: "/etc/app/app.conf".into(),
                include,
            },
            DeclinedReason::InstanceConfigNotInExport {
                path: "/etc/app/app.conf".into(),
                include,
            },
        ]);
    }
    for &switch in &switches {
        out.extend([
            DeclinedReason::AlsoPartlyMatched {
                switch,
                members: vec![unit()],
            },
            DeclinedReason::AlsoNotMatched {
                switch,
                members: vec![unit()],
            },
            DeclinedReason::AlsoSwitchTogether {
                switch,
                members: vec![unit()],
            },
            DeclinedReason::AlsoRowDisagrees {
                switch,
                members: vec![unit()],
            },
            DeclinedReason::AlsoOnFleet {
                switch,
                members: vec![unit()],
            },
        ]);
    }
    for &flag in &[true, false] {
        out.extend([
            DeclinedReason::AlsoNeededByImage {
                members: vec![unit()],
                can_mask: flag,
            },
            DeclinedReason::FlatpakUnitNameTaken {
                unit: unit(),
                has_row: flag,
            },
        ]);
    }
    out
}

fn declined_warning_variant(w: &DeclinedWarning) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        w,
        DeclinedWarning {
            AlsoSwitched,
            AlsoNotListed,
            MountMergedFromHosts
        }
    )
}

fn declined_warning_examples() -> Vec<DeclinedWarning> {
    every_unit_variant!(AlsoSwitch { Enable, Disable })
        .iter()
        .map(|&switch| DeclinedWarning::AlsoSwitched {
            switch,
            members: vec![UnitName::try_from("app.socket".to_owned()).expect("a unit name")],
        })
        .chain([
            DeclinedWarning::AlsoNotListed,
            DeclinedWarning::MountMergedFromHosts,
        ])
        .collect()
}

fn finding_reason_variant(r: &FindingReason) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        r,
        FindingReason {
            LinkNotInImage,
            AliasNotInImage,
            UpholdsLinkNotInImage,
            UpholdsLinkIgnored,
            LinkUnitFileNotInExport,
            LinkTiedToDevice,
            LinkOnlyFromPackage,
            LinkReplacedByFile,
            PairedOnlyOnHost,
            PairedOnlyByPackage,
            LinkFileNotInExport,
            InstallSettingsUnknown,
            MountEnabledRenamed,
            MountRenamedNotEnabled,
            MountRenamedOff,
            MountNameTaken,
            MountNeedsRename,
            MountFileConflict,
            MountPointManaged,
            MountOverImage,
            MountNotEnabled,
            MountFileNotInExport,
            MountOff,
            MountNotMasked,
            MountMaskBlocked,
            ManagedMountNotMasked,
            TmpMountNotMasked,
            TmpMountReplaced,
        }
    )
}

/// Every `FindingReason` variant, with every value of each field that has
/// display text.
fn finding_reason_examples() -> Vec<FindingReason> {
    let unit = || UnitName::try_from("var-srv.mount".to_owned()).expect("a unit name");
    let parent = || UnitName::try_from("app.target".to_owned()).expect("a unit name");
    let path = || "/etc/systemd/system/app.service".to_owned();
    let link = || "/srv".to_owned();
    let mut out = vec![
        FindingReason::UpholdsLinkIgnored,
        FindingReason::LinkTiedToDevice,
        FindingReason::LinkOnlyFromPackage,
        FindingReason::LinkReplacedByFile,
        FindingReason::PairedOnlyOnHost { parent: parent() },
        FindingReason::PairedOnlyByPackage { parent: parent() },
        FindingReason::MountRenamedOff {
            unit: unit(),
            link: link(),
        },
        FindingReason::MountNameTaken {
            unit: unit(),
            link: link(),
        },
        FindingReason::MountFileConflict {
            unit: unit(),
            other: None,
        },
        FindingReason::MountFileConflict {
            unit: unit(),
            other: Some(path()),
        },
        FindingReason::MountNotMasked,
        FindingReason::MountMaskBlocked,
        FindingReason::ManagedMountNotMasked {
            mount_point: "/var".to_owned(),
        },
        FindingReason::TmpMountNotMasked,
        FindingReason::TmpMountReplaced,
    ];
    for cause in every_unit_variant!(LinkCause {
        StaticUnit,
        NotInInstall,
        PartialInstall,
        HostInstallOnly,
        Specifier,
        ForeignName,
        UpheldBy,
        Unreadable,
    }) {
        out.extend([
            FindingReason::LinkNotInImage { cause },
            FindingReason::AliasNotInImage { cause },
            FindingReason::UpholdsLinkNotInImage {
                cause,
                unit: unit(),
                parent: parent(),
            },
        ]);
    }
    for include in every_unit_variant!(IncludeFile {
        OnThisPage,
        UnderConfigurationFiles,
        RowHereSaysWhy,
        ConfigurationRowSaysWhy,
        CopyFile,
        CopySettings
    }) {
        out.extend([
            FindingReason::LinkUnitFileNotInExport {
                path: path(),
                include,
            },
            FindingReason::LinkFileNotInExport {
                path: path(),
                include,
            },
            FindingReason::MountFileNotInExport {
                path: path(),
                include,
            },
        ]);
    }
    for trouble in every_unit_variant!(InstallTrouble {
        Specifier,
        ForeignName,
        UpheldBy,
        UpheldByIgnored,
        Unreadable,
    }) {
        out.push(FindingReason::InstallSettingsUnknown { trouble });
    }
    for step in every_unit_variant!(RenamedMountStep {
        Nothing,
        AddNofail,
        MoveDropIns,
    }) {
        out.extend([
            FindingReason::MountEnabledRenamed {
                unit: unit(),
                link: link(),
                step,
            },
            FindingReason::MountRenamedNotEnabled {
                unit: unit(),
                link: link(),
                step,
            },
        ]);
    }
    for flag in [true, false] {
        out.extend([
            FindingReason::MountNeedsRename {
                link: link(),
                pair: flag,
                enabled: true,
            },
            FindingReason::MountNeedsRename {
                link: link(),
                pair: flag,
                enabled: false,
            },
            FindingReason::MountPointManaged {
                mount_point: "/boot".to_owned(),
                in_export: flag,
            },
            FindingReason::MountOverImage {
                mount_point: "/opt/data".to_owned(),
                lacks_nofail: flag,
            },
            FindingReason::MountNotEnabled { lacks_nofail: flag },
            FindingReason::MountOff { copied: flag },
        ]);
    }
    out
}

fn informational_rows_variant(r: &InformationalRows) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        r,
        InformationalRows {
            InformationalPackageAndConfigRows,
            InformationalRowsInAllSections
        }
    )
}

/// Each scope of the Export dialog's informational line, at 1 and above.
fn informational_rows_examples() -> Vec<InformationalRows> {
    [1, 4]
        .into_iter()
        .flat_map(|count| {
            [
                InformationalRows::InformationalPackageAndConfigRows { count },
                InformationalRows::InformationalRowsInAllSections { count },
            ]
        })
        .collect()
}

fn variants_without_picker_variant(
    v: &VariantsWithoutPicker,
) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        v,
        VariantsWithoutPicker {
            VariantsWithoutPickerHere,
            VariantsWithoutPickerElsewhere
        }
    )
}

/// Each place of the banner's no-picker line, at 1 and above.
fn variants_without_picker_examples() -> Vec<VariantsWithoutPicker> {
    [1, 3]
        .into_iter()
        .flat_map(|count| {
            [
                VariantsWithoutPicker::VariantsWithoutPickerHere { count },
                VariantsWithoutPicker::VariantsWithoutPickerElsewhere { count },
            ]
        })
        .collect()
}

fn version_review_variant(r: &VersionReview) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        r,
        VersionReview {
            VersionsReviewed,
            AllVersionsReviewed,
            ReviewedByPick
        }
    )
}

/// The review counter and the banner's done line, at 1 and above.
fn version_review_examples() -> Vec<VersionReview> {
    [1, 3]
        .into_iter()
        .flat_map(|total| {
            [
                VersionReview::VersionsReviewed { reviewed: 0, total },
                VersionReview::AllVersionsReviewed { total },
            ]
        })
        .chain([VersionReview::ReviewedByPick])
        .collect()
}

fn variant_detail_variant(d: &VariantDetail) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        d,
        VariantDetail {
            NoVersionSelected,
            SelectedVersionNotListed,
            VersionHosts,
            OtherVersionHosts,
            UnitStateHosts,
            OtherStateHosts,
            LinkTo,
            PayloadWithheld,
            PayloadNotInInputs,
            ValueSharedHosts,
            CopyNotReadHosts,
            FileNeverHeldHosts,
            VersionChangeShips,
            ImageDefaultWhileExcluded,
            FcontextIncludeShips,
            RowsWithNote
        }
    )
}

fn comparison_note_variant(n: &ComparisonNote) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        n,
        ComparisonNote {
            RedactedValuesMayDiffer,
            NotFullyCompared
        }
    )
}

fn comparison_note_examples() -> Vec<ComparisonNote> {
    vec![
        ComparisonNote::RedactedValuesMayDiffer {},
        ComparisonNote::NotFullyCompared {},
    ]
}

fn version_note_variant(n: &VersionNote) -> (&'static str, &'static [&'static str]) {
    variant_names!(
        n,
        VersionNote {
            VersionChosenInConfiguration
        }
    )
}

fn version_note_examples() -> Vec<VersionNote> {
    vec![VersionNote::VersionChosenInConfiguration {}]
}

/// Every `VariantDetail` variant, each count at 1 and above, and every
/// value of its field enums.
fn variant_detail_examples() -> Vec<VariantDetail> {
    let mut out = vec![
        VariantDetail::NoVersionSelected {},
        VariantDetail::SelectedVersionNotListed {
            hash: "3f2a9b10".into(),
        },
        VariantDetail::LinkTo {
            target: "/opt/tool/releases/1".into(),
        },
        VariantDetail::PayloadNotInInputs {},
        VariantDetail::VersionChangeShips {},
        VariantDetail::ImageDefaultWhileExcluded {},
        VariantDetail::FcontextIncludeShips {},
    ];
    for hosts in [1, 3] {
        out.push(VariantDetail::VersionHosts { hosts });
        out.push(VariantDetail::OtherVersionHosts { hosts });
        out.push(VariantDetail::ValueSharedHosts { hosts });
        out.push(VariantDetail::CopyNotReadHosts { hosts });
        out.push(VariantDetail::FileNeverHeldHosts { hosts });
        out.push(VariantDetail::RowsWithNote { count: hosts });
    }
    let states = every_unit_variant!(UnitState {
        Enabled,
        Disabled,
        Masked
    });
    for state in states {
        out.push(VariantDetail::UnitStateHosts { state, hosts: 3 });
        out.push(VariantDetail::OtherStateHosts { state, hosts: 3 });
    }
    out.push(VariantDetail::OtherStateHosts {
        state: UnitState::Masked,
        hosts: 1,
    });
    out.push(VariantDetail::UnitStateHosts {
        state: UnitState::Enabled,
        hosts: 1,
    });
    let causes = every_unit_variant!(WithheldCause {
        NotUtf8,
        TooLarge,
        ChangedSinceScan,
        LinkTargetCredential,
        NotWritten
    });
    out.extend(
        causes
            .into_iter()
            .map(|cause| VariantDetail::PayloadWithheld { cause }),
    );
    out
}

/// A fleet row's counts and shares, each with edits and without, so both
/// sentences and their `without` forms are rendered.
fn fleet_counts_examples() -> Vec<FleetCounts> {
    vec![
        FleetCounts::FleetHostCounts {
            count: 20,
            total: 20,
            included_on: 15,
            edited_on: Some(3),
        },
        FleetCounts::FleetHostCounts {
            count: 2,
            total: 3,
            included_on: 2,
            edited_on: None,
        },
        FleetCounts::FleetHostShares {
            present: 100,
            included: 75,
            edited_on: Some(3),
        },
        FleetCounts::FleetHostShares {
            present: 67,
            included: 67,
            edited_on: None,
        },
    ]
}

fn carry_advisory_examples() -> Vec<CarryAdvisory> {
    let root = AccountRef::Named {
        name: name("root"),
        id: 0,
    };
    let apache = AccountRef::Named {
        name: name("apache"),
        id: 48,
    };
    let orphan = AccountRef::Unnamed {
        id: 1005,
        host_name: None,
    };
    let actions = every_unit_variant!(UnitAction {
        Enable,
        Disable,
        Mask
    });
    let sources = every_unit_variant!(AccountSource {
        LocalFiles,
        Directory
    });
    let mut out = vec![
        CarryAdvisory::FullShadow,
        CarryAdvisory::AddsLinks,
        CarryAdvisory::AlsoMemberOff,
    ];
    out.extend(
        actions
            .into_iter()
            .map(|action| CarryAdvisory::TargetNeedsUnit { action }),
    );
    out.extend([
        CarryAdvisory::InstanceReadsUnknown,
        CarryAdvisory::InstanceConfigUnchecked {
            path: "/etc/app/app.conf".into(),
        },
        CarryAdvisory::InstanceDataUnderVar {
            paths: hosts(&["/var/lib/app"]),
        },
        CarryAdvisory::InstanceDataUnderVar {
            paths: hosts(&[
                "/var/lib/app",
                "/var/cache/app",
                "/var/log/app",
                "/var/spool/app",
            ]),
        },
        CarryAdvisory::UnresolvedRedactionHint,
        CarryAdvisory::TiedWinner {
            winner_hosts_list: hosts(&["web1"]),
            winner_hosts: 1,
            total: 2,
            tied_count: 1,
        },
        CarryAdvisory::TiedWinner {
            winner_hosts_list: hosts(&["web1", "web2"]),
            winner_hosts: 2,
            total: 6,
            tied_count: 2,
        },
        CarryAdvisory::MinorityWinner {
            winner_hosts: 2,
            total: 5,
        },
        CarryAdvisory::PayloadDiffers {
            winner_hosts: 1,
            total: 3,
        },
        CarryAdvisory::PayloadDiffers {
            winner_hosts: 4,
            total: 5,
        },
        CarryAdvisory::ContentNotRead { hosts: 1 },
        CarryAdvisory::ContentNotRead { hosts: 3 },
        CarryAdvisory::OwnershipDiffers {
            values: vec![
                OwnerHosts {
                    owner: root.clone(),
                    group: root,
                    hosts: hosts(&["web1", "web2"]),
                },
                OwnerHosts {
                    owner: apache.clone(),
                    group: apache,
                    hosts: hosts(&["web3"]),
                },
                OwnerHosts {
                    owner: orphan.clone(),
                    group: orphan,
                    hosts: hosts(&["web4"]),
                },
            ],
        },
        CarryAdvisory::NarrowerModeElsewhere {
            values: vec![ModeHosts {
                mode: Mode::new(0o640).expect("a valid mode"),
                hosts: hosts(&["db1", "db2", "db3", "db4", "db5"]),
            }],
        },
        CarryAdvisory::OwnershipUnknownOnHosts {
            hosts: hosts(&["web5", "web6"]),
        },
        CarryAdvisory::AccountIdVaries {
            name: name("postgres"),
            pinned: 26,
            ids: vec![
                IdHosts {
                    id: 26,
                    hosts: hosts(&["db1", "db2"]),
                },
                IdHosts {
                    id: 995,
                    hosts: hosts(&["db3"]),
                },
            ],
        },
    ]);
    out.push(CarryAdvisory::AccountSourceDiffers {
        name: name("alice"),
        sources: sources
            .into_iter()
            .zip([hosts(&["web1"]), hosts(&["web2", "web3"])])
            .map(|(source, hosts)| SourceHosts { source, hosts })
            .collect(),
    });
    out.push(CarryAdvisory::AccountNotPinned {
        name: name("redis"),
        ids: vec![
            IdHosts {
                id: 995,
                hosts: hosts(&["cache1"]),
            },
            IdHosts {
                id: 996,
                hosts: hosts(&["cache2"]),
            },
        ],
    });
    let databases = every_unit_variant!(NssDatabase { Passwd, Group });
    out.push(CarryAdvisory::NsswitchWithoutAltfiles {
        databases: databases.clone(),
    });
    out.extend(
        databases
            .into_iter()
            .map(|database| CarryAdvisory::NsswitchLineMissing { database }),
    );
    out
}

/// Every example message, serialized as the wire carries it.
fn every_message() -> Vec<Value> {
    fn json<T: Serialize>(value: &T) -> Value {
        serde_json::to_value(value).expect("examples serialize")
    }
    let mut out: Vec<Value> = default_reason_examples().iter().map(json).collect();
    out.extend(lock_reason_examples().iter().map(json));
    out.extend(carry_advisory_examples().iter().map(json));
    out.extend(input_warning_examples().iter().map(json));
    out.extend(config_warnings().iter().map(json));
    out.extend(input_refusal_examples().iter().map(json));
    out.extend(scan_refusal_examples().iter().map(json));
    out.extend(snapshot_refusal_examples().iter().map(json));
    out.extend(account_change_examples().iter().map(json));
    out.extend(dnf_metadata_warning_examples().iter().map(json));
    out.extend(dnf_history_warning_examples().iter().map(json));
    out.extend(fleet_notice_examples().iter().map(json));
    out.extend(fleet_counts_examples().iter().map(json));
    out.extend(variant_detail_examples().iter().map(json));
    out.extend(comparison_note_examples().iter().map(json));
    out.extend(version_note_examples().iter().map(json));
    out.extend(informational_rows_examples().iter().map(json));
    out.extend(variants_without_picker_examples().iter().map(json));
    out.extend(version_review_examples().iter().map(json));
    out.extend(cron_file_outcome_examples().iter().map(json));
    out.extend(local_timer_outcome_examples().iter().map(json));
    out.extend(at_job_outcome_examples().iter().map(json));
    out.extend(declined_reason_examples().iter().map(json));
    out.extend(declined_warning_examples().iter().map(json));
    out.extend(finding_reason_examples().iter().map(json));
    out.extend(outside_core_messages());
    out
}

/// The wire tag and the fields of a serialized message.
fn split(message: &Value) -> (String, BTreeMap<String, Value>) {
    let mut fields: BTreeMap<String, Value> = message
        .as_object()
        .expect("a message is an object")
        .clone()
        .into_iter()
        .collect();
    let tag = fields
        .remove("key")
        .or_else(|| fields.remove("kind"))
        .expect("a message is tagged");
    (tag.as_str().expect("a string tag").to_string(), fields)
}

fn wire_name<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value).expect("serializes") {
        Value::String(s) => s,
        other => split(&other).0,
    }
}

fn entry_for(key: &str) -> &'static Entry {
    catalog()
        .get(key)
        .unwrap_or_else(|| panic!("{key} has no catalog entry"))
}

fn sentence_forms(entry: &Entry) -> Vec<&str> {
    match &entry.sentence {
        Sentence::Plain(s) => vec![s.as_str()],
        Sentence::Plural { one, other } => vec![one.as_str(), other.as_str()],
    }
}

/// Every variant has an example, and every wire name is unique across the
/// five sets and the keys outside core, since one catalog is keyed by
/// them all.
fn every_wire_name() -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut names = Vec::new();
    for r in default_reason_examples() {
        let (variant, all) = default_reason_variant(&r);
        seen.insert(("DefaultReason", variant, all));
        names.push(wire_name(&r));
    }
    for r in lock_reason_examples() {
        let (variant, all) = lock_reason_variant(&r);
        seen.insert(("LockReason", variant, all));
        names.push(wire_name(&r));
    }
    for a in carry_advisory_examples() {
        let (variant, all) = carry_advisory_variant(&a);
        seen.insert(("CarryAdvisory", variant, all));
        names.push(wire_name(&a));
    }
    for w in input_warning_examples() {
        let (variant, all) = input_warning_variant(&w);
        seen.insert(("InputWarning", variant, all));
        names.push(wire_name(&w));
    }
    for r in input_refusal_examples() {
        let (variant, all) = input_refusal_variant(&r);
        seen.insert(("InputRefusal", variant, all));
        names.push(wire_name(&r));
    }
    for r in scan_refusal_examples() {
        let (variant, all) = scan_refusal_variant(&r);
        seen.insert(("ScanRefusal", variant, all));
        names.push(wire_name(&r));
    }
    for r in snapshot_refusal_examples() {
        let (variant, all) = snapshot_refusal_variant(&r);
        seen.insert(("SnapshotRefusalKind", variant, all));
        names.push(wire_name(&r));
    }
    for c in account_change_examples() {
        let (variant, all) = account_change_variant(&c);
        seen.insert(("AccountChange", variant, all));
        names.push(wire_name(&c));
    }
    for w in dnf_metadata_warning_examples() {
        let (variant, all) = dnf_metadata_warning_variant(&w);
        seen.insert(("DnfMetadataWarning", variant, all));
        names.push(wire_name(&w));
    }
    for w in dnf_history_warning_examples() {
        let (variant, all) = dnf_history_warning_variant(&w);
        seen.insert(("DnfHistoryWarning", variant, all));
        names.push(wire_name(&w));
    }
    for n in fleet_notice_examples() {
        let (variant, all) = fleet_notice_variant(&n);
        seen.insert(("FleetNotice", variant, all));
        names.push(wire_name(&n));
    }
    for c in fleet_counts_examples() {
        let (variant, all) = fleet_counts_variant(&c);
        seen.insert(("FleetCounts", variant, all));
        names.push(wire_name(&c));
    }
    for d in variant_detail_examples() {
        let (variant, all) = variant_detail_variant(&d);
        seen.insert(("VariantDetail", variant, all));
        names.push(wire_name(&d));
    }
    for n in comparison_note_examples() {
        let (variant, all) = comparison_note_variant(&n);
        seen.insert(("ComparisonNote", variant, all));
        names.push(wire_name(&n));
    }
    for n in version_note_examples() {
        let (variant, all) = version_note_variant(&n);
        seen.insert(("VersionNote", variant, all));
        names.push(wire_name(&n));
    }
    for r in informational_rows_examples() {
        let (variant, all) = informational_rows_variant(&r);
        seen.insert(("InformationalRows", variant, all));
        names.push(wire_name(&r));
    }
    for r in version_review_examples() {
        let (variant, all) = version_review_variant(&r);
        seen.insert(("VersionReview", variant, all));
        names.push(wire_name(&r));
    }
    for v in variants_without_picker_examples() {
        let (variant, all) = variants_without_picker_variant(&v);
        seen.insert(("VariantsWithoutPicker", variant, all));
        names.push(wire_name(&v));
    }
    for o in cron_file_outcome_examples() {
        let (variant, all) = cron_file_outcome_variant(&o);
        seen.insert(("CronFileOutcome", variant, all));
        names.push(wire_name(&o));
    }
    for o in local_timer_outcome_examples() {
        let (variant, all) = local_timer_outcome_variant(&o);
        seen.insert(("LocalTimerOutcome", variant, all));
        names.push(wire_name(&o));
    }
    for o in at_job_outcome_examples() {
        let (variant, all) = at_job_outcome_variant(&o);
        seen.insert(("AtJobOutcome", variant, all));
        names.push(wire_name(&o));
    }
    for r in declined_reason_examples() {
        let (variant, all) = declined_reason_variant(&r);
        seen.insert(("DeclinedReason", variant, all));
        names.push(wire_name(&r));
    }
    for w in declined_warning_examples() {
        let (variant, all) = declined_warning_variant(&w);
        seen.insert(("DeclinedWarning", variant, all));
        names.push(wire_name(&w));
    }
    for r in finding_reason_examples() {
        let (variant, all) = finding_reason_variant(&r);
        seen.insert(("FindingReason", variant, all));
        names.push(wire_name(&r));
    }
    names.extend(config_warnings().iter().map(wire_name));
    for (set, _, all) in &seen {
        for variant in *all {
            assert!(
                seen.iter().any(|(s, v, _)| s == set && v == variant),
                "{set}::{variant} has no example in the catalog tests"
            );
        }
    }
    let mut unique: BTreeSet<String> = names.into_iter().collect();
    let report: Vec<String> = every_report_advisory_type().iter().map(wire_name).collect();
    for name in report
        .into_iter()
        .chain(KEYS_OUTSIDE_CORE.iter().map(|k| k.to_string()))
    {
        assert!(
            unique.insert(name.clone()),
            "wire name {name} is in two sets"
        );
    }
    unique
}

#[test]
fn catalog_keys_equal_wire_names() {
    let wire: BTreeSet<String> = every_wire_name();
    let keys: BTreeSet<String> = catalog().keys().cloned().collect();
    let missing: Vec<_> = wire.difference(&keys).collect();
    let extra: Vec<_> = keys.difference(&wire).collect();
    assert!(
        missing.is_empty(),
        "wire names with no catalog entry: {missing:?}"
    );
    assert!(
        extra.is_empty(),
        "catalog entries with no wire name: {extra:?}"
    );
    for key in &wire {
        assert!(
            label(key).is_some_and(|l| !l.is_empty()),
            "{key} has no label"
        );
    }
}

#[test]
fn catalog_placeholders_equal_fields() {
    // Report advisory types carry no fields: their sentences name none.
    for t in every_report_advisory_type() {
        let key = wire_name(&t);
        for form in sentence_forms(entry_for(&key)) {
            assert!(placeholders(form).is_empty(), "{key}: {form}");
        }
    }
    // Variant templates seen per (key, field), to check both directions.
    let mut seen_variants: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    let mut seen_items: BTreeSet<(String, String)> = BTreeSet::new();
    // `without` sentences used, and the fields they stand in for seen
    // present, per (key, field).
    let mut without_used: BTreeSet<(String, String)> = BTreeSet::new();
    let mut without_present: BTreeSet<(String, String)> = BTreeSet::new();
    for message in every_message() {
        let (key, fields) = split(&message);
        let entry = entry_for(&key);
        let field_names: BTreeSet<String> = fields.keys().cloned().collect();
        let omitted = without_sentence(entry, |f| fields.contains_key(f));
        // Two keys that both apply and name as many fields would make the
        // choice depend on key order, which the TypeScript lookup does not
        // share.
        let applying: Vec<usize> = entry
            .without
            .keys()
            .filter(|k| !k.split('+').any(|f| fields.contains_key(f)))
            .map(|k| k.split('+').count())
            .collect();
        if let Some(most) = applying.iter().max() {
            assert_eq!(
                applying.iter().filter(|n| *n == most).count(),
                1,
                "{key}: two `without` keys apply to {fields:?}"
            );
        }
        for field in entry
            .without
            .keys()
            .filter(|k| k.split('+').all(|f| fields.contains_key(f)))
        {
            without_present.insert((key.clone(), field.clone()));
        }
        let forms = match omitted {
            Some((field, form)) => {
                without_used.insert((key.clone(), field.clone()));
                vec![form.as_str()]
            }
            None => sentence_forms(entry),
        };
        for form in forms {
            assert_eq!(placeholders(form), field_names, "{key}: {form}");
        }
        match (&entry.sentence, &entry.plural_on) {
            (Sentence::Plural { .. }, Some(field)) => assert!(
                fields.get(field).is_some_and(Value::is_u64),
                "{key}: plural_on {field} is not a count field"
            ),
            (Sentence::Plain(_), None) => {}
            _ => panic!("{key}: plural forms and plural_on go together"),
        }
        check_fields(&key, entry, &fields, &mut seen_variants, &mut seen_items);
    }
    for (key, entry) in catalog() {
        for (field, map) in &entry.variants {
            let mapped: BTreeSet<String> = map.keys().cloned().collect();
            let seen = seen_variants.remove(&(key.clone(), field.clone()));
            assert_eq!(
                Some(mapped),
                seen,
                "{key}.variants.{field} against the examples"
            );
        }
        for field in entry.items.keys() {
            assert!(
                seen_items.contains(&(key.clone(), field.clone())),
                "{key}.items.{field} is never used"
            );
        }
        for field in entry.without.keys() {
            let pair = (key.clone(), field.clone());
            assert!(
                without_used.contains(&pair) && without_present.contains(&pair),
                "{key}.without.{field} needs an example with the field and one without"
            );
        }
    }
    assert!(
        seen_variants.is_empty(),
        "fields with no variants map: {seen_variants:?}"
    );
}

/// Hold every nested field to the entry: an enum value, a flag or a tagged
/// object needs a `variants` template, and a list of objects needs an `items`
/// template whose placeholders equal the item's fields.
fn check_fields(
    key: &str,
    entry: &Entry,
    fields: &BTreeMap<String, Value>,
    seen_variants: &mut BTreeMap<(String, String), BTreeSet<String>>,
    seen_items: &mut BTreeSet<(String, String)>,
) {
    for (field, value) in fields {
        let values: Vec<&Value> = match value {
            Value::Array(items) => items.iter().collect(),
            other => vec![other],
        };
        for value in values {
            match value {
                Value::Object(item) if item.contains_key("kind") => {
                    let tag = item["kind"].as_str().expect("a string tag").to_string();
                    let template = entry
                        .variants
                        .get(field)
                        .and_then(|m| m.get(&tag))
                        .unwrap_or_else(|| panic!("{key}: no variant {field}.{tag}"));
                    let names: BTreeSet<String> =
                        item.keys().filter(|k| *k != "kind").cloned().collect();
                    assert!(
                        placeholders(template).is_subset(&names),
                        "{key}: {field}.{tag} names a field it does not have"
                    );
                    seen_variants
                        .entry((key.into(), field.clone()))
                        .or_default()
                        .insert(tag);
                }
                Value::Object(item) => {
                    let template = entry
                        .items
                        .get(field)
                        .unwrap_or_else(|| panic!("{key}: no items template for {field}"));
                    let names: BTreeSet<String> = item.keys().cloned().collect();
                    assert_eq!(placeholders(template), names, "{key}: items.{field}");
                    seen_items.insert((key.into(), field.clone()));
                    let nested: BTreeMap<String, Value> = item.clone().into_iter().collect();
                    check_fields(key, entry, &nested, seen_variants, seen_items);
                }
                Value::String(s) if entry.variants.contains_key(field) => {
                    seen_variants
                        .entry((key.into(), field.clone()))
                        .or_default()
                        .insert(s.clone());
                }
                Value::Bool(flag) if entry.variants.contains_key(field) => {
                    seen_variants
                        .entry((key.into(), field.clone()))
                        .or_default()
                        .insert(flag.to_string());
                }
                Value::String(_) | Value::Number(_) => {}
                other => panic!("{key}: field {field} holds {other}, which no rule renders"),
            }
        }
    }
}

#[test]
fn catalog_render_fixture() {
    let fixture: Value = serde_json::from_str(RENDER_FIXTURE).expect("the fixture parses");
    let cases = fixture["sentences"].as_array().expect("a sentences list");
    let mut covered = BTreeSet::new();
    for case in cases {
        let message = &case["message"];
        let expected = case["sentence"].as_str().expect("an expected sentence");
        assert_eq!(sentence(message), expected, "rendering {message}");
        covered.insert(split(message).0);
    }
    // Every example renders with no placeholder left, and the fixture
    // covers every reason and carry advisory key.
    for message in every_message() {
        let text = sentence(&message);
        assert!(!text.contains('{'), "{message} left a placeholder: {text}");
        let (key, _) = split(&message);
        assert!(covered.contains(&key), "the fixture has no case for {key}");
    }
    for case in fixture["lists"].as_array().expect("a lists list") {
        let items: Vec<String> = serde_json::from_value(case["items"].clone()).expect("strings");
        assert_eq!(format_list(&items), case["text"].as_str().expect("text"));
    }
}

#[test]
fn catalog_render_examples_match_fixture_messages() {
    // The fixture's messages are wire values the types accept, so it cannot
    // drift from the types it claims to cover. A key outside core is
    // accepted only as its example message; its own crate ties that to
    // the enum.
    let fixture: Value = serde_json::from_str(RENDER_FIXTURE).expect("the fixture parses");
    for case in fixture["sentences"].as_array().expect("a sentences list") {
        let message = case["message"].clone();
        let accepted = serde_json::from_value::<DefaultReason>(message.clone()).is_ok()
            || serde_json::from_value::<LockReason>(message.clone()).is_ok()
            || serde_json::from_value::<CarryAdvisory>(message.clone()).is_ok()
            || serde_json::from_value::<InputWarning>(message.clone()).is_ok()
            || serde_json::from_value::<ConfigWarning>(message.clone()).is_ok()
            || serde_json::from_value::<InputRefusal>(message.clone()).is_ok()
            || serde_json::from_value::<ScanRefusal>(message.clone()).is_ok()
            || serde_json::from_value::<SnapshotRefusalKind>(message.clone()).is_ok()
            || serde_json::from_value::<AccountChange>(message.clone()).is_ok()
            || serde_json::from_value::<DnfMetadataWarning>(message.clone()).is_ok()
            || serde_json::from_value::<DnfHistoryWarning>(message.clone()).is_ok()
            || serde_json::from_value::<FleetNotice>(message.clone()).is_ok()
            || serde_json::from_value::<FleetCounts>(message.clone()).is_ok()
            || serde_json::from_value::<VariantDetail>(message.clone()).is_ok()
            || serde_json::from_value::<ComparisonNote>(message.clone()).is_ok()
            || serde_json::from_value::<VersionNote>(message.clone()).is_ok()
            || serde_json::from_value::<InformationalRows>(message.clone()).is_ok()
            || serde_json::from_value::<VariantsWithoutPicker>(message.clone()).is_ok()
            || serde_json::from_value::<VersionReview>(message.clone()).is_ok()
            || serde_json::from_value::<CronFileOutcome>(message.clone()).is_ok()
            || serde_json::from_value::<LocalTimerOutcome>(message.clone()).is_ok()
            || serde_json::from_value::<AtJobOutcome>(message.clone()).is_ok()
            || serde_json::from_value::<DeclinedReason>(message.clone()).is_ok()
            || serde_json::from_value::<DeclinedWarning>(message.clone()).is_ok()
            || serde_json::from_value::<FindingReason>(message.clone()).is_ok()
            || outside_core_messages().contains(&message)
            || message == serde_json::from_str::<Value>(TRIAGE_HINT_MESSAGE).unwrap();
        assert!(accepted, "{message} is not a reason or an advisory");
    }
}

#[test]
fn spec_tied_winner_example() {
    let message = CarryAdvisory::TiedWinner {
        winner_hosts_list: hosts(&["web1"]),
        winner_hosts: 1,
        total: 2,
        tied_count: 1,
    };
    assert_eq!(
        sentence(&message),
        "The version on web1 is selected by rule, tied 1/2 with 1 other version."
    );
    assert_eq!(label("tied_winner"), Some("Tied winner"));
}

#[test]
fn format_list_table() {
    let cases: &[(&[&str], &str)] = &[
        (&[], ""),
        (&["a"], "a"),
        (&["a", "b"], "a and b"),
        (&["a", "b", "c"], "a, b and c"),
        (&["a", "b", "c", "d"], "a, b, c and 1 more"),
        (&["a", "b", "c", "d", "e"], "a, b, c and 2 more"),
    ];
    for (items, expected) in cases {
        assert_eq!(format_list(&hosts(items)), *expected, "{items:?}");
    }
}

#[test]
fn unknown_key_has_no_label() {
    assert_eq!(label("no_such_key"), None);
}

#[test]
fn ui_catalog_equals_core_catalog() {
    assert!(
        UI_CATALOG.as_bytes() == CORE_CATALOG.as_bytes(),
        "crates/web/ui/src/catalog/en.json differs from crates/core/src/catalog/en.json; \
         copy the core file over the UI one"
    );
}

/// `sentence_with` passes each substituted host value through the
/// surface's escape and leaves the catalog's own text, `variants`
/// mappings included, as written.
#[test]
fn sentence_with_escapes_only_substituted_values() {
    let bracket = |value: &str| format!("[{value}]");
    let parents = DefaultReason::InstalledWith {
        parents: vec!["a*b".into(), "c".into()],
    };
    assert_eq!(
        super::sentence_with(&parents, &bracket),
        "Installed as a dependency of [a*b] and [c]."
    );
    assert_eq!(
        super::sentence_with(&DefaultReason::InstalledWith { parents: vec![] }, &bracket),
        "Installed as a dependency.",
        "a package with no puller to name never renders an empty list"
    );
    let member = DefaultReason::MachineState {
        member: CarriableMember::Hostname,
    };
    assert_eq!(
        super::sentence_with(&member, &bracket),
        super::sentence(&member),
        "a variants mapping is catalog text"
    );
}
