import { useEffect, useRef } from "react";
import { sectionHref } from "../components/sectionHref";

/** The section a session opens on when the URL names none it knows. */
export const DEFAULT_SECTION = "packages";

/** The section a `#<section>` hash names, or null for an empty hash. */
function sectionFromHash(hash: string): string | null {
  const raw = hash.startsWith("#") ? hash.slice(1) : hash;
  if (!raw) return null;
  try {
    return decodeURIComponent(raw);
  } catch {
    // A malformed escape names no section.
    return null;
  }
}

/**
 * The section to open on load: the one the URL's hash names, so a reload or
 * a pasted `#<section>` URL opens it. Checked against the section list by
 * `useSectionHistory` once that list has loaded.
 */
export function initialSectionFromHash(): string {
  return sectionFromHash(window.location.hash) ?? DEFAULT_SECTION;
}

/**
 * Keeps the URL's hash and the browser history in step with the section on
 * screen, so Back and Forward move between the sections the operator
 * visited. No router: section links stay `preventDefault`ed, and every
 * section change, however it was made, is recorded here as one history
 * entry.
 *
 * - A section change pushes `#<section>`; the first section on load, and a
 *   fallback from a section the list does not have, replace the entry in
 *   place instead, so Back never returns to a URL that only redirects.
 * - Back, Forward and a hash typed into the address bar (`popstate`,
 *   `hashchange`) call `onHistorySection`, which the app handles as it
 *   handles a sidebar click, focus included.
 * - `knownSections` is null until the section list loads; until then the
 *   URL's section is taken as given.
 */
export function useSectionHistory(
  activeSection: string,
  onHistorySection: (sectionId: string) => void,
  knownSections: readonly string[] | null,
): void {
  const knownRef = useRef(knownSections);
  knownRef.current = knownSections;
  const onHistoryRef = useRef(onHistorySection);
  onHistoryRef.current = onHistorySection;
  const activeRef = useRef(activeSection);
  activeRef.current = activeSection;
  /** The next recorded change replaces the current entry instead of adding one. */
  const replaceNextRef = useRef(true);

  useEffect(() => {
    if (sectionFromHash(window.location.hash) === activeSection) {
      replaceNextRef.current = false;
      return;
    }
    const url = sectionHref(activeSection);
    if (replaceNextRef.current) {
      window.history.replaceState(window.history.state, "", url);
    } else {
      window.history.pushState(null, "", url);
    }
    replaceNextRef.current = false;
  }, [activeSection]);

  useEffect(() => {
    if (knownSections === null || knownSections.includes(activeSection)) return;
    replaceNextRef.current = true;
    onHistoryRef.current(DEFAULT_SECTION);
  }, [knownSections, activeSection]);

  useEffect(() => {
    const follow = () => {
      const id = sectionFromHash(window.location.hash);
      const known = knownRef.current;
      if (id === null || (known !== null && !known.includes(id))) {
        // The entry names no section this session has: show the default
        // and write its hash over this entry, leaving Forward intact.
        if (activeRef.current === DEFAULT_SECTION) {
          window.history.replaceState(
            window.history.state,
            "",
            sectionHref(DEFAULT_SECTION),
          );
        } else {
          replaceNextRef.current = true;
          onHistoryRef.current(DEFAULT_SECTION);
        }
        return;
      }
      onHistoryRef.current(id);
    };
    window.addEventListener("popstate", follow);
    window.addEventListener("hashchange", follow);
    return () => {
      window.removeEventListener("popstate", follow);
      window.removeEventListener("hashchange", follow);
    };
  }, []);
}
