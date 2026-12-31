use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long [`Executor::run`] lets a command run before it kills it.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// The largest file, in bytes, the real executor's
/// [`read_file`](Executor::read_file) reads: a larger one is an error
/// from its metadata, before a byte is read (1 MiB).
pub const READ_FILE_SIZE_CAP: u64 = 1024 * 1024;

/// How the stderr of a command an executor killed for running past its
/// budget begins: `command timed out after <N>s: <command line>`. Every
/// executor writes it through [`timed_out_result`], and
/// [`ExecResult::timed_out`] reads it, so the two cannot drift.
const TIMED_OUT_PREFIX: &str = "command timed out after ";

/// What the real executor appends to a command's stdout when it stops
/// reading it at its size cap (64 MiB), so [`ExecResult::truncated`] can
/// tell an answer cut short from a whole one.
pub const STDOUT_TRUNCATED_NOTE: &str = "\n[output truncated at 64 MB]";

#[derive(Debug, Clone, Default)]
pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

impl ExecResult {
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }

    /// Whether the executor killed the command for running past its
    /// budget, as opposed to the command exiting non-zero on its own.
    pub fn timed_out(&self) -> bool {
        self.exit_code == TIMED_OUT_EXIT_CODE && self.stderr.starts_with(TIMED_OUT_PREFIX)
    }

    /// Whether the executor stopped reading stdout at its size cap, so
    /// `stdout` holds only the start of what the command printed
    /// ([`STDOUT_TRUNCATED_NOTE`]).
    pub fn truncated(&self) -> bool {
        self.stdout.ends_with(STDOUT_TRUNCATED_NOTE)
    }
}

/// The exit code an executor reports for a command it killed or could
/// not wait on.
pub const TIMED_OUT_EXIT_CODE: i32 = -1;

/// The result an executor returns for a command it killed after
/// `timeout`: no output, [`TIMED_OUT_EXIT_CODE`], and a stderr naming the
/// budget and the command line.
pub fn timed_out_result(timeout: Duration, cmd: &str, args: &[&str]) -> ExecResult {
    let line = if args.is_empty() {
        cmd.to_string()
    } else {
        format!("{cmd} {}", args.join(" "))
    };
    ExecResult {
        stderr: format!("{TIMED_OUT_PREFIX}{}s: {line}", timeout.as_secs()),
        exit_code: TIMED_OUT_EXIT_CODE,
        ..Default::default()
    }
}

/// What a path is, read without following a final symlink and without
/// opening it ([`Executor::file_kind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// A regular file: the only kind whose content a collector reads.
    Regular,
    Directory,
    Symlink,
    /// A FIFO, socket, or block or character device. Opening a FIFO with
    /// no writer blocks, so a collector never opens one of these.
    Special,
}

/// What `stat` says of the file a path resolves to
/// ([`Executor::file_metadata`]), or `lstat` of the path itself
/// ([`Executor::symlink_metadata`]), read without opening it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileMetadata {
    /// `st_mode`: the file type bits and the permission bits.
    pub mode: u32,
    pub size: u64,
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
    /// `st_uid`: the owner's numeric user id.
    pub uid: u32,
    /// `st_gid`: the owner's numeric group id.
    pub gid: u32,
    /// `st_mtime`: when the content last changed, in whole seconds since
    /// the epoch.
    pub mtime: i64,
}

/// The file type bits of `st_mode`.
const S_IFMT: u32 = 0o170_000;
/// The file type of a regular file in `st_mode`.
const S_IFREG: u32 = 0o100_000;
/// The file type of a directory in `st_mode`.
const S_IFDIR: u32 = 0o040_000;
/// The file type of a symbolic link in `st_mode`.
const S_IFLNK: u32 = 0o120_000;
/// The permission bits of `st_mode`, setuid, setgid and sticky included.
const PERMISSION_BITS: u32 = 0o7777;

impl FileMetadata {
    /// Whether the path resolves to a regular file.
    pub fn is_regular(&self) -> bool {
        self.mode & S_IFMT == S_IFREG
    }

    /// Whether the path resolves to a directory.
    pub fn is_directory(&self) -> bool {
        self.mode & S_IFMT == S_IFDIR
    }

    /// Whether the path is a symbolic link, which only
    /// [`Executor::symlink_metadata`] reports.
    pub fn is_symlink(&self) -> bool {
        self.mode & S_IFMT == S_IFLNK
    }

    /// The permission bits alone, as `chmod` takes them.
    pub fn permissions(&self) -> u32 {
        self.mode & PERMISSION_BITS
    }
}

/// What a regular file's first bytes say it is: the whole answer
/// [`Executor::file_magic`] gives. No byte of the file reaches the
/// caller, because any prefix long enough to hold a magic number can
/// hold a whole credential (an eight-byte DER EC key, for one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileMagic {
    /// The ELF magic number, `\x7fELF`.
    Elf,
    /// The `ar` archive magic, `!<arch>\n`: a static library, whose
    /// members are usually ELF objects.
    ArArchive,
    /// The interpreter line's `#!`: a script the kernel runs through the
    /// interpreter it names.
    Shebang,
    /// Anything else, a file shorter than every magic number included.
    Other,
}

impl FileMagic {
    const ELF: &[u8] = b"\x7fELF";
    const AR: &[u8] = b"!<arch>\n";
    const SHEBANG: &[u8] = b"#!";
    /// The most bytes a classification reads: the longer magic number.
    const HEAD_LEN: u64 = 8;

    /// Reads at most eight bytes from the start of `file` and says what
    /// they are. For an executor's [`Executor::file_magic`], which keeps
    /// the bytes to itself.
    pub fn read(file: &mut dyn io::Read) -> io::Result<Self> {
        let mut head = Vec::new();
        io::Read::read_to_end(&mut io::Read::take(file, Self::HEAD_LEN), &mut head)?;
        Ok(if head.starts_with(Self::ELF) {
            Self::Elf
        } else if head.starts_with(Self::AR) {
            Self::ArArchive
        } else if head.starts_with(Self::SHEBANG) {
            Self::Shebang
        } else {
            Self::Other
        })
    }
}

/// Which file [`Executor::file_magic`] and [`HostRead::open_regular`]
/// open when the path's final component is, or has become, a symbolic
/// link. Every caller names one, so no wrapping executor can drop the
/// choice on its way to the open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalLink {
    /// Follow it to the regular file it names, wherever that is: the
    /// ELF walk reaches a program through a link to it.
    Follow,
    /// Never follow it, and open only the file an earlier `lstat` of the
    /// path saw, by that `lstat`'s `(dev, ino)`. A link at the path at
    /// open time, or another file, is refused unread, so a caller that
    /// typed the path from its `lstat` reads that file and nothing a
    /// swap put in its place, outside the tree it walks included.
    Seen {
        /// `st_dev` from the caller's `lstat`.
        dev: u64,
        /// `st_ino` from the caller's `lstat`.
        ino: u64,
    },
}

impl FinalLink {
    /// [`FinalLink::Seen`] for the file `lstat` reported
    /// ([`Executor::symlink_metadata`]).
    pub fn seen(lstat: &FileMetadata) -> Self {
        Self::Seen {
            dev: lstat.dev,
            ino: lstat.ino,
        }
    }

    /// Refuses a handle under [`FinalLink::Seen`] whose `fstat` is not
    /// the file the caller's `lstat` saw; [`FinalLink::Follow`] accepts
    /// any. For an open that has not been read from yet.
    pub fn check(self, path: &Path, opened: &FileMetadata) -> io::Result<()> {
        match self {
            Self::Seen { dev, ino } if (opened.dev, opened.ino) != (dev, ino) => {
                Err(io::Error::other(format!(
                    "another file than the one lstat saw: {}",
                    path.display()
                )))
            }
            _ => Ok(()),
        }
    }
}

/// All of `reader`, or a [`io::ErrorKind::FileTooLarge`] error when it
/// yields more than `max` bytes. Reads at most `max + 1`, so a long
/// stream costs bounded memory. The error names no path.
pub fn read_capped(reader: impl io::Read, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    io::Read::read_to_end(
        &mut io::Read::take(reader, (max as u64).saturating_add(1)),
        &mut bytes,
    )?;
    if bytes.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("more than {max} bytes"),
        ));
    }
    Ok(bytes)
}

/// The error for a path whose open handle is not a regular file
/// ([`HostRead::open_regular`]).
pub fn not_a_regular_file(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("not a regular file: {}", path.display()),
    )
}

pub trait Executor: Send + Sync {
    /// Run a command, killing it after [`DEFAULT_COMMAND_TIMEOUT`].
    fn run(&self, cmd: &str, args: &[&str]) -> ExecResult;

    /// Run a command as [`Executor::run`] does, killing it after `timeout`
    /// instead of the default. For a command known to take longer than
    /// the default on some hosts, such as `dnf makecache` building a cold
    /// metadata cache. Required, so a wrapping executor cannot forget to
    /// pass the budget through.
    fn run_with_timeout(&self, cmd: &str, args: &[&str], timeout: Duration) -> ExecResult;

    /// Run a command with stderr passed through to the terminal in real-time.
    ///
    /// Used for long-running commands (e.g., `podman pull`) where the user
    /// should see live progress output. Stdout is still captured normally.
    /// Default implementation falls back to `run()`.
    fn run_passthrough_stderr(&self, cmd: &str, args: &[&str]) -> ExecResult {
        self.run(cmd, args)
    }

    /// Run a command, calling `on_stderr_line` for each line of stderr output.
    ///
    /// Used for long-running commands (e.g., `podman pull`) where the caller
    /// wants streaming stderr access for progress display. Full stderr is
    /// still captured in `ExecResult.stderr`. Uses the same 600s timeout
    /// as `run_passthrough_stderr`.
    ///
    /// # Contract
    ///
    /// - Callback is called per-line **live** as stderr is produced, not
    ///   accumulated and replayed after completion.
    /// - Callback runs on the main thread. No `Send` required.
    /// - Full stderr transcript is always available in `ExecResult.stderr`
    ///   for error diagnostics regardless of callback behavior.
    fn run_with_line_callback(
        &self,
        cmd: &str,
        args: &[&str],
        on_stderr_line: &mut dyn FnMut(&str),
    ) -> ExecResult;

    fn read_file(&self, path: &Path) -> io::Result<String>;

    /// The bytes of the regular file `path` resolves to, which need not
    /// be UTF-8, or an error when it holds more than `max` bytes
    /// ([`read_capped`]): never a truncated read. Only a regular file is
    /// opened for reading, never waited on ([`HostRead::open_regular`]).
    /// Through the machine-state gate it is screened as
    /// [`read_file`](Executor::read_file) is, and the open file's inode
    /// as [`file_magic`](Executor::file_magic)'s is.
    fn read_file_bytes(&self, path: &Path, max: usize) -> io::Result<Vec<u8>>;

    /// What the regular file `path` resolves to starts with, for a
    /// caller that decides from a file's magic number whether to look at
    /// it any further (the non-RPM ELF walk, which lists a program by it).
    /// Returns no bytes. Only a regular file is opened for reading, never
    /// waited on ([`HostRead::open_regular`]); a FIFO or device is an
    /// `InvalidInput` error, never opened. Through the machine-state gate the path and
    /// then the open file's inode are screened before anything is read.
    /// `links` says whether a final symlink is followed
    /// ([`FinalLink::Follow`]) or the open must be the file the caller's
    /// `lstat` saw ([`FinalLink::Seen`]), checked before a byte is read.
    fn file_magic(&self, path: &Path, links: FinalLink) -> io::Result<FileMagic>;
    fn file_exists(&self, path: &Path) -> bool;
    fn read_dir(&self, path: &Path) -> io::Result<Vec<String>>;

    /// Every entry name in `path`, or an error when the directory cannot
    /// be opened or any entry cannot be read. Unlike [`read_dir`], which
    /// returns the entries it could read, this never returns a partial
    /// listing: for a caller whose result is wrong when one entry is
    /// missing.
    ///
    /// [`read_dir`]: Executor::read_dir
    fn read_dir_strict(&self, path: &Path) -> io::Result<Vec<String>>;
    fn read_link(&self, path: &Path) -> io::Result<String>;

    /// What `path` is, from `lstat`: a final symlink is reported as one,
    /// not followed, and nothing is opened. A collector that is about to
    /// read a file it did not list itself calls this first and reads only
    /// a [`FileKind::Regular`].
    fn file_kind(&self, path: &Path) -> io::Result<FileKind>;
    fn host_root(&self) -> &Path;

    /// Resolve the final target of a path by following the entire symlink chain.
    ///
    /// For real executors this uses `std::fs::canonicalize()`. Mock executors
    /// walk their `links` map iteratively with cycle detection.
    ///
    /// Returns the fully-resolved absolute path, or an error if the chain is
    /// broken (dangling symlink), loops, or hits a permission wall.
    fn resolve_final_target(&self, path: &Path) -> io::Result<PathBuf>;

    /// `stat`, following symlinks: type and permission bits, size, device,
    /// inode, link count and owner ids of the file the path resolves to,
    /// without opening it.
    fn file_metadata(&self, path: &Path) -> io::Result<FileMetadata>;

    /// `lstat`: as [`file_metadata`](Executor::file_metadata), but a final
    /// symlink is reported as the link itself, with its own owner ids, not
    /// followed. Links above the final component are followed.
    fn symlink_metadata(&self, path: &Path) -> io::Result<FileMetadata>;
}

/// A host executor the machine-state read gate can wrap
/// ([`crate::machine_state::ScreenedExecutor`]). The real and mock
/// executors implement it; the gate does not, so no inspector holds a
/// value it can call these on. The gate's own reads are the only partial
/// and raw reads a scan makes: the inventory's raw listings, the two-byte
/// keytab sniff, the magic-number check behind [`Executor::file_magic`],
/// and the unmanaged payload check
/// ([`crate::machine_state::ScreenedExecutor::screen_payload`]), which
/// reads a file to its end a buffer at a time.
pub trait HostRead: Executor {
    /// At most `n` bytes from the start of the file.
    fn read_head(&self, path: &Path, n: usize) -> io::Result<Vec<u8>>;

    /// The regular file `path` resolves to, open for reading, with the
    /// metadata of the read handle (`fstat`). The real executor pins the
    /// target with `O_PATH` and opens it for I/O, through that pinned
    /// handle and without waiting on it, only if it is a regular file:
    /// opening a device can act on it. Anything else is refused unopened
    /// with [`not_a_regular_file`]; off Linux nothing is opened. Another
    /// file can take the path between a caller's screen of it and the
    /// open; the handle's metadata says which file was opened, so the
    /// caller screens that before it reads. Under [`FinalLink::Seen`] a
    /// final symlink is not followed (the real pin adds `O_NOFOLLOW`, so
    /// it pins the link itself, which is not a regular file) and the
    /// pinned file must be the one the caller's `lstat` saw
    /// ([`FinalLink::check`]); either refusal opens nothing for I/O.
    fn open_regular(
        &self,
        path: &Path,
        links: FinalLink,
    ) -> io::Result<(FileMetadata, Box<dyn io::Read + '_>)>;

    /// Every entry name in `path` as the bytes the directory holds, which
    /// need not be UTF-8, and never a partial listing, as
    /// [`Executor::read_dir_strict`]. For the machine-state inventory,
    /// which must decide from a name's real bytes whether a rule could
    /// match it.
    fn read_dir_raw(&self, path: &Path) -> io::Result<Vec<std::ffi::OsString>>;

    /// The file, open for reading from its start. The caller reads it a
    /// buffer at a time, so a file of any length costs bounded memory. The
    /// open never waits, and anything but a regular file is refused with
    /// [`not_a_regular_file`]: one can take the path after the caller's
    /// `stat`.
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn io::Read + '_>>;

    /// The id of the mount `path` resolves into, when the host can say.
    /// One directory, one `(dev, ino)`, can show different entries on
    /// different mounts: two bind mounts of it differ wherever another
    /// mount sits below one view and not the other. `None` when the id
    /// cannot be read; the machine-state inventory then never takes one
    /// listing of a directory for another.
    fn mount_id(&self, path: &Path) -> Option<u64>;
}
