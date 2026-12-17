# RPM Output: Never Split Paths on Whitespace

`rpm` quotes nothing in its output and paths may contain spaces. Any
parser that recovers a path by splitting a line on whitespace is wrong,
including "take the first field," which looks safe because the path
comes first.

Ask `rpm` for the path last on its own line, after only values that
cannot hold a space:

```rust
// crates/collect/src/rpm_ownership.rs
const OWNED_PATHS_QUERY_FORMAT: &str = "[%{FILESTATES} %{FILENAMES}\\n]";
exec.run("rpm", &["--query", "--all", "--qf", OWNED_PATHS_QUERY_FORMAT]);
```

The numeric file state has no space in it, so the line splits once, at
its first space, and the rest is the path. Do not `trim()` it or split it
further: leading and trailing spaces are legal in a path. Do not use the
`fstate` formatter here: `not installed` and `net shared` contain a
space. Why the state is read at all: see
[rpm-ownership-vs-name-heuristic](rpm-ownership-vs-name-heuristic.md).

## Why positional parsing of `--dump` cannot be fixed

`rpm --query --all --dump` emits:

```
PATH SIZE MTIME DIGEST MODE OWNER GROUP ISCONFIG ISDOC RDEV SYMLINK
```

Splitting on whitespace and taking field 0 truncates any owned path
containing a space. Counting ten fields from the right does not rescue
it: the trailing `SYMLINK` field is a link target, which can contain
spaces too. There is no delimiter that separates the ends reliably, so
`--dump` cannot be parsed positionally at all. Only ask for `--dump` if
something actually consumes the size/mode/digest columns.

## This is not a hypothetical

Firmware packages name files after the hardware they drive, spaces
included. `brcmfmac-firmware` on RHEL 10 owns:

```
/usr/lib/firmware/brcm/brcmfmac43241b4-sdio.Intel Corp.-VALLEYVIEW C0 PLATFORM.txt.xz
```

Under first-field parsing this truncated to `...-sdio.Intel`, so the real
path was missing from the owned set and the `/usr` walk reported the file
as unmanaged content for the user to act on. That host had 33 such paths
against 62 total reported `/usr` entries: 53 percent false positives, in
shipped code, because every unit test fixture used space-free paths.

**Test fixtures for anything that parses paths must include a path with
an embedded space.** That single omission is what let this ship.

## The rpmdb records pre-usrmerge paths

A second way a path that rpm owns can miss the owned set. Packages built
without usrmerge record `/lib/...`, `/lib64/...`, `/bin/...` or
`/sbin/...` (on RHEL 10, `kernel-core` records `/lib/modules/<ver>` and
libgcc records `/lib64/libgcc_s.so.1`), while a walk of the filesystem
sees `/usr/lib/...`. `rpm -qf` resolves the symlink and answers correctly;
a set lookup does not. `try_build_rpm_owned_set` therefore inserts the `/usr`
form of any path under `USRMERGE_LEGACY_PREFIXES` beside the recorded
form. Any new consumer that compares walked paths against rpm file lists
must go through that function, not its own parse of `rpm` output.

## Batched `--whatprovides` output says nothing about which argument it answers

`rpm -q --whatprovides cap1 cap2 cap3` prints a flat list of provider
NEVRAs, one or more per argument, with no marker between arguments. A
capability with two providers and two capabilities with one provider each
print the same thing. The output of a batch therefore cannot be mapped back
to the capability each line answers.

The dependency graph behind leaf/auto classification (`classify_deps_rpm`
in `inspectors/rpm/mod.rs`) once resolved every unique capability of every
added package in batches of 50 and credited every provider in a batch to
every capability in it. That was harmless while each batch held one
package's capabilities, because all those providers were that package's
dependencies anyway. Once the batches mixed capabilities from many
packages, each package depended on the providers of its neighbours'
capabilities, and the closure `classify_leaf_auto` takes spread that to
almost everything. On a RHEL 9.8 host, 25 of 26 leaves had the same
114-package dependency list: `tree`, `htop` and `wget` each "depended on"
`nginx-core`, `httpd-core` and `rsyslog`. The presence answer and the disabled-repo selection read that tree, so
they then treated packages as present that nothing installs.

**The requirement: each capability maps to its own providers only.** The
collector now builds one provides index from the rpmdb and looks each
capability up in it:

```rust
const RPM_PROVIDES_INDEX_FORMAT: &str =
    "[%{=NAME}.%{=ARCH}\\t%{PROVIDEFLAGS}\\t%{PROVIDEVERSION}\\t%{PROVIDENAME}\\n]";
exec.run("rpm", &["-qa", "--queryformat", RPM_PROVIDES_INDEX_FORMAT]);
```

One line per provide: identity, flags, version, capability. The arch comes
straight from the header rather than from parsing a NEVRA, and the
capability is last so it stays whole. `PROVIDENAME`, `PROVIDEFLAGS` and
`PROVIDEVERSION` are parallel arrays of one length, so they share one
`[...]`. The `=` modifier repeats a scalar for every array element;
without it rpm rejects scalar and array tags in one `[...]`. The flags
print in decimal, and only the `RPMSENSE_LESS`, `GREATER` and `EQUAL` bits
(2, 4, 8) are read. A failed index returns `None` so classification falls
back to dnf, rather than reading as a graph with no edges.

A plain requirement matches by name, as `--whatprovides <name>` matches
it: `%{REQUIRENAME}` carries no version and `%{REQUIREVERSION}` is not
queried. A capability with several providers credits all of them in
`depends_on` and `dep_alternatives`, which over-counts where only one of
a set of alternatives is needed, and none of them in `dep_closures`; see
below. A capability inside a rich dependency keeps its comparison.

## What the dependency tree counts as pulled in

The collector builds three graphs over the added packages.

- **`depends_on`, what the image may install** (`DepExpr::possible`):
  `a -> b` means installing `a` may install `b` whatever the export
  leaves out. Nothing is evaluated: every operand of an `or` counts,
  since dnf may pick any that is available, and both branches of every
  `if` and `unless`, since which applies depends on what the image ends
  up with. `(plugin if switch else helper)` needs `helper` once `switch`
  is left out. Conditions are still never credited. This is the absence
  side: a package outside it is called not carried and its command
  omitted, so it must be a superset.
- **`held`, what held on the source host** (`DepExpr::pulled`): each
  condition evaluated against what was installed, each `or` by its first
  operand present. Only the leaf fallback (`graph_based_split`) reads it.
  **Never infer roots from `depends_on`.** An edge only the image could
  need, `app -> alternate` through `(alternate if (missing-cap if
  switch))` while `switch` is installed, turns a root into a dependency,
  and both exports then drop its recorded command. A dependency cycle no
  root reaches is auto, as beta.6 classified it: promoting its members to
  leaves named packages beta.6 never installed.
- **`requires`, what installing `a` certainly installs**
  (`DepExpr::required`): a provider only when it is the sole installed
  provider of what `a` requires, an `or` only when one operand holds and
  no operand holds an `if` or `unless`, and an `if` branch only when its
  condition holds through the base image and `a` alone, or the `else`
  when the condition holds through nothing (else what both branches
  need). **Weak dependencies are never certain.** dnf skips a Recommends
  or Supplements it cannot install, so neither, nor any path through one,
  is in `requires`, and a joint Supplements never fires there.

**`required` only has to be right in one direction.** What it keeps is
counted as certainly installed, and a unit command for it is written
plain; what it leaves out is written plain too, since every command is
plain now (Mark Russell, 2026-11-21 and 2026-12-05). So it leaves out whatever it is unsure of.
Its two tests on a condition are sound only for a condition that holds
no `if` or `unless` (`Node::monotone`): leaving packages out can only
make such a condition fail. A nested one can flip the other way:
`(missing-cap if switch)`, with nothing providing `missing-cap`, fails
while `switch` is installed and holds once it is left out, so
`(alternate if (missing-cap if switch))` must not credit `alternate`
because the condition holds through the base image alone. A non-monotone
condition always takes what both branches need. A requirement that
another requirement makes hold, such as `(plugin if helper)` beside
`helper`, is not settled either: `helper` is not assured, so `plugin` is
only possible.

`dep_closures` is each leaf's and auto package's walk of `requires` over
the classified packages, leaves included; `dep_alternatives` is the rest
of its `depends_on` walk; `leaf_dep_tree` is each leaf's walk of `held`,
auto packages only, as beta.6 built it from the same graph.
`unit_plan::export_installs`, which decides which packages are certainly
in the image, reads `dep_closures` for the packages the Containerfile
names: a base-image or second added provider means dnf installs no
particular one. The not-carried list, a fleet's drops and the unit-owner
hold (`not_carried::owner_hold`) read both. The disabled-repo install
reads neither: it names a package from a disabled repo only when an
installed leaf's `leaf_dep_tree` entry holds it
(`unit_plan::leaf_tree_pulled_in`), the released routing (Mark Russell,
2026-11-21). Routing on the wider maps named providers dnf may skip, or
moved roots into the transaction, and each surfaced a new solver
failure. Both graphs
count everything dnf installs alongside a leaf, not only hard
requirements, or packages dnf does install read as not carried. The requires query asks for
three tags, each in its own `[...]` group with a one-letter tag first:

```rust
const RPM_DEPS_FORMAT: &str = "@@%{NAME}\\n\
                               [R\\t%{REQUIRENAME}\\n]\
                               [W\\t%{RECOMMENDNAME}\\n]\
                               [S\\t%{SUPPLEMENTNAME}\\n]";
```

A package with no entries for a tag prints nothing for that group
(measured on rpm 4.14.3 in UBI 8 and 4.16.1.3 in UBI 9), so no `(none)`
marker is glued to the next `@@` header.

**Weak dependencies are installed on rhel-bootc.** Measured 2026-11-08 on
`registry.redhat.io/rhel9/rhel-bootc:9.8` and `rhel10/rhel-bootc:10.2`:
both run dnf4 with `install_weak_deps` in effect (default, not set in
`dnf.conf`), and `dnf install -y httpd` printed `Installing weak
dependencies: mod_http2, mod_lua` on both. So:

- **Requires** (`R`): an edge to each added provider.
- **File requirements** (`/usr/bin/perl`, `/etc/mime.types`): no package
  lists these in its provides; `--whatprovides` answers them from file
  lists. The tree does the same from `rpm.file_ownership`, which the
  inspector already queries (now before the tree, not after), plus
  explicit file provides in the index (bash provides `/bin/sh`). Both
  sides are compared in their `/usr` form. No extra process: a single
  `rpm -qf a b c` would have the same attribution problem as batched
  `--whatprovides`, and adding `%{FILENAMES}` to the provides index would
  duplicate the ownership query. Ownership is keyed by name, so a
  multilib pair that both list a path are both credited, as
  `--whatprovides` would. **A failed ownership query is `None`, not an
  empty list.** With a file requirement in play and ownership unknown, the
  rpm tree returns `None` and classification falls back to dnf, like a
  failed index. An empty list would silently drop every file-only edge
  (git to perl-interpreter) from a tree that still reported itself
  authoritative.
- **Recommends** (`W`): an edge in `depends_on` and `held` like a
  Requires, never in `requires`: dnf skips one it cannot install, so a
  plain command resting on it could fail the build on a missing unit.
- **Supplements** (`S`): the reverse. `b` Supplements `x` means `b` is
  installed when `x` is. **Never turn an `and` into one edge per
  operand.** For `b` Supplements `(shared-lib and desktop)`, an edge from
  `shared-lib` lets a leaf that brings only `shared-lib` claim `b`. On an
  empty base, glibc is added, and `(glibc and (langpacks-en or ...))`
  would hand the langpack to every leaf that links libc. The expression
  reduces instead to alternative clauses over added packages
  (`DepExpr::supplement_triggers`): one group per operand, any member of
  which satisfies it, and `b` is pulled in once every group of some
  clause has a member present. An operand that a base-image package
  satisfies adds no group. An expression that holds through base-image
  packages alone pulls nothing, because dnf does not act on a Supplements
  that already held. A one-group clause is an ordinary edge from each
  member to `b`, in `depends_on` and `held` only, since a Supplements is
  weak too. A clause with several groups is a `JointSupplement`, which
  `leaf_closure` fires only when the leaf and what it reaches cover every
  group, and never on the `requires` walk. `graph_based_split` counts its
  package as depended on.
- **Rich (boolean) dependencies** (`rich_dep.rs`): for `held`, evaluated
  against the installed host, not solved, over sets of installed provider
  ids rather than capability names; `possible` takes every operand and
  branch, as above. On the host, `(a if c)` pulls a provider of `a` only when some
  installed package (base image included) provides `c`, and never pulls
  `c`; `unless` and `else` likewise. A provider of `a` is held back
  only when no branch that could be taken requires it: `c` holds through
  it alone, and the `else`, if there is one, does not select it. `c` is
  evaluated again with that one package left out (`Excluding`). If it
  then fails and the `else` does not name the package, dnf would not
  install it for this dependency. So `(foo >= 2 if foo)`, with foo the
  only provider, is a version floor and pulls nothing, while
  `(plugin if (feature unless plugin) else plugin)` with nothing
  providing `feature` pulls `plugin`: without it the `else` applies and
  requires it. The `else` is read as the tree reads it elsewhere, so its
  `or` takes the first installed operand. **Never
  subtract every provider the condition matches.** Each `or` operand and
  each provider of a capability holds the condition alone, so
  `(plugin if (plugin or desktop))` with desktop installed, and
  `(plugin if feature)` with a base-image package also providing
  `feature`, both pull `plugin`. Each provider is tested alone, so two
  added packages that both match `a` and both provide `c` are both
  pulled, each holding the condition for the other. That is the
  judged-on-the-host limit below. `(a or b)` pulls the first
  installed operand, and `and` pulls every operand. `with` and `without`
  are per package: `(a with b)` is the packages that provide both, and
  `(a without b)` is the providers of `a` that do not provide `b`. Their
  operands are a separate type (`Match`) that cannot hold `and`, `if` or
  `unless`, so a mix of those is dropped. A capability in a rich
  expression keeps its comparison (`engine >= 2`) and matches only
  providers whose provided version overlaps it, by rpm's `rpmdsCompare`
  rule over `rpmvercmp`. A missing epoch is 0, the release counts only
  when both sides have one, and an empty release is none. When epoch and
  version are equal and only one side has a release, the two match
  outright if the side without one has EQUAL, whatever the other
  operator (`rpmverOverlap` in `rpmio/rpmver.c`, the same in rpm 4.16 and
  4.19), so `engine = 2` meets `engine > 2-1`. An unversioned provide
  meets any constraint. So `(plugin if engine >= 2 else fallback)` takes
  `fallback` when only `engine = 1` is installed. Nesting stops at
  `MAX_RICH_DEP_DEPTH` (16). `DepExpr` can only be built by its parser,
  so every walk over it is bounded by the same limit, and a long run of
  `(` cannot exhaust the stack.

**Still excluded:** Suggests and Enhances (dnf does not install them by
default). A Supplements the parser cannot read is dropped, and so is one
that expands past `MAX_SUPPLEMENT_CLAUSES` (64). The tree is
reachability only: it does not record which kind of edge put a package
there.

**A Requires or Recommends the parser cannot read is not dropped.** Not
everything it refuses is invalid to rpm: rpm's own parser (`rpmds.c`,
4.16 and 4.19) recurses with no depth limit, so a valid expression nested
past `MAX_RICH_DEP_DEPTH` reaches the collector. `parse_sentinel_deps`
marks such a package `unread`, and `classify_deps_rpm` gives it a
`depends_on` edge to every other added package, but no `held` or
`requires` edge. So nothing is called absent because of it, its
dependencies' commands stay plain, and a unit owner it may pull in a
disabled-repo package for is not carried by default. It also puts the
package in `unresolved_requirements`, below.

**What the closures cannot name.** Every map above names installed
packages only, so a requirement that may need a package the host never
had leaves no trace in them: `(vendor-runtime unless local-switch)` with
`local-switch` installed needs nothing on the host, and `vendor-runtime`
in an image without `local-switch`. `DepExpr::may_need_uninstalled` reads
a Requires for that: an operand no installed package provides, in any
branch, conditions never read, and an `or` only when no operand is
installed, since dnf can take an installed one. A package with such a
Requires, or an unread line, is listed in `rpm.unresolved_requirements`,
and a unit owner that is one or may pull one in is not carried by
default. The dnf fallback reads no requirement and lists every package. The leaf tree is
built on `held`, so the routing gains nothing from it, as in beta.6: a
leaf whose unread requirement needs a package only a disabled repo serves
still fails the plain `dnf install`, a known limitation.

**Judged on the source host, not the target, where that is safe.** dnf
evaluates `or` alternatives and `if` conditions against the base image
plus the included packages. `held` evaluates them against the host, which
is right for telling the host's roots apart. `depends_on` evaluates
nothing, so it over-counts rather than under-counts: `(addon or
base-cap)` credits `addon` even when the target baseline satisfies
`base-cap`, which keeps `addon` included by default and guards its
command. `requires` leaves out anything the host cannot settle. A
Supplements is still judged on the host: one whose condition fails there
is in no graph, and a joint Supplements whose operands come from two
different leaves is in neither list. Fixing this means storing the predicates in
the snapshot and evaluating them at render time. On RHEL 9.8 and 10.2
the tree matched an independent libsolv closure check on all 28 leaves,
at `1be5bd44` and again at `e55a45f7` (2026-11-09), so this has no
measured effect yet. That check evaluates rich expressions with the
tree's own rules, so it shows these cases did not occur on those hosts,
not that the rules are right. Neither run exercised the release-less
EQUAL match or the per-provider condition check, which came after
`e55a45f7`.

A test for each of these must fail on the previous graph: a fixture
whose only route to a package is a requirement form the old parser
dropped, not one also reachable through a plain capability.

A test of provider resolution needs several capabilities with different
providers in one batch. A fixture where every capability has the same
provider, or only one capability exists, passes under per-batch
attribution, which is how this shipped.

## `rpm -Va`: a non-zero exit is not a failure

`rpm -Va` exits 1 whenever it reports a file that does not verify, so
exit 1 with output is its normal report. The collector
(`collect_supplementary` in `inspectors/rpm/mod.rs`) reads exit 0 with
no output as a clean verify and exit 0 or 1 with output as a report.
Everything else is a failed verification (`SupplementaryData::rpm_va` is
`None`): exit 1 with nothing reported, any other exit even with output,
-1 from `RealExecutor` (a signal kill, or its 30 s `DEFAULT_COMMAND_TIMEOUT`,
which returns no stdout) and 127 (the command could not spawn). A run
that stops partway yet exits 1 looks like a full report and cannot be
caught.

A failure is not an empty report: with no verification, the config
section sees no modified RPM-owned file and carries none. On a
package-based host the collector records `RPM_VA_FAILED_WARNING`
(`core::types::rpm`) in the snapshot's warnings, which the audit and HTML
reports list, and `render::rpm_verify::rpm_va_failed_notice` repeats that
exact text on scan stderr and in the refine export's warnings. An
image-based host skips `rpm -Va`, which is not a failure and warns
nothing. `RpmSection::rpm_va_complete` is `false` in both cases, so it
cannot tell them apart; read the warning.

## `rpm -Va` line layout: the attribute marker and the path

Measured 2026-11-29 with a probe package on RHEL 9.8 aarch64 (rpm
4.16.1.3) and RHEL 10.2 aarch64 (rpm 4.19.1.1). Every probe capture was
byte-identical on the two hosts.

A line is a fixed-width prefix, the path, and an optional state suffix.
There are two prefixes, and they are not the same width:

```
S.5....T.  c /etc/acme.conf          verify line: path at byte 13
.M.......  g /etc/acme/state         a %ghost file, mode changed
S.5....T.    /etc/acme/plain         no attribute: the marker is a space
missing   c /etc/acme.conf           missing line: path at byte 12
missing     /etc/acme/plain
.........    /etc/acme/old (replaced)
```

- **Verify line:** 9 flag characters, 2 spaces, 1 marker character, 1
  space, then the path.
- **Missing line:** `missing`, 3 spaces, 1 marker character, 1 space, then
  the path.
- The marker column is always one character, and a space when the file
  has none of the attributes below. So a line for a file with no
  attribute has 4 spaces between the flags and the path (`missing` lines:
  5).

**The marker is one of `c`, `d`, `g`, `l`, `r`, or a space**, and these
are the only ones seen. A parser must read it as a single column at a
fixed offset, not strip a known `c ` prefix: `S.5....T.  d /etc/x` is the
file `/etc/x`.

| Declared in the spec | `--qf %{FILEFLAGS:fflags}` | Marker printed |
|---|---|---|
| `%config`, `%config(noreplace)`, `%config(missingok)`, both | `c`, `cn`, `cm`, `cmn` | `c` |
| `%ghost %config` | `cg` | `c` |
| `%config %doc` | `dc` | **`d`** |
| `%doc` | `d` | `d` |
| `%ghost` | `g` | `g` |
| `%license` | `l` | `l` |
| `%readme` | `r` | `r` |
| none | empty | space |

`missingok` and `noreplace` never print, so `m` and `n` do not appear in
the column. `d` wins over `c`: a `%config %doc` file under `/etc` prints
`d`, so a non-`c` marker can appear on a config file. Precedence among
`d`, `g`, `l` and `r` together was not tested.

**Stock packages carry non-`c` attributes under `/etc`.** Of the `/etc`
paths in the rpmdb, 403 of 1021 on RHEL 9.8 and 641 of 1256 on RHEL 10.2
are `%ghost` without `%config` (crypto-policies state, the extracted CA
bundles, `/etc/alternatives.admindir`, `.wants` directories), and one is
`%doc` (`/etc/rc.d/init.d/README`). None was `%config %doc`. rpm verifies
no digest, size or mtime for a ghost, so a `g` line appears when its mode,
owner, group or link target changes, which is how a ghost under `/etc`
reaches the output in practice. `rpm -qa --qf '[%{FILEFLAGS:fflags}
%{FILENAMES}\n]'` lists the flags of every path.

**A state suffix can follow the path**, as one space and the state in
parentheses:

| State | How it was produced | Printed by `rpm -V` | Printed by `rpm -Vv` |
|---|---|---|---|
| `(replaced)` | a second package installed over the path with `--replacefiles` | yes, flags all dots | yes |
| `(net shared)` | the path under `_netsharedpath` at install | no | yes |
| `(not installed)` | `%doc` paths installed with `--excludedocs` | no | yes |

`(no state)` and `(wrong color)` were not produced. A `(replaced)` line
reaches plain `rpm -Va`. On both hosts its flags were `.........` with the
file present and `missing` with it removed, and the package that took the
path over reported its own line for the same path (`S.5......    /x` once
the file was modified). That is an observation for `(replaced)` only, not a
rule for every state: rpm's source (`rpmfilesVerify` in `lib/verify.c`,
4.19.1.1) checks only that a replaced file exists, but still checks a
wrong-color file's metadata and verifies a no-state file normally.

**The line alone cannot say whether the ending is a state.** rpm quotes
nothing, so a missing file named `/etc/x (replaced)` prints
`missing     /etc/x (replaced)`, the same bytes as a missing, replaced
`/etc/x`. The flags cannot settle it either. Only the rpmdb can: rpm -Va
reports only paths the rpmdb records, so the text is the path when the
rpmdb records it, and the suffix is a state when the rpmdb records the
path without it and not the text with it.

**Some missing files print only with `-v`.** Without `-v`, `rpm -V` omits
a missing `%ghost` file and a missing `%config(missingok)` file. With
`-v` both print as `missing` lines, and every unchanged file prints with
flags `.........`.

**Paths are printed raw.** Spaces inside a name (`/etc/x/ lead`,
`/etc/x/embedded space`) and a trailing space (`/etc/x/trail `) print as
they are, with nothing quoted or escaped. A path always starts with `/`,
so a space inside the path never touches the prefix, but a trailing space
is the last byte of the line. A parser must not `trim()` the line or the
path.

What a parser must do, then: take the prefix by its fixed width (13 bytes
for a verify line, 12 for `missing`), read the marker from that prefix,
take the rest of the line as the text, and remove a recognised
` (<state>)` suffix only where the rpmdb says it is one. A full `rpm -Va`
on both stock hosts printed only these two line kinds; no `%verifyscript`
output or dependency message appeared.

`parse_rpm_va` in `inspectors/rpm/modules.rs` reads lines this way. It
skips the marker column whatever it holds and does not keep it, since no
reader needs it. It takes the rpm inspector's file ownership (the
`@@%{NAME}` / `[%{FILENAMES}]` query, already run before `rpm -Va`, so no
second rpmdb walk) and reads only the paths that a line ending in a
recognised suffix names, so a report with no such line costs nothing more.
The text is kept whole when the rpmdb records it, the suffix is removed
when the rpmdb records only the rest, and the text is kept whole when it
records neither, which is also what a failed ownership query gives. When
the rpmdb records both `/etc/x` and `/etc/x (replaced)` the text is kept
whole: the line is then truly ambiguous, and keeping what rpm printed never
invents a path. File states (`%{FILESTATES:fstate}`) would not settle that
case either, since both readings can be true at once.

A `(replaced)` entry stays in `rpm_va` at its plain path, beside the
replacing package's entry for the same path. The config section drops it,
since its flags carry no content change, and the readers that ask whether
a path is unchanged (`verified_base_owner`, the audit loader check) read
it as changed. Every reader asks whether any entry names a path, so two
entries at one path are expected. The fleet merge (`merge_rpm_sections`
in `crates/core/src/aggregate/merge.rs`) dedupes only identical rows and
keeps both. Its fixtures under `testdata/fixtures/rpm-va/` are the
byte-exact captures above.

Before that fix the parser stripped only a `c ` prefix and trimmed the
path. A scan of a host with every probe file modified then stored the
paths as `d /etc/...`, `l /etc/...`, `r /etc/...`, `g /etc/...`,
`/etc/... (replaced)`, and the trailing-space path without its space, and
the config section, which takes verify paths that start with `/etc`,
carried none of the `d`, `l`, `r` or trailing-space files.

## rpm and dnf create a missing rpm database

Measured 2026-12-13 as root on RHEL 9.8 (rpm 4.16, `%_dbpath`
`/var/lib/rpm`) and RHEL 10.2 (rpm 4.19, `/usr/lib/sysimage/rpm`, with
`/var/lib/rpm` a symlink to it), both with the sqlite backend: with
`rpmdb.sqlite` moved aside, every query creates a new, empty
`rpmdb.sqlite` with its `-shm` and `-wal` files in `%_dbpath` and exits
as if the database were empty. That holds for `rpm -qa` with or without
`--queryformat`, `rpm -qf` and `rpm -q <name>` (exit 1, "not installed"),
`rpm -q --whatprovides`, `rpm -Va` (exit 0, no output, which reads as
"every file verifies"), and for every dnf command, `dnf --version`
included, since dnf 4 opens the database at start-up. Nothing was
created under the other candidate directory.

What does not write: `rpm --eval` (expands macros, opens no database),
`-D '_db_backend dummy'` and `-D '_db_backend bdb_ro'` (the second fails
with "could not open .../Packages"), and `--dbpath <elsewhere>` (nothing
appeared in `%_dbpath`; the other directory was not checked). None of
these reads the real database when it is present, so none is a
read-only switch for the normal query. rpm has no option that opens the
database read-only and fails when it is missing; the only reliable guard
is to check the file first.

So the scan does: `RpmDbGuard` (`crates/collect/src/executor/rpmdb_guard.rs`)
sits between the real executor and the machine-state read gate, asks
`rpm --eval '%{_dbpath}'` once, and checks that directory under the
executor's host root for any backend's database file: `rpmdb.sqlite`
(sqlite), `Packages.db` (ndb) or `Packages` (bdb and bdb_ro). The whole
answer less its one trailing newline is the path, so a directory with
spaces is checked as itself; never split it on whitespace. When none of
the files is there, or rpm exits 0 without printing an absolute path,
it refuses `rpm`, `dnf`, `dnf5`, `yum` and `env ... dnf` with exit 1 and
a `not run:` stderr, the rpm inspector's failure carries that text, and
the scan adds one `rpm_database_missing` warning. An unreadable answer
blocks because a scan must not write to the host, and an rpm with no
usable `%_dbpath` has nothing to read. When `rpm --eval` itself fails,
the guard passes everything through, because that normally means there
is no usable rpm. One known gap, derived from rpm 4.19.1.1 source and
not tested: a `%_dbpath` macro whose expansion errors (for example
`/var/lib/rpm%{error:bad}`) makes `--eval` fail, yet `rpmExpand()` in
`rpmio/macro.c` ignores the expansion status when `rpmio/rpmfileutil.c`
builds the database path, and `lib/backend/sqlite.c` retries a missing
database with CREATE. So a broken macro config could still let rpm
create a database while the guard passes the call through. An rpm or dnf call
added later is covered without touching the guard. Another program that
opens the database through librpm (a Python script importing `rpm`,
likely `subscription-manager`; not measured) is not, and would need
adding to `DATABASE_COMMANDS`.

Why any backend's file counts, from `dbDetectBackend` in
`lib/backend/dbi.c` (the same in rpm 4.16.1.3 and 4.19.1.1): rpm opens
the configured backend when its file exists. Otherwise it checks every
backend it was built with, in the order sqlite, ndb, bdb (4.16 only, not
built on RHEL), bdb_ro, opens the first whose file exists, and warns
"Found ... database while attempting ... backend". Only when no file
exists does it create a database with the configured backend, and an
unknown configured backend then gets the dummy backend, which writes
nothing. So a leftover `Packages` next to a sqlite `%_dbpath` with no
`rpmdb.sqlite` is read with bdb_ro and counts as present (from the
source, not measured on a host). CentOS Stream 9 and 10 and Fedora build
sqlite, ndb and bdb_ro (their `rpm.spec`), so each file in the list
maps to a backend their rpm has; an rpm built without bdb_ro would
create `rpmdb.sqlite` next to a lone `Packages`, and the guard would not
stop it. Blocking when no file exists loses nothing even where rpm would
not create one (dummy, or bdb_ro without `Packages`): there is no
database to read. The configured `%_db_backend` never changes the
decision, so the guard does not ask for it.

## Where this applies

- `crates/collect/src/inspectors/rpm/mod.rs`: `ProviderIndex`, the
  provides index behind `classify_deps_rpm`, and `parse_sentinel_deps`;
  `rich_dep.rs` for rich dependencies
- `crates/collect/src/inspectors/rpm/modules.rs`: `parse_rpm_va`, the
  `rpm -Va` line layout
- `crates/collect/src/executor/rpmdb_guard.rs`: no rpm or dnf command
  runs when the rpm database is missing
- `crates/collect/src/rpm_ownership.rs`: `try_build_rpm_owned_set`, consumed
  by the ELF walk and both unmanaged walks (`inspectors/nonrpm.rs`) and by
  `/var` directory backing analysis (`inspectors/storage.rs`)

## Not affected

Call sites that pass a path *to* `rpm` and read only the exit code are
fine. `RealExecutor::run` builds a fixed argv via `Command::new().args()`
and never a shell string, so a space in an argument is not a delimiter.
`is_rpm_owned_path` and `filter_rpm_owned_gems_with_gemdir` in
`inspectors/nonrpm.rs` both work this way.

## Related

- [mock-executor-key-format](mock-executor-key-format.md) — the mock key
  is `cmd + " " + args.join(" ")`. Build it from the same constant the
  collector uses; a drifted key returns exit 127, which this collector
  turns into an empty owned set, which reports the entire tree as
  unmanaged.
- [rpm-ownership-vs-name-heuristic](rpm-ownership-vs-name-heuristic.md) —
  which ownership signal to trust.
