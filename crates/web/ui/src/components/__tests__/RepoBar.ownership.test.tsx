/**
 * The Repositories section over recorded server bodies (spec T8): each
 * row's control, the files and keys it owns with what the export does with
 * them, and the entries no switch decides. The bodies are the `repos` and
 * `repos-excluded` sessions of `crates/web/tests/system_tuning_fixtures_test.rs`.
 */
import { render, screen, within, fireEvent } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { RepoBar } from "../RepoBar";
import type { RepoGroupInfo, RepoOwnedEntry } from "../../api/types";
import scannedJson from "../../__tests__/fixtures/system-tuning/repos.view.json";
import excludedJson from "../../__tests__/fixtures/system-tuning/repos-excluded.view.json";
import aggregateJson from "../../__tests__/fixtures/system-tuning/repos-aggregate.aggregate-view.json";

interface RepoBody {
  repo_groups: RepoGroupInfo[];
  repo_owned: RepoOwnedEntry[];
}
const scanned = scannedJson as unknown as RepoBody;
const excluded = excludedJson as unknown as RepoBody;
const aggregate = aggregateJson as unknown as { repo_groups: RepoGroupInfo[] };

function renderBody(body: RepoBody, onToggle = vi.fn()) {
  render(
    <RepoBar
      repos={body.repo_groups}
      repoOwned={body.repo_owned}
      onToggle={onToggle}
    />,
  );
  return onToggle;
}

function row(sectionId: string): HTMLElement {
  return screen.getByTestId(`repo-bar-row-${sectionId}`);
}

describe("Repositories rows from the recorded scan", () => {
  it("gives each control its switch, and no switch to a row with none", () => {
    renderBody(scanned);
    // appstream: a distro repo with no file it could carry.
    expect(within(row("appstream")).queryByRole("switch")).toBeNull();
    expect(within(row("appstream")).getByText("always included")).toBeTruthy();
    // custom: a full switch, members and files.
    expect(
      within(row("custom")).getByRole("switch", {
        name: "custom: 2 of 2 packages included",
      }),
    ).toBeChecked();
    // a: no members, files only.
    expect(
      within(row("a")).getByRole("switch", {
        name: "a: repo files 2 of 2 carried",
      }),
    ).toBeChecked();
  });

  it("labels a carriage-only switch as moving files and keys only", () => {
    renderBody(scanned);
    const baseos = row("baseos");
    expect(within(baseos).getByText("always included")).toBeTruthy();
    expect(
      within(baseos).getByText("switch moves files and keys only"),
    ).toBeTruthy();
    expect(
      within(baseos).getByRole("switch", {
        name: "baseos: repo files 2 of 2 carried; switch moves files and keys only, packages unchanged",
      }),
    ).toBeChecked();
    // A repo file whose every section is disabled, with no package.
    const dis = row("dis");
    expect(within(dis).getByText("disabled on host")).toBeTruthy();
    expect(
      within(dis).getByRole("switch", { name: /^dis: repo files 2 of 2 carried;/ }),
    ).toBeChecked();
  });

  it("posts exclude from a checked carriage-only switch", () => {
    const onToggle = renderBody(scanned);
    fireEvent.click(within(row("baseos")).getByRole("switch"));
    expect(onToggle).toHaveBeenCalledWith("baseos", false);
  });

  it("lists what each repo owns, by basename, named by destination and state", () => {
    renderBody(scanned);
    // Queried by accessible name: the full destination and the state.
    expect(
      screen.getByLabelText("/etc/yum.repos.d/custom.repo: ships"),
    ).toHaveTextContent("custom.repo");
    expect(
      screen.getByLabelText(
        "/etc/pki/rpm-gpg/RPM-GPG-KEY-notpgp: rejected: is not a PGP public key",
      ),
    ).toHaveTextContent("RPM-GPG-KEY-notpgprejected: is not a PGP public key");
    // A key two repos name is on both rows.
    expect(
      within(row("a")).getByLabelText(
        "/etc/pki/rpm-gpg/RPM-GPG-KEY-shared: ships",
      ),
    ).toBeTruthy();
    expect(
      within(row("b")).getByLabelText(
        "/etc/pki/rpm-gpg/RPM-GPG-KEY-shared: ships",
      ),
    ).toBeTruthy();
    // `vend` owns its file, not the key redaction cut loose.
    expect(
      within(row("vend")).queryByLabelText(/token=vendor/),
    ).toBeNull();
  });

  it("lists the files and keys no switch decides, with why", () => {
    renderBody(scanned);
    const unlisted = screen.getByTestId("repo-bar-unlisted");
    expect(
      within(unlisted).getByText("Files and keys no repo switch decides"),
    ).toBeTruthy();
    expect(within(unlisted).getByText("/etc/yum.repos.d/redhat.repo")).toBeTruthy();
    expect(within(unlisted).getByText("default repo file")).toBeTruthy();
    expect(
      within(unlisted).getByText(/^This is a default repo file, which the export never copies\./),
    ).toBeTruthy();
    expect(within(unlisted).getByText("/etc/pki/rpm-gpg/token=vendor")).toBeTruthy();
    expect(within(unlisted).getByText("no owner")).toBeTruthy();
    expect(
      within(unlisted).getByText(/redaction changed that gpgkey= reference/),
    ).toBeTruthy();
    // Nothing a row already lists.
    expect(within(unlisted).queryByText(/custom\.repo/)).toBeNull();
  });

  // jsdom maps any ul to a list, so only the attribute shows that WebKit,
  // which drops list semantics on a ul without markers, keeps it.
  it("gives each owned-files list an explicit list role", () => {
    renderBody(scanned);
    expect(
      screen.getByRole("list", { name: "Files and keys of repo custom" }),
    ).toHaveAttribute("role", "list");
  });

  it("gives the unlisted files list an explicit list role", () => {
    renderBody(scanned);
    expect(
      screen.getByRole("list", { name: "Files and keys no repo switch decides" }),
    ).toHaveAttribute("role", "list");
  });
});

describe("Repositories rows after excluding custom, a and baseos", () => {
  it("reads each excluded repo off and says so", () => {
    renderBody(excluded);
    expect(
      within(row("custom")).getByRole("switch", {
        name: "custom: 2 packages excluded, repo files 0 of 2 carried, excluded in refine",
      }),
    ).not.toBeChecked();
    expect(
      within(row("a")).getByRole("switch", {
        name: "a: repo files 1 of 2 carried, excluded in refine",
      }),
    ).not.toBeChecked();
    expect(
      within(row("baseos")).getByRole("switch", {
        name: /^baseos: repo files 0 of 2 carried, excluded in refine;/,
      }),
    ).not.toBeChecked();
  });

  it("says which files are left out and which another repo keeps", () => {
    renderBody(excluded);
    expect(
      within(row("custom")).getByLabelText(
        "/etc/yum.repos.d/custom.repo: not shipped",
      ),
    ).toHaveTextContent("custom.reponot shipped");
    expect(
      within(row("a")).getByLabelText(
        "/etc/pki/rpm-gpg/RPM-GPG-KEY-shared: kept by b",
      ),
    ).toHaveTextContent("RPM-GPG-KEY-sharedkept by b");
    expect(
      within(row("a")).getByLabelText("/etc/yum.repos.d/a.repo: not shipped"),
    ).toBeTruthy();
  });

  it("posts include from every excluded row", () => {
    const onToggle = renderBody(excluded);
    for (const id of ["custom", "a", "baseos"]) {
      fireEvent.click(within(row(id)).getByRole("switch"));
      expect(onToggle).toHaveBeenLastCalledWith(id, true);
    }
  });
});

// A default repo's files are not left out: the base image already ships
// them. Only a file the export actually drops reads as struck through.
describe("Repositories rows strike through only files the build loses", () => {
  const EPEL_KEY = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9";
  const EPEL_REPO = "/etc/yum.repos.d/epel.repo";
  const LEFT_OUT = "inspectah-repo-bar__owned--left-out";
  const fromBase: RepoBody = {
    ...scanned,
    repo_owned: scanned.repo_owned.map((e) =>
      e.destination === EPEL_KEY
        ? { ...e, export: { state: "base_image", package: "epel-release" } }
        : e.destination === EPEL_REPO
          ? { ...e, export: { state: "default_repo_file" } }
          : e,
    ),
  };

  it("does not strike a base image key or a default repo file", () => {
    renderBody(fromBase);
    const key = within(row("epel")).getByLabelText(`${EPEL_KEY}: base image`);
    const file = within(row("epel")).getByLabelText(
      `${EPEL_REPO}: default repo file`,
    );
    expect(key).not.toHaveClass(LEFT_OUT);
    expect(file).not.toHaveClass(LEFT_OUT);
  });

  it("still strikes a file the export leaves out", () => {
    renderBody(excluded);
    expect(
      within(row("custom")).getByLabelText(
        "/etc/yum.repos.d/custom.repo: not shipped",
      ),
    ).toHaveClass(LEFT_OUT);
  });
});

// Every export state decides the strikethrough on its own: struck only
// when the built image does not have the file.
describe("Repositories rows strike through by export state", () => {
  const CUSTOM_REPO = "/etc/yum.repos.d/custom.repo";
  const LEFT_OUT = "inspectah-repo-bar__owned--left-out";

  function withState(exp: unknown): RepoBody {
    return {
      ...scanned,
      repo_owned: scanned.repo_owned.map((e) =>
        e.destination === CUSTOM_REPO
          ? { ...e, export: exp as RepoOwnedEntry["export"] }
          : e,
      ),
    };
  }

  const cases: {
    state: RepoOwnedEntry["export"]["state"];
    exp: RepoOwnedEntry["export"];
    word: string;
    struck: boolean;
  }[] = [
    { state: "ships", exp: { state: "ships", kept_by: [] }, word: "ships", struck: false },
    {
      state: "base_image",
      exp: { state: "base_image", package: "custom-release" },
      word: "base image",
      struck: false,
    },
    {
      state: "default_repo_file",
      exp: { state: "default_repo_file" },
      word: "default repo file",
      struck: false,
    },
    { state: "not_shipped", exp: { state: "not_shipped" }, word: "not shipped", struck: true },
    {
      state: "rejected",
      exp: { state: "rejected", reason: "not_pgp" },
      word: "rejected: is not a PGP public key",
      struck: true,
    },
    {
      state: "withheld",
      exp: { state: "withheld", reason: "It holds a secret." },
      word: "withheld: It holds a secret",
      struck: true,
    },
    {
      state: "no_owner",
      exp: { state: "no_owner", cause: { kind: "redacted", repo_files: [] } },
      word: "no owner",
      struck: true,
    },
  ];

  it.each(cases)("$state is struck: $struck", ({ exp, word, struck }) => {
    renderBody(withState(exp));
    const item = within(row("custom")).getByLabelText(`${CUSTOM_REPO}: ${word}`);
    expect(item.classList.contains(LEFT_OUT)).toBe(struck);
  });

  it("does not strike a state it does not know, and shows and logs it", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    renderBody(withState({ state: "quarantined" }));
    const item = within(row("custom")).getByLabelText(
      `${CUSTOM_REPO}: quarantined`,
    );
    expect(item).not.toHaveClass(LEFT_OUT);
    expect(within(item).getByText("quarantined")).toBeTruthy();
    expect(warn).toHaveBeenCalledWith(
      'inspectah refine: unsupported repo file export state "quarantined"',
    );
    warn.mockRestore();
  });
});

describe("Repositories rows on a fleet", () => {
  it("keeps the switch, and names owned files without a state", () => {
    const onToggle = vi.fn();
    render(<RepoBar repos={aggregate.repo_groups} onToggle={onToggle} />);
    // custom.repo and its key are on one host of two: narrowed out, so
    // the repo is kept with nothing carried, and the switch reads off.
    const sw = within(row("custom")).getByRole("switch", {
      name: "custom: repo files 0 of 2 carried",
    });
    expect(sw).not.toBeChecked();
    fireEvent.click(sw);
    expect(onToggle).toHaveBeenCalledWith("custom", true);
    expect(
      screen.getByLabelText("/etc/yum.repos.d/custom.repo"),
    ).toHaveTextContent("custom.repo");
    expect(screen.queryByTestId("repo-bar-unlisted")).toBeNull();
  });
});

// § 7 of the carried-file ownership spec: a repository file or GPG key
// shows the scan's host record read-only, whether or not a config row
// also lists it. The recording's EPEL key has no config row.
describe("Repositories rows show each file's host ownership", () => {
  const EPEL_KEY = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9";
  const RECORDED_TEXT =
    "On the source host: owner 0 (no name on the host), group 0 (no name on the host), mode 0644";

  it("on a key no config row lists", () => {
    renderBody(scanned);
    const key = within(row("epel")).getByRole("listitem", {
      name: `${EPEL_KEY}: ships`,
    });
    expect(key).toHaveAccessibleDescription(RECORDED_TEXT);
    expect(within(key).getByTestId(`host-ownership-repo-${EPEL_KEY}`)).toHaveTextContent(
      RECORDED_TEXT,
    );
  });

  it("says the ownership was not recorded when the entry has none", () => {
    const body: RepoBody = {
      ...scanned,
      repo_owned: scanned.repo_owned.map((e) =>
        e.destination === EPEL_KEY ? { ...e, ownership: undefined } : e,
      ),
    };
    renderBody(body);
    const key = within(row("epel")).getByRole("listitem", {
      name: `${EPEL_KEY}: ships`,
    });
    expect(key).toHaveAccessibleDescription(
      "On the source host: ownership not recorded",
    );
  });

  it("on a file no repo switch decides", () => {
    renderBody(scanned);
    const unlisted = screen.getByTestId("repo-bar-unlisted");
    expect(
      within(unlisted).getByTestId("host-ownership-repo-/etc/pki/rpm-gpg/token=vendor"),
    ).toHaveTextContent(RECORDED_TEXT);
  });
});
