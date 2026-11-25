//! Non-path fields the export writes into build instructions: the
//! token every such field is drawn from, and the account name built on
//! it. They live in core so the snapshot's ownership section loads a
//! name with the same parse the renderer runs; the pipeline re-exports
//! both.

use serde::{Deserialize, Serialize};

/// Longest non-path field the export will write into a build
/// instruction. A mode is four bytes and Linux caps an account name at
/// 32, so this is generous by two orders of magnitude and exists only to
/// bound the string.
pub const MAX_EXPORT_TOKEN_LEN: usize = 256;

/// A byte allowed in a non-path field: `[A-Za-z0-9._-]`.
///
/// The POSIX portable filename set, which is what an account name and a
/// mode are both drawn from. It excludes whitespace, which separates
/// fields on a tmpfiles.d line, and the newline, which separates
/// records; `#`, which starts a tmpfiles.d comment, and `%`, which
/// starts a specifier; `\`, which tmpfiles.d consumes as C-style
/// escaping; and every shell metacharacter, because these fields also
/// reach Containerfile comments that a newline could promote to an
/// instruction.
fn is_allowed_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

/// Why a field failed [`ExportToken::parse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("exported field is empty")]
    Empty,
    #[error("exported field exceeds the maximum exported field length")]
    TooLong,
    #[error("exported field has a disallowed byte at position {at}")]
    BadByte { at: usize },
}

/// A non-path field the export may write into a generated build
/// instruction: a mode, an account name, a group name.
///
/// The sibling of the pipeline's `ExportPath`, and it exists for the same reason one
/// step on. Proving the path of
/// `d {path} {mode} {owner} {group} -` left four fields on that line
/// unproved, and `VarDirectory`'s `mode`, `owner_name` and `group_name`
/// are unrestricted `Option<String>` that snapshot loading does not
/// check. The strongest of the three is not even a crafted-tarball
/// vector: `discover_var_directories` parses `stat -c "%04a %u %g %U %G"`
/// with `splitn(5, ' ')`, so the last field took the whole remainder of
/// the output, newlines included.
///
/// Accepts `value` when, and only when: it is not empty; every byte
/// passes [`is_allowed_token_byte`]; and it is no more than
/// [`MAX_EXPORT_TOKEN_LEN`] bytes.
///
/// What a refusal costs differs by field, and the caller decides. An
/// account name degrades to the numeric id the renderer already holds,
/// which provisions the same ownership. A mode has no safe stand-in that
/// is still the host's mode, so a refused mode refuses the whole line
/// rather than quietly substituting a default.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExportToken(String);

impl ExportToken {
    /// Validate `value` against the allowlist above and keep it.
    pub fn parse(value: &str) -> Result<Self, TokenError> {
        if value.is_empty() {
            return Err(TokenError::Empty);
        }
        if value.len() > MAX_EXPORT_TOKEN_LEN {
            return Err(TokenError::TooLong);
        }
        for (i, b) in value.bytes().enumerate() {
            if !is_allowed_token_byte(b) {
                return Err(TokenError::BadByte { at: i });
            }
        }
        Ok(Self(value.to_string()))
    }

    /// The validated field.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a name failed [`AccountName::parse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AccountNameError {
    #[error(transparent)]
    Token(#[from] TokenError),
    #[error("account name starts with `-`")]
    LeadingDash,
    #[error("account name is `.` or `..`")]
    Dots,
    #[error("account name is all digits")]
    Numeric,
}

/// A user or group name the export may write into a generated build
/// instruction (`useradd`, `groupadd`, `chpasswd`, `install -o`).
///
/// [`ExportToken`]'s byte set, which is shadow-utils' portable name set,
/// with the refusals shadow-utils makes on top of it: a leading `-`;
/// `.` and `..`; and an all-digit name. A trailing `$` (Samba machine
/// accounts) is refused too, because it is not in the token set: such a
/// user gets a FIXME rather than a command.
///
/// On the wire it is the plain string, and loading runs [`Self::parse`],
/// so a snapshot cannot carry a name the renderer would refuse. As a map
/// key it is the same string.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AccountName(ExportToken);

impl AccountName {
    /// Validate `value` as an account or group name and keep it.
    pub fn parse(value: &str) -> Result<Self, AccountNameError> {
        let token = ExportToken::parse(value)?;
        if value.starts_with('-') {
            return Err(AccountNameError::LeadingDash);
        }
        if value == "." || value == ".." {
            return Err(AccountNameError::Dots);
        }
        if value.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AccountNameError::Numeric);
        }
        Ok(Self(token))
    }

    /// The validated name.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl TryFrom<String> for AccountName {
    type Error = AccountNameError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<AccountName> for String {
    fn from(name: AccountName) -> Self {
        name.0.0
    }
}
