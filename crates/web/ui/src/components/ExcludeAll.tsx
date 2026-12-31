import { useCallback, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import {
  Button,
  Dropdown,
  DropdownItem,
  DropdownList,
  MenuToggle,
  Modal,
  ModalBody,
  ModalFooter,
  ModalHeader,
} from "@patternfly/react-core";
import { EllipsisVIcon } from "@patternfly/react-icons";
import { ApiError } from "../api/types";
import { useFocusReturn } from "../hooks/useFocusReturn";
import { useLiveAnnouncement } from "../hooks/useLiveAnnouncement";
import type { PendingGuard } from "../hooks/usePendingGuard";
import { NOTHING_TO_CHANGE_PREFIX } from "./repoControl";
import { sectionHref } from "./sectionHref";

/** The slugs that reach the packages, by group and by section: these ask first. */
const PACKAGES_SLUGS: ReadonlySet<string> = new Set(["packages-group", "packages"]);

/**
 * A section link with its "Exclude all" menu beside it, as one list item.
 *
 * PatternFly's NavItem renders its own `<li>` and puts its children inside
 * the link, so it has no room for a second control. Wrapping a NavItem and
 * the menu in a `<div>` put a non-list-item straight inside the nav list
 * (axe aria-required-children and listitem). This renders the `<li>` and
 * link NavItem would, with PatternFly's nav classes, and the menu inside
 * the same item.
 *
 * The `data-group-*` attributes are what Ctrl+Shift+X looks up from the
 * focused link.
 */
export function NavItemWithKebab({
  sectionId,
  isActive,
  onSelect,
  groupSlug,
  groupLabel,
  kebab,
  children,
}: {
  sectionId: string;
  isActive: boolean;
  onSelect: (sectionId: string) => void;
  groupSlug: string;
  groupLabel: string;
  kebab: ReactNode;
  children: ReactNode;
}) {
  return (
    <li
      className="pf-v6-c-nav__item inspectah-sidebar__group-wrapper inspectah-sidebar__group-wrapper--singleton"
      data-group-slug={groupSlug}
      data-group-actionable="true"
      data-group-label={groupLabel}
    >
      <a
        href={sectionHref(sectionId)}
        className={isActive ? "pf-v6-c-nav__link pf-m-current" : "pf-v6-c-nav__link"}
        aria-current={isActive ? "page" : undefined}
        onClick={(e) => {
          e.preventDefault();
          onSelect(sectionId);
        }}
      >
        <span className="pf-v6-c-nav__link-text">{children}</span>
      </a>
      {kebab}
    </li>
  );
}

/**
 * The menu beside a section's link. Its toggle is disabled while the
 * request runs and takes its focus back afterwards. Key presses are left
 * to bubble: PatternFly opens and closes the menu from the window.
 */
function ExcludeAllMenu({
  slug,
  label,
  isPending,
  onExcludeAll,
}: {
  slug: string;
  label: string;
  isPending: boolean;
  onExcludeAll: (slug: string, label: string) => void;
}) {
  const [isOpen, setIsOpen] = useState(false);
  const toggleElement = useRef<HTMLSpanElement>(null);
  const returnFocus = useFocusReturn(isPending, () =>
    toggleElement.current?.querySelector("button")?.focus(),
  );
  return (
    <span
      ref={toggleElement}
      className="inspectah-sidebar__kebab"
      onClick={(e) => e.stopPropagation()}
    >
      <Dropdown
        className="inspectah-sidebar__menu"
        isOpen={isOpen}
        // The item leaves with the menu. The toggle has the focus before a
        // confirmation opens, so a cancelled one gives it back there.
        shouldFocusToggleOnSelect
        onSelect={(_event, value) => {
          setIsOpen(false);
          if (value === "exclude") {
            returnFocus();
            onExcludeAll(slug, label);
          }
        }}
        onOpenChange={setIsOpen}
        popperProps={{ position: "right" }}
        toggle={(toggleRef) => (
          <MenuToggle
            ref={toggleRef}
            variant="plain"
            onClick={(e) => {
              e.stopPropagation();
              e.preventDefault();
              setIsOpen(!isOpen);
            }}
            isExpanded={isOpen}
            isDisabled={isPending}
            aria-label={`Actions for ${label}`}
            data-testid={`kebab-${slug}`}
            className="inspectah-sidebar__kebab-toggle"
          >
            <EllipsisVIcon />
          </MenuToggle>
        )}
      >
        <DropdownList>
          <DropdownItem
            key="exclude"
            value="exclude"
            isDisabled={isPending}
            data-testid={`exclude-all-${slug}`}
          >
            Exclude all
          </DropdownItem>
        </DropdownList>
      </Dropdown>
    </span>
  );
}

export interface ExcludeAll {
  /**
   * The menu for `slug`, or null where there is nothing to exclude: an
   * all-advisory section, or one with no decision row at all, offers no
   * action that would change nothing.
   */
  menuFor: (slug: string, label: string) => ReactNode;
  /** Ctrl+Shift+X or Cmd+Shift+X, for the sidebar's own `onKeyDown`. */
  handleKeyDown: (e: KeyboardEvent) => void;
  /** The live region with the result, for inside the sidebar. */
  announcer: ReactNode;
  /** The Packages confirmation while it is open. */
  confirmDialog: ReactNode;
}

/**
 * "Exclude all" in a sidebar, the same on a single host and a fleet: the
 * menu beside each section, its shortcut, the confirmation for Packages
 * and the announcement of the result. It is the only bulk action: an
 * include of every row has no request (spec § 9.1).
 *
 * `targets` is the view's `batch_exclude_targets`, undefined until the
 * view loads, when nothing is offered. `onBatchToggle` rejects when the
 * change was refused or never sent; its owner shows the refusal on the
 * page, and only a success and a `nothing to change:` no-op are announced
 * here.
 */
export function useExcludeAll(
  targets: Record<string, number> | undefined,
  onBatchToggle: ((slug: string, include: boolean) => Promise<void>) | undefined,
  guard: PendingGuard,
): ExcludeAll {
  const { pendingKeys, runGuarded } = guard;
  const [toConfirm, setToConfirm] = useState<{ slug: string; label: string } | null>(null);
  const [announcement, announce] = useLiveAnnouncement();

  const send = useCallback(
    (slug: string, label: string) => {
      if (!onBatchToggle) return;
      runGuarded(slug, () =>
        onBatchToggle(slug, false)
          .then(() => announce(`All items excluded from ${label}`))
          .catch((err: unknown) => {
            // A 422 `nothing to change:` is the server refusing a batch
            // whose rows are all already excluded: nothing failed.
            if (
              err instanceof ApiError &&
              err.status === 422 &&
              err.message.startsWith(NOTHING_TO_CHANGE_PREFIX)
            ) {
              announce(`Nothing to change in ${label}: all items are already excluded`);
            }
          }),
      );
    },
    [announce, onBatchToggle, runGuarded],
  );

  const request = useCallback(
    (slug: string, label: string) => {
      if (PACKAGES_SLUGS.has(slug)) setToConfirm({ slug, label });
      else send(slug, label);
    },
    [send],
  );

  // Only a section that offers the menu renders the actionable wrapper, so
  // the shortcut does nothing on a reference section or on one the live
  // view gives nothing to exclude.
  const handleKeyDown = useCallback(
    (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || !e.shiftKey || e.altKey) return;
      if (e.key.toLowerCase() !== "x") return;
      const wrapper = (e.target as HTMLElement).closest<HTMLElement>(
        "[data-group-slug][data-group-actionable]",
      );
      if (!wrapper) return;
      e.preventDefault();
      request(
        wrapper.getAttribute("data-group-slug")!,
        wrapper.getAttribute("data-group-label")!,
      );
    },
    [request],
  );

  const confirm = () => {
    if (!toConfirm) return;
    setToConfirm(null);
    send(toConfirm.slug, toConfirm.label);
  };

  return {
    menuFor: (slug, label) =>
      onBatchToggle && (targets?.[slug] ?? 0) > 0 ? (
        <ExcludeAllMenu
          slug={slug}
          label={label}
          isPending={pendingKeys.has(slug)}
          onExcludeAll={request}
        />
      ) : null,
    handleKeyDown,
    // Polite: each result answers the key the user just pressed rather
    // than interrupting unprompted.
    announcer: (
      <div
        role="status"
        aria-live="polite"
        aria-atomic="true"
        className="pf-v6-screen-reader"
        data-testid="batch-toggle-announce"
      >
        <span key={announcement.id}>{announcement.text}</span>
      </div>
    ),
    confirmDialog: toConfirm ? (
      <Modal
        isOpen
        onClose={() => setToConfirm(null)}
        aria-label="Confirm package exclusion"
        variant="small"
        data-testid="packages-confirm-modal"
      >
        <ModalHeader title="Exclude all packages?" />
        <ModalBody>
          This will exclude all packages, producing an image missing critical
          runtime dependencies. Continue?
        </ModalBody>
        <ModalFooter>
          <Button variant="danger" onClick={confirm} data-testid="packages-confirm-yes">
            Exclude all
          </Button>
          <Button variant="link" onClick={() => setToConfirm(null)}>
            Cancel
          </Button>
        </ModalFooter>
      </Modal>
    ) : null,
  };
}
