import { recordedConfig, recordedBaselineSummary } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MainContent } from "../MainContent";
import type {
  Disposition,
  RefinedConfig,
  TriageTag,
  ViewResponse,
} from "../../api/types";
import { mockStats } from "../../test-utils/mockStats";

const TRIAGE: TriageTag = {
  triage: { mode: "single_host", investigate: null },
  primary_reason: "config_unowned",
  annotations: [],
};

const ADVISORY_PATH = "/etc/init.d/legacy-app";
const RATIONALE = "sysvinit script — port to a systemd unit";
const PLAIN_PATH = "/etc/httpd/conf/httpd.conf";

const ADVISORY: Disposition = {
  kind: "informational",
  advisory: { advisory_type: "modernization",
  rationale: RATIONALE,
}
};

function makeConfig(path: string, disposition: Disposition): RefinedConfig {
  return {
    ...recordedConfig(),
    entry: { ...recordedConfig().entry, path, kind: "unowned", category: "other", content: "", package: null, disposition },
    triage: TRIAGE,
  };
}

function view(config_files: RefinedConfig[]): ViewResponse {
  return {
    packages: [],
    config_files,
    containerfile_preview: "",
    baseline_summary: recordedBaselineSummary(),
    stats: mockStats(),
    generation: 0,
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
  };
}

const props = {
  activeSection: "configs",
  loading: false,
  sections: null,
  onViewUpdate: vi.fn(),
  onMutationError: vi.fn(),
  sectionSearchOpen: false,
  onSectionSearchClose: vi.fn(),
};

describe("config advisories in the refine web UI", () => {
  beforeEach(() => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve({ ok: true, json: () => Promise.resolve({ ids: [] }) }),
      ),
    );
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("shows a config advisory with its rationale and no toggle", () => {
    render(
      <MainContent {...props} viewData={view([makeConfig(ADVISORY_PATH, ADVISORY)])} />,
    );
    const row = screen.getByTestId(`decision-item-configs:${ADVISORY_PATH}`);
    expect(row.getAttribute("data-disposition")).toBe("informational");
    expect(screen.getByText(RATIONALE)).toBeInTheDocument();
    expect(screen.queryByRole("checkbox")).toBeNull();
  });

  it("does not claim everything is excluded when the only findings are advisories", () => {
    // `is_included()` is false for an advisory, so the old all-excluded check
    // counted a host whose sole config finding was a modernization advisory as
    // "the user excluded everything" and replaced the list with an empty state
    // — hiding the finding entirely.
    render(
      <MainContent {...props} viewData={view([makeConfig(ADVISORY_PATH, ADVISORY)])} />,
    );
    expect(screen.queryByTestId("config-all-excluded")).toBeNull();
    expect(
      screen.getByTestId(`decision-item-configs:${ADVISORY_PATH}`),
    ).toBeInTheDocument();
  });

  it("keeps the advisory visible when every actionable config is excluded", () => {
    render(
      <MainContent
        {...props}
        viewData={view([
          makeConfig(ADVISORY_PATH, ADVISORY),
          makeConfig(PLAIN_PATH, { kind: "decided", include: false, edited: false }),
        ])}
      />,
    );
    expect(screen.queryByTestId("config-all-excluded")).toBeNull();
    expect(screen.getByText(RATIONALE)).toBeInTheDocument();
  });

  it("still reports all-excluded when every config is an excluded decision", () => {
    render(
      <MainContent
        {...props}
        viewData={view([makeConfig(PLAIN_PATH, { kind: "decided", include: false, edited: false })])}
      />,
    );
    expect(screen.getByTestId("config-all-excluded")).toBeInTheDocument();
  });

  it("matches the section search against the advisory text a row shows", async () => {
    const user = userEvent.setup();
    const carry = {
      ...makeConfig("/etc/link.conf", { kind: "decided", include: true, edited: false }),
      advisories: [{ key: "cross_tree_symlink" }],
    };
    render(
      <MainContent
        {...props}
        sectionSearchOpen={true}
        viewData={view([makeConfig(ADVISORY_PATH, ADVISORY), makeConfig(PLAIN_PATH, { kind: "decided", include: true, edited: false }), carry])}
      />,
    );
    const input = screen.getByLabelText("Filter section items");

    // The informational advisory's label.
    await user.type(input, "modernization");
    expect(screen.getByTestId(`decision-item-configs:${ADVISORY_PATH}`)).toBeInTheDocument();
    expect(screen.queryByTestId(`decision-item-configs:${PLAIN_PATH}`)).toBeNull();
    expect(screen.queryByTestId("decision-item-configs:/etc/link.conf")).toBeNull();

    // A carry advisory's catalog label, then a fragment of its sentence.
    await user.clear(input);
    await user.type(input, "cross-tree");
    expect(screen.getByTestId("decision-item-configs:/etc/link.conf")).toBeInTheDocument();
    expect(screen.queryByTestId(`decision-item-configs:${ADVISORY_PATH}`)).toBeNull();

    await user.clear(input);
    await user.type(input, "points into another tree");
    expect(screen.getByTestId("decision-item-configs:/etc/link.conf")).toBeInTheDocument();
    expect(screen.queryByTestId(`decision-item-configs:${PLAIN_PATH}`)).toBeNull();
  });
});
