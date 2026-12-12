# Refine server shutdown

`inspectah refine` promises "Press Ctrl-C to stop." Three facts make that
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
signal driver; if nothing reads it, it is silently dropped. So the code that
handles the first Ctrl-C must keep listening for a second one. Use one
`Signal` stream and call `recv()` twice; calling `ctrl_c()` again opens a
new listener that misses a signal sent in between.

## Dropping the runtime waits on blocking tasks

`Runtime::drop` waits without limit for `spawn_blocking` work, such as an
export cut short by the drain timeout. End the runtime with
`shutdown_timeout` instead of letting it drop.

## Test

`crates/cli/tests/refine_shutdown_test.rs` runs the real binary, stalls a
request with a partial `GET` head, and checks both Ctrl-C paths. A `POST`
from a test client is refused 403 by the trust-boundary guard before the
body is read, so it does not stall the server; the partial head does.
