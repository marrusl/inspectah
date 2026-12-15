# Refine's save state

Refine writes the session file after every change that moves the
timeline. Whether that write worked is `RefineSession::autosave_state`
(`none`, `saved`, or `failed` with the sidecar path, the error and
`retrying`), sent as `autosave` on every single-host view and on
`/api/aggregate/view`. Beside it the session keeps `has_unsaved_change`,
which only the stop line reads.

## Rules that are easy to break

- **Every exit of `try_autosave` records.** A write sets the state,
  success or failure; a save skipped because durability is degraded
  leaves the failure and marks the change unsaved. A refused or no-op
  request never reaches `try_autosave`, so it leaves both alone. A new
  mutation that moves the timeline calls `try_autosave` like the others.
- **The resume write never marks a change unsaved.** `resume_from`
  clears the flag after its write: the file still holds the session just
  resumed.
- **The launch probe runs only while the state is `none`.** A resumed
  session already made a real write, and a passing probe can hide a
  failure that write hit (`launch_check` in
  `crates/cli/src/commands/refine.rs`). The probe never degrades
  durability, so the first change still tries a real write.
- **A failure's error text is the io error alone, and its path is
  absolute.** The page remembers a collapse per failure by its path,
  error text and `retrying` (`failureKey`), so the text must not change
  between attempts at one failure. tempfile appends its random temporary
  name to the errors of `NamedTempFile::new_in` and of the file's own
  `Write` impl: `save_session` and `probe_writable` create the file
  through `create_temp_beside` and write through `as_file_mut()`. A new
  step in the save keeps to that, or a retrying failure reopens and is
  announced again on every change. `session_file_path` resolves a
  relative tarball against the working directory.
- **A write that fails partway is tested in a child process.** A
  read-only directory fails only at temp-file creation, so it cannot
  catch the write step adding a temporary name. The mid-write test
  re-runs itself under `sh -c 'trap "" XFSZ; ulimit -f 1; exec ...'`,
  so the write past the limit returns `EFBIG`. The limit is per process
  and the test binary runs other writers in parallel, so never set it
  in the test process itself.
- **The page records from the client, not from components.** Every
  function in `crates/web/ui/src/api/client.ts` that returns a view goes
  through `getView` or `postView`, and `fetchAggregateView` records too,
  into `api/autosaveState.ts`. A new view-returning endpoint uses those
  helpers, or the page misses a failure its response reports. The module
  keeps the highest generation it has seen and ignores a failed request,
  so a network error never reads as a failed save.
- **Vitest starts each test with an empty save state** (`test-setup.ts`
  calls `resetAutosaveState`), as a page load does.

## Related

- `process-docs/specs/implemented/2026-12-14-refine-autosave.md`
- [refine-server-shutdown](refine-server-shutdown.md): the stop line is
  read under the bounded lock wait.
