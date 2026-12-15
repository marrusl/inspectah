import { useState, useCallback, useMemo } from "react";
import type { RpmUploadRowState } from "../api/types";
import { ApiError } from "../api/types";
import { sendChange } from "../api/changeGate";

interface RepolessEntry {
  name: string;
  arch: string;
  repoless_annotation: string;
  repoless_cached: boolean;
}

interface ValidationResult {
  valid: boolean;
  error?: string;
}

/** Response from POST /api/upload-rpm after backend matching. */
export interface UploadMatchResult {
  uploaded: number;
  matched: string | null;
  status: "matched" | "unmatched";
}

/** One batch file the server refused, or that never reached it. */
export interface BatchUploadFailure {
  packageName: string;
  file: File;
  /** What failed: the server's reason and status, or the fetch error. */
  message: string;
}

interface BatchMatchResult {
  matched: Array<{ packageName: string; file: File }>;
  unmatched: File[];
  conflicts: Array<{ packageName: string; files: File[] }>;
}

export interface UseRpmUploadResult {
  /** Initialize from backend PackageEntry fields. */
  initFromBackend: (entries: RepolessEntry[]) => void;
  /** Get the current row state for a package. Returns undefined for non-repoless packages. */
  getRowState: (packageName: string) => RpmUploadRowState | undefined;
  /** Upload an RPM via POST /api/upload-rpm. Returns match result from backend. */
  uploadRpm: (packageName: string, file: File) => Promise<UploadMatchResult>;
  /** Remove a local upload, reverting to needs_upload. */
  removeUpload: (packageName: string) => Promise<void>;
  /** Validate a filename against expected NEVRA. */
  validateFilename: (
    packageName: string,
    arch: string,
    filename: string,
  ) => ValidationResult;
  /** Number of packages still needing uploads. */
  needsUploadCount: number;
  /** Match multiple files to registered packages by name prefix. */
  batchMatch: (files: File[]) => BatchMatchResult;
  /**
   * Upload every matched file via the backend, in order. A refused file
   * does not stop the rest; the result lists the ones that failed.
   */
  applyBatchMatch: (
    matched: BatchMatchResult["matched"],
  ) => Promise<BatchUploadFailure[]>;
  /** Get names of packages that need RPM uploads. */
  needsUploadPackages: string[];
  /** Filenames that were uploaded but did not match any package. */
  unmatchedUploads: string[];
  /** Quick check: true when any uploaded RPMs are unmatched. */
  hasUnmatchedUploads: boolean;
}

/**
 * Extract the package name.arch from an RPM filename.
 * RPM filenames follow the NEVRA pattern: name-version-release.arch.rpm
 * We match the arch suffix to build the canonical "name.arch" identity.
 */
function extractPackageNameArch(filename: string): string | null {
  // Match: name-version-release.arch.rpm
  const match = filename.match(/^(.+?)-\d.*\.(\w+)\.rpm$/);
  if (!match) return null;
  return `${match[1]}.${match[2]}`;
}

/** Extract just the bare package name from an RPM filename. */
function extractPackageName(filename: string): string | null {
  const match = filename.match(/^(.+?)-\d/);
  return match ? match[1] : null;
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
    for (const e of entries) {
      // Key by canonical "name.arch" to disambiguate multilib packages
      map.set(`${e.name}.${e.arch}`, e);
    }
    setRepolessMap(map);
  }, []);

  const getRowState = useCallback(
    (packageName: string): RpmUploadRowState | undefined => {
      const entry = repolessMap.get(packageName);
      if (!entry) return undefined;

      if (uploadedSet.has(packageName)) {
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
    async (packageName: string, file: File): Promise<UploadMatchResult> => {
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

      setUploadedSet((prev) => {
        const next = new Set(prev);
        next.add(packageName);
        return next;
      });

      if (result.status === "unmatched") {
        setUnmatchedSet((prev) => {
          const next = new Set(prev);
          next.add(file.name);
          return next;
        });
      } else {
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

  const removeUpload = useCallback(async (packageName: string) => {
    const response = await sendChange(`/api/upload-rpm/${packageName}`, {
      method: "DELETE",
    });

    if (!response.ok) {
      throw await refusal(response, "Remove upload failed");
    }

    setUploadedSet((prev) => {
      const next = new Set(prev);
      next.delete(packageName);
      return next;
    });
  }, []);

  const validateFilename = useCallback(
    (packageName: string, arch: string, filename: string): ValidationResult => {
      if (!filename.endsWith(".rpm")) {
        return {
          valid: false,
          error: `File must end in .rpm, got "${filename}"`,
        };
      }

      const extractedName = extractPackageName(filename);
      if (!extractedName || extractedName !== packageName) {
        return {
          valid: false,
          error: `Filename must match package "${packageName}", got "${extractedName ?? filename}"`,
        };
      }

      const archPattern = `.${arch}.rpm`;
      if (
        !filename.endsWith(archPattern) &&
        !filename.endsWith(".noarch.rpm")
      ) {
        return {
          valid: false,
          error: `Expected architecture "${arch}" or "noarch", check filename`,
        };
      }

      return { valid: true };
    },
    [],
  );

  const needsUploadCount = useMemo(() => {
    let count = 0;
    for (const [name, entry] of repolessMap) {
      if (!entry.repoless_cached && !uploadedSet.has(name)) {
        count++;
      }
    }
    return count;
  }, [repolessMap, uploadedSet]);

  const needsUploadPackages = useMemo(() => {
    const pkgs: string[] = [];
    for (const [name, entry] of repolessMap) {
      if (!entry.repoless_cached && !uploadedSet.has(name)) {
        pkgs.push(name);
      }
    }
    return pkgs;
  }, [repolessMap, uploadedSet]);

  const batchMatch = useCallback(
    (files: File[]): BatchMatchResult => {
      const matched: BatchMatchResult["matched"] = [];
      const unmatched: File[] = [];
      const conflictMap = new Map<string, File[]>();

      for (const file of files) {
        // Try canonical name.arch extraction first
        const nameArch = extractPackageNameArch(file.name);
        // Fall back to bare name match against map keys
        const key =
          nameArch && repolessMap.has(nameArch)
            ? nameArch
            : (() => {
                const bareName = extractPackageName(file.name);
                if (!bareName) return null;
                // Find a map key that starts with this bare name
                for (const k of repolessMap.keys()) {
                  if (k.startsWith(`${bareName}.`)) return k;
                }
                return null;
              })();

        if (!key) {
          unmatched.push(file);
          continue;
        }

        const existing = conflictMap.get(key);
        if (existing) {
          existing.push(file);
        } else if (matched.some((m) => m.packageName === key)) {
          const prev = matched.find((m) => m.packageName === key)!;
          conflictMap.set(key, [prev.file, file]);
          matched.splice(matched.indexOf(prev), 1);
        } else {
          matched.push({ packageName: key, file });
        }
      }

      return {
        matched,
        unmatched,
        conflicts: Array.from(conflictMap.entries()).map(
          ([packageName, conflictFiles]) => ({
            packageName,
            files: conflictFiles,
          }),
        ),
      };
    },
    [repolessMap],
  );

  const applyBatchMatch = useCallback(
    async (matched: BatchMatchResult["matched"]) => {
      const failures: BatchUploadFailure[] = [];
      for (const { packageName, file } of matched) {
        try {
          await uploadRpm(packageName, file);
        } catch (err) {
          const message = err instanceof Error ? err.message : String(err);
          failures.push({ packageName, file, message });
        }
      }
      return failures;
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
    validateFilename,
    needsUploadCount,
    batchMatch,
    applyBatchMatch,
    needsUploadPackages,
    unmatchedUploads,
    hasUnmatchedUploads,
  };
}
