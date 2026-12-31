// The RPM uploads of the Packages section, on a single host and a fleet:
// each row's RPM state, the toolbar's "Upload RPMs", and the two dialogs.
import { useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Button, ToolbarItem } from "@patternfly/react-core";
import { UploadIcon } from "@patternfly/react-icons";
import type { Disposition, RpmUploadRowState } from "../api/types";
import { isIncluded } from "../api/disposition";
import { rpmUploadKey, useRpmUpload, type PackageIdentity } from "../hooks/useRpmUpload";
import { findPackageRow } from "./packageRow";
import { RpmBatchUploadModal } from "./RpmBatchUploadModal";
import { RpmUploadModal } from "./RpmUploadModal";

/** A package of the page's view, with the RPM fields the server sent. */
export interface RpmPackage {
  identity: PackageIdentity;
  disposition: Disposition;
  /** Empty or absent for a package the export installs from a repository. */
  repoless_annotation?: string;
  repoless_cached?: boolean;
  uploaded?: boolean;
  offersUpload?: boolean;
}

/**
 * Sends an upload or a removal, then brings the page's view up to date
 * with it. Resolves to `send`'s answer even when that refresh fails.
 * `send` reports each accepted file's generation as it goes; its answer's
 * `generation` is null when it changed nothing.
 */
export type RunRpmChange = <T extends { generation: number | null }>(
  send: (onAccepted: (generation: number) => void) => Promise<T>,
) => Promise<T>;

export interface PackageRpmUploads {
  /** Each row's RPM state, by `rpmUploadKey`. */
  rowStates: Record<string, RpmUploadRowState>;
  /** Opens the upload dialog; `trigger` gets the focus back. */
  onUploadClick: (pkg: PackageIdentity, trigger: HTMLElement) => void;
  /** Rejects with the server's refusal. */
  removeUpload: (pkg: PackageIdentity) => Promise<void>;
  /** Uploaded files that no package takes. */
  unmatchedCount: number;
  /** "Upload RPMs (N)", while a package needs one. */
  toolbarButton: React.ReactNode;
  dialogs: React.ReactNode;
}

export function usePackageRpmUploads({
  packages,
  runChange,
  note,
  onBatchDone,
}: {
  /** The view's packages; undefined until one has loaded. */
  packages: RpmPackage[] | undefined;
  runChange: RunRpmChange;
  /** What both dialogs say beside their instructions. */
  note?: string;
  /** The batch dialog closed itself, every file of it matched. */
  onBatchDone?: (files: number) => void;
}): PackageRpmUploads {
  const rpmUpload = useRpmUpload();
  const { initFromBackend, getRowState, uploadRpm, uploadFiles } = rpmUpload;
  const removeRpm = rpmUpload.removeUpload;
  const [target, setTarget] = useState<PackageIdentity | null>(null);
  const [batchOpen, setBatchOpen] = useState(false);
  const triggerRef = useRef<HTMLElement | null>(null);

  // Every view, even one with none: a package whose route a repo switch
  // restored has no annotation any more, and its upload control must go
  // with it. Before paint, so no frame shows a new view with old states.
  useLayoutEffect(() => {
    if (!packages) return;
    initFromBackend(
      packages.flatMap(({ identity, repoless_annotation, ...rpm }) =>
        repoless_annotation
          ? [
              {
                ...identity,
                repoless_annotation,
                repoless_cached: rpm.repoless_cached ?? false,
                uploaded: rpm.uploaded ?? false,
                offersUpload: rpm.offersUpload,
              },
            ]
          : [],
      ),
    );
  }, [packages, initFromBackend]);

  // Keyed by `rpmUploadKey`, not "name.arch": two packages can join to one.
  const rowStates = useMemo(() => {
    const states: Record<string, RpmUploadRowState> = {};
    for (const { identity, disposition } of packages ?? []) {
      const state = getRowState(identity);
      if (!state) continue;
      const included = isIncluded(disposition);
      states[rpmUploadKey(identity)] =
        state === "cached_excluded" && included
          ? "cached_included"
          : state === "uploaded_excluded" && included
            ? "uploaded_included"
            : state;
    }
    return states;
  }, [packages, getRowState]);

  // The button clicked gets focus back when the dialog closes: a lookup by
  // its label could find a look-alike row's button, or fail on a quote.
  const onUploadClick = useCallback(
    ({ name, arch }: PackageIdentity, trigger: HTMLElement) => {
      triggerRef.current = trigger;
      setTarget({ name, arch });
    },
    [],
  );
  const rowOfTarget = useCallback(
    () =>
      target ? (findPackageRow(`${target.name}.${target.arch}`)?.focusTarget ?? null) : null,
    [target],
  );

  const removeUpload = useCallback(
    async (pkg: PackageIdentity) => {
      await runChange(async () => ({ generation: await removeRpm(pkg) }));
    },
    [runChange, removeRpm],
  );

  return {
    rowStates,
    onUploadClick,
    removeUpload,
    unmatchedCount: rpmUpload.unmatchedUploads.length,
    toolbarButton: rpmUpload.needsUploadCount > 0 && (
      <ToolbarItem>
        <Button variant="secondary" onClick={() => setBatchOpen(true)} icon={<UploadIcon />}>
          Upload RPMs ({rpmUpload.needsUploadCount})
        </Button>
      </ToolbarItem>
    ),
    dialogs: (
      <>
        <RpmUploadModal
          isOpen={target !== null}
          packageName={target?.name ?? ""}
          packageArch={target?.arch ?? ""}
          note={note}
          onUpload={(_name, file) => runChange(() => uploadRpm(file))}
          onClose={() => setTarget(null)}
          triggerRef={triggerRef}
          findFallbackFocus={rowOfTarget}
        />
        <RpmBatchUploadModal
          isOpen={batchOpen}
          needsUploadPackages={rpmUpload.needsUploadPackages}
          note={note}
          onBatchUpload={async (files) => {
            const { outcomes } = await runChange((onAccepted) =>
              uploadFiles(files, onAccepted),
            );
            if (outcomes.every((o) => o.status === "matched")) onBatchDone?.(files.length);
            return outcomes;
          }}
          onClose={() => setBatchOpen(false)}
        />
      </>
    ),
  };
}
