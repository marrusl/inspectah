/**
 * A reason the server wrote, under its row. The text is shown as given:
 * never composed, rephrased or parsed here.
 */
export function RowNote({
  id,
  testId,
  className,
  text,
}: {
  id: string;
  testId: string;
  className?: string;
  text: string;
}) {
  return (
    <div
      id={id}
      data-testid={testId}
      className={`inspectah-decision-row__helper-text inspectah-unit-note${className ? ` ${className}` : ""}`}
    >
      {text}
    </div>
  );
}
