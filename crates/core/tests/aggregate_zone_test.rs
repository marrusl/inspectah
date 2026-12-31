use inspectah_core::aggregate::{classify_zone, host_count_zone};
use inspectah_core::types::aggregate::{AggregatePrevalence, PrevalenceZone};

#[test]
fn consensus_when_all_hosts() {
    let fp = AggregatePrevalence {
        count: 5,
        total: 5,
        hosts: vec![],
        ..Default::default()
    };
    assert_eq!(classify_zone(&fp), PrevalenceZone::Consensus);
}

#[test]
fn near_consensus_at_exactly_half() {
    let fp = AggregatePrevalence {
        count: 5,
        total: 10,
        hosts: vec![],
        ..Default::default()
    };
    assert_eq!(classify_zone(&fp), PrevalenceZone::NearConsensus);
}

#[test]
fn near_consensus_above_half_odd() {
    // 3/5 = 60%, count*2=6 >= total=5 → NearConsensus
    let fp = AggregatePrevalence {
        count: 3,
        total: 5,
        hosts: vec![],
        ..Default::default()
    };
    assert_eq!(classify_zone(&fp), PrevalenceZone::NearConsensus);
}

#[test]
fn divergent_below_half() {
    // 2/5 = 40%, count*2=4 < total=5 → Divergent
    let fp = AggregatePrevalence {
        count: 2,
        total: 5,
        hosts: vec![],
        ..Default::default()
    };
    assert_eq!(classify_zone(&fp), PrevalenceZone::Divergent);
}

#[test]
fn divergent_single_host_of_twenty() {
    let fp = AggregatePrevalence {
        count: 1,
        total: 20,
        hosts: vec![],
        ..Default::default()
    };
    assert_eq!(classify_zone(&fp), PrevalenceZone::Divergent);
}

#[test]
fn consensus_when_count_equals_total_min_case() {
    let fp = AggregatePrevalence {
        count: 1,
        total: 1,
        hosts: vec![],
        ..Default::default()
    };
    assert_eq!(classify_zone(&fp), PrevalenceZone::Consensus);
}

/// An item whose hosts hold more than one version or state is in the
/// first group however many hosts have it, whichever version its row
/// holds. The host count alone ignores the difference.
#[test]
fn an_item_whose_hosts_differ_is_divergent_on_any_host_count() {
    let on = |count: i32| AggregatePrevalence {
        count,
        total: 4,
        ..Default::default()
    };
    // (what differs, the record, its zone by host count alone)
    let cases = [
        (
            "the version most hosts hold",
            AggregatePrevalence {
                aggregate_count: Some(4),
                ..on(3)
            },
            PrevalenceZone::NearConsensus,
        ),
        (
            "the version one host holds",
            AggregatePrevalence {
                aggregate_count: Some(4),
                ..on(1)
            },
            PrevalenceZone::Divergent,
        ),
        (
            "one kept payload of two, on every host",
            AggregatePrevalence {
                payload_hosts: Some(vec!["a".into(), "b".into(), "c".into()]),
                other_payload_counts: vec![1],
                ..on(4)
            },
            PrevalenceZone::Consensus,
        ),
    ];
    for (what, prevalence, by_count) in cases {
        assert_eq!(
            classify_zone(&prevalence),
            PrevalenceZone::Divergent,
            "{what}"
        );
        assert_eq!(host_count_zone(&prevalence), by_count, "{what}");
    }
}

#[test]
fn ord_divergent_less_than_near_consensus_less_than_consensus() {
    assert!(PrevalenceZone::Divergent < PrevalenceZone::NearConsensus);
    assert!(PrevalenceZone::NearConsensus < PrevalenceZone::Consensus);
}

#[test]
fn zone_serde_roundtrip() {
    for zone in [
        PrevalenceZone::Divergent,
        PrevalenceZone::NearConsensus,
        PrevalenceZone::Consensus,
    ] {
        let json = serde_json::to_string(&zone).unwrap();
        let parsed: PrevalenceZone = serde_json::from_str(&json).unwrap();
        assert_eq!(zone, parsed);
    }
}

#[test]
fn zone_is_hashable() {
    use std::collections::HashSet;
    let mut set = HashSet::new();
    set.insert(PrevalenceZone::Consensus);
    set.insert(PrevalenceZone::Consensus);
    assert_eq!(set.len(), 1);
}
