//! The fleet notices of the convergence spec § 10 on every surface the
//! pipeline renders: the ownership advisories in the audit report, the
//! accounts whose ids differ (audit report, Containerfile comment beside
//! the pinning line, the warning line), and the host changes the image
//! does not carry (the warning line, and every row with its hosts in the
//! audit report).

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::baseline::{BaseModule, BaselineData, ResolutionStrategy, TargetImageIdentity};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::{
    AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership, OwnershipSection,
    PathRecord, UserLookup,
};
use inspectah_core::types::rpm::{PackageEntry, RpmSection};
use inspectah_core::types::selinux::{
    CilDigest, HostSelinuxMode, LocalModule, ModuleName, SelinuxMode, SelinuxModes, SelinuxSection,
};
use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory};
use inspectah_pipeline::defaults::decide_fleet;
use inspectah_pipeline::export_warning::ExportWarningKind;
use inspectah_pipeline::render::audit::render_audit;
use inspectah_pipeline::render::containerfile::render_containerfile;
use inspectah_pipeline::render::fleet_notices::export_warnings;
use inspectah_pipeline::render::ownership::{OwnershipPlan, SnapshotScope};
use inspectah_pipeline::render::report::render_report;
use inspectah_pipeline::render::sysusers::sysusers_files;
use inspectah_pipeline::render::users::{render_blueprint_toml, render_kickstart};

const APP: &str = "/etc/appsvc/app.conf";
const DATA: &str = "/var/lib/appsvc";

/// The audit report's heading for the fleet advisories and accounts.
const FLEET_SECTION: &str = "## Fleet Advisories and Accounts";

/// The consequence the account listing states (§ 10, § 12.5's
/// R-accounts checks): pinning repairs nothing on disk, because a
/// tmpfiles.d `d` line re-owns only the directory and sysusers leaves an
/// existing account's id alone.
const CONSEQUENCE: [&str; 3] = [
    "files under these directories keep that host's old id",
    "systemd-sysusers leaves the account at its old id",
    TMPFILES_PINNED,
];

/// The measured tmpfiles.d fact (§ 12.5): a `d` line, not any line.
const TMPFILES_PINNED: &str = "A tmpfiles.d line of type d re-owns only the directory it names, \
     not the files inside it, so pinning the id repairs nothing already on disk.";

/// What the listing says of a pinned account under provisioning: the id
/// is written, and the installer decides the order (decision 58).
const PINNED_AT_PROVISIONING: &str = "Where provisioning creates it, id 1001 is written, but \
     the installer decides the order it creates accounts in, so an account created earlier \
     may already hold that id.";

/// What the listing says of an unpinned account under provisioning.
const UNPINNED_AT_PROVISIONING: &str = "At provisioning the installer decides the order, so \
     it may take an id another account is pinned to.";

fn name(n: &str) -> AccountName {
    AccountName::parse(n).expect("an account name")
}

fn named(n: &str, id: u32) -> AccountRef {
    AccountRef::Named { name: name(n), id }
}

fn rec(owner: (&str, u32), group: (&str, u32), bits: u16) -> Ownership {
    Ownership::Recorded {
        owner: named(owner.0, owner.1),
        group: named(group.0, group.1),
        mode: Mode::new(bits).expect("a mode"),
    }
}

/// One host's snapshot, built up section by section.
struct Host(InspectionSnapshot);

impl Host {
    fn new(hostname: &str) -> Self {
        let mut snapshot = InspectionSnapshot::new();
        snapshot
            .meta
            .insert("hostname".into(), serde_json::json!(hostname));
        snapshot.os_release = Some(OsRelease {
            version_id: "9.4".into(),
            ..Default::default()
        });
        snapshot.config = Some(ConfigSection::default());
        snapshot.ownership = Some(OwnershipSection::default());
        Self(snapshot)
    }

    fn section(&mut self) -> &mut OwnershipSection {
        self.0.ownership.as_mut().expect("ownership")
    }

    fn config(mut self, path: &str, content: &str) -> Self {
        let files = &mut self.0.config.as_mut().expect("config").files;
        files.push(ConfigFileEntry {
            path: path.into(),
            content: content.into(),
            ..Default::default()
        });
        self
    }

    fn file(mut self, path: &str, host: Ownership) -> Self {
        self.section().paths.insert(
            Destination::new(path).expect("a destination"),
            PathRecord::File { host, clamp: None },
        );
        self
    }

    /// The local user and same-named group `n` at `id`.
    fn account(self, n: &str, id: u32) -> Self {
        self.account_ids(n, id, id)
    }

    /// The local group `n` at `gid`, with no user of that name.
    fn group_only(mut self, n: &str, gid: u32) -> Self {
        self.section().groups.insert(
            name(n),
            GroupLookup::Found(HostGroup {
                gid,
                source: AccountSource::LocalFiles,
                declared_by: None,
            }),
        );
        self
    }

    /// The local user `n` at `uid` and its same-named group at `gid`.
    fn account_ids(mut self, n: &str, uid: u32, gid: u32) -> Self {
        let id = gid;
        self.section().users.insert(
            name(n),
            UserLookup::Found(HostUser {
                uid,
                primary_group: named(n, id),
                home: format!("/var/lib/{n}"),
                source: AccountSource::LocalFiles,
                declared_by: None,
            }),
        );
        self.section().groups.insert(
            name(n),
            GroupLookup::Found(HostGroup {
                gid: id,
                source: AccountSource::LocalFiles,
                declared_by: None,
            }),
        );
        self
    }

    /// A carried directory's recorded ownership.
    fn dir(mut self, path: &str, host: Ownership) -> Self {
        self.section().paths.insert(
            Destination::new(path).expect("a destination"),
            PathRecord::Directory { host, clamp: None },
        );
        self
    }

    /// The directory user and same-named group `n` at `id`.
    fn directory_account(mut self, n: &str, id: u32) -> Self {
        self.section().users.insert(
            name(n),
            UserLookup::Found(HostUser {
                uid: id,
                primary_group: named(n, id),
                home: format!("/home/{n}"),
                source: AccountSource::Directory,
                declared_by: None,
            }),
        );
        self.section().groups.insert(
            name(n),
            GroupLookup::Found(HostGroup {
                gid: id,
                source: AccountSource::Directory,
                declared_by: None,
            }),
        );
        self
    }

    /// The local user `n` at `uid` in the users section, its primary group
    /// of the same name at `gid`.
    fn local_user_ids(mut self, n: &str, uid: u32, gid: u32) -> Self {
        let section = self
            .0
            .users_groups
            .get_or_insert_with(UserGroupSection::default);
        section.users.push(serde_json::json!({
            "name": n,
            "uid": uid,
            "gid": gid,
            "home": format!("/var/lib/{n}"),
            "shell": "/sbin/nologin",
            "include": true,
            "primary_group": n,
            "group_gids": {n: gid},
            "classification": "service",
            "password_choice": "none",
        }));
        self
    }

    /// Set `key` on the local user `n` already in the users section.
    fn user_field(mut self, n: &str, key: &str, value: serde_json::Value) -> Self {
        let users = &mut self.0.users_groups.as_mut().expect("users").users;
        let user = users
            .iter_mut()
            .find(|u| u["name"] == n)
            .expect("the user is in the section");
        user[key] = value;
        self
    }

    /// A config file whose content the scan could not read.
    fn unread_config(mut self, path: &str) -> Self {
        let files = &mut self.0.config.as_mut().expect("config").files;
        files.push(ConfigFileEntry {
            path: path.into(),
            disposition: Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::ContentNotCaptured,
                    "over the size cap",
                )),
            },
            ..Default::default()
        });
        self
    }

    /// The SELinux section: the host's mode facts and its local modules.
    fn selinux(mut self, mode: HostSelinuxMode, modules: &[(&str, &str)]) -> Self {
        self.0.selinux = Some(SelinuxSection {
            mode: SelinuxModes::Host(mode),
            custom_modules: modules
                .iter()
                .map(|(name, cil)| LocalModule {
                    name: ModuleName::try_from(name.to_string()).expect("a module name"),
                    cil: (*cil).into(),
                    redacted: false,
                    aggregate: None,
                })
                .collect(),
            ..Default::default()
        });
        self
    }

    /// The active tuned profile.
    fn tuned(mut self, profile: &str) -> Self {
        self.0.kernel_boot = Some(KernelBootSection {
            tuned_active: profile.into(),
            ..Default::default()
        });
        self
    }

    /// The leaf package `n`, included.
    fn package(mut self, n: &str) -> Self {
        let rpm = self.0.rpm.get_or_insert_with(RpmSection::default);
        rpm.packages_added.push(PackageEntry {
            name: n.into(),
            arch: "x86_64".into(),
            source_repo: "appstream".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
        rpm.leaf_packages
            .get_or_insert_with(Vec::new)
            .push(format!("{n}.x86_64"));
        rpm.auto_packages.get_or_insert_with(Vec::new);
        if rpm.leaf_dep_tree.is_null() {
            rpm.leaf_dep_tree = serde_json::json!({});
        }
        self
    }

    /// The base this host was checked against: `target`'s image at
    /// `digest`, release `version`, extracted at `extracted_at`.
    /// Aims the host at `target`, with its base. The host runs the base's
    /// major release at minor 0, as a scan requires.
    fn base(mut self, target: &str, extracted_at: &str, digest: &str, version: &str) -> Self {
        let major = version.split('.').next().unwrap_or(version);
        if let Some(release) = self.0.os_release.as_mut() {
            release.version_id = format!("{major}.0");
        }
        self.0.target_image = TargetImageIdentity {
            image_ref: target.into(),
            strategy: ResolutionStrategy::OsRelease,
        };
        self.0.baseline = BaselineData {
            image_digest: digest.into(),
            packages: Default::default(),
            extracted_at: extracted_at.into(),
            release: OsRelease {
                version_id: version.into(),
                ..Default::default()
            },
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        self
    }
}

/// The hosts written and read back, as the aggregate command reads them,
/// merged and decided.
fn fleet(hosts: Vec<Host>) -> InspectionSnapshot {
    let hosts = hosts
        .into_iter()
        .map(|Host(snapshot)| {
            let json = crate::own_base::with_own_base(snapshot.clone())
                .to_validated_json()
                .expect("the host writes");
            InspectionSnapshot::load(&json).expect("the host reads back")
        })
        .collect();
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    decide_fleet(facts)
}

/// A fleet of a raw host and a redacted one, merged from what their scans
/// wrote: the review lists what was replaced and what was left apart, by
/// the line on each host, and neither the review nor the audit report
/// holds a value or says that nothing was replaced. The copy the export
/// ships is one host's, so no line says which kind it is.
#[test]
fn a_mixed_fleet_keeps_replaced_and_left_apart() {
    use inspectah_core::types::nonrpm::{
        FileType, PayloadRedaction, UnmanagedFile, UnmanagedFileSection,
    };
    use inspectah_core::types::redaction::RedactionState;
    use inspectah_core::types::redaction::{Confidence, RedactionHint};
    use inspectah_pipeline::redaction::{RedactOptions, in_place::secrets_in_place, redact};
    const RAW_ONLY: &str = "/etc/appsvc/raw-only.conf";
    const SUSPECTED: &str = "/etc/appsvc/suspected.conf";
    const UNMANAGED: &str = "/opt/appsvc/run.conf";
    // What both scans find in a file only a hint is about, and in an
    // unmanaged one.
    let both = |host: Host, payload_redaction| {
        let mut snap = host.config(SUSPECTED, "maybe\n").0;
        snap.redaction_hints = vec![RedactionHint {
            path: SUSPECTED.into(),
            reason: "may hold a secret".into(),
            confidence: Some(Confidence::Medium),
        }];
        let mut item = UnmanagedFile {
            path: UNMANAGED.into(),
            file_type: FileType::DataFile,
            disposition: Disposition::included(),
            payload_redaction,
            ..Default::default()
        };
        item.record_shipped_payload(format!("{payload_redaction:?}").as_bytes())
            .expect("the digest");
        snap.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![item],
            ..Default::default()
        });
        snap
    };
    let mut raw = both(
        Host::new("web-1")
            .config(APP, "# web-1\n# app\npassword = fleet-0-raw\n")
            .config(RAW_ONLY, "token = fleet-1-raw\n"),
        PayloadRedaction::Unchanged,
    );
    raw.sensitive_snapshot = true;
    raw.redaction_state = Some(RedactionState::Raw);
    raw.secrets_in_place = secrets_in_place(&raw);
    let mut in_unmanaged = raw.secrets_in_place[0].clone();
    in_unmanaged.path = UNMANAGED.into();
    raw.secrets_in_place.push(in_unmanaged);
    let mut redacted = both(
        Host::new("web-2").config(APP, "password = fleet-2-redacted\n"),
        PayloadRedaction::Redacted,
    );
    redact(&mut redacted, &RedactOptions::default());
    let mut in_unmanaged = redacted.redactions[0].clone();
    in_unmanaged.path = UNMANAGED.into();
    redacted.redactions.push(in_unmanaged);

    let snap = fleet(vec![Host(raw), Host(redacted)]);
    let review = inspectah_pipeline::render::secrets::render_secrets_review(&snap);
    let (replaced, left) = review
        .split_once("\n## Left in place on at least one host scanned with `--no-redaction`\n")
        .unwrap_or_else(|| panic!("the heading: {review}"));
    for text in [
        "\n## `/etc/appsvc/app.conf`\n",
        "\n| 1 | `password` | redacted inline |",
    ] {
        assert!(replaced.contains(text), "{text}: {replaced}");
    }
    assert!(!replaced.contains(RAW_ONLY), "{replaced}");
    for text in [
        "\n### `/etc/appsvc/app.conf`\n",
        "\n| 3 | `password` | known pattern |",
        "\n### `/etc/appsvc/raw-only.conf`\n",
    ] {
        assert!(left.contains(text), "{text}: {left}");
    }
    for part in [replaced, left] {
        for path in [APP, SUSPECTED, UNMANAGED] {
            let section = part
                .split("## `")
                .find(|s| s.starts_with(&format!("{path}`")))
                .unwrap_or_else(|| panic!("{path}: {part}"));
            assert_eq!(
                section.contains("can hold real values or placeholders"),
                // Already true of either copy: "If a value listed here is
                // still in it".
                !(part == left && path == APP),
                "{section}"
            );
            assert!(!section.contains("placeholders in place"), "{section}");
            assert!(!section.contains("nothing replaced"), "{section}");
        }
    }
    let audit = render_audit(&snap, &VerifiedUploads::default());
    let counts = "\n2 replaced with a placeholder, 1 for you to check. Possible secrets left in \
         place: 4 findings in 4 files, on hosts where redaction did not run. See `secrets-review.md` for details.\n";
    assert!(audit.contains(counts), "{audit}");
    for text in [&review, &audit] {
        assert!(!text.contains("Nothing was replaced"), "{text}");
        for secret in ["fleet-0", "fleet-1", "fleet-2"] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
    }
}

/// A raw host with nothing listed still ships its copy as read, so beside a
/// redacted host with a replaced value the advice is the one true of either
/// copy. A fleet of one kind of host keeps its own line, and so does one
/// where redaction ran in part and replaced nothing.
#[test]
fn a_raw_host_with_nothing_listed_still_makes_a_fleet_mixed() {
    use inspectah_core::types::redaction::{Confidence, RedactionHint, RedactionState};
    use inspectah_pipeline::redaction::{RedactOptions, in_place::secrets_in_place, redact};
    const CLEAN: &str = "# app\n";
    const SECRET: &str = "password = fleet-0-secret\n";
    const EITHER: &str = "can hold real values or placeholders";
    const REPLACED: &str = "with placeholders in place";
    let raw = |name, text| {
        let mut snap = Host::new(name).config(APP, text).0;
        snap.sensitive_snapshot = true;
        snap.redaction_state = Some(RedactionState::Raw);
        snap.secrets_in_place = secrets_in_place(&snap);
        Host(snap)
    };
    let redacted = |name, text| {
        let mut snap = Host::new(name).config(APP, text).0;
        redact(&mut snap, &RedactOptions::default());
        Host(snap)
    };
    let hinted = |name| {
        let mut snap = Host::new(name).config(APP, CLEAN).0;
        snap.redaction_hints = vec![RedactionHint {
            path: APP.into(),
            reason: "may hold a secret".into(),
            confidence: Some(Confidence::Medium),
        }];
        redact(&mut snap, &RedactOptions::default());
        Host(snap)
    };
    for (case, hosts, line) in [
        (
            "mixed",
            vec![raw("web-1", CLEAN), redacted("web-2", SECRET)],
            EITHER,
        ),
        (
            "mixed, nothing replaced",
            vec![raw("web-1", CLEAN), hinted("web-2")],
            "Nothing was replaced, and the image carries this file.",
        ),
        (
            "all raw",
            vec![raw("web-1", CLEAN), raw("web-2", SECRET)],
            "The image carries this file. If a value listed here is still in it",
        ),
        (
            "all redacted",
            vec![redacted("web-1", CLEAN), redacted("web-2", SECRET)],
            REPLACED,
        ),
    ] {
        let snap = fleet(hosts);
        assert_eq!(snap.secrets_in_place.is_empty(), case != "all raw");
        assert_eq!(snap.redactions.is_empty(), case == "all raw");
        let review = inspectah_pipeline::render::secrets::render_secrets_review(&snap);
        assert!(review.contains(line), "{case}: {review}");
        for other in [EITHER, REPLACED] {
            assert_eq!(review.contains(other), other == line, "{case}: {review}");
        }
    }
}

/// In a mixed fleet, a file the export does not carry has no copy there to
/// check, so its line does not say that one can hold real values. Nor does it
/// say that nothing was replaced: another host's version can have had a
/// value replaced, which the first part of the review lists.
#[test]
fn a_mixed_fleet_names_no_copy_of_a_file_it_does_not_carry() {
    use inspectah_core::types::redaction::{Confidence, RedactionHint, RedactionState};
    use inspectah_core::types::scheduled::{AtJob, ScheduledTaskSection};
    use inspectah_pipeline::redaction::{RedactOptions, in_place::secrets_in_place, redact};
    const SHADOW: &str = "/etc/shadow";
    const AT_JOB: &str = "/var/spool/at/a00001";
    let host = |name, command: &str| {
        let mut snap = Host::new(name).config(APP, "password = fleet-0-secret\n").0;
        snap.scheduled_tasks = Some(ScheduledTaskSection {
            at_jobs: vec![AtJob {
                file: AT_JOB.into(),
                command: command.into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.redaction_hints = [SHADOW, AT_JOB]
            .map(|path| RedactionHint {
                path: path.into(),
                reason: "may hold a secret".into(),
                confidence: Some(Confidence::Medium),
            })
            .to_vec();
        snap
    };
    let mut raw = host("web-1", "maybe");
    raw.sensitive_snapshot = true;
    raw.redaction_state = Some(RedactionState::Raw);
    raw.secrets_in_place = secrets_in_place(&raw);
    let mut redacted = host("web-2", "agent --password fleet-1-secret");
    redact(&mut redacted, &RedactOptions::default());

    let snap = fleet(vec![Host(raw), Host(redacted)]);
    let review = inspectah_pipeline::render::secrets::render_secrets_review(&snap);
    let sections = |path: &str| -> Vec<&str> {
        review
            .split("## `")
            .filter(|s| s.starts_with(&format!("{path}`")))
            .collect()
    };
    assert_eq!(sections(SHADOW).len(), 1, "{review}");
    assert_eq!(sections(AT_JOB).len(), 2, "{review}");
    for section in [sections(SHADOW)[0], sections(AT_JOB)[1]] {
        assert!(
            section.contains("Check the flagged lines: if one holds a real secret"),
            "{section}"
        );
        assert!(!section.contains("a copy of this file"), "{section}");
        assert!(!section.contains("Nothing was replaced"), "{section}");
    }
}

/// Two raw hosts found the same thing in one file, and the section that
/// holds it on one of them keeps the path without its `/`. The fleet lists
/// it once, whichever host comes first.
#[test]
fn one_file_spelled_two_ways_is_listed_once_in_a_fleet() {
    use inspectah_core::types::nonrpm::NonRpmSoftwareSection;
    use inspectah_core::types::redaction::RedactionState;
    use inspectah_pipeline::redaction::in_place::secrets_in_place;
    const TEXT: &str = "password = fleet-0-raw\n";
    for [config_host, env_host] in [["web-1", "web-2"], ["web-2", "web-1"]] {
        let as_config = Host::new(config_host).config("/etc/appsvc/.env", TEXT);
        let mut as_env = Host::new(env_host);
        as_env.0.non_rpm_software = Some(NonRpmSoftwareSection {
            env_files: vec![ConfigFileEntry {
                path: "etc/appsvc/.env".into(),
                content: TEXT.into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let hosts = [as_config, as_env].map(|Host(mut raw)| {
            raw.sensitive_snapshot = true;
            raw.redaction_state = Some(RedactionState::Raw);
            raw.secrets_in_place = secrets_in_place(&raw);
            Host(raw)
        });
        let snap = fleet(hosts.into());
        let rows: Vec<_> = snap
            .secrets_in_place
            .iter()
            .map(|row| (row.path.as_str(), row.line, row.pattern.as_str()))
            .collect();
        assert_eq!(rows, [("/etc/appsvc/.env", Some(1), "password")]);
    }
}

/// `appsvc` at 1001 on web-1 and web-2 and at 2001 on db-3, owning a
/// carried config file and its data directory under /var.
fn account_fleet() -> InspectionSnapshot {
    let host = |label: &str, id: u32| {
        Host::new(label)
            .config(APP, "x\n")
            .file(APP, rec(("appsvc", id), ("appsvc", id), 0o640))
            .account("appsvc", id)
            .dir(DATA, rec(("appsvc", id), ("appsvc", id), 0o750))
    };
    fleet(vec![
        host("web-1", 1001),
        host("web-2", 1001),
        host("db-3", 2001),
    ])
}

fn audit_of(snap: &InspectionSnapshot) -> String {
    render_audit(snap, &VerifiedUploads::new())
}

/// The lines of the audit report section headed `heading`, up to the next
/// heading of the same level or above.
fn audit_section<'a>(audit: &'a str, heading: &str) -> Vec<&'a str> {
    let level = heading.chars().take_while(|c| *c == '#').count();
    let mut lines = audit.lines().skip_while(|l| *l != heading);
    let Some(_) = lines.next() else {
        return Vec::new();
    };
    lines
        .take_while(|l| {
            let hashes = l.chars().take_while(|c| *c == '#').count();
            !(hashes > 0 && hashes <= level && l.chars().nth(hashes) == Some(' '))
        })
        .collect()
}

/// § 10 "Ownership": the audit report lists every row with
/// `ownership_differs` or `narrower_mode_elsewhere`, under "Advisories"
/// with each advisory's catalog label.
#[test]
fn ownership_advisories_in_audit_report() {
    let snap = fleet(vec![
        Host::new("web-1")
            .config(APP, "x\n")
            .file(APP, rec(("app", 1000), ("app", 1000), 0o644))
            .account("app", 1000),
        Host::new("web-2")
            .config(APP, "x\n")
            .file(APP, rec(("app", 1000), ("app", 1000), 0o644))
            .account("app", 1000),
        Host::new("db-3")
            .config(APP, "x\n")
            .file(APP, rec(("root", 0), ("app", 1000), 0o600))
            .account("app", 1000),
    ]);
    let audit = audit_of(&snap);
    let section = audit_section(&audit, FLEET_SECTION);
    let advisories = audit_section(&section.join("\n"), "### Advisories").join("\n");
    assert!(
        advisories.contains(&format!(
            "- ℹ **Ownership differs:** `{APP}`. The hosts with the selected version disagree \
             on owner and group: `app`:`app` (`web-1` and `web-2`) and `root`:`app` (`db-3`)."
        )),
        "the ownership_differs line:\n{audit}"
    );
    assert!(
        advisories.contains(&format!(
            "- ℹ **Narrower mode elsewhere:** `{APP}`. Hosts outside the selected owner and \
             group had a narrower mode: `0600` (`db-3`)."
        )),
        "the narrower_mode_elsewhere line:\n{audit}"
    );

    // A fleet whose hosts agree lists no fleet ownership section.
    let agreeing = fleet(vec![
        Host::new("web-1")
            .config(APP, "x\n")
            .file(APP, rec(("app", 1000), ("app", 1000), 0o644))
            .account("app", 1000),
        Host::new("web-2")
            .config(APP, "x\n")
            .file(APP, rec(("app", 1000), ("app", 1000), 0o644))
            .account("app", 1000),
    ]);
    assert!(
        !audit_of(&agreeing).contains(FLEET_SECTION),
        "nothing to list"
    );
}

/// § 10 "Accounts whose ids differ" (decision 19): the account, its pinned
/// id, each other id with its hosts and the directories recorded as its,
/// with what that means on a host that keeps its own state, in the audit
/// report, as a comment beside the line that pins the id, and as one
/// warning line. No unit and no shell snippet.
#[test]
fn account_listing_on_every_surface() {
    let snap = account_fleet();

    // The audit report.
    let audit = audit_of(&snap);
    let section = audit_section(&audit, FLEET_SECTION).join("\n");
    let accounts = audit_section(&section, "### Accounts Whose Ids Differ");
    let user = accounts
        .iter()
        .find(|l| l.starts_with("- The user `appsvc` has different ids"))
        .unwrap_or_else(|| panic!("the user's line:\n{audit}"));
    for part in [
        "Where the image creates it, it gets id 1001: the image creates its accounts before \
         any package, those with a fixed id first.",
        PINNED_AT_PROVISIONING,
        "Hosts also hold it at 2001 (`db-3`).",
        "Directories recorded as its: `/var/lib/appsvc`.",
    ]
    .into_iter()
    .chain(CONSEQUENCE)
    {
        assert!(user.contains(part), "{part:?} in {user}");
    }
    assert!(
        accounts
            .iter()
            .any(|l| l.starts_with("- The group `appsvc` has different ids")),
        "the group's line:\n{audit}"
    );

    // The Containerfile: a comment beside the call that applies the
    // file pinning the id, ahead of that RUN.
    assert!(
        declarations(&snap)
            .contains(&"u appsvc 1001:appsvc \"appsvc\" /var/lib/appsvc".to_string()),
        "{:?}",
        declarations(&snap)
    );
    let containerfile = render_containerfile(&snap, None, None);
    let lines: Vec<&str> = containerfile.lines().collect();
    let run = lines
        .iter()
        .position(|l| l.starts_with("RUN systemd-sysusers ") && l.contains("/01-appsvc.conf"))
        .unwrap_or_else(|| panic!("the call applying the pinning line:\n{containerfile}"));
    let comment = lines[..run]
        .iter()
        .rev()
        .take_while(|l| l.starts_with('#'))
        .find(|l| l.starts_with("# The user appsvc has different ids"))
        .unwrap_or_else(|| panic!("the comment beside the pinning line:\n{containerfile}"));
    for part in [
        "Where the image creates it, it gets id 1001: the image creates its accounts before \
         any package, those with a fixed id first.",
        PINNED_AT_PROVISIONING,
        "Hosts also hold it at 2001 (db-3).",
        "Directories recorded as its: /var/lib/appsvc.",
    ]
    .into_iter()
    .chain(CONSEQUENCE)
    {
        assert!(comment.contains(part), "{part:?} in {comment}");
    }

    // The warning line the aggregate command prints and the export sends.
    let warnings = export_warnings(&snap);
    let user_lines: Vec<String> = warnings
        .iter()
        .filter(|w| {
            w.text()
                .expect("a text entry")
                .starts_with("The user appsvc has different ids")
        })
        .map(|w| w.to_string())
        .collect();
    assert_eq!(user_lines.len(), 1, "one line for the user: {warnings:?}");
    assert!(user_lines[0].starts_with("Notice: The user appsvc"));
    for part in CONSEQUENCE {
        assert!(
            user_lines[0].contains(part),
            "{part:?} in {}",
            user_lines[0]
        );
    }

    // No unit and no shell snippet, on any of the three.
    let all_text = [
        accounts.join("\n"),
        comment.to_string(),
        user_lines.join("\n"),
    ]
    .join("\n");
    for snippet in ["chown", "[Unit]", "ExecStart", "systemctl", "Z /", "find "] {
        assert!(!all_text.contains(snippet), "{snippet:?} in:\n{all_text}");
    }
}

/// Every account gets its warning line, however many there are: the
/// list the aggregate command prints and the export sends is complete.
/// Only the response header bounds its size, where refine serializes it
/// (`warnings_header_value` in the web crate). The audit report lists
/// every one too.
#[test]
fn account_warnings_name_every_account() {
    let names = ["svc-a", "svc-b", "svc-c", "svc-d", "svc-e"];
    let host = |label: &str, base: u32| {
        let mut host = Host::new(label);
        for (i, n) in names.iter().enumerate() {
            let id = base + i as u32;
            let path = format!("/etc/{n}.conf");
            host = host
                .config(&path, "x\n")
                .file(&path, rec((n, id), (n, id), 0o640))
                .account(n, id);
        }
        host
    };
    let snap = fleet(vec![host("web-1", 1001), host("web-2", 2001)]);
    let warnings = export_warnings(&snap);
    let accounts: Vec<&str> = warnings
        .iter()
        .map(|w| w.text().expect("a text entry"))
        .filter(|t| t.contains("has different ids"))
        .collect();
    assert_eq!(accounts.len(), names.len() * 2, "{warnings:?}");
    for n in names {
        for namespace in ["user", "group"] {
            let lead = format!("The {namespace} {n} has different ids");
            assert_eq!(
                accounts.iter().filter(|t| t.starts_with(&lead)).count(),
                1,
                "{lead}: {warnings:?}"
            );
        }
    }
    assert!(
        warnings
            .iter()
            .all(|w| !w.text().expect("a text entry").contains(" more accounts")),
        "no line stands in for others: {warnings:?}"
    );
    let audit = audit_of(&snap);
    let section = audit_section(&audit, FLEET_SECTION).join("\n");
    assert_eq!(
        audit_section(&section, "### Accounts Whose Ids Differ")
            .iter()
            .filter(|l| l.starts_with("- "))
            .count(),
        names.len() * 2,
        "every user and group:\n{audit}"
    );
}

/// § 10 "Host changes not carried": one warning line with the count by
/// reason and the first few paths; the audit report lists every row with
/// its hosts.
#[test]
fn host_changes_not_carried_warning() {
    let snap = fleet(vec![
        Host::new("web-1")
            .config("/etc/only-web-1.conf", "hardened\n")
            .config("/etc/differs.conf", "x\n"),
        Host::new("web-2").config("/etc/differs.conf", "x\n"),
        Host::new("db-3").config("/etc/differs.conf", "hardened\n"),
    ]);
    let warnings = export_warnings(&snap);
    let line = warnings
        .iter()
        .find(|w| {
            w.text()
                .expect("a text entry")
                .starts_with("The image leaves out content some hosts changed.")
        })
        .unwrap_or_else(|| panic!("the host changes line: {warnings:?}"));
    assert_eq!(line.kind(), ExportWarningKind::Notice);
    assert_eq!(
        line.text().expect("a text entry"),
        "The image leaves out content some hosts changed. Rows by reason: content differs per \
         host, 0; not on every host, 1; not included on every host, 0; another version selected, \
         1. Among them: /etc/differs.conf and /etc/only-web-1.conf. inspectah cannot tell which \
         copy is stricter, so check that no host's hardened copy is left out. audit-report.md \
         lists each one with its hosts."
    );

    let audit = audit_of(&snap);
    let rows = audit_section(&audit, "## Host Changes Not Carried");
    for row in [
        "| `/etc/differs.conf` | Another version selected | `db-3` |",
        "| `/etc/only-web-1.conf` | Not on every host | `web-1` |",
    ] {
        assert!(rows.contains(&row), "{row} in:\n{audit}");
    }

    // A fleet whose hosts agree drops nothing and says nothing.
    let agreeing = fleet(vec![
        Host::new("web-1").config("/etc/same.conf", "x\n"),
        Host::new("web-2").config("/etc/same.conf", "x\n"),
    ]);
    assert!(export_warnings(&agreeing).is_empty());
    assert!(!audit_of(&agreeing).contains("## Host Changes Not Carried"));
}

/// A local user whose hosts disagree on its shell and its sudo flag gets
/// the conservative values and one warning line per field, which the
/// audit report lists under its own heading; the kickstart writes the
/// conservative shell. A fleet whose hosts agree says nothing of it.
#[test]
fn user_fields_that_differ_are_noticed_on_every_surface() {
    let host = |label: &str| Host::new(label).local_user_ids("appsvc", 1001, 1001);
    let snap = fleet(vec![
        host("web-1").user_field("appsvc", "has_sudo", serde_json::json!(true)),
        host("web-2").user_field("appsvc", "shell", serde_json::json!("/bin/bash")),
    ]);
    let shell = "The user appsvc differs across hosts in its login shell: the export gives \
         it /usr/sbin/nologin. inspectah cannot tell which host is right, so it takes the value \
         that grants least. If the image needs another value, set it in the exported files.";
    let sudo = "The user appsvc differs across hosts in whether a sudoers rule names it: the \
         reports list it without sudo, which changes no sudoers file. inspectah cannot tell \
         which host is right, so it takes the value that grants least. If the image needs \
         another value, set it in the exported files.";
    let warnings: Vec<String> = export_warnings(&snap)
        .iter()
        .map(|w| w.text().expect("a text entry").to_owned())
        .collect();
    assert_eq!(warnings, [shell, sudo]);

    let audit = audit_of(&snap);
    let fleet_section = audit_section(&audit, FLEET_SECTION).join("\n");
    let listed = audit_section(&fleet_section, "### Users Whose Settings Differ");
    assert!(
        listed.contains(
            &"- The user `appsvc` differs across hosts in its login shell: the export gives it \
              /usr/sbin/nologin. inspectah cannot tell which host is right, so it takes the \
              value that grants least. If the image needs another value, set it in the \
              exported files."
        ),
        "{audit}"
    );
    assert!(
        render_kickstart(&snap).contains("--shell=/usr/sbin/nologin"),
        "{}",
        render_kickstart(&snap)
    );

    let agreeing = fleet(vec![host("web-1"), host("web-2")]);
    assert!(export_warnings(&agreeing).is_empty());
    assert!(!audit_of(&agreeing).contains("### Users Whose Settings Differ"));
}

/// Made-up crypt hashes and SSH keys for the disputed credentials tests.
const HASH_A: &str = "$6$webone$madeupmadeupmadeupmadeup";
const HASH_B: &str = "$6$webtwo$madeupmadeupmadeupmadeup";
const KEY_A: &str = "ssh-ed25519 AAAAC3NzaMadeUpKeyWebOne appsvc@web-1";
const KEY_B: &str = "ssh-ed25519 AAAAC3NzaMadeUpKeyWebTwo appsvc@web-2";

/// `host`'s local account `appsvc` at 1001 with the shell `shell` and
/// the home `home`. `credentials`, when given, is the hash and key the
/// scan kept with `--preserve`; without it the scan kept neither and
/// recorded only that the user has a hash and one key.
fn credentialed_host(
    label: &str,
    shell: &str,
    home: &str,
    credentials: Option<(&str, &str)>,
) -> Host {
    let mut host = local_account_host(Host::new(label), "appsvc", 1001)
        .user_field("appsvc", "shell", serde_json::json!(shell))
        .user_field("appsvc", "home", serde_json::json!(home))
        .user_field("appsvc", "password_status", serde_json::json!("hash"))
        .user_field("appsvc", "ssh_key_count", serde_json::json!(1));
    if let Some((hash, key)) = credentials {
        host.0.preserved_credentials = true;
        host = host
            .user_field("appsvc", "password_choice", serde_json::json!("preserve"))
            .user_field("appsvc", "password_hash", serde_json::json!(hash))
            .user_field("appsvc", "ssh_keys", serde_json::json!([key]));
    }
    host
}

/// The staged `inspectah-users.conf` of `snap`, empty when none is staged.
fn users_tmpfiles_of(snap: &InspectionSnapshot) -> String {
    let dir = tempfile::tempdir().expect("a temp dir");
    inspectah_pipeline::render::users::write_users_tmpfiles(
        snap,
        &VerifiedUploads::new(),
        dir.path(),
    )
    .expect("the tmpfiles file writes");
    std::fs::read_to_string(
        dir.path()
            .join("config/usr/lib/tmpfiles.d/inspectah-users.conf"),
    )
    .unwrap_or_default()
}

/// Every export writer's output for `snap` under both deliveries: the
/// kickstart, the blueprint, the Containerfile, the staged
/// `inspectah-users.conf` that writes `authorized_keys`, the audit
/// report and the warning lines, each with its name.
fn every_writer(snap: &InspectionSnapshot) -> Vec<(String, String)> {
    let mut outputs = Vec::new();
    for delivery in [LocalUserDelivery::Provisioning, LocalUserDelivery::Image] {
        let snap = delivered(snap.clone(), delivery);
        let warnings: Vec<String> = export_warnings(&snap)
            .iter()
            .filter_map(|w| w.text().map(str::to_owned))
            .collect();
        for (writer, text) in [
            ("kickstart", render_kickstart(&snap)),
            ("blueprint", render_blueprint_toml(&snap)),
            ("Containerfile", render_containerfile(&snap, None, None)),
            ("inspectah-users.conf", users_tmpfiles_of(&snap)),
            ("audit report", audit_of(&snap)),
            ("warning lines", warnings.join("\n")),
        ] {
            outputs.push((format!("{delivery:?} {writer}"), text));
        }
    }
    outputs
}

/// A local user whose hosts kept different hashes and keys, and also
/// disagree on its shell and its home: neither host's hash or key
/// reaches any export writer, each disputed field has its warning line,
/// and the user gets the fallback shell and home. Under Image delivery
/// the fallback home has its tmpfiles line and no `.ssh` lines.
#[test]
fn disputed_credentials_reach_no_export_writer() {
    // The control: credentials both hosts kept alike reach the writers,
    // the key through the tmpfiles file when the home is under /home.
    let agreeing = fleet(vec![
        credentialed_host("web-1", "/bin/bash", "/home/appsvc", Some((HASH_A, KEY_A))),
        credentialed_host("web-2", "/bin/bash", "/home/appsvc", Some((HASH_A, KEY_A))),
    ]);
    let kickstart = render_kickstart(&delivered(
        agreeing.clone(),
        LocalUserDelivery::Provisioning,
    ));
    assert!(
        kickstart.contains(HASH_A) && kickstart.contains(KEY_A),
        "{kickstart}"
    );
    let tmpfiles = users_tmpfiles_of(&delivered(agreeing, LocalUserDelivery::Image));
    assert!(tmpfiles.contains(KEY_A), "{tmpfiles}");

    let snap = fleet(vec![
        credentialed_host("web-1", "/bin/bash", "/srv/appsvc", Some((HASH_A, KEY_A))),
        credentialed_host("web-2", "/bin/zsh", "/opt/appsvc", Some((HASH_B, KEY_B))),
    ]);
    for (writer, text) in every_writer(&snap) {
        for secret in [HASH_A, HASH_B, KEY_A, KEY_B] {
            assert!(!text.contains(secret), "{secret} in the {writer}:\n{text}");
        }
    }

    let warnings: Vec<String> = export_warnings(&snap)
        .iter()
        .filter_map(|w| w.text().map(str::to_owned))
        .collect();
    for field in [
        "in its password:",
        "in its login shell:",
        "in its home directory:",
        "in its SSH authorized keys:",
    ] {
        assert!(
            warnings
                .iter()
                .any(|w| w.starts_with("The user appsvc differs across hosts") && w.contains(field)),
            "{field} {warnings:?}"
        );
    }

    let kickstart = render_kickstart(&delivered(snap.clone(), LocalUserDelivery::Provisioning));
    assert!(
        kickstart.contains("--shell=/usr/sbin/nologin --homedir=/home/appsvc"),
        "{kickstart}"
    );
    assert!(!kickstart.contains("--password="), "{kickstart}");
    assert!(!kickstart.contains("sshkey"), "{kickstart}");

    let image = delivered(snap, LocalUserDelivery::Image);
    let containerfile = render_containerfile(&image, None, None);
    assert!(
        containerfile.contains("-s '/usr/sbin/nologin' -d '/home/appsvc' appsvc"),
        "{containerfile}"
    );
    assert!(!containerfile.contains("chpasswd"), "{containerfile}");
    assert_eq!(
        users_tmpfiles_of(&image),
        "d /var/home/appsvc 0700 appsvc appsvc -\n",
        "the fallback home's line, and no .ssh or authorized_keys line"
    );
}

/// A local user one host kept credentials for and the other did not:
/// the kept hash and key reach no export writer, in either host order,
/// and the password and keys warning lines say the hosts disagreed.
#[test]
fn credentials_one_host_kept_reach_no_export_writer() {
    let kept = || {
        credentialed_host(
            "web-1",
            "/sbin/nologin",
            "/var/lib/appsvc",
            Some((HASH_A, KEY_A)),
        )
    };
    let not_kept = || credentialed_host("web-2", "/sbin/nologin", "/var/lib/appsvc", None);
    // The merge sorts hosts by name, and the first one used to decide the
    // merged entry: web-1 sorts before web-2, web-0 before web-1.
    let first_kept = fleet(vec![kept(), not_kept()]);
    let first_not_kept = fleet(vec![
        credentialed_host("web-0", "/sbin/nologin", "/var/lib/appsvc", None),
        kept(),
    ]);

    for (order, snap) in [("kept first", first_kept), ("kept second", first_not_kept)] {
        for (writer, text) in every_writer(&snap) {
            for secret in [HASH_A, KEY_A] {
                assert!(
                    !text.contains(secret),
                    "{order}: {secret} in the {writer}:\n{text}"
                );
            }
        }
        let warnings: Vec<String> = export_warnings(&snap)
            .iter()
            .filter_map(|w| w.text().map(str::to_owned))
            .collect();
        for field in ["in its password:", "in its SSH authorized keys:"] {
            assert!(
                warnings.iter().any(|w| w.contains(field)),
                "{order}: {field} {warnings:?}"
            );
        }
        assert!(
            !warnings
                .iter()
                .any(|w| w.contains("in its login shell:") || w.contains("in its home directory:")),
            "{order}: the hosts agree on shell and home: {warnings:?}"
        );
    }
}

/// Every host value a warning line holds is bounded and printable, since
/// the line rides in the `x-export-warnings` header.
#[test]
fn fleet_warning_values_are_header_safe() {
    let long = format!("/etc/{}\u{7f}é.conf", "a".repeat(300));
    let snap = fleet(vec![
        Host::new("web-1").config(&long, "x\n"),
        Host::new("web-2"),
    ]);
    let warnings = export_warnings(&snap);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let text = warnings[0].text().expect("a text entry");
    assert!(text.bytes().all(|b| (0x20..0x7f).contains(&b)), "{text}");
    assert!(text.len() < 600, "{} bytes: {text}", text.len());
}

/// The HTML report's fleet advisories: the part of the page from the
/// fleet advisory list on. Empty when the page has none.
fn html_fleet_advisories(html: &str) -> &str {
    html.find("class=\"fleet-advisories\"")
        .map_or("", |start| &html[start..])
}

/// The audit report's fleet `### Advisories` list.
fn audit_fleet_advisories(audit: &str) -> String {
    let section = audit_section(audit, FLEET_SECTION).join("\n");
    audit_section(&section, "### Advisories").join("\n")
}

/// § 10 "Advisories": both reports list each fleet item's computed
/// advisories, `tied_winner`, `minority_winner`, `payload_differs` and
/// `content_not_read`, under "Advisories" with the catalog label, computed
/// from the stored facts (§ 3.4 rule 2).
#[test]
fn item_advisories_in_both_reports() {
    let snap = fleet(vec![
        Host::new("web-1")
            .config("/etc/three.conf", "a\n")
            .config("/etc/unread.conf", "x\n")
            .tuned("app-a"),
        Host::new("web-2")
            .config("/etc/three.conf", "b\n")
            .config("/etc/unread.conf", "x\n")
            .tuned("app-a"),
        Host::new("db-3")
            .config("/etc/three.conf", "c\n")
            .unread_config("/etc/unread.conf")
            .tuned("app-b"),
    ]);
    let audit = audit_of(&snap);
    let advisories = audit_fleet_advisories(&audit);
    for line in [
        "- ℹ **Tied winner:** `/etc/three.conf`. The version on ",
        "- ℹ **Minority winner:** `/etc/three.conf`. The selected version is on 1 of 3 hosts, \
         fewer than half.",
        "- ℹ **Content not read:** `/etc/unread.conf`. 1 host has this item, but its copy could \
         not be read.",
        "- ℹ **Payload differs:** `app-a`. 2 of 3 hosts have the carried payload.",
    ] {
        assert!(advisories.contains(line), "{line:?} in:\n{audit}");
    }

    let html = render_report(&snap, &RenderContext { target: None });
    let listed = html_fleet_advisories(&html);
    for text in [
        "Tied winner",
        "Minority winner",
        "The selected version is on 1 of 3 hosts, fewer than half.",
        "Content not read",
        "1 host has this item, but its copy could not be read.",
        "Payload differs",
        "2 of 3 hosts have the carried payload.",
        "/etc/three.conf",
        "/etc/unread.conf",
        "app-a",
    ] {
        assert!(
            listed.contains(text),
            "{text:?} in the HTML fleet advisories"
        );
    }

    // A fleet whose hosts agree lists none in either report.
    let agreeing = fleet(vec![
        Host::new("web-1").config("/etc/same.conf", "x\n"),
        Host::new("web-2").config("/etc/same.conf", "x\n"),
    ]);
    assert!(!audit_of(&agreeing).contains(FLEET_SECTION));
    let html = render_report(&agreeing, &RenderContext { target: None });
    assert_eq!(html_fleet_advisories(&html), "");
}

/// § 10 "Advisories": both reports list the ownership and account
/// advisories, `account_id_varies`, `account_not_pinned` and
/// `account_source_differs` among them, each with its catalog label.
#[test]
fn ownership_and_account_advisories_in_both_reports() {
    let host = |label: &str, id: u32| {
        Host::new(label)
            .config(APP, "x\n")
            .file(APP, rec(("appsvc", id), ("appsvc", id), 0o640))
            .account("appsvc", id)
            .dir(DATA, rec(("appsvc", id), ("appsvc", id), 0o750))
    };
    let snap = fleet(vec![
        // `svc-a` and `svc-b` both want 3001; `svc-a` is pinned first and
        // `svc-b` has no id left (§ 6.10 rule 4).
        host("web-1", 1001)
            .account("svc-a", 3001)
            .account("mixed", 4001),
        host("web-2", 1001)
            .account("svc-b", 3001)
            .directory_account("mixed", 4001),
        host("db-3", 2001).file(APP, rec(("root", 0), ("appsvc", 2001), 0o600)),
    ]);
    let audit = audit_of(&snap);
    let advisories = audit_fleet_advisories(&audit);
    for line in [
        "- ℹ **Account id varies:** user `appsvc`. `appsvc` has different ids on different \
         hosts: 1001 (`web-1` and `web-2`) and 2001 (`db-3`). It is pinned to id 1001.",
        "- ℹ **Account id varies:** group `appsvc`.",
        "- ℹ **Account not pinned:** user `svc-b`. No id was left to pin `svc-b` to. Its ids on \
         the hosts: 3001 (`web-2`).",
        "- ℹ **Account source differs:** user `mixed`.",
        "- ℹ **Ownership differs:** `/etc/appsvc/app.conf`.",
    ] {
        assert!(advisories.contains(line), "{line:?} in:\n{audit}");
    }

    let html = render_report(&snap, &RenderContext { target: None });
    let listed = html_fleet_advisories(&html);
    for text in [
        "Account id varies",
        "user appsvc",
        "group appsvc",
        "Account not pinned",
        "user svc-b",
        "Account source differs",
        "user mixed",
        "Ownership differs",
        APP,
    ] {
        assert!(
            listed.contains(text),
            "{text:?} in the HTML fleet advisories"
        );
    }
}

/// A directory account's listing (decision 16, Tasks 22 and 23): the
/// image never creates it, so the text says how its files are owned
/// instead, by number when pinned and by root when not, and says nothing
/// about sysusers, which declares no directory account.
#[test]
fn directory_account_listing_says_the_image_does_not_create_it() {
    let pinned = fleet(vec![
        Host::new("web-1")
            .dir(
                "/var/lib/dirsvc",
                rec(("dirsvc", 5001), ("dirsvc", 5001), 0o750),
            )
            .directory_account("dirsvc", 5001),
        Host::new("web-2")
            .dir(
                "/var/lib/dirsvc",
                rec(("dirsvc", 5001), ("dirsvc", 5001), 0o750),
            )
            .directory_account("dirsvc", 5001),
        Host::new("db-3")
            .dir(
                "/var/lib/dirsvc",
                rec(("dirsvc", 5002), ("dirsvc", 5002), 0o750),
            )
            .directory_account("dirsvc", 5002),
    ]);
    // `aaa` and `zzz` both want 5001; `aaa` is pinned first, and the
    // directory account `zzz` has no id left.
    let unpinned = fleet(vec![
        Host::new("web-1").account("aaa", 5001),
        Host::new("web-2").directory_account("zzz", 5001),
    ]);
    let cases = [
        (
            &pinned,
            "dirsvc",
            "The directory user dirsvc has different ids on different hosts. The image does not \
             create it: the files the image carries for it are owned by the number 5001. Hosts \
             also hold it at 5002 (db-3). Directories recorded as its: /var/lib/dirsvc.",
            TMPFILES_PINNED,
        ),
        (
            &unpinned,
            "zzz",
            "No id was left to pin the directory user zzz to, so the image does not create it \
             and the files the image carries for it are owned by root. The hosts hold it at \
             5001 (web-2).",
            "A tmpfiles.d line of type d re-owns only the directory it names, not the files \
             inside it, so the build repairs nothing already on disk.",
        ),
    ];
    for (snap, account, lead, tail) in cases {
        let warnings = export_warnings(snap);
        let line = warnings
            .iter()
            .map(|w| w.text().expect("a text entry"))
            .find(|t| t.contains(&format!("directory user {account} ")))
            .unwrap_or_else(|| panic!("{account}'s line: {warnings:?}"));
        assert!(line.starts_with(lead), "{lead:?}\nin {line}");
        assert!(line.ends_with(tail), "{tail:?}\nin {line}");
        for wrong in [
            "The image creates",
            "an id the build picks",
            "systemd-sysusers",
        ] {
            assert!(!line.contains(wrong), "{wrong:?} in {line}");
        }
        let audit = audit_of(snap);
        assert!(
            audit.contains(&format!("- The directory user `{account}`"))
                || audit.contains(&format!(
                    "- No id was left to pin the directory user `{account}`"
                )),
            "{account} in the audit report:\n{audit}"
        );
    }
}

/// A host whose local account `n` (user and same-named group) is at `id`,
/// owning a carried file, its directory and a `/var` directory.
fn local_account_host(host: Host, n: &str, id: u32) -> Host {
    local_account_host_ids(host, n, id, id)
}

/// [`local_account_host`] with the user at `uid` and its group at `gid`.
fn local_account_host_ids(host: Host, n: &str, uid: u32, gid: u32) -> Host {
    let path = format!("/etc/{n}/app.conf");
    host.config(&path, "x\n")
        .file(&path, rec((n, uid), (n, gid), 0o640))
        .dir(&format!("/etc/{n}"), rec((n, uid), (n, gid), 0o750))
        .account_ids(n, uid, gid)
        .local_user_ids(n, uid, gid)
}

/// `fleet`, its local users delivered by `delivery`.
fn delivered(mut snap: InspectionSnapshot, delivery: LocalUserDelivery) -> InspectionSnapshot {
    snap.users_groups
        .as_mut()
        .expect("the users section")
        .local_user_delivery = delivery;
    snap
}

/// `snap` with every config file included, as an operator includes a
/// file not every host has, so its ownership is planned.
fn every_config_included(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    for file in &mut snap.config.as_mut().expect("config").files {
        file.disposition = Disposition::Decided {
            include: true,
            reason: None,
            edited: true,
        };
    }
    snap
}

/// The index of the first line holding every one of `parts`.
fn line_with(lines: &[&str], parts: &[&str]) -> Option<usize> {
    lines
        .iter()
        .position(|l| parts.iter().all(|p| l.contains(p)))
}

/// Whether a comment starting `lead` sits in the comment lines right
/// above line `at`.
fn comment_above(lines: &[&str], at: usize, lead: &str) -> bool {
    lines[..at]
        .iter()
        .rev()
        .take_while(|l| l.starts_with('#'))
        .any(|l| l.starts_with(lead))
}

/// § 6.10: every path that creates an account honors the pinned id, also
/// when the first host by name (whose entry the users section keeps)
/// holds a minority id. `db-3` sorts first and holds 2001; `web-1` and
/// `web-2` hold 1001, the pinned id. The listing, the users block, the
/// kickstart, the blueprint and the numeric ownership all say 1001.
#[test]
fn account_creation_honors_the_pinned_id_with_a_minority_first_host() {
    let fleet_of = || {
        fleet(vec![
            local_account_host(Host::new("db-3"), "appsvc", 2001),
            local_account_host(Host::new("web-1"), "appsvc", 1001),
            local_account_host(Host::new("web-2"), "appsvc", 1001),
        ])
    };

    // The listing names the pinned id.
    let image = delivered(fleet_of(), LocalUserDelivery::Image);
    let listing = export_warnings(&image)
        .into_iter()
        .map(|w| w.text().expect("a text entry").to_string())
        .find(|t| t.starts_with("The user appsvc has different ids"))
        .expect("the user's line");
    assert!(listing.contains("it gets id 1001"), "{listing}");
    assert!(
        listing.contains("Hosts also hold it at 2001 (db-3)"),
        "{listing}"
    );

    // Image delivery: the users block creates both at 1001, with the
    // comment above each. The accounts phase runs before any directory
    // command, so the carried directory is made by name.
    let containerfile = render_containerfile(&image, None, None);
    let lines: Vec<&str> = containerfile.lines().collect();
    let useradd = line_with(&lines, &["RUN useradd -M -u 1001 -g appsvc", " appsvc"])
        .unwrap_or_else(|| panic!("useradd at 1001:\n{containerfile}"));
    assert!(comment_above(
        &lines,
        useradd,
        "# The user appsvc has different ids"
    ));
    let group = line_with(&lines, &["groupadd -g 1001 appsvc"])
        .unwrap_or_else(|| panic!("groupadd at 1001:\n{containerfile}"));
    assert!(comment_above(
        &lines,
        group,
        "# The group appsvc has different ids"
    ));
    assert!(
        line_with(&lines, &["install -d -o appsvc -g appsvc", "/etc/appsvc"]).is_some(),
        "the directory made by name:\n{containerfile}"
    );
    for wrong in ["-u 2001", "-g 2001", "2001:"] {
        assert!(
            !lines
                .iter()
                .any(|l| !l.starts_with('#') && l.contains(wrong)),
            "{wrong:?} in:\n{containerfile}"
        );
    }

    // Provisioning: the kickstart and the blueprint create it at 1001, and
    // the carried files are owned by that number.
    let provisioning = delivered(fleet_of(), LocalUserDelivery::Provisioning);
    let kickstart = render_kickstart(&provisioning);
    assert!(
        kickstart.contains("user --name=appsvc --uid=1001 --gid=1001"),
        "{kickstart}"
    );
    let blueprint = render_blueprint_toml(&provisioning);
    assert!(blueprint.contains("uid = 1001"), "{blueprint}");
    assert!(blueprint.contains("gid = 1001"), "{blueprint}");
    assert!(!blueprint.contains("2001"), "{blueprint}");
    let containerfile = render_containerfile(&provisioning, None, None);
    assert!(
        containerfile
            .lines()
            .any(|l| l.contains("1001:1001") && l.contains("/etc/appsvc/app.conf")),
        "the file owned by 1001:1001:\n{containerfile}"
    );
    assert!(
        !containerfile
            .lines()
            .any(|l| !l.starts_with('#') && l.contains("2001")),
        "{containerfile}"
    );
}

/// § 6.10 rule 4: an account with no id left is created with no fixed id
/// on every path, after the accounts with one, so automatic allocation
/// cannot take a pinned id first. `svc-b` holds 3001 on two hosts and is
/// pinned; `svc-a` holds it on one and has no id left, and sorts first.
/// Each file is on only some hosts, so the operator includes them.
#[test]
fn an_account_with_no_id_left_gets_no_fixed_id() {
    let fleet_of = || {
        every_config_included(fleet(vec![
            local_account_host(Host::new("web-1"), "svc-a", 3001),
            local_account_host(Host::new("web-2"), "svc-b", 3001),
            local_account_host(Host::new("web-3"), "svc-b", 3001),
        ]))
    };

    let image = delivered(fleet_of(), LocalUserDelivery::Image);
    let listing = export_warnings(&image)
        .into_iter()
        .map(|w| w.text().expect("a text entry").to_string())
        .find(|t| t.starts_with("No id was left to pin the user svc-a"))
        .expect("svc-a's line");
    assert!(!listing.contains("3001;"), "{listing}");

    let containerfile = render_containerfile(&image, None, None);
    let lines: Vec<&str> = containerfile.lines().collect();
    let pinned = line_with(&lines, &["RUN useradd -M -u 3001 -g svc-b", " svc-b"])
        .unwrap_or_else(|| panic!("svc-b at 3001:\n{containerfile}"));
    let unpinned = line_with(&lines, &["RUN useradd -M -g svc-a", " svc-a"])
        .unwrap_or_else(|| panic!("svc-a with no -u:\n{containerfile}"));
    assert!(pinned < unpinned, "the fixed id first:\n{containerfile}");
    assert!(comment_above(
        &lines,
        unpinned,
        "# No id was left to pin the user svc-a"
    ));
    let pinned_group = line_with(&lines, &["groupadd -g 3001 svc-b"])
        .unwrap_or_else(|| panic!("svc-b's group at 3001:\n{containerfile}"));
    let unpinned_group = line_with(&lines, &["groupadd svc-a"])
        .unwrap_or_else(|| panic!("svc-a's group with no -g:\n{containerfile}"));
    assert!(pinned_group < unpinned_group, "{containerfile}");
    assert!(
        !lines.iter().any(|l| !l.starts_with('#')
            && l.contains("svc-a")
            && (l.contains("3001") || l.contains("-g 0") || l.contains("-u 0"))),
        "svc-a at no fixed id:\n{containerfile}"
    );
    // The ownership block names it, once the users block made it.
    for command in [
        "chown svc-a:svc-a /etc/svc-a",
        "chown -h svc-a:svc-a /etc/svc-a/app.conf",
    ] {
        assert!(
            lines
                .iter()
                .any(|l| l.trim_end_matches(" \\").ends_with(command)),
            "{command}:\n{containerfile}"
        );
    }
    // Its directory is never owned by 3001. The accounts phase made
    // svc-a before any directory command runs (decision 58), so the
    // command names it, with no row saying it comes later.
    assert!(
        !lines
            .iter()
            .any(|l| !l.starts_with('#') && l.contains("/etc/svc-a") && l.contains("3001")),
        "{containerfile}"
    );
    assert!(
        containerfile.contains("install -d -o svc-a -g svc-a -m 00750 /etc/svc-a"),
        "{containerfile}"
    );
    let audit = audit_of(&image);
    assert!(!audit.contains("after the directory is made"), "{audit}");

    let provisioning = delivered(fleet_of(), LocalUserDelivery::Provisioning);
    let kickstart = render_kickstart(&provisioning);
    let ks: Vec<&str> = kickstart.lines().collect();
    let pinned = line_with(&ks, &["user --name=svc-b --uid=3001 --gid=3001"])
        .unwrap_or_else(|| panic!("{kickstart}"));
    let unpinned = ks
        .iter()
        .position(|l| l.starts_with("user --name=svc-a"))
        .unwrap_or_else(|| panic!("{kickstart}"));
    assert!(pinned < unpinned, "{kickstart}");
    assert!(
        !ks[unpinned].contains("--uid") && !ks[unpinned].contains("--gid"),
        "{kickstart}"
    );
    let blueprint = render_blueprint_toml(&provisioning);
    let svc_a = blueprint
        .split("[[customizations.user]]")
        .find(|b| b.contains("name = \"svc-a\""))
        .unwrap_or_else(|| panic!("{blueprint}"));
    assert!(
        !svc_a.contains("uid =") && !svc_a.contains("gid ="),
        "{blueprint}"
    );
    // svc-b's files are owned by its number; svc-a's, with no id to own
    // them by, fall back to root and never take 3001.
    let containerfile = render_containerfile(&provisioning, None, None);
    assert!(
        containerfile
            .lines()
            .any(|l| l.contains("3001:3001") && l.contains("/etc/svc-b/app.conf")),
        "{containerfile}"
    );
    // Root after the fallback is what its `COPY` writes: no ownership
    // line names the directory.
    assert!(
        !containerfile.lines().any(|l| !l.starts_with('#')
            && l.contains("chown")
            && l.trim_end_matches(" \\").ends_with(" /etc/svc-a")),
        "{containerfile}"
    );
    assert!(
        !containerfile
            .lines()
            .any(|l| !l.starts_with('#') && l.contains("3001") && l.contains("/etc/svc-a")),
        "{containerfile}"
    );
}

/// The `sysusers/` lines `snap`'s export declares, comments left out.
fn declarations(snap: &InspectionSnapshot) -> Vec<String> {
    let plan = OwnershipPlan::from_snapshot(snap, &VerifiedUploads::default());
    sysusers_files(&plan, SnapshotScope::of(snap))
        .iter()
        .flat_map(|f| f.text.lines())
        .filter(|l| !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// The phase of a fleet's Containerfile that creates every account under
/// image delivery (§ 6.10, decision 58), and the lines that follow it.
const ACCOUNTS_PHASE: &str = "# === Accounts ===";

/// A placeholder account that holds an id, or the cleanup that frees one.
/// No line may hold or delete one: the reservation is gone (decision 58).
const PLACEHOLDER: [&str; 3] = ["inspectah-hold", "groupdel", "userdel"];

/// The line installing the packages, which every account line precedes.
fn packages_line(lines: &[&str]) -> usize {
    lines
        .iter()
        .position(|l| l.starts_with("RUN dnf") && l.contains("install"))
        .unwrap_or_else(|| panic!("the packages line:\n{}", lines.join("\n")))
}

/// No line holds an id with a placeholder or deletes an account.
fn assert_no_placeholder(text: &str) {
    for word in PLACEHOLDER {
        assert!(
            !text.lines().any(|l| l.contains(word)),
            "{word:?} in:\n{text}"
        );
    }
}

/// § 6.10, decision 58: under image delivery a fleet creates every
/// account in one phase before the packages, groups with a fixed gid,
/// then the other groups, then users with a fixed uid, then the other
/// users. `sysx`, a system account owning a carried file, holds 990 on
/// one host; the local `loc` holds 990 on two and is pinned, user and
/// group, so `sysx` has no id left. The pinned `loc` is created at 990
/// before `sysx` is given any id, so `sysx` cannot take it, and no
/// placeholder holds 990.
#[test]
fn image_delivery_creates_every_account_in_one_phase_before_packages() {
    let snap = every_config_included(fleet(vec![
        Host::new("web-1")
            .package("httpd")
            .config("/etc/sysx.conf", "x\n")
            .file("/etc/sysx.conf", rec(("sysx", 990), ("sysx", 990), 0o640))
            .account("sysx", 990),
        local_account_host(Host::new("web-2").package("httpd"), "loc", 990),
        local_account_host(Host::new("web-3").package("httpd"), "loc", 990),
    ]));
    let snap = delivered(snap, LocalUserDelivery::Image);
    let containerfile = render_containerfile(&snap, None, None);
    let lines: Vec<&str> = containerfile.lines().collect();
    let find = |parts: &[&str]| {
        line_with(&lines, parts).unwrap_or_else(|| panic!("{parts:?} in:\n{containerfile}"))
    };
    let phase = find(&[ACCOUNTS_PHASE]);
    let loc_group = find(&["groupadd -g 990 loc"]);
    let sysx_group = find(&["RUN systemd-sysusers ", "/00-sysx.conf"]);
    let loc_user = find(&["RUN useradd -M -u 990 -g loc", " loc"]);
    let sysx_user = find(&["RUN systemd-sysusers ", "/01-sysx.conf"]);
    let packages = packages_line(&lines);
    let order = [phase, loc_group, sysx_group, loc_user, sysx_user, packages];
    assert!(
        order.windows(2).all(|w| w[0] < w[1]),
        "{order:?}: the fixed gid, the other group, the fixed uid, the other \
         user, then the packages:\n{containerfile}"
    );
    let declared = declarations(&snap);
    assert!(
        declared.contains(&"g sysx -".to_string())
            && declared.iter().any(|l| l.starts_with("u sysx -:sysx ")),
        "sysx has no fixed id: {declared:?}"
    );
    // Each account is created once, in the phase: the users section
    // after the packages creates none.
    for parts in [&["groupadd", " loc"][..], &["useradd", " loc"][..]] {
        let count = lines
            .iter()
            .filter(|l| !l.starts_with('#') && parts.iter().all(|p| l.contains(p)))
            .count();
        assert_eq!(count, 1, "{parts:?} once:\n{containerfile}");
    }
    assert_no_placeholder(&containerfile);
}

/// Decision 58 with uid and gid pinned differently. `z` holds uid 1001 on
/// two hosts and is pinned, its group losing gid 2001 to `a`'s (a tie,
/// `a` first by name); `a`'s user has no uid left. So `a` has a fixed gid
/// and no fixed uid, `z` the other way round. In each namespace the
/// fixed id is created before any id is allocated.
#[test]
fn image_delivery_creates_fixed_ids_first_in_each_namespace() {
    let snap = every_config_included(fleet(vec![
        local_account_host_ids(Host::new("web-1").package("httpd"), "a", 1001, 2001),
        local_account_host_ids(Host::new("web-2").package("httpd"), "z", 1001, 2001),
        local_account_host_ids(Host::new("web-3").package("httpd"), "z", 1001, 2001),
        Host::new("web-4").package("httpd").group_only("a", 2001),
    ]));
    let snap = delivered(snap, LocalUserDelivery::Image);
    let containerfile = render_containerfile(&snap, None, None);
    let lines: Vec<&str> = containerfile.lines().collect();
    let find = |parts: &[&str]| {
        line_with(&lines, parts).unwrap_or_else(|| panic!("{parts:?} in:\n{containerfile}"))
    };
    let phase = find(&[ACCOUNTS_PHASE]);
    let group_a = find(&["RUN groupadd -g 2001 a"]);
    let group_z = find(&["groupadd z"]);
    let user_z = find(&["RUN useradd -M -u 1001 -g z", " z"]);
    let user_a = find(&["RUN useradd -M -g a", " a"]);
    let packages = packages_line(&lines);
    let order = [phase, group_a, group_z, user_z, user_a, packages];
    assert!(
        order.windows(2).all(|w| w[0] < w[1]),
        "{order:?}: gid 2001, the allocated gid, uid 1001, the allocated \
         uid, then the packages:\n{containerfile}"
    );
    assert!(!lines[group_z].contains("-g "), "{containerfile}");
    assert!(!lines[user_a].contains("-u "), "{containerfile}");
    assert_no_placeholder(&containerfile);
}

/// Decision 58 under provisioning delivery: the fixed ids are written,
/// with no placeholder, no extra line and no claim that they are held,
/// and the account listing promises no creation order: the installer
/// decides it.
#[test]
fn provisioning_writes_fixed_ids_and_promises_no_order() {
    // Uid and gid pinned differently, as above.
    let snap = every_config_included(fleet(vec![
        local_account_host_ids(Host::new("web-1"), "a", 1001, 2001),
        local_account_host_ids(Host::new("web-2"), "z", 1001, 2001),
        local_account_host_ids(Host::new("web-3"), "z", 1001, 2001),
        Host::new("web-4").group_only("a", 2001),
    ]));
    let snap = delivered(snap, LocalUserDelivery::Provisioning);

    let kickstart = render_kickstart(&snap);
    let ks: Vec<&str> = kickstart.lines().collect();
    let user_z = line_with(&ks, &["user --name=z --uid=1001"])
        .unwrap_or_else(|| panic!("z at uid 1001:\n{kickstart}"));
    let user_a = line_with(&ks, &["user --name=a --gid=2001"])
        .unwrap_or_else(|| panic!("a at gid 2001:\n{kickstart}"));
    assert!(!ks[user_z].contains("--gid"), "{kickstart}");
    assert!(!ks[user_a].contains("--uid"), "{kickstart}");
    assert!(
        !ks.iter().any(|l| l.starts_with("group ")),
        "no group line beyond the users':\n{kickstart}"
    );
    let blueprint = render_blueprint_toml(&snap);
    assert!(
        blueprint.contains("[[customizations.user]]\nname = \"z\"\nuid = 1001\n"),
        "{blueprint}"
    );
    assert!(
        blueprint.contains("[[customizations.user]]\nname = \"a\"\ngid = 2001\n"),
        "{blueprint}"
    );
    assert!(
        !blueprint.contains("[[customizations.group]]"),
        "{blueprint}"
    );
    for text in [&kickstart, &blueprint] {
        assert_no_placeholder(text);
        for claim in ["reserv", "hold", "held"] {
            assert!(!text.contains(claim), "{claim:?} in:\n{text}");
        }
    }

    // The listing: an unpinned account may take another's id at
    // provisioning, where the installer decides the order.
    let listing = |snap: &InspectionSnapshot, lead: &str| {
        export_warnings(snap)
            .into_iter()
            .map(|w| w.text().expect("a text entry").to_string())
            .find(|t| t.starts_with(lead))
            .unwrap_or_else(|| panic!("{lead:?} line"))
    };
    for lead in [
        "No id was left to pin the user a ",
        "No id was left to pin the group z ",
    ] {
        let line = listing(&snap, lead);
        assert!(line.contains(UNPINNED_AT_PROVISIONING), "{line}");
    }
    // A pinned id is written, with no promise that it is free: appsvc is
    // pinned to 1001, which db-3 does not hold.
    let pinned = delivered(
        fleet(vec![
            local_account_host(Host::new("db-3"), "appsvc", 2001),
            local_account_host(Host::new("web-1"), "appsvc", 1001),
            local_account_host(Host::new("web-2"), "appsvc", 1001),
        ]),
        LocalUserDelivery::Provisioning,
    );
    for lead in [
        "The user appsvc has different ids",
        "The group appsvc has different ids",
    ] {
        let line = listing(&pinned, lead);
        assert!(line.contains(PINNED_AT_PROVISIONING), "{line}");
        assert!(
            !line.contains("Where the image or provisioning creates it"),
            "{line}"
        );
    }

    // The System Accounts section, still before the packages under this
    // delivery, declares nothing for `loc`, which the kickstart writes
    // at its pinned id.
    let snap = delivered(
        every_config_included(fleet(vec![
            Host::new("web-1")
                .config("/etc/sysx.conf", "x\n")
                .file("/etc/sysx.conf", rec(("sysx", 990), ("sysx", 990), 0o640))
                .account("sysx", 990),
            local_account_host(Host::new("web-2"), "loc", 990),
            local_account_host(Host::new("web-3"), "loc", 990),
        ])),
        LocalUserDelivery::Provisioning,
    );
    let containerfile = render_containerfile(&snap, None, None);
    assert!(
        containerfile.contains("/00-sysx.conf") && !containerfile.contains(ACCOUNTS_PHASE),
        "{containerfile}"
    );
    let declared = declarations(&snap);
    assert!(
        !declared
            .iter()
            .any(|l| l.split_whitespace().nth(1) == Some("loc")),
        "{declared:?}"
    );
    assert_no_placeholder(&containerfile);
    let kickstart = render_kickstart(&snap);
    assert!(
        kickstart.contains("user --name=loc --uid=990 --gid=990"),
        "{kickstart}"
    );
}

/// Both reports' users tables show the ids the creation lines write: a
/// fleet's selected id, and "not fixed" where none was left, never the
/// first host's recorded id.
#[test]
fn users_tables_show_the_delivered_ids() {
    let minority_first = delivered(
        fleet(vec![
            local_account_host(Host::new("db-3"), "appsvc", 2001),
            local_account_host(Host::new("web-1"), "appsvc", 1001),
            local_account_host(Host::new("web-2"), "appsvc", 1001),
        ]),
        LocalUserDelivery::Image,
    );
    let audit = audit_of(&minority_first);
    assert!(audit.contains("| `appsvc` | 1001 |"), "{audit}");
    let html = render_report(&minority_first, &RenderContext { target: None });
    assert!(
        html.contains("<td>appsvc</td>\n      <td>1001</td>\n      <td>1001</td>"),
        "the HTML users row"
    );

    let exhausted = delivered(
        fleet(vec![
            local_account_host(Host::new("web-1"), "svc-a", 3001),
            local_account_host(Host::new("web-2"), "svc-b", 3001),
            local_account_host(Host::new("web-3"), "svc-b", 3001),
        ]),
        LocalUserDelivery::Image,
    );
    let audit = audit_of(&exhausted);
    assert!(audit.contains("| `svc-a` | not fixed |"), "{audit}");
    assert!(audit.contains("| `svc-b` | 3001 |"), "{audit}");
    let html = render_report(&exhausted, &RenderContext { target: None });
    assert!(
        html.contains("<td>svc-a</td>\n      <td>not fixed</td>\n      <td>not fixed</td>"),
        "the HTML users row"
    );
}

/// The audit report's list of hosts whose packages were compared against
/// a base other than the fleet's (proposal K).
const OTHER_BASE_SECTION: &str = "### Hosts Checked Against Another Base";

/// Spec § 6.4: the fleet takes its base from the newest extraction, `b`,
/// and the audit report, rendered from the merged snapshot as written and
/// read back, names `a`, checked against an older base, and not `b`.
#[test]
fn audit_names_hosts_checked_against_another_base() {
    const TARGET: &str = "registry.redhat.io/rhel10/rhel-bootc:latest";
    let merged = fleet(vec![
        Host::new("a").base(TARGET, "2026-12-01T10:00:00Z", "sha256:old", "10.2"),
        Host::new("b").base(TARGET, "2026-12-05T10:00:00Z", "sha256:new", "10.3"),
    ]);
    let json = crate::own_base::with_own_base(merged.clone())
        .to_validated_json()
        .expect("the fleet writes");
    let merged = InspectionSnapshot::load(&json).expect("the fleet reads back");

    let audit = audit_of(&merged);
    let rows = audit_section(&audit, OTHER_BASE_SECTION).join("\n");
    assert!(
        rows.contains("`a`") && rows.contains("sha256:old") && rows.contains("10.2"),
        "{audit}"
    );
    assert!(!rows.contains("`b`"), "{rows}");
}

/// Spec § 6.4 by case: a host whose base differs from the fleet's only by
/// digest, or only by version, is listed with its own version and digest
/// under a sentence naming the fleet's; a host whose base matches the
/// fleet's, scanned on another day, leaves the section out.
#[test]
fn audit_other_base_by_what_differs() {
    const TARGET: &str = "registry.redhat.io/rhel10/rhel-bootc:latest";
    const OLDER: &str = "2026-12-01T10:00:00Z";
    const NEWER: &str = "2026-12-05T10:00:00Z";
    /// One host pair: each host's base digest and version. `b`'s
    /// extraction is the newer, so `b`'s base is the fleet's.
    struct Case {
        name: &'static str,
        a: (&'static str, &'static str),
        b: (&'static str, &'static str),
        /// The section's text, or `None` when it is left out.
        expected: Option<&'static str>,
    }
    let cases = [
        Case {
            name: "digest only",
            a: ("sha256:old", "10.2"),
            b: ("sha256:new", "10.2"),
            expected: Some(
                "The fleet's base is version `10.2` at `sha256:new`, from the newest extraction. \
                 These hosts were scanned against a different base:\n\n\
                 | Host | Base version | Base digest |\n\
                 |------|--------------|-------------|\n\
                 | `a` | `10.2` | `sha256:old` |",
            ),
        },
        Case {
            name: "version only",
            a: ("sha256:same", "10.2"),
            b: ("sha256:same", "10.3"),
            expected: Some(
                "The fleet's base is version `10.3` at `sha256:same`, from the newest extraction. \
                 These hosts were scanned against a different base:\n\n\
                 | Host | Base version | Base digest |\n\
                 |------|--------------|-------------|\n\
                 | `a` | `10.2` | `sha256:same` |",
            ),
        },
        Case {
            name: "identical",
            a: ("sha256:same", "10.2"),
            b: ("sha256:same", "10.2"),
            expected: None,
        },
    ];
    for Case {
        name: case,
        a: (a_digest, a_version),
        b: (b_digest, b_version),
        expected,
    } in cases
    {
        let merged = fleet(vec![
            Host::new("a").base(TARGET, OLDER, a_digest, a_version),
            Host::new("b").base(TARGET, NEWER, b_digest, b_version),
        ]);
        let json = crate::own_base::with_own_base(merged.clone())
            .to_validated_json()
            .expect("the fleet writes");
        let merged = InspectionSnapshot::load(&json).expect("the fleet reads back");
        let audit = audit_of(&merged);
        match expected {
            Some(text) => {
                let section = audit_section(&audit, OTHER_BASE_SECTION).join("\n");
                assert_eq!(section.trim(), text, "{case}:\n{audit}");
            }
            None => assert!(
                !audit.contains(OTHER_BASE_SECTION),
                "{case}: the section is left out:\n{audit}"
            ),
        }
    }
}

/// SELinux mode and policy spec § 7.4, fleet: the audit report names the
/// hosts by the mode they boot with, the hosts whose mode was not read,
/// and the hosts of each permissive domain the image carries. Host names
/// are code spans, as every other row names hosts.
#[test]
fn fleet_selinux_mode_and_permissive_domain_rows() {
    const RHCD: (&str, &str) = ("permissive_rhcd_t", "(typepermissive rhcd_t)");
    let configured = |mode| HostSelinuxMode {
        configured: Some(mode),
        running: Some(mode),
        ..Default::default()
    };
    let snap = fleet(vec![
        Host::new("web-1").selinux(configured(SelinuxMode::Enforcing), &[]),
        Host::new("web-2").selinux(configured(SelinuxMode::Permissive), &[RHCD]),
        Host::new("web-3").selinux(configured(SelinuxMode::Enforcing), &[RHCD]),
        Host::new("db-4").selinux(HostSelinuxMode::default(), &[]),
    ]);
    let audit = audit_of(&snap);
    let code = |names: &[&str]| {
        names
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    for row in [
        format!(
            "- **Hosts that booted enforcing:** {}",
            code(&["web-1", "web-3"])
        ),
        format!("- **Hosts that booted permissive:** {}", code(&["web-2"])),
        format!(
            "- **Mode not read:** {}; the hosts whose mode was read decide the image's mode",
            code(&["db-4"])
        ),
        "- **Permissive domain:** `rhcd_t` ran permissive on `web-2, web-3`; the image makes \
         it permissive on every host"
            .to_string(),
    ] {
        let found = audit.lines().filter(|l| *l == row).count();
        assert_eq!(found, 1, "{row:?} {found} times:\n{audit}");
    }
    assert!(!audit.contains("Hosts that booted disabled"), "{audit}");
    let containerfile = render_containerfile(&snap, None, None);
    assert!(
        containerfile.contains("semanage permissive -a rhcd_t"),
        "{containerfile}"
    );

    // A single host's permissive domain is the Containerfile's comment and
    // line; the audit report has no hosts to name for it.
    let single = Host::new("web-2")
        .selinux(configured(SelinuxMode::Permissive), &[RHCD])
        .0;
    let audit = audit_of(&single);
    assert!(!audit.contains("Permissive domain"), "{audit}");
    assert!(!audit.contains("Hosts that booted"), "{audit}");
}

/// A fleet's permissive domain whose module the base already holds with
/// the same CIL: the image is permissive for it on every host without a
/// `semanage permissive -a`, and the audit report still names the hosts
/// it ran permissive on, once.
#[test]
fn fleet_base_held_permissive_domain_names_its_hosts() {
    const TARGET: &str = "registry.redhat.io/rhel10/rhel-bootc:latest";
    const RHCD: (&str, &str) = ("permissive_rhcd_t", "(typepermissive rhcd_t)");
    let host = |label| Host::new(label).base(TARGET, "2026-12-01T10:00:00Z", "sha256:base", "10.2");
    let mut snap = fleet(vec![
        host("web-1").selinux(HostSelinuxMode::default(), &[]),
        host("web-2").selinux(HostSelinuxMode::default(), &[RHCD]),
    ]);
    snap.baseline
        .selinux
        .modules
        .insert(RHCD.0.into(), BaseModule::Local(CilDigest::of(RHCD.1)));

    let audit = audit_of(&snap);
    for row in [
        "- **Permissive domain:** `rhcd_t` ran permissive on `web-2`; the image makes it \
         permissive on every host",
        "- **SELinux module the base already has:** `permissive_rhcd_t`; not written",
    ] {
        let found = audit.lines().filter(|l| *l == row).count();
        assert_eq!(found, 1, "{row:?} {found} times:\n{audit}");
    }
    let containerfile = render_containerfile(&snap, None, None);
    assert!(
        !containerfile.contains("semanage permissive"),
        "{containerfile}"
    );
}
