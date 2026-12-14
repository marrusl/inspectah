import { HelperText, HelperTextItem, Label } from "@patternfly/react-core";
import type { KernelArgumentDto } from "../api/types";
import { catalogLabel } from "../catalog/catalog";
import { DispositionControl } from "./DispositionControl";
import { KernelArgumentEditor } from "./KernelArgumentEditor";
import type { KernelArgumentControls } from "../hooks/useKernelArgumentControls";

export interface KernelArgumentSectionProps {
  /** The view's `kernel_arguments`, in tally order. */
  rows: readonly KernelArgumentDto[];
  /** Requests and their failures, owned by a component that outlives this one. */
  controls: KernelArgumentControls;
}

/**
 * A single host's operator kernel arguments, one row each (kernel
 * argument rows spec § 7, Single host): the include switch, the host's
 * argument as written, a typed value with its label beside it, and the
 * editor. A row whose selection cannot be written shows the reason in
 * place of its switch; typing a writable value brings the switch back.
 */
export function KernelArgumentSection({ rows, controls }: KernelArgumentSectionProps) {
  return (
    <div className="inspectah-service-section" data-testid="kernel-argument-section">
      {rows.map((row) => {
        const pending = controls.isPending(row.name);
        const typed = row.selected.typed !== undefined;
        const includeFailure = controls.includeFailure(row.name);
        return (
          <div
            key={row.name}
            data-testid={`kernel-argument-${row.name}`}
            className="inspectah-decision-row inspectah-kernel-argument"
          >
            <div className="inspectah-decision-row__main">
              <DispositionControl
                disposition={row.disposition}
                level={row.level}
                advisories={[]}
                itemId={{ kind: "KernelArgument", key: { name: row.name } }}
                label={`Include ${row.name}`}
                pending={pending}
                readOnly={row.selected.unavailable !== undefined}
                onChange={(include) => controls.setInclude(row.name, include)}
              />
              <span className="inspectah-kernel-argument__values">
                <code className="inspectah-kernel-argument__value">{row.observed.text}</code>
                {typed && (
                  <span className="inspectah-kernel-argument__typed">
                    <code className="inspectah-kernel-argument__value">
                      {row.selected.text}
                    </code>
                    <Label color="purple" isCompact>
                      {catalogLabel("typed_value", "reason")}
                    </Label>
                  </span>
                )}
              </span>
              <KernelArgumentEditor
                name={row.name}
                selection={row.selected}
                pending={pending}
                failure={controls.editFailure(row.name)}
                keptDraft={controls.keptDraft(row.name)}
                onApply={(content) => controls.applyEdit(row.name, content)}
                onDiscard={(hash, draft) => controls.discard(row.name, hash, draft)}
                onDismiss={() => controls.dismissEditFailure(row.name)}
              />
            </div>
            {/* One live region per row, in the page for as long as the row
                is, so a failure that lands later is announced once. */}
            <HelperText isLiveRegion data-testid={`kernel-argument-failure-${row.name}`}>
              {includeFailure && (
                <HelperTextItem variant="error">{includeFailure}</HelperTextItem>
              )}
            </HelperText>
          </div>
        );
      })}
    </div>
  );
}
