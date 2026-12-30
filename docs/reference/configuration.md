---
title: Configuration
parent: Reference
nav_order: 7
---

# Configuration

inspectah does not use a configuration file. All behavior is controlled through
CLI flags and environment variables.

## Environment variables

| Variable | Values | Default | Description |
|:---------|:-------|:--------|:------------|
| `INSPECTAH_PROGRESS` | `pretty`, `flat` | Auto-detected | Override progress display mode. Takes effect when no `--progress` CLI flag is provided. |
| `NO_COLOR` | (any value) | Unset | Disable ANSI color output. Follows the [no-color.org](https://no-color.org/) convention. |
| `TERM` | `dumb`, etc. | Varies | When set to `dumb`, forces `flat` progress mode (same as non-TTY detection). |

## Progress display modes

The progress display mode controls how scan progress is rendered. Resolution
priority: **CLI flag** > **`INSPECTAH_PROGRESS` env** > **TTY auto-detection**.

| Mode | Behavior | Best for |
|:-----|:---------|:---------|
| `pretty` | Append-only receipt with Unicode symbols. No cursor manipulation. Sub-step detail shown only with `--verbose`. | Interactive terminal use |
| `flat` | Numbered sequential lines, no ANSI escape codes. Sub-step detail shown only with `--verbose`. | CI/CD pipelines, piped output, non-TTY environments |

**Auto-detection logic:** If stderr is not a TTY or `TERM=dumb`, defaults to
`flat`. Otherwise defaults to `pretty`.

## CLI flags (scan)

These flags are passed to `inspectah scan`. See the [CLI Reference](cli.html)
for the full command reference.

| Flag | Description |
|:-----|:------------|
| `--inspect-only` | Write JSON snapshot only, skip tarball generation. |
| `-o, --output <PATH>` | Output file path (tarball). With `--inspect-only`, the JSON file, or a directory (an existing one, or a path ending in `/`) to write `inspection-snapshot.json` into. |
| `-y, --yes` | Assume yes to all interactive prompts (for CI and automation). Suppresses the size prompt that `--include-unmanaged` shows before bundling. |
| `--base-image <IMAGE>` | Target base image for cross-distro conversion (e.g., `registry.redhat.io/rhel9/rhel-bootc:9.6`). |
| `--preserve <ITEM>` | Preserve sensitive data (password-hashes, ssh-keys, subscription, all). Comma-separated, repeatable. |
| `--no-redaction` | Replace nothing, retaining raw secrets, and list the ones known patterns find in `secrets-review.md` (requires `--ack-sensitive`). |
| `--ack-sensitive` | Acknowledge sensitive data in the snapshot (required with `--preserve` or `--no-redaction`). Alias: `--acknowledge-sensitive`. |
| `--progress <MODE>` | Override progress display: `pretty` or `flat`. |
| `-v, --verbose` | Show sub-step detail for all inspectors. Conflicts with `--quiet`. |
| `-q, --quiet` | Suppress the scan progress checklist. Conflicts with `--verbose`. |
| `--include-unmanaged` | Catalog and bundle unmanaged files from /opt, /srv, /usr/local. Prompts with total size before bundling (suppressed by `-y`/`--yes`). |
| `--exclude-path <PATH>` | Exclude specific paths from unmanaged file collection. Repeatable. |
| `--scan-home <all\|USER,...>` | Scan home directories for non-RPM software. `all` covers users with UID 1000 through 59999; otherwise give a comma-separated list of usernames. A system user (UID below 1000) is included when named explicitly. A named user whose home is `/`, empty, or relative, such as `nobody`, is not scanned. An unknown user is skipped with a warning. |
| `--scan-path <PATH>` | Add an extra scan path for non-RPM software detection. Repeatable. Must be an absolute path; a relative or nonexistent path is skipped with a warning. |

### Non-RPM software scan roots

The non-RPM software scan walks `/opt`, `/srv`, `/usr/local`, and `/var/www`
by default. `--scan-home` and `--scan-path` add to that list; they do not
replace it.

## CLI flags (build)

| Flag | Description |
|:-----|:------------|
| `-t, --tag <TAG>` | Image tag (required). Must include a version, e.g., `myimage:v1`. |
| `--dry-run` | Show the build command without executing it. |
| `-y, --yes` | Assume yes to all interactive prompts (for CI and automation). |
| `--keep-context` | Keep the extracted build context after build completes. |
| `[-- <PODMAN_ARGS>...]` | Additional arguments to pass to `podman build`. |

## CLI flags (refine)

| Flag | Description |
|:-----|:------------|
| `--port <PORT>` | Port to bind the web UI (default: 8642, use 0 for ephemeral). |
| `--open <true\|false>` | Open browser automatically (default: `true`). To suppress, pass `--open false` or `--open=false`. |
| `-y, --yes` | Assume yes to all interactive prompts (for CI and automation). With a saved session it resumes the session; with `--fresh` it discards it without asking. Without `-y`, a saved session and a closed standard input stop refine with an error. |
| `--fresh` | Start a fresh session, discarding any saved progress. |

## CLI flags (aggregate)

| Flag | Description |
|:-----|:------------|
| `--target-image <IMAGE>` | Override the target image reference for baseline comparison. |
| `--output-dir <DIR>` | Output directory for the aggregate tarball. |
| `-y, --yes` | Assume yes to all interactive prompts (for CI and automation). |
| `-o, --output-file <FILE>` | Output file path for the aggregate tarball. |
| `--json-only` | Write JSON snapshot instead of tarball (to stdout, `--output-file`, or `--output-dir`). |
| `--strict` | Treat warnings as errors. |
| `-v, --verbose` | Show per-host detail in output. |
| `--ack-sensitive` | Acknowledge that the merged output may contain sensitive data. Required when any contributing snapshot has `sensitive_snapshot` set. Alias: `--acknowledge-sensitive`. |

## Exit codes

| Code | Meaning |
|:-----|:--------|
| `0` | Scan completed successfully (clean or degraded). |
| `1` | Fatal error (bad arguments, I/O failure, etc.). |
| `2` | Incomplete scan (critical inspectors failed). Also used when no subcommand is given. |
| `130` | Scan interrupted (e.g., Ctrl-C). |
