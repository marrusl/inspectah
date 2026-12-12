//! Ctrl-C must stop the refine server even while a request is stalled.
//!
//! Each test runs the real binary, opens a connection that sends half a
//! request head and then goes quiet, and sends SIGINT. hyper counts that
//! connection as busy, so a graceful shutdown with no bound never ends.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Exit code the second Ctrl-C promises: 128 + SIGINT.
const FORCE_QUIT_EXIT_CODE: i32 = 130;
/// Upper bound for the first Ctrl-C: the server's 5 s drain plus slack.
const FIRST_SIGINT_BOUND: Duration = Duration::from_secs(9);
/// Upper bound for the second Ctrl-C, which must not wait for the drain.
const SECOND_SIGINT_BOUND: Duration = Duration::from_secs(2);
/// Pause after the first Ctrl-C so the server is inside its drain.
const DRAIN_ENTRY_PAUSE: Duration = Duration::from_millis(300);
/// Polling interval while waiting for the process to exit.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Kills the server if a test fails before it exits on its own.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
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

    let stderr = child.stderr.take().expect("piped stderr");
    let mut lines = BufReader::new(stderr).lines();
    let port = loop {
        let line = lines
            .next()
            .expect("server exited before printing its address")
            .expect("read server stderr");
        if let Some(rest) = line.split("http://127.0.0.1:").nth(1) {
            break rest.trim().parse::<u16>().expect("port in banner");
        }
    };
    // Keep draining stderr so the server never blocks on a full pipe.
    std::thread::spawn(move || lines.for_each(drop));
    (Server(child), port)
}

/// Open a connection holding a request hyper treats as in flight.
fn stall_a_request(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to server");
    stream
        .write_all(b"GET /api/view HTTP/1.1\r\nHost: localhost\r\n")
        .expect("send partial request head");
    // Give hyper time to accept the connection and start reading the head.
    std::thread::sleep(DRAIN_ENTRY_PAUSE);
    stream
}

fn sigint(server: &Server) {
    let pid = libc::pid_t::try_from(server.0.id()).expect("pid fits pid_t");
    // SAFETY: kill(2) with a pid we spawned and still own (not yet reaped).
    let rc = unsafe { libc::kill(pid, libc::SIGINT) };
    assert_eq!(rc, 0, "kill -INT failed");
}

/// Wait up to `bound` for the server to exit.
fn wait_exit(server: &mut Server, bound: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + bound;
    while Instant::now() < deadline {
        if let Some(status) = server.0.try_wait().expect("poll server") {
            return Some(status);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    None
}

#[test]
fn first_ctrl_c_exits_after_a_bounded_drain() {
    let dir = tempfile::tempdir().unwrap();
    let (mut server, port) = start_server(dir.path());
    let _stalled = stall_a_request(port);

    sigint(&server);
    let status = wait_exit(&mut server, FIRST_SIGINT_BOUND)
        .unwrap_or_else(|| panic!("server still running {FIRST_SIGINT_BOUND:?} after Ctrl-C"));
    assert!(status.success(), "drained shutdown should exit 0: {status}");
}

#[test]
fn second_ctrl_c_force_quits_with_130() {
    let dir = tempfile::tempdir().unwrap();
    let (mut server, port) = start_server(dir.path());
    let _stalled = stall_a_request(port);

    sigint(&server);
    std::thread::sleep(DRAIN_ENTRY_PAUSE);
    assert!(
        server.0.try_wait().unwrap().is_none(),
        "server should still be draining the stalled request"
    );
    sigint(&server);
    let status = wait_exit(&mut server, SECOND_SIGINT_BOUND).unwrap_or_else(|| {
        panic!("server still running {SECOND_SIGINT_BOUND:?} after the second Ctrl-C")
    });
    assert_eq!(status.code(), Some(FORCE_QUIT_EXIT_CODE), "{status}");
}
