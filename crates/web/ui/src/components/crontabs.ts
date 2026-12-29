import type { CronFileDto, CrontabSwitchDto } from "../api/types";

/** A personal crontab the export can carry: a cron row with its switch. */
export type CrontabSwitchRow = Pick<CronFileDto, "path" | "host_path"> &
  CrontabSwitchDto;

/**
 * The cron rows that have a switch. The page draws one for each and the
 * sidebar counts them, so the two cannot disagree.
 */
export function crontabSwitches(
  cronFiles: readonly CronFileDto[],
): CrontabSwitchRow[] {
  return cronFiles.filter(
    (row): row is CronFileDto & CrontabSwitchDto => row.disposition !== undefined,
  );
}

/** Prefix of a cron file's Scheduled Tasks row id (Rust: `generic_row_id`). */
export const CRON_ROW_PREFIX = "cron:";

/** The id of a cron file's Scheduled Tasks row. */
export function cronRowId(path: string): string {
  return `${CRON_ROW_PREFIX}${path}`;
}
