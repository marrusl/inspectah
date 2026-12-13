# RPM Ownership: Path Proof vs Name Heuristic

When filtering pip packages to exclude RPM-managed ones, use `rpm -qf
<dist-info-path>` to prove the RPM database actually owns that specific
path. Do NOT use the `python3-<normalized-name>` name heuristic against
`RpmState.installed_packages`.

## Why

The name heuristic suppresses real user-managed packages. A venv
`requests` gets dropped if `python3-requests` RPM is installed anywhere
on the host, even when the venv copy is not RPM-owned. The correct
contract is path ownership: exclude only when the RPM database owns the
specific detected `dist-info` path.

## Related constraint

`RpmState.owned_paths` is filtered to `/etc` during construction (for
config file detection). It cannot answer ownership questions for paths
under `/opt`, `/srv`, `/usr/local`, or system site-packages. Use
`rpm -qf` via the executor for a single path, knowing that its failure
does not mean "not owned" (below); a walk uses the owned set instead.

## Where this applies

- `crates/collect/src/inspectors/nonrpm.rs` — pip RPM filtering
- `crates/collect/src/inspectors/nonrpm.rs`: the `--include-unmanaged`
  walk of `/opt`, `/srv` and `/usr/local` (owned set, below)
- `crates/collect/src/inspectors/nonrpm.rs`: the always-on ELF walk
  (owned set, below)

## The ELF walk uses the owned set, not `rpm -qf`

The ELF walk visits every file under its roots, so a per-file `rpm -qf`
would cost a process per file. It builds the full owned set once with
`rpm_ownership::try_build_rpm_owned_set` (one `rpm` call) in `inspect()`
and passes it down. Its rules:

- **Check before any read.** The ownership test runs before the magic
  check, so an RPM-owned file is never opened, and `readelf` and
  `strings` never run on it. EDR agents under `/opt` object to being read.
- **Match the path as walked or as it resolves.** RPM records a file as
  packaged; the walk can reach it through a symlinked directory or as a
  link to it (a venv's `bin/python3` links to the RPM-owned system
  interpreter). `resolve_final_target` reads links only and opens nothing.
- **Resolve RPM's directories, not its files.** Resolving the walked path
  fixes only the walked side; RPM's paths stay as recorded. With
  `/opt/edr` linked to `/srv/edr` and RPM recording `/opt/edr/agent`, the
  `/opt` walk refuses the escaping link and the `/srv` walk reaches
  `/srv/edr/agent`. So `OwnedPaths` also holds each recorded path below
  any supplied scan root (as given or canonical) spelled through its
  directory's canonical path, resolving each distinct directory once. A stat per owned
  file would cost far more, and the final component is never resolved, so
  a link RPM recorded stays owned by its own name. A stock RHEL 9 host
  owns little below the default roots (the `filesystem` package's
  `/usr/local` tree), so this is a handful of resolutions; `--scan-path /`
  resolves every owned directory. Still uncovered: a path RPM recorded
  outside every scan root whose directory is a link into one
  (`/usr/lib/acme` linked to `/opt/acme`, RPM recording
  `/usr/lib/acme/agent`, root `/opt`). The walk reads it as
  `/opt/acme/agent`.
- **One visited set for every root, one spelling per root.** The walk
  seeds one visited set with each root's canonical path and shares it
  across roots, so with `/opt` linked to `/srv/opt` the `/srv` walk does
  not enter `/srv/opt`. Roots naming one directory (`/data/b` linked to
  `/data/a`) are first cut to one spelling, the canonical one when given,
  else the lexically smallest, so item paths do not depend on argument
  order. `OwnedPaths` is built before that cut, from every root as
  given: with `/opt` linked to `/srv`, only `/srv` is walked, and a path
  RPM recorded as `/opt/edr/agent` still needs its `/srv/edr/agent`
  spelling.
- **`None` is not an empty set.** `try_build_rpm_owned_set` returns
  `None` when the query fails; there is no empty-on-failure form, because
  an empty set reads as "nothing is owned" and reports every file a walk
  reaches. The ELF walk and both unmanaged walks (`/opt`, `/srv`,
  `/usr/local`, and `/usr`) skip themselves with a warning when ownership
  is unknown. The storage inspector keeps
  going with an empty set, since "unbacked" is the safe verdict for one
  host's `/var` directories, and warns that RPM ownership was not checked.

Ownership is per file: a file an RPM's scriptlet generated inside an
RPM-owned directory is not owned and is still reported.

## A failed `rpm -qf` is not "not owned"

`rpm -qf` exits 1 and prints `file X is not owned by any package` for an
unowned file, and does exactly the same when it cannot open the rpmdb:
`rpmtsInitIterator` returns NULL on a failed open, and the query code
prints the not-owned message for any NULL iterator (upstream
`lib/query.cc`, `RPMQV_PATH`). Parsing the message does not separate the
two. `rpm --query --all` returns 1 on the same failure, so the owned set
does. That is why the unmanaged walk of `/opt`, `/srv` and `/usr/local`
reads the owned set, not `rpm -qf` per file. Its matching follows
`rpm -qf`, which compares directories by inode: an entry is owned when
RPM recorded it as walked, or with its directory spelled through a
symlink either way round (`OwnedPaths` for a recorded spelling through a
link, the walked directory's canonical path for the reverse). Unlike the
ELF walk it never resolves the entry's own name, because it carries
links as links: a link someone made to a packaged file is not packaged.
It shares the ELF walk's uncovered case, and also misses a path a
package declares only as a file `Provides`, which `rpm -qf` would match.

The `/usr` walk reads the filesystem with walkdir, not the executor, so
it runs only when the executor can list `/usr`. On a host the two agree;
a test mock that registers no `/usr` keeps the walk off the test
machine's own `/usr`.

The inspector does not read ownership from `RpmState` because its
`owned_paths` holds only `/etc` (above). That is the whole reason behind
the old "deliberately do NOT call any rpm_state methods" comment; no
layering rule keeps the inspector from asking `rpm` through the executor,
and its pip, gem and unmanaged probes already do.
