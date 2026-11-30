//! The carry advisories a unit state row has from its own facts (§ 3.4
//! rule 4 of the aggregate contract convergence spec).
//!
//! A carry advisory is computed, never stored: the collector records the
//! facts (`adds_links`, `reads_unknown`, the `Also=` members' links) and
//! this module derives the advisories from them, so no stored note can
//! disagree with the row. The advisories that depend on the export plan
//! (`instance_carried_alone`, `instance_config_unchecked`,
//! `instance_data_under_var`) are the pipeline's, which joins both lists
//! for every surface.

use crate::baseline::target_needs_unit;
use crate::snapshot::InspectionSnapshot;
use crate::types::advisory::CarryAdvisory;
use crate::types::units::{
    CarriedUnit, MemberLinks, PresetDefault, UnitFragment, UnitState, UnitStateChange,
};

/// The carry advisories of the unit state row for `unit` in `snapshot`,
/// in this order: `adds_links`, `instance_reads_unknown`,
/// `also_member_off`, `target_needs_unit { action }`. Empty when the
/// snapshot has no row for `unit`.
pub fn row_advisories(snapshot: &InspectionSnapshot, unit: &str) -> Vec<CarryAdvisory> {
    snapshot
        .units
        .iter()
        .flat_map(|section| &section.state_changes)
        .find(|change| change.unit().name().as_str() == unit)
        .map(change_advisories)
        .unwrap_or_default()
}

/// The carry advisories of one unit state row, as [`row_advisories`]
/// orders them.
pub fn change_advisories(change: &UnitStateChange) -> Vec<CarryAdvisory> {
    let mut advisories = Vec::new();
    if change.adds_links {
        advisories.push(CarryAdvisory::AddsLinks);
    }
    if change.reads_unknown {
        advisories.push(CarryAdvisory::InstanceReadsUnknown);
    }
    if is_owner_with_member_off(change) {
        advisories.push(CarryAdvisory::AlsoMemberOff);
    }
    let action = change.implied_action();
    if target_needs_unit(change.unit().name().as_str(), action) {
        advisories.push(CarryAdvisory::TargetNeedsUnit { action });
    }
    advisories
}

/// § 7.4 of the units spec, "An owner at its preset whose member is off":
/// a packaged unit enabled under an `enable` preset, not additive, with a
/// unit its `Also=` reaches `Unlinked` or `Other`. Such a unit is a row
/// only because of that member, so the row says so.
fn is_owner_with_member_off(change: &UnitStateChange) -> bool {
    let packaged = match change.unit() {
        CarriedUnit::Ordinary(unit) => matches!(
            unit.fragment(),
            UnitFragment::Vendor { .. } | UnitFragment::Shadowed { .. }
        ),
        CarriedUnit::PackagedStorage(_) => true,
    };
    let at_preset = change.current_state() == UnitState::Enabled
        && change.default_state == Some(PresetDefault::Enable);
    packaged
        && at_preset
        && !change.adds_links
        && change
            .also
            .iter()
            .any(|member| matches!(member.links, MemberLinks::Unlinked | MemberLinks::Other))
}
