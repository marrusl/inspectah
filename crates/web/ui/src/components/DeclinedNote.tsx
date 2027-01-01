import type { DeclinedView } from "../api/types";
import { catalogSentence } from "../catalog/catalog";

/**
 * Why the export writes no command for a unit, under its row: the
 * catalog's sentence for the reason, then what to know before running the
 * commands, if anything, then each command on its own line. The row's box
 * names `id` in `aria-describedby`, so all of it is in that one element.
 */
export function DeclinedNote({
  id,
  testId,
  role,
  declined,
}: {
  id: string;
  testId: string;
  role?: "gridcell";
  declined: DeclinedView;
}) {
  return (
    <div
      id={id}
      data-testid={testId}
      role={role}
      className={`inspectah-decision-row__helper-text inspectah-unit-note inspectah-unit-declined inspectah-unit-declined--${declined.renders}`}
    >
      {catalogSentence(declined.reason)}
      {declined.warning && <div className="inspectah-unit-warning">{catalogSentence(declined.warning)}</div>}
      {declined.commands.map((command, i) => (
        <div key={i} className="inspectah-unit-command">
          <code>{command}</code>
        </div>
      ))}
    </div>
  );
}
