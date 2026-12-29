import { useRef } from "react";
import { HelperText, HelperTextItem } from "@patternfly/react-core";
import type { CrontabControls } from "../hooks/useCrontabControls";
import { useFocusReturn } from "../hooks/useFocusReturn";
import {
  DispositionControl,
  type DispositionControlHandle,
} from "./DispositionControl";
import type { CrontabSwitchRow } from "./crontabs";

export interface CrontabSwitchProps {
  row: CrontabSwitchRow;
  controls: CrontabControls;
  /** The id of what the row says the image does with the crontab. */
  describedBy: string;
}

/** A personal crontab's switch and, under its row, its last failed request. */
export function CrontabSwitch({ row, controls, describedBy }: CrontabSwitchProps) {
  const controlRef = useRef<DispositionControlHandle>(null);
  const pending = controls.isPending(row.path);
  const failure = controls.failure(row.path);
  const returnFocus = useFocusReturn(pending, () => controlRef.current?.focus());

  return (
    <>
      <DispositionControl
        ref={controlRef}
        disposition={row.disposition}
        level={row.level}
        advisories={row.advisories}
        itemId={{ kind: "CronJob", key: { path: row.path } }}
        label={`Carry ${row.host_path}`}
        pending={pending}
        describedBy={describedBy}
        onChange={(include, acknowledged) => {
          returnFocus();
          controls.setInclude(row.path, include, acknowledged);
        }}
      />
      {/* One live region per row, in the page for as long as the row is, so
          a failure that lands later is announced once. */}
      <HelperText
        isLiveRegion
        className="inspectah-context-row__failure"
        data-testid={`crontab-failure-${row.path}`}
      >
        {failure && (
          <HelperTextItem variant={failure.kind === "failed" ? "error" : "default"}>
            {failure.text}
          </HelperTextItem>
        )}
      </HelperText>
    </>
  );
}
