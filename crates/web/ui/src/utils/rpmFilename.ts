/**
 * The client's one reading of an RPM filename, kept in step with the
 * server's `RpmFilename::parse_untrusted` and `filename_target`
 * (`crates/core/src/rpm_filename.rs`, `crates/refine/src/session.rs`).
 *
 * The server identifies an upload by its RPM header; the filename only
 * picks which package to check. These helpers let the upload dialogs
 * agree with that pick, so they never refuse or mis-key a file the server
 * would match. A change to the server's parser or arch list needs the
 * same change here.
 */

/** The server's `KNOWN_ARCHES`, in its order. */
export const KNOWN_ARCHES = [
  "x86_64",
  "aarch64",
  "ppc64le",
  "s390x",
  "i686",
  "i386",
  "armv7hl",
  "noarch",
  "src",
];

const RPM_SUFFIX = ".rpm";

/** Whether `filename` ends in `.rpm`, in any case, as the server allows. */
export function hasRpmSuffix(filename: string): boolean {
  return filename.toLowerCase().endsWith(RPM_SUFFIX);
}

export interface ParsedRpmFilename {
  name: string;
  arch: string;
  /** Whether a `-<digit>` version part followed the name. */
  hasVersion: boolean;
}

/**
 * Split an RPM filename into the name and arch the server reads from it:
 * a case-insensitive `.rpm`, a known arch after `.` or `_`, and the name
 * before the first `-<digit>` (the whole stem when there is none). `null`
 * when the suffix or the arch is not recognised.
 */
export function parseRpmFilename(filename: string): ParsedRpmFilename | null {
  if (!hasRpmSuffix(filename)) return null;
  const stem = filename.slice(0, -RPM_SUFFIX.length);
  const arch = KNOWN_ARCHES.find(
    (a) => stem.endsWith(`.${a}`) || stem.endsWith(`_${a}`),
  );
  if (!arch) return null;
  const beforeArch = stem.slice(0, stem.length - arch.length - 1);
  if (!beforeArch) return null;
  const versionStart = beforeArch.search(/-\d/);
  const name =
    versionStart === -1 ? beforeArch : beforeArch.slice(0, versionStart);
  return name ? { name, arch, hasVersion: versionStart !== -1 } : null;
}

/**
 * The name and progressively shorter prefixes of it, cut at each
 * `separator` from the right, as the server's relaxed match tries them:
 * `epel-release-latest` gives `epel-release-latest`, `epel-release`,
 * `epel`.
 */
function namePrefixes(name: string, separators: RegExp): string[] {
  const out = [name];
  let candidate = name;
  for (;;) {
    let cut = -1;
    for (let i = candidate.length - 1; i > 0; i--) {
      if (separators.test(candidate[i])) {
        cut = i;
        break;
      }
    }
    if (cut <= 0) return out;
    candidate = candidate.slice(0, cut);
    out.push(candidate);
  }
}

/** Whether the filename's name names `packageName`, as the server reads it. */
export function namesPackage(parsedName: string, packageName: string): boolean {
  return namePrefixes(parsedName, /-/).includes(packageName);
}

/** Split a canonical `name.arch` key at its last `.`. */
function splitCanonical(key: string): { name: string; arch: string } {
  const dot = key.lastIndexOf(".");
  return dot === -1
    ? { name: key, arch: "" }
    : { name: key.slice(0, dot), arch: key.slice(dot + 1) };
}

/**
 * The canonical `name.arch` key, out of `keys`, that `filename` picks.
 *
 * First the server's own pick: the parsed name, then its `-` prefixes,
 * with the parsed arch. When that finds nothing the server falls back to
 * the header, so a further try cuts at `_` too, for vendor names such as
 * `google-chrome-stable_current_x86_64.rpm`: the header that matches is
 * that package's. The arch must always agree, so a noarch file never
 * picks an arch-specific package. `null` when the filename picks none.
 */
export function packageKeyForFilename(
  filename: string,
  keys: readonly string[],
): string | null {
  const parsed = parseRpmFilename(filename);
  if (!parsed) return null;
  const sameArch = keys.filter((k) => splitCanonical(k).arch === parsed.arch);
  for (const separators of [/-/, /[-_]/]) {
    for (const candidate of namePrefixes(parsed.name, separators)) {
      const key = sameArch.find((k) => splitCanonical(k).name === candidate);
      if (key) return key;
    }
  }
  return null;
}
