use super::aggregate::{AggregatePrevalence, ValueEntry};
use super::finding::Disposition;
use super::warnings::{WARNING_CODE_KEY, Warning};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The `-f` flag of `semanage fcontext`; `All` emits no flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FcontextFileType {
    All,
    RegularFile,
    Directory,
    CharDevice,
    BlockDevice,
    Socket,
    Symlink,
    NamedPipe,
}

impl FcontextFileType {
    /// `semanage fcontext -f` letter, or `None` for `All`.
    pub fn semanage_flag(self) -> Option<char> {
        match self {
            Self::All => None,
            Self::RegularFile => Some('f'),
            Self::Directory => Some('d'),
            Self::CharDevice => Some('c'),
            Self::BlockDevice => Some('b'),
            Self::Socket => Some('s'),
            Self::Symlink => Some('l'),
            Self::NamedPipe => Some('p'),
        }
    }

    /// Parses the `-l -C` type column ("all files", "regular file", ...).
    pub fn parse_column(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "all files" => Some(Self::All),
            "regular file" => Some(Self::RegularFile),
            "directory" => Some(Self::Directory),
            "character device" => Some(Self::CharDevice),
            "block device" => Some(Self::BlockDevice),
            "socket" => Some(Self::Socket),
            "symbolic link" => Some(Self::Symlink),
            "named pipe" => Some(Self::NamedPipe),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelinuxContext {
    pub user: String,
    pub role: String,
    pub type_: String,
    /// MLS level, `None` when the policy prints no fourth field.
    pub level: Option<String>,
}

/// A custom local fcontext rule, in whichever collected order the source
/// preserved (see [`FcontextSource`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FcontextRule {
    Label {
        spec: String,
        file_type: FcontextFileType,
        context: SelinuxContext,
        #[serde(default)]
        disposition: Disposition,
        aggregate: Option<AggregatePrevalence>,
        /// In a fleet, each value the hosts set for this rule's key, with
        /// its hosts, in rank order ([`FcontextValue`]). Absent on a
        /// single host.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        values: Option<Vec<ValueEntry<FcontextValue>>>,
    },
    /// `<<None>>` in the context column: do not relabel.
    Unlabel {
        spec: String,
        file_type: FcontextFileType,
        #[serde(default)]
        disposition: Disposition,
        aggregate: Option<AggregatePrevalence>,
        /// In a fleet, each value the hosts set for this rule's key, with
        /// its hosts, in rank order ([`FcontextValue`]). Absent on a
        /// single host.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        values: Option<Vec<ValueEntry<FcontextValue>>>,
    },
    /// `subject = labeled_like` in the equivalence section; renders as
    /// `semanage fcontext -a -e <labeled_like> <subject>`.
    Equivalence {
        subject: String,
        labeled_like: String,
        #[serde(default)]
        disposition: Disposition,
        aggregate: Option<AggregatePrevalence>,
        /// In a fleet, each value the hosts set for this rule's key, with
        /// its hosts, in rank order ([`FcontextValue`]). Absent on a
        /// single host.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        values: Option<Vec<ValueEntry<FcontextValue>>>,
    },
    /// A line the parser could not place. Display-only; the renderer prints
    /// it inside the FIXME so the operator can transcribe it. It has no
    /// [`FcontextRuleKey`], so no operation can name it.
    Unparsed {
        raw: String,
        /// In a fleet, the hosts that hold this line, in the merge's host
        /// order (spec § 9.2). Absent on a single host.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hosts: Option<Vec<String>>,
    },
}

/// What names one file-context rule across hosts (spec § 9.2,
/// decision 43): the key the fleet merge groups rules by. A `Label` and an
/// `Unlabel` of one spec and file type are one entry of the local
/// database, so they share a key; an `Equivalence` is keyed by its
/// subject. An `Unparsed` line has no key: there is no variant to spell
/// one, so an operation naming it does not deserialize.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FcontextRuleKey {
    /// A `Label` or `Unlabel` rule's file spec and file type.
    Path {
        spec: String,
        file_type: FcontextFileType,
    },
    /// An `Equivalence` rule's subject.
    Equivalence { subject: String },
}

/// What a file-context rule sets for its key: the part of the rule a
/// fleet compares between hosts. A `Label` and an `Unlabel` of one spec and
/// file type share a key, so either value can stand for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FcontextValue {
    Label { context: SelinuxContext },
    Unlabel,
    Equivalence { labeled_like: String },
}

impl FcontextRule {
    /// The key that names this rule; `None` for an unparsed line.
    pub fn key(&self) -> Option<FcontextRuleKey> {
        match self {
            Self::Label {
                spec, file_type, ..
            }
            | Self::Unlabel {
                spec, file_type, ..
            } => Some(FcontextRuleKey::Path {
                spec: spec.clone(),
                file_type: *file_type,
            }),
            Self::Equivalence { subject, .. } => Some(FcontextRuleKey::Equivalence {
                subject: subject.clone(),
            }),
            Self::Unparsed { .. } => None,
        }
    }

    /// The rule's disposition; `None` for an unparsed line, which has none.
    pub fn disposition(&self) -> Option<&Disposition> {
        match self {
            Self::Label { disposition, .. }
            | Self::Unlabel { disposition, .. }
            | Self::Equivalence { disposition, .. } => Some(disposition),
            Self::Unparsed { .. } => None,
        }
    }

    /// The rule's disposition, to write; `None` for an unparsed line.
    pub fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        match self {
            Self::Label { disposition, .. }
            | Self::Unlabel { disposition, .. }
            | Self::Equivalence { disposition, .. } => Some(disposition),
            Self::Unparsed { .. } => None,
        }
    }

    /// The value this rule sets for its key; `None` for an unparsed line.
    pub fn value(&self) -> Option<FcontextValue> {
        match self {
            Self::Label { context, .. } => Some(FcontextValue::Label {
                context: context.clone(),
            }),
            Self::Unlabel { .. } => Some(FcontextValue::Unlabel),
            Self::Equivalence { labeled_like, .. } => Some(FcontextValue::Equivalence {
                labeled_like: labeled_like.clone(),
            }),
            Self::Unparsed { .. } => None,
        }
    }
}

/// Where `SelinuxSection.fcontext_rules`'s order came from.
///
/// The policy store files hold rules in insertion order, which is also the
/// order the policy resolves overlapping local expressions by (recency).
/// `semanage fcontext -l -C` prints the same local table sorted by
/// expression instead, which can silently invert which rule wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FcontextSource {
    PolicyStore,
    #[default]
    SemanageList,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SelinuxPortLabel {
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub port: String,
    #[serde(default, rename = "type")]
    pub label_type: String,
    #[serde(default)]
    pub disposition: Disposition,
    pub aggregate: Option<AggregatePrevalence>,
}

/// An SELinux boolean the administrator set persistently on the host, with
/// `setsebool -P` or `semanage boolean -m`, as the policy store's
/// `booleans.local` records it.
///
/// A runtime-only change (`setsebool` without `-P`) is not one: the host
/// itself loses it at its next boot, so the image does not carry it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SelinuxBoolean {
    pub name: String,
    /// The persistent value: `true` is on.
    pub value: bool,
}

impl SelinuxBoolean {
    /// The value as `setsebool` and `semanage boolean -l` write it.
    pub fn value_word(&self) -> &'static str {
        if self.value { "on" } else { "off" }
    }
}

/// Whether `name` is a CIL name: a letter, then letters, digits, `_` and
/// `-`, with single `.`s between them for a name declared inside a CIL
/// block.
///
/// This is libsepol's CIL name rule (`cil_verify_name` in
/// `libsepol/cil/src/cil_verify.c`: a letter first, then alphanumerics, `_`
/// and `-`, and `.` where names are qualified), which also matches
/// checkpolicy's identifier token. A name that passes is never a shell
/// glob, an option word or a path. Boolean names and the policy type in
/// `/etc/selinux/config` are both checked against it.
pub fn is_cil_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && !name.ends_with('.')
        && !name.contains("..")
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Whether `name` can be an SELinux boolean's name: [`is_cil_name`]. A
/// name that fails it is no boolean any policy defines.
pub fn is_boolean_name(name: &str) -> bool {
    is_cil_name(name)
}

/// Whether libsemanage accepts `name` as a policy module's name: a letter,
/// then letters, digits, `_` and `-`, with a `.` allowed only before one
/// of those, so never first, last or doubled.
///
/// This is `semanage_module_validate_name` in
/// `libsemanage/src/modules.c` (SELinux 3.6, unchanged on the project's
/// main branch as read 2026-12-06), whose comment gives it as
/// `^[a-zA-Z](\.?[a-zA-Z0-9_-])*$`; libsemanage checks every name it
/// installs, disables or extracts against it, so a store entry that fails
/// it is no module `semodule` can act on. A name that passes holds no
/// whitespace, shell syntax, glob or option word, which is what lets it
/// stand unquoted in a command suggestion.
pub fn is_module_name(name: &str) -> bool {
    let valid = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
    let mut bytes = name.bytes();
    if !bytes.next().is_some_and(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    while let Some(b) = bytes.next() {
        if valid(b) || (b == b'.' && bytes.next().is_some_and(valid)) {
            continue;
        }
        return false;
    }
    true
}

/// The most bytes of one module's CIL the scan reads, compressed as the
/// store holds it and again decompressed. A hand-written module is a few
/// kilobytes; a file past this is not recorded, and the scan says so.
pub const MAX_MODULE_CIL_BYTES: usize = 1024 * 1024;

/// A policy module name libsemanage accepts ([`is_module_name`]).
///
/// It deserializes only from a name that passes, so no other name reaches
/// a file name or a command line built from a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ModuleName(String);

/// Why a string is not a [`ModuleName`]. The refused text is not quoted:
/// it can hold anything.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a policy module name libsemanage accepts")]
pub struct NotAModuleName;

impl ModuleName {
    /// The name as libsemanage stores it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ModuleName {
    type Error = NotAModuleName;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        if is_module_name(&name) {
            Ok(Self(name))
        } else {
            Err(NotAModuleName)
        }
    }
}

impl From<ModuleName> for String {
    fn from(name: ModuleName) -> Self {
        name.0
    }
}

impl std::fmt::Display for ModuleName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The SHA-256 of a module's CIL text, in lower-case hex: what a fleet
/// compares two hosts' copies of one module by.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CilDigest(String);

/// Why a string is not a [`CilDigest`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a CIL digest: expected 64 lower-case hex digits")]
pub struct NotACilDigest;

/// The length of a SHA-256 digest in hex.
const SHA256_HEX_LEN: usize = 64;

impl CilDigest {
    /// The digest of `cil`.
    pub fn of(cil: &str) -> Self {
        use sha2::{Digest, Sha256};
        Self(format!("{:x}", Sha256::digest(cil.as_bytes())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for CilDigest {
    type Error = NotACilDigest;

    fn try_from(hex: String) -> Result<Self, Self::Error> {
        let lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if hex.len() == SHA256_HEX_LEN && hex.bytes().all(lower_hex) {
            Ok(Self(hex))
        } else {
            Err(NotACilDigest)
        }
    }
}

impl From<CilDigest> for String {
    fn from(digest: CilDigest) -> Self {
        digest.0
    }
}

/// A policy module whose copy in effect on the host is at a local
/// priority, read from the policy store. A permissive domain is one too:
/// `semanage permissive -a T` writes the module `permissive_T`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalModule {
    pub name: ModuleName,
    /// Its decompressed CIL from the policy store, after redaction.
    pub cil: String,
    /// Whether redaction changed `cil`.
    pub redacted: bool,
    pub aggregate: Option<AggregatePrevalence>,
}

/// The mask the URL credential pass writes over a URL's user name or
/// password.
const URL_CREDENTIAL_MASK: &str = "[REDACTED]";

/// The start of the numbered token the pattern pass writes,
/// `REDACTED_<KIND>_<N>`.
const REDACTION_TOKEN_PREFIX: &str = "REDACTED_";

/// Whether `module`'s CIL is not the host's policy (spec decision 26):
/// redaction changed it (`redacted`), or it holds either placeholder
/// redaction writes, a numbered `REDACTED_<KIND>_<N>` token or the URL
/// mask `[REDACTED]`. The text check covers a snapshot redacted elsewhere
/// and imported with `redacted` false. Staging and the render both ask
/// this, so a placeholder never reaches `semodule -i`.
pub fn module_is_redacted(module: &LocalModule) -> bool {
    module.redacted
        || module.cil.contains(URL_CREDENTIAL_MASK)
        || holds_redaction_token(module.cil.bytes())
}

/// Whether `bytes` hold a match of `REDACTED_[A-Z0-9_]+_[0-9]+`, the
/// token the redaction engine's `token_for` builds and the pattern of
/// `REDACTION_TOKEN_RE` in the pipeline's configtree render. Change both
/// together.
///
/// One forward pass that reads each byte once, so the work stays linear
/// in the text however densely hostile CIL repeats the prefix. It takes
/// an iterator rather than `&str` so it cannot go back over the text.
///
/// Every byte of a match is in `[A-Z0-9_]`, the prefix's included, so a
/// match lies inside one run of those bytes. In a run, the first prefix
/// is the only one to test: a later prefix's kind and number lie in the
/// first one's run too. After it, the run must hold a `_` that is not the
/// kind's first byte, followed by a digit.
fn holds_redaction_token(bytes: impl IntoIterator<Item = u8>) -> bool {
    /// Where the scan stands in the current run.
    enum Scan {
        /// This many leading bytes of the prefix were just read.
        Prefix(usize),
        /// The run holds a whole prefix, followed by the kind so far.
        Kind {
            /// The kind has at least one byte.
            started: bool,
            /// The last byte read is a `_` after the kind's first byte,
            /// so a digit now completes a token.
            underscore: bool,
        },
    }

    let prefix = REDACTION_TOKEN_PREFIX.as_bytes();
    let mut scan = Scan::Prefix(0);
    for b in bytes {
        let in_run = b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        scan = match scan {
            Scan::Prefix(read) if b == prefix[read] && read + 1 == prefix.len() => Scan::Kind {
                started: false,
                underscore: false,
            },
            Scan::Prefix(read) if b == prefix[read] => Scan::Prefix(read + 1),
            // The prefix's first byte does not recur in it, so after a
            // mismatch the only partial match left is a new first byte.
            Scan::Prefix(_) => Scan::Prefix(usize::from(b == prefix[0])),
            Scan::Kind { .. } if !in_run => Scan::Prefix(0),
            Scan::Kind {
                underscore: true, ..
            } if b.is_ascii_digit() => return true,
            Scan::Kind { started, .. } => Scan::Kind {
                started: true,
                underscore: started && b == b'_',
            },
        };
    }
    false
}

/// The prefix of the module `semanage permissive -a T` writes.
const PERMISSIVE_MODULE_PREFIX: &str = "permissive_";

/// The CIL statement that makes a domain permissive.
const TYPEPERMISSIVE: &str = "typepermissive";

impl LocalModule {
    /// `Some(T)` for the module `semanage permissive -a T` writes: named
    /// `permissive_T`, with CIL that is exactly `(typepermissive T)` once
    /// trimmed, and `T` a CIL name ([`is_cil_name`]). `None` for any other
    /// module, one holding only a `typepermissive` under another name
    /// included.
    pub fn permissive_type(&self) -> Option<&str> {
        let domain = self.name.as_str().strip_prefix(PERMISSIVE_MODULE_PREFIX)?;
        let statement = self
            .cil
            .trim()
            .strip_prefix('(')?
            .strip_suffix(')')?
            .strip_prefix(TYPEPERMISSIVE)?
            .strip_prefix(' ')?;
        (statement == domain && is_cil_name(domain)).then_some(domain)
    }

    /// What the module's `typepermissive` statements establish, read
    /// without evaluating the CIL: the types the top-level ones name, and
    /// whether any sits inside another statement.
    pub fn permissive_effects(&self) -> PermissiveEffects<'_> {
        permissive_effects(&self.cil)
    }

    /// The SHA-256 of the module's CIL.
    pub fn digest(&self) -> CilDigest {
        CilDigest::of(&self.cil)
    }
}

/// What a module's `typepermissive` statements establish without
/// evaluating its CIL.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissiveEffects<'a> {
    /// The types top-level `typepermissive` statements name, in text order.
    pub types: Vec<&'a str>,
    /// A `typepermissive` sits inside another statement (`block`, `in`,
    /// `macro`, `optional` and the rest), where the name may be scoped, so
    /// the domain it makes permissive was not resolved.
    pub unresolved: bool,
}

/// One token of CIL text as libsepol's parser sees it: parentheses and
/// atoms, with comments dropped, so a statement in a comment is not read
/// as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CilToken<'a> {
    Open,
    Close,
    Atom(&'a str),
}

/// One lexeme of CIL text, split after libsepol's lexer
/// (`libsepol/cil/src/cil_lexer.l`; this file and `cil_parser.c` read at
/// SELinuxProject/selinux commit `c8a3d306`, 2026-12-06).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CilLexeme<'a> {
    Open,
    Close,
    /// A symbol, or a quoted string without its quotes.
    Atom(&'a str),
    /// `\n` or `\r`: the lexer's `newline` is `[\n\r]` (`cil_lexer.l`,
    /// line 51).
    Newline,
    /// `;`, which starts a comment (`cil_lexer.l`, line 54).
    Comment,
    /// A blank, or a character the lexer has no rule for.
    Skip,
}

/// The first lexeme of `text` and the text after it, `None` at the end.
///
/// - A quoted string is `\"[^"\n\0]*\"` (`cil_lexer.l`, line 52): it may
///   hold a `\r`, and a `"` with no closing quote before a line feed is a
///   lone character, not the start of a string. The parser drops the
///   quotes (`cil_parser.c`, lines 287 to 289), so `"typepermissive"` is
///   the keyword.
/// - A symbol is taken as running to whitespace, a parenthesis, a `"` or a
///   `;`. The lexer's `symbol` class (`cil_lexer.l`, line 49) is narrower,
///   but any other character outside a comment is a parse error
///   (`cil_parser.c`, lines 334 to 338), so the two agree on CIL libsepol
///   accepts.
fn cil_lexeme(text: &str) -> Option<(CilLexeme<'_>, &str)> {
    let c = text.chars().next()?;
    let one = |lexeme| Some((lexeme, &text[c.len_utf8()..]));
    match c {
        '(' => one(CilLexeme::Open),
        ')' => one(CilLexeme::Close),
        '\n' | '\r' => one(CilLexeme::Newline),
        ';' => one(CilLexeme::Comment),
        '"' => match text[1..].find(['"', '\n', '\0']) {
            Some(end) if text.as_bytes()[end + 1] == b'"' => {
                Some((CilLexeme::Atom(&text[1..=end]), &text[end + 2..]))
            }
            _ => one(CilLexeme::Skip),
        },
        c if c.is_whitespace() => one(CilLexeme::Skip),
        _ => {
            let end = text
                .find(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '"' | ';'))
                .unwrap_or(text.len());
            Some((CilLexeme::Atom(&text[..end]), &text[end..]))
        }
    }
}

/// The tokens of `cil`. A comment runs from `;` to the next newline
/// lexeme, as the parser reads lexemes until `NEWLINE` or the end
/// (`cil_parser.c`, lines 308 to 311), so a `\r` ends it and a quoted
/// string inside it is lexed whole. A high-level line mark (`;;*`,
/// `cil_lexer.l` line 53) also ends at a newline and is skipped the same
/// way.
fn cil_tokens(cil: &str) -> Vec<CilToken<'_>> {
    let mut tokens = Vec::new();
    let mut in_comment = false;
    let mut rest = cil;
    while let Some((lexeme, after)) = cil_lexeme(rest) {
        rest = after;
        match (in_comment, lexeme) {
            (_, CilLexeme::Newline) => in_comment = false,
            (true, _) => {}
            (false, CilLexeme::Comment) => in_comment = true,
            (false, CilLexeme::Open) => tokens.push(CilToken::Open),
            (false, CilLexeme::Close) => tokens.push(CilToken::Close),
            (false, CilLexeme::Atom(atom)) => tokens.push(CilToken::Atom(atom)),
            (false, CilLexeme::Skip) => {}
        }
    }
    tokens
}

/// [`LocalModule::permissive_effects`] over CIL text.
fn permissive_effects(cil: &str) -> PermissiveEffects<'_> {
    let tokens = cil_tokens(cil);
    let mut effects = PermissiveEffects::default();
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        match token {
            CilToken::Open => depth += 1,
            CilToken::Close => depth = depth.saturating_sub(1),
            CilToken::Atom(TYPEPERMISSIVE) if i > 0 && tokens[i - 1] == CilToken::Open => {
                match (depth, tokens.get(i + 1)) {
                    (1, Some(CilToken::Atom(name))) => effects.types.push(name),
                    _ => effects.unresolved = true,
                }
            }
            CilToken::Atom(_) => {}
        }
    }
    effects
}

/// A boolean the hosts of a fleet set persistently to different values.
///
/// Only a fleet aggregate has these. The merge moves a boolean here, out
/// of [`SelinuxSection::boolean_overrides`], when one host sets it on and
/// another off, so no export runs both `setsebool` commands and lets host
/// order pick the image's value. Both host lists are nonempty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelinuxBooleanConflict {
    pub name: String,
    /// The hosts that set it on, sorted.
    pub on_hosts: Vec<String>,
    /// The hosts that set it off, sorted.
    pub off_hosts: Vec<String>,
}

/// A module a fleet's hosts hold with different CIL under one name (spec
/// decision 27). It is not carried: the image could hold only one of the
/// variants. Each variant keeps its digest and hosts, so an aggregate
/// merged again gives what merging its hosts directly gives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelinuxModuleConflict {
    pub name: ModuleName,
    /// One entry per distinct CIL, in digest order.
    pub variants: Vec<ModuleVariant>,
}

/// One CIL text of a [`SelinuxModuleConflict`] and the hosts holding it.
/// It carries no CIL: a conflict is never carried.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleVariant {
    /// SHA-256 of the variant's CIL.
    pub digest: CilDigest,
    /// The hosts holding it, sorted.
    pub hosts: Vec<String>,
    /// Redaction changed the variant's text on some host. Per-host token
    /// numbers make redacted copies of one module differ, so the render
    /// reports such a conflict as a redaction.
    pub redacted: bool,
}

/// Where a module turned off with `semodule -d` is installed in the
/// policy store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleOrigin {
    /// At a local priority: a custom module, which the image does not have
    /// unless it is carried.
    Local,
    /// Only at the base policy's or a package's priority, so the image's
    /// own policy packages provide it.
    Packaged,
}

/// A policy module turned off on the host with `semodule -d`, which
/// libsemanage records in the store's `modules/disabled/`. The module
/// stays installed; the policy is built without it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DisabledModule {
    pub name: String,
    pub origin: ModuleOrigin,
}

/// An SELinux mode, as `/etc/selinux/config` and `getenforce` name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelinuxMode {
    Enforcing,
    Permissive,
    Disabled,
}

impl SelinuxMode {
    /// The mode as `SELINUX=` writes it: `enforcing`, `permissive` or
    /// `disabled`.
    pub fn word(self) -> &'static str {
        match self {
            Self::Enforcing => "enforcing",
            Self::Permissive => "permissive",
            Self::Disabled => "disabled",
        }
    }

    /// The mode a word names, in any case, as `getenforce` prints it and
    /// `SELINUX=` sets it; `None` for any other word.
    pub fn from_word(word: &str) -> Option<Self> {
        [Self::Enforcing, Self::Permissive, Self::Disabled]
            .into_iter()
            .find(|mode| word.eq_ignore_ascii_case(mode.word()))
    }
}

/// What decides the mode one host boots with, and the mode it ran at scan
/// time. Read by the SELinux inspector.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSelinuxMode {
    /// `SELINUX=` in /etc/selinux/config, read as libselinux reads it.
    /// `None`: no file, or no line naming a mode.
    pub configured: Option<SelinuxMode>,
    /// `SELINUXTYPE=` in the same file. `None` when absent, or when its
    /// value is not a CIL name.
    pub policy_type: Option<String>,
    /// The last `selinux=` on /proc/cmdline: `Some(false)` for `selinux=0`.
    pub kernel_selinux: Option<bool>,
    /// The `enforcing=` on /proc/cmdline, as libselinux's policy loader
    /// reads it: it sets the mode at boot after the kernel's own reading.
    /// `None` also when two `enforcing=` arguments disagree, since RHEL 9
    /// boots the first and RHEL 10 the last; the scan then warns.
    pub kernel_enforcing: Option<bool>,
    /// `getenforce`, or /sys/fs/selinux/enforce, at scan time. `None` when
    /// neither could be read.
    pub running: Option<SelinuxMode>,
}

impl HostSelinuxMode {
    /// The mode the host comes up in at its next boot; `None` when nothing
    /// was read.
    ///
    /// `selinux=0` disables SELinux whatever the config says; a config
    /// set to disabled stays disabled; otherwise `enforcing=` overrides
    /// the configured mode. With no configured mode the running one is
    /// the best evidence there is.
    pub fn booted(&self) -> Option<SelinuxMode> {
        if self.kernel_selinux == Some(false) {
            return Some(SelinuxMode::Disabled);
        }
        match self.configured {
            Some(SelinuxMode::Disabled) => Some(SelinuxMode::Disabled),
            Some(configured) => Some(match self.kernel_enforcing {
                Some(true) => SelinuxMode::Enforcing,
                Some(false) => SelinuxMode::Permissive,
                None => configured,
            }),
            None => self.running,
        }
    }
}

/// The mode facts of the hosts a snapshot covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SelinuxModes {
    Host(HostSelinuxMode),
    /// An aggregate: each input host's facts, by host name. An aggregate
    /// merged again keeps every host. A host with no SELinux section is
    /// listed with nothing read, so the map names the whole fleet.
    Fleet {
        hosts: BTreeMap<String, HostSelinuxMode>,
    },
}

impl Default for SelinuxModes {
    /// One host with nothing read.
    fn default() -> Self {
        Self::Host(HostSelinuxMode::default())
    }
}

impl SelinuxModes {
    /// Each host's facts: one entry with no name for a single host, and
    /// one per host, by name, for a fleet.
    pub fn hosts(&self) -> Vec<(Option<&str>, &HostSelinuxMode)> {
        match self {
            Self::Host(host) => vec![(None, host)],
            Self::Fleet { hosts } => hosts
                .iter()
                .map(|(name, host)| (Some(name.as_str()), host))
                .collect(),
        }
    }

    /// The mode the hosts boot with, for a summary line: the mode word for
    /// one host, `not read` when nothing decided it, and for a fleet each
    /// mode with its host count, in enforcing, permissive, disabled, not
    /// read order.
    pub fn booted_summary(&self) -> String {
        let hosts = self.hosts();
        if let [(None, host)] = hosts.as_slice() {
            return host
                .booted()
                .map_or(MODE_NOT_READ, SelinuxMode::word)
                .into();
        }
        let mut counts: BTreeMap<Option<SelinuxMode>, usize> = BTreeMap::new();
        for (_, host) in &hosts {
            *counts.entry(host.booted()).or_default() += 1;
        }
        let read = [
            SelinuxMode::Enforcing,
            SelinuxMode::Permissive,
            SelinuxMode::Disabled,
        ]
        .map(Some);
        read.iter()
            .chain(std::iter::once(&None))
            .filter_map(|mode| {
                let n = *counts.get(mode)?;
                let word = mode.map_or(MODE_NOT_READ, SelinuxMode::word);
                let noun = if n == 1 { "host" } else { "hosts" };
                Some(format!("{word} on {n} {noun}"))
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Whether any host's boot mode was read.
    pub fn any_read(&self) -> bool {
        self.hosts().iter().any(|(_, host)| host.booted().is_some())
    }
}

/// How a summary names a mode nothing decided.
const MODE_NOT_READ: &str = "not read";

/// Whether the custom modules come from a policy store inventory read in
/// full.
///
/// libsemanage builds the policy from the highest-priority copy of each
/// module name not listed in `modules/disabled/`. A host whose priority
/// directories or `disabled/` were not all read, or were read across a
/// store commit, does not say which copy of a module is in effect, so its
/// `custom_modules` holds none. That is not a host with no custom module:
/// merged with another host's copy of a name, it would let that copy be
/// carried for the whole fleet. So a fleet with any such host carries no
/// custom module.
///
/// The field is required in the JSON: a snapshot without it does not
/// load, since its absence says nothing about how the store was read. The
/// Rust default, [`Self::Complete`], is the collector's starting point,
/// which every read that falls short replaces.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ModuleInventory {
    /// Every priority directory and `disabled/` was read, from one store
    /// generation; on a fleet, on every host.
    #[default]
    Complete,
    /// This host's inventory was not read in full: no custom module is
    /// recorded, and a warning says why.
    Incomplete,
    /// A fleet with hosts whose inventory was not read in full. No custom
    /// module and no module conflict is carried for the fleet.
    FleetIncomplete {
        /// The hosts whose inventory was not read in full, in name order.
        hosts: Vec<String>,
        /// The names the fleet's other hosts hold as custom modules or
        /// module conflicts, none of them carried, in name order.
        withheld: Vec<ModuleName>,
    },
}

/// The stable code of the warning a fleet merge records when it withholds
/// the custom modules ([`ModuleInventory::FleetIncomplete`]), stored in
/// [`Warning::extra`] under [`WARNING_CODE_KEY`]. A merge again drops the
/// inputs' copies and writes one for the whole fleet.
pub const FLEET_MODULES_WITHHELD_CODE: &str = "selinux_fleet_modules_withheld";

impl ModuleInventory {
    /// Whether the inventory was read in full.
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Complete)
    }

    /// The warning naming the hosts whose inventory was not read in full
    /// and the modules withheld for that reason; `None` unless this is
    /// [`Self::FleetIncomplete`].
    pub fn fleet_warning(&self) -> Option<Warning> {
        let Self::FleetIncomplete { hosts, withheld } = self else {
            return None;
        };
        let noun = if hosts.len() == 1 { "host" } else { "hosts" };
        let mut message = format!(
            "SELinux custom policy modules withheld for the fleet: the module inventory of \
             {} {noun} ({}) was not read in full, so which modules are in effect there is not \
             known",
            hosts.len(),
            hosts.join(", ")
        );
        if !withheld.is_empty() {
            let names: Vec<&str> = withheld.iter().map(ModuleName::as_str).collect();
            message.push_str(&format!("; not carried: {}", names.join(", ")));
        }
        Some(Warning {
            inspector: "selinux".into(),
            message,
            extra: [(WARNING_CODE_KEY.into(), FLEET_MODULES_WITHHELD_CODE.into())].into(),
            ..Default::default()
        })
    }
}

/// Security & access control section (SELinux and FIPS).
///
/// PAM configs and audit rules are not here: they are `config.files`
/// entries with category `Pam` and `Audit`, which is what gives them a
/// disposition (spec § 3.6).
///
/// Display name: "Security & Access Control". The JSON key is `"selinux"`
/// because that is what the collectors emit.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SelinuxSection {
    /// What decides the mode each host boots with.
    pub mode: SelinuxModes,
    /// Each module whose copy in effect is at a local priority and not
    /// generated by selinux-policy, permissive domains included, with its
    /// CIL, in name order.
    #[serde(default)]
    pub custom_modules: Vec<LocalModule>,
    /// Whether `custom_modules` comes from a store inventory read in full.
    /// When it does not, `custom_modules` is empty because the modules
    /// were withheld, not because there are none. Required: a snapshot
    /// without it does not say the store was read in full.
    pub module_inventory: ModuleInventory,
    /// The modules turned off with `semodule -d`, by name, local ones
    /// included. A disabled local module is here and not in
    /// `custom_modules`.
    #[serde(default)]
    pub disabled_modules: Vec<DisabledModule>,
    /// The booleans set persistently on the host, in the store's order.
    /// In a fleet aggregate, only the ones no two hosts disagree on.
    #[serde(default)]
    pub boolean_overrides: Vec<SelinuxBoolean>,
    /// The booleans a fleet's hosts set to different values. Empty for a
    /// single host.
    #[serde(default)]
    pub boolean_conflicts: Vec<SelinuxBooleanConflict>,
    /// The modules a fleet's hosts hold with different CIL under one
    /// name, in name order. Empty for a single host. A name here is not in
    /// `custom_modules`.
    pub module_conflicts: Vec<SelinuxModuleConflict>,
    #[serde(default)]
    pub fcontext_rules: Vec<FcontextRule>,
    #[serde(default)]
    pub fcontext_source: FcontextSource,
    /// Whether FIPS mode is on, from `/proc/sys/crypto/fips_enabled`; in
    /// a fleet, what most hosts that know it say. A host whose file is
    /// missing is off. `None` when no host was read: a host whose file
    /// exists but could not be read, or a fleet of hosts with no SELinux
    /// section, which has a section only to name them and must cast no
    /// FIPS vote when merged again.
    #[serde(default)]
    pub fips_mode: Option<bool>,
    #[serde(default)]
    pub port_labels: Vec<SelinuxPortLabel>,
}

impl SelinuxSection {
    /// Whether the section holds anything read from a host. A fleet of
    /// hosts with no SELinux section has a section that holds only their
    /// names, so that a merge with it still counts them; a consumer shows
    /// it as no section.
    pub fn any_read(&self) -> bool {
        // Every field, so a new one has to say whether it is read.
        let Self {
            mode,
            custom_modules,
            module_inventory,
            disabled_modules,
            boolean_overrides,
            boolean_conflicts,
            module_conflicts,
            fcontext_rules,
            fcontext_source: _, // how the rules were read, not a fact
            fips_mode,
            port_labels,
        } = self;
        mode.any_read()
            || fips_mode.is_some()
            || !custom_modules.is_empty()
            || !module_inventory.is_complete()
            || !disabled_modules.is_empty()
            || !boolean_overrides.is_empty()
            || !boolean_conflicts.is_empty()
            || !module_conflicts.is_empty()
            || !fcontext_rules.is_empty()
            || !port_labels.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Disposition;

    /// Every variant's `semanage fcontext -f` letter.
    ///
    /// The letters come from the `-f {a,f,d,c,b,s,l,p}` synopsis of
    /// `semanage-fcontext(8)` and its gloss ("a" all files, "f" regular file,
    /// "d" directory, "c" character device, "b" block device, "s" socket,
    /// "l" symbolic link, "p" named pipe), not from the function under test.
    /// Six of the seven are corroborated inside this repo by the
    /// `file_contexts.local` flag forms the collector parses
    /// (`collect/src/inspectors/selinux.rs:392-398`: `-d`, `-c`, `-b`, `-s`,
    /// `-l`, `-p`); only `f` rests on the man page alone, because the store
    /// file spells regular file `--`.
    ///
    /// `All` is `None` rather than `Some('a')` on purpose: "all files" is the
    /// default, and § 5.1 emits `-f` only when the type is not `All`.
    #[test]
    fn test_semanage_flag_letters() {
        let cases: &[(FcontextFileType, Option<char>)] = &[
            (FcontextFileType::All, None),
            (FcontextFileType::RegularFile, Some('f')),
            (FcontextFileType::Directory, Some('d')),
            (FcontextFileType::CharDevice, Some('c')),
            (FcontextFileType::BlockDevice, Some('b')),
            (FcontextFileType::Socket, Some('s')),
            (FcontextFileType::Symlink, Some('l')),
            (FcontextFileType::NamedPipe, Some('p')),
        ];
        for (file_type, expected) in cases {
            assert_eq!(
                file_type.semanage_flag(),
                *expected,
                "wrong -f letter for {file_type:?}"
            );
        }
    }

    #[test]
    fn test_selinux_section_roundtrip() {
        let section = SelinuxSection {
            mode: SelinuxModes::Host(HostSelinuxMode {
                configured: Some(SelinuxMode::Enforcing),
                policy_type: Some("targeted".to_string()),
                kernel_selinux: None,
                kernel_enforcing: Some(false),
                running: Some(SelinuxMode::Permissive),
            }),
            custom_modules: vec![LocalModule {
                name: ModuleName::try_from("myapp".to_string()).unwrap(),
                cil: "(type myapp_t)\n".to_string(),
                redacted: false,
                aggregate: None,
            }],
            module_inventory: ModuleInventory::Complete,
            module_conflicts: vec![SelinuxModuleConflict {
                name: ModuleName::try_from("otherapp".to_string()).unwrap(),
                variants: vec![ModuleVariant {
                    digest: CilDigest::of("(type otherapp_t)\n"),
                    hosts: vec!["host-a".to_string()],
                    redacted: false,
                }],
            }],
            disabled_modules: vec![DisabledModule {
                name: "apache".to_string(),
                origin: ModuleOrigin::Packaged,
            }],
            boolean_overrides: vec![SelinuxBoolean {
                name: "httpd_can_network_connect".to_string(),
                value: true,
            }],
            boolean_conflicts: vec![SelinuxBooleanConflict {
                name: "virt_use_nfs".to_string(),
                on_hosts: vec!["host-a".to_string()],
                off_hosts: vec!["host-b".to_string()],
            }],
            fcontext_rules: vec![FcontextRule::Label {
                spec: "/opt/app(/.*)?".to_string(),
                file_type: FcontextFileType::All,
                context: SelinuxContext {
                    user: "system_u".to_string(),
                    role: "object_r".to_string(),
                    type_: "httpd_sys_content_t".to_string(),
                    level: Some("s0".to_string()),
                },
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            }],
            fcontext_source: FcontextSource::PolicyStore,
            fips_mode: Some(false),
            port_labels: vec![SelinuxPortLabel {
                protocol: "tcp".to_string(),
                port: "8080".to_string(),
                label_type: "http_port_t".to_string(),
                disposition: Disposition::included(),
                aggregate: None,
            }],
        };

        let json = serde_json::to_string(&section).unwrap();
        let parsed: SelinuxSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, parsed);
    }

    /// A fleet's mode facts round-trip by host name, tagged `fleet`, and
    /// a single host's tagged `host`.
    #[test]
    fn selinux_modes_round_trip_in_both_variants() {
        let host = HostSelinuxMode {
            configured: Some(SelinuxMode::Permissive),
            policy_type: Some("targeted".to_string()),
            kernel_selinux: Some(true),
            kernel_enforcing: None,
            running: Some(SelinuxMode::Enforcing),
        };
        let fleet = SelinuxModes::Fleet {
            hosts: BTreeMap::from([
                ("web-1".to_string(), host.clone()),
                ("web-2".to_string(), HostSelinuxMode::default()),
            ]),
        };
        for (modes, kind) in [(SelinuxModes::Host(host), "host"), (fleet, "fleet")] {
            let json = serde_json::to_value(&modes).unwrap();
            assert_eq!(json["kind"], kind);
            let parsed: SelinuxModes = serde_json::from_value(json).unwrap();
            assert_eq!(parsed, modes);
        }
    }

    /// The boolean name grammar: libsepol's CIL name rule.
    #[test]
    fn boolean_names_follow_the_policy_name_grammar() {
        let cases: &[(&str, bool)] = &[
            ("httpd_can_network_connect", true),
            ("virt_use_nfs", true),
            ("a", true),
            ("secure-mode", true),
            ("block.inner_bool", true),
            ("", false),
            ("*", false),
            ("?", false),
            ("[ab]", false),
            ("httpd_*", false),
            ("httpd_?", false),
            ("httpd_[ab]", false),
            ("-P", false),
            ("#foo", false),
            ("_leading", false),
            ("9lives", false),
            ("trailing.", false),
            ("double..dot", false),
            ("has space", false),
            ("semi;colon", false),
            ("dollar$", false),
        ];
        for (name, expected) in cases {
            assert_eq!(is_boolean_name(name), *expected, "{name:?}");
        }
    }

    #[test]
    fn module_names_follow_libsemanage_module_name_grammar() {
        let cases: &[(&str, bool)] = &[
            ("myapp", true),
            ("permissive_rhcd_t", true),
            // Valid module names over a type that is no CIL name.
            ("permissive_-x", true),
            ("permissive_9x", true),
            ("extra_varrun", true),
            ("a", true),
            ("my-app", true),
            ("a.b", true),
            ("a._", true),
            ("a.-b", true),
            ("A9", true),
            ("", false),
            ("9lives", false),
            ("_leading", false),
            ("-d", false),
            (".hidden", false),
            ("trailing.", false),
            ("double..dot", false),
            ("apache;id", false),
            ("y$(id)", false),
            ("x`id`", false),
            ("has space", false),
            ("nl\nRUN id", false),
            ("glob*", false),
            ("caf\u{e9}", false),
        ];
        for (name, expected) in cases {
            assert_eq!(is_module_name(name), *expected, "{name:?}");
        }
    }

    /// Hostile CIL at the module read cap cannot make the token check
    /// slow: it reads each byte at most once, however densely the text
    /// repeats the token prefix. An operation count, not a timer, so a
    /// slow machine cannot fail it. Before the one-pass scan, the dense
    /// case below cost about 122 billion byte inspections.
    #[test]
    fn holds_redaction_token_reads_each_byte_once() {
        let dense = |suffix: &str| {
            let fill = MAX_MODULE_CIL_BYTES - 2 - suffix.len();
            let prefixes = REDACTION_TOKEN_PREFIX.repeat(fill / REDACTION_TOKEN_PREFIX.len());
            format!("; {prefixes}{suffix}")
        };
        // (case, CIL, expected)
        let cases = [
            ("dense prefixes, no token", dense(""), false),
            (
                "dense prefixes, then a kind and number",
                dense("KIND_1"),
                true,
            ),
            (
                "dense prefixes, run broken before the number",
                dense(" _1"),
                false,
            ),
            ("dense prefixes, then `_` and a digit", dense("_1"), true),
            (
                "dense prefixes each followed by a digit",
                format!("; {}", "REDACTED_1".repeat(MAX_MODULE_CIL_BYTES / 10 - 1)),
                true,
            ),
        ];
        for (case, cil, expected) in cases {
            assert!(cil.len() <= MAX_MODULE_CIL_BYTES, "{case}: {}", cil.len());
            let reads = std::cell::Cell::new(0_usize);
            let counted = cil.bytes().inspect(|_| reads.set(reads.get() + 1));
            assert_eq!(holds_redaction_token(counted), expected, "{case}");
            assert!(reads.get() <= cil.len(), "{case}: {} reads", reads.get());
        }
    }

    /// The one-pass scan restarts a partial prefix match only at a new
    /// `R`, which is right only while `R` does not recur in the prefix.
    #[test]
    fn redaction_token_prefix_has_no_repeated_first_byte() {
        let (first, rest) = REDACTION_TOKEN_PREFIX.split_at(1);
        assert!(!rest.contains(first), "{REDACTION_TOKEN_PREFIX}");
    }
}
