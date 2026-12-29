/// <reference types="vite/client" />
/**
 * The Scheduled Tasks page: what it says the image does with each of the
 * host's tasks, that it says so again after every change without a reload,
 * and where its links and the search results lead.
 *
 * Mounts `App` against two hosts recorded from the server
 * (`system_tuning_fixtures_test.rs`): `scheduled-rhel10`, the RHEL 10
 * fixture, and `scheduled-kinds`, which has every kind of row. `fetch` is
 * the only thing replaced, and an op is answered with its recording.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";
import type { ReferenceSection, ViewResponse } from "../api/types";
import { recordedOp, recordedSections, recordedView } from "./fixtures/recorded";

const RECORDED = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/scheduled-*.{groups,health}.json",
  { eager: true },
);

const COPIED = "Copied to the image, where cron runs it as it does on this host.";
const APPUSER_LINE = /appuser is created when the machine is provisioned/;

let session: string;
let view: ViewResponse;
let sections: ReferenceSection[];
/** What the next op answers; Undo answers with the view before it. */
let nextView: ViewResponse;
let undoView: ViewResponse;
/** Times the page asked for the view. */
let viewRequests: number;

function serve(name: string) {
  session = name;
  view = recordedView(name);
  sections = recordedSections(name);
}

beforeEach(() => {
  viewRequests = 0;
  const file = (name: string) =>
    RECORDED[`./fixtures/system-tuning/${session}.${name}.json`].default;
  const routes: Record<string, () => unknown> = {
    "/api/health": () => file("health"),
    "/api/groups": () => file("groups"),
    "/api/view": () => {
      viewRequests += 1;
      return view;
    },
    "/api/snapshot/sections": () => sections,
    "/api/viewed": () => ({ ids: [] }),
    "/api/ops": () => [],
    "/api/op": () => (view = nextView),
    "/api/local-user-delivery": () => (view = nextView),
    "/api/undo": () => (view = undoView),
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) =>
      url in routes
        ? { ok: true, status: 200, json: async () => routes[url]() }
        : { ok: false, status: 404, json: async () => ({ error: url }) },
    ),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
  window.location.hash = "";
});

const heading = () => screen.findByRole("heading", { level: 2, name: "Scheduled Tasks" });
const task = (id: string) => screen.getByTestId(`context-item-${id}`);
const cron = (path: string) => task(`cron:${path}`);
const timer = (name: string) => task(`timer:etc/systemd/system/${name}.timer`);
const list = (name: string | RegExp) => screen.getByRole("list", { name });
const announcer = () => screen.getByTestId("scheduled-tasks-announcer");
const fromPackages = () => screen.getByRole("button", { name: /^From packages/ });
const details = (name: string) =>
  screen.getByRole("button", { name: `Details for ${name}.timer` });
/** What a timer's button opens, whether or not it is open. */
const detailText = (name: string) =>
  document.getElementById(details(name).getAttribute("aria-controls")!);
const jobs = (path: string) =>
  within(list(`Jobs in ${path}`)).getAllByRole("listitem");

async function openSection(name: RegExp) {
  const nav = await screen.findByRole("navigation", { name: "Sections" });
  await userEvent.click(await within(nav).findByRole("link", { name }));
}

/** Opens the page of `name`'s host, with focus settled on its heading. */
async function openTasks(name: string) {
  serve(name);
  render(<App />);
  await openSection(/^Scheduled Tasks/);
  const h2 = await heading();
  await waitFor(() => expect(h2).toHaveFocus());
}

/** Follows a row's link and waits for the row it opens to take focus. */
async function follow(row: HTMLElement, name: string, target: () => HTMLElement | null) {
  await userEvent.click(within(row).getByRole("link", { name }));
  await waitFor(() => {
    expect(target()).not.toBeNull();
    expect(target()).toHaveFocus();
  });
}

const byTestId = (id: string) => () => screen.queryByTestId(id);
const buttonIn = (id: string) => () =>
  screen.queryByTestId(id)?.querySelector("button") ?? null;

async function search(query: string, id: string) {
  const input = await screen.findByLabelText("Search all sections");
  await userEvent.type(input, query);
  const options = within(await screen.findByTestId("global-search-results"))
    .getAllByRole("option")
    .filter((option) => /Scheduled Tasks/.test(option.textContent ?? ""));
  expect(options).toHaveLength(1);
  await userEvent.click(options[0]);
  await waitFor(() => expect(task(id)).toHaveFocus());
}

describe("the RHEL 10 host's tasks", () => {
  beforeEach(() => openTasks("scheduled-rhel10"));

  it("are in four groups, the packages' own collapsed with a count", async () => {
    const groups = screen
      .getAllByRole("heading", { level: 3 })
      .map((h) => h.textContent)
      .filter((name) => name !== "Containerfile"); // The preview pane's.
    expect(groups).toEqual(["Cron jobs", "At jobs", "Local timers", "From packages 17"]);
    const rows = (name: string) => within(list(name)).getAllByTestId(/^context-item-/);
    expect(rows("Cron jobs")).toHaveLength(4);
    expect(rows("At jobs")).toHaveLength(2);
    expect(rows("Local timers")).toHaveLength(2);
    expect(within(screen.getByRole("main")).getAllByRole("checkbox")).toHaveLength(1);

    expect(fromPackages()).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("list", { name: /^From packages/ })).toBeNull();
    await userEvent.click(fromPackages());
    expect(
      within(list(/^From packages/)).getAllByTestId(/^context-item-/),
    ).toHaveLength(17);
    expect(
      screen.getByText(/The image has a task when it has the task's package/),
    ).toBeVisible();

    const nav = screen.getByRole("navigation", { name: "Sections" });
    const entry = within(nav).getByRole("link", { name: /^Scheduled Tasks/ });
    expect(within(entry).getByLabelText("1 decisions")).toBeInTheDocument();
  });

  it("say what runs, when, as whom, and what the image does with it", () => {
    const backup = cron("etc/cron.d/backup-daily");
    expect(backup).toHaveTextContent("/etc/cron.d/backup-daily");
    expect(backup).toHaveTextContent(COPIED);
    expect(jobs("/etc/cron.d/backup-daily").map((job) => job.textContent)).toEqual([
      "0 2 * * * root /usr/local/bin/backup.sh >> /var/log/myapp/backup.log 2>&1",
    ]);

    const script = cron("etc/cron.daily/cleanup.sh");
    expect(script).toHaveTextContent("daily");
    expect(within(script).queryByRole("list")).toBeNull();

    // A personal crontab names its user in the sentence, not on each line.
    const crontab = cron("var/spool/cron/appuser");
    expect(crontab).toHaveTextContent("Copied to the image as appuser's crontab.");
    expect(jobs("/var/spool/cron/appuser").map((job) => job.textContent)).toEqual([
      "*/15 * * * * /opt/myapp/scripts/health-check.sh >> /var/log/myapp/health.log 2>&1",
    ]);

    // The at job with no recorded command goes by its file.
    const at = task("at:var/spool/at/spool");
    expect(at).toHaveTextContent("/var/spool/at/spool");
    expect(at).toHaveTextContent("Not carried");
    expect(at).toHaveTextContent("The scan recorded no command for this job.");
    expect(task("at:var/spool/at/a0000101c8d8c1")).toHaveTextContent(
      "queued by opsadmin",
    );

    expect(timer("myapp-report")).toHaveTextContent("Copied to the image and enabled.");
    expect(timer("driftify-backup")).toHaveTextContent("*-*-* 03:00:00");
    expect(timer("driftify-backup")).toHaveTextContent(
      "Copied to the image, not enabled.",
    );
  });

  it("announce nothing on opening", () => {
    expect(announcer()).toHaveTextContent(/^$/);
  });
});

/** Every task whose row says nothing runs it. */
const idle = () =>
  screen
    .getAllByTestId(/^context-item-cron:/)
    .filter((row) => within(row).queryByText("Nothing runs it"));

describe("a change that decides a task", () => {
  it("makes every cron row say nothing runs it, and Undo takes it back, with no reload", async () => {
    await openTasks("scheduled-rhel10");
    expect(idle()).toHaveLength(0);
    nextView = recordedOp("scheduled-rhel10-cronie");
    undoView = recordedView("scheduled-rhel10-cronie-undone");

    await openSection(/^Packages/);
    const row = await screen.findByTestId("package-row-cronie.aarch64");
    await userEvent.click(within(row).getByRole("checkbox"));
    await waitFor(() => expect(view.generation).toBe(nextView.generation));

    await openSection(/^Scheduled Tasks/);
    await waitFor(() => expect(idle()).toHaveLength(4));
    // Opened after the change, so there is nothing to announce.
    expect(announcer()).toHaveTextContent(/^$/);
    // The line about the user would say when jobs start that never do.
    expect(screen.queryByText(APPUSER_LINE)).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    // Undo of a package goes to its row in Packages.
    await openSection(/^Scheduled Tasks/);
    await waitFor(() => expect(idle()).toHaveLength(0));
    expect(cron("etc/crontab")).toHaveTextContent(COPIED);
  });

  it("removes the user's line when local users are created in the image, and Undo brings it back", async () => {
    await openTasks("scheduled-rhel10");
    const line = () =>
      within(cron("var/spool/cron/appuser")).queryByText(APPUSER_LINE);
    expect(line()).toBeVisible();
    nextView = recordedOp("scheduled-rhel10-users-in-image");
    undoView = recordedView("scheduled-rhel10-users-in-image-undone");

    await openSection(/^Users & Groups/);
    await userEvent.click(await screen.findByRole("radio", { name: /^Image/ }));
    await openSection(/^Scheduled Tasks/);
    await heading();
    await waitFor(() => expect(line()).toBeNull());

    // Undo with the page open changes the row and says so.
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    await openSection(/^Scheduled Tasks/);
    await waitFor(() => expect(line()).toBeVisible());
  });

  it("is announced once, by the rows that changed, and shows with no new view request", async () => {
    await openTasks("scheduled-kinds");
    nextView = recordedOp("scheduled-kinds-crond-masked");
    const before = viewRequests;
    await userEvent.click(
      screen.getByRole("checkbox", { name: "Carry /var/spool/cron/appuser" }),
    );
    await waitFor(() =>
      expect(announcer()).toHaveTextContent(
        /^\/etc\/cron\.d\/backup-daily: Nothing runs it\. .*\/etc\/cron\.daily\/cleanup\.sh: Nothing runs it\. .*\/var\/spool\/cron\/appuser: Nothing runs it\. .*2 more changed\.$/,
      ),
    );
    expect(viewRequests).toBe(before);
    expect(idle()).toHaveLength(5);
  });
});

describe("what each kind of row says", () => {
  beforeEach(() => openTasks("scheduled-kinds"));

  const LEFT_OUT = "This host's copy is left out. See its row in Configuration Files.";
  const PACKAGE_COPY = "The package may still provide its own version.";
  it.each([
    ["cron:etc/cron.d/retired", LEFT_OUT],
    ["cron:etc/cron.d/holds-a-key", LEFT_OUT],
    ["cron:etc/crontab", `${LEFT_OUT} ${PACKAGE_COPY}`],
    ["cron:etc/cron.d/uncollected", "Not carried The scan could not collect this file."],
    ["cron:etc/cron.d/backup-daily", COPIED],
    [
      "cron:var/spool/cron/root",
      "Copied to the image as root's crontab. Cron runs its jobs as root.",
    ],
    ["cron:var/spool/cron/opsadmin", "Left out. Turn this on to carry its jobs."],
    ["cron:var/spool/cron/batch", "Not carried The scan could not read this crontab."],
    [
      "cron:var/spool/cron/linked",
      "Not carried This is not a regular file, or cron refuses its owner or permissions.",
    ],
    [
      "cron:var/spool/cron/alice@example.com",
      "Not carried inspectah does not write the user name alice@example.com into a build file. Add this crontab to the image yourself.",
    ],
    ["timer:etc/systemd/system/myapp-report.timer", "Copied to the image and enabled."],
    [
      "timer:etc/systemd/system/driftify-backup.timer",
      "Copied to the image, not enabled. It was not enabled on this host.",
    ],
    ["timer:etc/systemd/system/file-excluded.timer", LEFT_OUT],
    [
      "timer:etc/systemd/system/unit-excluded.timer",
      "Copied to the image, not enabled. It is excluded in Systemd units.",
    ],
    [
      "timer:etc/systemd/system/service-excluded.timer",
      "Copied to the image, but not enabled. See its row in Systemd units.",
    ],
    [
      "timer:etc/systemd/system/replaces-packaged.timer",
      `This host's copy is left out. See its row in Systemd units. ${PACKAGE_COPY}`,
    ],
  ])("%s", (id, text) => {
    expect(
      task(id).querySelector(".inspectah-task__outcome")?.textContent?.trim(),
    ).toBe(text);
  });

  it("a user made at provisioning, with an @reboot job or without, and never root", () => {
    const reboot = /@reboot/;
    const backup = cron("etc/cron.d/backup-daily");
    expect(within(backup).getByText(/^dbuser is created/)).toHaveTextContent(reboot);
    expect(within(backup).getByText(/^appuser is created/)).not.toHaveTextContent(reboot);
    expect(cron("var/spool/cron/root")).not.toHaveTextContent("provisioned");
  });

  it("a switch only on a personal crontab the export can carry, described by its outcome", () => {
    const names = within(screen.getByRole("main"))
      .getAllByRole("checkbox")
      .map((control) => control.getAttribute("aria-label"));
    expect(names).toEqual(
      ["appuser", "root", "dbuser", "opsadmin"].map((u) => `Carry /var/spool/cron/${u}`),
    );
    expect(
      screen.getByRole("checkbox", { name: "Carry /var/spool/cron/appuser" }),
    ).toHaveAccessibleDescription(/^Copied to the image as appuser's crontab\./);
  });

  it("five jobs, then the rest on request, with focus on the first new one", async () => {
    const path = "/var/spool/cron/appuser";
    expect(jobs(path)).toHaveLength(5);
    const more = screen.getByRole("button", { name: `Show 2 more jobs in ${path}` });
    expect(more).toHaveTextContent("Show 2 more");
    await userEvent.click(more);
    expect(jobs(path)).toHaveLength(7);
    expect(jobs(path)[5]).toHaveFocus();
    expect(jobs(path)[5]).toHaveTextContent("/opt/myapp/scripts/five");
    expect(screen.queryByRole("button", { name: `Show 2 more jobs in ${path}` })).toBeNull();
  });
});

describe("a row's links open the row that decides it", () => {
  it.each([
    {
      name: "a cron file's Configuration Files row",
      row: () => cron("etc/crontab"),
      link: "/etc/crontab in Configuration Files",
      target: byTestId("decision-item-configs:/etc/crontab"),
    },
    {
      name: "a timer's Configuration Files row",
      row: () => timer("myapp-report"),
      link: "/etc/systemd/system/myapp-report.timer in Configuration Files",
      target: byTestId("decision-item-configs:/etc/systemd/system/myapp-report.timer"),
    },
    {
      name: "a timer's unit",
      row: () => timer("myapp-report"),
      link: "myapp-report.timer in Systemd units",
      target: byTestId("service-item-myapp-report.timer"),
    },
    {
      name: "the drop-in row of a timer that replaces a packaged one",
      row: () => timer("replaces-packaged"),
      link: "Timer file in Systemd units: /etc/systemd/system/replaces-packaged.timer",
      target: byTestId("dropin-item-/etc/systemd/system/replaces-packaged.timer"),
    },
    {
      name: "the user a crontab waits for",
      row: () => cron("var/spool/cron/appuser"),
      link: "appuser in Users & Groups",
      target: buttonIn("user-card-appuser"),
    },
  ])("$name", async ({ row, link, target }) => {
    await openTasks("scheduled-kinds");
    await follow(row(), link, target);
    await openSection(/^Scheduled Tasks/);
    await waitFor(async () => expect(await heading()).toHaveFocus());
  });

  it("the unit row that masks crond", async () => {
    serve("scheduled-kinds");
    view = recordedOp("scheduled-kinds-crond-masked");
    render(<App />);
    await openSection(/^Scheduled Tasks/);
    await heading();
    await follow(
      cron("etc/cron.daily/cleanup.sh"),
      "crond.service in Systemd units",
      byTestId("service-item-crond.service"),
    );
  });

  it("the excluded package", async () => {
    serve("scheduled-rhel10");
    view = recordedOp("scheduled-rhel10-cronie");
    render(<App />);
    await openSection(/^Scheduled Tasks/);
    await heading();
    await follow(
      cron("etc/crontab"),
      "cronie in Packages",
      byTestId("package-row-cronie.aarch64"),
    );
  });

  it("the package under Not carried, when it is only there", async () => {
    serve("scheduled-rhel10");
    view = recordedOp("scheduled-rhel10-cronie");
    view.packages = view.packages.filter((p) => p.entry.name !== "cronie");
    render(<App />);
    await openSection(/^Scheduled Tasks/);
    await heading();
    await follow(
      cron("etc/crontab"),
      "cronie in Packages",
      buttonIn("not-carried-row-cronie.aarch64"),
    );
  });

  it("the package past a repository filter that hid it", async () => {
    serve("scheduled-rhel10");
    view = recordedOp("scheduled-rhel10-cronie");
    render(<App />);
    await openSection(/^Packages/);
    const cronie = "package-row-cronie.aarch64";
    expect(await screen.findByTestId(cronie)).toBeInTheDocument();
    await userEvent.click(
      screen.getAllByRole("button", { name: /^Show only packages from epel/i })[0],
    );
    expect(screen.queryByTestId(cronie)).toBeNull();
    await openSection(/^Scheduled Tasks/);
    await heading();
    await follow(cron("etc/crontab"), "cronie in Packages", byTestId(cronie));
  });

  it("the Packages section, from the packages' own tasks", async () => {
    await openTasks("scheduled-rhel10");
    await userEvent.click(fromPackages());
    const main = within(screen.getByRole("main"));
    await userEvent.click(
      main
        .getAllByRole("link", { name: "Packages" })
        .find((a) => a.closest("nav") === null)!,
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Packages" }),
    ).toBeInTheDocument();
  });

  it("no link where there is no row", async () => {
    await openTasks("scheduled-kinds");
    expect(within(cron("etc/cron.d/uncollected")).queryByRole("link")).toBeNull();
    expect(within(timer("driftify-backup")).getAllByRole("link")).toHaveLength(1);
  });
});

describe("a timer's details", () => {
  it.each([
    ["driftify-backup", "Daily backup job\n/usr/local/bin/backup.sh"],
    ["logrotate", "Daily rotation of log files\n/usr/sbin/logrotate /etc/logrotate.conf"],
  ])("open and close from the keyboard for %s, with focus kept", async (name, text) => {
    await openTasks("scheduled-rhel10");
    await userEvent.click(fromPackages());
    const button = details(name);
    const expectOpen = (open: boolean) => {
      expect(button).toHaveAttribute("aria-expanded", String(open));
      const content = detailText(name)!;
      expect(content.textContent).toBe(text);
      expect(content.hidden).toBe(!open);
      expect(button).toHaveFocus();
    };
    expect(button).toHaveTextContent(/^Details$/);
    button.focus();
    expectOpen(false);
    await userEvent.keyboard("{Enter}");
    expectOpen(true);
    await userEvent.keyboard(" ");
    expectOpen(false);
    expect(announcer()).toHaveTextContent(/^$/);
  });

  it("are on every timer that has them, after its links, and on no other row", async () => {
    serve("scheduled-rhel10");
    const local = sections
      .find((s) => s.id === "scheduled_tasks")!
      .subsections!.find((g) => g.id === "local_timers")!;
    local.items.find((i) => i.title === "driftify-backup")!.detail = null;
    render(<App />);
    await openSection(/^Scheduled Tasks/);
    await heading();
    await userEvent.click(fromPackages());

    const withButton = screen
      .getAllByRole("button", { name: /^Details for / })
      .map((button) => button.closest("[data-testid]")!.getAttribute("data-testid")!);
    expect(withButton).toHaveLength(16);
    expect(withButton.every((id) => id.startsWith("context-item-timer:"))).toBe(true);
    expect(within(timer("driftify-backup")).queryByRole("button")).toBeNull();

    const report = timer("myapp-report");
    const stops = Array.from(report.querySelectorAll("a, button"));
    expect(stops).toHaveLength(3);
    expect(stops[2]).toBe(details("myapp-report"));

    // Row places, not host text, and no id twice.
    const ids = screen
      .getAllByRole("button", { name: /^Details for / })
      .map((button) => button.getAttribute("aria-controls")!);
    expect(new Set(ids).size).toBe(16);
    expect(ids.every((id) => /^task-[a-z_]+-\d+-details$/.test(id))).toBe(true);
  });
});

describe("global search", () => {
  it("opens the details of a timer that only they match, and lets them close", async () => {
    serve("scheduled-rhel10");
    render(<App />);
    await search("--quiet-unsupported", "timer:usr/lib/systemd/system/fstrim.timer");
    expect(details("fstrim")).toHaveAttribute("aria-expanded", "true");
    expect(detailText("fstrim")).toBeVisible();
    expect(detailText("fstrim")).toHaveTextContent("--quiet-unsupported");
    // Only the row it opened.
    expect(details("logrotate")).toHaveAttribute("aria-expanded", "false");

    await userEvent.click(details("fstrim"));
    expect(detailText("fstrim")).not.toBeVisible();
    await search("--quiet-unsupported", "timer:usr/lib/systemd/system/fstrim.timer");
    expect(detailText("fstrim")).toBeVisible();
  });

  it("opens the packages' own tasks and focuses the row", async () => {
    serve("scheduled-rhel10");
    render(<App />);
    await search("fstrim", "timer:usr/lib/systemd/system/fstrim.timer");
    expect(fromPackages()).toHaveAttribute("aria-expanded", "true");
  });

  it("opens them again from the page itself after they were closed", async () => {
    await openTasks("scheduled-rhel10");
    const id = "timer:usr/lib/systemd/system/fstrim.timer";
    await search("fstrim", id);
    await userEvent.click(fromPackages());
    expect(task(id)).not.toBeVisible();
    await search("fstrim", id);
    expect(task(id)).toBeVisible();
  });

  it("shows the last job of a long crontab when it matches", async () => {
    serve("scheduled-kinds");
    render(<App />);
    await search("last-of-the-crontab", "cron:var/spool/cron/appuser");
    expect(jobs("/var/spool/cron/appuser")).toHaveLength(7);
    // Only the row it opened shows them all.
    expect(jobs("/etc/cron.d/backup-daily")).toHaveLength(5);
  });

  it.each([
    ["its path", "/etc/cron.d/backup-daily"],
    ["a schedule", "8-18 * * mon-fri"],
    ["a command", "last-of-the-long-file"],
  ])("finds a cron file by %s", async (_by, query) => {
    serve("scheduled-kinds");
    render(<App />);
    await search(query, "cron:etc/cron.d/backup-daily");
  });
});
