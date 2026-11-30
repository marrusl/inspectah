import { decidedRow } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, within } from "@testing-library/react";
import { ConfigDetail } from "../ConfigDetail";
import { ContextItem } from "../ContextItem";
import { UnmanagedFileList } from "../UnmanagedFileList";
import { ServiceSectionWithGuard as ServiceSection } from "../../test-utils/withPendingGuard";
import type {
  ContextItem as ContextItemType,
  DropInDecisionDto,
  PathRecord,
  RefinedConfig,
  TriageTag,
  UnmanagedFileItem,
} from "../../api/types";

// § 7 of the carried-file ownership spec: each carried row shows the
// scan's host record (owner, group, mode and the clamp) read-only, and
// says so when the scan recorded nothing.

const CLAMPED: PathRecord = {
  kind: "file",
  host: {
    state: "recorded",
    owner: { kind: "named", name: "root", id: 0 },
    group: { kind: "named", name: "wheel", id: 10 },
    mode: "0666",
  },
  clamp: { mode: "0664", reason: "world_writable_under_etc" },
};

const PLAIN: PathRecord = {
  kind: "file",
  host: {
    state: "recorded",
    owner: { kind: "named", name: "appsvc", id: 985 },
    group: { kind: "named", name: "named", id: 25 },
    mode: "0640",
  },
};

const CLAMPED_TEXT = "On the source host: owner root (0), group wheel (10), mode 0666";
const PLAIN_TEXT = "On the source host: owner appsvc (985), group named (25), mode 0640";
const NOT_RECORDED_TEXT = "On the source host: ownership not recorded";

/** The ownership detail holds text only: nothing in it edits anything. */
function expectReadOnly(el: HTMLElement) {
  expect(within(el).queryAllByRole("button")).toHaveLength(0);
  expect(within(el).queryAllByRole("checkbox")).toHaveLength(0);
  expect(within(el).queryAllByRole("textbox")).toHaveLength(0);
  expect(within(el).queryAllByRole("radio")).toHaveLength(0);
  expect(el.querySelectorAll("input, select, textarea, button")).toHaveLength(0);
}

const TRIAGE: TriageTag = {
  triage: { mode: "single_host", baseline: null },
  primary_reason: "config_modified",
  annotations: [],
};

function config(ownership?: PathRecord): RefinedConfig {
  return {
    level: "plain",
    advisories: [],
    entry: {
      path: "/etc/app.conf",
      kind: "unowned",
      category: "other",
      content: "x=1\n",
      rpm_va_flags: null,
      package: null,
      diff_against_rpm: null,
      disposition: { kind: "decided", include: true, edited: false },
      aggregate: null,
    },
    triage: TRIAGE,
    ...(ownership ? { ownership } : {}),
  };
}

describe("host ownership on a config row (repository and GPG key rows too)", () => {
  it("shows the host owner, group and mode, and the clamp", () => {
    render(<ConfigDetail config={config(CLAMPED)} />);
    const detail = screen.getByTestId("host-ownership-config");
    expect(detail).toHaveTextContent(CLAMPED_TEXT);
    expect(detail).toHaveTextContent(
      "Mode narrowed from 0666 to 0664 by the scan (world-writable under /etc)",
    );
    // The plan can narrow it further (a group that falls back loses its
    // bits), so the detail claims nothing about the image's mode.
    expect(detail.textContent).not.toMatch(/image/i);
    expectReadOnly(detail);
  });

  it("says nothing of a clamp the scan did not record", () => {
    render(<ConfigDetail config={config(PLAIN)} />);
    const detail = screen.getByTestId("host-ownership-config");
    expect(detail).toHaveTextContent(PLAIN_TEXT);
    expect(detail.textContent).not.toMatch(/narrowed/);
  });

  it("says the ownership was not recorded when the field is absent", () => {
    render(<ConfigDetail config={config()} />);
    const detail = screen.getByTestId("host-ownership-config");
    expect(detail).toHaveTextContent(NOT_RECORDED_TEXT);
    expectReadOnly(detail);
  });
});

describe("host ownership text for each record kind", () => {
  it("names an account the host has no name for by its id", () => {
    render(
      <ConfigDetail
        config={config({
          kind: "file",
          host: {
            state: "recorded",
            owner: { kind: "unnamed", id: 4242 },
            group: { kind: "unnamed", id: 4343, host_name: "Bad Name" },
            mode: "0600",
          },
        })}
      />,
    );
    expect(screen.getByTestId("host-ownership-config")).toHaveTextContent(
      "On the source host: owner 4242 (no name on the host), group Bad Name (4343), mode 0600",
    );
  });

  it("says why a stat that failed recorded nothing", () => {
    render(
      <ConfigDetail
        config={config({
          kind: "directory",
          host: { state: "unknown", reason: "permission denied" },
        })}
      />,
    );
    expect(screen.getByTestId("host-ownership-config")).toHaveTextContent(
      "On the source host: ownership could not be read (permission denied)",
    );
  });

  it("says a symbolic link carries no ownership", () => {
    render(<ConfigDetail config={config({ kind: "symlink" })} />);
    expect(screen.getByTestId("host-ownership-config")).toHaveTextContent(
      "On the source host: a symbolic link, whose own owner is not carried",
    );
  });
});

describe("host ownership on a firewall zone row", () => {
  const zone = (ownership: PathRecord | null | undefined): ContextItemType => ({
    id: "public",
    title: "public",
    subtitle: "services: ssh",
    detail: "<zone/>",
    searchable_text: "public ssh",
    ...(ownership !== undefined ? { ownership } : {}),
  });

  it("shows the record on a zone row", () => {
    render(<ContextItem item={zone(CLAMPED)} />);
    const detail = screen.getByTestId("host-ownership-context-public");
    expect(detail).toHaveTextContent(CLAMPED_TEXT);
    expect(detail).toHaveTextContent("narrowed from 0666 to 0664");
    expectReadOnly(detail);
  });

  it("says the ownership was not recorded on a zone row the scan has no record for", () => {
    render(<ContextItem item={zone(null)} />);
    expect(screen.getByTestId("host-ownership-context-public")).toHaveTextContent(
      NOT_RECORDED_TEXT,
    );
  });

  it("shows nothing on a row that is not a carried file", () => {
    render(<ContextItem item={zone(undefined)} />);
    expect(screen.queryByTestId("host-ownership-context-public")).toBeNull();
    expect(screen.queryByText(/On the source host/)).toBeNull();
  });
});

describe("host ownership on a drop-in row", () => {
  const PATH = "/etc/systemd/system/sshd.service.d/override.conf";
  const DROPIN_TRIAGE: TriageTag = {
    triage: { mode: "single_host", site: null },
    primary_reason: "service_drop_in_present",
    annotations: [],
  };
  const dropin = (ownership?: PathRecord): DropInDecisionDto => ({
    unit: "sshd.service",
    path: PATH,
    triage: DROPIN_TRIAGE,
    ...decidedRow(true),
    config_paths: [PATH],
    ...(ownership ? { ownership } : {}),
  });
  const props = {
    services: [],
    mountFindings: [],
    manualLinks: [],
    undeterminedInstalls: [],
    onViewUpdate: vi.fn(),
    onMutationError: vi.fn(),
  };

  beforeEach(() => {
    vi.stubGlobal("fetch", vi.fn());
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("shows the record", () => {
    render(<ServiceSection {...props} dropins={[dropin(PLAIN)]} />);
    const row = screen.getByTestId(`dropin-item-${PATH}`);
    const detail = within(row).getByTestId(`host-ownership-dropin-${PATH}`);
    expect(detail).toHaveTextContent(PLAIN_TEXT);
    expectReadOnly(detail);
  });

  it("says the ownership was not recorded", () => {
    render(<ServiceSection {...props} dropins={[dropin()]} />);
    expect(screen.getByTestId(`host-ownership-dropin-${PATH}`)).toHaveTextContent(
      NOT_RECORDED_TEXT,
    );
  });
});

describe("host ownership on an unmanaged file row", () => {
  const PATH = "/opt/app/bin/tool";
  const item = (ownership?: PathRecord): UnmanagedFileItem => ({
    path: PATH,
    size: 1024,
    is_var_path: false,
    ...decidedRow(true),
    provenance: {
      file_type: "elf_binary",
      last_modified: 1700000000,
      uid: 0,
      gid: 0,
      permissions: "0755",
      mutability: false,
      writable_mount: false,
      service_working_dir: false,
    },
    ...(ownership ? { ownership } : {}),
  });
  const renderList = (ownership?: PathRecord) =>
    render(
      <UnmanagedFileList
        groups={[{ directory: "/opt/app/bin", items: [item(ownership)] }]}
        onToggleItem={vi.fn()}
        onToggleGroup={vi.fn()}
        isPending={false}
      />,
    );

  it("shows the record", () => {
    renderList(CLAMPED);
    const row = screen.getByTestId(`unmanaged-item-${PATH}`);
    const detail = within(row).getByTestId(`host-ownership-unmanaged-${PATH}`);
    expect(detail).toHaveTextContent(CLAMPED_TEXT);
    expect(detail).toHaveTextContent("narrowed from 0666 to 0664");
    expectReadOnly(detail);
  });

  it("says the ownership was not recorded", () => {
    renderList();
    expect(
      screen.getByTestId(`host-ownership-unmanaged-${PATH}`),
    ).toHaveTextContent(NOT_RECORDED_TEXT);
  });
});
