import type { DeclinedView, FindingNoteView } from "../api/types";
import { catalogSentence } from "../catalog/catalog";
import { noteWarnings } from "./unitOutcome";

/**
 * The catalog's sentence for the reason, then what to know before running
 * the commands, if anything, then each command on its own line.
 */
function NoteBody({ note }: { note: DeclinedView | FindingNoteView }) {
  return (
    <>
      {catalogSentence(note.reason)}
      {noteWarnings(note).map((warning) => (
        <div key={warning.kind} className="inspectah-unit-warning">
          {catalogSentence(warning)}
        </div>
      ))}
      {note.commands.map((command, i) => (
        <div key={i} className="inspectah-unit-command">
          <code>{command}</code>
        </div>
      ))}
    </>
  );
}

/**
 * Why the export writes no command for a unit, under its row. The row's box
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
      <NoteBody note={declined} />
    </div>
  );
}

/**
 * What a row with no box says, under it. The row names `id` in
 * `aria-describedby`, so all of it is in that one element.
 */
export function FindingNote({ id, testId, note }: { id: string; testId: string; note: FindingNoteView }) {
  return (
    <div
      id={id}
      data-testid={testId}
      role="gridcell"
      className="inspectah-decision-row__helper-text inspectah-unit-note"
    >
      <NoteBody note={note} />
    </div>
  );
}
