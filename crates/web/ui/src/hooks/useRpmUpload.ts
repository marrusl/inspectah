import { useState, useCallback, useMemo } from "react";
import type { Disposition, RpmUploadRowState } from "../api/types";
import { isIncluded } from "../api/disposition";
import { ApiError } from "../api/types";
import { sendChange } from "../api/changeGate";

/**
 * A package as the server records an upload: its name and arch, never
 * their join. `tool.x86` for `noarch` and `tool` for `x86.noarch` both
 * spell `tool.x86.noarch`.
 */
export interface PackageIdentity {
  name: string;
  arch: string;
}

/**
 * The key a package's upload state is held under. JSON, so no name or
 * arch can make two packages share one, as their `name.arch` join can.
 */
export function rpmUploadKey({ name, arch }: PackageIdentity): string {
  return JSON.stringify([name, arch]);
}

/**
 * The key a package row's in-flight toggle is held under: its
 * `rpmUploadKey`, so two packages that join to one `name.arch` never
 * share it. Single-host and fleet rows both carry an identity; a row
 * without one falls back to its `name.arch`.
 */
export function packagePendingKey(pkg: {
  name: string;
  identity?: PackageIdentity;
}): string {
  return pkg.identity ? rpmUploadKey(pkg.identity) : pkg.name;
}

/**
 * A row's upload state from `states`, which is keyed by `rpmUploadKey`.
 * A row without an identity has none.
 */
export function rpmRowState(
  states: Record<string, RpmUploadRowState> | undefined,
  pkg: PackageIdentity | undefined,
): RpmUploadRowState | undefined {
  return states && pkg ? states[rpmUploadKey(pkg)] : undefined;
}

/**
 * The package a matched upload response names, or null when the response
 * does not name one by both fields. `matched` alone is display text and
 * cannot tell two packages spelled alike apart.
 */
function matchedIdentity(result: UploadMatchResult): PackageIdentity | null {
  const { matched_name: name, matched_arch: arch } = result;
  return typeof name === "string" && typeof arch === "string"
    ? { name, arch }
    : null;
}

interface RepolessEntry extends PackageIdentity {
  repoless_annotation: string;
  repoless_cached: boolean;
  /**
   * The server staged an upload for this package. It sets
   * `repoless_cached` for an upload too, so this flag is the only thing
   * that tells an operator's upload from an RPM in the host's dnf cache.
   */
  uploaded?: boolean;
  /**
   * Whether the row offers an upload (`offersRpmUpload`) while it needs
   * an RPM. Only one that does counts as needing one.
   */
  offersUpload?: boolean;
}

/**
 * Whether a package that needs an RPM offers an upload for it. An excluded
 * one whose repository is off does not: including it is a decision to make
 * first, and turning the repository on is the way to install it.
 */
export function offersRpmUpload(
  disposition: Disposition,
  repoOff: string | undefined,
): boolean {
  return isIncluded(disposition) || repoOff === undefined;
}

/** Response from POST /api/upload-rpm after backend matching. */
export interface UploadMatchResult {
  uploaded: number;
  /** `name.arch` of the matched package, for display. */
  matched: string | null;
  /**
   * The matched package's name and arch (Rust: `UploadOutcome::to_json`).
   * Compare these, not `matched`: two packages can join to one string.
   */
  matched_name: string | null;
  matched_arch: string | null;
  status: "matched" | "unmatched";
  /** The session generation after the upload: views below it predate it. */
  generation: number;
}

/** What a batch upload did, and the generation that includes all of it. */
export interface BatchUploadResult {
  outcomes: BatchUploadOutcome[];
  /**
   * The highest generation an accepted file answered with; null when the
   * server accepted none, so nothing changed.
   */
  generation: number | null;
}

/**
 * What the server made of one file of a batch: the package its RPM header
 * matched, staged with no package, or refused (or never reached the
 * server) with the reason.
 */
export type BatchUploadOutcome =
  | { file: File; status: "matched"; matched: string }
  | { file: File; status: "unmatched" }
  | { file: File; status: "refused"; message: string };

export interface UseRpmUploadResult {
  /**
   * Initialize from backend PackageEntry fields. The server's `uploaded`
   * flags replace the uploaded set, so an upload from an earlier page load
   * counts and one the server has since removed does not.
   */
  initFromBackend: (entries: RepolessEntry[]) => void;
  /** Get the current row state for a package. Returns undefined for non-repoless packages. */
  getRowState: (pkg: PackageIdentity) => RpmUploadRowState | undefined;
  /**
   * Upload an RPM via POST /api/upload-rpm. The server identifies the file
   * by its RPM header, so the package marked uploaded is the one its
   * response names by `matched_name` and `matched_arch`, if any, whatever
   * package the caller had in mind. A response that names it only by the
   * joined `matched` marks no package.
   */
  uploadRpm: (file: File) => Promise<UploadMatchResult>;
  /**
   * Remove a local upload, reverting to needs_upload. Resolves with the
   * session generation after the removal: views below it predate it.
   */
  removeUpload: (pkg: PackageIdentity) => Promise<number>;
  /** Number of packages still needing uploads. */
  needsUploadCount: number;
  /**
   * Upload every file, in order. A refused file does not stop the rest;
   * the result says what the server made of each file. `onAccepted` gets
   * each accepted file's generation as soon as it answers, before the next
   * file is sent, since the file's row has already changed by then.
   */
  uploadFiles: (
    files: File[],
    onAccepted?: (generation: number) => void,
  ) => Promise<BatchUploadResult>;
  /** `name.arch` of each package that needs an RPM upload, for display. */
  needsUploadPackages: string[];
  /** Filenames that were uploaded but did not match any package. */
  unmatchedUploads: string[];
  /** Quick check: true when any uploaded RPMs are unmatched. */
  hasUnmatchedUploads: boolean;
}

/**
 * Build the error for a refused upload-rpm request.
 *
 * Both routes answer every refusal with `{"error": "<reason>"}`, and the
 * reason is the whole point of the status they pick: 409 alone cannot
 * tell an operator whether a file is already staged or came from their
 * own dnf cache. The status rides along in the message because one of
 * the reasons is the generic "internal error" and another is axum's
 * "failed to read stream" for a body over the route limit, neither of
 * which says anything on its own. The error is an `ApiError` that keeps
 * the status and the body too, so the page can tell the origin guard's
 * 403 from any other refusal and say what to do about it.
 */
async function refusal(response: Response, what: string): Promise<ApiError> {
  let reason = "";
  try {
    const body: unknown = await response.json();
    if (
      typeof body === "object" &&
      body !== null &&
      "error" in body &&
      typeof body.error === "string"
    ) {
      reason = body.error;
    }
  } catch {
    // Not JSON: a proxy's own 413 page, or a connection cut mid-body.
    // The status line below is all there is, and losing the failure
    // entirely would be worse.
  }
  const err = new ApiError(response.status, { error: reason });
  err.message = `${what} (${response.status}): ${reason || response.statusText}`;
  return err;
}

export function useRpmUpload(): UseRpmUploadResult {
  const [repolessMap, setRepolessMap] = useState<Map<string, RepolessEntry>>(
    () => new Map(),
  );
  const [uploadedSet, setUploadedSet] = useState<Set<string>>(() => new Set());
  const [unmatchedSet, setUnmatchedSet] = useState<Set<string>>(
    () => new Set(),
  );

  const initFromBackend = useCallback((entries: RepolessEntry[]) => {
    const map = new Map<string, RepolessEntry>();
    const uploaded = new Set<string>();
    for (const e of entries) {
      const key = rpmUploadKey(e);
      map.set(key, e);
      if (e.uploaded) uploaded.add(key);
    }
    setRepolessMap(map);
    setUploadedSet(uploaded);
  }, []);

  const getRowState = useCallback(
    (pkg: PackageIdentity): RpmUploadRowState | undefined => {
      const key = rpmUploadKey(pkg);
      const entry = repolessMap.get(key);
      if (!entry) return undefined;

      if (uploadedSet.has(key)) {
        return "uploaded_excluded";
      }
      if (entry.repoless_cached) {
        return "cached_excluded";
      }
      return "needs_upload";
    },
    [repolessMap, uploadedSet],
  );

  const uploadRpm = useCallback(
    async (file: File): Promise<UploadMatchResult> => {
      const formData = new FormData();
      formData.append("file", file);

      const response = await sendChange("/api/upload-rpm", {
        method: "POST",
        body: formData,
      });

      if (!response.ok) {
        throw await refusal(response, "Upload failed");
      }

      const result: UploadMatchResult = await response.json();
      // The package the server names, never the caller's guess: an
      // unmatched file is staged but no package's, so no row is uploaded.
      const matched = matchedIdentity(result);

      if (!result.matched) {
        setUnmatchedSet((prev) => {
          const next = new Set(prev);
          next.add(file.name);
          return next;
        });
      } else {
        // A response without the pair credits no row; the next view
        // carries the server's word on which package is uploaded.
        if (matched) {
          setUploadedSet((prev) => {
            const next = new Set(prev);
            next.add(rpmUploadKey(matched));
            return next;
          });
        }
        // If it matched, ensure the filename is not in the unmatched set
        setUnmatchedSet((prev) => {
          if (!prev.has(file.name)) return prev;
          const next = new Set(prev);
          next.delete(file.name);
          return next;
        });
      }

      return result;
    },
    [],
  );

  const removeUpload = useCallback(async (pkg: PackageIdentity) => {
    // Two segments, not `name.arch`: the server cannot split the join
    // back into the package the row meant.
    const response = await sendChange(
      `/api/upload-rpm/${encodeURIComponent(pkg.name)}/${encodeURIComponent(pkg.arch)}`,
      { method: "DELETE" },
    );

    if (!response.ok) {
      throw await refusal(response, "Remove upload failed");
    }
    const { generation }: { generation: number } = await response.json();
    const key = rpmUploadKey(pkg);

    setUploadedSet((prev) => {
      const next = new Set(prev);
      next.delete(key);
      return next;
    });
    // A view that reported the upload also reported the package cached,
    // because the upload set that flag. Leaving it would show a removed
    // upload as a host-cache RPM until the next view, which carries the
    // server's word on any cache state the upload had displaced.
    setRepolessMap((prev) => {
      const entry = prev.get(key);
      if (!entry?.uploaded) return prev;
      const next = new Map(prev);
      next.set(key, {
        ...entry,
        uploaded: false,
        repoless_cached: false,
      });
      return next;
    });
    return generation;
  }, []);

  const needsUploadPackages = useMemo(() => {
    const pkgs: string[] = [];
    for (const [key, entry] of repolessMap) {
      if (entry.offersUpload === false) continue;
      if (!entry.repoless_cached && !uploadedSet.has(key)) {
        pkgs.push(`${entry.name}.${entry.arch}`);
      }
    }
    return pkgs;
  }, [repolessMap, uploadedSet]);
  const needsUploadCount = needsUploadPackages.length;

  const uploadFiles = useCallback(
    async (
      files: File[],
      onAccepted?: (generation: number) => void,
    ): Promise<BatchUploadResult> => {
      const outcomes: BatchUploadOutcome[] = [];
      let latest: number | null = null;
      for (const file of files) {
        try {
          const { matched, generation } = await uploadRpm(file);
          onAccepted?.(generation);
          latest = Math.max(latest ?? generation, generation);
          outcomes.push(
            matched
              ? { file, status: "matched", matched }
              : { file, status: "unmatched" },
          );
        } catch (err) {
          const message = err instanceof Error ? err.message : String(err);
          outcomes.push({ file, status: "refused", message });
        }
      }
      return { outcomes, generation: latest };
    },
    [uploadRpm],
  );

  const unmatchedUploads = useMemo(
    () => Array.from(unmatchedSet),
    [unmatchedSet],
  );
  const hasUnmatchedUploads = unmatchedSet.size > 0;

  return {
    initFromBackend,
    getRowState,
    uploadRpm,
    removeUpload,
    needsUploadCount,
    uploadFiles,
    needsUploadPackages,
    unmatchedUploads,
    hasUnmatchedUploads,
  };
}
