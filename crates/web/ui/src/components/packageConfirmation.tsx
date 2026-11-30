// The `warn` confirmation's wording for a package: a package is at `warn`
// only for `unknown_provenance`, a package no carried repo serves (spec
// § 9.1). One wording for every place a package is included.

import { catalogSentence } from "../catalog/catalog";
import type { DispositionConfirmation } from "./DispositionControl";

/** The confirmation for including the package `nameArch`. */
export function packageWarnConfirmation(nameArch: string): DispositionConfirmation {
  return {
    title: "Include a package with no repo source?",
    body: (
      <>
        <p>
          <code>{nameArch}</code>
        </p>
        <p>{catalogSentence({ kind: "unknown_provenance" })}</p>
      </>
    ),
  };
}
