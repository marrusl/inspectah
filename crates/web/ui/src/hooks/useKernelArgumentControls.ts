import { useCallback, useEffect, useMemo } from "react";
import type { KernelArgumentDto, RefinementOp, ViewResponse } from "../api/types";
import { applyOp } from "../api/client";
import { usePendingGuard } from "./usePendingGuard";
import { useItemFailures } from "./useItemFailures";
import type { HistoryChange } from "../components/userHistory";

/**
 * What a single host's kernel argument rows send, and what they show
 * while and after a request is in flight (kernel argument rows spec § 7,
 * Single host). Built by an owner that stays mounted for the session.
 */
export interface KernelArgumentControls {
  /** A request for the row `name` is in flight. */
  isPending: (name: string) => boolean;
  /** The row's last refused or failed include or exclude, as its failure line shows it. */
  includeFailure: (name: string) => string | undefined;
  /** The row's last refused edit or discard, as its editor shows it. */
  editFailure: (name: string) => string | undefined;
  /** Include or exclude the row. */
  setInclude: (name: string, include: boolean) => void;
  /** Type `content` as the row's value; resolves true when applied. */
  applyEdit: (name: string, content: string) => Promise<boolean>;
  /** Discard the row's typed value `hash`; resolves true when applied. */
  discard: (name: string, hash: string) => Promise<boolean>;
  /** The operator closed the editor: its shown refusal is acknowledged. */
  dismissEditFailure: (name: string) => void;
}

export interface KernelArgumentControlsOptions {
  /** The rows on screen: a failure ends when its row leaves the view. */
  rows: readonly KernelArgumentDto[];
  onViewUpdate: (view: ViewResponse) => void;
  onMutationError: (err: Error) => void;
  /** Bumped after a successful reset, which ends every failure. */
  resetCounter?: number;
  /** Set after a successful Undo or Redo, which ends every failure. */
  historyChange?: HistoryChange;
}

/**
 * The guard key of a kernel argument row: include, exclude, edit and
 * discard name the same item, so they share it
 * (`process-docs/skills/web-ui-direct-request-guard.md`).
 */
export function kernelArgumentGuardKey(name: string): string {
  return JSON.stringify(["kernel-argument", name]);
}

function asError(err: unknown): Error {
  return err instanceof Error ? err : new Error(String(err));
}

/**
 * The guard and the kept failures of a single host's kernel argument
 * rows. Call it from a component that stays mounted for the session
 * (`MainContent`), so a request in flight and its failure survive a
 * section switch. A reset or any Undo or Redo can replace a row's state,
 * so either ends every failure; a row that leaves the view ends its own.
 */
export function useKernelArgumentControls({
  rows,
  onViewUpdate,
  onMutationError,
  resetCounter = 0,
  historyChange,
}: KernelArgumentControlsOptions): KernelArgumentControls {
  const { pendingKeys, runGuarded } = usePendingGuard();
  const includeFailures = useItemFailures<string>();
  const editFailures = useItemFailures<string>();
  const {
    begin: beginInclude,
    clearAll: clearIncludeFailures,
    retain: retainIncludeFailures,
  } = includeFailures;
  const {
    begin: beginEdit,
    clear: clearEditFailure,
    clearAll: clearEditFailures,
    retain: retainEditFailures,
  } = editFailures;

  useEffect(() => {
    clearIncludeFailures();
    clearEditFailures();
  }, [resetCounter, clearIncludeFailures, clearEditFailures]);
  useEffect(() => {
    if (!historyChange) return;
    clearIncludeFailures();
    clearEditFailures();
  }, [historyChange, clearIncludeFailures, clearEditFailures]);
  useEffect(() => {
    const present = new Set(rows.map((r) => r.name));
    retainIncludeFailures(present);
    retainEditFailures(present);
  }, [rows, retainIncludeFailures, retainEditFailures]);

  const setInclude = useCallback(
    (name: string, include: boolean) => {
      const op: RefinementOp = {
        op: "SetInclude",
        target: { item_id: { kind: "KernelArgument", key: { name } }, include },
      };
      runGuarded(kernelArgumentGuardKey(name), () => {
        const record = beginInclude(name);
        return applyOp(op)
          .then((view) => onViewUpdate(view))
          .catch((err) => {
            const error = asError(err);
            record(`Could not ${include ? "include" : "exclude"} ${name}: ${error.message}`);
            onMutationError(error);
          });
      });
    },
    [runGuarded, beginInclude, onViewUpdate, onMutationError],
  );

  // An edit or a discard, answered true when the server applied it and
  // false when it refused it or another request for the row was in
  // flight. A refusal is kept for the row's editor.
  const sendValueOp = useCallback(
    (name: string, op: RefinementOp): Promise<boolean> =>
      new Promise<boolean>((resolve) => {
        let sent = false;
        runGuarded(kernelArgumentGuardKey(name), () => {
          sent = true;
          const record = beginEdit(name);
          return applyOp(op)
            .then((view) => {
              onViewUpdate(view);
              resolve(true);
            })
            .catch((err) => {
              const error = asError(err);
              record(error.message);
              onMutationError(error);
              resolve(false);
            });
        });
        if (!sent) resolve(false);
      }),
    [runGuarded, beginEdit, onViewUpdate, onMutationError],
  );

  const applyEdit = useCallback(
    (name: string, content: string) =>
      sendValueOp(name, {
        op: "EditVariant",
        target: {
          item_id: { kind: "KernelArgument", key: { name } },
          content,
          based_on: null,
        },
      }),
    [sendValueOp],
  );

  const discard = useCallback(
    (name: string, hash: string) =>
      sendValueOp(name, {
        op: "DiscardVariant",
        target: { item_id: { kind: "KernelArgument", key: { name } }, variant: hash },
      }),
    [sendValueOp],
  );

  return useMemo(
    () => ({
      isPending: (name: string) => pendingKeys.has(kernelArgumentGuardKey(name)),
      includeFailure: (name: string) => includeFailures.failures.get(name),
      editFailure: (name: string) => editFailures.failures.get(name),
      setInclude,
      applyEdit,
      discard,
      dismissEditFailure: clearEditFailure,
    }),
    [
      pendingKeys,
      includeFailures.failures,
      editFailures.failures,
      setInclude,
      applyEdit,
      discard,
      clearEditFailure,
    ],
  );
}
