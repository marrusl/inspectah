import { useCallback, useEffect, useState } from "react";

/** How long an announcement stays, for screen readers to read it. */
export const ANNOUNCEMENT_CLEAR_MS = 5000;

export interface LiveAnnouncement {
  text: string;
  /**
   * Key the live region's child with this, so each announcement is new
   * content even when its text repeats: a live region speaks only when it
   * changes.
   */
  id: number;
}

/**
 * A message for a persistent live region, cleared after
 * `ANNOUNCEMENT_CLEAR_MS`. Each message restarts the clear timer, so an
 * older message's timer never blanks a newer one.
 */
export function useLiveAnnouncement(): [LiveAnnouncement, (text: string) => void] {
  const [announcement, setAnnouncement] = useState<LiveAnnouncement>({
    text: "",
    id: 0,
  });
  const announce = useCallback(
    (text: string) => setAnnouncement((prev) => ({ text, id: prev.id + 1 })),
    [],
  );

  useEffect(() => {
    if (!announcement.text) return;
    const timer = setTimeout(
      () => setAnnouncement((prev) => ({ ...prev, text: "" })),
      ANNOUNCEMENT_CLEAR_MS,
    );
    return () => clearTimeout(timer);
  }, [announcement]);

  return [announcement, announce];
}
