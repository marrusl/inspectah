//! Ctrl-C must stop the refine server even while a request is stalled.
//!
//! Each test runs the real binary and stalls it one of two ways, then
//! sends SIGINT. A request whose body never arrives keeps its connection
//! busy, so a graceful shutdown with no bound never ends. A mutation whose
//! autosave blocks on reading the tarball holds the session lock through
//! the drain and into teardown.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Exit code the second Ctrl-C promises: 128 + SIGINT.
const FORCE_QUIT_EXIT_CODE: i32 = 130;
/// Upper bound for the server to load the fixture and print its address.
pub(crate) const STARTUP_BOUND: Duration = Duration::from_secs(30);
/// Upper bound for the server to report a signal it has received.
const DIAGNOSTIC_BOUND: Duration = Duration::from_secs(5);
/// Upper bound for the first Ctrl-C: the server's 5 s drain plus slack.
const FIRST_SIGINT_BOUND: Duration = Duration::from_secs(9);
/// Upper bound from the first Ctrl-C to the lock-wait diagnostic: the 5 s
/// drain and the 1 s lock wait, plus slack.
const LOCK_WAIT_BOUND: Duration = Duration::from_secs(10);
/// Upper bound for the second Ctrl-C, which must not wait for the drain.
const SECOND_SIGINT_BOUND: Duration = Duration::from_secs(2);
/// Upper bound for exit after the server's last diagnostic: the 2 s
/// runtime teardown plus slack.
const TEARDOWN_BOUND: Duration = Duration::from_secs(5);
/// Polling interval while waiting for the process or the stalled read.
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Upper bound for the server to answer `Expect: 100-continue`.
const CONTINUE_BOUND: Duration = Duration::from_secs(5);
/// Environment that gives the server's runtime a single worker. A handler
/// that blocks it leaves nothing on that runtime polling for I/O or
/// signals.
const ONE_WORKER: (&str, &str) = ("TOKIO_WORKER_THREADS", "1");

/// Printed when the first Ctrl-C starts the drain.
const SHUTTING_DOWN: &str = "Shutting down";
/// Printed when the drain times out with a connection still open.
const DRAIN_TIMED_OUT: &str = "Connections still open after";
/// Printed when shutdown gives up on the session lock, just before
/// runtime teardown.
const LOCK_NOT_CHECKED: &str = "could not be checked";

/// The server under test: killed and reaped on drop if a test fails
/// before it exits, with its stderr lines arriving on a channel.
pub(crate) struct Server {
    child: Child,
    stderr: Receiver<String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// Wait up to `bound` for a stderr line containing `needle`.
    fn wait_for_line(&self, needle: &str, bound: Duration) -> String {
        self.lines_through(needle, bound)
            .pop()
            .expect("the matching line")
    }

    /// Every stderr line up to and including the first one containing
    /// `needle`, waiting up to `bound` for it.
    pub(crate) fn lines_through(&self, needle: &str, bound: Duration) -> Vec<String> {
        let deadline = Instant::now() + bound;
        let mut lines = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.stderr.recv_timeout(left) {
                Ok(line) if line.contains(needle) => {
                    lines.push(line);
                    return lines;
                }
                Ok(line) => lines.push(line),
                Err(RecvTimeoutError::Timeout) => {
                    panic!("no stderr line containing {needle:?} within {bound:?}")
                }
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("server closed stderr before printing {needle:?}")
                }
            }
        }
    }

    fn sigint(&self) {
        let pid = libc::pid_t::try_from(self.child.id()).expect("pid fits pid_t");
        // SAFETY: kill(2) with a pid we spawned and still own (not yet reaped).
        let rc = unsafe { libc::kill(pid, libc::SIGINT) };
        assert_eq!(rc, 0, "kill -INT failed");
    }

    /// Wait up to `bound` for the server to exit.
    fn wait_exit(&mut self, bound: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + bound;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().expect("poll server") {
                return Some(status);
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        None
    }
}

/// Copy the e2e fixture into `dir` as `scan.tar.gz` and return its path.
pub(crate) fn copy_fixture(dir: &Path) -> PathBuf {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/e2e-fixture.tar.gz");
    let tarball = dir.join("scan.tar.gz");
    std::fs::copy(&fixture, &tarball).expect("copy fixture tarball");
    tarball
}

/// Start `inspectah refine` on a copy of the e2e fixture, with `env` added
/// to its environment, and return the server, its port read from the
/// startup banner, and the tarball path.
fn start_server(dir: &Path, env: &[(&str, &str)]) -> (Server, u16, PathBuf) {
    let tarball = copy_fixture(dir);
    let server = spawn_refine(&tarball, &["--fresh"], env);
    let banner = server.wait_for_line("http://127.0.0.1:", STARTUP_BOUND);
    let port = banner
        .split("http://127.0.0.1:")
        .nth(1)
        .and_then(|rest| rest.trim().parse::<u16>().ok())
        .unwrap_or_else(|| panic!("no port in banner {banner:?}"));
    (server, port, tarball)
}

/// Spawn `inspectah -y refine` on `tarball` with `extra` arguments and
/// `env` added to its environment, on an ephemeral port, with no browser
/// and stdin closed.
pub(crate) fn spawn_refine(tarball: &Path, extra: &[&str], env: &[(&str, &str)]) -> Server {
    let mut child = Command::new(assert_cmd::cargo::cargo_bin("inspectah"))
        .args(["-y", "refine", "--port", "0", "--open", "false"])
        .args(extra)
        .arg(tarball)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn inspectah refine");
    let stderr = child.stderr.take();
    let (lines_tx, lines_rx) = channel();
    // From here a failed assertion kills and reaps the child.
    let server = Server {
        child,
        stderr: lines_rx,
    };

    let stderr = stderr.expect("piped stderr");
    // Keep draining stderr after the test stops listening, so the server
    // never blocks on a full pipe.
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = lines_tx.send(line);
        }
    });
    server
}

/// Open a connection holding a request hyper treats as in flight.
///
/// The request asks for `100 Continue` and never sends its body. The
/// interim response proves the server accepted the connection, parsed the
/// head and has a handler waiting on the body, so the connection is busy
/// before the test signals. Returns with no read timeout set.
fn stall_a_request(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to server");
    write!(
        stream,
        "POST /api/op HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\nContent-Length: 2\r\n\
         Expect: 100-continue\r\n\r\n"
    )
    .expect("send request head");
    stream
        .set_read_timeout(Some(CONTINUE_BOUND))
        .expect("set read timeout");
    let mut response = Vec::new();
    let mut byte = [0u8; 1];
    while !response.ends_with(b"\r\n\r\n") {
        stream
            .read_exact(&mut byte)
            .expect("server answers Expect: 100-continue");
        response.push(byte[0]);
    }
    assert!(
        response.starts_with(b"HTTP/1.1 100 "),
        "expected 100 Continue, got {:?}",
        String::from_utf8_lossy(&response)
    );
    stream.set_read_timeout(None).expect("clear read timeout");
    stream
}

/// Make a mutation hold the session lock until the process exits.
///
/// The tarball is replaced by a FIFO, so the autosave after the mutation
/// blocks hashing it while the handler holds the lock. Returns once that
/// read is known to be blocked: opening the FIFO's write end without
/// blocking fails until a reader has it open. Keep the returned write end
/// open, or the reader sees end of file and the stall ends.
fn hold_the_session_lock(port: u16, tarball: &Path) -> (TcpStream, File) {
    let fifo = tarball.with_extension("fifo");
    let status = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("run mkfifo");
    assert!(status.success(), "mkfifo failed: {status}");
    std::fs::rename(&fifo, tarball).expect("replace tarball with FIFO");

    let body = br#"{"kind":"Op","op":"SetInclude","target":{"item_id":{"kind":"Package","key":{"name":"httpd","arch":"x86_64"}},"include":false}}"#;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to server");
    write!(
        stream,
        "POST /api/op HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .expect("send request head");
    stream.write_all(body).expect("send request body");

    let deadline = Instant::now() + DIAGNOSTIC_BOUND;
    let writer = loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(tarball)
        {
            Ok(writer) => break writer,
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) && Instant::now() < deadline => {
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(e) => panic!("autosave never opened the tarball FIFO: {e}"),
        }
    };
    (stream, writer)
}

#[test]
fn first_ctrl_c_exits_after_a_bounded_drain() {
    let dir = tempfile::tempdir().unwrap();
    let (mut server, port, _) = start_server(dir.path(), &[]);
    let _stalled = stall_a_request(port);

    server.sigint();
    server.wait_for_line(SHUTTING_DOWN, DIAGNOSTIC_BOUND);
    // Without this, exit 0 would also pass if the stalled connection was
    // never accepted and the drain had nothing to wait for.
    server.wait_for_line(DRAIN_TIMED_OUT, FIRST_SIGINT_BOUND);
    let status = server
        .wait_exit(TEARDOWN_BOUND)
        .unwrap_or_else(|| panic!("server still running after the drain timed out"));
    assert!(status.success(), "drained shutdown should exit 0: {status}");
}

#[test]
fn second_ctrl_c_force_quits_with_130() {
    let dir = tempfile::tempdir().unwrap();
    let (mut server, port, _) = start_server(dir.path(), &[]);
    let _stalled = stall_a_request(port);

    server.sigint();
    server.wait_for_line(SHUTTING_DOWN, DIAGNOSTIC_BOUND);
    server.sigint();
    let status = server.wait_exit(SECOND_SIGINT_BOUND).unwrap_or_else(|| {
        panic!("server still running {SECOND_SIGINT_BOUND:?} after the second Ctrl-C")
    });
    assert_eq!(status.code(), Some(FORCE_QUIT_EXIT_CODE), "{status}");
}

#[test]
fn a_held_session_lock_does_not_block_exit() {
    let dir = tempfile::tempdir().unwrap();
    // The held lock blocks the only worker, so the first Ctrl-C is seen
    // only if the wait for it runs somewhere else.
    let (mut server, port, tarball) = start_server(dir.path(), &[ONE_WORKER]);
    let _held = hold_the_session_lock(port, &tarball);

    server.sigint();
    server.wait_for_line(SHUTTING_DOWN, DIAGNOSTIC_BOUND);
    server.wait_for_line(LOCK_NOT_CHECKED, LOCK_WAIT_BOUND);
    let status = server
        .wait_exit(TEARDOWN_BOUND)
        .unwrap_or_else(|| panic!("server still running after giving up on the lock"));
    assert!(status.success(), "bounded shutdown should exit 0: {status}");
}

#[test]
fn second_ctrl_c_during_teardown_force_quits_with_130() {
    let dir = tempfile::tempdir().unwrap();
    let (mut server, port, tarball) = start_server(dir.path(), &[]);
    let mut stalled = stall_a_request(port);
    let _held = hold_the_session_lock(port, &tarball);

    server.sigint();
    server.wait_for_line(SHUTTING_DOWN, DIAGNOSTIC_BOUND);
    server.wait_for_line(LOCK_NOT_CHECKED, LOCK_WAIT_BOUND);
    // The stalled connection's task outlives the drain and is dropped only
    // when runtime teardown starts, so end of file marks teardown. The
    // blocked autosave then holds teardown open for its full 2 s, and the
    // exit code tells force quit from teardown simply running out.
    stalled
        .set_read_timeout(Some(TEARDOWN_BOUND))
        .expect("set read timeout");
    let read = stalled.read(&mut [0u8; 1]);
    assert!(
        matches!(read, Ok(0)),
        "teardown should close the stalled connection: {read:?}"
    );
    server.sigint();
    let status = server.wait_exit(SECOND_SIGINT_BOUND).unwrap_or_else(|| {
        panic!("server still running {SECOND_SIGINT_BOUND:?} after Ctrl-C in teardown")
    });
    assert_eq!(status.code(), Some(FORCE_QUIT_EXIT_CODE), "{status}");
}
