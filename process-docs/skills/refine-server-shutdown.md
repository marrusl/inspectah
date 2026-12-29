# Refine server shutdown

`inspectah refine` promises "Press Ctrl-C to stop." Five facts make that
promise easy to break, and `serve_until_ctrl_c` in
`crates/cli/src/commands/refine.rs` exists because of them.

## hyper's header read timeout is inert under `axum::serve`

hyper's HTTP/1 `header_read_timeout` (30 s by default) only runs when the
connection has a `Timer`. `axum::serve` builds its hyper connections with no
timer, so the timeout never fires. A client that sends half a request head
and goes quiet holds a connection hyper counts as busy, forever.
`with_graceful_shutdown` waits for every busy connection, so an unbounded
graceful shutdown hangs on such a client. The drain must be bounded by our
own timer (`SHUTDOWN_DRAIN_TIMEOUT`).

## tokio keeps SIGINT for the life of the process

Once any tokio SIGINT listener exists (`tokio::signal::ctrl_c()` or
`signal(SignalKind::interrupt())`), SIGINT's default terminate action is
replaced process-wide and is never restored. Every later Ctrl-C goes to the
signal driver; if nothing reads it, it is silently dropped. A second
`recv()` on the same stream is not enough either: it only works while some
task polls it, and the session-lock wait and runtime teardown below run
with nothing polling.

So the force quit lives in the signal handler itself (`arm_force_quit`,
using `signal-hook`): `register_conditional_shutdown` exits 130 when a flag
is set, and `flag::register`, registered after it, sets the flag. The first
SIGINT checks the flag, then arms it; every later one exits, whatever the
runtime is doing. The registration order is load-bearing. The tokio stream
still receives the first SIGINT and starts the drain.

`serve_until_ctrl_c` creates the tokio listener before `arm_force_quit`, so
every SIGINT from then on starts the drain. A SIGINT landing between the
two `signal-hook` registrations, or between them and the listener, starts
the drain but does not arm, so force quit takes one extra Ctrl-C. That
window is back-to-back system calls and is accepted, not tested. The other
order is worse: a SIGINT before the listener exists arms force quit with
no drain, and the next one exits 130 without ever draining.

## A blocked handler can hide the signal

Handlers such as `apply_op` block on the server runtime's workers: they wait
for the session lock and hash the tarball there. In tokio's multi-thread
runtime one parked worker at a time polls the I/O driver, which also
delivers signals. If that worker picks up a request and blocks in it, nothing
polls the driver, and the first Ctrl-C is lost with no line printed.

So `run_refine` has two runtimes. The server, its listener and the browser
opener use the multi-thread `server_rt`. The Ctrl-C wait, the drain timer and
the lock wait in `exit_check` run on `control_rt`, a current-thread runtime
on the calling thread. Every tokio runtime reads the same process-wide signal
pipe and wakes the listeners of all of them, so `control_rt` alone is enough.
Keep it free of handler work and of `spawn_blocking`: its drop has no
timeout.

The server is a spawned task, so dropping its `JoinHandle` when the drain
times out would detach it, not stop it. `serve_until_ctrl_c` aborts it
instead, so tokio starts no new poll of it. The abort is a request, and
nothing waits for it to take effect. A poll already under way can still
accept a connection, and that can overlap `exit_check`. The listener closes
only when a worker is free to drop the task, so with every worker blocked it
can stay open until the process exits.

## A handler can outlive the drain while holding the session lock

When the drain times out, the connection tasks keep running: `axum::serve`
spawns each one separately, so the abort does not reach them. A mutation
handler holds the session `Mutex` through its autosave, which hashes the
tarball and writes the sidecar, so a stalled read can hold the lock for
good. Post-serve code must not call `lock()` on it: `exit_check`
retries `try_lock` for at most `POST_SERVE_LOCK_WAIT` and otherwise prints
that the save state could not be checked, which is all it loses. It reads
the unsaved-change flag, the save failure and `is_dirty()` under one guard,
so the stop line cannot mix two moments of the session.

## The stop line compares whole projections

`is_dirty()` decides between the saved line and silence. It compares the
projection at the cursor with the projection of an empty timeline, and
counts an active view directive, which changes no row. Do not derive it
from the change summary's sections: they list packages, configs, units,
repos and variants only, and a saved drop-in, pin, user delivery, default
target or Flatpak change once stopped with no line. The `edited` flag an
op sets on every row it changes is stripped before the comparison, so a
change and its inverse stop silently, as Undo and Reset do; a plain `==`
on the two snapshots would report them as changed. The comparison is not
bounded by `POST_SERVE_LOCK_WAIT`: that limit covers only acquiring the
lock, and `is_dirty()` runs synchronously under the guard once it is held,
so its cost adds to shutdown in full. Two projections and, when they
differ, two JSON conversions took about 20 ms in a release build, measured
on one 228-package scan; that is a single measurement, not a bound for
larger scans.

## Dropping the runtime waits on blocking tasks

`Runtime::drop` waits without limit for `spawn_blocking` work, such as an
export cut short by the drain timeout. End the runtime with
`shutdown_timeout` instead of letting it drop.

## Test

`crates/cli/tests/refine_shutdown_test.rs` runs the real binary. Two tests
stall a request and check both Ctrl-C paths during the drain. The stalled
request is a `POST /api/op` head with `Expect: 100-continue` and no body:
the interim `100 Continue` proves the server accepted the connection and a
handler is waiting on the body, so the connection is busy before the test
signals. A `POST` carrying a foreign `Origin` is refused 403 by the
trust-boundary guard before the body is read, so it does not stall the
server.

A partial head is the real-world hang but makes a poor test, because
nothing tells the client when it is busy. On a fresh connection hyper_util's
auto builder first reads enough bytes to choose HTTP/1 or HTTP/2, and a
graceful shutdown in that phase drops the connection. On a keep-alive
connection after a completed response, hyper counts a partial second head
as idle and closes it on graceful shutdown.

The other two hold the session lock by replacing the tarball with a FIFO
and posting a mutation, so autosave blocks reading it. Opening the FIFO's
write end with `O_NONBLOCK` fails with `ENXIO` until that read is waiting,
which tells the test the lock is held; keep the write end open or the read
sees end of file. They check the bounded lock wait and a second Ctrl-C
during teardown, which the blocked worker pins for its full 2 s.

The lock-wait test is also the regression test for a hidden signal. It
starts the server with `TOKIO_WORKER_THREADS=1`, so the held lock blocks the
only worker and nothing on the server runtime can see SIGINT. With several
workers the block may land on one that is not polling for I/O, and the test
could pass with the wait back on the server runtime.

The teardown test keeps the default worker count, because it needs a free
worker to drop a connection. It also holds a `100-continue` stall. That
connection's task outlives the drain and the lock wait, and the runtime drops
it only when `shutdown_timeout` starts, so end of file on that socket marks
teardown. The test signals as soon as it reads end of file. No stderr line can
mark teardown, since any print comes before `shutdown_timeout` is entered.

Tests synchronize on stderr lines read through a channel with a deadline,
on the `100 Continue` response, on the FIFO open and on end of file. The
only sleeps are polling intervals inside those deadlines. The first test
asserts the drain-timeout line, so exit 0 cannot pass when the stalled
connection was not busy.
