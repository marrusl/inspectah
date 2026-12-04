---
name: mock-executor-key-format
description: MockExecutor command lookup uses a specific key format that silently returns exit 127 on mismatch.
---

# MockExecutor Command Key Format

`MockExecutor` in `crates/collect/src/executor/mock.rs` builds lookup
keys by joining the command and arguments with a single space:

```rust
let key = if args.is_empty() {
    cmd.to_string()
} else {
    format!("{} {}", cmd, args.join(" "))
};
```

If no registered key matches, the mock returns `exit_code: 127` (command
not found) with no stdout. This is the most common source of broken tests
when adding or modifying inspector command calls.

### Common Pitfalls

**1. Whitespace mismatch.** The inspector calls `executor.run("rpm",
&["-qa", "--queryformat", "%{EPOCH}..."])` which produces the key
`rpm -qa --queryformat %{EPOCH}...`. If your `with_command()` string
has extra spaces or different argument order, the lookup silently fails.

**2. Forgetting file/dir registration.** `MockExecutor` has separate
maps for commands (`with_command`), files (`with_file`), directories
(`with_dir`), and symlinks (`with_link`). An inspector that calls
`executor.read_file()` needs `with_file()`, not `with_command()`.
Misusing these returns `io::ErrorKind::NotFound` -- which looks like
a "file doesn't exist on this host" rather than a test setup bug.

**3. Prefix matching is fallback-only.** `with_command_prefix()` only
triggers after exact match fails. If you register both an exact match
and a prefix that covers it, the exact match always wins. Prefix
matching uses `starts_with`, so shorter prefixes are greedier.

**3a. Budgets.** `run()` gets the default budget and
`run_with_timeout()` the one it is given. `with_slow_command(key, takes,
result)` answers `result` only when the call's budget covers `takes`, and
the real executor's timeout result otherwise; `command_budgets()` lists
every call with its budget. `with_timeout_simulation()` times out
whatever the budget.

**3b. dnf host states.** `with_subscription_plugin_offline()` makes
every `dnf` call without `--disableplugin=subscription-manager` (except
`dnf --version`) time out at its budget, as the subscription-manager
plugin does with the network blocked; `simulated_time()` adds up those
budgets and each slow command's time. `with_cold_dnf_cache()` fails every
` -C ` dnf call ("Cache-only enabled but no cache") until `dnf makecache`
has succeeded. `event_log()` interleaves commands with `read_file` and
`read_dir` calls, for ordering checks. The rpm collector adds the flag
to rpmdb-only queries only when the plugin module is installed
(`/usr/lib/python3.*/site-packages/dnf-plugins/subscription-manager.py`,
found by listing `/usr/lib`), `/etc/dnf/plugins/subscription-manager.conf`
does not set `enabled` false (any option-name case, `=` or `:`; a conf with an indented line, a repeated option or anything else not plainly written counts as enabled), and `dnf --version` reports dnf 4, so such a
test registers the module with `dnf_metadata::with_plugin_module` and
uses the flagged keys
(`dnf --disableplugin=subscription-manager repoquery --installed ...`);
the conf alone loads nothing, as on a real host.

**4. Error injection priority.** `with_file_error()` and
`with_dir_error()` take priority over registered content. If you
register both `with_file("/etc/foo", "content")` and
`with_file_error("/etc/foo", PermissionDenied)`, the error wins.

**5. Links are not followed on reads.** `RealExecutor::read_file` and
`file_exists` follow symlinks; `MockExecutor`'s do not, and
`resolve_final_target` succeeds on a link to an unregistered path. A
fixture that registers a link must also register, at the link's own
path, the content a real read returns there (`""` for `/dev/null`), or
the inspector sees a missing file where a real host has content. Use
`with_dangling_link()` for a link whose target is missing: it makes
`resolve_final_target` fail with `NotFound`, as `canonicalize` does. The
sysctl harness (`crates/cli/tests/support/sysctl_hosts.rs`,
`SysctlHost::link`) applies this rule for every link it is given,
and for a link to a directory it registers the target's listing and
files under the link's path too.
`file_exists` is true for a registered file or a registered directory
(`with_dir`), as `Path::exists` is for both on a real host.

**6. Link checks behave like the real syscalls.** `resolve_final_target`
follows a link on any component, so `/etc/sysctl.d/a.conf` under a
linked `/etc/sysctl.d` resolves into the link's target, as
`canonicalize` does. `read_link` resolves every component but the
last, as `readlink(2)` does, and fails with `InvalidInput` (`EINVAL`)
on a registered path that is not a link and `NotFound` on an
unregistered one. A collector that must not read an entry before it
knows where the entry resolves (the sysctl reader) treats only
`InvalidInput` as "not a link"; use `with_link_error()` to inject any
other failure. A resolution through a `with_link_error()` path fails
with the same kind, as `canonicalize` does, so it also injects a
failure partway along a chain. A loop fails with `ELOOP`
(`raw_os_error()`), as `canonicalize` does. Callers that only ask
`is_ok()` are unaffected.

**7. `read_dir` returns a partial listing.** Both executors' `read_dir`
drop an entry the directory iterator fails on and return the rest,
which inspectors that tolerate a missing file rely on. A caller whose
answer is wrong when one entry is missing (the sysctl reader: the
missing file could set or cancel any key) uses `read_dir_strict`, which
fails instead; so does every listing the units inspector decides install
state, links or drop-ins from, and the timer trigger reader.
`with_dir_iteration_error()` makes a mock directory list its entries and
then fail: `read_dir` hides it, `read_dir_strict` returns it. The scan
harness's `UnitHost::partial_listing(dir, hidden)` leaves `hidden` out of
the listing as well, as a real failed iteration does. A `with_dir_error()` test does not cover this case: it
fails the open, which both methods already report.

**8. The RPM ownership query key.** The RPM inspector lists owned paths
with `rpm -qa --queryformat @@%{NAME}\n[%{FILENAMES}\n]` (the `\n` is
the two characters backslash and `n`). A mock registering an older
format gets exit 127, and the only symptom is the warning "rpm file
ownership query returned no data", so every path looks unowned.

**9. A `/var` parent needs its own `stat`.** The storage inspector
runs `stat -c %04a %u %g %U %G <path>` on every directory its `find`
lists, parents included, and drops a parent only when that `stat` says
`0755 root:root`. A fixture whose `find` output lists `/var/lib/app`
and `/var/lib/app/cache` but registers `stat` only for the leaf gets
exit 127 for the parent, which records it as `Ownership::Unknown` and
keeps it, with a warning, as a directory the export provisions. Register
`0755 0 0 root root` for a parent the test means to be plain.

### Debugging Failed Lookups

Use `command_log()` to see every command the inspector actually invoked:

```rust
let mock = MockExecutor::new().with_command("rpm -qa", ...);
// ... run inspector ...
let log = mock.command_log();
// log shows the actual keys the inspector tried to look up
```

Compare the log entries against your registered keys to find the
mismatch.

## Why This Matters

A missing command registration does not panic or error at the mock
level -- it returns a plausible "command not found" result. The
inspector then records a graceful failure or skip, and the test passes
with incomplete data. You end up testing the wrong scenario.

## See Also

- `crates/collect/src/executor/mock.rs` -- full implementation
- `crates/collect/src/executor/real.rs` -- real executor for comparison
- `crates/core/src/traits/executor.rs` -- `Executor` trait definition

## Content, links and the read log

`with_file` stores bytes; `with_file_bytes` registers content that is not
UTF-8, and `read_file` on it fails with `InvalidData`, as
`std::fs::read_to_string` does. `read_file` follows registered symlinks
(an ancestor directory's too) when nothing is registered at the path
itself, and `with_hard_link` gives two paths one content and one inode.
`file_metadata` follows links; `with_file_mode` sets its mode bits.
`with_raw_dir_entry` adds a name that is not UTF-8, which `read_dir_raw`
returns raw and `read_dir` lossily. Every `read_file`, `read_head` and
`open_read` is logged with its byte count (`read_log`, `was_read`), which
machine-state tests use to prove a file was never opened, or only its
two-byte header was. An inspector test builds its
context with `ScreenedExecutor::new(&mock)`.

