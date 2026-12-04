//! Group state derivation logic.
//!
//! Determines which [`GroupRenderState`] variant applies to an installed
//! DNF group based on the projected packages, group-level exclude state,
//! per-group divergent overrides, and ungrouped status.
//!
//! A group renders as one `dnf group install` only when that installs
//! exactly what installing its members by name would: every mandatory and
//! default member of its definition installed on the host and included.
//! `dnf group install` adds any such member the host lacks, and leaves out
//! optional members, which the renderer installs by name either way.

use std::collections::{HashMap, HashSet};

use crate::types::Disposition;
use crate::types::group_render::{DegradationReason, GroupRenderState};
use crate::types::rpm::{GroupMembership, InstalledGroup, PackageEntry, RpmSection};

/// Context needed to evaluate a single group's rendering state.
pub struct GroupEvalContext<'a> {
    /// The installed group definition (name + members).
    pub group: &'a InstalledGroup,
    /// The projected added packages for member lookup, every row: a
    /// locked or informational member is not included, so it keeps the
    /// group from rendering as a group.
    pub packages: &'a [PackageEntry],
    /// Whether this group has been dissolved via an UngroupGroup directive.
    pub ungrouped: bool,
    /// Whether a group-level SetInclude(false) is active.
    pub group_excluded: bool,
    /// Package names with individual ops AFTER the most recent group-level
    /// op, whose result DIVERGES from the group op's intent. Built
    /// per-group during timeline scanning.
    pub divergent_overrides: &'a HashSet<String>,
}

/// Whether a package is actionable (not advisory/inventory) — the
/// disposition half of [`is_effective_member`]. Exposed on its own because
/// the no-op refusal's "all members are locked" vs. "no package is
/// attributed to it" distinction needs to count present, actionable members
/// *without* excluding locked ones.
pub fn is_actionable(p: &PackageEntry) -> bool {
    matches!(
        p.disposition,
        Disposition::Decided { .. } | Disposition::Locked { .. }
    )
}

/// Whether a package counts as an effective member: actionable and not
/// locked. Does not check group membership on its own — [`effective_members`]
/// combines this with a name filter; `RefineSession`'s render-state pool
/// (`recompute_view`) applies it globally before narrowing per group.
pub fn is_effective_member(p: &PackageEntry) -> bool {
    is_actionable(p) && !p.disposition.is_locked()
}

/// The effective member set for a group op: declared members present in
/// `packages_added` and effective ([`is_effective_member`]). One predicate,
/// used three times (§ 3.7): the no-op refusal
/// (`RefineSession::check_group_noop`), `GroupInfo`'s `effective_member_count`
/// and `effective_included`, and `derive_group_state`'s own evaluation below,
/// via the caller that builds its `effective_packages`.
pub fn effective_members<'a>(
    packages_added: &'a [PackageEntry],
    members: &[String],
) -> Vec<&'a PackageEntry> {
    packages_added
        .iter()
        .filter(|p| members.contains(&p.name))
        .filter(|p| is_effective_member(p))
        .collect()
}

/// The state each of `rpm`'s installed groups renders in when no operator
/// has touched it: no group ungrouped, no group-level include or exclude,
/// no member override. A refine session with an empty timeline computes
/// exactly this from the same snapshot, so the scan tarball's
/// Containerfile renders the groups as an untouched refine export of it
/// does (convergence spec § 12.2).
pub fn untouched_group_states(rpm: &RpmSection) -> HashMap<String, GroupRenderState> {
    let Some(groups) = &rpm.installed_groups else {
        return HashMap::new();
    };
    let no_overrides = HashSet::new();
    groups
        .iter()
        .map(|group| {
            // The same pool refine evaluates groups over: every added
            // package, before any display filter.
            let ctx = GroupEvalContext {
                group,
                packages: &rpm.packages_added,
                ungrouped: false,
                group_excluded: false,
                divergent_overrides: &no_overrides,
            };
            (group.name.clone(), derive_group_state(&ctx))
        })
        .collect()
}

/// Determine the rendering state for a single installed group.
///
/// Priority order:
/// 1. Ungrouped — group dissolved, members render individually
/// 2. Multilib conflict — member appears in multiple architectures
/// 3. Divergent override — member op contradicts group-level op
/// 4. Inert — no effective member at all (all locked, all base, or no
///    member present); nothing to render and nothing to decide
/// 5. Excluded — group-level exclude with all non-locked members off
/// 6. Member excluded — a member excluded without group op, or a locked
///    or informational member, which no include reaches
/// 7. Membership unverified — nothing proves the member lists complete
///    ([`GroupMembership::Unverified`])
/// 8. Member missing — a mandatory or default member the host does not
///    have ([`GroupMembership::Verified`]'s `missing`), which a group
///    install would add
/// 9. Renderable — the lists verified, and every mandatory and default
///    member installed and included (one the base image ships counts as
///    installed)
pub fn derive_group_state(ctx: &GroupEvalContext) -> GroupRenderState {
    // Priority 1: ungrouped dissolves the group entirely.
    if ctx.ungrouped {
        return GroupRenderState::Ungrouped;
    }

    let mut any_non_locked_excluded = false;
    let mut all_non_locked_excluded = true;
    let mut has_non_locked = false;
    let mut not_effective = false;

    for member_name in &ctx.group.members {
        let matching: Vec<_> = ctx
            .packages
            .iter()
            .filter(|p| p.name == *member_name)
            .collect();

        if matching.is_empty() {
            continue;
        }

        // Priority 2: multi-arch conflict.
        if matching.len() > 1 {
            return GroupRenderState::Degraded {
                reason: DegradationReason::MultilibConflict,
            };
        }

        let pkg = &matching[0];

        // A locked or informational member decides nothing, but it is not
        // included, so a group install would add what the export leaves out.
        if !is_effective_member(pkg) {
            not_effective = true;
            continue;
        }

        has_non_locked = true;

        // Priority 3: divergent override.
        if ctx.divergent_overrides.contains(&pkg.name) {
            return GroupRenderState::Degraded {
                reason: DegradationReason::MemberOverridden,
            };
        }

        if pkg.disposition.is_included() {
            all_non_locked_excluded = false;
        } else {
            any_non_locked_excluded = true;
        }
    }

    // Priority 4: no effective member at all. Without this, the fallthrough
    // below would call a group with nothing to evaluate `Renderable`, which
    // is item 1.9's bug: an empty group still emits `dnf group install`.
    if !has_non_locked {
        return GroupRenderState::Inert;
    }

    // Priority 5: explicit group exclude with all non-locked confirmed off.
    if ctx.group_excluded && all_non_locked_excluded {
        return GroupRenderState::Excluded;
    }

    // Priority 6: a member excluded without group op, or not effective.
    if any_non_locked_excluded || not_effective {
        return GroupRenderState::Degraded {
            reason: DegradationReason::MemberExcluded,
        };
    }

    // Priorities 7 to 9: only a verified definition with no member the
    // host lacks installs as a group.
    match &ctx.group.membership {
        GroupMembership::Unverified => GroupRenderState::Degraded {
            reason: DegradationReason::MembershipUnverified,
        },
        GroupMembership::Verified { missing } if !missing.is_empty() => {
            GroupRenderState::Degraded {
                reason: DegradationReason::MemberMissing,
            }
        }
        GroupMembership::Verified { .. } => GroupRenderState::Renderable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Disposition;

    fn group(name: &str, members: &[&str]) -> InstalledGroup {
        InstalledGroup {
            name: name.into(),
            members: members.iter().map(|s| s.to_string()).collect(),
            optional_installed: vec![],
            membership: GroupMembership::Verified { missing: vec![] },
        }
    }

    fn pkg(name: &str, arch: &str, include: bool, locked: bool) -> PackageEntry {
        PackageEntry {
            name: name.into(),
            arch: arch.into(),
            disposition: if locked {
                Disposition::Locked {
                    reason: crate::defaults::reasons::LockReason::InstallerPlatform,
                }
            } else {
                Disposition::from_bool(include)
            },
            ..PackageEntry::default()
        }
    }

    fn packages_all_included(names: &[&str]) -> Vec<PackageEntry> {
        names
            .iter()
            .map(|n| pkg(n, "x86_64", true, false))
            .collect()
    }

    fn packages_all_excluded(names: &[&str]) -> Vec<PackageEntry> {
        names
            .iter()
            .map(|n| pkg(n, "x86_64", false, false))
            .collect()
    }

    fn packages_with_overrides(specs: &[(&str, bool)]) -> Vec<PackageEntry> {
        specs
            .iter()
            .map(|(n, inc)| pkg(n, "x86_64", *inc, false))
            .collect()
    }

    #[test]
    fn all_members_included_no_overrides_is_renderable() {
        let ctx = GroupEvalContext {
            group: &group("Dev Tools", &["gcc", "make"]),
            packages: &packages_all_included(&["gcc", "make"]),
            ungrouped: false,
            group_excluded: false,
            divergent_overrides: &HashSet::new(),
        };
        assert_eq!(derive_group_state(&ctx), GroupRenderState::Renderable);
    }

    /// Also the reaffirming-member-op case. An op that sets a member to
    /// the state its group already implies leaves `divergent_overrides`
    /// empty, so it reaches `derive_group_state` as exactly this input:
    /// the function reads the resulting state, not the op history, and
    /// cannot tell the two apart. A second test under that name sat
    /// here, byte-identical to this one.
    #[test]
    fn group_level_exclude_with_all_members_off_is_excluded() {
        let ctx = GroupEvalContext {
            group: &group("Dev Tools", &["gcc", "make"]),
            packages: &packages_all_excluded(&["gcc", "make"]),
            ungrouped: false,
            group_excluded: true,
            divergent_overrides: &HashSet::new(),
        };
        assert_eq!(derive_group_state(&ctx), GroupRenderState::Excluded);
    }

    #[test]
    fn group_excluded_but_member_reincluded_individually_is_degraded_overridden() {
        let mut divergent = HashSet::new();
        divergent.insert("gcc".into());
        let ctx = GroupEvalContext {
            group: &group("Dev Tools", &["gcc", "make"]),
            packages: &packages_with_overrides(&[("gcc", true), ("make", false)]),
            ungrouped: false,
            group_excluded: true,
            divergent_overrides: &divergent,
        };
        assert!(matches!(
            derive_group_state(&ctx),
            GroupRenderState::Degraded {
                reason: DegradationReason::MemberOverridden
            }
        ));
    }

    #[test]
    fn member_excluded_without_group_op_is_degraded_member_excluded() {
        let ctx = GroupEvalContext {
            group: &group("Dev Tools", &["gcc", "make"]),
            packages: &packages_with_overrides(&[("gcc", true), ("make", false)]),
            ungrouped: false,
            group_excluded: false,
            divergent_overrides: &HashSet::new(),
        };
        assert!(matches!(
            derive_group_state(&ctx),
            GroupRenderState::Degraded {
                reason: DegradationReason::MemberExcluded
            }
        ));
    }

    #[test]
    fn multilib_member_is_degraded() {
        let pkgs = vec![
            pkg("glibc", "x86_64", true, false),
            pkg("glibc", "i686", true, false),
            pkg("gcc", "x86_64", true, false),
        ];
        let ctx = GroupEvalContext {
            group: &group("Dev Tools", &["glibc", "gcc"]),
            packages: &pkgs,
            ungrouped: false,
            group_excluded: false,
            divergent_overrides: &HashSet::new(),
        };
        assert!(matches!(
            derive_group_state(&ctx),
            GroupRenderState::Degraded {
                reason: DegradationReason::MultilibConflict
            }
        ));
    }

    /// A locked member is not included, so a group install would add it:
    /// the group renders its members by name.
    #[test]
    fn a_locked_member_keeps_the_group_from_rendering() {
        let pkgs = vec![
            pkg("gcc", "x86_64", true, false),
            pkg("binutils", "x86_64", false, true), // locked, excluded
        ];
        let ctx = GroupEvalContext {
            group: &group("Dev Tools", &["gcc", "binutils"]),
            packages: &pkgs,
            ungrouped: false,
            group_excluded: false,
            divergent_overrides: &HashSet::new(),
        };
        assert_eq!(
            derive_group_state(&ctx),
            GroupRenderState::Degraded {
                reason: DegradationReason::MemberExcluded
            }
        );
    }

    /// A group whose member lists nothing proves complete installs its
    /// members by name, every one included or not.
    #[test]
    fn an_unverified_group_does_not_render() {
        let mut dev = group("Dev Tools", &["gcc", "make"]);
        dev.membership = GroupMembership::Unverified;
        let ctx = GroupEvalContext {
            group: &dev,
            packages: &packages_all_included(&["gcc", "make"]),
            ungrouped: false,
            group_excluded: false,
            divergent_overrides: &HashSet::new(),
        };
        assert_eq!(
            derive_group_state(&ctx),
            GroupRenderState::Degraded {
                reason: DegradationReason::MembershipUnverified
            }
        );
    }

    /// Every member locked is still nothing to decide.
    #[test]
    fn all_members_locked_is_inert() {
        let pkgs = vec![pkg("binutils", "x86_64", false, true)];
        let ctx = GroupEvalContext {
            group: &group("Dev Tools", &["binutils"]),
            packages: &pkgs,
            ungrouped: false,
            group_excluded: false,
            divergent_overrides: &HashSet::new(),
        };
        assert_eq!(derive_group_state(&ctx), GroupRenderState::Inert);
    }

    /// A default member the host does not have would be added by a group
    /// install: the group renders its members by name.
    #[test]
    fn a_missing_default_member_keeps_the_group_from_rendering() {
        let mut dev = group("Dev Tools", &["make"]);
        dev.membership = GroupMembership::Verified {
            missing: vec!["gdb".into()],
        };
        let ctx = GroupEvalContext {
            group: &dev,
            packages: &packages_all_included(&["make"]),
            ungrouped: false,
            group_excluded: false,
            divergent_overrides: &HashSet::new(),
        };
        assert_eq!(
            derive_group_state(&ctx),
            GroupRenderState::Degraded {
                reason: DegradationReason::MemberMissing
            }
        );
    }

    #[test]
    fn ungrouped_group_is_ungrouped() {
        let ctx = GroupEvalContext {
            group: &group("Dev Tools", &["gcc", "make"]),
            packages: &packages_all_included(&["gcc", "make"]),
            ungrouped: true,
            group_excluded: false,
            divergent_overrides: &HashSet::new(),
        };
        assert_eq!(derive_group_state(&ctx), GroupRenderState::Ungrouped);
    }

    #[test]
    fn shared_member_op_for_other_group_does_not_degrade_this_group() {
        let ctx = GroupEvalContext {
            group: &group("Group A", &["x", "y"]),
            packages: &packages_all_included(&["x", "y"]),
            ungrouped: false,
            group_excluded: false,
            divergent_overrides: &HashSet::new(),
        };
        assert_eq!(derive_group_state(&ctx), GroupRenderState::Renderable);
    }
}
