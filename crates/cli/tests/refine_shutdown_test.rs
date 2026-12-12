//! Ctrl-C must stop the refine server even while a request is stalled.
//!
//! Each test runs the real binary, opens a connection that sends half a
//! request head and then goes quiet, and sends SIGINT. hyper counts that
//! connection as busy, so a graceful shutdown with no bound never ends.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Exit code the second Ctrl-C promises: 128 + SIGINT.
const FORCE_QUIT_EXIT_CODE: i32 = 130;
/// Upper bound for the server to load the fixture and print its address.
const STARTUP_BOUND: Duration = Duration::from_secs(30);
/// Upper bound for the server to report a signal it has received.
const DIAGNOSTIC_BOUND: Duration = Duration::from_secs(5);
/// Upper bound for the first Ctrl-C: the server's 5 s drain plus slack.
const FIRST_SIGINT_BOUND: Duration = Duration::from_secs(9);
/// Upper bound for the second Ctrl-C, which must not wait for the drain.
const SECOND_SIGINT_BOUND: Duration = Duration::from_secs(2);
/// Pause after sending a partial head so hyper accepts the connection and
/// reads it. The drain-timeout assertion catches a run where it did not.
const HEAD_READ_PAUSE: Duration = Duration::from_millis(300);
/// Upper bound for exit after the drain times out.
const TEARDOWN_BOUND: Duration = Duration::from_secs(5);
/// Polling interval while waiting for the process to exit.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Printed when the first Ctrl-C starts the drain.
const SHUTTING_DOWN: &str = "Shutting down";
/// Printed when the drain times out with a connection still open.
const DRAIN_TIMED_OUT: &str = "Connections still open after";

/// The server under test: killed and reaped on drop if a test fails
/// before it exits, with its stderr lines arriving on a channel.
struct Server {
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
        let deadline = Instant::now() + bound;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.stderr.recv_timeout(left) {
                Ok(line) if line.contains(needle) => return line,
                Ok(_) => {}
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

/// Start `inspectah refine` on a copy of the e2e fixture and return the
/// server and its port, read from the startup banner.
fn start_server(dir: &Path) -> (Server, u16) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/e2e-fixture.tar.gz");
    let tarball = dir.join("scan.tar.gz");
    std::fs::copy(&fixture, &tarball).expect("copy fixture tarball");

    let mut child = Command::new(assert_cmd::cargo::cargo_bin("inspectah"))
        .args(["-y", "refine", "--port", "0", "--open", "false", "--fresh"])
        .arg(&tarball)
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

    let banner = server.wait_for_line("http://127.0.0.1:", STARTUP_BOUND);
    let port = banner
        .split("http://127.0.0.1:")
        .nth(1)
        .and_then(|rest| rest.trim().parse::<u16>().ok())
        .unwrap_or_else(|| panic!("no port in banner {banner:?}"));
    (server, port)
}

/// Open a connection holding a request hyper treats as in flight.
fn stall_a_request(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to server");
    stream
        .write_all(b"GET /api/view HTTP/1.1\r\nHost: localhost\r\n")
        .expect("send partial request head");
    std::thread::sleep(HEAD_READ_PAUSE);
    stream
}

#[test]
fn first_ctrl_c_exits_after_a_bounded_drain() {
    let dir = tempfile::tempdir().unwrap();
    let (mut server, port) = start_server(dir.path());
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
    let (mut server, port) = start_server(dir.path());
    let _stalled = stall_a_request(port);

    server.sigint();
    server.wait_for_line(SHUTTING_DOWN, DIAGNOSTIC_BOUND);
    server.sigint();
    let status = server.wait_exit(SECOND_SIGINT_BOUND).unwrap_or_else(|| {
        panic!("server still running {SECOND_SIGINT_BOUND:?} after the second Ctrl-C")
    });
    assert_eq!(status.code(), Some(FORCE_QUIT_EXIT_CODE), "{status}");
}
