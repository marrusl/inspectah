import { recordedBaselineSummary } from "./recordedRows";
import type { ViewResponse } from "../api/types";
import { mockStats } from "./mockStats";

/**
 * A complete view response with nothing in it: every field the server
 * always sends, each empty. Spread a test's fields over it. A partial
 * object cast to `ViewResponse` hides a field the server requires, which
 * is how a renamed or dropped field reads as an empty section.
 */
export function emptyView(overrides: Partial<ViewResponse> = {}): ViewResponse {
  return {
    packages: [],
    config_files: [],
    containerfile_preview: "",
    baseline_summary: recordedBaselineSummary(),
    stats: mockStats({ sections: [] }),
    generation: 1,
    autosave: { state: "none" },
    repo_groups: [],
    repo_owned: [],
    version_changes: [],
    unit_states: [],
    unit_dropins: [],
    mount_findings: [],
    manual_links: [],
    undetermined_installs: [],
    quadlets: [],
    flatpaks: [],
    declined_generated: [],
    cron_files: [],
    local_timers: [],
    sysctl: { state: "unavailable", reason: "not collected" },
    tuned: [],
    kernel_arguments: [],
    users_groups_decisions: [],
    local_user_delivery: "provisioning",
    credentials_in_image: { hashes: false, keys: false },
    image_users_without_login: [],
    package_groups: [],
    session_is_sensitive: false,
    not_carried_packages: [],
    not_carried_notice: null,
    machine_state: [],
    machine_state_steps: [],
    machine_state_notices: [],
    batch_exclude_targets: {},
    ...overrides,
  };
}
