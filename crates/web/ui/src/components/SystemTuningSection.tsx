import type {
  KernelArgumentDto,
  SysctlViewDto,
  TunedDecisionDto,
  ViewResponse,
} from "../api/types";
import { SysctlPanel } from "./SysctlPanel";
import { TunedSection } from "./TunedSection";
import { KernelArgumentSection } from "./KernelArgumentSection";
import type { PendingGuard } from "../hooks/usePendingGuard";
import type { KernelArgumentControls } from "../hooks/useKernelArgumentControls";

export interface SystemTuningSectionProps {
  sysctl: SysctlViewDto;
  tuned: TunedDecisionDto[];
  onViewUpdate: (view: ViewResponse) => void;
  onMutationError: (err: Error) => void;
  /** Opens the Configuration Files row for a sysctl file. */
  onNavigateToConfig?: (configPath: string) => void;
  /** Tuned requests in flight, owned by a component that outlives this one. */
  tunedGuard: PendingGuard;
  /** The single host's kernel argument rows; empty on a fleet. */
  kernelArguments: readonly KernelArgumentDto[];
  /** Kernel argument requests and failures, owned by a component that outlives this one. */
  kernelArgumentControls: KernelArgumentControls;
}

/** A sub-heading of the section. */
function SubHeading({ children }: { children: string }) {
  return (
    <h3
      style={{
        fontSize: "var(--pf-t--global--font--size--sm)",
        fontWeight: 600,
        opacity: 0.7,
        padding:
          "var(--pf-t--global--spacer--sm) var(--pf-t--global--spacer--md)",
        margin: 0,
      }}
    >
      {children}
    </h3>
  );
}

/** The rule between two parts of the section. */
function Separator() {
  return (
    <hr
      style={{
        border: "none",
        borderTop: "1px solid var(--pf-t--global--border--color--default)",
        margin:
          "var(--pf-t--global--spacer--sm) var(--pf-t--global--spacer--md)",
      }}
    />
  );
}

/**
 * The tuned decision rows, the kernel argument rows below them, and the
 * read-only sysctl panel, each shown on its own data. The empty state
 * appears only when there is no tuned row, no kernel argument and no
 * sysctl file (spec § 5.6); an aggregate or unavailable sysctl view always
 * shows its line.
 */
export function SystemTuningSection({
  sysctl,
  tuned,
  onViewUpdate,
  onMutationError,
  onNavigateToConfig,
  tunedGuard,
  kernelArguments,
  kernelArgumentControls,
}: SystemTuningSectionProps) {
  const hasTuned = tuned.length > 0;
  const hasArguments = kernelArguments.length > 0;
  const showPanel = sysctl.state !== "host" || sysctl.files.length > 0;

  if (!hasTuned && !hasArguments && !showPanel) {
    return (
      <div
        className="inspectah-service-section"
        data-testid="system-tuning-section"
      >
        <p style={{ padding: "var(--pf-t--global--spacer--md)", opacity: 0.6 }}>
          No system tuning detected.
        </p>
      </div>
    );
  }

  return (
    <div data-testid="system-tuning-section">
      {hasTuned && (
        <>
          <SubHeading>Tuned Profiles</SubHeading>
          <TunedSection
            tuned={tuned}
            onViewUpdate={onViewUpdate}
            onMutationError={onMutationError}
            pendingGuard={tunedGuard}
          />
        </>
      )}
      {hasTuned && hasArguments && <Separator />}
      {hasArguments && (
        <>
          <SubHeading>Kernel Arguments</SubHeading>
          <KernelArgumentSection rows={kernelArguments} controls={kernelArgumentControls} />
        </>
      )}
      {(hasTuned || hasArguments) && showPanel && <Separator />}
      {showPanel && (
        <SysctlPanel sysctl={sysctl} onNavigateToConfig={onNavigateToConfig} />
      )}
    </div>
  );
}
