import type { AccountRef, ClampReason, PathRecord } from "../api/types";

/** Leads every line of the detail: it is the host's record, not the image's. */
const SOURCE_HOST_LABEL = "On the source host:";

/** The detail when the scan recorded nothing at the row's path. */
export const OWNERSHIP_NOT_RECORDED = "ownership not recorded";

const CLAMP_REASON_TEXT: Record<ClampReason, string> = {
  world_writable_under_etc: "world-writable under /etc",
};

function accountText(account: AccountRef): string {
  if (account.kind === "named") return `${account.name} (${account.id})`;
  return account.host_name != null
    ? `${account.host_name} (${account.id})`
    : `${account.id} (no name on the host)`;
}

/** What the scan recorded, after the source-host label. */
function hostText(record: PathRecord | null | undefined): string {
  if (record == null) return OWNERSHIP_NOT_RECORDED;
  if (record.kind === "symlink") {
    return "a symbolic link, whose own owner is not carried";
  }
  const host = record.host;
  if (host.state === "unknown") {
    return `ownership could not be read (${host.reason})`;
  }
  return `owner ${accountText(host.owner)}, group ${accountText(host.group)}, mode ${host.mode}`;
}

/**
 * The clamp the scan recorded, or `null`. It is the scan's narrowing, not
 * the image's mode: the plan can narrow it further (a group that falls
 * back to root loses its bits), so this never claims an image result.
 */
function clampText(record: PathRecord | null | undefined): string | null {
  if (record == null || record.kind === "symlink" || !record.clamp) return null;
  if (record.host.state !== "recorded") return null;
  const reason = CLAMP_REASON_TEXT[record.clamp.reason];
  const narrowed = `Mode narrowed from ${record.host.mode} to ${record.clamp.mode} by the scan`;
  return reason ? `${narrowed} (${reason})` : narrowed;
}

export interface HostOwnershipProps {
  /** The row's `ownership`; absent or `null` when the scan recorded none. */
  record: PathRecord | null | undefined;
  testId: string;
  className?: string;
  /** For a row that names itself and points `aria-describedby` here. */
  id?: string;
}

/**
 * A carried row's read-only host ownership (§ 7 of the carried-file
 * ownership spec): owner, group and mode as the source host had them, and
 * the clamp when the scan narrowed the mode. Text only; nothing edits it.
 */
export function HostOwnership({
  record,
  testId,
  className,
  id,
}: HostOwnershipProps) {
  const clamp = clampText(record);
  return (
    <div id={id} data-testid={testId} className={className}>
      <div>
        {SOURCE_HOST_LABEL} {hostText(record)}
      </div>
      {clamp && <div>{clamp}</div>}
    </div>
  );
}
