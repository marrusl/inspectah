// The real executor is the one place collect may open files and run
// commands directly: every other module reaches the host through it, and
// inspectors only through the machine-state read gate around it
// (`crates/collect/clippy.toml`). Its own tests build it.
#![allow(clippy::disallowed_methods)]

use inspectah_core::traits::executor::{
    DEFAULT_COMMAND_TIMEOUT, ExecResult, Executor, FileKind, FileMagic, FileMetadata, FinalLink,
    HostRead, READ_FILE_SIZE_CAP, STDOUT_TRUNCATED_NOTE, read_capped, timed_out_result,
};
use std::io;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

/// Maximum bytes read from stdout before truncation (64 MB).
const STDOUT_SIZE_CAP: usize = 64 * 1024 * 1024;

/// Phase 1: live-host only. No --host-root flag — all commands and
/// file reads target /. Containerized/offline inspection is deferred.
///
/// The private field keeps it from being built by a struct literal, and
/// there is no `Default`: [`RealExecutor::new`] is the only constructor,
/// and `crates/collect/clippy.toml` refuses it in this crate, so no
/// collector builds an executor that skips the machine-state read gate.
/// `run_scan` builds the only production one and wraps it at once.
pub struct RealExecutor {
    _private: (),
}

impl RealExecutor {
    #[allow(clippy::new_without_default)] // no Default on purpose: see the type's doc
    pub fn new() -> Self {
        Self { _private: () }
    }
}

/// Resolve a command name to an absolute path by probing standard
/// system directories. Falls back to the bare command name for
/// macOS test environments or non-standard locations.
fn resolve_command(cmd: &str) -> std::path::PathBuf {
    // Skip resolution for commands that are already absolute paths
    if cmd.starts_with('/') {
        return std::path::PathBuf::from(cmd);
    }
    for prefix in &["/usr/bin", "/usr/sbin"] {
        let path = Path::new(prefix).join(cmd);
        if path.exists() {
            return path;
        }
    }
    // Fallback to bare command (needed for macOS test environment)
    std::path::PathBuf::from(cmd)
}

impl Executor for RealExecutor {
    /// Commands running past [`DEFAULT_COMMAND_TIMEOUT`] are killed and
    /// return exit_code=-1 with a descriptive stderr message.
    fn run(&self, cmd: &str, args: &[&str]) -> ExecResult {
        self.run_with_timeout(cmd, args, DEFAULT_COMMAND_TIMEOUT)
    }

    /// The child is the command itself (`env` execs its target in
    /// place), so the kill reaches it directly. A killed dnf leaves its
    /// pid lock files behind, and dnf 4 takes over a lock whose recorded
    /// process is gone: on RHEL 9.8 a `dnf group list` killed mid-refresh
    /// was followed at once by one that finished normally.
    fn run_with_timeout(&self, cmd: &str, args: &[&str], timeout: Duration) -> ExecResult {
        // Resolve command against /usr/bin, /usr/sbin before falling
        // back to bare name. This ensures deterministic resolution
        // regardless of the ambient PATH.
        let resolved = resolve_command(cmd);
        // Fixed argv via Command::new + args — never shell strings.
        // LC_ALL=C ensures deterministic, locale-independent output.
        let child = Command::new(&resolved)
            .args(args)
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();

        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                return ExecResult {
                    stderr: e.to_string(),
                    exit_code: 127,
                    ..Default::default()
                };
            }
        };

        // Take stdout/stderr handles BEFORE waiting so we can drain
        // them concurrently with the child process. If we wait first,
        // a command that fills the OS pipe buffer blocks on write,
        // never exits, and we get a false timeout.
        let stdout_handle = child.stdout.take();
        let stderr_handle = child.stderr.take();

        std::thread::scope(|s| {
            // Drain stdout in a scoped thread (bounded by STDOUT_SIZE_CAP).
            let stdout_thread = s.spawn(|| {
                let mut buf = Vec::new();
                if let Some(r) = stdout_handle {
                    let mut limited = io::Read::take(r, STDOUT_SIZE_CAP as u64 + 1);
                    let _ = io::Read::read_to_end(&mut limited, &mut buf);
                }
                buf
            });

            // Drain stderr in a scoped thread (unbounded — stderr is small).
            let stderr_thread = s.spawn(|| {
                let mut buf = Vec::new();
                if let Some(mut r) = stderr_handle {
                    let _ = io::Read::read_to_end(&mut r, &mut buf);
                }
                buf
            });

            // Wait for child with timeout on the main thread.
            match child.wait_timeout(timeout) {
                Ok(Some(status)) => {
                    let stdout_raw = stdout_thread.join().unwrap();
                    let stderr_raw = stderr_thread.join().unwrap();

                    let stdout = if stdout_raw.len() > STDOUT_SIZE_CAP {
                        let s =
                            String::from_utf8_lossy(&stdout_raw[..STDOUT_SIZE_CAP]).into_owned();
                        format!("{s}{STDOUT_TRUNCATED_NOTE}")
                    } else {
                        String::from_utf8_lossy(&stdout_raw).into_owned()
                    };

                    ExecResult {
                        stdout,
                        stderr: String::from_utf8_lossy(&stderr_raw).into_owned(),
                        exit_code: status.code().unwrap_or(-1),
                    }
                }
                Ok(None) => {
                    // Timeout — kill the child, then join drain threads.
                    let _ = child.kill();
                    let _ = child.wait(); // reap
                    // Join threads so they don't leak (scoped threads
                    // require all spawned threads to finish before the
                    // scope exits).
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    timed_out_result(timeout, cmd, args)
                }
                Err(e) => {
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    ExecResult {
                        stderr: format!("failed to wait on child process: {e}"),
                        exit_code: -1,
                        ..Default::default()
                    }
                }
            }
        })
    }

    fn run_passthrough_stderr(&self, cmd: &str, args: &[&str]) -> ExecResult {
        let resolved = resolve_command(cmd);
        let child = Command::new(&resolved)
            .args(args)
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn();

        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                return ExecResult {
                    stderr: e.to_string(),
                    exit_code: 127,
                    ..Default::default()
                };
            }
        };

        let stdout_handle = child.stdout.take();

        std::thread::scope(|s| {
            let stdout_thread = s.spawn(|| {
                let mut buf = Vec::new();
                if let Some(r) = stdout_handle {
                    let mut limited = io::Read::take(r, STDOUT_SIZE_CAP as u64 + 1);
                    let _ = io::Read::read_to_end(&mut limited, &mut buf);
                }
                buf
            });

            // No stderr thread — stderr is inherited by the child process.
            // Use a longer timeout for image pulls (10 minutes).
            let pull_timeout = Duration::from_secs(600);
            match child.wait_timeout(pull_timeout) {
                Ok(Some(status)) => {
                    let stdout_raw = stdout_thread.join().unwrap();

                    let stdout = if stdout_raw.len() > STDOUT_SIZE_CAP {
                        let s =
                            String::from_utf8_lossy(&stdout_raw[..STDOUT_SIZE_CAP]).into_owned();
                        format!("{s}{STDOUT_TRUNCATED_NOTE}")
                    } else {
                        String::from_utf8_lossy(&stdout_raw).into_owned()
                    };

                    ExecResult {
                        stdout,
                        stderr: String::new(),
                        exit_code: status.code().unwrap_or(-1),
                    }
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    ExecResult {
                        stderr: format!(
                            "command timed out after {}s: {} {}",
                            pull_timeout.as_secs(),
                            cmd,
                            args.join(" ")
                        ),
                        exit_code: -1,
                        ..Default::default()
                    }
                }
                Err(e) => {
                    let _ = stdout_thread.join();
                    ExecResult {
                        stderr: format!("failed to wait on child process: {e}"),
                        exit_code: -1,
                        ..Default::default()
                    }
                }
            }
        })
    }

    fn run_with_line_callback(
        &self,
        cmd: &str,
        args: &[&str],
        on_stderr_line: &mut dyn FnMut(&str),
    ) -> ExecResult {
        let resolved = resolve_command(cmd);
        let child = Command::new(&resolved)
            .args(args)
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();

        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                return ExecResult {
                    stderr: e.to_string(),
                    exit_code: 127,
                    ..Default::default()
                };
            }
        };

        let stdout_handle = child.stdout.take();
        let stderr_handle = child.stderr.take();

        // Architecture: main thread reads stderr line-by-line and calls
        // the callback (no Send required). A watchdog thread handles
        // the 600s timeout/kill.
        let pull_timeout = Duration::from_secs(600);

        std::thread::scope(|s| {
            // Drain stdout in a scoped thread.
            let stdout_thread = s.spawn(|| {
                let mut buf = Vec::new();
                if let Some(r) = stdout_handle {
                    let mut limited = io::Read::take(r, STDOUT_SIZE_CAP as u64 + 1);
                    let _ = io::Read::read_to_end(&mut limited, &mut buf);
                }
                buf
            });

            // Watchdog thread: waits for timeout, then kills the child.
            // Uses an Arc<AtomicBool> to coordinate with the main thread.
            let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let finished_clone = finished.clone();
            let child_id = child.id();
            let watchdog = s.spawn(move || {
                let start = std::time::Instant::now();
                while start.elapsed() < pull_timeout {
                    if finished_clone.load(std::sync::atomic::Ordering::Relaxed) {
                        return false; // main thread finished normally
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                // Timeout — kill via signal (child.kill() requires &mut,
                // so we use the raw PID kill).
                unsafe {
                    libc::kill(child_id as i32, libc::SIGKILL);
                }
                true // timed out
            });

            // Main thread: read stderr line-by-line, call callback live.
            let mut stderr_lines = Vec::new();
            if let Some(r) = stderr_handle {
                use std::io::BufRead;
                let reader = io::BufReader::new(r);
                for line in reader.lines() {
                    match line {
                        Ok(l) => {
                            on_stderr_line(&l);
                            stderr_lines.push(l);
                        }
                        Err(_) => break,
                    }
                }
            }

            // Signal watchdog that we're done reading stderr.
            finished.store(true, std::sync::atomic::Ordering::Relaxed);
            let timed_out = watchdog.join().unwrap();

            // Wait for child to exit and collect status.
            let status = child.wait();
            let stdout_raw = stdout_thread.join().unwrap();

            let stdout = if stdout_raw.len() > STDOUT_SIZE_CAP {
                let s = String::from_utf8_lossy(&stdout_raw[..STDOUT_SIZE_CAP]).into_owned();
                format!("{s}{STDOUT_TRUNCATED_NOTE}")
            } else {
                String::from_utf8_lossy(&stdout_raw).into_owned()
            };

            if timed_out {
                let mut full_stderr = stderr_lines.join("\n");
                if !full_stderr.is_empty() {
                    full_stderr.push('\n');
                }
                full_stderr.push_str(&format!(
                    "command timed out after {}s: {} {}",
                    pull_timeout.as_secs(),
                    cmd,
                    args.join(" ")
                ));
                ExecResult {
                    stdout,
                    stderr: full_stderr,
                    exit_code: -1,
                }
            } else {
                let exit_code = match status {
                    Ok(s) => s.code().unwrap_or(-1),
                    Err(_) => -1,
                };
                ExecResult {
                    stdout,
                    stderr: stderr_lines.join("\n"),
                    exit_code,
                }
            }
        })
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        let metadata = std::fs::metadata(path)?;
        if metadata.len() > READ_FILE_SIZE_CAP {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "file exceeds 1 MB size cap ({} bytes): {}",
                    metadata.len(),
                    path.display()
                ),
            ));
        }
        std::fs::read_to_string(path)
    }

    /// Through [`HostRead::open_regular`], so a FIFO or device at the
    /// path is never opened, waited on or read, and [`read_capped`], so a
    /// file over `max` is an error, never a truncated read.
    fn read_file_bytes(&self, path: &Path, max: usize) -> io::Result<Vec<u8>> {
        let (_, file) = self.open_regular(path, FinalLink::Follow)?;
        read_capped(file, max)
    }

    /// Through [`HostRead::open_regular`], so a FIFO or device at the
    /// path is never opened, waited on or read.
    fn file_magic(&self, path: &Path, links: FinalLink) -> io::Result<FileMagic> {
        let (_, mut file) = self.open_regular(path, links)?;
        FileMagic::read(&mut file)
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.exists()
    }

    /// Returns successfully-read entries. Individual entry errors (e.g.,
    /// permission denied on one file in a readable directory) are silently
    /// skipped — the caller gets a partial list.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<String>> {
        let entries = std::fs::read_dir(path)?;
        entries
            .filter_map(|e| e.ok())
            .map(|e| Ok(e.file_name().to_string_lossy().into_owned()))
            .collect()
    }

    fn read_dir_strict(&self, path: &Path) -> io::Result<Vec<String>> {
        std::fs::read_dir(path)?
            .map(|entry| entry.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect()
    }

    fn read_link(&self, path: &Path) -> io::Result<String> {
        let target = std::fs::read_link(path)?;
        Ok(target.to_string_lossy().into_owned())
    }

    fn file_kind(&self, path: &Path) -> io::Result<FileKind> {
        let file_type = std::fs::symlink_metadata(path)?.file_type();
        Ok(if file_type.is_symlink() {
            FileKind::Symlink
        } else if file_type.is_dir() {
            FileKind::Directory
        } else if file_type.is_file() {
            FileKind::Regular
        } else {
            FileKind::Special
        })
    }

    fn host_root(&self) -> &Path {
        Path::new("/")
    }

    fn resolve_final_target(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    fn file_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        Ok(file_metadata_of(&std::fs::metadata(path)?))
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        Ok(file_metadata_of(&std::fs::symlink_metadata(path)?))
    }
}

/// The fields of `stat` or `lstat` the executor reports.
fn file_metadata_of(meta: &std::fs::Metadata) -> FileMetadata {
    FileMetadata {
        mode: meta.mode(),
        size: meta.size(),
        dev: meta.dev(),
        ino: meta.ino(),
        nlink: meta.nlink(),
        uid: meta.uid(),
        gid: meta.gid(),
        mtime: meta.mtime(),
    }
}

impl HostRead for RealExecutor {
    fn read_head(&self, path: &Path, n: usize) -> io::Result<Vec<u8>> {
        let mut head = Vec::with_capacity(n);
        std::fs::File::open(path)?
            .take(n as u64)
            .read_to_end(&mut head)?;
        Ok(head)
    }

    /// Through [`open_pinned_regular`]: nothing but a regular file is
    /// ever opened for I/O, and off Linux nothing is.
    fn open_regular(
        &self,
        path: &Path,
        links: FinalLink,
    ) -> io::Result<(FileMetadata, Box<dyn io::Read + '_>)> {
        let (meta, file) = open_pinned_regular(path, links, open_for_read)?;
        Ok((meta, Box::new(file)))
    }

    fn read_dir_raw(&self, path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
        std::fs::read_dir(path)?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect()
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn io::Read + '_>> {
        let file = open_for_read(path)?;
        if !file.metadata()?.is_file() {
            return Err(inspectah_core::traits::executor::not_a_regular_file(path));
        }
        Ok(Box::new(file))
    }

    fn mount_id(&self, path: &Path) -> Option<u64> {
        mount_id_of(path)
    }
}

/// Open `path` for reading. `O_NONBLOCK` keeps a FIFO with no writer
/// from blocking the open and `O_NOCTTY` keeps a terminal from becoming
/// the scan's controlling one. Neither changes how a regular file reads.
fn open_for_read(path: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
}

/// The regular file `path` resolves to, links followed, open for reading
/// with the metadata of the read handle. Opening a device for I/O can
/// act on it: an open arms a watchdog and an auto-rewind tape rewinds on
/// close. So the target is first pinned with `O_PATH`, which runs no
/// driver open, and refused by the pinned handle's `fstat` unless it is
/// a regular file. Only then is that object, never the path, which
/// another file can take meanwhile, reopened through
/// `/proc/self/fd/<n>` by `open`, and the read handle must be the
/// pinned `(dev, ino)`. Without `/proc` nothing is opened; the caller
/// skips the file. Under [`FinalLink::Seen`] the pin adds `O_NOFOLLOW`,
/// which pins a final link itself, refused as not a regular file, and
/// the pinned `(dev, ino)` must be the one the caller's `lstat` saw, so
/// neither a link nor another file swapped in since is opened for I/O.
#[cfg(target_os = "linux")]
fn open_pinned_regular(
    path: &Path,
    links: FinalLink,
    open: impl FnOnce(&Path) -> io::Result<std::fs::File>,
) -> io::Result<(FileMetadata, std::fs::File)> {
    use inspectah_core::traits::executor::not_a_regular_file;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    // Works around std dropping `O_PATH` from `custom_flags` on musl, the
    // static release target: std masks custom flags with `!O_ACCMODE`,
    // and musl's `O_ACCMODE` includes `O_PATH`, so the open becomes a
    // plain read-only one (measured with Rust 1.100.0 on
    // aarch64-unknown-linux-musl; no upstream issue found). Hence
    // `open(2)` itself.
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let no_follow = match links {
        FinalLink::Follow => 0,
        FinalLink::Seen { .. } => libc::O_NOFOLLOW,
    };
    // SAFETY: `c_path` is a NUL-terminated path that outlives the call;
    // the flags take no mode argument.
    let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC | no_follow) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `open` just returned `fd`, valid and owned by nothing else.
    let pinned = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let meta = file_metadata_of(&pinned.metadata()?);
    if !meta.is_regular() {
        return Err(not_a_regular_file(path));
    }
    links.check(path, &meta)?;
    let file = open(Path::new(&format!("/proc/self/fd/{}", pinned.as_raw_fd()))).map_err(
        |err| match err.kind() {
            io::ErrorKind::NotFound => io::Error::other(format!(
                "/proc/self/fd is unavailable, not opened: {}",
                path.display()
            )),
            _ => err,
        },
    )?;
    let read = file_metadata_of(&file.metadata()?);
    if (read.dev, read.ino) != (meta.dev, meta.ino) {
        return Err(io::Error::other(format!(
            "opened another file than the one pinned: {}",
            path.display()
        )));
    }
    Ok((read, file))
}

/// No `O_PATH` off Linux to pin a file with before opening it, so
/// nothing is opened and the caller skips the file. inspectah scans only
/// Linux hosts.
#[cfg(not(target_os = "linux"))]
fn open_pinned_regular(
    path: &Path,
    _links: FinalLink,
    _open: impl FnOnce(&Path) -> io::Result<std::fs::File>,
) -> io::Result<(FileMetadata, std::fs::File)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("no O_PATH pin off Linux, not opened: {}", path.display()),
    ))
}

/// The mount id the kernel reports for `path`: the `mnt_id` line of
/// `/proc/self/fdinfo` for an `O_PATH` handle to it, which opens nothing
/// for reading and needs no read permission. The kernel has written that
/// line since Linux 3.15, so every supported RHEL has it, and reading it
/// needs no libc wrapper: `statx` with `STATX_MNT_ID`, the other source,
/// needs Linux 5.8 and has no binding in the libc crate for the static
/// musl build.
#[cfg(target_os = "linux")]
fn mount_id_of(path: &Path) -> Option<u64> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path)
        .ok()?;
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", handle.as_raw_fd())).ok()?;
    info.lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))
        .and_then(|id| id.trim().parse().ok())
}

/// No mount ids off Linux.
#[cfg(not(target_os = "linux"))]
fn mount_id_of(_path: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::traits::executor::Executor;

    /// A directory and its parent on one mount share a mount id; `/proc`
    /// is a mount of its own; a path that does not exist has none.
    #[cfg(target_os = "linux")]
    #[test]
    fn mount_ids_come_from_the_kernel() {
        let exec = RealExecutor::new();
        let tmp = tempfile::tempdir().expect("a temp directory");
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        let dir = exec.mount_id(tmp.path()).expect("a mount id");
        assert_eq!(exec.mount_id(&tmp.path().join("sub")), Some(dir));
        let proc = exec.mount_id(Path::new("/proc")).expect("a mount id");
        assert_ne!(exec.mount_id(Path::new("/")), Some(proc));
        assert_eq!(exec.mount_id(&tmp.path().join("missing")), None);
    }

    /// `file_magic` names an ELF file and an `ar` archive by their magic
    /// numbers, and anything else, an eight-byte DER key included, as
    /// `Other`. A FIFO with no writer and a device are refused unopened:
    /// the call returns instead of blocking on the FIFO.
    #[cfg(target_os = "linux")]
    #[test]
    fn file_magic_reads_only_a_regular_file_and_never_waits() {
        let exec = RealExecutor::new();
        let tmp = tempfile::tempdir().expect("a temp directory");
        let cases: [(&str, &[u8], FileMagic); 6] = [
            ("tool", b"\x7fELF\x02\x01\x01\x00rest", FileMagic::Elf),
            ("run.sh", b"#!/bin/sh\n", FileMagic::Shebang),
            (
                "libvendor.a",
                b"!<arch>\n/               ",
                FileMagic::ArArchive,
            ),
            (
                "ec.der",
                &[0x30, 0x06, 0x02, 0x01, 0x01, 0x04, 0x01, 0x01],
                FileMagic::Other,
            ),
            ("short", b"\x7fE", FileMagic::Other),
            ("empty", b"", FileMagic::Other),
        ];
        for (name, bytes, magic) in cases {
            std::fs::write(tmp.path().join(name), bytes).unwrap();
            assert_eq!(
                exec.file_magic(&tmp.path().join(name), FinalLink::Follow)
                    .unwrap(),
                magic,
                "{name}"
            );
        }

        let fifo = tmp.path().join("fifo");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `c_path` is a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        for special in [fifo.as_path(), Path::new("/dev/null")] {
            let err = exec
                .file_magic(special, FinalLink::Follow)
                .expect_err("not a regular file");
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidInput,
                "{}",
                special.display()
            );
        }
    }

    /// The payload check's open waits on no FIFO and refuses it, also when
    /// it took the path after the check's `stat`.
    #[test]
    fn open_read_opens_only_a_regular_file_and_never_waits() {
        let tmp = tempfile::tempdir().expect("a temp directory");
        let file = tmp.path().join("tool");
        std::fs::write(&file, b"content").unwrap();
        let fifo = tmp.path().join("fifo");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `c_path` is a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let exec = RealExecutor::new();
        for special in [fifo.as_path(), Path::new("/dev/null"), tmp.path()] {
            let err = exec.open_read(special).err().expect("not a regular file");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
        }
        let mut content = String::new();
        let mut opened = exec.open_read(&file).expect("a regular file");
        opened.read_to_string(&mut content).unwrap();
        assert_eq!(content, "content");
    }

    /// What is at the path is pinned with `O_PATH` and only a regular
    /// file is ever opened for I/O, and then through its pinned handle:
    /// a device, a link to one, a FIFO and a directory never reach the
    /// opener, so a watchdog is never armed and a tape never rewound. A
    /// regular file, directly or through a link, is opened once through
    /// `/proc/self/fd`. An open that yields another file than the pinned
    /// one, or no file because `/proc` is missing, is refused.
    #[cfg(target_os = "linux")]
    #[test]
    fn open_regular_opens_only_a_pinned_regular_file_for_io() {
        use std::cell::RefCell;
        let tmp = tempfile::tempdir().expect("a temp directory");
        let file = tmp.path().join("tool");
        let other = tmp.path().join("other");
        std::fs::write(&file, b"content").unwrap();
        std::fs::write(&other, b"different").unwrap();
        let fifo = tmp.path().join("fifo");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `c_path` is a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let to_device = tmp.path().join("to-device");
        std::os::unix::fs::symlink("/dev/null", &to_device).unwrap();
        let to_file = tmp.path().join("to-file");
        std::os::unix::fs::symlink(&file, &to_file).unwrap();

        for special in [
            Path::new("/dev/null"),
            to_device.as_path(),
            fifo.as_path(),
            tmp.path(),
        ] {
            let opened = RefCell::new(Vec::new());
            let err = open_pinned_regular(special, FinalLink::Follow, |p: &Path| {
                opened.borrow_mut().push(p.to_path_buf());
                open_for_read(p)
            })
            .expect_err("not a regular file");
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidInput,
                "{}",
                special.display()
            );
            assert!(opened.borrow().is_empty(), "{}", special.display());
        }

        for regular in [file.as_path(), to_file.as_path()] {
            let opened = RefCell::new(Vec::new());
            let (meta, mut handle) = open_pinned_regular(regular, FinalLink::Follow, |p: &Path| {
                opened.borrow_mut().push(p.to_path_buf());
                open_for_read(p)
            })
            .expect("a regular file");
            let opened = opened.into_inner();
            assert_eq!(opened.len(), 1, "{}", regular.display());
            assert!(
                opened[0].starts_with("/proc/self/fd"),
                "{}",
                opened[0].display()
            );
            let want = std::fs::metadata(&file).unwrap();
            assert_eq!((meta.dev, meta.ino), (want.dev(), want.ino()));
            let mut content = String::new();
            handle.read_to_string(&mut content).unwrap();
            assert_eq!(content, "content");
        }

        let swapped =
            open_pinned_regular(&file, FinalLink::Follow, |_: &Path| open_for_read(&other))
                .expect_err("another file than the pinned one");
        assert_eq!(swapped.kind(), io::ErrorKind::Other);
        let no_proc = open_pinned_regular(&file, FinalLink::Follow, |_: &Path| {
            Err(io::Error::from(io::ErrorKind::NotFound))
        })
        .expect_err("no /proc/self/fd");
        assert_eq!(no_proc.kind(), io::ErrorKind::Other);
    }

    /// Under [`FinalLink::Seen`] the pin does not follow a final link:
    /// it pins the link itself, refused as not a regular file, so a link
    /// to a regular file elsewhere, which [`FinalLink::Follow`] opens, is
    /// never opened for I/O. A regular file is opened only when it is
    /// the one `lstat` saw; another file at the path is refused unopened.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_seen_open_follows_no_link_and_opens_only_the_file_lstat_saw() {
        use std::cell::RefCell;
        let tmp = tempfile::tempdir().expect("a temp directory");
        let file = tmp.path().join("tool");
        let other = tmp.path().join("other");
        std::fs::write(&file, b"content").unwrap();
        std::fs::write(&other, b"different").unwrap();
        let to_file = tmp.path().join("to-file");
        std::os::unix::fs::symlink(&other, &to_file).unwrap();
        let seen =
            |p: &Path| FinalLink::seen(&file_metadata_of(&std::fs::symlink_metadata(p).unwrap()));

        let opened = RefCell::new(Vec::new());
        let opener = |p: &Path| {
            opened.borrow_mut().push(p.to_path_buf());
            open_for_read(p)
        };
        let err = open_pinned_regular(&to_file, seen(&to_file), opener)
            .expect_err("a link, not followed");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = open_pinned_regular(&file, seen(&other), opener)
            .expect_err("another file than the one lstat saw");
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert!(opened.borrow().is_empty(), "{:?}", opened.borrow());

        let (meta, mut handle) =
            open_pinned_regular(&file, seen(&file), opener).expect("the file lstat saw");
        assert_eq!(opened.borrow().len(), 1);
        let want = std::fs::metadata(&file).unwrap();
        assert_eq!((meta.dev, meta.ino), (want.dev(), want.ino()));
        let mut content = String::new();
        handle.read_to_string(&mut content).unwrap();
        assert_eq!(content, "content");
        assert!(open_pinned_regular(&to_file, FinalLink::Follow, open_for_read).is_ok());
    }

    /// Off Linux there is no `O_PATH` to pin a file with, so nothing is
    /// opened for I/O: even a regular file is skipped.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn open_regular_opens_nothing_off_linux() {
        let tmp = tempfile::tempdir().expect("a temp directory");
        let file = tmp.path().join("tool");
        std::fs::write(&file, b"\x7fELF").unwrap();
        for path in [file.as_path(), Path::new("/dev/null")] {
            let mut opened = 0;
            let err = open_pinned_regular(path, FinalLink::Follow, |p: &Path| {
                opened += 1;
                open_for_read(p)
            })
            .expect_err("skipped");
            assert_eq!(err.kind(), io::ErrorKind::Unsupported, "{}", path.display());
            assert_eq!(opened, 0, "{}", path.display());
        }
        let err = RealExecutor::new()
            .file_magic(&file, FinalLink::Follow)
            .expect_err("skipped");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    }

    /// `symlink_metadata` reports a link as itself and `file_metadata`
    /// the file it points at; both carry the owner ids, here the
    /// process's own.
    #[test]
    fn symlink_metadata_reads_the_link_and_file_metadata_its_target() {
        let exec = RealExecutor::new();
        let tmp = tempfile::tempdir().expect("a temp directory");
        // SAFETY: geteuid() and getegid() are plain syscalls with no
        // preconditions or invariants.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        // A new file takes its directory's group on macOS and under a
        // setgid directory on Linux, so the directory gets the process's
        // own group first.
        std::os::unix::fs::chown(tmp.path(), None, Some(gid))
            .expect("the temp directory takes the process's effective gid");
        let target = tmp.path().join("target.conf");
        let link = tmp.path().join("link.conf");
        std::fs::write(&target, "content").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let lstat = exec.symlink_metadata(&link).unwrap();
        assert!(lstat.is_symlink());
        assert!(!lstat.is_regular());
        let stat = exec.file_metadata(&link).unwrap();
        assert!(stat.is_regular());
        assert_eq!(stat.size, "content".len() as u64);
        for meta in [lstat, stat] {
            assert_eq!((meta.uid, meta.gid), (uid, gid));
        }
    }

    #[test]
    fn test_real_executor_host_root() {
        let exec = RealExecutor::new();
        assert_eq!(exec.host_root(), std::path::Path::new("/"));
    }

    #[test]
    fn test_real_executor_file_exists() {
        let exec = RealExecutor::new();
        // /etc/os-release exists on all Linux and macOS
        assert!(exec.file_exists(std::path::Path::new("/etc")));
    }

    #[test]
    fn test_real_executor_read_dir_returns_entries() {
        let exec = RealExecutor::new();
        let entries = exec.read_dir(std::path::Path::new("/tmp")).unwrap();
        // /tmp always exists — the point is it doesn't error
        let _ = entries; // may be empty, that's fine
    }

    #[test]
    fn test_real_executor_read_dir_nonexistent_errors() {
        let exec = RealExecutor::new();
        let result = exec.read_dir(std::path::Path::new("/nonexistent_dir_abc123"));
        assert!(result.is_err());
    }

    #[test]
    fn test_real_executor_read_dir_strict() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.conf"), "").unwrap();
        let exec = RealExecutor::new();
        assert_eq!(exec.read_dir_strict(dir.path()).unwrap(), ["a.conf"]);
        let missing = exec
            .read_dir_strict(&dir.path().join("missing"))
            .unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn test_real_executor_run_echo() {
        let exec = RealExecutor::new();
        let result = exec.run("echo", &["hello"]);
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.trim() == "hello");
    }

    #[test]
    fn test_real_executor_run_nonexistent_command() {
        let exec = RealExecutor::new();
        let result = exec.run("nonexistent_command_xyz789", &[]);
        assert_ne!(result.exit_code, 0);
    }

    /// A command that produces more output than a single pipe buffer
    /// (typically 64 KB on macOS/Linux) must complete without timeout.
    /// Before the streamed-drain fix, the child would block on write,
    /// never exit, and RealExecutor would report a false timeout.
    #[test]
    fn test_large_stdout_completes_without_timeout() {
        let exec = RealExecutor::new();
        // Generate 128 KB of output — well above the pipe buffer size.
        let result = exec.run("dd", &["if=/dev/zero", "bs=1024", "count=128"]);
        assert_eq!(
            result.exit_code, 0,
            "large-output command must complete successfully, stderr: {}",
            result.stderr
        );
        assert!(
            result.stdout.len() >= 128 * 1024,
            "stdout must contain at least 128 KB, got {} bytes",
            result.stdout.len()
        );
    }

    #[test]
    fn test_real_executor_read_link() {
        use std::fs;
        let dir = std::env::temp_dir().join("inspectah_test_link");
        let target = dir.join("target.txt");
        let link = dir.join("link.txt");
        let _ = fs::create_dir_all(&dir);
        let _ = fs::write(&target, "content");
        let _ = std::os::unix::fs::symlink(&target, &link);

        let exec = RealExecutor::new();
        if link.exists() {
            let result = exec.read_link(&link).unwrap();
            assert!(result.contains("target.txt"));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    /// `file_kind` reads each kind with `lstat` and opens nothing: a
    /// socket and a device are `Special`, and a link is a `Symlink`
    /// whatever it points at.
    #[test]
    fn test_real_executor_file_kind() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("file");
        std::fs::write(&file, "content").expect("write file");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).expect("make link");
        let socket = dir.path().join("socket");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind socket");

        let exec = RealExecutor::new();
        for (path, kind) in [
            (file.as_path(), FileKind::Regular),
            (dir.path(), FileKind::Directory),
            (link.as_path(), FileKind::Symlink),
            (socket.as_path(), FileKind::Special),
            (Path::new("/dev/null"), FileKind::Special),
        ] {
            assert_eq!(exec.file_kind(path).unwrap(), kind, "{}", path.display());
        }
        assert_eq!(
            exec.file_kind(&dir.path().join("missing"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }
}
