import { createContext, useCallback, useContext, useState } from "react";

/** How a fleet row's host counts are shown: host counts or percents. */
export type PrevalenceDisplayMode = "fraction" | "percent";

const CYCLE_ORDER: PrevalenceDisplayMode[] = ["fraction", "percent"];

export interface PrevalenceDisplayContextValue {
  mode: PrevalenceDisplayMode;
  cycle: () => void;
}

export const PrevalenceDisplayContext =
  createContext<PrevalenceDisplayContextValue>({
    mode: "fraction",
    cycle: () => {},
  });

/** Provide prevalence display state to the component tree. */
export function usePrevalenceDisplayState(): PrevalenceDisplayContextValue {
  const [mode, setMode] = useState<PrevalenceDisplayMode>("fraction");
  const cycle = useCallback(() => {
    setMode((prev) => {
      const idx = CYCLE_ORDER.indexOf(prev);
      return CYCLE_ORDER[(idx + 1) % CYCLE_ORDER.length];
    });
  }, []);
  return { mode, cycle };
}

/** Consume prevalence display context. */
export function usePrevalenceDisplay(): PrevalenceDisplayContextValue {
  return useContext(PrevalenceDisplayContext);
}
