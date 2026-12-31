import { useCallback, useState } from "react";

/**
 * The Export dialog's link to the Not carried group, on a single host and
 * a fleet: `review` opens Packages through `openSection` and asks
 * `NotCarriedGroup` to expand, scroll into view and take focus, by its
 * `reveal`; the group calls `onRevealed` once it has.
 */
export function useNotCarriedReveal(openSection: (sectionId: string) => void) {
  const [reveal, setReveal] = useState(false);
  const review = useCallback(() => {
    openSection("packages");
    setReveal(true);
  }, [openSection]);
  const onRevealed = useCallback(() => setReveal(false), []);
  return { reveal, review, onRevealed };
}
