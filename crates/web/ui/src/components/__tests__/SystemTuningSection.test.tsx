import { decidedRow, recordedTuned } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, within } from "@testing-library/react";
// Rendered with a real pending guard, as its owner supplies one in the app.
import { SystemTuningSectionWithGuard as SystemTuningSection } from "../../test-utils/withPendingGuard";
import { recordedView } from "../../__tests__/fixtures/recorded";
import { catalogLabel, catalogSentence } from "../../catalog/catalog";
import type {
  KernelArgumentDto,
  SysctlFileDto,
  SysctlViewDto,
  TunedDecisionDto,
  TriageTag,
} from "../../api/types";

// --- Mock fetch globally ---
const mockFetch = vi.fn();
beforeEach(() => {
  mockFetch.mockReset();
  vi.stubGlobal("fetch", mockFetch);
});
afterEach(() => {
  vi.restoreAllMocks();
});

// --- Test data helpers ---

function makeTunedTriage(): TriageTag {
  return {
    triage: { mode: "single_host" as const, site: null },
    primary_reason: "tuned_non_default_profile" as TriageTag["primary_reason"],
    annotations: [],
  };
}

function makeTuned(
  overrides: Partial<TunedDecisionDto> = {},
): TunedDecisionDto {
  return {
    ...recordedTuned(),
    active_profile: "throughput-performance",
    triage: makeTunedTriage(),
    ...decidedRow(true),
    ...overrides,
  };
}

const FILE: SysctlFileDto = {
  path: "/etc/sysctl.d/50-x.conf",
  dir: "etc",
  body: { kind: "mask" },
  config_path: "/etc/sysctl.d/50-x.conf",
};

function hostView(files: SysctlFileDto[]): SysctlViewDto {
  return {
    state: "host",
    explanation: { state: "resolved", settings: [], drift: [] },
    vendor_replacements: [],
    not_carried: [],
    as_written: [],
    files,
    tuned_active: null,
  };
}

const defaultProps = {
  sysctl: hostView([]),
  tuned: [] as TunedDecisionDto[],
  onViewUpdate: vi.fn(),
  onMutationError: vi.fn(),
};

const EMPTY = "No system tuning detected.";

// --- Tests ---

describe("SystemTuningSection", () => {
  it("shows the empty state only with no tuned rows and no sysctl files", () => {
    render(<SystemTuningSection {...defaultProps} />);
    expect(screen.getByTestId("system-tuning-section")).toBeInTheDocument();
    expect(screen.getByText(EMPTY)).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Sysctl" })).toBeNull();
  });

  it("shows the sysctl panel for a host with files and no tuned rows", () => {
    render(<SystemTuningSection {...defaultProps} sysctl={hostView([FILE])} />);
    expect(screen.queryByText(EMPTY)).toBeNull();
    expect(screen.getByRole("region", { name: "Sysctl" })).toBeInTheDocument();
    expect(screen.queryByTestId("tuned-section")).toBeNull();
  });

  it("shows the tuned rows and the panel independently", () => {
    render(
      <SystemTuningSection
        {...defaultProps}
        sysctl={hostView([FILE])}
        tuned={[makeTuned()]}
      />,
    );
    expect(screen.getByText("Tuned Profiles")).toBeInTheDocument();
    expect(screen.getByTestId("tuned-section")).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Sysctl" })).toBeInTheDocument();
  });

  it("shows tuned rows beside a host with no sysctl files, without the empty state", () => {
    render(<SystemTuningSection {...defaultProps} tuned={[makeTuned()]} />);
    expect(screen.getByTestId("tuned-section")).toBeInTheDocument();
    expect(screen.queryByText(EMPTY)).toBeNull();
  });

  it.each<[string, SysctlViewDto]>([
    ["unavailable", { state: "unavailable", reason: "degraded: sysctl -a failed" }],
    ["aggregate", { state: "aggregate" }],
  ])("always renders the %s line, even with nothing else", (_name, sysctl) => {
    render(<SystemTuningSection {...defaultProps} sysctl={sysctl} />);
    expect(screen.queryByText(EMPTY)).toBeNull();
    expect(screen.getByRole("region", { name: "Sysctl" })).toBeInTheDocument();
  });

  describe("kernel argument rows", () => {
    /** The recorded argument-rows host: `hugepages` typed, `opt` unwritable. */
    const rows = (): KernelArgumentDto[] => recordedView("kernel-arguments").kernel_arguments;

    it("lists one row per argument under its own heading, with no empty state", () => {
      render(<SystemTuningSection {...defaultProps} kernelArguments={rows()} />);
      expect(screen.queryByText(EMPTY)).toBeNull();
      expect(screen.getByText("Kernel Arguments")).toBeInTheDocument();
      for (const name of ["hugepagesz", "hugepages", "nosmt", "opt"]) {
        expect(screen.getByTestId(`kernel-argument-${name}`)).toBeInTheDocument();
      }
    });

    it("names each switch by its argument", () => {
      render(<SystemTuningSection {...defaultProps} kernelArguments={rows()} />);
      expect(screen.getByRole("checkbox", { name: "Include hugepages" })).toBeChecked();
      expect(screen.getByRole("checkbox", { name: "Include nosmt" })).toBeChecked();
    });

    it("shows the host's text whole, and a typed value with its label beside it", () => {
      render(<SystemTuningSection {...defaultProps} kernelArguments={rows()} />);
      const row = screen.getByTestId("kernel-argument-hugepages");
      const host = within(row).getByText("hugepages=4 hugepages=1500");
      const typed = within(row).getByText("hugepages=8 hugepages=1500");
      expect(within(row).getByText(catalogLabel("typed_value", "reason"))).toBeInTheDocument();
      for (const text of [host, typed]) {
        expect(text.className).toContain("inspectah-kernel-argument__value");
      }
      const plain = screen.getByTestId("kernel-argument-hugepagesz");
      expect(within(plain).getByText("hugepagesz=1G hugepagesz=2M")).toBeInTheDocument();
      expect(within(plain).queryByText(catalogLabel("typed_value", "reason"))).toBeNull();
    });

    it("shows an unavailable row's label and sentence in place of its switch", () => {
      render(<SystemTuningSection {...defaultProps} kernelArguments={rows()} />);
      const row = screen.getByTestId("kernel-argument-opt");
      expect(within(row).queryByRole("checkbox")).toBeNull();
      expect(
        within(row).getByText(catalogLabel("unwritable_kernel_argument", "reason")),
      ).toBeInTheDocument();
      expect(
        within(row).getByText(catalogSentence({ kind: "unwritable_kernel_argument" })),
      ).toBeInTheDocument();
      expect(within(row).getByRole("button", { name: "Edit opt value" })).toBeInTheDocument();
    });
  });
});
