/**
 * Aggregate rows as the real handler sends them (convergence spec § 9.4):
 * every body here is recorded through a real merge, the fleet pass and
 * the router, by `e2e_fixtures_test` (the `aggregate-3`, software,
 * fleet-rows, variant-kinds, unit-states and machine-state presets) and `system_tuning_fixtures_test` (the case-21
 * fleet, the two-host repo fleet and the two-host kernel argument fleet). Tests start from these
 * rows and override only the field a case is about.
 */
import type {
  AggregateDiffResponse,
  AggregateItem,
  AggregateSection,
  AggregateViewResponse,
  SectionGroupMeta,
} from "../../../api/types";
import aggregate3Json from "../../../../e2e/fixtures/aggregate/aggregate-view.json";
import softwareJson from "../../../../e2e/fixtures/aggregate/software-aggregate-view.json";
import fleetRowsJson from "../../../../e2e/fixtures/aggregate/fleet-rows-aggregate-view.json";
import twoHostJson from "../../../__tests__/fixtures/system-tuning/aggregate.aggregate-view.json";
import noSelectionJson from "../../../__tests__/fixtures/system-tuning/no-selected-variant.aggregate-view.json";
import reposJson from "../../../__tests__/fixtures/system-tuning/repos-aggregate.aggregate-view.json";
import kernelArgumentsJson from "../../../__tests__/fixtures/system-tuning/kernel-arguments-aggregate.aggregate-view.json";
import variantKindsJson from "../../../../e2e/fixtures/aggregate/variant-kinds-aggregate-view.json";
import unitStatesJson from "../../../../e2e/fixtures/aggregate/unit-states-aggregate-view.json";
import bannerJson from "../../../../e2e/fixtures/aggregate/banner-aggregate-view.json";
import repoFileDiffJson from "../../../../e2e/fixtures/post-responses/aggregate-diff/repo-file.json";
import notCarriedJson from "../../../../e2e/fixtures/aggregate/not-carried-aggregate-view.json";
import notCarriedIncludedJson from "../../../../e2e/fixtures/sequences/not-carried-fleet/01-after-include.json";
import tmpfilesOwnerJson from "../../../../e2e/fixtures/aggregate/tmpfiles-owner-aggregate-view.json";
import rpmNeededJson from "../../../../e2e/fixtures/aggregate/rpm-needed-aggregate-view.json";
import rpmNeededIncludedJson from "../../../../e2e/fixtures/sequences/rpm-needed-fleet/01-after-include.json";
import groupsJson from "../../../__tests__/fixtures/system-tuning/aggregate.groups.json";
import machineStateJson from "../../../../e2e/fixtures/aggregate/machine-state-aggregate-view.json";
import machineStateIncludedJson from "../../../../e2e/fixtures/sequences/machine-state/01-after-include.json";
import syspurposeIncludedJson from "../../../../e2e/fixtures/sequences/machine-state/02-after-syspurpose-include.json";

/** The `aggregate-3` preset's view: three hosts, packages, configs, a unit. */
export const aggregate3View = aggregate3Json as unknown as AggregateViewResponse;
/** Three hosts' language environments and unmanaged files. */
export const softwareView = softwareJson as unknown as AggregateViewResponse;
/**
 * Twenty hosts: `jq` on 20/20, included on 15, 3 by an edit, and a
 * drop-in file the units section decides (`shadowed_by: "units"`).
 */
export const fleetRowsView = fleetRowsJson as unknown as AggregateViewResponse;
/**
 * Two hosts, `custom.repo` and its key on one only: Configuration rows the
 * repo toggle decides (`shadowed_by: "repositories"`).
 */
export const reposView = reposJson as unknown as AggregateViewResponse;
/** Two hosts with different content at one sysctl path: a tied winner. */
export const twoHostView = twoHostJson as unknown as AggregateViewResponse;
/** The two-host fleet with no selected version of its sysctl file. */
export const noSelectionView = noSelectionJson as unknown as AggregateViewResponse;

/**
 * Four hosts, `var-d` differing from the other three in every kind of
 * spec § 9.2's table: a repo file, two unmanaged paths (one with two
 * builds and a link, one with a build and a link), a language
 * environment, a unit's state, the tuned profile, the default target, a
 * file-context rule, an SELinux port label and a kernel argument.
 */
export const variantKindsView = variantKindsJson as unknown as AggregateViewResponse;
/**
 * Two hosts, flat, with `hugepages` typed as `hugepages=16 hugepages=1500`
 * over the hosts' two repeated values: `hugepagesz` and `nosmt` held the
 * same by both, `printk.time` bare on one and empty on the other, and
 * `opt`, whose selected value `opt=a"b` no spelling can write, so the
 * row is excluded (`kernel-arguments-aggregate`).
 */
export const kernelArgumentsView = kernelArgumentsJson as unknown as AggregateViewResponse;
/**
 * Three hosts holding `chronyd.service` enabled, disabled and masked: the
 * row keeps the enabled host and names each other state with its host.
 */
export const unitStatesView = unitStatesJson as unknown as AggregateViewResponse;
/**
 * Two hosts, flat: Configuration Files lists `/etc/app/a.conf` ahead of
 * `/etc/app/z.conf`, the one actionable variant item, and a drop-in with
 * two versions that the units section decides, the one row with versions
 * and no picker (`variants_without_picker` `{ config: 1 }`).
 */
export const bannerView = bannerJson as unknown as AggregateViewResponse;
/**
 * Three hosts (`ms-a`, `ms-b`, `ms-c`): `initiatorname.iscsi` captured on
 * `ms-a`, unread on `ms-b` and absent from `ms-c`, at `warn`;
 * `/etc/hostname` locked with each host's value; `syspurpose.json` one
 * version on two hosts and another on the third (`machine_state_varies`);
 * and the user `appsvc`, whose ids differ.
 */
export const machineStateView = machineStateJson as unknown as AggregateViewResponse;
/**
 * Two hosts, flat, with `bash` on both and `rhc` on one: excluded in the
 * package list and also a not-carried row, since it owns a unit enabled
 * there.
 */
export const notCarriedView = notCarriedJson as unknown as AggregateViewResponse;
/** The same fleet after `rhc` is included. */
export const notCarriedIncludedView =
  notCarriedIncludedJson as unknown as AggregateViewResponse;
/** Two hosts carrying one tmpfiles.d line whose user and group the image lacks. */
export const tmpfilesOwnerView = tmpfilesOwnerJson as unknown as AggregateViewResponse;
/**
 * Three hosts: `vendor-tool` needs an RPM (one host had it cached),
 * `vendor-agent` has one from the hosts' dnf cache, `openh264` installs
 * from a disabled repo and `httpd` by name.
 */
export const rpmNeededView = rpmNeededJson as unknown as AggregateViewResponse;
/** The same fleet after `vendor-tool` and `vendor-agent` are included. */
export const rpmNeededIncludedView =
  rpmNeededIncludedJson as unknown as AggregateViewResponse;
/** The machine-state fleet after the acknowledged include of `initiatorname.iscsi`. */
export const machineStateIncludedView =
  machineStateIncludedJson as unknown as AggregateViewResponse;
/** Then the acknowledged include of `syspurpose.json`, with its winning version. */
export const syspurposeIncludedView =
  syspurposeIncludedJson as unknown as AggregateViewResponse;

/** The diff of the variant-kinds fleet's two `vendor.repo` versions. */
export const repoFileDiff = repoFileDiffJson as unknown as AggregateDiffResponse;

/**
 * The groups endpoint's body (`/api/groups`), recorded from the real
 * handler by `system_tuning_fixtures_test`: the registry the fleet sidebar
 * is fed from.
 */
export const recordedGroups = groupsJson as SectionGroupMeta[];

/** Every row of `section`, flat or by zone. */
export function rowsOf(section: AggregateSection): AggregateItem[] {
  const zoned = section.zones
    ? [
        ...section.zones.consensus.items,
        ...section.zones.near_consensus.items,
        ...section.zones.divergent.items,
      ]
    : [];
  return [...(section.items ?? []), ...zoned];
}

/**
 * The one row of `view`'s `sectionId` whose display key matches `key`
 * (a package's `name`, a path or a unit), deep-copied so a test can
 * change it.
 */
export function recordedRow(
  view: AggregateViewResponse,
  sectionId: string,
  key: string,
): AggregateItem {
  const section = view.sections.find((s) => s.id === sectionId);
  if (!section) throw new Error(`no ${sectionId} section in the recording`);
  const found = rowsOf(section).filter((row) =>
    ("key" in row.item_id ? Object.values(row.item_id.key) : []).includes(key),
  );
  if (found.length !== 1) {
    throw new Error(`${found.length} ${sectionId} rows for ${key} in the recording`);
  }
  return structuredClone(found[0]);
}
