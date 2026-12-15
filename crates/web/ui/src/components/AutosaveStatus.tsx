import { Content, Label, ToolbarItem } from "@patternfly/react-core";
import { CheckCircleIcon } from "@patternfly/react-icons";
import { useAutosaveState } from "../hooks/useAutosaveState";

/**
 * The toolbar's save status (autosave spec § 2.5): "Changes saved" after a
 * save, hidden below `lg` where the toolbar is crowded; a "Not saved"
 * warning label at every width while saving fails, which stays in view
 * when the page alert scrolls away; nothing before any save. Neither is a
 * control or a live region: the alert's own status region announces.
 */
export function AutosaveStatus() {
  const state = useAutosaveState();
  if (state?.state === "saved") {
    return (
      <ToolbarItem visibility={{ default: "hidden", lg: "visible" }}>
        <Content component="small">
          <CheckCircleIcon
            aria-hidden="true"
            color="var(--pf-t--global--icon--color--status--success--default)"
          />{" "}
          Changes saved
        </Content>
      </ToolbarItem>
    );
  }
  if (state?.state === "failed") {
    return (
      <ToolbarItem>
        <Label status="warning">Not saved</Label>
      </ToolbarItem>
    );
  }
  return null;
}
