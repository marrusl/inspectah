use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use inspectah_core::snapshot::InspectionSnapshot;

use crate::types::RefinedPackage;
use inspectah_pipeline::classify::{TriageBucket, TriageReason};

/// Summary of baseline resolution for the web UI.
///
/// Counts reflect the **classification result** (attention reasons), NOT
/// mutable `include` booleans. They are stable across user include/exclude
/// operations — they tell the UI "how the system was classified," not
/// "what the user has triaged so far."
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaselineSummary {
    pub image_ref: String,
    pub image_digest: String,
    pub strategy: String,
    pub baseline_count: usize,
    pub user_added_count: usize,
    pub review_count: usize,
}

/// Derive a `BaselineSummary` from the snapshot and classified packages.
pub fn derive_baseline_summary(
    snap: &InspectionSnapshot,
    packages: &[RefinedPackage],
) -> BaselineSummary {
    let target = &snap.target_image;
    let baseline = &snap.baseline;

    // The scan removes base-image packages from `packages_added` and
    // records them in `baseline_suppressed`, so on a scanned host refine's
    // packages hold no base match and the count comes from that list. A
    // package classified as a base match is counted too, once.
    let mut matched: BTreeSet<String> = snap
        .rpm
        .iter()
        .flat_map(|rpm| rpm.baseline_suppressed.iter().flatten().cloned())
        .collect();
    matched.extend(
        packages
            .iter()
            .filter(|p| p.triage.primary_reason == TriageReason::PackageBaselineMatch)
            .map(|p| format!("{}.{}", p.entry.name, p.entry.arch)),
    );
    let baseline_count = matched.len();
    let user_added_count = packages
        .iter()
        .filter(|p| p.triage.primary_reason == TriageReason::PackageUserAdded)
        .count();
    let review_count = packages
        .iter()
        .filter(|p| p.triage.bucket() == TriageBucket::Investigate)
        .count();

    BaselineSummary {
        image_ref: target.image_ref.clone(),
        image_digest: baseline.image_digest.clone(),
        strategy: serde_json::to_string(&target.strategy)
            .unwrap_or_default()
            .trim_matches('"')
            .to_string(),
        baseline_count,
        user_added_count,
        review_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::baseline::{
        BaselineData, BaselinePackageEntry, ResolutionStrategy, TargetImageIdentity,
    };
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
    use std::collections::BTreeMap;

    use crate::classify::classify_packages;

    fn snapshot_with_baseline() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.target_image = TargetImageIdentity {
            image_ref: "registry.redhat.io/rhel9/rhel-bootc:9.6".into(),
            strategy: ResolutionStrategy::OsRelease,
        };
        let mut pkgs = BTreeMap::new();
        pkgs.insert(
            "bash".to_string(),
            BaselinePackageEntry {
                name: "bash".into(),
                epoch: None,
                version: "5.2.26".into(),
                release: "4.el9".into(),
                arch: "x86_64".into(),
            },
        );
        snap.baseline = BaselineData {
            image_digest: "sha256:abc123".into(),
            packages: pkgs,
            extracted_at: "2026-05-17T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap.baseline.packages = inspectah_core::test_support::base_packages(["bash"]);
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "baseos".into(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "appstream".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        snap
    }

    #[test]
    fn test_derive_baseline_summary_basic() {
        let snap = snapshot_with_baseline();
        let packages = classify_packages(&snap);
        let summary = derive_baseline_summary(&snap, &packages);
        let s = summary;
        assert_eq!(s.image_ref, "registry.redhat.io/rhel9/rhel-bootc:9.6");
        assert_eq!(s.image_digest, "sha256:abc123");
        assert_eq!(s.strategy, "os-release");
    }

    #[test]
    fn test_counts_stable_across_include_exclude() {
        use crate::session::RefineSession;
        use crate::types::RefinementOp;

        let snap = snapshot_with_baseline();
        let mut session = RefineSession::new(snap);

        // Get initial counts
        let summary1 = session.baseline_summary();
        let s1 = summary1;

        // Exclude a package
        let op = RefinementOp::SetInclude {
            item_id: crate::types::ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        };
        session.apply(op).unwrap();

        // Counts must be identical — they reflect classification, not triage
        let summary2 = session.baseline_summary();
        let s2 = summary2;
        assert_eq!(
            s1.baseline_count, s2.baseline_count,
            "baseline_count must be stable"
        );
        assert_eq!(
            s1.user_added_count, s2.user_added_count,
            "user_added_count must be stable"
        );
        assert_eq!(
            s1.review_count, s2.review_count,
            "review_count must be stable"
        );
    }
}
