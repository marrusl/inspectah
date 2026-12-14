import { Modal, ModalBody, ModalHeader } from "@patternfly/react-core";

interface ShortcutGroup {
  title: string;
  shortcuts: { keys: string; description: string }[];
}

/**
 * The shortcuts for one mode. Single host navigates the sidebar's groups by
 * number (`useKeyboard`; the sidebar shows 7, see `useGroups`) and has the
 * sidebar's group exclude (`Sidebar.tsx`); a fleet's sidebar has neither,
 * and numbers its sections.
 */
function shortcutGroups(isAggregateMode: boolean): ShortcutGroup[] {
  return [
    {
      title: "Navigation",
      shortcuts: [
        { keys: "j / ArrowDown", description: "Next item" },
        { keys: "k / ArrowUp", description: "Previous item" },
        { keys: "g", description: "First item" },
        { keys: "G", description: "Last item" },
        isAggregateMode
          ? { keys: "1-9", description: "Jump to section by index" }
          : { keys: "1-7", description: "Jump to sidebar group by position" },
      ],
    },
    {
      title: "Actions",
      shortcuts: [
        { keys: "Space / x", description: "Toggle include/exclude" },
        { keys: "Enter", description: "Expand/collapse detail" },
      ],
    },
    {
      title: "Global",
      shortcuts: [
        { keys: "/", description: "Open section search (current section)" },
        { keys: "Ctrl+K", description: "Focus global search" },
        { keys: "Ctrl+Z", description: "Undo" },
        { keys: "Ctrl+Shift+Z", description: "Redo" },
        { keys: "Ctrl+E", description: "Toggle Containerfile panel" },
        { keys: "Ctrl+Shift+E", description: "Export" },
        ...(isAggregateMode
          ? []
          : [
              {
                keys: "Ctrl+Shift+X",
                description:
                  "Exclude all in the section whose sidebar link has focus, except a default target",
              },
            ]),
        { keys: "?", description: "Show keyboard shortcuts" },
        { keys: "Escape", description: "Close search / overlay" },
      ],
    },
  ];
}

export interface ShortcutOverlayProps {
  isOpen: boolean;
  onClose: () => void;
  /** Additional shortcuts appended to the Global group. */
  extraShortcuts?: Array<{ key: string; description: string }>;
  /** Fleet mode: flat section numbering and no sidebar group exclude. */
  isAggregateMode?: boolean;
}

/**
 * Modal overlay listing all keyboard shortcuts, organized by category.
 * Opened by pressing `?`, closed by `Escape` or `?` again.
 */
export function ShortcutOverlay({
  isOpen,
  onClose,
  extraShortcuts,
  isAggregateMode = false,
}: ShortcutOverlayProps) {
  if (!isOpen) return null;

  const baseGroups = shortcutGroups(isAggregateMode);

  // Merge extra shortcuts into the Global group
  const groups = extraShortcuts?.length
    ? baseGroups.map((group) =>
        group.title === "Global"
          ? {
              ...group,
              shortcuts: [
                ...group.shortcuts,
                ...extraShortcuts.map((s) => ({
                  keys: s.key,
                  description: s.description,
                })),
              ],
            }
          : group,
      )
    : baseGroups;

  return (
    <Modal
      isOpen={isOpen}
      onClose={onClose}
      aria-label="Keyboard shortcuts"
      variant="medium"
      data-testid="shortcut-overlay"
    >
      <ModalHeader title="Keyboard Shortcuts" />
      <ModalBody>
        {groups.map((group) => (
          <div
            key={group.title}
            style={{ marginBottom: "var(--pf-t--global--spacer--lg)" }}
          >
            <h4
              style={{
                marginBottom: "var(--pf-t--global--spacer--sm)",
                fontWeight: 600,
              }}
            >
              {group.title}
            </h4>
            <table
              style={{ width: "100%", borderCollapse: "collapse" }}
              data-testid={`shortcuts-${group.title.toLowerCase()}`}
            >
              <tbody>
                {group.shortcuts.map((sc) => (
                  <tr key={sc.keys}>
                    <td
                      style={{
                        padding:
                          "var(--pf-t--global--spacer--xs) var(--pf-t--global--spacer--sm)",
                        fontFamily: "var(--pf-t--global--font--family--mono)",
                        fontSize: "var(--pf-t--global--font--size--sm)",
                        whiteSpace: "nowrap",
                        width: "40%",
                      }}
                    >
                      {sc.keys}
                    </td>
                    <td
                      style={{
                        padding:
                          "var(--pf-t--global--spacer--xs) var(--pf-t--global--spacer--sm)",
                      }}
                    >
                      {sc.description}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ))}
      </ModalBody>
    </Modal>
  );
}
