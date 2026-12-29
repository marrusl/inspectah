import { test, expect, type Page } from "@playwright/test";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks } from "./helpers/mock-api";
import { sidebarLink } from "./helpers/assertions";

// Where focus goes once a control's request settles, in the three places
// that give it back: a personal crontab's switch, Not carried's Include and
// a Machine state switch. The control is disabled while its request runs,
// which drops its focus. It comes back only when no other element took
// focus meanwhile, even one that let it go again. In a browser, because
// jsdom does not drop a disabled control's focus.
const RECORDED = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
  "src",
  "__tests__",
  "fixtures",
  "system-tuning",
);

function recorded(name: string): string {
  return fs.readFileSync(path.join(RECORDED, `${name}.json`), "utf-8");
}

interface Place {
  name: string;
  session: string;
  /** The recorded answer to the change. */
  answer: string;
  section: string;
  /** Brings the control on the page and focuses it. */
  reach: (page: Page) => Promise<void>;
  /** The key that sends the change, and what follows it. */
  press: (page: Page) => Promise<void>;
  /** The control. */
  control: (page: Page) => ReturnType<Page["locator"]>;
  /** What has focus after a success with focus left alone. */
  after: (page: Page) => ReturnType<Page["locator"]>;
}

const crontab = (page: Page) =>
  page.getByRole("checkbox", { name: "Carry /var/spool/cron/appuser" });
const include = (name: string) => (page: Page) =>
  page.getByTestId("not-carried-group").getByRole("button", { name: `Include ${name}`, exact: true });
const machine = (file: string) => (page: Page) =>
  page.getByRole("checkbox", { name: `Include ${file}` });
const openMachineState = async (page: Page) => {
  await page
    .getByTestId("machine-state-group")
    .getByRole("button", { name: /^Machine state/ })
    .click();
};

const PLACES: Place[] = [
  {
    name: "a crontab's switch",
    session: "scheduled-kinds",
    answer: "scheduled-kinds-crond-masked.op",
    section: "Scheduled Tasks",
    reach: (page) => crontab(page).focus(),
    press: (page) => page.keyboard.press("Space"),
    control: crontab,
    after: crontab,
  },
  {
    // The answer to the change is the host before `cronie` was excluded.
    name: "Not carried's Include",
    session: "scheduled-rhel10-cronie",
    answer: "scheduled-rhel10-cronie-undone.view",
    section: "Packages",
    reach: async (page) => {
      const group = page.getByTestId("not-carried-group");
      await group.getByRole("button", { name: /^Not carried/ }).click();
      await include("cronie")(page).focus();
    },
    press: (page) => page.keyboard.press("Enter"),
    control: include("cronie"),
    // Every named row left with `cronie`, so focus goes to the rest's line.
    after: (page) => page.getByTestId("not-carried-rest").getByRole("button").first(),
  },
  {
    name: "a Machine state switch",
    session: "machine-state",
    answer: "machine-state-included.view",
    section: "Configuration Files",
    reach: async (page) => {
      await openMachineState(page);
      await machine("/etc/hostname")(page).focus();
    },
    press: (page) => page.keyboard.press("Space"),
    control: machine("/etc/hostname"),
    after: machine("/etc/hostname"),
  },
  {
    name: "a Machine state switch that asked first",
    session: "machine-state",
    answer: "machine-state-included.view",
    section: "Configuration Files",
    reach: async (page) => {
      await openMachineState(page);
      await machine("/etc/iscsi/initiatorname.iscsi")(page).focus();
    },
    press: async (page) => {
      await page.keyboard.press("Space");
      await page.getByRole("button", { name: "Include in image" }).click();
      await expect(page.getByRole("dialog")).toHaveCount(0);
    },
    control: machine("/etc/iscsi/initiatorname.iscsi"),
    after: machine("/etc/iscsi/initiatorname.iscsi"),
  },
];

const twoFrames = (page: Page) =>
  page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
  );

test.describe("Focus after a request settles", () => {
  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  for (const place of PLACES) {
    for (const outcome of ["succeeds", "fails"] as const) {
      for (const moved of [true, false]) {
        test(`${place.name}: the request ${outcome}, and focus ${moved ? "went elsewhere" : "was left alone"}`, async ({
          page,
        }) => {
          await applyMockApi(page, "single-host", {});
          const base = place.session.replace(/-cronie$/, "");
          const start = place.session === base ? `${base}.view` : `${place.session}.op`;
          let view = recorded(start);
          let release!: () => void;
          const held = new Promise<void>((resolve) => {
            release = resolve;
          });
          for (const [url, body] of [
            ["**/api/groups", () => recorded(`${base}.groups`)],
            ["**/api/health", () => recorded(`${base}.health`)],
            ["**/api/view", () => view],
          ] as const) {
            await page.route(url, (route) =>
              route.fulfill({ status: 200, contentType: "application/json", body: body() }),
            );
          }
          await page.route("**/api/snapshot/sections", (route) =>
            route.fulfill({
              status: 200,
              contentType: "application/json",
              body: base === "machine-state" ? "[]" : recorded(`${base}.sections`),
            }),
          );
          await page.route("**/api/op", async (route) => {
            await held;
            if (outcome === "fails") {
              return route.fulfill({
                status: 500,
                contentType: "application/json",
                body: JSON.stringify({ error: "connection reset" }),
              });
            }
            view = recorded(place.answer);
            // Newer than the view it answers, as the server's always is.
            view = JSON.stringify({
              ...JSON.parse(view),
              generation: JSON.parse(recorded(start)).generation + 1,
            });
            return route.fulfill({ status: 200, contentType: "application/json", body: view });
          });

          await page.goto("/");
          await expect(page.locator(".inspectah-statsbar")).toBeVisible();
          await sidebarLink(
            page.getByRole("navigation", { name: "Sections" }),
            place.section,
          ).click();
          await place.reach(page);
          await place.press(page);
          await expect(place.control(page)).toBeDisabled();
          if (moved) {
            // Past the frame in which a closed dialog settles focus.
            await twoFrames(page);
            await page.evaluate(() => {
              const link = document.querySelector<HTMLElement>("nav a");
              link?.focus();
              link?.blur();
            });
          }
          release();
          if (outcome === "fails" || place.section !== "Packages") {
            await expect(place.control(page)).toBeEnabled();
          } else {
            await expect(place.control(page)).toHaveCount(0);
          }
          if (moved) {
            // A late move of focus would have happened by then.
            await twoFrames(page);
            expect(
              await page.evaluate(() => document.activeElement?.tagName),
            ).toBe("BODY");
          } else {
            const target = outcome === "fails" ? place.control(page) : place.after(page);
            await expect(target).toBeFocused();
          }
        });
      }
    }
  }
});
