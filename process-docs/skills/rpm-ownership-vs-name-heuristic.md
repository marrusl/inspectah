# RPM Ownership: Path Proof vs Name Heuristic

When filtering pip packages to exclude RPM-managed ones, look the
specific dist-info path up in the RPM file list (the owned set, below) to
prove the RPM database owns it. Do NOT use the `python3-<normalized-name>`
name heuristic against `RpmState.installed_packages`. System gems follow
the same rule by their gemspec path.

## Why

The name heuristic suppresses real user-managed packages. A venv
`requests` gets dropped if `python3-requests` RPM is installed anywhere
on the host, even when the venv copy is not RPM-owned. The correct
contract is path ownership: exclude only when the RPM database owns the
specific detected `dist-info` path.

## Related constraint

`RpmState.owned_paths` is filtered to `/etc` during construction (for
config file detection). It cannot answer ownership questions for paths
under `/opt`, `/srv`, `/usr/local`, or system site-packages. Read the
owned set instead, for a single path as for a walk: a failed `rpm -qf`
does not mean "not owned" (below).

## Where this applies

- `crates/collect/src/inspectors/nonrpm.rs`: the system pip
  (dist-info) and system gem (gemspec) probes (owned set, below)
- `crates/collect/src/inspectors/nonrpm.rs`: the `--include-unmanaged`
  walk of `/opt`, `/srv` and `/usr/local` (owned set, below)
- `crates/collect/src/inspectors/nonrpm.rs`: the always-on ELF walk
  (owned set, below)

## The ELF walk uses the owned set, not `rpm -qf`

The ELF walk visits every file under its roots, so a per-file `rpm -qf`
would cost a process per file. It builds the full owned set once with
`rpm_ownership::try_build_rpm_owned_set` (one `rpm` call) in `inspect()`
and passes it down; the pip and gem probes share that one set. Its rules:

- **Check before any read.** The ownership test runs before the magic
  check, so an RPM-owned file is never opened. EDR agents under `/opt`
  object to being read.
- **No command on a program.** The walk lists a file with the ELF magic
  number, read in process, and starts nothing. `scan_commands_test.rs`
  in the cli crate runs every inspector and fails when a command names a
  file under a scan root. Do not add `readelf`, `strings` or `file` back.
- **A packaged `/opt/<name>` is left alone as a whole**
  (`PackagedOptDirs`), in this walk only. A security agent's updater
  leaves new versions beside the packaged one that no package owns, so
  per-file ownership is not enough. One recorded file below `/opt/<name>`
  is; recorded directories are not. The rule never looks deeper, so a
  hand-installed `/opt/acme/b` beside a packaged `/opt/acme/a` is not
  listed, except with `--include-unmanaged`. It compares directories by
  identity, and it does not follow a link in `/opt` that no package
  recorded a file through, or `/opt/www` would hide `/var/www`.
- **A venv is left to the venv probe**, by its `pyvenv.cfg`.
  `should_skip_directory` leaves out containers storage, root's and
  rootless, for every walk that shares it.
- **Only installed file states count.** `%{FILENAMES}` alone lists every
  path a package declares, including ones it never wrote. The query is
  `[%{FILESTATES} %{FILENAMES}\n]` and the set keeps a path only in state
  normal (0) or net shared (3), the states `rpm -qf` keeps
  (`RPMFILE_IS_INSTALLED` in `rpmdbFindByFile`, upstream `lib/rpmdb.c`,
  RPM 4.16 and 4.19), or with no state array at all (`(none)`), which
  `rpm -qf` also matches: it ignores the failed `FILESTATES` fetch and
  reads the empty container's state as 0. A stock RHEL 9 or 10 host
  prints no `(none)` line (a package with no files prints nothing), so
  this is for unusual or old-built packages. Not installed (2:
  `--excludepath`, `--excludedocs`, `%_install_langs`, an unshared
  `%_netshared_path`), replaced (1) and wrong color (4) are left out: a
  file someone created at an excluded path is theirs, and a replaced or
  wrong-color path stays owned through the package that lists it as
  normal. The state is numeric so the line splits at its first
  space; the `fstate` names `not installed` and `net shared` contain one.
- **Match the path as walked or as it resolves.** RPM records a file as
  packaged; the walk can reach it through a symlinked directory or as a
  link to it (a venv's `bin/python3` links to the RPM-owned system
  interpreter). `resolve_final_target` reads links only and opens nothing.
  The resolved path's directory is identified (below) only when the
  resolved path differs from the walked one.
- **Match RPM's directories by identity, not spelling.** `rpm -qf`
  compares a path's directory by device and inode, plus the file's own
  name (upstream `lib/fprint.c`). So `OwnedPaths` keys each recorded path
  below any supplied scan root (as given or canonical) by its directory's
  `(dev, ino)` from `file_metadata` and its name, stat'ing each distinct
  directory once, and the walk identifies each directory it lists once.
  That matches a directory reached through a symlink either way round
  (`/opt/edr` linked to `/srv/edr`, RPM recording `/opt/edr/agent`, the
  `/srv` walk reaching `/srv/edr/agent`) and through a bind mount
  (`/srv/acme` mounted at `/opt/acme`), which no path resolution sees. A
  stat per owned file would cost far more, and the final component is
  never resolved, so a link RPM recorded stays owned by its own name. A
  stock RHEL 9 host owns little below the default roots (the `filesystem`
  package's `/usr/local` tree), so this is a handful of stats;
  `--scan-path /` stats every owned directory. Still uncovered: a path RPM
  recorded outside every scan root whose directory is a link or bind
  mount into one (`/usr/lib/acme` linked to `/opt/acme`, RPM recording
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
  reaches. It returns `None` for an empty result too: with its database
  missing, `rpm --query --all` creates an empty one and exits 0 with no
  output (seen on RHEL 10 with the rpmdb moved aside), and an installed
  RPM system always owns something (`filesystem` owns `/` and its tree).
  The test is "empty", not "lacks `/`": the set normalizes `/` to an
  empty string and drops it. The ELF walk and both unmanaged walks
  (`/opt`, `/srv`, `/usr/local`, and `/usr`) skip themselves with a
  warning when ownership is unknown, and so do the system pip and gem
  probes: they emit no item, so no package reads as installed with pip
  or gem, and warn only when they found something to classify (a
  site-packages directory with dist-info entries, a non-empty
  `gem list`). Marking the packages "ownership unknown" instead would
  still put every RPM-installed package in the non-RPM inventory.

Ownership is per file: a file an RPM's scriptlet generated inside an
RPM-owned directory is not owned and is still reported.

## A failed `rpm -qf` is not "not owned"

`rpm -qf` exits 1 and prints `file X is not owned by any package` for an
unowned file, and does exactly the same when it cannot open the rpmdb:
`rpmtsInitIterator` returns NULL on a failed open, and the query code
prints the not-owned message for any NULL iterator (upstream
`lib/query.cc`, `RPMQV_PATH`). Parsing the message does not separate the
two. `rpm --query --all` returns 1 on the same failure, so the owned set
does. That is why the unmanaged walk of `/opt`, `/srv` and `/usr/local`,
and the pip and gem probes, read the owned set, not `rpm -qf` per path.
For an entry under those roots, a site-packages directory or the gem
`specifications` directory, the set answers as `rpm -qf` does on both of
its rules: file state (normal or net shared, or a missing state array,
treated as normal) and directory identity plus name, through the same
`OwnedPaths` as the ELF walk. The unmanaged walk identifies the recorded
paths below its roots, as the ELF walk does, and has the same uncovered
case. The pip and gem probes ask about one kind of entry only, so they
identify every recorded `*.dist-info` in a directory named
`site-packages`, and every `*.gemspec` in one named `specifications`,
wherever RPM recorded it (`OwnedPaths::entries_named`), at one stat per
distinct directory so named. The link may then point either way and RPM
may record either spelling: with `/usr/lib64/python3.9` a link to
`/usr/lib/python3.9`, a dist-info RPM recorded under either spelling
matches when the probe lists it under either, and so does one recorded
under the source of a bind mount the probe never lists. Do not narrow
these probes to recorded paths below the probed directory's own and
canonical spellings: the probe that lists `/usr/lib` then never
identifies a dist-info RPM recorded through the `/usr/lib64` link, and
reports it. They miss a directory RPM recorded under another name (a
`site-packages` it reaches only as `/opt/py`). The same link means the
pip probe lists one site-packages under both spellings, so it keeps each
directory once by identity, under its canonical spelling when listed
(`distinct_site_packages`); without that every unowned package is
reported twice. None of these probes
resolves the entry's own name, because they carry links as links: a
link someone made to a packaged file is not packaged. Where they still
differ from `rpm -qf`: the uncovered cases above, and a path a package
declares only as a file `Provides`, which `rpm -qf` would match and the
set does not hold.

The `/usr` walk and storage `/var` backing read the same set, so the
file-state rule applies to them, but they look paths up by spelling
only: the recorded path, plus the `/usr` form of a pre-usrmerge path
(`rpm-output-field-parsing`). Neither matches by directory identity, so
a `/usr` or `/var` directory reached through a bind mount or a link RPM
did not record is not matched as `rpm -qf` would.

The `/usr` walk lists and stats through the executor, as the Tier 2
walk does, classifying each entry with `lstat` so links are checked by
their own path and never followed. A test mock is the only `/usr` it can
reach.

The inspector does not read ownership from `RpmState` because its
`owned_paths` holds only `/etc` (above). That is the whole reason behind
the old "deliberately do NOT call any rpm_state methods" comment; no
layering rule keeps the inspector from asking `rpm` through the executor,
and its ELF, pip, gem and unmanaged probes all read the owned set that way.
