import { describe, expect, it } from "vitest";
import type {
  RepoControl,
  RepoGroupInfo,
  RepoOwnedEntry,
  RepoOwnedExport,
} from "../../api/types";
import { ApiError } from "../../api/types";
import {
  hasRepoSwitch,
  inventoryRefusalText,
  owningSwitch,
  ownedStateWord,
  repoCountText,
  repoFailure,
  repoNoControlText,
  repoOwnedExplanation,
  repoNameOrUnknown,
  repoSwitchChecked,
  UNKNOWN_REPO_NAME,
} from "../repoControl";
import excluded from "../../__tests__/fixtures/system-tuning/repos-excluded.view.json";
import scanned from "../../__tests__/fixtures/system-tuning/repos.view.json";

function repo(overrides: Partial<RepoGroupInfo>): RepoGroupInfo {
  return {
    section_id: "custom",
    provenance: "verified",
    is_distro: false,
    tier: "third_party",
    package_count: 2,
    listed_count: 2,
    listed_included: 2,
    dependency_count: 0,
    control: "full",
    kept: true,
    carriage_count: 2,
    carriage_included: 2,
    owns: [],
    ...overrides,
  };
}

/** The recorded rows, by section id. */
function recordedRow(
  view: { repo_groups: unknown[] },
  id: string,
): RepoGroupInfo {
  const row = (view.repo_groups as RepoGroupInfo[]).find(
    (r) => r.section_id === id,
  );
  if (!row) throw new Error(`no recorded row ${id}`);
  return row;
}

function recordedEntry(
  view: { repo_owned: unknown[] },
  destination: string,
): RepoOwnedEntry {
  const entry = (view.repo_owned as RepoOwnedEntry[]).find(
    (e) => e.destination === destination,
  );
  if (!entry) throw new Error(`no recorded entry ${destination}`);
  return entry;
}

describe("the repo switch (spec § 5.5, T8)", () => {
  // control, kept, carriage i/n, members i/n -> shown, checked
  const table: Array<
    [string, Partial<RepoGroupInfo>, boolean, boolean]
  > = [
    ["no control", { control: "none" }, false, false],
    [
      "zero members, kept, all carried",
      { listed_count: 0, listed_included: 0 },
      true,
      true,
    ],
    [
      "zero members, not kept, nothing carried",
      {
        listed_count: 0,
        listed_included: 0,
        kept: false,
        carriage_included: 0,
      },
      true,
      false,
    ],
    [
      "zero members, not kept, a file kept by another repo",
      {
        listed_count: 0,
        listed_included: 0,
        kept: false,
        carriage_included: 1,
      },
      true,
      false,
    ],
    [
      "members all included, not kept",
      { kept: false, carriage_included: 0 },
      true,
      false,
    ],
    [
      "kept with carriage incomplete",
      { carriage_included: 1 },
      true,
      false,
    ],
    [
      "kept, a listed package excluded",
      { listed_included: 1 },
      true,
      true,
    ],
    [
      "kept, every listed package excluded",
      { listed_included: 0 },
      true,
      true,
    ],
    [
      "a default scan: kept, with dependencies left to dnf",
      { dependency_count: 9 },
      true,
      true,
    ],
    [
      "kept with no file or key to carry",
      { carriage_count: 0, carriage_included: 0 },
      true,
      true,
    ],
    [
      "aggregate narrowing: kept, nothing carried, no members",
      {
        listed_count: 0,
        listed_included: 0,
        carriage_included: 0,
      },
      true,
      false,
    ],
    [
      "carriage-only distro row with mixed members",
      {
        control: "carriage_only",
        is_distro: true,
        tier: "distro",
        listed_count: 10,
        listed_included: 4,
      },
      true,
      true,
    ],
    [
      "carriage-only row, not kept",
      { control: "carriage_only", kept: false, carriage_included: 0 },
      true,
      false,
    ],
  ];

  it.each(table)("%s", (_name, overrides, shown, checked) => {
    const r = repo(overrides);
    expect(hasRepoSwitch(r)).toBe(shown);
    if (shown) {
      expect(repoSwitchChecked(r)).toBe(checked);
    }
  });

  it("reads the recorded rows the way the server decided them", () => {
    expect(repoSwitchChecked(recordedRow(scanned, "custom"))).toBe(true);
    expect(repoSwitchChecked(recordedRow(excluded, "custom"))).toBe(false);
    // `a` is excluded and its shared key still ships for `b`.
    const a = recordedRow(excluded, "a");
    expect(a.carriage_included).toBe(1);
    expect(repoSwitchChecked(a)).toBe(false);
    // A carriage-only distro row: excluded, its packages untouched.
    const baseos = recordedRow(excluded, "baseos");
    expect(baseos.control).toBe("carriage_only");
    expect(baseos.listed_included).toBe(baseos.listed_count);
    expect(repoSwitchChecked(baseos)).toBe(false);
  });
});

/**
 * A stateful fake of the server's repo op: an include of a carried repo is
 * refused, an exclude is accepted when it moves a member, a file or key, or
 * the decision, and an include after an exclude puts back what the exclude
 * found. Extends the refine-ui-fixup spec's test 12 fake with the decision
 * and the carriage.
 */
interface FakeRepo {
  control: RepoControl;
  kept: boolean;
  members: boolean[];
  /** Locked members never move. */
  locked: boolean[];
  /** The members an exclude found, until the next include. */
  remembered?: boolean[];
  /** Each carriable entry, and whether another kept repo keeps it. */
  carriage: { included: boolean; keptElsewhere: boolean }[];
}

function asRow(f: FakeRepo): RepoGroupInfo {
  const effective = f.members.filter((_, i) => !f.locked[i]);
  return repo({
    control: f.control,
    kept: f.kept,
    listed_count: effective.length,
    listed_included: effective.filter(Boolean).length,
    carriage_count: f.carriage.length,
    carriage_included: f.carriage.filter((c) => c.included).length,
  });
}

/** Applies the op, or returns the 422 text the server would send. */
function serverApply(f: FakeRepo, include: boolean): string | null {
  if (f.control === "none") return "nothing to decide";
  if (include && f.kept && f.carriage.every((c) => c.included)) {
    return "already kept";
  }
  const before = JSON.stringify(f);
  const next: FakeRepo = structuredClone(f);
  next.kept = include;
  for (const c of next.carriage) {
    c.included = include || c.keptElsewhere;
  }
  if (next.control === "full") {
    if (include) {
      next.members = next.remembered ?? next.members;
      delete next.remembered;
    } else {
      next.remembered ??= next.members;
      next.members = next.members.map((m, i) => next.locked[i] && m);
    }
  }
  if (JSON.stringify(next) === before) return "already excluded";
  delete f.remembered;
  Object.assign(f, next);
  return null;
}

function* fakeStates(): Generator<FakeRepo> {
  const controls: RepoControl[] = ["full", "carriage_only"];
  const memberSets: Array<[boolean[], boolean[]]> = [
    [[], []],
    [[true, true], [false, false]],
    [[true, false], [false, false]],
    [[false, false], [false, false]],
    [[false, true], [true, false]],
  ];
  const carriageSets = [
    [],
    [{ included: true, keptElsewhere: false }],
    [{ included: false, keptElsewhere: false }],
    [
      { included: true, keptElsewhere: true },
      { included: false, keptElsewhere: false },
    ],
  ];
  for (const control of controls) {
    for (const kept of [true, false]) {
      for (const [members, locked] of memberSets) {
        for (const carriage of carriageSets) {
          const hasMember = locked.some((l) => !l);
          // The server gives no switch where an op could move nothing.
          if (control === "full" && !hasMember && carriage.length === 0)
            continue;
          if (control === "carriage_only" && carriage.length === 0) continue;
          yield { control, kept, members, locked, carriage };
        }
      }
    }
  }
}

describe("a click sequence never posts a refused op (T8)", () => {
  it("over every state, six clicks in a row", () => {
    let checked = 0;
    for (const start of fakeStates()) {
      const f = structuredClone(start);
      for (let click = 0; click < 6; click++) {
        const row = asRow(f);
        expect(hasRepoSwitch(row)).toBe(true);
        const refused = serverApply(f, !repoSwitchChecked(row));
        expect(refused, JSON.stringify(start)).toBeNull();
        checked++;
      }
    }
    expect(checked).toBeGreaterThan(100);
  });
});

describe("off and on again (T8)", () => {
  it("gives a carried repo's row back as it was", () => {
    for (const start of fakeStates()) {
      const row = asRow(start);
      if (!repoSwitchChecked(row)) continue;
      const f = structuredClone(start);
      serverApply(f, false);
      expect(repoSwitchChecked(asRow(f)), JSON.stringify(start)).toBe(false);
      serverApply(f, true);
      expect(asRow(f), JSON.stringify(start)).toEqual(row);
    }
  });
});

describe("the count text (spec § 7.2)", () => {
  const off = { kept: false, listed_included: 0, carriage_included: 0 };
  // listed, included, dependencies, and what else -> the label
  const table: Array<[number, number, number, Partial<RepoGroupInfo>, string]> = [
    [3, 3, 9, {}, "3 packages, plus 9 dependencies"],
    [1, 1, 1, {}, "1 package, plus 1 dependency"],
    [3, 3, 0, {}, "3 packages"],
    [0, 0, 9, {}, "9 dependencies"],
    [0, 0, 1, {}, "1 dependency"],
    [3, 2, 9, {}, "2 of 3 packages, plus 9 dependencies"],
    [3, 0, 9, {}, "0 of 3 packages, plus 9 dependencies"],
    [1, 0, 0, {}, "0 of 1 package"],
    [0, 0, 0, { carriage_count: 0, carriage_included: 0 }, "0 packages"],
    [2, 2, 0, { carriage_included: 1 }, "2 packages, repo files 1 of 2 carried"],
    [
      3,
      0,
      9,
      off,
      "3 packages, plus 9 dependencies, repo files 0 of 2 carried, excluded in refine",
    ],
    [
      3,
      2,
      9,
      { ...off, listed_included: 2 },
      "2 of 3 packages, plus 9 dependencies, repo files 0 of 2 carried, excluded in refine",
    ],
    [
      2,
      2,
      0,
      { ...off, carriage_count: 0, listed_included: 2 },
      "2 of 2 packages, excluded in refine",
    ],
    [
      3,
      0,
      9,
      { ...off, carriage_count: 0 },
      "3 packages, plus 9 dependencies, excluded in refine",
    ],
  ];

  it.each(table)(
    "%i listed, %i included, %i dependencies, %j",
    (listed_count, listed_included, dependency_count, rest, text) => {
      expect(
        repoCountText(
          repo({ listed_count, listed_included, dependency_count, ...rest }),
        ),
      ).toBe(text);
    },
  );

  it("names files alone with no members and for a carriage-only switch", () => {
    expect(
      repoCountText(repo({ listed_count: 0, listed_included: 0 })),
    ).toBe("repo files 2 of 2 carried");
    expect(repoCountText(repo({ control: "carriage_only", dependency_count: 4 }))).toBe(
      "repo files 2 of 2 carried",
    );
    expect(repoCountText(recordedRow(excluded, "baseos"))).toBe(
      "repo files 0 of 2 carried, excluded in refine",
    );
  });

  it("gives a row with no switch its reason", () => {
    expect(repoNoControlText(repo({ control: "none", is_distro: true }))).toBe(
      "always included",
    );
    expect(
      repoNoControlText(repo({ control: "none", provenance: "disabled" })),
    ).toBe("disabled on host");
    expect(repoNoControlText(repo({ control: "none" }))).toBe(
      "nothing to decide: no package to change and no file or key the export can carry",
    );
  });
});

function entry(exp: RepoOwnedExport, overrides: Partial<RepoOwnedEntry> = {}) {
  return {
    destination: "/etc/yum.repos.d/x.repo",
    recorded_paths: ["/etc/yum.repos.d/x.repo"],
    kind: "repo_file" as const,
    owners: [{ section_id: "x", control: "full" as const, kept: true }],
    export: exp,
    ...overrides,
  };
}

describe("owned entries (spec § 7.2 and § 7.3)", () => {
  it("gives one state word per export state", () => {
    expect(ownedStateWord(entry({ state: "ships", kept_by: [] }))).toBe("");
    expect(
      ownedStateWord(
        entry({ state: "ships", kept_by: [{ section_id: "b" }] }),
      ),
    ).toBe("kept by b");
    expect(ownedStateWord(entry({ state: "not_shipped" }))).toBe(
      "not shipped",
    );
    expect(
      ownedStateWord(entry({ state: "base_image", package: "epel-release" })),
    ).toBe("base image");
    expect(ownedStateWord(entry({ state: "default_repo_file" }))).toBe(
      "default repo file",
    );
    expect(
      ownedStateWord(entry({ state: "rejected", reason: "not_pgp" })),
    ).toBe("rejected: is not a PGP public key");
    expect(
      ownedStateWord(entry({ state: "withheld", reason: "a credential." })),
    ).toBe("withheld: a credential");
  });

  it("explains each export state", () => {
    const shared = recordedEntry(excluded, "/etc/pki/rpm-gpg/RPM-GPG-KEY-shared");
    expect(repoOwnedExplanation(shared)).toBe(
      "This file belongs to repo a, b. Its switch under Repositories, in " +
        "Packages, decides whether the file ships. Repo a is excluded, but " +
        "repo b still needs this file, so it ships.",
    );
    expect(
      repoOwnedExplanation(
        entry(
          {
            state: "ships",
            kept_by: [{ section_id: "d", enablerepo_package: "pd" }],
          },
          {
            owners: [
              { section_id: "a", control: "full", kept: false },
              { section_id: "d", control: "carriage_only", kept: true },
            ],
          },
        ),
      ),
    ).toContain(
      "Repo a is excluded, but repo d, whose package pd installs with " +
        "--enablerepo still needs this file, so it ships.",
    );
    expect(
      repoOwnedExplanation(
        recordedEntry(excluded, "/etc/yum.repos.d/custom.repo"),
      ),
    ).toBe(
      "This file belongs to repo custom, and the export leaves it out. Its " +
        "switch under Repositories decides whether it ships.",
    );
    expect(
      repoOwnedExplanation(
        entry({ state: "base_image", package: "epel-release" }),
      ),
    ).toBe(
      "The base image ships this key (epel-release), so the export never copies it.",
    );
    expect(
      repoOwnedExplanation(
        recordedEntry(scanned, "/etc/yum.repos.d/redhat.repo"),
      ),
    ).toBe(
      "This is a default repo file, which the export never copies. The " +
        "build is expected to get it from the base image or the " +
        "subscription mount.",
    );
    expect(
      repoOwnedExplanation(
        recordedEntry(scanned, "/etc/pki/rpm-gpg/RPM-GPG-KEY-notpgp"),
      ),
    ).toBe(
      "The scan did not store this file because it is not a PGP public " +
        "key, so the export never copies it.",
    );
    expect(
      repoOwnedExplanation(
        entry({ state: "rejected", reason: "private_key_material" }),
      ),
    ).toContain("because it holds private key material");
    expect(
      repoOwnedExplanation(
        entry({ state: "withheld", reason: "it holds a credential" }),
      ),
    ).toBe("The export withholds this file: it holds a credential.");
  });

  it("explains a file or key no repo owns", () => {
    expect(
      repoOwnedExplanation(
        recordedEntry(scanned, "/etc/pki/rpm-gpg/token=vendor"),
      ),
    ).toBe(
      "The scan found this key because a repo file named it, but redaction " +
        "changed that gpgkey= reference (/etc/yum.repos.d/vend.repo), so no " +
        "repo file the export copies names it and the export never copies " +
        "it. Review the redacted reference.",
    );
    const headers = entry(
      {
        state: "no_owner",
        cause: { kind: "redacted", repo_files: ["/etc/yum.repos.d/x.repo"] },
      },
      { owners: [] },
    );
    expect(repoOwnedExplanation(headers)).toBe(
      "Redaction changed the [section] headers in this file, so it defines " +
        "no repo and the export never copies it. Review the redacted headers.",
    );
    expect(
      repoOwnedExplanation({
        ...headers,
        export: {
          state: "no_owner",
          cause: { kind: "redacted", repo_files: [] },
        },
      }),
    ).toMatch(/^Its \[section\] headers were changed after the scan, /);
    expect(
      repoOwnedExplanation(
        entry(
          {
            state: "no_owner",
            cause: {
              kind: "fleet",
              hosts: ["h1", "h2"],
              redacted_repo_files: [],
            },
          },
          { kind: "gpg_key", owners: [] },
        ),
      ),
    ).toBe(
      "Every host that has this key had it because a repo file named it, " +
        "but no version of a repo file that the export copies names it, so " +
        "the export never copies it. Hosts with it: h1, h2.",
    );
  });

  it("links to the first owner, by section id, that has a switch", () => {
    expect(
      owningSwitch(recordedEntry(scanned, "/etc/yum.repos.d/epel.repo")),
    ).toBe("epel");
    expect(
      owningSwitch(recordedEntry(scanned, "/etc/pki/rpm-gpg/RPM-GPG-KEY-shared")),
    ).toBe("a");
    expect(
      owningSwitch(recordedEntry(scanned, "/etc/yum.repos.d/redhat.repo")),
    ).toBeNull();
    expect(
      owningSwitch(recordedEntry(scanned, "/etc/pki/rpm-gpg/token=vendor")),
    ).toBeNull();
  });
});

describe("refusals", () => {
  it("states a repo no-op as information, and anything else as not saved", () => {
    expect(
      repoFailure(
        new ApiError(422, {
          error:
            "nothing to change: repo 'custom' is already kept, with its files and keys carried",
        }),
      ),
    ).toEqual({
      kind: "nothing_to_change",
      text: "Nothing to change: repo 'custom' is already kept, with its files and keys carried.",
    });
    expect(repoFailure(new Error("boom"))).toEqual({
      kind: "failed",
      text: "The change was not saved: boom",
    });
  });

  it("states an inventory refusal as information", () => {
    expect(
      inventoryRefusalText(
        new ApiError(422, {
          error:
            "inventory finding is not toggleable: /etc/yum.repos.d/custom.repo",
        }),
      ),
    ).toBe(
      "Nothing was changed: /etc/yum.repos.d/custom.repo is decided by the section that owns it, not by this row.",
    );
    expect(inventoryRefusalText(new ApiError(422, { error: "other" }))).toBe(
      null,
    );
  });
});

describe("repoNameOrUnknown", () => {
  it("names a repo the scan could not name", () => {
    expect(UNKNOWN_REPO_NAME).toBe("Unknown repository");
    expect(repoNameOrUnknown("")).toBe("Unknown repository");
  });

  it("leaves every other name as given", () => {
    expect(repoNameOrUnknown("epel")).toBe("epel");
    expect(repoNameOrUnknown("@commandline")).toBe("@commandline");
  });
});
