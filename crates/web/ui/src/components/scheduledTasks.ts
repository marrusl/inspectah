import type {
  AtJobOutcome,
  ContextItem,
  CronFileDto,
  CronFileOutcome,
  CronLine,
  ItemId,
  LocalTimerOutcome,
  LocalTimerView,
  ProvisionedCronUser,
} from "../api/types";
import { catalogLabel, catalogSentence } from "../catalog/catalog";
import { CRON_ROW_PREFIX, cronRowId } from "./crontabs";
import { PACKAGE_ITEM_PREFIX } from "./PackageList";

/** What the image does with a task: a catalog message. */
export type TaskOutcome = CronFileOutcome | AtJobOutcome | LocalTimerOutcome;

/** A link from a task's row to the row that decides something about it. */
export interface TaskLink {
  sectionId: string;
  /** The row to open. Absent on a link to the section as a whole. */
  itemId?: string;
  /** The link's text. */
  text: string;
  /** Its accessible name, which holds `text` and names the row it opens. */
  name: string;
}

/** A row of the Scheduled Tasks page. */
export interface TaskRow {
  id: string;
  title: string;
  /** What stands beside the title: a period, a schedule, who queued it. */
  note?: string;
  /** Absent in "From packages", whose group says it once for every row. */
  outcome?: TaskOutcome;
  /** The rows that decide the task's file and its unit. */
  links: TaskLink[];
  /** The row that can make cron run a copied file nothing runs. */
  runnerLink?: TaskLink;
  /** Users the jobs run as who are created at provisioning. */
  provisionedUsers: readonly ProvisionedCronUser[];
  jobs: readonly CronLine[];
  /** A timer's description and command, which search matches. */
  detail?: string;
}

/** The outcomes that carry a label: the task will not run in the image. */
const LABEL_COLORS: Partial<Record<TaskOutcome["kind"], "grey" | "orange">> = {
  cron_file_not_collected: "grey",
  crontab_not_carried: "grey",
  at_job_not_carried: "grey",
  at_job_command_not_recorded: "grey",
  // The operator can fix these two.
  cron_not_installed: "orange",
  cron_service_not_enabled: "orange",
};

/** The label before an outcome's sentence, if it has one. */
export function outcomeLabel(
  outcome: TaskOutcome,
): { text: string; color: "grey" | "orange" } | null {
  const color = LABEL_COLORS[outcome.kind];
  return color === undefined
    ? null
    : { text: catalogLabel(outcome.kind, "reason"), color };
}

/** The sections the page links to, by id, as the sidebar names them. */
const LINK_TEXT = {
  config: "Configuration Files",
  packages: "Packages",
  units: "Systemd units",
  users_groups: "Users & Groups",
};

/** The link to the row `itemId` in a section; `target` is what it is about. */
export function taskLink(
  sectionId: keyof typeof LINK_TEXT,
  target: string,
  itemId: string,
): TaskLink {
  const text = LINK_TEXT[sectionId];
  return { sectionId, itemId, text, name: `${target} in ${text}` };
}

/** The link from "From packages" to the section that decides its rows. */
export const PACKAGES_LINK: TaskLink = {
  sectionId: "packages",
  text: LINK_TEXT.packages,
  name: LINK_TEXT.packages,
};

/** The sentence for a user the image does not have yet. */
export function provisionedUserText(user: ProvisionedCronUser): string {
  return catalogSentence({
    kind: user.has_reboot_job
      ? "cron_user_provisioned_with_reboot_job"
      : "cron_user_provisioned",
    name: user.name,
  });
}

/** All a row says about the image, for the announcement of a change. */
export function rowText(row: TaskRow): string {
  if (row.outcome === undefined) return "";
  const label = outcomeLabel(row.outcome);
  return [
    ...(label ? [`${label.text}.`] : []),
    catalogSentence(row.outcome),
    ...row.provisionedUsers.map(provisionedUserText),
  ].join(" ");
}

/** The view's part of the rows, and how to name a Configuration Files row. */
export interface TaskRowContext {
  cronFiles: readonly CronFileDto[];
  localTimers: readonly LocalTimerView[];
  configItemId: (path: string) => string;
}

function runnerLink(row: ItemId | undefined): TaskLink | undefined {
  switch (row?.kind) {
    case "Package": {
      const { name, arch } = row.key;
      return taskLink("packages", name, `${PACKAGE_ITEM_PREFIX}${name}.${arch}`);
    }
    case "Unit":
      return taskLink("units", row.key.unit, row.key.unit);
    default:
      return undefined;
  }
}

function timerLinks(
  item: ContextItem,
  timer: LocalTimerView | undefined,
  configItemId: (path: string) => string,
): TaskLink[] {
  const links: TaskLink[] = [];
  const unitLink =
    item.unit !== undefined && item.unit_row
      ? taskLink("units", item.unit, item.unit)
      : undefined;
  const file = timer?.file_row;
  if (file?.kind === "Config") {
    links.push(taskLink("config", file.key.path, configItemId(file.key.path)));
  } else if (file?.kind === "DropIn") {
    const { path } = file.key;
    // The drop-in's row key (`rowKey` in `unitOutcome.ts`).
    const fileLink = taskLink("units", path, JSON.stringify(["dropin", path]));
    // Beside a link to the unit's own row in the same section, say which
    // of the two this one is.
    links.push(
      unitLink === undefined
        ? fileLink
        : {
            ...fileLink,
            text: `Timer file in ${fileLink.text}`,
            name: `Timer file in ${fileLink.text}: ${path}`,
          },
    );
  }
  if (unitLink !== undefined) links.push(unitLink);
  return links;
}

/** What the page and global search call a `scheduled_tasks` item. */
export function taskTitle(item: ContextItem): string {
  if (item.at_job !== undefined) {
    return item.at_job.command.trim() || `/${item.title}`;
  }
  return item.id.startsWith(CRON_ROW_PREFIX)
    ? `/${item.id.slice(CRON_ROW_PREFIX.length)}`
    : (item.unit ?? item.title);
}

/** The page's row for a `scheduled_tasks` item, joined to the view. */
export function taskRow(
  item: ContextItem,
  { cronFiles, localTimers, configItemId }: TaskRowContext,
): TaskRow {
  const title = taskTitle(item);
  const none = {
    id: item.id,
    title,
    provisionedUsers: [],
    jobs: [],
    links: [],
  };
  const { at_job: atJob, jobs } = item;
  if (atJob !== undefined) {
    return {
      ...none,
      note: atJob.user ? `queued by ${atJob.user}` : undefined,
      outcome: atJob.outcome,
    };
  }
  if (jobs !== undefined) {
    const file = cronFiles.find((c) => cronRowId(c.path) === item.id);
    return {
      ...none,
      note: item.period,
      outcome: file?.outcome,
      links:
        item.config_path === undefined
          ? []
          : [taskLink("config", title, configItemId(item.config_path))],
      runnerLink: runnerLink(file?.runner_row),
      provisionedUsers: file?.provisioned_users ?? [],
      jobs,
    };
  }
  const timer = localTimers.find((t) => t.id === item.id);
  return {
    ...none,
    note: item.subtitle ?? undefined,
    outcome: timer?.outcome,
    links: timerLinks(item, timer, configItemId),
    detail: item.detail?.trim() ? item.detail : undefined,
  };
}
