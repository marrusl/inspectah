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
`rpm -qf` via the executor for those paths.

## Where this applies

- `crates/collect/src/inspectors/nonrpm.rs` — pip RPM filtering
- `crates/collect/src/inspectors/nonrpm.rs` — unmanaged file RPM
  exclusion (also uses `rpm -qf`)
- `crates/collect/src/inspectors/nonrpm.rs`: the always-on ELF walk
  (owned set, below)

## The ELF walk uses the owned set, not `rpm -qf`

The ELF walk visits every file under its roots, so a per-file `rpm -qf`
would cost a process per file. It builds the full owned set once with
`rpm_ownership::try_build_rpm_owned_set` (one `rpm` call) in `inspect()`
and passes it down. Three rules:

- **Check before any read.** The ownership test runs before the magic
  check, so an RPM-owned file is never opened, and `readelf` and
  `strings` never run on it. EDR agents under `/opt` object to being read.
- **Match the path as walked or as it resolves.** RPM records a file as
  packaged; the walk can reach it through a symlinked directory or as a
  link to it (a venv's `bin/python3` links to the RPM-owned system
  interpreter). `resolve_final_target` reads links only and opens nothing.
- **One visited set for every root.** Resolving fixes only the walked
  side; RPM's paths stay as recorded, and resolving each of them would
  cost a stat per owned file. So the walk seeds one visited set with each
  root's canonical path and shares it across roots. With `/opt` linked to
  `/srv/opt`, the `/srv` walk does not enter `/srv/opt`, and the `/opt`
  walk matches either spelling RPM recorded. Still uncovered: a symlinked
  directory below a root whose target is in another root (`/opt/edr`
  linked to `/srv/edr`, RPM recording `/opt/edr/...`), and a link to
  elsewhere in the same root when RPM recorded the link spelling and the
  walk reaches the real name first. In both the walk reads the file by a
  spelling RPM never recorded.
- **`None` is not an empty set.** `build_rpm_owned_set` returns an empty
  set when the query fails, which would read as "nothing is owned" and
  report every vendor binary. The ELF walk uses the `Option` form and
  skips itself with a warning when ownership is unknown.

Ownership is per file: a file an RPM's scriptlet generated inside an
RPM-owned directory is not owned and is still reported.

The inspector does not read ownership from `RpmState` because its
`owned_paths` holds only `/etc` (above). That is the whole reason behind
the old "deliberately do NOT call any rpm_state methods" comment; no
layering rule keeps the inspector from asking `rpm` through the executor,
and its pip, gem and unmanaged probes already do.
