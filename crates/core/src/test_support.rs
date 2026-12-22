//! The base and target a test snapshot is compared with when the test
//! names none: what [`crate::snapshot::InspectionSnapshot`]'s test-only
//! `Default` holds. Built for this crate's tests and for the
//! `test-support` feature, which other crates enable as a dev-dependency.

pub mod rpm;

use crate::baseline::{
    BaselineData, BaselinePackageEntry, ResolutionStrategy, TargetImageIdentity,
};
use crate::types::os::OsRelease;

/// The host release a snapshot that records none is given.
pub fn test_host_release() -> OsRelease {
    rhel_release("9.6")
}

/// The release a RHEL `version_id` host reports in `/etc/os-release`.
pub fn rhel_release(version_id: &str) -> OsRelease {
    OsRelease {
        id: "rhel".into(),
        name: "Red Hat Enterprise Linux".into(),
        version_id: version_id.into(),
        ..Default::default()
    }
}

/// The target reference a test snapshot is read from.
pub const TEST_TARGET_IMAGE: &str = "registry.redhat.io/rhel9/rhel-bootc:latest";

/// [`TEST_TARGET_IMAGE`], resolved from the host's release.
pub fn test_target() -> TargetImageIdentity {
    TargetImageIdentity {
        image_ref: TEST_TARGET_IMAGE.into(),
        strategy: ResolutionStrategy::OsRelease,
    }
}

/// The target a scan resolves from a host's `/etc/os-release` when no
/// other source names one: for RHEL, the `latest` tag of `release`'s major
/// release.
pub fn target_for(release: &OsRelease) -> TargetImageIdentity {
    let resolved = crate::baseline::resolve_base_image(release, None, None, None)
        .expect("a test release with a bootc base");
    TargetImageIdentity {
        image_ref: resolved.image_ref,
        strategy: resolved.strategy,
    }
}

/// An empty base of `release`: no packages, accounts, paths, SELinux
/// facts or locale, so it adds nothing a test did not ask for.
pub fn empty_base(release: OsRelease) -> BaselineData {
    BaselineData {
        image_digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
            .into(),
        packages: Default::default(),
        extracted_at: "2026-12-16T00:00:00Z".into(),
        release,
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        selinux: Default::default(),
        locale: Default::default(),
    }
}

/// The base a test snapshot is compared with when the test names none:
/// [`empty_base`] of [`test_host_release`].
pub fn test_base() -> BaselineData {
    empty_base(test_host_release())
}

/// Base packages named `names`, keyed `name.arch` as the scan keys them,
/// each an `x86_64` build at version `1-1`.
pub fn base_packages<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> std::collections::BTreeMap<String, BaselinePackageEntry> {
    names
        .into_iter()
        .map(|name| {
            (
                format!("{name}.x86_64"),
                BaselinePackageEntry {
                    name: name.into(),
                    epoch: None,
                    version: "1".into(),
                    release: "1".into(),
                    arch: "x86_64".into(),
                },
            )
        })
        .collect()
}
