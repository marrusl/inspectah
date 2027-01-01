//! Shell and HTML safety functions for renderer output.

use regex::Regex;
use std::sync::LazyLock;

use super::comment::LINE_TERMINATORS;

pub use inspectah_core::cmdline::{
    KERNEL_LATIN1_SPACE, KernelArg, canonical_spelling, kernel_args, kernel_name_eq, reads_back_as,
};

/// Regex matching characters that would change shell semantics if injected
/// into a RUN command. The data comes from RPM databases / systemd on an
/// operator-controlled host, so this is a safety net against corrupted
/// snapshots, not a security boundary.
static SHELL_UNSAFE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[;&|$`"'\\<>(){}\n\r\s]"#).unwrap());

/// Regex matching valid tuned profile names: alphanumeric, hyphens,
/// underscores only. Stricter than `sanitize_shell_value` because the
/// name is interpolated directly into an echo redirect.
static TUNED_PROFILE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]+$").unwrap());

/// Returns `None` if `val` contains shell-unsafe characters.
/// Returns `Some(val)` if safe for shell interpolation.
pub fn sanitize_shell_value(val: &str) -> Option<&str> {
    if SHELL_UNSAFE_RE.is_match(val) {
        None
    } else {
        Some(val)
    }
}

pub use inspectah_core::types::destination::has_line_break_or_control;

/// [`has_line_break_or_control`] with tab allowed, for a value whose
/// format separates fields with tabs as well as spaces (an `/etc/hosts`
/// line, a sysctl value read from `/proc/sys`).
pub fn has_line_break_or_non_tab_control(s: &str) -> bool {
    s.chars()
        .any(|c| c != '\t' && (c.is_control() || LINE_TERMINATORS.contains(&c)))
}

/// Why a path failed [`CopyToken::parse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CopyTokenError {
    #[error("it is empty")]
    Empty,
    #[error("it holds a line break or control character")]
    LineBreakOrControl,
    #[error("it holds whitespace, which would split the COPY arguments")]
    Whitespace,
    #[error(
        "it holds `\\` or `$`, which the Containerfile parser treats as escape or variable syntax"
    )]
    ParserSyntax,
    #[error("it holds `*`, `?` or `[`, which a COPY source treats as a wildcard")]
    Wildcard,
}

/// A path the export may write as a bare argument of a Containerfile
/// `COPY` line.
///
/// `COPY` arguments are not shell words and have no quoting short of the
/// JSON form, so the value is proved instead: no line break or control
/// character, which would end the instruction and start one the snapshot
/// chose; no whitespace, which separates arguments, so `/opt/x /etc/`
/// would copy into `/etc`; and no `\` or `$`, which the Containerfile
/// parser reads as an escape (a trailing `\` continues the line) and as
/// variable expansion. Nor `*`, `?` or `[`: the builder expands those as
/// wildcards in a `COPY` source, so the line would copy every file the
/// pattern matches rather than the one the snapshot named.
///
/// [`CopyToken::parse`] is the only constructor, so a renderer that takes
/// a `&CopyToken` cannot be handed an unproved path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyToken(String);

impl CopyToken {
    /// Validate `value` and keep it.
    pub fn parse(value: &str) -> Result<Self, CopyTokenError> {
        if value.is_empty() {
            return Err(CopyTokenError::Empty);
        }
        if has_line_break_or_control(value) {
            return Err(CopyTokenError::LineBreakOrControl);
        }
        if value.contains(char::is_whitespace) {
            return Err(CopyTokenError::Whitespace);
        }
        if value.contains(['\\', '$']) {
            return Err(CopyTokenError::ParserSyntax);
        }
        if value.contains(['*', '?', '[']) {
            return Err(CopyTokenError::Wildcard);
        }
        Ok(Self(value.to_string()))
    }

    /// The validated path.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for CopyToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why `value` cannot stand as an operand of a generated command, if it
/// cannot: a package, module, group, unit or SELinux name that a `RUN`
/// line passes to `dnf`, `systemctl`, `setsebool` or `semanage`.
///
/// This is separate from [`sanitize_shell_value`], which is a line and
/// shell-word guard and says nothing about where a word sits. In an
/// operand position a word that starts with `-` (`--nogpgcheck`) or `#`
/// could stand in for an option or a comment, so inspectah does not write
/// one there. A value after `=` or inside another word can start with
/// either legitimately, so the check belongs at the operand sites only.
pub fn operand_refusal(value: &str) -> Option<&'static str> {
    if value.starts_with('-') {
        Some("starts with `-`, which inspectah does not write as an operand")
    } else if value.starts_with('#') {
        Some("starts with `#`, which inspectah does not write as an operand")
    } else {
        None
    }
}

/// Why `value` cannot be written bare as an operand of a `RUN` command,
/// if it cannot: [`sanitize_shell_value`] refuses it, or it is in an
/// operand position and [`operand_refusal`] refuses it there.
pub fn shell_operand_refusal(value: &str) -> Option<&'static str> {
    if sanitize_shell_value(value).is_none() {
        Some("holds a character that is unsafe in a shell word")
    } else {
        operand_refusal(value)
    }
}

/// Whether [`shell_operand_refusal`] accepts `value`.
pub fn is_shell_operand(value: &str) -> bool {
    shell_operand_refusal(value).is_none()
}

/// `s` as one single-quoted POSIX shell word: every `'` becomes `'\''`.
///
/// Inside single quotes the shell substitutes nothing and splits nothing,
/// so this is safe for any value that holds no line break. It is not safe
/// for one that does: the shell keeps the newline, but a Containerfile or
/// kickstart parser reading the file line by line ends the line there.
/// Refuse those with [`has_line_break_or_control`] first.
pub fn single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A byte a POSIX shell reads as itself in an unquoted word, in any
/// position: `[A-Za-z0-9@%+=:,./_-]`. It holds no metacharacter, no glob
/// character, no quote, no `\`, no `$`, no `~` and no `#`.
fn is_bare_shell_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'@' | b'%' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'_' | b'-'
        )
}

/// `s` as one POSIX shell word, quoted only when it needs it: bare when it
/// is non-empty and every byte is in `[A-Za-z0-9@%+=:,./_-]`, otherwise
/// [`single_quote`]d. Generated commands should read as a person would
/// write them, and quoting a word that does not need it suggests it does
/// (Mark Russell, 2026-11-18).
///
/// Total over any input: the decision is an allowlist, not a list of
/// characters known to be dangerous, so a value set that later widens
/// still renders correctly. A leading `-` is not handled here: put `--`
/// before the operands. The line-break caveat of [`single_quote`] applies.
pub fn shell_word(s: &str) -> String {
    if !s.is_empty() && s.bytes().all(is_bare_shell_byte) {
        s.to_owned()
    } else {
        single_quote(s)
    }
}

/// Returns true if the given string is a valid tuned profile name.
pub fn is_valid_tuned_profile(name: &str) -> bool {
    TUNED_PROFILE_RE.is_match(name)
}

pub use inspectah_core::types::destination::MAX_EXPORT_PATH_LEN;

/// A byte allowed anywhere in an exported path: `[A-Za-z0-9._+~^@:,-]`
/// plus the component separator.
///
/// Every byte outside this set is left out on purpose. It excludes the
/// shell metacharacters `; & | $ ` ( ) { } < > ' " \` and whitespace, the
/// glob characters `* ? [ ]`, the `#` that starts a tmpfiles.d comment,
/// and the `%` that starts a tmpfiles.d specifier, so a path that passes
/// needs no quoting on either surface it reaches.
fn is_allowed_path_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'.' | b'_' | b'+' | b'~' | b'^' | b'@' | b':' | b',' | b'-' | b'/'
        )
}

/// Why a path failed [`ExportPath::parse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("exported path is empty")]
    Empty,
    #[error("exported path exceeds the maximum exported path length")]
    TooLong,
    #[error("exported path is not absolute")]
    NotAbsolute,
    #[error("exported path has a disallowed byte at position {at}")]
    BadByte { at: usize },
    #[error("exported path has a `.` or `..` component")]
    RelativeComponent,
}

/// A filesystem path the export may write into a generated build
/// instruction.
///
/// [`ExportPath::parse`] is the only constructor, so a function taking an
/// `&ExportPath` cannot be reached with a path the allowlist refused.
/// That is the guarantee `inspectah_core::rpm_filename::StagedName`
/// already gives a staged RPM basename, and a `/var` directory path needs
/// the same one: it comes from a scanned host, nothing between the
/// snapshot and the renderer checks it, and it reaches a shell-form `RUN`
/// that `/bin/sh -c` runs as root at image build time as well as a
/// tmpfiles.d `d` line systemd applies at boot. Neither surface quotes
/// it.
///
/// Accepts `path` when, and only when: it starts with `/`; every byte
/// passes [`is_allowed_path_byte`]; no component is `.` or `..`, so no
/// accepted path names a directory outside the subtree its leading
/// components say; and it is no more than [`MAX_EXPORT_PATH_LEN`] bytes.
///
/// Rejection is always rejection, never stripping. A path that fails this
/// check is refused outright and the export says so in the artifact,
/// rather than being rewritten into one that passes and names a different
/// directory than the host had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportPath(String);

impl ExportPath {
    /// Validate `path` against the allowlist above and keep it.
    pub fn parse(path: &str) -> Result<Self, PathError> {
        if path.is_empty() {
            return Err(PathError::Empty);
        }
        if path.len() > MAX_EXPORT_PATH_LEN {
            return Err(PathError::TooLong);
        }
        if !path.starts_with('/') {
            return Err(PathError::NotAbsolute);
        }
        for (i, b) in path.bytes().enumerate() {
            if !is_allowed_path_byte(b) {
                return Err(PathError::BadByte { at: i });
            }
        }
        if path.split('/').any(|c| c == "." || c == "..") {
            return Err(PathError::RelativeComponent);
        }
        Ok(Self(path.to_string()))
    }

    /// The validated path.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The non-path field and account name types live in core, so the
/// snapshot loads them with the same parse the renderer runs.
pub use inspectah_core::types::account_name::{
    AccountName, AccountNameError, ExportToken, MAX_EXPORT_TOKEN_LEN, TokenError,
};

/// Why a value failed [`BareWord::parse_name`] or [`BareWord::parse_url`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BareWordError {
    #[error(transparent)]
    Token(#[from] TokenError),
    #[error("starts with `-`, which inspectah does not write as an operand")]
    LeadingDash,
    #[error("does not start with a URL scheme letter")]
    NoScheme,
    #[error("does not start with a letter or digit")]
    BadStart,
}

/// A byte allowed in a [`BareWord`] URL: `[A-Za-z0-9._~:/?&=+,@-]`.
///
/// It leaves out whitespace, which separates `Exec*=` arguments; the line
/// terminators, which end the directive; `%`, which starts a systemd
/// specifier; `$`, which systemd expands as a variable; `\`, `'` and `"`,
/// which systemd reads as escaping and quoting; and `;`.
fn is_allowed_url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'.' | b'_' | b'~' | b':' | b'/' | b'?' | b'&' | b'=' | b'+' | b',' | b'@' | b'-'
        )
}

/// One argument the export may write bare, unquoted, into a generated
/// command or directive line, such as a systemd `ExecStart=` line: a
/// flatpak remote name, application id, branch, or remote URL.
///
/// The value is proved rather than quoted for systemd's command-line
/// syntax, so no claim rests on how systemd unquotes. A name is an
/// [`ExportToken`] (`[A-Za-z0-9._-]`) that does not start with `-`; a URL
/// passes [`is_allowed_url_byte`] and starts with a letter, as a scheme
/// does. Neither can hold a line break, so neither can add a directive to
/// a unit that runs as root at boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BareWord(String);

impl BareWord {
    /// The validated word.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Validate a remote name, application id or branch.
    pub fn parse_name(value: &str) -> Result<Self, BareWordError> {
        ExportToken::parse(value)?;
        if value.starts_with('-') {
            return Err(BareWordError::LeadingDash);
        }
        Ok(Self(value.to_string()))
    }

    /// Validate a remote URL.
    pub fn parse_url(value: &str) -> Result<Self, BareWordError> {
        if value.is_empty() {
            return Err(TokenError::Empty.into());
        }
        if value.len() > MAX_EXPORT_PATH_LEN {
            return Err(TokenError::TooLong.into());
        }
        if let Some(at) = value.bytes().position(|b| !is_allowed_url_byte(b)) {
            return Err(TokenError::BadByte { at }.into());
        }
        if !value.as_bytes()[0].is_ascii_alphabetic() {
            return Err(BareWordError::NoScheme);
        }
        Ok(Self(value.to_string()))
    }
}

/// A byte allowed in a [`BareWord`] image reference:
/// `[A-Za-z0-9._:/@-]`, which covers registry, port, repository path, tag
/// and digest, and nothing a Containerfile parser treats as syntax.
fn is_allowed_image_ref_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'@' | b'-')
}

impl BareWord {
    /// Validate a container image reference for a `FROM` line: no
    /// whitespace (which would add `AS <name>` or another argument), no
    /// line break (which would add an instruction), no `$` (which the
    /// parser expands), and it starts with a letter or digit.
    pub fn parse_image_ref(value: &str) -> Result<Self, BareWordError> {
        if value.is_empty() {
            return Err(TokenError::Empty.into());
        }
        if value.len() > MAX_EXPORT_PATH_LEN {
            return Err(TokenError::TooLong.into());
        }
        if let Some(at) = value.bytes().position(|b| !is_allowed_image_ref_byte(b)) {
            return Err(TokenError::BadByte { at }.into());
        }
        if !value.as_bytes()[0].is_ascii_alphanumeric() {
            return Err(BareWordError::BadStart);
        }
        Ok(Self(value.to_string()))
    }
}

/// Why a package group name cannot sit inside the double quotes of a
/// `dnf group install` line, if it cannot. Group names hold spaces
/// legitimately, so the name is quoted, and only what ends or acts inside
/// double quotes is refused: `"`, `\`, `$` and the backquote, every line
/// terminator, which would end the instruction, and every other control.
pub fn double_quoted_word_refusal(value: &str) -> Option<&'static str> {
    if value.is_empty() {
        Some("is empty")
    } else if has_line_break_or_control(value) {
        Some("holds a line break or control character")
    } else if value.contains(['"', '\\', '$', '`']) {
        Some("holds a quote, backslash, `$` or backquote")
    } else {
        None
    }
}

impl std::fmt::Display for BareWord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Shortest legacy (DES) crypt(3) hash; bigcrypt is longer.
const MIN_LEGACY_CRYPT_LEN: usize = 13;

/// A byte allowed in a crypt(3) hash: the crypt base-64 alphabet
/// `[./0-9A-Za-z]`, the `$` that separates a modular hash's fields, and
/// `=`, `,`, `+` and `-`, which parameter fields use (`rounds=5000`,
/// `m=65536,t=2,p=1`).
///
/// It excludes whitespace and the newline, which end a `chpasswd` record;
/// the `:` that separates its fields; and every quote and shell
/// metacharacter, so a hash that passes is safe inside single quotes.
fn is_allowed_crypt_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'/' | b'$' | b'=' | b',' | b'+' | b'-')
}

/// Why a hash failed [`CryptHash::parse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CryptHashError {
    #[error("password hash is empty")]
    Empty,
    #[error("password hash exceeds the maximum exported field length")]
    TooLong,
    #[error("password hash has a disallowed byte at position {at}")]
    BadByte { at: usize },
    #[error("password hash is not a modular `$id$...` or legacy crypt string")]
    Format,
}

/// A password hash as `/etc/shadow` stores it, which the export may
/// write into `chpasswd -e` input.
///
/// Accepts a modular hash, `$id$` followed by at least one more field
/// (`$6$salt$hash`, `$y$j9T$salt$hash`, `$2b$10$...`), or a legacy DES or
/// bigcrypt string of [`MIN_LEGACY_CRYPT_LEN`] or more crypt base-64
/// characters. Every byte passes [`is_allowed_crypt_byte`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CryptHash(String);

impl CryptHash {
    /// Validate `value` as a crypt(3) hash and keep it.
    pub fn parse(value: &str) -> Result<Self, CryptHashError> {
        if value.is_empty() {
            return Err(CryptHashError::Empty);
        }
        if value.len() > MAX_EXPORT_TOKEN_LEN {
            return Err(CryptHashError::TooLong);
        }
        if let Some(at) = value.bytes().position(|b| !is_allowed_crypt_byte(b)) {
            return Err(CryptHashError::BadByte { at });
        }
        let well_formed = match value.strip_prefix('$') {
            Some(rest) => {
                let mut fields = rest.split('$');
                fields.next().is_some_and(|id| !id.is_empty()) && fields.next().is_some()
            }
            None => {
                value.len() >= MIN_LEGACY_CRYPT_LEN
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'/')
            }
        };
        if !well_formed {
            return Err(CryptHashError::Format);
        }
        Ok(Self(value.to_string()))
    }

    /// The validated hash.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Escape HTML special characters to prevent XSS in report output.
pub fn html_escape(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#x27;"),
            _ => output.push(ch),
        }
    }
    output
}

/// Kernel parameter names the boot loader, installer or base image owns.
/// An argument with one of these names is never carried, whatever its
/// value or quoting.
const KARGS_BOOTLOADER_NAMES: &[&str] = &[
    "ro",
    "rhgb",
    "quiet",
    "splash",
    "nosplash",
    "noplymouth",
    "root",
    "rd.lvm.lv",
    "rd.luks.uuid",
    "resume",
    "BOOT_IMAGE",
    "initrd",
    "LANG",
    "console",
    "crashkernel",
];

/// Kernel parameter names that identify this host's disks, devices or
/// network hardware, drawn from `dracut.cmdline(7)` and
/// `systemd-cryptsetup-generator(8)` as RHEL 9.8 and 10.2 ship them. An
/// image carrying one would point every host's initramfs at this host's
/// hardware, so it is never carried; the value belongs to install time
/// (`bootc install to-disk --karg`). A single host's audit report still
/// shows it in the command line; a fleet's does not, since a fleet's
/// command line is rebuilt from the carried entries.
///
/// An argument that is an operator's behavior choice (`rd.break`,
/// `rd.driver.blacklist`, `rd.md=0`) is carried. So, deliberately, are
/// the seven whose value may or may not name this host: `ip`, `bootdev`,
/// `netroot`, `fcoe`, `rd.nvmf.discover`, `rd.luks.options` and
/// `rd.luks.allow-discards`. Each also takes values that are an
/// operator's choice (`ip=dhcp`, a shared iSCSI target), a migration
/// usually lands on the same hardware, and dropping them would break
/// network boot on every host that needs them. `ifname` is carried for
/// the same reason: it names the interface the carried `ip=` and
/// `bootdev=` refer to, so dropping it alone would leave them naming an
/// interface that never appears. `BOOTIF` is not: PXE firmware sets it
/// for each boot.
const KARGS_HOST_DEVICE_NAMES: &[&str] = &[
    // LVM volume group, LUKS, MD and DM RAID sets by name or UUID.
    "rd.lvm.vg",
    "rd.luks.name",
    "rd.luks.data",
    "luks.uuid",
    "luks.name",
    "luks.data",
    // A key file's path, and the device that holds it.
    "rd.luks.key",
    "luks.key",
    "rd.md.uuid",
    "rd.dm.uuid",
    // The host's root filesystem and its other block devices, the
    // device holding `/boot` (`boot=`, which FIPS mode mounts) included.
    "boot",
    "rootflags",
    "rootfstype",
    "rootfallback",
    "resume_offset",
    "rd.zipl",
    // The host's own storage-network identity.
    "rd.nvmf.hostnqn",
    "rd.nvmf.hostid",
    "rd.iscsi.initiator",
    // The NIC PXE booted from, which the firmware sets.
    "BOOTIF",
    // s390 channel devices, FCP adapters, WWPNs and LUNs.
    "rd.zfcp",
    "rd.dasd",
    "rd.znet",
    "rd.znet_ifname",
    "rd.cio_accept",
];

/// Kernel parameter names that set the SELinux mode or relabel at boot.
/// The image's mode is its `/etc/selinux/config` line alone (SELinux mode
/// and policy spec decision 16): a carried `enforcing=0` would override
/// that line and an admin's later edit of it, a carried `selinux=0` would
/// boot every host disabled, and a persistent `autorelabel` relabels and
/// reboots on every boot. An argument with one of these names is never
/// carried, owed or counted as unwritable.
const KARGS_SELINUX_NAMES: &[&str] = &["selinux", "enforcing", "autorelabel"];

/// How a line that puts other arguments after `arg` writes it: its own
/// spelling when that reads back as itself beside another argument, else
/// its [`canonical_spelling`]. `None` when none does: a value with
/// an odd number of `"` keeps the quote open to the end of any line, so
/// it would take every argument after it into its value
/// (`unwritable_kernel_argument`). An unclosed quote at the end of a
/// host's line (`audit="1`) reads back only in a canonical spelling.
///
/// The fleet's merged line and the kargs.d file both use it: bootc
/// appends each kargs.d entry to a line other arguments follow.
pub fn standalone_spelling(arg: &KernelArg<'_>) -> Option<String> {
    if reads_back_as(arg.raw(), arg.name(), arg.value()) {
        return Some(arg.raw().to_string());
    }
    canonical_spelling(arg.name(), arg.value())
}

/// Returns true if `arg` names a parameter the boot loader, installer or
/// base image owns, or one naming this host's hardware
/// ([`KARGS_HOST_DEVICE_NAMES`]). The parsed name decides, so quoting
/// cannot hide one.
pub fn is_bootloader_karg(arg: &KernelArg<'_>) -> bool {
    KARGS_BOOTLOADER_NAMES
        .iter()
        .chain(KARGS_HOST_DEVICE_NAMES)
        .any(|name| kernel_name_eq(arg.name(), name))
}

/// Returns true if `arg` names a parameter that sets the SELinux mode or
/// relabels at boot ([`KARGS_SELINUX_NAMES`]). The parsed name decides, so
/// quoting cannot hide one.
pub fn is_selinux_karg(arg: &KernelArg<'_>) -> bool {
    KARGS_SELINUX_NAMES
        .iter()
        .any(|name| kernel_name_eq(arg.name(), name))
}

/// Extracts operator-defined kargs from a cmdline string, filtering out
/// bootloader-managed ones, the SELinux ones ([`is_selinux_karg`]), any
/// holding a line break or other control
/// character, and any the kernel would split where [`kernel_args`] does
/// not ([`KERNEL_LATIN1_SPACE`]). The arguments go into a TOML string
/// array, which escapes quotes and backslashes itself, so no shell
/// character is refused.
pub fn operator_kargs(cmdline: &str) -> Vec<KernelArg<'_>> {
    kernel_args(cmdline)
        .into_iter()
        .filter(|arg| !is_bootloader_karg(arg))
        .filter(|arg| !is_selinux_karg(arg))
        .filter(|arg| !has_line_break_or_control(arg.raw()))
        .filter(|arg| !arg.raw().as_bytes().contains(&KERNEL_LATIN1_SPACE))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A word made only of the bare set stays bare; anything else, the
    /// empty word included, is single-quoted. A leading `-` is not the
    /// quoting's job: the caller puts `--` first.
    #[test]
    fn shell_word_quotes_only_what_needs_it() {
        let cases: &[(&str, &str)] = &[
            ("", "''"),
            ("httpd.service", "httpd.service"),
            ("getty@tty2.service", "getty@tty2.service"),
            ("a%b", "a%b"),
            ("a+b", "a+b"),
            ("a=b", "a=b"),
            ("a:b", "a:b"),
            ("a,b", "a,b"),
            ("a.b", "a.b"),
            ("a/b", "a/b"),
            ("a_b", "a_b"),
            ("a-b", "a-b"),
            ("-.slice", "-.slice"),
            (r"backup\x2djob.service", r"'backup\x2djob.service'"),
            ("a b", "'a b'"),
            ("a*", "'a*'"),
            ("a?", "'a?'"),
            ("a[b]", "'a[b]'"),
            ("it's", r"'it'\''s'"),
            ("$HOME", "'$HOME'"),
            ("`id`", "'`id`'"),
        ];
        for (word, expected) in cases {
            assert_eq!(shell_word(word), *expected, "{word:?}");
        }
    }

    #[test]
    fn test_sanitize_shell_value_safe() {
        assert_eq!(sanitize_shell_value("normal-pkg"), Some("normal-pkg"));
        assert_eq!(sanitize_shell_value("httpd"), Some("httpd"));
        assert_eq!(sanitize_shell_value("vim-enhanced"), Some("vim-enhanced"));
    }

    /// Every Containerfile site guarded by `sanitize_shell_value` relies on
    /// it refusing each line terminator (its `\s` is Unicode-aware), so a
    /// guarded value cannot end the instruction.
    #[test]
    fn sanitize_shell_value_refuses_every_line_terminator() {
        for t in LINE_TERMINATORS {
            let value = format!("a{t}RUN id");
            assert_eq!(sanitize_shell_value(&value), None, "{t:?}");
        }
    }

    #[test]
    fn test_sanitize_shell_value_unsafe() {
        assert_eq!(sanitize_shell_value("pkg; rm -rf /"), None);
        assert_eq!(sanitize_shell_value("pkg$(whoami)"), None);
        assert_eq!(sanitize_shell_value("pkg`id`"), None);
        assert_eq!(sanitize_shell_value("pkg|cat"), None);
        assert_eq!(sanitize_shell_value("pkg&bg"), None);
        assert_eq!(sanitize_shell_value("pkg>file"), None);
        assert_eq!(sanitize_shell_value("pkg<file"), None);
    }

    #[test]
    fn operand_refusal_table() {
        for ok in [
            "httpd",
            "vim-enhanced",
            "nginx:1.24",
            "a-b",
            "a#b",
            "x86_64",
        ] {
            assert_eq!(operand_refusal(ok), None, "{ok}");
        }
        for refused in ["--nogpgcheck", "-oalice", "-", "#foo", "#"] {
            assert!(operand_refusal(refused).is_some(), "{refused}");
        }
    }

    #[test]
    fn copy_token_refuses_wildcards() {
        for (value, want) in [
            ("opt/*", CopyTokenError::Wildcard),
            ("opt/a?", CopyTokenError::Wildcard),
            ("opt/[ab]", CopyTokenError::Wildcard),
            ("opt/a b", CopyTokenError::Whitespace),
            ("opt/$x", CopyTokenError::ParserSyntax),
        ] {
            assert_eq!(CopyToken::parse(value), Err(want), "{value}");
        }
        assert!(CopyToken::parse("opt/app-1.2/bin").is_ok());
    }

    #[test]
    fn test_html_escape() {
        assert_eq!(html_escape("normal text"), "normal text");
        assert_eq!(
            html_escape("<script>alert(1)</script>"),
            "&lt;script&gt;alert(1)&lt;/script&gt;"
        );
        assert_eq!(html_escape("a & b"), "a &amp; b");
        assert_eq!(html_escape("\"quoted\""), "&quot;quoted&quot;");
        assert_eq!(html_escape("it's"), "it&#x27;s");
    }

    #[test]
    fn test_html_escape_combined() {
        assert_eq!(
            html_escape("<img src=\"x\" onerror='alert(1)'>"),
            "&lt;img src=&quot;x&quot; onerror=&#x27;alert(1)&#x27;&gt;"
        );
    }

    #[test]
    fn test_is_valid_tuned_profile() {
        assert!(is_valid_tuned_profile("virtual-guest"));
        assert!(is_valid_tuned_profile("throughput-performance"));
        assert!(is_valid_tuned_profile("my_profile"));
        assert!(!is_valid_tuned_profile("profile; rm -rf /"));
        assert!(!is_valid_tuned_profile(""));
    }

    #[test]
    fn export_path_accepts_real_var_paths() {
        for path in [
            "/var",
            "/var/lib/pgsql",
            "/var/lib/appone/cache",
            "/var/lib/private/getty@tty1",
            "/var/log/anaconda",
            "/var/lib/a.b_c+d~e^f:g,h-i",
        ] {
            assert!(ExportPath::parse(path).is_ok(), "{path}");
        }
    }

    #[test]
    fn export_path_refuses_table() {
        let cases: &[(&str, PathError)] = &[
            ("", PathError::Empty),
            ("var/lib/app", PathError::NotAbsolute),
            ("/var/lib/app;id", PathError::BadByte { at: 12 }),
            ("/var/lib/app$(id)", PathError::BadByte { at: 12 }),
            ("/var/lib/app`id`", PathError::BadByte { at: 12 }),
            ("/var/lib/app id", PathError::BadByte { at: 12 }),
            ("/var/lib/app\nd /etc/shadow", PathError::BadByte { at: 12 }),
            ("/var/lib/*", PathError::BadByte { at: 9 }),
            ("/var/lib/#app", PathError::BadByte { at: 9 }),
            ("/var/lib/%t", PathError::BadByte { at: 9 }),
            ("/var/lib/../../etc/app", PathError::RelativeComponent),
            ("/var/./app", PathError::RelativeComponent),
        ];
        for (path, want) in cases {
            assert_eq!(ExportPath::parse(path), Err(*want), "{path}");
        }
        let too_long = format!("/var/{}", "a".repeat(MAX_EXPORT_PATH_LEN));
        assert_eq!(ExportPath::parse(&too_long), Err(PathError::TooLong));
    }

    #[test]
    fn export_token_accepts_real_fields() {
        for value in [
            "0755",
            "1777",
            "-",
            "root",
            "appone",
            "1001",
            "systemd-resolve",
            "nfsnobody",
            "my.user_1",
        ] {
            assert!(ExportToken::parse(value).is_ok(), "{value}");
        }
    }

    #[test]
    fn export_token_refuses_table() {
        let cases: &[(&str, TokenError)] = &[
            ("", TokenError::Empty),
            ("appone appone", TokenError::BadByte { at: 6 }),
            (
                "appone -\nd /etc/shadow 0777 root root",
                TokenError::BadByte { at: 6 },
            ),
            ("0755\n", TokenError::BadByte { at: 4 }),
            ("root#", TokenError::BadByte { at: 4 }),
            ("root%t", TokenError::BadByte { at: 4 }),
            ("root\\n", TokenError::BadByte { at: 4 }),
            ("root$(id)", TokenError::BadByte { at: 4 }),
            ("root/etc", TokenError::BadByte { at: 4 }),
        ];
        for (value, want) in cases {
            assert_eq!(ExportToken::parse(value), Err(*want), "{value}");
        }
        let too_long = "a".repeat(MAX_EXPORT_TOKEN_LEN + 1);
        assert_eq!(ExportToken::parse(&too_long), Err(TokenError::TooLong));
    }

    #[test]
    fn account_name_table() {
        for ok in ["alice", "john.doe", "svc_app-1", "_apt", "Admin"] {
            assert!(AccountName::parse(ok).is_ok(), "{ok}");
        }
        let refused: &[(&str, AccountNameError)] = &[
            ("-oalice", AccountNameError::LeadingDash),
            (".", AccountNameError::Dots),
            ("..", AccountNameError::Dots),
            ("1000", AccountNameError::Numeric),
            (
                "mall*ry",
                AccountNameError::Token(TokenError::BadByte { at: 4 }),
            ),
            (
                "host$",
                AccountNameError::Token(TokenError::BadByte { at: 4 }),
            ),
            ("", AccountNameError::Token(TokenError::Empty)),
        ];
        for (value, want) in refused {
            assert_eq!(AccountName::parse(value), Err(*want), "{value}");
        }
    }

    #[test]
    fn crypt_hash_table() {
        for ok in [
            "$6$rounds=65536$salt$hash",
            "$y$j9T$abcdefghijklmnop$ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789./abcd",
            "$2b$10$abcdefghijklmnopqrstuuABCDEFGHIJKLMNOPQRSTUVWXYZ01234",
            "$argon2id$v=19$m=65536,t=2,p=1$c2FsdA$aGFzaA",
            "abJnggxhB/yWI",
        ] {
            assert!(CryptHash::parse(ok).is_ok(), "{ok}");
        }
        let refused: &[(&str, CryptHashError)] = &[
            ("", CryptHashError::Empty),
            (
                "$6$salt$hash'; id; echo '",
                CryptHashError::BadByte { at: 12 },
            ),
            ("$6$salt$hash\nRUN id", CryptHashError::BadByte { at: 12 }),
            ("$6$salt$ha:sh", CryptHashError::BadByte { at: 10 }),
            ("$6$ salt", CryptHashError::BadByte { at: 3 }),
            ("$6", CryptHashError::Format),
            ("$$salt", CryptHashError::Format),
            ("short", CryptHashError::Format),
            ("legacy-but-not=crypt", CryptHashError::Format),
        ];
        for (value, want) in refused {
            assert_eq!(CryptHash::parse(value), Err(*want), "{value}");
        }
    }

    /// The raw text of each operator argument on `cmdline`.
    fn operator_raws(cmdline: &str) -> Vec<&str> {
        operator_kargs(cmdline).iter().map(KernelArg::raw).collect()
    }

    #[test]
    fn test_operator_kargs() {
        assert_eq!(
            operator_raws("quiet crashkernel=auto nosmt=force"),
            vec!["nosmt=force"]
        );
    }

    #[test]
    fn test_operator_kargs_filters_bootloader() {
        let result = operator_raws("ro rhgb quiet root=/dev/sda1 BOOT_IMAGE=/vmlinuz nosmt=force");
        assert_eq!(result, vec!["nosmt=force"]);
    }

    /// A quoted value with spaces is one argument, as the kernel reads it;
    /// characters a shell would treat specially are kept, and an argument
    /// with a control character, or a byte the kernel splits on inside a
    /// UTF-8 character, is refused.
    #[test]
    fn operator_kargs_split_like_the_kernel() {
        let cases: &[(&str, &[&str])] = &[
            ("", &[]),
            ("  quiet  ", &[]),
            ("a=1\tb=2", &["a=1", "b=2"]),
            ("a=1\u{b}b=2", &["a=1", "b=2"]),
            (
                "quiet dyndbg=\"file x.c +p\" nosmt",
                &["dyndbg=\"file x.c +p\"", "nosmt"],
            ),
            ("\"a b\"=c d", &["\"a b\"=c", "d"]),
            ("x=$y;z back\\slash", &["x=$y;z", "back\\slash"]),
            ("unclosed=\"a b", &["unclosed=\"a b"]),
            ("bell=\u{7} ok=1", &["ok=1"]),
            ("x\u{e0}root=UUID=old ok=1", &["ok=1"]),
        ];
        for (cmdline, want) in cases {
            assert_eq!(operator_raws(cmdline), *want, "{cmdline:?}");
        }
    }

    /// A boot loader parameter is dropped by its parsed name, however it
    /// is quoted, and `-` matches `_` as the kernel compares names.
    #[test]
    fn bootloader_kargs_drop_by_parsed_name() {
        for cmdline in [
            "root=UUID=old-host",
            "\"root=UUID=old-host\"",
            "root=\"UUID=old-host\"",
            "\"rd.lvm.lv=rhel/root\"",
            "rd.lvm.lv=\"rhel/root\"",
            "\"rd.luks.uuid=luks-1\"",
            "\"crashkernel=1G-4G:192M\"",
            "\"BOOT-IMAGE=/vmlinuz\"",
            "\"quiet\"",
            "root",
        ] {
            assert_eq!(operator_raws(cmdline), Vec::<&str>::new(), "{cmdline:?}");
        }
    }

    /// An argument naming this host's disks, devices or network hardware
    /// is dropped; an operator's behavior choice from the same families,
    /// and one whose value may or may not name this host, is carried.
    #[test]
    fn host_device_kargs_drop_and_operator_choices_carry() {
        let dropped = [
            "rd.lvm.vg=rhel",
            "rd.luks.name=0a1b=cryptroot",
            "rd.luks.data=0a1b=/dev/sdb1",
            "luks.uuid=0a1b",
            "luks.name=0a1b=cryptroot",
            "luks.data=0a1b=/dev/sdb1",
            "rd.luks.key=/keyfile:UUID=cccc",
            "luks.key=/keyfile",
            "rd.md.uuid=7b6a0c2e:1f3d9a44:8e2b6c10:5d4f3e21",
            "rd.dm.uuid=isw_abcdef_Volume0",
            "rootflags=subvol=root",
            "rootfstype=xfs",
            "rootfallback=/dev/sda3",
            "resume_offset=34816",
            "rd.zipl=UUID=0fb28157-99e3-4395-adef-da3f7d44835a",
            "rd.nvmf.hostnqn=nqn.2014-08.org.nvmexpress:uuid:0a1b",
            "rd.nvmf.hostid=0a1b2c3d",
            "rd.iscsi.initiator=iqn.2026-12.com.example:web01",
            "BOOTIF=01-52-54-00-12-34-56",
            "rd.zfcp=0.0.4000,0x5005076300C213e9,0x5022000000000000",
            "rd.dasd=0.0.0200",
            "rd.znet=qeth,0.0.0600,0.0.0601,0.0.0602,layer2=1",
            "rd.znet_ifname=bootnet:0.0.0600,0.0.0601,0.0.0602",
            "rd.cio_accept=0.0.0180,0.0.0800",
            "\"rd.md.uuid=7b6a0c2e\"",
            "rd.znet-ifname=bootnet:0.0.0600",
        ];
        for arg in dropped {
            assert_eq!(operator_raws(arg), Vec::<&str>::new(), "{arg:?}");
        }
        let carried = [
            "rd.break=pre-mount",
            "rd.driver.blacklist=nouveau",
            "rd.driver.pre=vfio-pci",
            "rd.md=0",
            "rd.md.conf=0",
            "rd.lvm=0",
            "rd.dm=0",
            "rd.luks=0",
            "rd.luks.crypttab=0",
            "rd.luks.options=discard",
            "rd.luks.allow-discards",
            "rd.luks.timeout=30",
            "rd.multipath=default",
            "rd.shell=0",
            "rd.timeout=60",
            "rd.neednet=1",
            "ip=dhcp",
            "bootdev=bootnet",
            "ifname=bootnet:52:54:00:12:34:56",
            "ip=bootnet:dhcp",
            "nameserver=192.0.2.53",
            "netroot=iscsi:192.0.2.10::::iqn.2026-12.com.example:target",
            "fcoe=edd:nodcb",
            "rd.nvmf.discover=tcp,192.0.2.20,,4420",
            "rd.iscsi.target.name=iqn.2026-12.com.example:target",
        ];
        for arg in carried {
            assert_eq!(operator_raws(arg), vec![arg], "{arg:?}");
        }
    }

    /// `boot=` names the source host's `/boot` device, which FIPS mode
    /// mounts to check the kernel, so it is dropped however it is quoted,
    /// and the `fips=1` beside it is carried.
    #[test]
    fn boot_device_drops_and_fips_carries() {
        for cmdline in [
            "fips=1 boot=UUID=0fb28157-99e3-4395-adef-da3f7d44835a",
            "fips=1 \"boot=UUID=0fb28157-99e3-4395-adef-da3f7d44835a\"",
            "fips=1 boot=\"UUID=0fb28157-99e3-4395-adef-da3f7d44835a\"",
        ] {
            assert_eq!(operator_raws(cmdline), vec!["fips=1"], "{cmdline:?}");
        }
    }
}
