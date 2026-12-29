import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Badge,
  Button,
  Content,
  ExpandableSection,
  Label,
} from "@patternfly/react-core";
import { AngleDownIcon, AngleRightIcon } from "@patternfly/react-icons";
import type {
  CronFileDto,
  CronLine,
  LocalTimerView,
  ReferenceSection,
} from "../api/types";
import { catalogSentence } from "../catalog/catalog";
import {
  FROM_PACKAGES_TEXT,
  SCHEDULED_TASKS_INTRO,
  subsectionName,
} from "../catalog/sectionText";
import type { CrontabControls } from "../hooks/useCrontabControls";
import { useLiveAnnouncement } from "../hooks/useLiveAnnouncement";
import { CrontabSwitch } from "./CrontabSwitch";
import { cronRowId } from "./crontabs";
import {
  PACKAGES_LINK,
  outcomeLabel,
  provisionedUserText,
  rowText,
  taskLink,
  taskRow,
  type TaskLink,
  type TaskRow,
} from "./scheduledTasks";
import { sectionHref } from "./sectionHref";
import { USER_ITEM_PREFIX } from "./UserCard";

/** The collapsed group: the tasks that come with packages. */
const FROM_PACKAGES = "from_packages";

/** How many of a file's jobs show before "Show N more". */
const JOBS_SHOWN = 5;

/** How many changed rows one announcement reads out. */
const CHANGES_ANNOUNCED = 3;

export interface ScheduledTasksSectionProps {
  /** `scheduled_tasks`, with at least one row. */
  section: ReferenceSection;
  cronFiles: readonly CronFileDto[];
  localTimers: readonly LocalTimerView[];
  crontabControls: CrontabControls;
  /** The item id a link to a Configuration path reveals. */
  configItemId: (path: string) => string;
  /** A row being revealed: its group opens, and its jobs and details show. */
  revealItemId?: string;
  /** Opens a row in another section, or the section when given no row. */
  onNavigate: (sectionId: string, itemId?: string) => void;
}

/** What happens to each of the host's scheduled tasks in the image. */
export function ScheduledTasksSection({
  section,
  cronFiles,
  localTimers,
  crontabControls,
  configItemId,
  revealItemId,
  onNavigate,
}: ScheduledTasksSectionProps) {
  const groups = useMemo(
    () =>
      (section.subsections ?? []).map((group) => ({
        id: group.id,
        name: subsectionName(section.id, group),
        rows: group.items.map((item) =>
          taskRow(item, { cronFiles, localTimers, configItemId }),
        ),
      })),
    [section, cronFiles, localTimers, configItemId],
  );
  const rows = useMemo(() => groups.flatMap((group) => group.rows), [groups]);
  const announcement = useChangeAnnouncement(rows);

  return (
    <>
      <Content component="p" className="inspectah-task-text">
        {SCHEDULED_TASKS_INTRO}
      </Content>
      {groups.map(({ id, name, rows }) => {
        const list = (labelledBy: string) => (
          <div role="list" aria-labelledby={labelledBy}>
            {rows.map((row, i) => (
              <TaskRowItem
                key={row.id}
                row={row}
                domId={`task-${id}-${i}`}
                crontabControls={crontabControls}
                revealed={revealItemId === row.id}
                onNavigate={onNavigate}
              />
            ))}
          </div>
        );
        if (id === FROM_PACKAGES) {
          return (
            <PackageTasks
              key={id}
              name={name}
              count={rows.length}
              revealed={rows.some((row) => row.id === revealItemId)}
              onNavigate={onNavigate}
            >
              {list}
            </PackageTasks>
          );
        }
        const headingId = `subsection-${id}`;
        return (
          <section
            key={id}
            className="inspectah-context-subsection"
            aria-labelledby={headingId}
          >
            <h3 id={headingId} className="inspectah-context-subsection__label">
              {name}
            </h3>
            {list(headingId)}
          </section>
        );
      })}
      <div
        className="inspectah-sr-only"
        role="status"
        aria-live="polite"
        aria-atomic="true"
        data-testid="scheduled-tasks-announcer"
      >
        <span key={announcement.id}>{announcement.text}</span>
      </div>
    </>
  );
}

/**
 * What to say after a change: the new text of each row whose text differs
 * from the last render's, with its title. Nothing on the first render.
 */
function useChangeAnnouncement(rows: readonly TaskRow[]) {
  const [announcement, announce] = useLiveAnnouncement();
  const shown = useRef<Map<string, string>>();
  useEffect(() => {
    const before = shown.current;
    shown.current = new Map(rows.map((row) => [row.id, rowText(row)]));
    if (before === undefined) return;
    const changed = rows.filter((row) => before.get(row.id) !== rowText(row));
    if (changed.length === 0) return;
    const more = changed.length - CHANGES_ANNOUNCED;
    announce(
      [
        ...changed
          .slice(0, CHANGES_ANNOUNCED)
          .map((row) => `${row.title}: ${rowText(row)}`),
        ...(more > 0 ? [`${more} more changed.`] : []),
      ].join(" "),
    );
  }, [rows, announce]);
  return announcement;
}

function RowLink({
  link,
  onNavigate,
}: {
  link: TaskLink;
  onNavigate: ScheduledTasksSectionProps["onNavigate"];
}) {
  return (
    <a
      href={sectionHref(link.sectionId)}
      aria-label={link.name === link.text ? undefined : link.name}
      onClick={(e) => {
        e.preventDefault();
        onNavigate(link.sectionId, link.itemId);
      }}
    >
      {link.text}
    </a>
  );
}

/** Whether a disclosure is open. One that is revealed opens in that render. */
function useOpenOnReveal(revealed: boolean) {
  const [expanded, setExpanded] = useState(revealed);
  const [wasRevealed, setWasRevealed] = useState(revealed);
  if (revealed !== wasRevealed) {
    setWasRevealed(revealed);
    if (revealed) setExpanded(true);
  }
  return [expanded, setExpanded] as const;
}

/** The collapsed group, which opens in the render that reveals its row. */
function PackageTasks({
  name,
  count,
  revealed,
  onNavigate,
  children,
}: {
  name: string;
  count: number;
  revealed: boolean;
  onNavigate: ScheduledTasksSectionProps["onNavigate"];
  children: (labelledBy: string) => ReactNode;
}) {
  const [expanded, setExpanded] = useOpenOnReveal(revealed);
  const toggleId = `subsection-${FROM_PACKAGES}`;
  return (
    <ExpandableSection
      className="inspectah-context-subsection"
      data-testid="scheduled-tasks-from-packages"
      toggleWrapper="h3"
      toggleId={toggleId}
      contentId={`${toggleId}-rows`}
      toggleContent={
        <>
          {name} <Badge isRead>{count}</Badge>
        </>
      }
      isExpanded={expanded}
      onToggle={(_event, isExpanded) => setExpanded(isExpanded)}
    >
      <p className="inspectah-task-text">
        {FROM_PACKAGES_TEXT} <RowLink link={PACKAGES_LINK} onNavigate={onNavigate} />
      </p>
      {children(toggleId)}
    </ExpandableSection>
  );
}

function TaskRowItem({
  row,
  domId,
  crontabControls,
  revealed,
  onNavigate,
}: {
  row: TaskRow;
  /** The prefix of the row's DOM ids, from its place, never host text. */
  domId: string;
  crontabControls: CrontabControls;
  revealed: boolean;
  onNavigate: ScheduledTasksSectionProps["onNavigate"];
}) {
  const crontab = crontabControls.rows.find((c) => cronRowId(c.path) === row.id);
  const label = row.outcome && outcomeLabel(row.outcome);
  const outcomeId = `${domId}-outcome`;
  const detailsId = `${domId}-details`;
  // A reveal does not say what the search matched, so it always opens them.
  const [detailsOpen, setDetailsOpen] = useOpenOnReveal(revealed);
  return (
    <div
      role="listitem"
      data-testid={`context-item-${row.id}`}
      className="inspectah-context-row"
      tabIndex={-1}
    >
      <div className="inspectah-context-row__main inspectah-context-row__main--control">
        <div className="inspectah-context-row__name inspectah-task__name">
          <span className="inspectah-context-row__title">{row.title}</span>
          {row.note !== undefined && (
            <span className="inspectah-context-row__subtitle">{row.note}</span>
          )}
        </div>
        {crontab && (
          <CrontabSwitch
            row={crontab}
            controls={crontabControls}
            describedBy={outcomeId}
          />
        )}
        {(row.links.length > 0 || row.detail !== undefined) && (
          <div className="inspectah-task__links">
            {row.links.map((link) => (
              <RowLink key={link.name} link={link} onNavigate={onNavigate} />
            ))}
            {row.detail !== undefined && (
              <Button
                variant="link"
                isInline
                icon={detailsOpen ? <AngleDownIcon /> : <AngleRightIcon />}
                aria-label={`Details for ${row.title}`}
                aria-expanded={detailsOpen}
                aria-controls={detailsId}
                onClick={() => setDetailsOpen((open) => !open)}
              >
                Details
              </Button>
            )}
          </div>
        )}
        {row.outcome && (
          <div className="inspectah-task__outcome">
            <span id={outcomeId}>
              {label && (
                <>
                  <Label color={label.color} variant="outline" isCompact>
                    {label.text}
                  </Label>{" "}
                </>
              )}
              {catalogSentence(row.outcome)}
            </span>{" "}
            {row.runnerLink && (
              <RowLink link={row.runnerLink} onNavigate={onNavigate} />
            )}
          </div>
        )}
        {row.provisionedUsers.map((user) => (
          <div key={user.name} className="inspectah-task__outcome">
            {provisionedUserText(user)}{" "}
            <RowLink
              link={taskLink("users_groups", user.name, `${USER_ITEM_PREFIX}${user.name}`)}
              onNavigate={onNavigate}
            />
          </div>
        ))}
      </div>
      {row.jobs.length > 0 && (
        <JobLines path={row.title} jobs={row.jobs} revealed={revealed} />
      )}
      {/* Always in the document, so `aria-controls` names an element. */}
      {row.detail !== undefined && (
        <pre
          id={detailsId}
          className="inspectah-context-row__detail"
          hidden={!detailsOpen}
        >
          {row.detail}
        </pre>
      )}
    </div>
  );
}

/** A file's jobs, the first few until the operator or a reveal asks. */
function JobLines({
  path,
  jobs,
  revealed,
}: {
  path: string;
  jobs: readonly CronLine[];
  revealed: boolean;
}) {
  const [showAll, setShowAll] = useState(revealed);
  if (revealed && !showAll) setShowAll(true);
  const firstNew = useRef<HTMLDivElement>(null);
  const focusFirstNew = useRef(false);
  useEffect(() => {
    if (!showAll || !focusFirstNew.current) return;
    focusFirstNew.current = false;
    firstNew.current?.focus();
  }, [showAll]);

  const more = jobs.length - JOBS_SHOWN;
  return (
    <>
      <div role="list" aria-label={`Jobs in ${path}`} className="inspectah-task__jobs">
        {(showAll ? jobs : jobs.slice(0, JOBS_SHOWN)).map((job, i) => (
          <div
            key={i}
            role="listitem"
            className={
              job.user === undefined
                ? "inspectah-task__job inspectah-task__job--no-user"
                : "inspectah-task__job"
            }
            ref={i === JOBS_SHOWN ? firstNew : undefined}
            tabIndex={i === JOBS_SHOWN ? -1 : undefined}
          >
            <span>{job.schedule}</span>{" "}
            {job.user !== undefined && (
              <>
                <span>{job.user}</span>{" "}
              </>
            )}
            <span>{job.command}</span>
          </div>
        ))}
      </div>
      {more > 0 && !showAll && (
        <Button
          variant="link"
          isInline
          className="inspectah-task__more"
          aria-label={`Show ${more} more jobs in ${path}`}
          onClick={() => {
            focusFirstNew.current = true;
            setShowAll(true);
          }}
        >
          {`Show ${more} more`}
        </Button>
      )}
    </>
  );
}
