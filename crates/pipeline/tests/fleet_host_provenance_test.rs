//! What the fleet's renderers read now that each host's metadata is its
//! own record (spec § 6.11): none of them presents one host's name as
//! the fleet's, and none of them prints a host record.

use crate::own_base::merge_snapshots;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::network::NetworkSection;
use inspectah_core::types::os::OsRelease;
use inspectah_pipeline::defaults::decide_fleet;
use inspectah_pipeline::render::{kickstart, readme, report};

/// A metadata key only the first host in host order holds, standing for
/// the rest of a host's `meta` (scan roots, home users, extra paths).
const FIRST_HOST_ONLY_KEY: &str = "scan_extra_paths";
const FIRST_HOST_ONLY_VALUE: &str = "/srv/only-on-alpha";

fn host(name: &str) -> InspectionSnapshot {
    let mut snapshot = InspectionSnapshot::new();
    snapshot
        .meta
        .insert("hostname".into(), serde_json::json!(name));
    snapshot.os_release = Some(OsRelease {
        version_id: "9.4".into(),
        ..Default::default()
    });
    snapshot.network = Some(NetworkSection::default());
    snapshot
}

fn fleet() -> InspectionSnapshot {
    let mut alpha = host("alpha-01");
    alpha.meta.insert(
        FIRST_HOST_ONLY_KEY.into(),
        serde_json::json!([FIRST_HOST_ONLY_VALUE]),
    );
    let (facts, _) = merge_snapshots(vec![host("beta-02"), alpha], Some("web-tier"), None)
        .expect("the hosts merge");
    decide_fleet(facts)
}

#[test]
fn fleet_report_names_the_fleet_not_its_first_host() {
    let html = report::render_report(&fleet(), &RenderContext { target: None });
    assert!(
        html.contains(r#"<span class="source-hostname">web-tier</span>"#),
        "the report's source line names the fleet by its label"
    );
    assert!(!html.contains(r#"<span class="source-hostname">unknown</span>"#));
    assert!(!html.contains(FIRST_HOST_ONLY_VALUE));
}

#[test]
fn fleet_readme_names_no_single_host() {
    let text = readme::render_readme(&fleet());
    assert!(!text.contains("Hostname:"), "{text}");
    assert!(!text.contains(FIRST_HOST_ONLY_VALUE));
}

#[test]
fn fleet_kickstart_asks_for_each_hosts_name() {
    let text = kickstart::render_kickstart(&fleet());
    assert!(!text.contains("alpha-01"), "{text}");
    assert!(
        text.contains("# FIXME: set each host's hostname at deploy time"),
        "{text}"
    );
    assert!(text.contains("# network --hostname=FIXME"), "{text}");
}

#[test]
fn single_host_outputs_keep_the_host_name() {
    let single = host("alpha-01");
    let html = report::render_report(&single, &RenderContext { target: None });
    assert!(html.contains(r#"<span class="source-hostname">alpha-01</span>"#));
    assert!(readme::render_readme(&single).contains("Hostname: `alpha-01`"));
    assert!(kickstart::render_kickstart(&single).contains("source hostname was 'alpha-01'"));
}

/// A fleet whose hosts were scanned against different targets reads as
/// provisional, even when the host the merge picked was scanned with
/// `--base-image`: the fleet chose among the hosts' targets, and no
/// aggregate `--target-image` chose for it.
#[test]
fn an_auto_picked_target_scanned_with_base_image_reads_provisional() {
    use inspectah_core::baseline::{ResolutionStrategy, TargetImageIdentity};
    use inspectah_core::types::verified_upload::VerifiedUploads;
    use inspectah_pipeline::render::audit;

    let scanned = |name: &str, image_ref: &str, strategy: ResolutionStrategy| {
        let mut snapshot = host(name);
        snapshot.target_image = Some(TargetImageIdentity {
            image_ref: image_ref.into(),
            strategy,
        });
        snapshot
    };
    let chosen = "registry.example.com/web/rhel-bootc:9.4";
    let hosts = vec![
        scanned("alpha-01", chosen, ResolutionStrategy::CliOverride),
        scanned("beta-02", chosen, ResolutionStrategy::CliOverride),
        scanned(
            "gamma-03",
            "registry.redhat.io/rhel9/rhel-bootc:9.4",
            ResolutionStrategy::OsRelease,
        ),
    ];
    let (facts, _) = merge_snapshots(hosts, Some("web-tier"), None).expect("the hosts merge");
    let fleet = decide_fleet(facts);
    let target = fleet.target_image.as_ref().expect("the fleet's target");
    assert_eq!(target.image_ref, chosen);
    assert_eq!(target.strategy, ResolutionStrategy::CliOverride);
    assert!(
        fleet
            .aggregate_meta
            .as_ref()
            .expect("a fleet")
            .baseline_provisional
    );

    let audit = audit::render_audit(&fleet, &VerifiedUploads::new());
    assert!(
        audit.contains("- **Aggregate baseline:** Provisional (multiple target images detected)\n"),
        "{audit}"
    );
    let html = report::render_report(&fleet, &RenderContext { target: None });
    assert!(
        html.contains("<dd>provisional</dd>"),
        "the report says provisional"
    );
    assert!(
        !html.contains("chosen by the operator"),
        "no operator chose it"
    );
}
