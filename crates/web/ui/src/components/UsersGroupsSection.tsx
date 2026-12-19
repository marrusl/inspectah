import { useState, useCallback } from "react";
import {
  PageSection,
  Content,
  EmptyState,
  EmptyStateBody,
  Button,
  Alert,
  FormGroup,
  HelperText,
  HelperTextItem,
  Radio,
} from "@patternfly/react-core";
import type {
  CredentialsInImage,
  LocalUserDelivery,
  UserDecision,
  ViewResponse,
} from "../api/types";
import { ApiError } from "../api/types";
import {
  catalogLabel,
  catalogSentence,
  isCatalogKey,
} from "../catalog/catalog";
import { setLocalUserDelivery, setUserPassword } from "../api/client";
import type { PendingGuard } from "../hooks/usePendingGuard";
import type { ItemFailures } from "../hooks/useItemFailures";
import { UserCard } from "./UserCard";
import type { UserFailure } from "./UserCard";
import { UserArtifactPreview } from "./UserArtifactPreview";

export interface UsersGroupsSectionProps {
  users: UserDecision[];
  /** The section's delivery switch, from the view. */
  localUserDelivery: LocalUserDelivery;
  /**
   * What the export writes into the image that the scan kept, from the
   * view: the users plan decides, not the password choices, so a refused
   * user or one with no crypt hash does not set `hashes`.
   */
  credentialsInImage: CredentialsInImage;
  /**
   * Users the Image-delivery block creates with neither a password nor an
   * SSH key in the image, in plan order, from the view. Empty under
   * Provisioning.
   */
  imageUsersWithoutLogin: string[];
  sessionIsSensitive: boolean;
  onViewUpdate: (view: ViewResponse) => void;
  /**
   * Requests in flight, by username: a user's password requests. The owner
   * must outlive this section, which unmounts on a section switch.
   */
  pendingGuard: PendingGuard;
  /**
   * Failed requests, by username. Owned with the guard, so a failure that
   * lands while this section is unmounted is still shown when it mounts
   * again, and ended by the owner when the user record is replaced.
   */
  userFailures: ItemFailures<UserFailure>;
  /**
   * The delivery switch's request in flight, under one key. Owned with
   * `pendingGuard`, for the same reason.
   */
  deliveryGuard: PendingGuard;
  /** The delivery switch's failed request, under the same key. */
  deliveryFailures: ItemFailures<string>;
}

/** The one key of the delivery switch's guard and failure. */
const DELIVERY_KEY = "local-user-delivery";

/** The no-login warning's intent sentence: fixed UI copy, not API text. */
const NO_LOGIN_INTENT =
  "Under Image delivery, a user logs in with a password set here or kept by the scan, or with SSH keys the scan kept, which go into the image.";

const DELIVERY_FAILURE =
  "Failed to change local user delivery. Please try again.";

/**
 * What the switch says about a failed change. A refusal whose key is in
 * the catalog will not pass on a retry, so it shows the server's reason;
 * anything else, a network failure included, shows the generic message.
 */
function deliveryFailureText(err: unknown): string {
  return err instanceof ApiError && isCatalogKey(err.body.error)
    ? err.message
    : DELIVERY_FAILURE;
}
const PASSWORD_OPTION_FAILURE: UserFailure = {
  action: "password-option",
  message: "Failed to change the password option. Please try again.",
};
const NEW_PASSWORD_FAILURE: UserFailure = {
  action: "new-password",
  message: "Failed to set password. Please try again.",
};

export function UsersGroupsSection({
  users,
  localUserDelivery,
  credentialsInImage,
  imageUsersWithoutLogin,
  sessionIsSensitive,
  onViewUpdate,
  pendingGuard,
  userFailures,
  deliveryGuard,
  deliveryFailures,
}: UsersGroupsSectionProps) {
  const [previewOpen, setPreviewOpen] = useState(false);
  const { pendingKeys, runGuarded } = pendingGuard;
  const { failures, begin: beginAttempt, clear: clearFailure } = userFailures;
  const { pendingKeys: deliveryPending, runGuarded: runDelivery } =
    deliveryGuard;
  const { failures: deliveryFailure, begin: beginDeliveryAttempt } =
    deliveryFailures;

  const handleDeliveryChange = useCallback(
    (delivery: LocalUserDelivery) => {
      runDelivery(DELIVERY_KEY, () => {
        const recordFailure = beginDeliveryAttempt(DELIVERY_KEY);
        return setLocalUserDelivery(delivery)
          .then(onViewUpdate)
          .catch((err: unknown) => {
            recordFailure(deliveryFailureText(err));
          });
      });
    },
    [runDelivery, beginDeliveryAttempt, onViewUpdate],
  );

  /**
   * Sends the password choice. For a new password, `hashPassword` runs
   * inside the guard, so a second click while it hashes is dropped too.
   * A choice that fails, in the hash or in the request, is recorded in
   * `userFailures`, which the user's card shows. Returns the outcome
   * (rejecting on failure), or `undefined` when the user already has a
   * request in flight and this one was dropped.
   */
  const handlePasswordChange = useCallback(
    (
      username: string,
      choice: "none" | "preserve" | "new",
      hashPassword?: () => Promise<string>,
    ): Promise<void> | undefined => {
      let outcome: Promise<void> | undefined;
      runGuarded(username, () => {
        const recordFailure = beginAttempt(username);
        outcome = (async () => {
          try {
            const hash = hashPassword ? await hashPassword() : undefined;
            const view = await setUserPassword(username, choice, hash);
            onViewUpdate(view);
          } catch (err) {
            recordFailure(
              choice === "new" ? NEW_PASSWORD_FAILURE : PASSWORD_OPTION_FAILURE,
            );
            throw err;
          }
        })();
        // The caller handles the rejection through `outcome`; the guard
        // only needs to know when it settles.
        return outcome.catch(() => {});
      });
      return outcome;
    },
    [runGuarded, onViewUpdate, beginAttempt],
  );

  const image = localUserDelivery === "image";
  const deliveryIsPending = deliveryPending.has(DELIVERY_KEY);
  const shownDeliveryFailure = deliveryFailure.get(DELIVERY_KEY);

  if (users.length === 0) {
    return (
      <PageSection>
        <Content>
          <h2>Users &amp; Groups</h2>
        </Content>
        <EmptyState titleText="No non-system users detected" headingLevel="h3">
          <EmptyStateBody>
            This system has no non-system users (UID 1000&ndash;59999) that
            require migration decisions.
          </EmptyStateBody>
        </EmptyState>
      </PageSection>
    );
  }

  return (
    <PageSection>
      <Content>
        <h2>Users &amp; Groups</h2>
      </Content>

      <Alert
        variant="info"
        isInline
        title="User migration produces Kickstart and Blueprint TOML artifacts for the output tarball."
        style={{ marginBottom: "var(--pf-t--global--spacer--md)" }}
      />

      {sessionIsSensitive && (
        <Alert
          variant="warning"
          isInline
          title="This session contains sensitive data (password hashes). Export will require explicit acknowledgment."
          style={{ marginBottom: "var(--pf-t--global--spacer--md)" }}
        />
      )}

      <div
        style={{
          display: "flex",
          alignItems: "center",
          gap: "var(--pf-t--global--spacer--sm)",
          marginBottom: "var(--pf-t--global--spacer--md)",
        }}
      >
        <span
          style={{
            fontSize: "var(--pf-t--global--font--size--sm)",
            opacity: 0.7,
          }}
        >
          {users.length} user{users.length !== 1 ? "s" : ""} detected
        </span>
        <Button
          variant="secondary"
          size="sm"
          onClick={() => setPreviewOpen(true)}
        >
          Preview Artifacts
        </Button>
      </div>

      <FormGroup
        role="radiogroup"
        fieldId="local-user-delivery"
        label="Local user delivery"
        style={{ marginBottom: "var(--pf-t--global--spacer--md)" }}
      >
        <Radio
          id="local-user-delivery-provisioning"
          name="local-user-delivery"
          label="Provisioning"
          description="The kickstart and blueprint create each local user the base image lacks. The Containerfile creates none."
          isChecked={!image}
          isDisabled={deliveryIsPending}
          onChange={() => handleDeliveryChange("provisioning")}
        />
        <Radio
          id="local-user-delivery-image"
          name="local-user-delivery"
          label="Image"
          description="The Containerfile also creates each local user the base image lacks, unless a package in the image creates it. Not recommended for production."
          isChecked={image}
          isDisabled={deliveryIsPending}
          onChange={() => handleDeliveryChange("image")}
        />
        {image && (
          <Alert
            variant="warning"
            isInline
            title="Local users in the image are not recommended for production."
            style={{ marginTop: "var(--pf-t--global--spacer--sm)" }}
          >
            Use Image delivery for testing. Production hosts get their local
            users from the kickstart or blueprint.
          </Alert>
        )}
        {/* What the scan kept that goes into the image (spec § 5). Said
            once, whichever users it is for, the hash sentence first. */}
        {(credentialsInImage.hashes || credentialsInImage.keys) && (
          <Alert
            variant="warning"
            isInline
            title={
              credentialsInImage.hashes
                ? "A kept password hash is written into an image layer."
                : catalogLabel("kept_ssh_keys_in_image")
            }
            style={{ marginTop: "var(--pf-t--global--spacer--sm)" }}
          >
            {credentialsInImage.hashes && (
              <p>{catalogSentence({ kind: "preserved_hashes_in_image" })}</p>
            )}
            {credentialsInImage.keys && (
              <p>{catalogSentence({ kind: "kept_ssh_keys_in_image" })}</p>
            )}
          </Alert>
        )}
        {image && imageUsersWithoutLogin.length > 0 && (
          <Alert
            variant="warning"
            isInline
            title={catalogLabel("image_user_without_login")}
            style={{ marginTop: "var(--pf-t--global--spacer--sm)" }}
          >
            <p>{NO_LOGIN_INTENT}</p>
            {imageUsersWithoutLogin.map((name) => (
              <p key={name}>
                {catalogSentence({ kind: "image_user_without_login", name })}
              </p>
            ))}
          </Alert>
        )}
        <HelperText isLiveRegion data-testid="local-user-delivery-failure">
          {shownDeliveryFailure && (
            <HelperTextItem variant="error">
              {shownDeliveryFailure}
            </HelperTextItem>
          )}
        </HelperText>
      </FormGroup>

      {users.map((user) => (
        <UserCard
          key={user.name}
          user={user}
          isPending={pendingKeys.has(user.name)}
          onPasswordChange={handlePasswordChange}
          failure={failures.get(user.name)}
          onClearFailure={() => clearFailure(user.name)}
        />
      ))}

      <UserArtifactPreview
        isOpen={previewOpen}
        onClose={() => setPreviewOpen(false)}
      />
    </PageSection>
  );
}
