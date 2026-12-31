//! Whether a package row needs an RPM, as the export answers it.

use inspectah_core::types::rpm::{PackageEntry, RpmSection};
use inspectah_pipeline::render::repo_enabling::lost_route_annotation;
use inspectah_pipeline::render::repoless::{
    InstallRepos, PackageRoute, cached_rpm_name, route_for,
};

/// A package row's RPM fields, on a single host and a fleet: why the
/// package needs an RPM, whether the export carries one from a host's dnf
/// cache, and the operator's upload. All are empty for a package the
/// export installs from a repo.
///
/// They say what the export does, not what the scan recorded. A package it
/// installs from a repo the host keeps disabled needs no RPM, and a cached
/// RPM counts only when the export copies it.
#[derive(Default)]
pub(crate) struct PackageRpm {
    pub repoless_annotation: String,
    pub repoless_cached: bool,
    pub uploaded: bool,
    pub uploaded_version: Option<String>,
}

impl PackageRpm {
    /// `repos` is the export's, with no upload proved
    /// (`RefineSession::install_repos`): an uploaded package is answered
    /// before its route is asked for.
    ///
    /// An excluded package whose repo the export lost has no annotation of
    /// its own, since the projection writes one only on an included
    /// package. It gets the one it would have once included.
    pub fn of(rpm: &RpmSection, repos: &InstallRepos, pkg: &PackageEntry) -> Self {
        let repoless_annotation = if pkg.repoless_annotation.is_empty() {
            lost_route_annotation(rpm, repos, pkg).unwrap_or_default()
        } else {
            pkg.repoless_annotation.clone()
        };
        if repoless_annotation.is_empty() {
            return Self::default();
        }
        let repoless_cached = if pkg.uploaded {
            pkg.repoless_cached
        } else {
            match route_for(rpm, repos, pkg) {
                PackageRoute::DisabledRepo(_) => return Self::default(),
                // Its demotion is all the export writes, a cached RPM or not.
                PackageRoute::LostRepo(_) => false,
                _ => pkg.repoless_cached && cached_rpm_name(pkg).is_some(),
            }
        };
        Self {
            repoless_annotation,
            repoless_cached,
            uploaded: pkg.uploaded,
            uploaded_version: pkg.uploaded_version.clone(),
        }
    }
}
