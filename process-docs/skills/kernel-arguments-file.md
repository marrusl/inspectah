# The kernel arguments file

inspectah carries the operator's kernel arguments from the host's
`/proc/cmdline` into the image as
`/usr/lib/bootc/kargs.d/inspectah-migrated.toml` (`KARGS_PATH`), written
by `kargs_toml` in `crates/pipeline/src/render/configtree.rs`. It is an
offer of the stager's decision (`StagedFileKind::KargsFile`), so both
export paths write it through `staged_writes` and the Containerfile's
kernel section copies it only when it is staged.

The file is built from the snapshot's argument rows
(`kernel_boot.argument_tallies`, each with a disposition and a
`selected` value) and `kernel_boot.argument_order`, never from `cmdline`.
`kargs_plan` (`configtree.rs`) is the one builder: its `written` is the
file's entries, `owed` the redacted arguments, `unwritable` the count of
rows whose selection cannot be written. `kargs_toml`,
`owed_kernel_arguments`, `unwritable_kernel_arguments`, the fleet's
`cmdline` and the `/etc/default/grub` comparison all read it. Do not add a
second reading of the rows.

## bootc's format

bootc reads each `kargs.d/*.toml` as a table with a top-level `kargs`
array of strings and an optional `match-architectures` array, and its
parser refuses any other key:

```toml
# Migrated from kernel cmdline by inspectah
kargs = ["nosmt=force", "hugepages=16"]
```

Until beta.7 the writer emitted a `[kargs]` table with one
`append = ["..."]` line per argument. bootc does not read that, and with
two or more arguments it is not even valid TOML (a duplicate key). The
layout came over from the Go port and was never parsed by a test. **Test
the file by parsing it as bootc does**, never by `contains`: the unit test
in `configtree.rs` deserializes it into a `deny_unknown_fields` struct,
and `crates/cli/tests/kargs_file_export_test.rs` parses both export
paths' files with `toml`. `toml` is a dev-dependency only; production
builds the array with `users::toml_string`, the TOML basic-string escaper
the blueprint fragment uses.

## One model of a kernel argument

`safety::kernel_args` parses the command line the way the kernel's
`next_arg` (`lib/cmdline.c`) does, into `KernelArg` values with spans
into the line: the raw argument, the name before the first `=`, and the
value after it. A double quote opening the whole argument
(`"rd.iscsi.password=a b"`) and one opening the value
(`dyndbg="file x.c +p"`) are both quoting; whitespace inside quotes does
not end the argument. Every consumer reads arguments through it, never
by splitting on whitespace or matching raw text:

- **The boot loader filter** (`is_bootloader_karg`) compares the parsed
  name against two lists in `render/safety.rs`, with `-` equal to `_` as
  the kernel's `parameq` has it, so `"root=UUID=x"` and `root="UUID=x"`
  are dropped like `root=UUID=x`. A raw prefix check let a quoted `root=`
  into kargs.d, where it can redirect root selection.
  `KARGS_BOOTLOADER_NAMES` holds what the boot loader, installer or base
  image owns (`root`, `ro`, `console`, `crashkernel`, `rd.lvm.lv`,
  `rd.luks.uuid`, `resume`). `KARGS_HOST_DEVICE_NAMES` holds the names
  whose value identifies the source host's disks, devices or NIC, from
  `dracut.cmdline(7)` and `systemd-cryptsetup-generator(8)`: LVM, LUKS,
  MD and DM sets (`rd.lvm.vg`, `rd.luks.name`, `rd.md.uuid`, the `luks.*`
  forms), the root filesystem and `/boot` device (`rootflags`, `boot`),
  storage-network identity (`rd.iscsi.initiator`, `rd.nvmf.hostnqn`),
  `BOOTIF`, and the s390 device names (`rd.zfcp`, `rd.dasd`, `rd.znet`).
  Seven names whose value may or may not name the host are carried on
  purpose (`ip`, `bootdev`, `netroot`, `fcoe`, `rd.nvmf.discover`,
  `rd.luks.options`, `rd.luks.allow-discards`), and so is `ifname`,
  because a carried `ip=bootnet:dhcp` or `bootdev=bootnet` names the
  interface it defines; the comment above the list gives the reasons.
  Add a name only when every value of it names hardware. A single host's
  audit report still shows a dropped argument in its command line; a
  fleet's command line is rebuilt from the carried entries and does not.
- **`operator_kargs`** also drops an argument holding a control
  character, or the byte `0xA0`, which the kernel's `isspace` counts as
  whitespace inside a UTF-8 character where `kernel_args` cannot split.
  It does not apply the shell filter: the file is TOML, and a retained
  argument is written through the escaper in its canonical spelling
  (below).
- **The `/etc/default/grub` comparison** (`settle_default_grub` in
  `crates/pipeline/src/default_grub.rs`) reads `GRUB_CMDLINE_LINUX` and
  `GRUB_CMDLINE_LINUX_DEFAULT` with an allow-list reader: blank and
  comment lines, one `NAME=value` per line, and `export` with one
  argument. Any other line, an unquoted operator, a backtick, `$'...'` or
  `$"..."`, and a command substitution that is not one plain command make
  the file unreadable, which keeps the generic advisory. It then compares
  the file's `kernel_args` with what the kargs.d writer carries. It runs
  before redaction and before `decide_host`, so the snapshot has no rows
  yet: it builds them from the running cmdline through
  `redacted_kernel_cmdline` and `host_argument_rows`, and reads the
  planner's `written`, so an argument the writer drops (a control
  character, a redacted credential, an unwritable value) never counts as
  carried. Do not reimplement those rules there. The advisory is fixed text: nothing
  parsed from the file reaches it, since a misread name can hold a value.
  Rows are matched by normalized `Destination`, so a `//` spelling of
  `/etc/default/grub` is caught too. It runs in `finalize_cross_inspector`,
  not in the modernization pass: that pass runs beside the kernel and
  boot inspector and cannot see `/proc/cmdline`, while finalize has both
  sections and runs before redaction. It also keeps the file out of the
  export whatever the collector decided.
- **Redaction** (`redact_kernel_cmdline` in `redaction/engine.rs`) finds
  secrets with `kernel_cmdline_matches`, which detection (`scan_content`)
  uses too. Matching is per argument: every pattern searches each
  `kernel_args` argument on its own and its offsets are moved back onto
  the whole line, so no match crosses the whitespace between arguments.
  Searched as one line, `rd.iscsi.password= systemd.setenv=DB_PASSWORD=x`
  gave the empty password the next argument as its value and hid the
  `DB_PASSWORD` secret inside it. An argument whose parsed name is a
  credential name (`patterns::is_credential_name`, the generic pattern's
  own key list, with `-` read as `_` as the kernel does) is found by name
  instead of by the generic pattern, and so are dracut's own credential
  forms, which hold no credential key and no `://` URL: `cifspass=`, and
  a `netroot=iscsi:` or `root=iscsi:` value holding an `@`, which only
  CHAP credentials put there (`iscsi:<user>:<password>[:<reverse
  user>:<reverse password>]@<server>:...`). Its whole non-empty value is
  the secret, whatever it holds, since the generic pattern needs a non-space
  character after the `=` (`"rd.iscsi.password=<U+2003>bravo7k"` matched
  nothing) and takes the quotes of `password=""` for a value. An empty
  value or a name with no `=` is no finding. Redaction then replaces the
  whole parsed value of each argument a secret falls in (the whole
  argument when the secret touches the name), keeping the quotes: a
  pattern can stop at the first space, so replacing only its match left
  `"rd.iscsi.password=REDACTED_PASSWORD_1 bravo"` in the snapshot. The
  cmdline hint check reads the value to the end of the argument, quotes
  aside, for the same reason. The config-file filters (NSS/PAM words,
  `#` comment lines) do not run on the command line: a dropped first
  word (`"rd.iscsi.password=files bravo7k"`) meant no finding, so no
  argument was redacted at all. The same dracut forms are found in config
  text and unmanaged payloads (`dracut_credential_matches`), where a
  command line sits inside another file's syntax, such as
  `/etc/default/grub`, whose advisory row keeps its content in the
  snapshot. That pass does not parse the file's quoting: three rounds
  of reading it precisely each closed one form (an apostrophe inside
  `"..."`, then an escaped `\"`) and exposed the next. Instead, on any
  line with a credential marker (`cifspass=`, or `root=`/`netroot=`
  whose value, past leading quotes and backslashes, starts `iscsi:`
  with an `@` later on the line; the name starts the line or follows a
  byte no parameter name holds, so `chroot=` is not one), it replaces
  everything from the value's first byte to just before the quote that
  closes the outermost string the name sits in, found by scanning
  forward for the next unescaped quote of that kind. With no enclosing
  quote, no closing quote, or anything but whitespace or the line's end
  right after it, it runs to the end of the line: a shell joins what
  follows the quote to the word, punctuation included
  (`'pass'"'"'word'`, and `"cifspass=pass",word` is `pass,word`), so a
  JSON or TOML list line loses its closing syntax with the credential.
  Over-redaction is deliberate:
  `GRUB_CMDLINE_LINUX="quiet cifspass=\"a b\" ro"` becomes
  `"quiet cifspass=REDACTED_PASSWORD_1"`, losing `ro`, and several
  credentials in one string become one token. When the value ends at
  the closing quote, the string's own quotes stay so the line still
  parses. `/proc/cmdline` keeps the per-argument
  `kernel_args` recognizer above, since it has no shell layer. This pass
  runs after `settle_default_grub`, which compares the file as collected.

## Rows, on a single host and in a fleet

Every snapshot carries the rows (schema 39). `decide_host` writes a
single host's with `host_argument_rows` (`crates/pipeline/src/defaults/host.rs`)
from the redacted `cmdline`:

- The line goes through `operator_kargs`, so a boot loader argument never
  reaches a row. Arguments group by name with `kernel_name_eq` (`-`
  equals `_`), in order of first appearance; the row's `name` is the
  first spelling.
- A row's value is every occurrence of the name, in order, each
  `KernelArg::value`: `None` for a bare flag, the text after the `=`
  otherwise. So `printk.time` and `printk.time=` are two values, the
  quotes of `foo="a b"` are spelling and not value, `opt=x=y` has the
  value `x=y`, and `rd.driver.pre=A rd.driver.pre=B` is one value of two parts.
- `argument_order` has one entry per occurrence, naming its row, so an
  interleaved line (`hugepagesz=1G hugepages=4 hugepagesz=2M
  hugepages=1500`) keeps its pairing.

A fleet merges the hosts' rows, never their command lines
(`merge_kernel_arguments` in `crates/core/src/aggregate/merge.rs`). A
host's value for a name is its row's selection, typed or observed: what
its own export would ship. Values rank as a payload's do (most hosts,
then the lower `value_hash`), and the fleet's order is the hosts' orders
merged by `merge_argument_orders`. Each host's decision is recorded under
`RowKind::KernelArgument` (key: the name with `-` read as `_`) and
counted in the row's `aggregate`, except that an untouched row excluded
with `unwritable_kernel_argument` makes no decision: the fleet judges
writability on its own selection. `decide_fleet` (`kernel_arguments` in
`crates/pipeline/src/defaults/fleet.rs`) decides each row with the
per-host rule first and final, then host agreement, excludes a winner
that cannot be written, and writes the fleet's `cmdline` as the plan's
`written` joined by spaces. Refine rewrites it the same way after every
op.

**Canonical spelling.** Every entry is written by
`inspectah_core::cmdline::canonical_spelling`: `name` for a bare flag,
else `name=value` when that reads back as itself beside another
argument, else `name="value"`. Each kargs.d entry sits before the
arguments bootc adds, so a spelling that only worked last on the host's
line (`audit="1`) would swallow them; it is written `audit=1`. A value
holding an odd number of `"` has no spelling. Never drop such an
occurrence before the row: it is an observed fact, and dropping it
changes the host's value (`opt=x opt=a"b` would read as `opt=x`). The row
keeps it and is excluded with `unwritable_kernel_argument`; the file
leaves the whole argument out and the export notices count it
(`unwritable_kernel_arguments_notice`). Load refuses an included row whose
selection cannot be written. Test a written line by reparsing it, never
by comparing text alone.

The advisories (`tied_winner`, `minority_winner`, `payload_differs`)
are computed at the selection by `ArgumentTally::advisories(total)`,
never stored; a typed selection counts as a value no host holds.

## A redacted argument is owed, never written

Redaction rewrites `/proc/cmdline` in the snapshot, so an argument such
as `rd.iscsi.password=secret` arrives as
`rd.iscsi.password=REDACTED_PASSWORD_1`. A placeholder is not a usable
value, and on an iSCSI root it can stop the machine booting. So
`kargs_plan` owes every included row whose name or any occurrence holds
a placeholder token (`REDACTED_<KIND>_<N>`, as `token_for` writes it),
found by core's `holds_redaction_token`, the one recognizer of the
format. A row is owed whole: `opt=1 opt=REDACTED_PASSWORD_1` writes no
`opt` at all. The file never holds a placeholder, and when every
operator argument is owed no file is written. Refine refuses an edit
that types one (`kernel_argument_redaction_placeholder`).

`owed_kernel_arguments` names each owed row once from its name with the
whole value shown as `<value>` (`rd.iscsi.password=<value>`), never from
the value, so nothing of it is repeated whatever redaction left; a row
whose name holds a placeholder, or whose occurrences are all bare, is
`<value>` alone. The
provisioning surfaces in `render/machine_state.rs` carry it beside the
machine-state steps: the Containerfile's Provisioning section
(`# bootc install to-disk --karg rd.iscsi.password=<value>`), the
`## Provisioning steps` section of the audit report and README, and a
count-only notice in `export_notices`, which reaches the scan's and
aggregate's stderr, the refine export's `x-export-warnings` header and
the web view's machine-state notices. The `/proc/cmdline` line in
`secrets-review.md` points at those steps. The web view's
`machine_state_steps` list is machine-state rows only and does not carry
it.

Tests for this cover both quoting forms from the collector to both
export paths (`kargs_file_export_test.rs`) and assert each word of a
multi-word secret absent on its own, not only the whole value. Pick
words no export holds otherwise: the report's stylesheet contains
`alpha`.

A new redaction form on the command line (a marker other than
`REDACTED_<KIND>_<N>`) needs the recognizer in `crates/core/src/redaction.rs`
widened, or its placeholder lands in the image.
